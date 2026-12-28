use super::{enqueue, event_facts, failure_kind, job_id, root, Evidence};
use crate::harness::{Team, TeamAgent, TeamEvent, TeamMessage};
use crate::{Runtime, SessionEvent};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

// A proposal consultation restores the original publication before review.
// Only the receipt immediately following *this* terminal event describes
// the side task. Never infer its outcome from the restored team or a lane.
pub(super) const RETAINED: &str = "proposal_retention_finished";

struct AuthorAttempt<'a> {
    author: &'a TeamAgent,
    request: &'a TeamMessage,
    result: Value,
    turn: Option<String>,
    retry_of: Option<String>,
}

fn author_attempt<'a>(
    team: &'a Team,
    span: &[TeamEvent],
    close: &TeamEvent,
) -> Option<AuthorAttempt<'a>> {
    let mut openings = span
        .iter()
        .filter(|e| e.kind == "proposal_retention_started");
    let open = openings.next()?;
    let lane = open.agent_id.as_ref()?;
    let prior: Value = serde_json::from_str(&open.message).ok()?;
    let result: Value = serde_json::from_str(&close.message).ok()?;
    let index = usize::try_from(prior["message_count"].as_u64()?).ok()?;
    let request = team.messages.get(index)?;
    let mut authors = team.agents.iter().filter(|a| {
        a.id == *lane
            || prior["session_id"] == a.session_id
            || a.subagent_id
                .as_ref()
                .is_some_and(|id| prior["subagent_id"] == *id)
    });
    let author = authors.next()?;
    let terminal = span.last()?;
    if openings.next().is_some()
        || authors.next().is_some()
        || author.id != *lane
        || lane.is_empty()
        || author.session_id.is_empty()
        || team
            .admin
            .as_ref()
            .is_some_and(|a| a.session_id == author.session_id)
        || prior["team_id"] != team.id
        || result["team_id"] != team.id
        || prior["session_id"] != author.session_id
        || result["session_id"] != author.session_id
        || prior["subagent_id"] != author.subagent_id.as_deref()?.trim()
        || ["subagent_id", "task_id", "run_id"]
            .iter()
            .any(|k| prior[*k].as_str().is_none_or(str::is_empty))
        || result["subagent_id"] != prior["subagent_id"]
        || prior["task_id"] != author.task_id.as_deref()?.trim()
        || prior["run_id"] != author.run_id.as_deref()?.trim()
        || result["retained_task_id"] != prior["task_id"]
        || result["retained_run_id"] != prior["run_id"]
        || result["task_id"] == prior["task_id"]
        || result["run_id"] == prior["run_id"]
        || close.kind != RETAINED
        || close.agent_id != open.agent_id
        || terminal.agent_id.is_some()
        || request.id.is_empty()
        || request.agent_id != open.agent_id
        || request.source.as_deref() != Some("user")
        || request.cascade
        || request.queued
        || result["message_id"] != request.id
        || team.messages.iter().filter(|m| m.id == request.id).count() != 1
        || !matches!(
            (terminal.kind.as_str(), result["status"].as_str()?),
            ("finished", "completed" | "failed" | "cancelled")
                | ("error", "failed" | "cancelled")
                | ("cancelled", "cancelled")
                | ("interrupted", "interrupted")
        )
    {
        return None;
    }
    let mut sent = false;
    let mut turn = None;
    let mut retry_of = None;
    let mut saved = false;
    for event in span {
        let own = event.agent_id == open.agent_id;
        match event.kind.as_str() {
            "proposal_retention_started" if sent || retry_of.is_some() => return None,
            "proposal_followup" if own && !sent && event.message == request.id => sent = true,
            "consultation_started" if !own || !sent || result["task_id"] != event.message => {
                return None
            }
            "proposal_followup_retry" | "proposal_followup_turn" | "consultation_preserved"
                if own =>
            {
                let link: Value = serde_json::from_str(&event.message).ok()?;
                if link["message_id"] != request.id {
                    return None;
                }
                if event.kind == "proposal_followup_retry" {
                    if sent || retry_of.is_some() {
                        return None;
                    }
                    let parent = link["retry_of"].as_str()?;
                    let previous = team.messages[..index].iter().rev().find(|m| {
                        m.text == request.text
                            && m.agent_id == request.agent_id
                            && m.source == request.source
                            && !m.cascade
                            && !m.queued
                    })?;
                    if parent != previous.id {
                        return None;
                    }
                    retry_of = Some(parent.to_owned());
                    continue;
                }
                let id = link["turn_id"].as_str()?;
                if !sent
                    || id.is_empty()
                    || saved
                    || link["session_id"] != author.session_id
                    || !link["task_id"].is_string()
                    || link["task_id"] != result["task_id"]
                    || !link["run_id"].is_string()
                    || link["run_id"] != result["run_id"]
                {
                    return None;
                }
                if event.kind == "consultation_preserved" {
                    if link["retained_task_id"] != prior["task_id"]
                        || link["retained_run_id"] != prior["run_id"]
                        || link["turn_id"] != result["turn_id"]
                        || turn.as_deref().is_some_and(|t| t != id)
                    {
                        return None;
                    }
                    saved = true;
                } else if turn.is_some() {
                    return None;
                }
                turn = Some(id.to_owned());
            }
            "proposal_followup"
            | "proposal_followup_retry"
            | "proposal_followup_turn"
            | "consultation_preserved"
            | RETAINED => return None,
            _ => {}
        }
    }
    if !sent
        || (!saved && !result["turn_id"].is_null())
        || (result["status"] == "completed"
            && (!saved
                || result["task_state"] != "completed"
                || result["run_state"] != "completed"))
    {
        return None;
    }
    Some(AuthorAttempt {
        author,
        request,
        result,
        turn,
        retry_of,
    })
}

impl AuthorAttempt<'_> {
    fn trace(&self, runtime: &Runtime) -> Option<Value> {
        let turn = self.turn.as_deref()?;
        let chat = runtime
            .sessions
            .inspect_session(&self.author.session_id)
            .ok()?;
        let chat = chat.read();
        if chat.id != self.author.session_id || !runtime.session_in_project(&chat) {
            return None;
        }
        let mut starts = chat
            .events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, SessionEvent::TurnStart {id,..} if id == turn));
        let (start, _) = starts.next()?;
        let tail = &chat.events[start + 1..];
        let SessionEvent::UserMessage { text, .. } = tail.first()? else {
            return None;
        };
        let brief: Value = serde_json::from_str(text.lines().last()?).ok()?;
        let request = self.request;
        if starts.next().is_some()
            || brief["type"] != "aris.brief"
            || brief["agent_id"] != self.author.id
            || brief["retry_of"] != json!(self.retry_of)
            || brief["instructions"]
                != json!([{"id":request.id,"to":self.author.id,
                "at":request.at,"source":"user","text":request.text}])
        {
            return None;
        }
        let end = tail
            .iter()
            .position(|e| {
                matches!(
                    e,
                    SessionEvent::TurnStart { .. } | SessionEvent::TurnEnd { .. }
                )
            })
            .unwrap_or(tail.len());
        if tail[..end]
            .iter()
            .skip(1)
            .any(|e| matches!(e, SessionEvent::UserMessage { .. }))
        {
            return None;
        }
        let mut trace = event_facts(&chat.events[start..=start + end], Some(turn), None);
        // An interrupted tool step can include narration. Keep its tool
        // outcomes, but only show the final answer from a settled turn.
        let final_step = tail[..end]
            .iter()
            .rev()
            .take_while(|e| !matches!(e, SessionEvent::StepStart { .. }));
        if self.result["status"] != "completed"
            || !matches!(tail.get(end), Some(SessionEvent::TurnEnd{id,..}) if id == turn)
            || final_step.clone().any(|e| {
                matches!(
                    e,
                    SessionEvent::ToolCall { .. } | SessionEvent::ToolResult { .. }
                )
            })
            || !matches!(final_step.clone().find(|e| matches!(e,SessionEvent::ModelReceipt{..})),
                Some(SessionEvent::ModelReceipt{turn_id,receipt,..}) if turn_id == turn && receipt.stage == "worker"
                    && receipt.transport.status == aris_llm::AttemptStatus::Success)
            || !final_step.clone().any(
                |e| matches!(e,SessionEvent::AssistantMessage{text,..} if !text.trim().is_empty()),
            )
        {
            trace["last_public_reply"] = Value::Null;
        }
        Some(trace)
    }
}

pub(super) fn enqueue_author(
    runtime: &Runtime,
    team: &Team,
    span: &[TeamEvent],
    close: Option<&TeamEvent>,
) -> Result<String> {
    let Some(attempt) = close.and_then(|e| author_attempt(team, span, e)) else {
        tracing::warn!(team = %team.id, "Unverified proposal consultation receipt");
        return Ok(String::new());
    };
    let AuthorAttempt {
        author,
        request,
        result,
        ..
    } = &attempt;
    let revision = format!("proposal/{}", request.id);
    let uid = job_id("team", &team.id, &revision)?;
    if root(runtime).join(&uid).is_dir() {
        return Ok(uid);
    }
    let ended = span
        .last()
        .context("missing consultation terminal")?
        .at
        .clone();
    let outcome = result["status"]
        .as_str()
        .context("missing consultation outcome")?;
    let trace = attempt
        .trace(runtime)
        .unwrap_or_else(|| json!({"available":false}));
    let mut facts = BTreeMap::new();
    facts.insert(
        "workflow".into(),
        json!({"kind":"team","outcome":outcome,
        "goal":"请原作者处理一条备选方案审阅意见，保留原交付。","ended_at":ended,
        "scientific_workflow":request.scientific_workflow || trace["scientific_workflow"] == true}),
    );
    facts.insert(
        "proposal_followup".into(),
        json!({"message_id":request.id,"retry_of":attempt.retry_of,
        "lane":author.id,"turn_id":attempt.turn,"outcome":outcome,
        "failure_class":result["error"].as_str().map(failure_kind)}),
    );
    facts.insert(
        format!("lane/{}", author.id),
        json!({"name":author.name,"state":outcome,
        "completed_in_run":outcome == "completed","trace":trace}),
    );
    facts.insert(
        "delivery".into(),
        json!({"scope":"retained_prior","owner":author.id}),
    );
    // The retained graph and files belong to the publication, not this
    // attempt. Never replay that graph or audit its files as new output.
    enqueue(
        runtime,
        "team",
        &team.id,
        &author.session_id,
        &revision,
        ended,
        outcome.into(),
        Evidence {
            facts,
            team: None,
            audit: None,
        },
    )
}
