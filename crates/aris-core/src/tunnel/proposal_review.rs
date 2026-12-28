//! A review is a receipt for one peer's pending draft. It neither edits the
//! proposal nor requests another worker turn. The team ledger stores IDs only.
use super::{
    append, id, now, optional_text, selected_for_run, text, wire, Actor, AgentTunnel, Runtime,
    Team, TeamAgent, TeamStore, MAX_TUNNELS,
};
use crate::project_memory::{self, Proposal};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

mod delivery;
pub(crate) use delivery::{Delivery, Reads};

#[cfg(test)]
mod tests;

pub(super) const TAG: &str = "aris.proposal_review";
const TOPIC: &str = "方案审阅";
const STALE: &str = "当前方案、稿次或参与者已变化，请重新核对。";
const UNREAD: &str = "请先在本轮使用 project_memory_search 查阅这份方案的指定稿次。";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Read {
    id: String,
    proposal_id: String,
    version: u64,
    updated_at: DateTime<Utc>,
    author_id: String,
    author_session_id: String,
    session_id: String,
    turn_id: String,
}

impl Read {
    fn from_proposal(
        reader: &project_memory::Actor,
        note: &str,
        proposal: &Proposal,
    ) -> Option<Self> {
        let latest = proposal.versions.first()?;
        let author = &latest.actor;
        let team_id = reader.team_id.as_deref()?;
        let session = reader.session_id.as_deref()?;
        let role = reader.agent_id.as_deref()?;
        let author_id = author.agent_id.as_deref()?;
        let author_session = author.session_id.as_deref()?;
        if reader.kind != "agent"
            || reader.via != "team"
            || role == author_id
            || session == author_session
            || !proposal.versions.iter().all(|v| {
                v.actor.kind == "agent"
                    && v.actor.via == "team"
                    && v.actor.team_id.as_deref() == Some(team_id)
                    && v.actor.agent_id == author.agent_id
                    && v.actor.session_id == author.session_id
            })
        {
            return None;
        }
        Some(Self {
            id: note.into(),
            proposal_id: proposal.id.clone(),
            version: latest.version,
            updated_at: latest.updated_at,
            author_id: author_id.into(),
            author_session_id: author_session.into(),
            session_id: session.into(),
            turn_id: reader.turn_id.clone()?,
        })
    }

    fn validate(&self, team: &Team, actor: &Actor) -> Result<()> {
        ensure!(
            !team.archived
                && team.status == "running"
                && team.id == actor.team_id
                && self.turn_id == actor.turn_id
                && !self.turn_id.is_empty()
                && self.session_id == actor.session_id
                && self.author_id != actor.agent_id
                && self.author_session_id != actor.session_id,
            STALE
        );
        let reader = role(team, &actor.agent_id, &actor.session_id)?;
        let author = role(team, &self.author_id, &self.author_session_id)?;
        ensure!(
            selected_for_run(team, reader)
                && reader.status == "running"
                && reader.task_id.as_deref() == Some(&actor.task_id)
                && reader.run_id.as_ref().is_none_or(|r| *r == actor.run_id)
                && reader.subagent_id != author.subagent_id,
            STALE
        );
        Ok(())
    }
}

fn role<'a>(team: &'a Team, id: &str, session: &str) -> Result<&'a TeamAgent> {
    let mut rows = team
        .agents
        .iter()
        .filter(|a| a.id == id || a.session_id == session);
    let found = rows.next().context(STALE)?;
    ensure!(
        !id.is_empty()
            && !session.is_empty()
            && found.id == id
            && found.session_id == session
            && rows.next().is_none()
            && found.subagent_id.as_ref().is_some_and(|s| !s.is_empty())
            && team
                .admin
                .as_ref()
                .is_none_or(|admin| admin.session_id != session),
        STALE
    );
    Ok(found)
}

/// The proof goes only to the native loop, never into the model-facing result.
pub(crate) fn read_proof(
    reader: &project_memory::Actor,
    note: &str,
    proposal: &Proposal,
) -> Option<Value> {
    let read = Read::from_proposal(reader, note, proposal)?;
    Some(json!({"reader":reader.agent_id,"team":reader.team_id,"row":read}))
}

/// Called only after verifying the outgoing request and releasing the session
/// lock. Never hold this lock when taking a team transaction.
pub(crate) fn record_read(rt: &Runtime, session: &str, turn: &str, proof: Value) {
    let data = &proof["draft_read"];
    let Ok(read) = serde_json::from_value::<Read>(data["row"].clone()) else {
        return;
    };
    if read.session_id != session || read.turn_id != turn {
        return;
    }
    let save = || -> Result<()> {
        let actor = super::actor(rt, session)?;
        ensure!(
            data["team"] == actor.team_id && data["reader"] == actor.agent_id,
            STALE
        );
        let row = serde_json::to_string(&read)?;
        rt.teams.mutate(&actor.team_id, |team| {
            read.validate(team, &actor)?;
            if !team.events.iter().any(|event| {
                event.kind == "proposal_read"
                    && event.agent_id.as_ref() == Some(&actor.agent_id)
                    && event.message == row
            }) {
                TeamStore::event(team, Some(&actor.agent_id), "proposal_read", &row);
            }
            Ok(())
        })?;
        Ok(())
    };
    if let Err(error) = save() {
        tracing::warn!(%error, "Could not record draft read");
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    id: String,
    proposal_id: String,
    version: u64,
    verdict: String,
}

pub(super) fn review(rt: &Runtime, actor: &Actor, args: &Value) -> Result<Value> {
    ensure!(
        rt.memory_access().0 && rt.permissions.read().allows_tool(project_memory::SEARCH),
        "当前无法审阅项目记忆方案"
    );
    let input: Input = serde_json::from_value(args["data"].clone())
        .context("data 需要包含 id、proposal_id、version 和 verdict")?;
    let feedback = text(args, "text")?;
    ensure!(
        matches!(input.verdict.as_str(), "approve" | "revise" | "question"),
        "verdict 请选择 approve、revise 或 question"
    );
    ensure!(
        args["expects_reply"] != true
            && args["resume_on_reply"] != true
            && optional_text(args, "reply_to").is_none()
            && optional_text(args, "tunnel_id").is_none(),
        "方案审阅自动通知原作者，无需指定通道或请求回复。"
    );
    // Resolve the open turn before taking the team lock. The persisted read
    // must match this same reviewer, writer and frozen version timestamp.
    let reader = rt.memory_agent_actor(&actor.session_id);
    ensure!(
        reader.team_id.as_ref() == Some(&actor.team_id)
            && reader.agent_id.as_ref() == Some(&actor.agent_id)
            && reader.turn_id.as_ref() == Some(&actor.turn_id),
        STALE
    );
    let mut receipt = None;
    let mut notes = None;
    rt.teams.mutate(&actor.team_id, |team| {
        let read = team
            .events
            .iter()
            .rev()
            .filter(|e| e.kind == "proposal_read" && e.agent_id.as_ref() == Some(&actor.agent_id))
            .filter_map(|e| serde_json::from_str::<Read>(&e.message).ok())
            .find(|r| {
                r.id == input.id
                    && r.proposal_id == input.proposal_id
                    && r.version == input.version
                    && r.session_id == actor.session_id
                    && r.turn_id == actor.turn_id
            })
            .context(UNREAD)?;
        read.validate(team, actor)?;
        ensure!(
            optional_text(args, "to").is_none_or(|to| to == read.author_id),
            STALE
        );
        // Team -> notes. Hold the note guard until the team write commits,
        // so a concurrent edit, discard or merge cannot slip in between.
        let (guard, view) = rt
            .project_memory
            .locked_proposal(&read.id, &read.proposal_id)?;
        notes = Some(guard);
        let head = view.proposals.first().context(STALE)?;
        ensure!(
            Read::from_proposal(&reader, &view.current.id, head).as_ref() == Some(&read),
            STALE
        );
        receipt = Some(publish(team, actor, &read, &input.verdict, feedback)?);
        Ok(())
    })?;
    drop(notes);
    receipt.context(STALE)
}

fn publish(
    team: &mut Team,
    actor: &Actor,
    read: &Read,
    verdict: &str,
    feedback: &str,
) -> Result<Value> {
    let data = json!({"type":TAG,"id":read.id,"proposal_id":read.proposal_id,
        "version":read.version,"updated_at":read.updated_at,"verdict":verdict});
    let mut record = serde_json::to_value(read)?;
    record["verdict"] = json!(verdict);
    let mut prior = None;
    for (i, tunnel) in team.tunnels.iter().enumerate() {
        for (j, msg) in tunnel.messages.iter().enumerate() {
            let Some(meta) = &msg.data else { continue };
            if msg.from == actor.agent_id
                && msg.session_id == actor.session_id
                && msg.turn_id == actor.turn_id
                && meta["type"] == TAG
                && meta["id"] == read.id
                && meta["proposal_id"] == read.proposal_id
                && meta["version"] == read.version
            {
                ensure!(
                    msg.to == read.author_id
                        && msg.kind == "notice"
                        && meta == &data
                        && msg.text == feedback
                        && prior.is_none(),
                    "本轮已经对这份稿件提交过意见。"
                );
                prior = Some((i, j));
            }
        }
    }
    let (i, j) = if let Some(pair) = prior {
        pair
    } else {
        let author = role(team, &read.author_id, &read.author_session_id)?;
        let selected = selected_for_run(team, author)
            && !matches!(author.status.as_str(), "failed" | "cancelled");
        let existing = team.tunnels.iter().position(|t| {
            selected
                && t.status == "open"
                && t.topic == TOPIC
                && t.participants.contains(&actor.agent_id)
                && t.participants.contains(&read.author_id)
        });
        let i = if let Some(i) = existing {
            i
        } else {
            ensure!(team.tunnels.len() < MAX_TUNNELS, "团队协作通道数已达上限");
            let at = now();
            team.tunnels.push(AgentTunnel {
                id: id(),
                participants: [actor.agent_id.clone(), read.author_id.clone()],
                topic: TOPIC.into(),
                status: "open".into(),
                messages: vec![],
                decision: None,
                close_reason: None,
                created_at: at.clone(),
                updated_at: at,
            });
            team.tunnels.len() - 1
        };
        let tunnel = &mut team.tunnels[i];
        let j = tunnel.messages.len();
        append(
            tunnel,
            actor,
            "notice",
            wire::Body {
                text: feedback.into(),
                data: Some(data.clone()),
            },
            None,
            false,
        )?;
        if !selected {
            // The exception authorizes just this notice. No subsequent send
            // by tunnel ID can address a role outside this dispatch.
            tunnel.status = "closed".into();
            tunnel.close_reason = Some("已将审阅意见留给本轮未派工的作者".into());
        }
        (i, j)
    };
    let tunnel = &team.tunnels[i];
    let mut result = wire::receipt(tunnel, Some(j));
    for (key, value) in data.as_object().context(STALE)? {
        result[key] = value.clone();
    }
    result["duplicate"] = json!(prior.is_some());
    for (key, value) in [
        ("tunnel_id", &tunnel.id),
        ("message_id", &tunnel.messages[j].id),
    ] {
        result[key] = json!(value);
        record[key] = json!(value);
    }
    if prior.is_some() {
        ensure!(
            team.events.iter().any(|e| e.kind == "proposal_review"
                && e.agent_id.as_ref() == Some(&actor.agent_id)
                && serde_json::from_str::<Value>(&e.message).is_ok_and(|v| v == record)),
            STALE
        );
    } else {
        TeamStore::event(
            team,
            Some(&actor.agent_id),
            "proposal_review",
            &record.to_string(),
        );
    }
    Ok(result)
}
