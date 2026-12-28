//! Project-local memory snapshots. Restore only the exact plan the user saw.
use anyhow::{ensure, Result};
use aris_core::project_memory::{Actor, Entry, MilestonePick, MilestonePreview, ProjectMemory};
use serde::Serialize;
use std::{collections::HashSet, io::Write};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, clap::Args)]
pub(crate) struct Options {
    #[command(subcommand)]
    action: Action,
    /// 输出完整 JSON
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Debug, Clone, clap::Subcommand)]
enum Action {
    /// 列出当前项目的快照
    List,
    /// 默认保存全部当前记忆。指定 --id 后仅保存所选记忆
    Create {
        name: String,
        /// 完整记忆 ID，见 aris memory list。可重复使用此选项
        #[arg(long = "id", value_name = "NOTE_ID")]
        ids: Vec<String>,
    },
    /// 对照当前记忆、快照内容和冲突，获取恢复确认码
    Preview { id: String },
    /// 一起恢复有变化的记忆。省略 --guard 时仅预览
    Restore {
        id: String,
        /// 复制最新预览给出的完整确认码
        #[arg(long)]
        guard: Option<String>,
    },
    /// 仅移除快照，保留记忆及全部版本
    Remove {
        id: String,
        /// 确认移除
        #[arg(long)]
        yes: bool,
    },
}

fn write_json(mut out: impl Write, data: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut out, data)?;
    writeln!(out)?;
    Ok(())
}

fn select(store: &ProjectMemory, ids: &[String]) -> Result<Vec<MilestonePick>> {
    let mut wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    ensure!(wanted.len() == ids.len(), "同一条记忆只能选择一次。");
    // Capture timestamps from one catalog read, even for implicit "all".
    // A stale or deleted selection must not silently become a partial snapshot.
    let entries: Vec<_> = store
        .list()?
        .into_iter()
        .filter(|entry| ids.is_empty() || wanted.remove(entry.id.as_str()))
        .map(|entry| MilestonePick {
            id: entry.id,
            updated_at: entry.updated_at,
        })
        .collect();
    ensure!(
        wanted.is_empty(),
        "所选记忆未找到或已删除，请用 aris memory list 核对完整 ID。"
    );
    ensure!(!entries.is_empty(), "请先为当前项目添加记忆。");
    Ok(entries)
}

impl Options {
    pub(super) fn run(self, store: &ProjectMemory, mut out: impl Write) -> Result<()> {
        match self.action {
            Action::List => {
                let marks = store.milestones()?;
                if self.json {
                    return write_json(out, &marks);
                }
                if marks.is_empty() {
                    writeln!(
                        out,
                        "暂无快照。使用 aris memory milestone create <名称> 保存当前记忆。"
                    )?;
                } else {
                    for mark in &marks {
                        writeln!(
                            out,
                            "{}  {}  {}  {} 条",
                            mark.id,
                            mark.created_at.to_rfc3339(),
                            mark.name,
                            mark.count
                        )?;
                    }
                    writeln!(out, "查看差异  aris memory milestone preview <快照ID>")?;
                }
            }
            Action::Create { name, ids } => {
                let picks = select(store, &ids)?;
                let mark = store.create_milestone(&name, &picks)?;
                if self.json {
                    return write_json(out, &mark);
                }
                writeln!(
                    out,
                    "已保存快照「{}」，共 {} 条记忆。",
                    mark.name, mark.count
                )?;
                writeln!(out, "查看差异  aris memory milestone preview {}", mark.id)?;
            }
            Action::Preview { id } | Action::Restore { id, guard: None } => {
                let preview = store.preview_milestone(&id)?;
                if self.json {
                    return write_json(out, &preview);
                }
                write_preview(out, &preview)?;
            }
            Action::Restore {
                id,
                guard: Some(guard),
            } => {
                ensure!(!guard.trim().is_empty(), "请复制预览中的完整恢复确认码。");
                let restored = store.restore_milestone(&id, &guard, Actor::user("cli"))?;
                if self.json {
                    #[derive(Serialize)]
                    struct Receipt {
                        id: String,
                        restored: Vec<Entry>,
                    }
                    return write_json(out, &Receipt { id, restored });
                }
                writeln!(
                    out,
                    "已从快照 {id} 恢复 {} 条记忆，保留全部历史。",
                    restored.len()
                )?;
                for entry in restored {
                    writeln!(out, "{}  {}", entry.id, entry.title)?;
                }
                writeln!(out, "核对新版本  aris memory timeline")?;
            }
            Action::Remove { id, yes } => {
                ensure!(yes, "将移除此快照，保留记忆和版本历史。请添加 --yes 确认。");
                store.remove_milestone(&id)?;
                if self.json {
                    return write_json(out, &serde_json::json!({ "id": id, "removed": true }));
                }
                writeln!(out, "已移除快照 {id}，记忆和版本历史均已保留。")?;
            }
        }
        Ok(())
    }
}

// A note can contain shell snippets, newlines and terminal control codes.
// Keep each line visibly separate from the actual restore command below it.
fn write_body(out: &mut impl Write, body: &str) -> Result<()> {
    for line in body.split('\n') {
        let text = line.replace(|c: char| c.is_control() && c != '\t', " ");
        writeln!(out, "  │ {text}")?;
    }
    Ok(())
}

fn write_preview(mut out: impl Write, preview: &MilestonePreview) -> Result<()> {
    let mark = &preview.milestone;
    writeln!(
        out,
        "恢复预览  {}  {}  {} 条记忆",
        mark.name, mark.id, mark.count
    )?;
    let mut changes = 0;
    let mut blocked = 0;
    for item in &preview.items {
        let status = match item.status.as_str() {
            "unchanged" => "内容一致",
            "changed" => {
                changes += 1;
                "有改动"
            }
            "deleted" => {
                changes += 1;
                "已删除"
            }
            "conflict" => {
                blocked += 1;
                "冲突"
            }
            _ => {
                blocked += 1;
                "版本不可用"
            }
        };
        let target = item.target.as_ref();
        let current = item.current.as_ref();
        let id = target.or(current).map_or("", |e| e.id.as_str());
        writeln!(out, "\n[{status}]  {id}  快照 v{}", item.version)?;
        if let Some(entry) = current {
            let version = item
                .current_version
                .map(|v| format!(" v{v}"))
                .unwrap_or_default();
            writeln!(out, "当前{version}  {}", entry.title)?;
            if target.is_some_and(|t| t.content != entry.content) {
                write_body(&mut out, &entry.content)?;
            }
        }
        if let Some(entry) = target {
            writeln!(out, "快照  {}", entry.title)?;
            if item.status != "unchanged" {
                write_body(&mut out, &entry.content)?;
            }
        }
        if let Some(reason) = &item.reason {
            writeln!(out, "{reason}")?;
        }
    }
    if blocked > 0 {
        writeln!(
            out,
            "\n有 {blocked} 条记忆需要处理，整组保持原样。请核对冲突或缺失的版本后重新预览。"
        )?;
    } else if changes == 0 {
        writeln!(out, "\n所选记忆与快照一致，无需恢复。")?;
    } else if preview.restorable {
        writeln!(
            out,
            "\n将为 {changes} 条记忆各保存一个由用户维护的新版本，其他记忆保持原样。"
        )?;
        writeln!(
            out,
            "核对后在本项目执行  aris memory milestone restore {} --guard {}",
            mark.id, preview.guard
        )?;
    } else {
        writeln!(out, "\n此快照暂时无法恢复，请重新预览。")?;
    }
    Ok(())
}
