//! Resolve a review follow-up against its own instruction, never against
//! the lane's latest answer or a later conversation with the same author.
use crate::{
    harness::{admin_workers, Team, TeamAgent, TeamEvent},
    project_results::{matching_worker_turns, worker_turns, WorkerDispatch},
    Runtime, SessionEvent, TaskState,
};
use aris_llm::AttemptStatus;
use aris_protocol::RunState;
use chrono::{DateTime, Utc};
use uuid::Uuid;

#[cfg(test)]
mod tests;

type Progress = (&'static str, Option<crate::synthesis::DeliverySource>);
const BLOCKED: Progress = ("blocked", None);

struct Wait<'a> {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    supplements: Vec<&'a TeamEvent>,
}

impl Wait<'_> {
    fn prompt(&self, team: &Team, agent: &TeamAgent, resume: DateTime<Utc>) -> Option<String> {
        let mut messages = team.messages.iter().filter(|m| {
            m.source.as_deref() == Some("user")
                && m.agent_id.as_deref().is_none_or(|id| id == agent.id)
                && m.at
                    .parse::<DateTime<Utc>>()
                    .is_ok_and(|at| at >= self.end && at <= resume)
        });
        let mut lines = vec![];
        for event in &self.supplements {
            let msg = messages.next()?;
            let sent = msg.at.parse::<DateTime<Utc>>().ok()?;
            let recorded = event.at.parse::<DateTime<Utc>>().ok()?;
            if msg.queued
                || msg.text.trim().is_empty()
                || msg.text != event.message
                || msg.agent_id != event.agent_id
                || recorded < sent
                || recorded > resume
            {
                return None;
            }
            lines.push(msg.text.as_str());
        }
        (!lines.is_empty() && messages.next().is_none()).then(|| lines.join("\n"))
    }
}

fn checkpoint(events: &[SessionEvent]) -> bool {
    let name = crate::mcp_continuation::REQUEST;
    events.iter().enumerate().any(|(i, event)| {
        let SessionEvent::ToolResult {
            name: tool,
            call_id,
            ok: true,
            content,
            ..
        } = event
        else {
            return false;
        };
        if tool != name || call_id.is_empty() {
            return false;
        }
        serde_json::from_str::<serde_json::Value>(content).is_ok_and(|v| {
            v["state"] == "waiting_for_input"
                && v["pending"].as_array().is_some_and(|p| !p.is_empty())
                && v["question"].as_str().is_some_and(|q| !q.trim().is_empty())
        }) && events[..i].iter().any(|e| {
            matches!(e,
            SessionEvent::ToolCall{name: tool,call_id:id,..} if tool == name && id == call_id)
        })
    })
}

// The resumed prompt contains only the operator's reply. Verify each previous
// run on this very task, starting with the exact original worker instruction.
fn checked_waits(
    runtime: &Runtime,
    waits: &[Wait<'_>],
    events: &[SessionEvent],
    task: &crate::TaskRecord,
    run_id: &str,
    prompts: &[String],
    dispatch: &WorkerDispatch<'_>,
) -> bool {
    let Some(final_run) = runtime.tasks.run(run_id) else {
        return false;
    };
    let runs = runtime.tasks.runs();
    let mut attempt = final_run.attempt;
    for (index, wait) in waits.iter().enumerate().rev() {
        let Some(prior) = attempt.checked_sub(1) else {
            return false;
        };
        attempt = prior;
        let mut matching = runs
            .iter()
            .filter(|r| r.task_id == task.id && r.attempt == attempt);
        let Some(run) = matching.next() else {
            return false;
        };
        if matching.next().is_some()
            || run.state != RunState::WaitingEvent
            || run.started_at < wait.start
            || run.updated_at > wait.end
        {
            return false;
        }
        let turns = matching_worker_turns(events, run.started_at, None, |text| {
            if index == 0 {
                text == task.goal.outcome && dispatch.received(text)
            } else {
                text == prompts[index - 1]
            }
        });
        let mut within = turns.iter().filter(|(_, _, end)| *end <= run.updated_at);
        let Some((_, slice, _)) = within.next() else {
            return false;
        };
        if within.next().is_some()
            || !checkpoint(slice)
            || slice
                .iter()
                .skip(1)
                .any(|e| matches!(e, SessionEvent::UserMessage { .. }))
        {
            return false;
        }
    }
    true
}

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
    let mut waits = Vec::<Wait<'_>>::new();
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
                let Some(prompts) = waits
                    .iter()
                    .enumerate()
                    .map(|(i, wait)| {
                        wait.prompt(
                            team,
                            agent,
                            waits.get(i + 1).map_or(admitted, |next| next.start),
                        )
                    })
                    .collect::<Option<Vec<_>>>()
                else {
                    return BLOCKED;
                };
                let turns = if let Some(input) = prompts.last() {
                    matching_worker_turns(&chat.events, admitted, None, |text| text == input)
                } else {
                    worker_turns(&chat.events, &dispatch, None)
                };
                for (turn, slice, end) in turns {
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
                        if !waits.is_empty()
                            && !source.run_id.as_deref().is_some_and(|id| {
                                runtime.tasks.run(id).is_some_and(|r| {
                                    r.started_at >= admitted
                                        && r.started_at <= slice[0].occurred_at()
                                        && r.updated_at >= end
                                        && r.updated_at <= saved
                                }) && checked_waits(
                                    runtime,
                                    &waits,
                                    &chat.events,
                                    &task,
                                    id,
                                    &prompts,
                                    &dispatch,
                                )
                            })
                        {
                            continue;
                        }
                        return ("delivered", Some(source));
                    }
                }
                return BLOCKED;
            }
            "agent_finished" if target.is_some() => {
                state = match next.message.rsplit_once(": ").map(|(_, status)| status) {
                    Some("waiting_input") => {
                        let Ok(end) = next.at.parse::<DateTime<Utc>>() else {
                            return BLOCKED;
                        };
                        waits.push(Wait {
                            start: admitted,
                            end,
                            supplements: vec![],
                        });
                        "waiting"
                    }
                    Some("failed" | "cancelled") => "interrupted",
                    _ => "sent",
                };
            }
            "user_message" if state == "waiting" => {
                if let Some(wait) = waits.last_mut() {
                    wait.supplements.push(next);
                }
            }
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
