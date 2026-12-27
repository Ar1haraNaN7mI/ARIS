//! Resolve the publication being rated. Never infer an author's model from
//! the current profile or from a later reply in the same conversation.
use crate::{
    harness::{admin_workers, Team},
    synthesis::{self, DeliverySource},
    Runtime, Session, SessionEvent,
};
use anyhow::Result;
use aris_llm::AttemptStatus;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
pub(super) mod tests;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Resolved {
    pub(super) session_id: String,
    pub(super) run_id: String,
    pub(super) turn_id: String,
    pub(super) model: String,
    pub(super) category: String,
    pub(super) revision: String,
}

pub(super) fn resolve(rt: &Runtime, team: &Team, agent_id: &str) -> Result<Option<Resolved>> {
    if team.archived || team.status != "completed" || agent_id.is_empty() {
        return Ok(None);
    }
    let Some(agent) = admin_workers(team).find(|a| a.id == agent_id) else {
        return Ok(None);
    };
    if agent.session_id.is_empty()
        || agent.session_id.contains(['/', '\\', ':'])
        || agent.session_id.contains("..")
        || team
            .agents
            .iter()
            .filter(|a| a.id == agent_id || a.session_id == agent.session_id)
            .count()
            != 1
    {
        return Ok(None);
    }
    // Recheck the immutable publication, latest task/run, dependencies,
    // current files, tunnel decisions and project memory versions.
    let Some((source, at)) = synthesis::reusable_result(rt, team, agent)? else {
        return Ok(None);
    };
    let (Some(run), Some(task)) = (
        source.run_id.as_ref(),
        source.task_id.as_deref().and_then(|id| rt.tasks.task(id)),
    ) else {
        return Ok(None);
    };
    if task
        .owner
        .as_ref()
        .and_then(|o| o.parent_session_id.as_ref())
        == Some(&source.session_id)
        || agent.files.len() != source.artifacts.len()
        || source.artifacts.iter().any(|file| file.reused)
    {
        // A rating covers the entire publication. It cannot assign credit
        // for an untouched document created by a different turn.
        return Ok(None);
    }
    let Some(category) = super::brief_category(&task.goal.outcome, agent_id) else {
        return Ok(None);
    };
    let inspect = |chat: &Session| {
        if chat.id != source.session_id || chat.archived || !rt.session_in_project(chat) {
            return None;
        }
        worker_model(chat, &source)
    };
    let model = if let Some(chat) = rt.sessions.get(&source.session_id) {
        inspect(&chat.read())
    } else {
        rt.sessions
            .durable_snapshot(&source.session_id)?
            .as_ref()
            .and_then(inspect)
    };
    let Some(model) = model else {
        return Ok(None);
    };
    // Hash the same owner snapshot inspected above, without loading it a
    // second time. No answer, file contents or paths enter the feedback log.
    let mut digest = Sha256::new();
    digest.update(rt.workspace_root.as_os_str().as_encoded_bytes());
    serde_json::to_writer(&mut digest, &(&team.id, &source, at, &model, category))?;
    Ok(Some(Resolved {
        run_id: run.clone(),
        session_id: source.session_id,
        turn_id: source.turn_id,
        model,
        category: category.into(),
        revision: format!("{:x}", digest.finalize()),
    }))
}

fn worker_model(chat: &Session, source: &DeliverySource) -> Option<String> {
    let mut active = false;
    let mut ended = false;
    let mut answer = None;
    let mut writes = HashSet::new();
    let mut attempts = HashMap::<&str, u32>::new();
    let mut authored = None;
    for event in &chat.events {
        match event {
            SessionEvent::TurnStart { id, .. } => {
                if active || (ended && id == &source.turn_id) {
                    return None;
                }
                active = id == &source.turn_id;
            }
            SessionEvent::TurnEnd { id, .. } => {
                if active != (id == &source.turn_id) {
                    return None;
                }
                ended |= active;
                active = false;
            }
            SessionEvent::ModelReceipt {
                turn_id, receipt, ..
            } if turn_id == &source.turn_id && receipt.stage == "worker" => {
                let transport = &receipt.transport;
                if !active || transport.call_id.is_empty() {
                    return None;
                }
                let count = attempts.entry(&transport.call_id).or_default();
                *count = count.checked_add(1)?;
                if transport.attempt != *count {
                    return None;
                }
                if transport.status == AttemptStatus::Success {
                    let model = receipt.usage.requested_model.as_deref()?;
                    if model.is_empty()
                        || model.contains("://")
                        || model.chars().any(|c| c.is_control() || c.is_whitespace())
                        || crate::project_memory::sensitive(model)
                        || authored.is_some_and(|name| name != model)
                    {
                        return None;
                    }
                    authored = Some(model);
                }
            }
            SessionEvent::AssistantMessage { id, text, .. }
                if active && !text.trim().is_empty() =>
            {
                answer = Some((id, text));
            }
            SessionEvent::ToolCall { .. } if active => answer = None,
            SessionEvent::ToolResult { id, ok: true, .. } if active => {
                writes.insert(id);
            }
            _ => {}
        }
    }
    let expected = (!source.text.is_empty()).then_some((&source.event_id, &source.text));
    if !ended
        || answer != expected
        || source
            .artifacts
            .iter()
            .any(|a| !writes.contains(&a.event_id))
    {
        return None;
    }
    authored.map(str::to_owned)
}
