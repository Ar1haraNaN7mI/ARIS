//! Preview selected proposal heads together. A conflict never defaults to
//! the current fragment. Only an explicit final field can resolve it.
use super::actor_line;
use anyhow::{ensure, Context, Result};
use aris_core::project_memory::{
    Actor, JointPreview, JointSelection, MergePart, ProjectMemory, ProposalPick,
};
use chrono::{DateTime, Utc};
use std::{collections::HashMap, io::Write};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, clap::Args)]
#[command(
    after_help = "先用 aris memory proposals <ID> 查看正式时间戳和各方案稿次。
例如 aris memory merge-proposals <ID> <方案甲ID>:1 <方案乙ID>:2 --updated-at <正式时间戳>
有冲突时请提供整个字段的最终值，包含希望保留的自动合并段。核对后再加 --yes。"
)]
pub(crate) struct Merge {
    /// 正式记忆 ID
    id: String,
    /// 至少两份备选方案，分别指定方案 ID 和已核对的最新稿次
    #[arg(value_name = "PROPOSAL_ID:VERSION", required = true, num_args = 2.., value_parser = parse_pick)]
    picks: Vec<ProposalPick>,
    /// 已核对的正式记忆时间戳
    #[arg(long, value_name = "RFC3339")]
    updated_at: DateTime<Utc>,
    /// 合并后完整标题。标题冲突时须指定
    #[arg(long)]
    title: Option<String>,
    /// 合并后完整正文。正文冲突时须指定
    #[arg(long)]
    content: Option<String>,
    /// 确认将所选方案合并为一个正式版本
    #[arg(long)]
    yes: bool,
    /// 输出结构化预览或写入结果
    #[arg(long)]
    json: bool,
}

fn parse_pick(raw: &str) -> Result<ProposalPick, String> {
    let (id, version) = raw
        .split_once(':')
        .filter(|(id, _)| !id.is_empty() && !id.contains(char::is_whitespace))
        .ok_or("请按 <方案ID>:<稿次> 指定每份方案")?;
    let version = version
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && version.bytes().all(|c| c.is_ascii_digit()))
        .ok_or("请使用从 1 开始的整数稿次")?;
    Ok(ProposalPick {
        proposal_id: id.to_owned(),
        version,
    })
}

pub(super) fn resolve(parts: &[MergePart], manual: Option<String>) -> Option<String> {
    manual.or_else(|| {
        parts
            .iter()
            .all(|part| part.choices.is_empty())
            .then(|| parts.iter().map(|part| part.text.as_str()).collect())
    })
}

#[derive(serde::Serialize)]
struct Preview<'a> {
    #[serde(flatten)]
    view: &'a JointPreview,
    resolved_title: Option<String>,
    resolved_content: Option<String>,
    missing: Vec<&'static str>,
}

impl Merge {
    pub(super) fn run(self, store: &ProjectMemory, mut out: impl Write) -> Result<()> {
        let selection = JointSelection {
            id: self.id,
            updated_at: self.updated_at.to_rfc3339(),
            picks: self.picks,
        };
        let view = store.preview_proposals(&selection)?;
        let title = resolve(&view.title, self.title).map(|s| s.trim().to_owned());
        let content = resolve(&view.content, self.content);
        let mut missing = Vec::new();
        for (flag, value) in [("--title", &title), ("--content", &content)] {
            if let Some(text) = value {
                ensure!(!text.trim().is_empty(), "{flag} 需要填写完整内容");
            } else {
                missing.push(flag);
            }
        }
        ensure!(
            title.as_ref() != Some(&view.current.title)
                || content.as_ref() != Some(&view.current.content),
            "合并结果与正式记忆相同，保留原方案。"
        );
        if !self.yes {
            let preview = Preview {
                view: &view,
                resolved_title: title,
                resolved_content: content,
                missing,
            };
            if self.json {
                serde_json::to_writer(&mut out, &preview)?;
                writeln!(out)?;
            } else {
                preview.write(out)?;
            }
            return Ok(());
        }
        ensure!(
            missing.is_empty(),
            "存在冲突，请用 {} 指定完整最终值。去掉 --yes 可查看各处差异。",
            missing.join(" 和 ")
        );
        // The store rechecks the official timestamp and each selected head
        // under its own lock before publishing or retiring any proposal.
        let entry = store.merge_proposals(
            selection.clone(),
            title.context("请填写合并后的标题")?,
            content.context("请填写合并后的正文")?,
            Actor::user("cli"),
        )?;
        if self.json {
            serde_json::to_writer(
                &mut out,
                &serde_json::json!({"selection":selection, "entry":entry}),
            )?;
            writeln!(out)?;
        } else {
            writeln!(
                out,
                "已将 {} 份方案合并至「{}」。查看来源  aris memory history {}",
                selection.picks.len(),
                entry.title,
                entry.id
            )?;
        }
        Ok(())
    }
}

pub(super) fn describe_joint(
    out: impl Write,
    view: &JointPreview,
    resolved_title: Option<String>,
    resolved_content: Option<String>,
) -> Result<()> {
    Preview {
        view,
        resolved_title,
        resolved_content,
        missing: vec![],
    }
    .write_items(out)
}

impl Preview<'_> {
    fn write_items(&self, mut out: impl Write) -> Result<()> {
        let view = self.view;
        writeln!(
            out,
            "合并预演  {} · 正式版 v{} · {}",
            view.current.id,
            view.current_version,
            view.current.updated_at.to_rfc3339()
        )?;
        let mut names = HashMap::new();
        for draft in &view.proposals {
            let head = draft.versions.first().context("方案缺少提交记录")?;
            let label = format!("{} ({}:{})", draft.name, draft.id, head.version);
            writeln!(
                out,
                "方案  {label} · 基线 v{} · {}",
                draft.base_version,
                actor_line(&head.actor)
            )?;
            names.insert(&draft.id, label);
        }
        for (field, parts, resolved) in [
            ("标题", &view.title, &self.resolved_title),
            ("正文", &view.content, &self.resolved_content),
        ] {
            if let Some(text) = resolved {
                writeln!(out, "\n合并后{field}\n{text}")?;
                continue;
            }
            writeln!(out, "\n{field}冲突 · 按原文顺序")?;
            let mut index = 0;
            for part in parts {
                if part.choices.is_empty() {
                    writeln!(out, "【自动合并】\n{}", part.text)?;
                    continue;
                }
                index += 1;
                writeln!(
                    out,
                    "【冲突 {index} · 当前正式版】\n{}",
                    fragment(&part.text)
                )?;
                for choice in &part.choices {
                    let sources = choice
                        .proposal_ids
                        .iter()
                        .map(|id| {
                            names
                                .get(id)
                                .map(String::as_str)
                                .context("找不到冲突片段的来源方案")
                        })
                        .collect::<Result<Vec<_>>>()?;
                    writeln!(
                        out,
                        "【冲突 {index} · {}】\n{}",
                        sources.join("、"),
                        fragment(&choice.text)
                    )?;
                }
            }
        }
        Ok(())
    }

    fn write(&self, mut out: impl Write) -> Result<()> {
        self.write_items(&mut out)?;
        if self.missing.is_empty() {
            writeln!(out, "\n尚未写入。核对后在原命令末尾加 --yes。")?;
        } else {
            writeln!(
                out,
                "\n尚未写入。请用 {} 填写完整字段，保留需要的自动合并段。",
                self.missing.join(" 和 ")
            )?;
        }
        Ok(())
    }
}

fn fragment(text: &str) -> &str {
    if text.is_empty() {
        "（此处为空）"
    } else {
        text
    }
}
