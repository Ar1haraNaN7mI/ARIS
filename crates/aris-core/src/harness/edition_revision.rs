//! A revision is a new publication by the original worker. A failed preflight
//! must leave the old publication, queue and user messages untouched.
use super::{apply_queued_messages, consultation, now, Preparation, Team, TeamMessage, TeamStore};
use crate::{project_results, Runtime};
use anyhow::{ensure, Context, Result};
use std::sync::Arc;
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug)]
pub struct EditionRevision {
    pub agent_id: String,
    pub session_id: String,
    pub run_id: String,
    pub profile_id: String,
    pub current_id: String,
    pub current_turn: String,
    pub message: String,
    pub request_id: String,
}

const STALE: &str = "原作者、模型或交付已变化，请重新核对修订清单。";

/// Only the server-generated event marks a checklist as a one-time assignment.
/// Keep its message in the audit log, but retire it from future model briefs
/// after the author publishes or a new assignment supersedes an unfinished one.
pub(super) fn retired<'a>(team: &'a Team, author: &str) -> std::collections::HashSet<&'a str> {
    let mut ids = std::collections::HashSet::new();
    let mut active = None;
    let mut waiting = false;
    for event in &team.events {
        let target = event.agent_id.as_deref();
        if target.is_some_and(|id| id != author) {
            continue;
        }
        match event.kind.as_str() {
            "edition_revision" | "review_followup" | "branch_schedule" if target.is_some() => {
                ids.insert(event.message.as_str());
                active = Some(event.message.as_str());
                waiting = false;
            }
            _ if active.is_none() => continue,
            "agent_finished" if target.is_some() => {
                if event.message.ends_with(": completed") {
                    active = None;
                }
                waiting = event.message.ends_with(": waiting_input");
            }
            // An interrupted controller may recover an MCP checkpoint before
            // it can persist the worker's own finish event.
            "waiting_input" => waiting = true,
            "agent_started" if target.is_some() => waiting = false,
            "user_message" if !waiting => active = None,
            "dependency_refresh" | "handoff" | "consultation_requested" => active = None,
            _ => {}
        }
    }
    if let Some(id) = active {
        // Admin assignments are not user_message events. An admin dispatch
        // for a different worker must not discard a retryable checklist.
        let reassigned = team
            .messages
            .iter()
            .rev()
            .take_while(|m| m.id != id)
            .any(|m| {
                !m.queued
                    && m.source.as_deref() == Some("admin")
                    && m.agent_id.as_deref() == Some(author)
            });
        if !reassigned {
            ids.remove(id);
        }
    }
    ids
}

/// Resolve once when the primary turn starts. The role can fail on an
/// unrelated task later, so its current status is not a receipt for this turn.
pub(super) fn active_branch<'a>(team: &'a Team, author: &str) -> Option<&'a str> {
    let assigned = team.events.iter().rev().find(|e| {
        e.kind == "branch_schedule" && e.agent_id.as_deref() == Some(author)
    })?.message.as_str();
    if retired(team, author).contains(assigned) {
        return None;
    }
    Some(assigned)
}

impl TeamStore {
    pub fn start_edition_revision(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        revision: &EditionRevision,
    ) -> Result<Team> {
        ensure!(
            Uuid::parse_str(&revision.request_id).is_ok_and(
                |key| key.get_version_num() == 4 && key.to_string() == revision.request_id
            ) && !revision.message.trim().is_empty(),
            "请指定本次修订编号和修订要求。"
        );
        self.inspection(&runtime, id)?;
        let lease = self.run_lock(id)?;
        self.start_with_preview(
            runtime,
            id,
            lease.into(),
            Preparation::Edition(revision),
            None,
            None,
        )
    }
}

impl EditionRevision {
    // Called once on a private copy before resolving profiles and once in the
    // ledger transaction. Both checks hold the controller and artifact leases.
    pub(super) fn stage(&self, rt: &Runtime, team: &mut Team) -> Result<()> {
        ensure!(
            !team.messages.iter().any(|m| m.id == self.request_id)
                && !team
                    .events
                    .iter()
                    .any(|e| e.kind == "edition_revision" && e.message == self.request_id),
            "这份修订清单已派给原作者，请查看原会话。"
        );
        ensure!(
            !team.archived
                && team.status == "completed"
                && team
                    .admin
                    .as_ref()
                    .is_none_or(|a| a.phase != "planning" && a.session_id != self.session_id)
                && !team.messages.iter().any(|m| m.queued),
            "请等作者团队空闲后再提交修订清单。"
        );
        let mut roles = team
            .agents
            .iter()
            .filter(|a| a.id == self.agent_id || a.session_id == self.session_id);
        let author = roles.next().context(STALE)?;
        ensure!(
            roles.next().is_none()
                && author.id == self.agent_id
                && author.session_id == self.session_id
                && author.status == "completed"
                && author.subagent_id.as_deref().is_some_and(|s| !s.is_empty())
                && author.task_id.is_some()
                && author.run_id.as_deref() == Some(self.run_id.as_str())
                && author.profile_id == self.profile_id
                && rt.session_id_in_project(&self.session_id)
                && rt.permissions.read().allows_tool("agent_tunnel"),
            STALE
        );
        {
            let session = rt.sessions.inspect_session(&self.session_id)?;
            let chat = session.read();
            ensure!(
                !chat.archived && chat.id == self.session_id && chat.pending_mcp.is_none(),
                STALE
            );
        }
        ensure!(
            project_results::matches_edition(
                rt,
                team,
                author,
                &self.current_id,
                &self.current_turn
            ),
            STALE
        );
        // Ordinary explicit follow-up, restricted to the author. Do not
        // inherit the admin's previous dispatch limits or reset usage_budget.
        let names = super::EditionNames {
            team_name: team.name.clone(),
            agent_name: author.name.clone(),
        };
        let scientific_workflow = team.research_for_worker(&self.agent_id);
        team.execution_budget = None;
        team.messages.push(TeamMessage {
            id: self.request_id.clone(),
            agent_id: Some(self.agent_id.clone()),
            text: self.message.trim().to_owned(),
            source: Some("user".into()),
            workflow_task: None,
            scientific_workflow,
            at: now(),
            queued: true,
            cascade: false,
        });
        ensure!(
            consultation::requested(team, 1).is_none(),
            "仅协商消息不能提交为修订清单。"
        );
        TeamStore::event(
            team,
            Some(&self.agent_id),
            "user_message",
            self.message.trim(),
        );
        team.events.push(super::TeamEvent {
            at: now(),
            agent_id: Some(self.agent_id.clone()),
            kind: "edition_revision".into(),
            message: self.request_id.clone(),
            edition_names: Some(names),
        });
        apply_queued_messages(team);
        team.status = "idle".into();
        Ok(())
    }
}
