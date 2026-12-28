//! Construct recall inputs before prompt decoration. Never persist them in the
//! assignment, the user's transcript or the task record.
use super::{active_instructions, Team, TeamAgent};
use crate::{project_memory::RecallQuery, Session, SessionEvent};

/// Only standalone acknowledgements need a subject. In particular, "继续调研 X"
/// and "continue with X" carry a topic of their own.
fn needs_subject(message: &str) -> bool {
    let text = message.trim_matches(|c: char| c.is_whitespace() || "。，！？,.!?".contains(c));
    let text = text.strip_prefix('请').unwrap_or(text).trim();
    [
        "继续",
        "继续吧",
        "继续执行",
        "接着",
        "接着做",
        "下一步",
        "好的",
        "好",
        "可以",
        "再来一次",
        "展开一下",
        "继续说",
        "continue",
        "go on",
        "proceed",
        "next",
        "next step",
        "keep going",
        "please continue",
        "ok",
        "yes",
    ]
    .iter()
    .any(|word| text.eq_ignore_ascii_case(word))
}

pub fn chat_memory_query(session: &Session, message: &str) -> RecallQuery {
    let mut query = RecallQuery::plain(message);
    if session.pending_mcp.is_none() && needs_subject(message) {
        if let Some(text) = session.events.iter().rev().find_map(|event| match event {
            SessionEvent::UserMessage { text, .. }
                if !text.trim().is_empty() && !needs_subject(text) =>
            {
                Some(text)
            }
            _ => None,
        }) {
            query.background.clone_from(text);
        }
    }
    query
}

/// `message` is the operator's plain instruction for a preview. Pass an empty
/// string at dispatch to resolve the latest effective instruction for this lane.
pub fn worker_memory_query(team: &Team, worker: &TeamAgent, message: &str) -> RecallQuery {
    let instruction = if message.trim().is_empty() {
        active_instructions(team, worker)
            .rev()
            .find(|m| !m.text.trim().is_empty())
            .map_or("", |m| m.text.as_str())
    } else {
        message
    };
    let mut fields = Vec::new();
    for field in [instruction, &worker.prompt, &team.goal, &worker.role] {
        let field = field.trim();
        if !field.is_empty() && !fields.contains(&field) {
            fields.push(field);
        }
    }
    let Some((primary, rest)) = fields.split_first() else {
        return RecallQuery::default();
    };
    RecallQuery {
        primary: (*primary).to_owned(),
        background: rest.join("\n"),
    }
}

/// Match consultation::Plan's single-use instruction, including a proposal
/// follow-up which is deliberately absent from ordinary assignments.
pub(in crate::harness) fn consultation_memory_query(
    team: &Team,
    worker: &TeamAgent,
) -> RecallQuery {
    let request = team.messages.iter().rev().find(|m| !m.queued).filter(|m| {
        m.agent_id.as_deref() == Some(&worker.id) && m.source.as_deref() == Some("user")
    });
    RecallQuery::plain(request.map_or("", |m| m.text.as_str()))
}

/// Only requests admitted to this side turn can set its topic. Don't pull
/// the deferred primary assignment or unrelated tunnel history into recall.
pub(in crate::harness) fn cowork_memory_query(
    team: &Team,
    worker: &TeamAgent,
    invitations: &[String],
) -> RecallQuery {
    let mut requests = Vec::new();
    for request in team
        .tunnels
        .iter()
        .filter(|t| t.participants.contains(&worker.id))
        .flat_map(|t| &t.messages)
        .filter(|m| {
            m.to == worker.id
                && invitations.contains(&m.id)
                && matches!(m.kind.as_str(), "cowork_invite" | "question")
        })
    {
        requests.push(request.text.as_str());
        if let Some(data) = &request.data {
            request_text(data, &mut requests);
        }
    }
    RecallQuery {
        primary: requests.join("\n"),
        background: worker.role.clone(),
    }
}

// A data-only invitation can have a generic human-readable caption. Extract
// instruction fields without indexing receipts, paths, or an entire JSON blob.
fn request_text<'a>(data: &'a serde_json::Value, fields: &mut Vec<&'a str>) {
    use serde_json::Value;
    match data {
        Value::String(text) if !text.trim().is_empty() && fields.last() != Some(&text.as_str()) => {
            fields.push(text);
        }
        Value::Array(items) => {
            for item in items {
                request_text(item, fields);
            }
        }
        Value::Object(map) => {
            for key in [
                "summary",
                "work",
                "task",
                "instruction",
                "question",
                "requirements",
            ] {
                if let Some(item) = map.get(key) {
                    request_text(item, fields);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
