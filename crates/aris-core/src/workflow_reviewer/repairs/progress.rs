//! Resolve a review follow-up against its own instruction, never against
//! the lane's latest answer or a later conversation with the same author.
use crate::{
    harness::{admin_workers, Team, TeamAgent},
    project_results::{worker_turns, WorkerDispatch},
    Runtime, SessionEvent, TaskState,
};
use aris_llm::AttemptStatus;
use chrono::{DateTime, Utc};
use uuid::Uuid;

#[cfg(test)]
mod tests;

type Progress = (&'static str, Option<String>);
const BLOCKED: Progress = ("blocked", None);

// The controller can append an MCP question outside the last step, and a
// model can narrate a tool call. Neither is the author's final answer.
fn answer<'a>(turn: &str, events: &'a [SessionEvent]) -> Option<(&'a str, &'a str)> {
    let mut open = None;
    let mut success = false;
    let mut reply = None;
    for event in events.iter().skip(1) {
        match event {
            SessionEvent::UserMessage { .. } => return None,
            SessionEvent::StepStart { id, turn_id, .. } => {
                if turn_id != turn || id.is_empty() || open.replace(id).is_some() {
                    return None;
                }
                success = false;
                reply = None;
            }
            SessionEvent::StepEnd { id, turn_id, .. } => {
                if turn_id != turn || open.take() != Some(id) {
                    return None;
                }
            }
            SessionEvent::ModelReceipt {
                turn_id, receipt, ..
            } => {
                if turn_id != turn || open.is_none() || reply.is_some() {
                    return None;
                }
                success = receipt.stage == "worker"
                    && receipt.transport.status == AttemptStatus::Success
                    && receipt.transport.attempt > 0
                    && !receipt.transport.call_id.trim().is_empty()
                    && !receipt.usage.model.trim().is_empty();
            }
            SessionEvent::AssistantMessage { id, text, .. } => {
                if open.is_none() || reply.is_some() {
                    return None;
                }
                if success && !id.is_empty() && !text.trim().is_empty() {
                    reply = Some((id.as_str(), text.as_str()));
                }
            }
            SessionEvent::ToolCall { .. } | SessionEvent::ToolResult { .. } => {
                success = false;
                reply = None;
            }
            _ => {}
        }
    }
    reply.filter(|_| open.is_none())
}

pub(super) fn status(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
    request_id: &str,
) -> Progress {
    if team.archived
        || agent.session_id.is_empty()
        || agent
            .subagent_id
            .as_deref()
            .is_none_or(|id| id.trim().is_empty())
        || !Uuid::parse_str(request_id)
            .is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == request_id)
        || !admin_workers(team).any(|a| {
            a.id == agent.id
                && a.session_id == agent.session_id
                && a.subagent_id == agent.subagent_id
        })
        || team
            .agents
            .iter()
            .filter(|a| {
                a.id == agent.id
                    || a.session_id == agent.session_id
                    || a.subagent_id == agent.subagent_id
            })
            .count()
            != 1
        || !runtime.session_id_in_project(&agent.session_id)
    {
        return BLOCKED;
    }
    let mut ledger = team.events.iter().enumerate().filter(|(_, event)| {
        matches!(event.kind.as_str(), "review_followup" | "edition_revision")
            && event.message == request_id
    });
    let mut messages = team
        .messages
        .iter()
        .filter(|message| message.id == request_id);
    let (Some((pos, event)), Some(message)) = (ledger.next(), messages.next()) else {
        return BLOCKED;
    };
    let Ok(at) = event.at.parse::<DateTime<Utc>>() else {
        return BLOCKED;
    };
    if ledger.next().is_some()
        || messages.next().is_some()
        || event.kind != "review_followup"
        || event.agent_id.as_deref() != Some(&agent.id)
        || message.agent_id != event.agent_id
        || message.queued
        || message.cascade
        || message.source.as_deref() != Some("user")
        || message.text.trim().is_empty()
        || !message
            .at
            .parse::<DateTime<Utc>>()
            .is_ok_and(|sent| sent <= at)
    {
        return BLOCKED;
    }
    let dispatch = WorkerDispatch::new(team, agent, message, at);
    let Ok(session) = runtime.sessions.inspect_session(&agent.session_id) else {
        return BLOCKED;
    };
    let chat = session.read();
    if chat.archived || chat.id != agent.session_id {
        return BLOCKED;
    }

    // Bound this dispatch at its first completion or replacement. A failed
    // attempt may resume with the same instruction before either boundary.
    let mut state = "sent";
    let mut admitted = at;
    for next in &team.events[pos + 1..] {
        let target = next.agent_id.as_deref();
        if target.is_some_and(|id| id != agent.id) {
            continue;
        }
        match next.kind.as_str() {
            "agent_started" if target.is_some() => {
                let Ok(start) = next.at.parse::<DateTime<Utc>>() else {
                    return BLOCKED;
                };
                admitted = admitted.max(start);
                state = "sent";
            }
            "agent_error" if target.is_some() => state = "interrupted",
            "agent_finished" if target.is_some() && next.message.ends_with(": completed") => {
                let Ok(finish) = next.at.parse::<DateTime<Utc>>() else {
                    return BLOCKED;
                };
                for (turn, slice, end) in worker_turns(&chat.events, &dispatch, None) {
                    if end > finish || slice[0].occurred_at() < admitted {
                        continue;
                    }
                    let Some((id, text)) = answer(turn, slice) else {
                        continue;
                    };
                    let Ok((source, _, saved, task)) = dispatch.source(runtime, turn) else {
                        continue;
                    };
                    if saved < end || saved > finish || source.event_id != id || source.text != text
                    {
                        continue;
                    }
                    if task.created_at >= at && dispatch.received(&task.goal.outcome) {
                        return ("delivered", Some(turn.to_owned()));
                    }
                }
                return BLOCKED;
            }
            "agent_finished" if target.is_some() => {
                state = match next.message.rsplit_once(": ").map(|(_, status)| status) {
                    Some("waiting_input") => "waiting",
                    Some("failed" | "cancelled") => "interrupted",
                    _ => "sent",
                };
            }
            "user_message" if state == "waiting" => {}
            "review_followup"
            | "edition_revision"
            | "dependency_refresh"
            | "consultation_requested"
            | "handoff"
            | "user_message" => return ("interrupted", None),
            _ => {}
        }
    }
    let task = agent
        .task_id
        .as_deref()
        .and_then(|id| runtime.tasks.task(id))
        .filter(|task| {
            task.created_at >= at
                && task.session_id.as_deref() == Some(&agent.session_id)
                && task.owner.as_ref().is_some_and(|owner| {
                    owner.team_id == team.id
                        && owner.agent_id == agent.id
                        && Some(&owner.subagent_id) == agent.subagent_id.as_ref()
                })
                && runtime.task_in_project(task)
                && dispatch.received(&task.goal.outcome)
        });
    if let Some(task) = task {
        let received = chat.events.windows(2).rev().any(|pair| {
            matches!(pair,
            [SessionEvent::TurnStart { at, .. }, SessionEvent::UserMessage { text, .. }]
                if *at >= admitted && *at >= task.created_at && dispatch.received(text))
        });
        state = match task.state {
            TaskState::WaitingEvent | TaskState::WaitingApproval if received => "waiting",
            TaskState::Failed | TaskState::Cancelled | TaskState::Paused => "interrupted",
            TaskState::Running
                if received && agent.status == "running" && team.status == "running" =>
            {
                "running"
            }
            _ if state == "waiting" && !received => return BLOCKED,
            _ => state,
        };
    } else if state == "waiting" {
        return BLOCKED;
    }
    if matches!(
        team.status.as_str(),
        "failed" | "cancelled" | "cancelling" | "interrupted"
    ) && state == "sent"
    {
        state = "interrupted";
    }
    (state, None)
}
