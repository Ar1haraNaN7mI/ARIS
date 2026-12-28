//! Preview a complete named branch. No client may merge the readable subset
//! of a stale, incomplete or conflicted plan.
use super::combine::{describe_joint, resolve};
use anyhow::{ensure, Context, Result};
use aris_core::project_memory::{
    Actor, BranchPreview, BranchResolution, JointPreview, ProjectMemory,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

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
    /// 查看分支覆盖的记忆、方案和已删除记忆数量
    List,
    /// 查看团队起草清单。指定团队 ID 后仅显示该团队各条记忆的投稿与合并进度
    Progress { team_id: Option<String> },
    /// 查看分支内全部记忆的合并差异、冲突与确认码
    Preview { name: String },
    /// 核对后整组合并。省略 --yes 仅预览
    Merge {
        name: String,
        /// 上次预览的完整确认码
        #[arg(long)]
        guard: Option<String>,
        /// UTF-8 JSON 数组，每条记忆各一项，填写完整 id、title 和 content
        #[arg(long, requires = "guard", value_name = "FILE")]
        resolutions: Option<PathBuf>,
        /// 确认将整组方案写入正式记忆
        #[arg(long, requires = "guard")]
        yes: bool,
    },
}

fn write_json(mut out: impl Write, data: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut out, data)?;
    writeln!(out)?;
    Ok(())
}

// Require named fields. Deserializing a struct directly also accepts tuples.
// The CLI file and authenticated panel share exactly the same wire shape.
pub(crate) fn resolutions(value: &Value) -> Result<Vec<BranchResolution>> {
    let rows = value
        .as_array()
        .filter(|v| !v.is_empty())
        .context("请提供完整的合并结果数组。")?;
    let mut ids = HashSet::new();
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        ensure!(
            row.as_object().is_some_and(|v| v.len() == 3),
            "每条合并结果只需填写 id、title 和 content。"
        );
        let field = |key: &str| -> Result<&str> {
            row[key]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .context("请填写完整记忆 ID、标题和正文。")
        };
        let id = field("id")?;
        ensure!(ids.insert(id), "每条记忆只能提交一次。");
        result.push(BranchResolution {
            id: id.into(),
            title: field("title")?.trim().into(),
            content: field("content")?.into(),
        });
    }
    Ok(result)
}

fn read_resolutions(path: &Path) -> Result<Vec<BranchResolution>> {
    let source = fs::read_to_string(path).context("无法读取合并结果，请指定 UTF-8 JSON 文件。")?;
    let value = serde_json::from_str(source.trim_start_matches('\u{feff}'))
        .context("合并结果文件格式有误，请提供 JSON 数组。")?;
    resolutions(&value)
}

fn automatic(item: &JointPreview) -> (Option<String>, Option<String>) {
    (
        resolve(&item.title, None).map(|s| s.trim().to_owned()),
        resolve(&item.content, None),
    )
}

fn needs_edit(item: &JointPreview, title: Option<&str>, content: Option<&str>) -> bool {
    title.is_none_or(|s| s.trim().is_empty())
        || content.is_none_or(|s| s.trim().is_empty())
        || (title == Some(item.current.title.as_str())
            && content == Some(item.current.content.as_str()))
}

fn merge_plan(view: &BranchPreview) -> Result<Vec<BranchResolution>> {
    view.items
        .iter()
        .map(|item| {
            let (title, content) = automatic(item);
            ensure!(
                !needs_edit(item, title.as_deref(), content.as_deref()),
                "「{}」有冲突或与当前版本相同。请用 --resolutions 指定全部记忆的最终标题和正文。",
                item.current.title
            );
            Ok(BranchResolution {
                id: item.current.id.clone(),
                title: title.context("请填写合并后的标题。")?,
                content: content.context("请填写合并后的正文。")?,
            })
        })
        .collect()
}

fn write_preview(mut out: impl Write, view: &BranchPreview) -> Result<()> {
    writeln!(
        out,
        "方案分支「{}」 · {} 条记忆",
        view.name,
        view.items.len()
    )?;
    let mut manual = false;
    for item in &view.items {
        let (title, content) = automatic(item);
        manual |= needs_edit(item, title.as_deref(), content.as_deref());
        writeln!(
            out,
            "\n当前标题  {}\n当前正文\n{}",
            item.current.title, item.current.content
        )?;
        describe_joint(&mut out, item, title, content)?;
    }
    if manual {
        writeln!(out, "\n存在冲突、空值或未变化的记忆。请为整组填写最终内容，用 --resolutions 指定 UTF-8 JSON 文件。")?;
        writeln!(
            out,
            r#"每项格式  {{"id":"记忆 ID","title":"完整标题","content":"完整正文"}}"#
        )?;
    }
    writeln!(out, "\n确认码  {}", view.guard)?;
    writeln!(
        out,
        "核对后执行  aris memory branch merge <分支名> --guard {}{} --yes",
        view.guard,
        if manual {
            " --resolutions <文件路径>"
        } else {
            ""
        }
    )?;
    Ok(())
}

impl Options {
    pub(crate) fn is_progress(&self) -> bool {
        matches!(self.action, Action::Progress { .. })
    }

    pub(crate) fn progress(&self, rt: &aris_core::Runtime, mut out: impl Write) -> Result<()> {
        use aris_core::project_memory::branch_tasks;
        let Action::Progress { team_id } = &self.action else {
            anyhow::bail!("请指定分支进度命令");
        };
        let Some(team_id) = team_id else {
            let (tasks, incomplete) = branch_tasks::list(rt)?;
            if self.json {
                return write_json(
                    out,
                    &serde_json::json!({"tasks":tasks,"incomplete":incomplete}),
                );
            }
            if tasks.is_empty() {
                writeln!(out, "暂无可查的团队起草任务。")?;
            }
            for task in tasks {
                writeln!(
                    out,
                    "{}  {} · 分支「{}」· {} 条记忆",
                    task.id, task.name, task.branch, task.count
                )?;
            }
            if incomplete {
                writeln!(out, "部分会话暂时无法核对。")?;
            }
            return Ok(());
        };
        let (plan, progress) = branch_tasks::inspect(rt, team_id, None)?;
        if self.json {
            return write_json(out, &progress);
        }
        let submitted = progress
            .notes
            .iter()
            .filter(|n| !n.drafts.is_empty())
            .count();
        writeln!(
            out,
            "分支「{}」 · 已投稿 {}/{} 条记忆 · 另有 {} 份其他投稿",
            progress.branch,
            submitted,
            progress.notes.len(),
            progress.other_drafts
        )?;
        for (target, note) in plan.notes.iter().zip(progress.notes) {
            let label = match note.state {
                "current" if note.drafts.is_empty() => "尚无投稿",
                "current" => "已提交",
                "withdrawn" => "已移出或放弃",
                "deleted" => "正式记忆已删除",
                "changed" => "正式版本已更新",
                _ => "暂时无法核对",
            };
            writeln!(out, "{} · {}  {}", target.title, label, target.id)?;
            for draft in note.drafts {
                let last = &draft.versions[0];
                let author = if last.actor.kind == "user" {
                    "用户"
                } else {
                    last.actor
                        .agent_name
                        .as_deref()
                        .or(last.actor.agent_id.as_deref())
                        .unwrap_or("团队成员")
                };
                write!(
                    out,
                    "  {} · 第 {} 稿 · {}",
                    draft.name, last.version, author
                )?;
                if let Some(model) = &last.actor.model {
                    write!(out, " · 指派模型 {model}")?;
                }
                if let Some(version) = draft.merged_version {
                    write!(out, " · 已合并到 v{version}")?;
                }
                writeln!(out)?;
            }
        }
        Ok(())
    }

    pub(super) fn run(self, store: &ProjectMemory, mut out: impl Write) -> Result<()> {
        let (name, guard, file, yes) = match self.action {
            Action::List => {
                let list = store.branches()?;
                if self.json {
                    return write_json(out, &list);
                }
                if list.is_empty() {
                    writeln!(out, "暂无方案分支。提交方案时可用 --branch 指定分支名称。")?;
                }
                for row in list {
                    write!(
                        out,
                        "{}  {} 条记忆 · {} 份方案",
                        row.name, row.count, row.proposals
                    )?;
                    if row.deleted > 0 {
                        write!(out, " · 其中 {} 条记忆已删除", row.deleted)?;
                    }
                    writeln!(out)?;
                }
                return Ok(());
            }
            Action::Progress { .. } => anyhow::bail!("需要在原项目中读取起草任务"),
            Action::Preview { name } => (name, None, None, false),
            Action::Merge {
                name,
                guard,
                resolutions,
                yes,
            } => (name, guard, resolutions, yes),
        };
        let view = store.preview_branch(&name)?;
        if let Some(stamp) = guard.as_deref() {
            ensure!(
                stamp == view.guard,
                "分支预览已变化，请重新运行 aris memory branch preview 核对。"
            );
        }
        if !yes {
            ensure!(
                file.is_none(),
                "预览只读取分支原稿。请在核对完整的合并结果文件后加 --yes。"
            );
            if self.json {
                return write_json(out, &view);
            }
            return write_preview(out, &view);
        }
        let guard = guard.context("请先预览并提供完整确认码。")?;
        let entries = match file {
            Some(path) => read_resolutions(&path)?,
            None => merge_plan(&view)?,
        };
        // Core checks both the preview and all selected heads again under lock.
        let commit = store.merge_branch(&name, &guard, entries, Actor::user("cli"))?;
        if self.json {
            return write_json(out, &commit);
        }
        writeln!(
            out,
            "已合并分支「{}」 · {} 条记忆 · 批次 ID  {}",
            commit.name,
            commit.entries.len(),
            commit.batch
        )?;
        for row in commit.entries {
            writeln!(out, "{}  {}", row.id, row.title)?;
        }
        writeln!(out, "核对各条记忆的来源  aris memory timeline")?;
        Ok(())
    }
}
