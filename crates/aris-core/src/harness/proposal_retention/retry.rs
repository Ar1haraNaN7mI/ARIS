//! A retry consumes the last unsuccessful dispatch, never an opinion id.
//! Check both the durable team receipts and the worker's own task: the
//! controller can disappear after a reply was saved but before settlement.
use super::{owns, Prior, CLOSE, OPEN};
use crate::{
    harness::{Team, TeamAgent, TeamMessage},
    Runtime, SessionEvent,
};
use anyhow::{ensure, Context, Result};
use aris_protocol::{RunState, TaskState};
use serde_json::{json, Value};

const STALE: &str = "上次转交的记录或原交付已变化，请刷新处理进度。";
const DONE: &str = "上次处理已有答复或完成记录，请在原会话核对。";

// A tool step can contain preliminary prose. It is the final, tool-free
// response that prevents a duplicate, even without a persisted TurnEnd.
fn check_answer(events: &[SessionEvent], prompt: &str, expected: Option<&str>) -> Result<()> {
    use SessionEvent::*;
    let mut matched = false;
    for (index, event) in events.iter().enumerate() {
        if !matches!(event, UserMessage { text, .. } if text == prompt) {
            continue;
        }
        let Some(TurnStart { id, .. }) = index.checked_sub(1).map(|i| &events[i]) else {
            anyhow::bail!(STALE)
        };
        ensure!(!matched && expected.is_none_or(|turn| turn == id), STALE);
        matched = true;
        let mut answer = false;
        let mut tool = false;
        for event in &events[index + 1..] {
            match event {
                TurnStart { .. } | TurnEnd { .. } => break,
                StepStart { .. } => {
                    answer = false;
                    tool = false;
                }
                ToolCall { .. } | ToolResult { .. } => tool = true,
                AssistantMessage { text, .. } if !text.trim().is_empty() => answer = true,
                _ => {}
            }
        }
        ensure!(!answer || tool, DONE);
    }
    Ok(())
}

fn check_task(
    rt: &Runtime,
    team: &Team,
    author: &TeamAgent,
    message: &TeamMessage,
    receipt: &Value,
    turn: Option<&Value>,
    transcript: &[SessionEvent],
) -> Result<()> {
    ensure!(
        matches!(
            receipt["status"].as_str(),
            Some("failed" | "interrupted" | "cancelled")
        ) && receipt["turn_id"].is_null(),
        DONE
    );
    if receipt["task_id"].is_null() {
        // Admission can have committed before a native task was allocated.
        ensure!(
            turn.is_none()
                && receipt["task_state"].is_null()
                && receipt["run_id"].is_null()
                && receipt["run_state"].is_null()
                && !rt
                    .tasks
                    .task_for_session(&author.session_id)
                    .is_some_and(|task| owns(&task, &team.id, author, &message.id)),
            STALE
        );
        return Ok(());
    }
    let task = rt
        .tasks
        .task(receipt["task_id"].as_str().context(STALE)?)
        .context(STALE)?;
    let run = rt.tasks.latest_run_for_task(&task.id);
    ensure!(
        task.state != TaskState::Completed
            && run.as_ref().is_none_or(|r| r.state != RunState::Completed),
        DONE
    );
    ensure!(
        Some(&task.id) != author.task_id.as_ref()
            && owns(&task, &team.id, author, &message.id)
            && matches!(task.state, TaskState::Failed | TaskState::Cancelled)
            && receipt["task_state"] == json!(task.state)
            && run
                .as_ref()
                .is_none_or(|r| matches!(r.state, RunState::Failed | RunState::Cancelled))
            && receipt["run_id"] == json!(run.as_ref().map(|r| &r.id))
            && receipt["run_state"] == json!(run.as_ref().map(|r| r.state)),
        STALE
    );
    let prompt = &task.goal.outcome;
    let brief: Value =
        serde_json::from_str(prompt.trim_end().lines().last().context(STALE)?).context(STALE)?;
    ensure!(
        brief["instructions"][0]["text"] == message.text
            && brief["instructions"][0]["at"] == message.at,
        STALE
    );
    if let Some(t) = turn {
        ensure!(
            t["task_id"] == task.id
                && t["session_id"] == author.session_id
                && t["run_id"] == receipt["run_id"]
                && t["run_id"].is_string()
                && t["turn_id"].as_str().is_some_and(|id| !id.is_empty()),
            STALE
        );
    }
    check_answer(transcript, prompt, turn.and_then(|t| t["turn_id"].as_str()))
}

// The caller holds the team's controller lease. Admission rechecks under
// the state lock, then locks the draft through the append. Never infer
// eligibility from team.status, which describes the retained publication.
pub(in crate::harness) fn check_retry(
    rt: &Runtime,
    team: &Team,
    author: &TeamAgent,
    attempts: &[(usize, &TeamMessage)],
    transcript: &[SessionEvent],
) -> Result<()> {
    let mut previous = None;
    let mut after = 0;
    for &(index, message) in attempts {
        ensure!(
            !message.queued
                && !message.id.is_empty()
                && team.messages.iter().filter(|m| m.id == message.id).count() == 1,
            STALE
        );
        let mut start = None;
        let mut end = None;
        let mut parent = None;
        let mut turn = None;
        for (i, event) in team.events.iter().enumerate() {
            let actor = event.agent_id.as_ref() == Some(&author.id);
            match event.kind.as_str() {
                "proposal_followup" if event.message == message.id => {
                    ensure!(actor && start.replace(i).is_none() && i >= after, STALE);
                }
                "proposal_followup_retry"
                | "proposal_followup_turn"
                | CLOSE
                | "consultation_preserved" => {
                    let Ok(data) = serde_json::from_str::<Value>(&event.message) else {
                        continue;
                    };
                    if data["message_id"] != message.id {
                        // There must be no fork or already consumed predecessor.
                        if event.kind == "proposal_followup_retry" && data["retry_of"] == message.id
                        {
                            let next = attempts.iter().find(|(n, _)| *n > index).context(STALE)?;
                            ensure!(data["message_id"] == next.1.id, STALE);
                        }
                        continue;
                    }
                    ensure!(actor && i >= after && end.is_none(), STALE);
                    match event.kind.as_str() {
                        "proposal_followup_retry" => {
                            let id = data["retry_of"].as_str().context(STALE)?;
                            ensure!(
                                start.is_none() && parent.replace(id.to_owned()).is_none(),
                                STALE
                            );
                        }
                        "proposal_followup_turn" => {
                            ensure!(start.is_some() && turn.replace(data).is_none(), STALE)
                        }
                        CLOSE => {
                            ensure!(start.is_some(), STALE);
                            end = Some((i, data));
                        }
                        _ => anyhow::bail!(DONE),
                    }
                }
                _ => {}
            }
        }
        let first = start.context(STALE)?;
        let (last, receipt) = end.context(STALE)?;
        let open = team.events[after..first]
            .iter()
            .rev()
            .find(|e| matches!(e.kind.as_str(), OPEN | CLOSE))
            .context(STALE)?;
        let prior: Prior = serde_json::from_str(&open.message).context(STALE)?;
        ensure!(
            open.kind == OPEN
                && open.agent_id == message.agent_id
                && parent.as_deref() == previous
                && prior.message_count == index
                && prior.team_id == team.id
                && prior.session_id == author.session_id
                && Some(&prior.subagent_id) == author.subagent_id.as_ref()
                && Some(&prior.task_id) == author.task_id.as_ref()
                && Some(&prior.run_id) == author.run_id.as_ref()
                && receipt["team_id"] == team.id
                && receipt["session_id"] == author.session_id
                && receipt["subagent_id"] == prior.subagent_id
                && receipt["retained_task_id"] == prior.task_id
                && receipt["retained_run_id"] == prior.run_id
                && team.events[first + 1..last].iter().all(|e| {
                    !matches!(e.kind.as_str(), OPEN | CLOSE | "proposal_followup")
                        && (e.kind != "consultation_started" || receipt["task_id"] == e.message)
                }),
            STALE
        );
        check_task(
            rt,
            team,
            author,
            message,
            &receipt,
            turn.as_ref(),
            transcript,
        )?;
        previous = Some(message.id.as_str());
        after = last + 1;
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn tool_prose_can_continue_but_a_persisted_answer_stops_even_before_turn_end() {
    use SessionEvent::*;
    let at = chrono::Utc::now();
    let mut events = vec![
        TurnStart {
            id: "work".into(),
            at,
            profile_id: None,
            model_id: None,
            family: None,
        },
        UserMessage {
            id: "user".into(),
            text: "dispatch".into(),
            at,
        },
        StepStart {
            id: "read".into(),
            turn_id: "work".into(),
            at,
        },
        AssistantMessage {
            id: "intro".into(),
            text: "我先核对意见。".into(),
            reasoning: None,
            provider_items: None,
            replay_route: None,
            at,
        },
        ToolCall {
            id: "read".into(),
            call_id: "c".into(),
            name: "agent_tunnel".into(),
            arguments: json!({}),
            at,
        },
    ];
    assert!(check_answer(&events, "dispatch", Some("work")).is_ok());
    assert!(check_answer(&events, "dispatch", Some("different")).is_err());
    events.push(StepEnd {
        id: "read".into(),
        turn_id: "work".into(),
        at,
    });
    events.push(StepStart {
        id: "answer".into(),
        turn_id: "work".into(),
        at,
    });
    events.push(AssistantMessage {
        id: "final".into(),
        text: "退款按到账月份单列。".into(),
        reasoning: None,
        provider_items: None,
        replay_route: None,
        at,
    });
    assert!(check_answer(&events, "dispatch", Some("work")).is_err());
    assert!(check_answer(&events, "other", None).is_ok());
}
