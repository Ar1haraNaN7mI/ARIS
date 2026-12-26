//! Only the renderer supplies a team ID. Tool calls derive it from their own
//! session. Both paths copy the payload from the committed project ledger.
use super::{origin::label, Actor, Entry};
use crate::{harness::Team, tunnel::TunnelMessage, Runtime};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CollaborationEvidence {
    pub kind: String,
    pub tunnel_id: String,
    pub message_id: String,
    pub related_id: String,
    pub topic: String,
    pub from_name: String,
    pub to_name: String,
    pub at: String,
}

impl CollaborationEvidence {
    pub(super) fn same_source(&self, other: &Self) -> bool {
        self.tunnel_id == other.tunnel_id
            && self.message_id == other.message_id
            && self.related_id == other.related_id
            && self.kind == other.kind
    }
}

fn optional_id<'a>(args: &'a Value, name: &str) -> Result<Option<&'a str>> {
    match &args[name] {
        Value::Null => Ok(None),
        Value::String(s) if s.trim().is_empty() => Ok(None),
        Value::String(s) => Ok(Some(s.trim())),
        _ => anyhow::bail!("{name} must be a string"),
    }
}

impl Runtime {
    pub fn save_collaboration_memory(
        &self,
        team_id: &str,
        tunnel_id: &str,
        message_id: &str,
        title: &str,
    ) -> Result<Entry> {
        let team = self.teams.read(team_id)?;
        let mut actor = Actor::user_team(&team, None);
        let content = self.collaboration_content(&team, tunnel_id, message_id, &mut actor)?;
        self.project_memory.save_as(title, &content, None, actor)
    }

    pub(super) fn memory_content(&self, args: &Value, actor: &mut Actor) -> Result<String> {
        let ids = (
            optional_id(args, "tunnel_id")?,
            optional_id(args, "message_id")?,
        );
        match ids {
            (None, None) => Ok(args["content"]
                .as_str()
                .context("content required")?
                .to_owned()),
            (Some(tunnel_id), Some(message_id)) => {
                let team = self.teams.read(
                    actor
                        .team_id
                        .as_deref()
                        .context("只有协作参与者可以引用原文")?,
                )?;
                let content = self.collaboration_content(&team, tunnel_id, message_id, actor)?;
                ensure!(
                    args["content"].is_null()
                        || args["content"]
                            .as_str()
                            .is_some_and(|s| s.is_empty() || s == content),
                    "引用协作原文时请将 content 留空，系统会直接保存原文和数据"
                );
                Ok(content)
            }
            _ => anyhow::bail!("tunnel_id 和 message_id 必须同时提供"),
        }
    }

    fn collaboration_content(
        &self,
        team: &Team,
        tunnel_id: &str,
        message_id: &str,
        actor: &mut Actor,
    ) -> Result<String> {
        ensure!(!team.archived, "请先恢复已归档的会话");
        let tunnel = team
            .tunnels
            .iter()
            .find(|t| t.id == tunnel_id)
            .context("当前会话中找不到此协作通道")?;
        let message = tunnel
            .messages
            .iter()
            .find(|m| m.id == message_id)
            .context("通道中找不到这条消息")?;
        let (kind, related, at) = match message.kind.as_str() {
            "proposal" => {
                let decision = tunnel
                    .decision
                    .as_ref()
                    .filter(|d| {
                        d.proposal_id == message.id
                            && d.text == message.text
                            && d.accepted_by.contains(&message.from)
                            && d.accepted_by.contains(&message.to)
                    })
                    .context("这条提案尚未得到双方确认")?;
                let accepted = tunnel
                    .messages
                    .iter()
                    .find(|m| {
                        m.kind == "accept"
                            && m.proposal_id.as_deref() == Some(&message.id)
                            && m.reply_to.as_deref() == Some(&message.id)
                            && m.seq > message.seq
                    })
                    .context("缺少对应的确认记录")?;
                ("decision", accepted, &decision.at)
            }
            "cowork_result" => {
                let invitation = tunnel
                    .messages
                    .iter()
                    .find(|m| {
                        m.kind == "cowork_invite"
                            && message.reply_to.as_deref() == Some(&m.id)
                            && m.seq < message.seq
                    })
                    .context("缺少对应的协作邀请")?;
                ensure!(
                    tunnel
                        .messages
                        .iter()
                        .rev()
                        .find(|m| {
                            m.seq < message.seq
                                && m.seq > invitation.seq
                                && m.reply_to.as_deref() == Some(&invitation.id)
                                && matches!(
                                    m.kind.as_str(),
                                    "cowork_accept" | "cowork_decline" | "cowork_result"
                                )
                        })
                        .is_some_and(|m| m.kind == "cowork_accept"
                            && m.session_id == message.session_id
                            && m.from == message.from
                            && m.to == message.to),
                    "缺少有效的接单记录"
                );
                ("cowork_result", invitation, &message.at)
            }
            _ => anyhow::bail!("请选择双方确认的提案或已交付的协作结果"),
        };
        ensure!(
            message.from != message.to
                && message.from == related.to
                && message.to == related.from
                && tunnel.participants.contains(&message.from)
                && tunnel.participants.contains(&message.to),
            "协作记录与参与者不匹配"
        );
        let member = |m: &TunnelMessage| {
            team.agents
                .iter()
                .find(|a| {
                    a.id == m.from
                        && a.session_id == m.session_id
                        && !m.session_id.is_empty()
                        && self.session_id_in_project(&m.session_id)
                })
                .context("协作来源已变更或不属于当前项目")
        };
        let from = member(message)?;
        let to = member(related)?;
        if actor.kind == "agent" {
            ensure!(
                [from, to]
                    .iter()
                    .any(|a| actor.session_id.as_ref() == Some(&a.session_id)
                        && actor.agent_id.as_ref() == Some(&a.id)),
                "只有协作参与者可以引用原文"
            );
        }
        actor.evidence = Some(CollaborationEvidence {
            kind: kind.into(),
            tunnel_id: tunnel.id.clone(),
            message_id: message.id.clone(),
            related_id: related.id.clone(),
            topic: label(&tunnel.topic).unwrap_or_else(|| "协作记录".into()),
            from_name: label(&from.name).unwrap_or_else(|| "发起方".into()),
            to_name: label(&to.name).unwrap_or_else(|| "接收方".into()),
            at: at.clone(),
        });
        let mut content = message.text.clone();
        if let Some(data) = &message.data {
            if !content.is_empty() {
                content.push_str("\n\n");
            }
            content.push_str(&serde_json::to_string_pretty(data)?);
        }
        Ok(content)
    }
}
