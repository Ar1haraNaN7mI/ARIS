//! Join the frozen review to local answer receipts. No text or memory metadata
//! from this join is included in the model's review request.
use super::{job_id, Evidence, Subject};
use crate::{
    harness::{admin_workers, Team, TeamAgent},
    project_memory::{MilestoneEvidence, ReferenceKey, SAVE},
    synthesis::DeliverySource,
    RunState, Runtime, SessionEvent,
};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashSet;

#[cfg(test)]
mod tests;

type Stamp = DateTime<Utc>;

fn stamp(value: &Value) -> Option<Stamp> {
    value.as_str()?.parse().ok()
}

fn matches_job(sub: &Subject, revision: &str) -> bool {
    !revision.is_empty()
        && job_id(&sub.subject_kind, &sub.subject_id, revision).is_ok_and(|id| id == sub.id)
}

// Tool IDs can repeat in other turns. Only consume a result once and only
// after a matching native save call in this same turn.
fn saved_versions(events: &[SessionEvent], trace: &Value) -> Vec<ReferenceKey> {
    let results: HashSet<_> = trace["tool_results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["tool"] == SAVE && r["ok"] == true)
        .filter_map(|r| Some((r["call"].as_str()?, stamp(&r["at"])?)))
        .collect();
    if results.is_empty() {
        return Vec::new();
    }
    let mut pending = HashSet::new();
    let mut writes = Vec::new();
    for event in events {
        match event {
            SessionEvent::ToolCall { call_id, name, .. } if name == SAVE && !call_id.is_empty() => {
                pending.insert(call_id.as_str());
            }
            SessionEvent::ToolResult {
                call_id,
                name,
                ok,
                content,
                at,
                ..
            } if pending.remove(call_id.as_str())
                && name == SAVE
                && *ok
                && results.contains(&(call_id.as_str(), *at)) =>
            {
                let Ok(receipt) = serde_json::from_str::<Value>(content) else {
                    continue;
                };
                if receipt["saved"] != true {
                    continue;
                }
                let Ok(key) = serde_json::from_value::<ReferenceKey>(receipt) else {
                    continue;
                };
                if !key.id.trim().is_empty() && !writes.contains(&key) {
                    writes.push(key);
                }
            }
            _ => {}
        }
    }
    writes
}

// A native attempt owns one turn. A lane trace can also contain retries and
// side conversations, so narrow it to the completed native run first.
fn answer(
    runtime: &Runtime,
    session_id: &str,
    trace: &Value,
    start: Stamp,
    end: Stamp,
    publication: Option<&DeliverySource>,
) -> Option<MilestoneEvidence> {
    if session_id.is_empty() || trace["available"] != true {
        return None;
    }
    let mut rows = trace["turns"]
        .as_array()?
        .iter()
        .filter(|row| stamp(&row["at"]).is_some_and(|at| (start..=end).contains(&at)));
    let row = rows.next()?;
    let turn = row["id"].as_str()?;
    if turn.is_empty()
        || rows.next().is_some()
        || publication
            .is_some_and(|source| source.turn_id != turn || source.session_id != session_id)
    {
        return None;
    }
    let session = runtime.sessions.inspect_session(session_id).ok()?;
    let chat = session.read();
    if chat.id != session_id || !runtime.session_in_project(&chat) {
        return None;
    }
    use SessionEvent::*;
    let mut starts = chat
        .events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, TurnStart { id, .. } if id == turn));
    let (pos, header) = starts.next()?;
    let at = stamp(&row["at"])?;
    if starts.next().is_some() || header.occurred_at() != at {
        return None;
    }
    let tail = &chat.events[pos + 1..];
    let stop = tail
        .iter()
        .position(|e| matches!(e, TurnStart { .. } | TurnEnd { .. }))?;
    let TurnEnd { id, at: closed } = &tail[stop] else {
        return None;
    };
    if id != turn
        || !(at..=end).contains(closed)
        || tail[..stop]
            .iter()
            .any(|e| !(at..=*closed).contains(&e.occurred_at()))
    {
        return None;
    }
    // A note before a tool call is narration. Only the last public answer
    // and its immediately attached receipt can substantiate this turn.
    let last = tail[..stop].iter().rposition(|e| {
        matches!(
            e,
            AssistantMessage { .. } | ToolCall { .. } | ToolResult { .. } | StepStart { .. }
        )
    })?;
    let references = match &tail[last] {
        AssistantMessage { id, text, .. } if !id.is_empty() && !text.trim().is_empty() => {
            if publication.is_some_and(|source| source.event_id != *id || source.text != *text) {
                return None;
            }
            match &tail[last + 1] {
                MemoryTrace {
                    assistant_id,
                    turn_id,
                    references,
                    ..
                } if assistant_id == id && turn_id == turn => references
                    .iter()
                    .filter(|r| r.cited || r.searched)
                    .cloned()
                    .collect(),
                MemoryTrace { .. } => return None,
                _ => Vec::new(),
            }
        }
        _ if publication.is_some_and(|p| p.text.is_empty() && !p.artifacts.is_empty()) => {
            Vec::new()
        }
        _ => return None,
    };
    Some(MilestoneEvidence {
        session_id: session_id.to_owned(),
        turn_id: turn.to_owned(),
        writes: saved_versions(&tail[..stop], trace),
        references,
        delivery: publication.is_some(),
    })
}

fn worker(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
    input: &Evidence,
    end: Stamp,
) -> Option<MilestoneEvidence> {
    let lane = input.facts.get(&format!("lane/{}", agent.id))?;
    if agent.status != "completed"
        || lane["completed_in_run"] != true
        || lane["state"] != "completed"
    {
        return None;
    }
    let task = runtime.tasks.task(agent.task_id.as_deref()?)?;
    let owner = task.owner.as_ref()?;
    let run = runtime.tasks.run(agent.run_id.as_deref()?)?;
    if owner.team_id != team.id
        || owner.agent_id != agent.id
        || agent.subagent_id.as_ref() != Some(&owner.subagent_id)
        || task.session_id.as_ref() != Some(&agent.session_id)
        || !runtime.task_in_project(&task)
        || run.task_id != task.id
        || run.state != RunState::Completed
        || run.updated_at > end
    {
        return None;
    }
    // Resolve the immutable copy captured at enqueue, never the latest slot.
    // A newer dispatch may already have published in the same session.
    let publication = input
        .audit
        .as_ref()
        .and_then(|a| a.publication_turn(&agent.id))
        .map(|turn| turn.publication(runtime, team, agent))
        .transpose()
        .ok()?;
    answer(
        runtime,
        &agent.session_id,
        &lane["trace"],
        run.started_at,
        run.updated_at,
        publication.as_ref(),
    )
}

fn single(
    runtime: &Runtime,
    sub: &Subject,
    input: &Evidence,
    workflow: &Value,
    end: Stamp,
) -> Option<MilestoneEvidence> {
    match sub.subject_kind.as_str() {
        "chat" if matches!(sub.outcome.as_str(), "completed" | "finished") => {
            let id = workflow["turn"].as_str()?;
            if sub.session_id != sub.subject_id
                || !matches_job(sub, id)
                || stamp(&workflow["ended_at"])? != end
            {
                return None;
            }
            let trace = input.facts.get("turn")?;
            let item = answer(runtime, &sub.session_id, trace, Stamp::MIN_UTC, end, None)?;
            (item.turn_id == id).then_some(item)
        }
        "task" if sub.outcome == "completed" => {
            let task = runtime.tasks.task(&sub.subject_id)?;
            let frozen = input.facts.get("attempts")?.as_array()?.last()?;
            let run = runtime.tasks.run(frozen["id"].as_str()?)?;
            if task.owner.is_some()
                || task.session_id.as_ref() != Some(&sub.session_id)
                || run.task_id != task.id
                || run.state != RunState::Completed
                || frozen["state"] != "completed"
                || !matches_job(sub, &run.id)
                || run.started_at != stamp(&frozen["started_at"])?
                || run.updated_at != end
                || stamp(&frozen["ended_at"])? != end
            {
                return None;
            }
            answer(
                runtime,
                &sub.session_id,
                &frozen["trace"],
                run.started_at,
                end,
                None,
            )
        }
        _ => None,
    }
}

pub(super) fn candidates(
    runtime: &Runtime,
    sub: &Subject,
    input: &Evidence,
) -> Vec<MilestoneEvidence> {
    let Some(workflow) = input.facts.get("workflow") else {
        return vec![];
    };
    let Ok(end) = sub.completed_at.parse::<Stamp>() else {
        return vec![];
    };
    if workflow["kind"] != sub.subject_kind || workflow["outcome"] != sub.outcome {
        return vec![];
    }
    if sub.subject_kind != "team" {
        return single(runtime, sub, input, workflow, end)
            .into_iter()
            .collect();
    }
    let Some(team) = &input.team else {
        return vec![];
    };
    let Some(last) = team.events.last() else {
        return vec![];
    };
    let request = team.admin.as_ref().map_or("", |a| a.request_id.as_str());
    let revision = format!("{request}|{}|{}|{}", last.at, last.kind, sub.outcome);
    if team.id != sub.subject_id || last.at != sub.completed_at || !matches_job(sub, &revision) {
        return vec![];
    }
    let mut items = vec![];
    if last.kind == "finished" && sub.outcome == "completed" && team.status == "completed" {
        items.extend(
            admin_workers(team).filter_map(|agent| worker(runtime, team, agent, input, end)),
        );
    } else if last.kind != "admin_answered" || sub.outcome != "answered" {
        return vec![];
    }
    if let (Some(admin), Some(info)) = (&team.admin, input.facts.get("admin")) {
        if admin.session_id == sub.session_id
            && matches!(admin.phase.as_str(), "answered" | "delegated")
        {
            items.extend(answer(
                runtime,
                &admin.session_id,
                &info["trace"],
                Stamp::MIN_UTC,
                end,
                None,
            ));
        }
    }
    items
}
