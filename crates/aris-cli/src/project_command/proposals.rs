//! Proposals stay local to the current project's memory store. A merge is
//! bound to both the reviewed note timestamp and the reviewed proposal head.
use super::actor_line;
use anyhow::{ensure, Context, Result};
use aris_core::project_memory::{Actor, MergeInput, ProjectMemory, ProposalInput, ProposalView};
use chrono::{DateTime, Utc};
use std::io::Write;

#[cfg(test)]
mod tests;

pub(super) fn load_view(
    store: &ProjectMemory,
    id: &str,
    proposal_id: Option<&str>,
) -> Result<ProposalView> {
    match proposal_id {
        Some(key) => store.proposal_by_id(id, key),
        None => store.proposals(id).with_context(|| {
            format!(
                "无法完整读取方案列表。请用 aris memory inbox 查看可读方案，再用 aris memory proposals {id} --proposal-id <方案ID> 单独核对。"
            )
        }),
    }
}

#[derive(clap::Args, Debug, Clone)]
pub(crate) struct Submit {
    /// 正式记忆 ID，见 aris memory list
    id: String,
    /// 方案名，同一条记忆下唯一
    name: String,
    title: String,
    content: String,
    /// 修改已有方案，需同时指定 --version
    #[arg(long, requires = "version")]
    proposal_id: Option<String>,
    /// 方案最新版本号
    #[arg(long, requires = "proposal_id", value_parser = clap::value_parser!(u64).range(1..))]
    version: Option<u64>,
    /// 指定已核对的正式记忆时间戳，默认使用命令启动时读取的当前版本
    #[arg(long, value_name = "RFC3339")]
    updated_at: Option<DateTime<Utc>>,
    /// 加入或移动到指定分支。传空字符串移出分支，省略时保留原归属
    #[arg(long, value_name = "NAME")]
    branch: Option<String>,
    /// 输出本条记忆及待合并方案
    #[arg(long)]
    json: bool,
}

impl Submit {
    pub(super) fn run(
        self,
        store: &ProjectMemory,
        current: impl FnOnce(&str) -> Result<String>,
    ) -> Result<()> {
        let updated_at = match self.updated_at {
            Some(time) => time.to_rfc3339(),
            None => current(&self.id)?,
        };
        let name = self.name.trim().to_lowercase();
        let view = store.propose_in_branch(
            ProposalInput {
                id: self.id,
                updated_at,
                name: self.name,
                title: self.title,
                content: self.content,
                proposal_id: self.proposal_id.clone(),
                version: self.version,
            },
            Actor::user("cli"),
            self.branch.as_deref(),
        )?;
        if self.json {
            return write_view(std::io::stdout().lock(), &view, true);
        }
        let proposal = view.proposals.iter().find(|p| match &self.proposal_id {
            Some(id) => p.id == *id,
            None => p.name.trim().to_lowercase() == name,
        });
        if let Some((p, head)) = proposal.and_then(|p| Some((p, p.versions.first()?))) {
            println!(
                "已提交方案 {} ({}) v{}，正式记忆未变。",
                p.name, p.id, head.version
            );
            if let Some(branch) = &p.branch {
                println!("所属分支  {branch}");
            } else if self.branch.is_some() {
                println!("当前方案未加入分支。");
            }
        } else {
            println!("方案已提交，正式记忆未变。");
        }
        println!("查看对比  aris memory proposals {}", view.current.id);
        Ok(())
    }
}

#[derive(clap::Args, Debug, Clone)]
pub(crate) struct Merge {
    id: String,
    proposal_id: String,
    /// 已核对的方案最新版本号
    #[arg(value_parser = clap::value_parser!(u64).range(1..))]
    version: u64,
    /// 正式记忆时间戳，见 aris memory proposals <ID>
    #[arg(long, value_name = "RFC3339")]
    updated_at: DateTime<Utc>,
    /// 合并后的标题。默认用预览值，标题冲突时须指定
    #[arg(long)]
    title: Option<String>,
    /// 合并后的正文。默认用预览值，正文冲突时须指定
    #[arg(long)]
    content: Option<String>,
    /// 确认写入正式记忆，省略时仅预演
    #[arg(long)]
    yes: bool,
}

impl Merge {
    fn request(self, view: &ProposalView) -> Result<MergeInput> {
        let id = &self.id;
        let compare = format!(
            "aris memory proposals {id} --proposal-id {}",
            self.proposal_id
        );
        ensure!(
            view.current.id == *id && view.current.updated_at == self.updated_at,
            "正式记忆已更新，合并预览已过期。请重新查看 {compare}"
        );
        let proposal = view
            .proposals
            .iter()
            .find(|p| p.id == self.proposal_id)
            .context("未找到待合并方案，请用 aris memory inbox 刷新列表")?;
        ensure!(
            proposal
                .versions
                .first()
                .is_some_and(|v| v.version == self.version),
            "方案版本已过期，请重新查看 {compare}"
        );
        let preview = &proposal.preview;
        let mut missing = Vec::new();
        for field in &preview.conflicts {
            let value = match field.as_str() {
                "title" => &self.title,
                "content" => &self.content,
                _ => anyhow::bail!("当前客户端无法识别方案冲突字段，请更新 ARIS。"),
            };
            if value.as_deref().is_none_or(|s| s.trim().is_empty()) {
                missing.push(format!("--{field}"));
            }
        }
        ensure!(
            missing.is_empty(),
            "合并有冲突，请用 {} 指定最终值。查看差异  {compare}",
            missing.join(" 和 ")
        );
        let title = self.title.unwrap_or_else(|| preview.title.clone());
        let content = self.content.unwrap_or_else(|| preview.content.clone());
        ensure!(
            !title.trim().is_empty() && !content.trim().is_empty(),
            "标题和正文都需要填写"
        );
        ensure!(
            title.trim() != view.current.title || content != view.current.content,
            "合并结果与正式记忆相同。保留当前版本可用 aris memory discard-proposal 丢弃该方案。"
        );
        Ok(MergeInput {
            id: self.id,
            updated_at: self.updated_at.to_rfc3339(),
            proposal_id: self.proposal_id,
            version: self.version,
            title: title.trim().to_owned(),
            content,
        })
    }

    pub(super) fn run(self, store: &ProjectMemory) -> Result<()> {
        let view = load_view(store, &self.id, Some(&self.proposal_id))?;
        let yes = self.yes;
        let request = self.request(&view)?;
        if !yes {
            println!(
                "合并预演 · 正式记忆 v{} · 方案 {} v{}\n标题    {}\n正文\n{}\n\n尚未写入。核对后在原命令末尾加 --yes。",
                view.current_version, request.proposal_id, request.version, request.title, request.content
            );
            return Ok(());
        }
        // The store checks both versions again under its write lock.
        let entry = store.merge_proposal(request, Actor::user("cli"))?;
        println!(
            "已合并至 {}。查看来源  aris memory history {}",
            entry.title, entry.id
        );
        Ok(())
    }
}

pub(super) fn write_view(mut out: impl Write, view: &ProposalView, json: bool) -> Result<()> {
    if json {
        serde_json::to_writer(&mut out, view)?;
        writeln!(out)?;
        return Ok(());
    }
    let current = &view.current;
    let stamp = current.updated_at.to_rfc3339();
    writeln!(
        out,
        "正式记忆  {}  v{}  {stamp}",
        current.id, view.current_version
    )?;
    writeln!(out, "标题    {}\n正文\n{}", current.title, current.content)?;
    if view.proposals.is_empty() {
        writeln!(
            out,
            "\n暂无待合并方案。新建方案  aris memory propose {} <方案名> <标题> <正文>",
            current.id
        )?;
        return Ok(());
    }
    for p in &view.proposals {
        let head = p.versions.first().context("方案缺少提交记录")?;
        writeln!(
            out,
            "\n方案  {} ({}) · 最新 v{}",
            p.name, p.id, head.version
        )?;
        if let Some(branch) = &p.branch {
            writeln!(out, "所属分支  {branch}")?;
        }
        writeln!(
            out,
            "基线 v{}  {}\n{}",
            p.base_version, p.base.title, p.base.content
        )?;
        for v in &p.versions {
            writeln!(
                out,
                "\n提交 v{}  {}  {}",
                v.version,
                v.updated_at.to_rfc3339(),
                actor_line(&v.actor)
            )?;
            if let Some(branch) = &v.branch {
                writeln!(out, "投稿时分支  {branch}")?;
            }
            writeln!(out, "标题    {}\n正文\n{}", v.title, v.content)?;
        }
        writeln!(out, "\n合并预览")?;
        if p.preview.conflicts.is_empty() {
            writeln!(out, "无冲突")?;
        } else {
            for field in &p.preview.conflicts {
                let label = match field.as_str() {
                    "title" => "标题",
                    "content" => "正文",
                    _ => field,
                };
                writeln!(out, "{label}冲突，请用 --{field} 指定最终值")?;
            }
        }
        writeln!(
            out,
            "标题    {}\n正文\n{}",
            p.preview.title, p.preview.content
        )?;
        writeln!(
            out,
            "预演  aris memory merge-proposal {} {} {} --updated-at {stamp}",
            current.id, p.id, head.version
        )?;
    }
    Ok(())
}
