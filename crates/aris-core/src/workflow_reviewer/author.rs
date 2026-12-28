use super::{enqueue, event_facts, failure_kind, job_id, root, Evidence};
pub(super) use crate::harness::proposal_retention::proof::RETAINED;
use crate::harness::proposal_retention::proof::{author_attempt, AuthorAttempt};
use crate::harness::{Team, TeamEvent};
use crate::{Runtime, SessionEvent};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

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
    // Historical receipts can outlive a later publication. Reviewer evidence
    // must additionally describe the lane restored by this very run.
    let Some(attempt) = close
        .and_then(|e| author_attempt(team, span, e))
        .filter(|a| {
            a.author
                .task_id
                .as_ref()
                .is_some_and(|id| a.result["retained_task_id"] == id.trim())
                && a.author
                    .run_id
                    .as_ref()
                    .is_some_and(|id| a.result["retained_run_id"] == id.trim())
        })
    else {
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
