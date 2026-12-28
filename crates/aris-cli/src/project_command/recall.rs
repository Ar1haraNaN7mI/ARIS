//! One local preview for the CLI and desktop. Resolve the exact sender from
//! the project's ledger, never from a role name, a title or a session prefix.
use anyhow::{ensure, Context, Result};
use aris_core::{
    harness::{admin_workers, chat_memory_query, worker_memory_query},
    project_memory::{RecallPreview, RecallQuery, RecallReason},
    Runtime, Session,
};
use clap::Args;
use serde::Serialize;
use std::{io::Write, path::Path};

#[derive(Debug, Clone, Args)]
pub struct Options {
    /// 准备发送的消息。省略所有 ID 时按新会话预览
    query: String,
    #[command(flatten)]
    target: Target,
    /// 输出和桌面端相同的 JSON
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Args, Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    /// 协作会话的完整 ID。只指定团队时按 Admin 预览
    #[arg(long = "team", value_name = "ID")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// 团队中的智能体 ID。默认使用该智能体当前所在的会话
    #[arg(long = "agent", value_name = "ID", requires = "team_id")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    /// 普通聊天的完整 ID，或与 --team 和 --agent 一起核对智能体会话
    #[arg(long = "session", value_name = "ID")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Preview<'a> {
    workspace: &'a Path,
    #[serde(flatten)]
    target: Target,
    #[serde(flatten)]
    recall: RecallPreview,
}

fn check_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.trim() == id
            && id != "."
            && !id.contains("..")
            && !id.contains(['/', '\\', ':'])
            && !id.chars().any(char::is_control),
        "请使用完整的会话、团队或智能体 ID"
    );
    Ok(())
}

fn inspect<T>(rt: &Runtime, id: &str, read: impl FnOnce(&Session) -> T) -> Result<T> {
    check_id(id)?;
    let chat = rt.sessions.inspect_session(id).context("找不到该会话")?;
    let session = chat.read();
    ensure!(
        session.id == id && rt.session_in_project(&session) && !session.archived,
        "请选择当前项目中未归档的会话"
    );
    Ok(read(&session))
}

impl Target {
    fn query(&mut self, rt: &Runtime, text: &str) -> Result<RecallQuery> {
        ensure!(!text.trim().is_empty(), "请输入准备发送的消息");
        for id in [&self.team_id, &self.agent_id, &self.session_id]
            .into_iter()
            .flatten()
        {
            check_id(id)?;
        }
        let Some(team_id) = &self.team_id else {
            ensure!(self.agent_id.is_none(), "请同时指定智能体所属的团队");
            let Some(id) = &self.session_id else {
                return Ok(RecallQuery::plain(text));
            };
            // An inspection runtime leaves a never-used teams directory absent.
            let owned = rt.tasks.is_team_session(id)
                || (rt.workspace_outer.join("teams").try_exists()? && rt.teams.owns_session(id)?);
            ensure!(!owned, "团队会话请指定所属团队和对应的智能体");
            return inspect(rt, id, |session| chat_memory_query(session, text));
        };

        let team = rt
            .teams
            .inspection(rt, team_id)
            .context("在当前项目中找不到该团队")?;
        ensure!(!team.archived, "请选择未归档的团队");
        let Some(agent_id) = &self.agent_id else {
            ensure!(
                self.session_id.is_none(),
                "预览 Admin 只需指定团队，预览智能体请补充智能体 ID"
            );
            if let Some(admin) = &team.admin {
                inspect(rt, &admin.session_id, |_| ())?;
            }
            return Ok(RecallQuery::admin(text, &team.goal));
        };

        let mut workers = admin_workers(&team).filter(|a| a.id == *agent_id);
        let worker = workers.next().context("该智能体不属于此团队")?;
        ensure!(
            workers.next().is_none()
                && team
                    .agents
                    .iter()
                    .filter(|a| a.session_id == worker.session_id)
                    .count()
                    == 1,
            "无法确定智能体与会话的对应关系"
        );
        if let Some(id) = &self.session_id {
            ensure!(*id == worker.session_id, "智能体会话已变更，请重新选择");
        }
        inspect(rt, &worker.session_id, |_| ())?;
        self.session_id = Some(worker.session_id.clone());
        Ok(worker_memory_query(&team, worker, text))
    }

    pub(crate) fn preview<'a>(mut self, rt: &'a Runtime, text: &str) -> Result<Preview<'a>> {
        let query = self.query(rt, text)?;
        Ok(Preview {
            workspace: &rt.workspace_root,
            target: self,
            recall: rt.preview_recall(&query).context("项目记忆暂时无法读取")?,
        })
    }
}

fn reason_label(reason: &RecallReason) -> &'static str {
    match reason {
        RecallReason::Id => "指定记忆",
        RecallReason::Title => "标题匹配",
        RecallReason::Content => "正文匹配",
        RecallReason::Concept => "同义或跨语言匹配",
        RecallReason::ProjectAlias => "项目缩写",
        RecallReason::Merged => "合并前的记忆",
        RecallReason::Background => "会话或任务背景",
        RecallReason::Recent => "最近更新",
        RecallReason::Required => "任务必读",
        RecallReason::Pinned => "当前版本常驻",
        RecallReason::Recalled => "已淡出，本轮直接命中",
    }
}

impl Options {
    pub(crate) fn run(self, runtime: &Runtime, mut out: impl Write) -> Result<()> {
        let view = self.target.preview(runtime, &self.query)?;
        if self.json {
            serde_json::to_writer_pretty(&mut out, &view)?;
            writeln!(out)?;
            return Ok(());
        }
        let recall = view.recall;
        if !recall.enabled {
            writeln!(out, "项目记忆读取已关闭。")?;
        } else if recall.items.is_empty() {
            writeln!(out, "本次未选中项目记忆。")?;
        } else {
            writeln!(
                out,
                "预计使用 {} 条项目记忆，共 {} 条",
                recall.items.len(),
                recall.total
            )?;
            for item in recall.items {
                let reasons = item
                    .reasons
                    .iter()
                    .map(reason_label)
                    .collect::<Vec<_>>()
                    .join("、");
                let flag = if item.needs_confirmation {
                    " · 待确认"
                } else {
                    ""
                };
                writeln!(
                    out,
                    "{} · v{} · {}{flag}\n  {}  {}",
                    item.title,
                    item.version,
                    reasons,
                    item.id,
                    item.updated_at.to_rfc3339()
                )?;
            }
        }
        Ok(())
    }
}
