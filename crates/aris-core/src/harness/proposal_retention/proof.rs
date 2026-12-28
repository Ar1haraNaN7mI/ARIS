use crate::harness::{Team, TeamAgent, TeamEvent, TeamMessage};
use serde_json::Value;

// A proposal consultation restores the original publication before review.
// Only the receipt immediately following *this* terminal event describes
// the side task. Never infer its outcome from the restored team or a lane.
pub(crate) const RETAINED: &str = "proposal_retention_finished";

pub(crate) struct AuthorAttempt<'a> {
    pub(crate) author: &'a TeamAgent,
    pub(crate) request: &'a TeamMessage,
    pub(crate) result: Value,
    pub(crate) turn: Option<String>,
    pub(crate) retry_of: Option<String>,
}

pub(crate) fn author_attempt<'a>(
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
