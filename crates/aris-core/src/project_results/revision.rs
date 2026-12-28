//! Bind one persisted revision request to an author's own completed turn.
//! Only immutable publication snapshots are read, never working files or
//! paths supplied by a prompt, tool, or client.
use super::*;
use crate::{harness::TeamMessage, SessionEvent, TaskState};
use aris_llm::AttemptStatus;
use aris_protocol::RunState;
use chrono::{DateTime, Utc};
use std::cell::OnceCell;

#[cfg(test)]
mod tests;

const CLOSED: &str = "项目成果读取已关闭。";
const OUTSIDE: &str = "请在原项目中选择未归档的作者团队和原会话。";
const INVALID: &str = "修订清单或派工记录不完整，无法核对本次修订。";
const MISSING: &str = "本轮缺少与修订清单一致的作者指令、成功模型回执或结束记录。";
const SNAPSHOT: &str = "修订前后的交付快照不完整或与作者记录不符。";
const PRIVATE: &str = "这份修订包含不宜共享的内容，无法在此对照。";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    result_id: String,
    published_turn: String,
    current_id: String,
    current_turn: String,
    session_id: String,
    instruction: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review_heading: Option<String>,
    items: Vec<Item>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    tunnel_id: String,
    reader_turn: String,
    question_id: String,
    reply_id: String,
    message_id: String,
    note: String,
}

fn identifier(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
}

fn parse_plan(team: &Team, message: &TeamMessage, session: &str) -> Result<Plan> {
    let mut lines = message.text.lines();
    ensure!(lines.next() == Some("【按采纳意见修订】"), INVALID);
    let plan: Plan = serde_json::from_str(lines.next().context(INVALID)?)
        .map_err(|_| anyhow::anyhow!(INVALID))?;
    ensure!(
        plan.session_id == session
            && !plan.items.is_empty()
            && result_team(&plan.result_id).ok() == Some(team.id.as_str())
            && result_team(&plan.current_id).ok() == Some(team.id.as_str())
            && identifier(&plan.published_turn)
            && identifier(&plan.current_turn)
            && (plan.result_id != plan.current_id || plan.published_turn == plan.current_turn),
        INVALID
    );
    let mut threads = HashSet::new();
    let mut messages = HashSet::new();
    for row in &plan.items {
        ensure!(
            identifier(&row.tunnel_id)
                && threads.insert(&row.tunnel_id)
                && identifier(&row.reader_turn)
                && [&row.question_id, &row.reply_id, &row.message_id]
                    .into_iter()
                    .all(|id| identifier(id) && messages.insert(id)),
            INVALID
        );
        ensure!(shareable(&row.note), PRIVATE);
    }
    ensure!(shareable(&plan.instruction), PRIVATE);
    if let Some(heading) = &plan.review_heading {
        ensure!(
            heading
                .strip_prefix("## 修订说明 · ")
                .is_some_and(|digest| digest.len() == 12
                    && digest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))),
            INVALID
        );
    }
    Ok(plan)
}

struct Dispatch<'a> {
    worker: WorkerDispatch<'a>,
    team_name: &'a str,
    agent_name: &'a str,
    plan: Plan,
}

/// A single instruction issued to one native worker. Publication revisions
/// and reviewer follow-ups have different ledgers but the same wire format.
pub(crate) struct WorkerDispatch<'a> {
    team_id: &'a str,
    author: &'a TeamAgent,
    message: &'a TeamMessage,
    at: DateTime<Utc>,
    indexed: OnceCell<Value>,
}

fn dispatch<'a>(team: &'a Team, agent: &str, session: &str, request: &str) -> Result<Dispatch<'a>> {
    let mut owners = team
        .agents
        .iter()
        .filter(|a| a.id == agent || a.session_id == session);
    let author = owners.next().context(OUTSIDE)?;
    ensure!(
        owners.next().is_none()
            && !agent.trim().is_empty()
            && author.id == agent
            && !session.trim().is_empty()
            && author.session_id == session
            && author
                .subagent_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            && team.admin.as_ref().is_none_or(|a| a.session_id != session)
            && publication_role(team, author),
        OUTSIDE
    );
    let mut events = team
        .events
        .iter()
        .filter(|e| e.kind == "edition_revision" && e.message == request);
    let event = events.next().context(INVALID)?;
    let mut messages = team.messages.iter().filter(|m| m.id == request);
    let message = messages.next().context(INVALID)?;
    ensure!(
        identifier(request)
            && events.next().is_none()
            && messages.next().is_none()
            && event.agent_id.as_deref() == Some(agent)
            && message.agent_id == event.agent_id
            && message.source.as_deref() == Some("user")
            && !message.queued
            && !message.cascade,
        INVALID
    );
    let at = event.at.parse::<DateTime<Utc>>().context(INVALID)?;
    ensure!(
        message.at.parse::<DateTime<Utc>>().context(INVALID)? <= at,
        INVALID
    );
    // Catalog hashes include both display names. Older ledgers can only be
    // verified with today's names if they still reproduce the original ID.
    let (team_name, agent_name) = event
        .edition_names
        .as_ref()
        .map(|n| (&n.team_name, &n.agent_name))
        .unwrap_or((&team.name, &author.name));
    ensure!(
        !sensitive(&team.goal)
            && [team_name, agent_name, &team.name, &author.name, &author.id]
                .iter()
                .all(|s| shareable(s)),
        PRIVATE
    );
    Ok(Dispatch {
        worker: WorkerDispatch::new(team, author, message, at),
        team_name,
        agent_name,
        plan: parse_plan(team, message, session)?,
    })
}

impl<'a> WorkerDispatch<'a> {
    pub(crate) fn new(
        team: &'a Team,
        author: &'a TeamAgent,
        message: &'a TeamMessage,
        at: DateTime<Utc>,
    ) -> Self {
        Self {
            team_id: &team.id,
            author,
            message,
            at,
            indexed: OnceCell::new(),
        }
    }

    // Recompute the exact index from the original instruction. Reading an
    // evidence path from the transcript would trust mutable, untrusted data.
    fn index(&self) -> Option<Value> {
        let m = self.message;
        let text = serde_json::to_string(&json!({"id":m.id,"source":"user","at":m.at,
            "to":self.author.id,"text":m.text}))
        .ok()?;
        let (parts, count) = synthesis::context_parts(&text).ok()?;
        let path = format!(
            ".aris/evidence/{}/{:x}.txt",
            self.team_id,
            Sha256::digest(parts)
        );
        let mut index = synthesis::context_reference(&path, &text, count);
        index["id"] = json!(m.id);
        Some(index)
    }

    pub(crate) fn received(&self, text: &str) -> bool {
        let Some(brief) = text
            .lines()
            .last()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .filter(|b| b["type"] == "aris.brief" && b["agent_id"] == self.author.id)
        else {
            return false;
        };
        let Some(rows) = brief["instructions"].as_array() else {
            return false;
        };
        let mut matching = rows.iter().filter(|row| row["id"] == self.message.id);
        let Some(row) = matching.next() else {
            return false;
        };
        if matching.next().is_some() {
            return false;
        }
        if row.get("content_path").is_some() {
            return row
                == self
                    .indexed
                    .get_or_init(|| self.index().unwrap_or(Value::Null));
        }
        let body = match (row.get("text"), row.get("text_ref")) {
            (Some(text), None) => text,
            (None, Some(field)) if field == "goal" || field == "assignment" => {
                &brief[field.as_str().unwrap_or_default()]
            }
            _ => return false,
        };
        row["source"] == "user"
            && row["to"] == self.author.id
            && row["at"] == self.message.at
            && body == &self.message.text
    }

    pub(crate) fn source(
        &self,
        runtime: &Runtime,
        turn: &str,
    ) -> Result<(DeliverySource, String, DateTime<Utc>, crate::TaskRecord)> {
        let (src, saved) =
            synthesis::historical_result(runtime, self.team_id, &self.author.id, turn)
                .map_err(|_| anyhow::anyhow!(SNAPSHOT))?
                .context(SNAPSHOT)?;
        let at = saved.parse::<DateTime<Utc>>().context(SNAPSHOT)?;
        ensure!(
            src.session_id == self.author.session_id
                && src.turn_id == turn
                && (!src.text.trim().is_empty() || !src.artifacts.is_empty()),
            SNAPSHOT
        );
        let task = runtime
            .tasks
            .task(src.task_id.as_deref().context(SNAPSHOT)?)
            .context(SNAPSHOT)?;
        let run = runtime
            .tasks
            .run(src.run_id.as_deref().context(SNAPSHOT)?)
            .context(SNAPSHOT)?;
        ensure!(
            task.state == TaskState::Completed
                && runtime.task_in_project(&task)
                && run.state == RunState::Completed
                && run.task_id == task.id
                && task.session_id.as_deref() == Some(&src.session_id)
                && task
                    .owner
                    .as_ref()
                    .is_some_and(|o| o.team_id == self.team_id
                        && o.agent_id == src.agent_id
                        && Some(&o.subagent_id) == self.author.subagent_id.as_ref()),
            SNAPSHOT
        );
        Ok((src, saved, at, task))
    }
}

impl Dispatch<'_> {
    #[cfg(test)]
    fn index(&self) -> Option<Value> {
        self.worker.index()
    }

    #[cfg(test)]
    fn received(&self, text: &str) -> bool {
        self.worker.received(text)
    }

    fn publication(
        &self,
        runtime: &Runtime,
        turn: &str,
    ) -> Result<(DeliverySource, Value, DateTime<Utc>)> {
        let (src, saved, at, _) = self.worker.source(runtime, turn)?;
        let mut paths = HashSet::new();
        ensure!(
            shareable(&src.text)
                && shareable(&src.event_id)
                && src
                    .references
                    .iter()
                    .all(|r| ["url", "event_id", "source_agent_id"]
                        .iter()
                        .all(|key| r[*key].as_str().is_some_and(shareable))),
            PRIVATE
        );
        for file in &src.artifacts {
            ensure!(shareable(&file.text) && shareable(&file.path), PRIVATE);
            ensure!(
                !file.path.trim().is_empty()
                    && paths.insert(&file.path)
                    && !file.event_id.is_empty()
                    && file.size_bytes == file.text.len()
                    && file.sha256 == format!("{:x}", Sha256::digest(file.text.as_bytes()))
                    && (file.reused || (file.task_id == src.task_id && file.run_id == src.run_id)),
                SNAPSHOT
            );
        }
        let meta = publication_meta(
            runtime,
            self.worker.team_id,
            self.team_name,
            self.agent_name,
            &src,
            &saved,
        )
        .context(SNAPSHOT)?;
        Ok((src, meta, at))
    }
}

// A fork can carry a copy of the conversation, but not its model receipts.
// Match within one closed worker turn and never across a recovery boundary.
fn turns<'a>(
    events: &'a [SessionEvent],
    dispatch: &Dispatch<'_>,
) -> Vec<(&'a str, &'a [SessionEvent], DateTime<Utc>)> {
    worker_turns(events, &dispatch.worker, Some(&dispatch.plan.current_turn))
}

pub(crate) fn worker_turns<'a>(
    events: &'a [SessionEvent],
    dispatch: &WorkerDispatch<'_>,
    exclude: Option<&str>,
) -> Vec<(&'a str, &'a [SessionEvent], DateTime<Utc>)> {
    matching_worker_turns(events, dispatch.at, exclude, |text| dispatch.received(text))
}

pub(crate) fn matching_worker_turns<'a>(
    events: &'a [SessionEvent],
    since: DateTime<Utc>,
    exclude: Option<&str>,
    accepts: impl Fn(&str) -> bool,
) -> Vec<(&'a str, &'a [SessionEvent], DateTime<Utc>)> {
    let mut seen = HashSet::new();
    let mut duplicate = HashSet::new();
    for event in events {
        match event {
            SessionEvent::TurnStart { id, .. } | SessionEvent::TurnEnd { id, .. } => {
                if !seen.insert((id, matches!(event, SessionEvent::TurnStart { .. }))) {
                    duplicate.insert(id);
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let SessionEvent::TurnStart { id, at, .. } = event else {
            continue;
        };
        if *at < since || !identifier(id) || duplicate.contains(id) || Some(id.as_str()) == exclude
        {
            continue;
        }
        let tail = &events[index + 1..];
        let Some(end) = tail.iter().position(|e| {
            matches!(
                e,
                SessionEvent::TurnStart { .. } | SessionEvent::TurnEnd { .. }
            )
        }) else {
            continue;
        };
        let SessionEvent::TurnEnd {
            id: last,
            at: finished,
        } = &tail[end]
        else {
            continue;
        };
        let slice = &tail[..end];
        if last == id && finished >= at
            && slice.iter().any(|e| matches!(e, SessionEvent::ModelReceipt { turn_id, receipt, .. }
                if turn_id == id && receipt.stage == "worker" && receipt.transport.status == AttemptStatus::Success))
            && matches!(slice.first(), Some(SessionEvent::UserMessage { text, .. }) if accepts(text)) {
            found.push((id.as_str(), slice, *finished));
        }
    }
    found
}

fn lookup(runtime: &Runtime, team_id: &str, session: &str) -> Result<Team> {
    ensure!(enabled(runtime), CLOSED);
    let team = runtime
        .teams
        .read(team_id)
        .map_err(|_| anyhow::anyhow!(OUTSIDE))?;
    ensure!(
        !team.archived
            && team.agents.iter().any(|a| a.session_id == session)
            && runtime.session_id_in_project(session),
        OUTSIDE
    );
    Ok(team)
}

/// Discover native candidate turns without following any evidence paths.
/// Publication verification is deferred until the caller chooses a turn.
pub fn revision_turns(
    runtime: &Runtime,
    team_id: &str,
    agent_id: &str,
    session_id: &str,
    request_id: &str,
) -> Result<Vec<String>> {
    let team = lookup(runtime, team_id, session_id)?;
    let binding = dispatch(&team, agent_id, session_id, request_id)?;
    let session = runtime
        .sessions
        .inspect_session(session_id)
        .map_err(|_| anyhow::anyhow!(OUTSIDE))?;
    let ids = {
        let chat = session.read();
        ensure!(!chat.archived && chat.id == session_id, OUTSIDE);
        turns(&chat.events, &binding)
            .into_iter()
            .map(|(id, _, _)| id.to_owned())
            .collect()
    };
    ensure!(enabled(runtime), CLOSED);
    Ok(ids)
}

/// Compare the publication actually assigned with the publication produced
/// by this worker turn. Later edits and renames cannot redirect either side.
pub fn revision_pair(
    runtime: &Runtime,
    team_id: &str,
    agent_id: &str,
    session_id: &str,
    request_id: &str,
    delivered_turn: &str,
) -> Result<Value> {
    let team = lookup(runtime, team_id, session_id)?;
    let binding = dispatch(&team, agent_id, session_id, request_id)?;
    ensure!(
        identifier(delivered_turn) && delivered_turn != binding.plan.current_turn,
        MISSING
    );
    let (before, original, baseline) = binding.publication(runtime, &binding.plan.current_turn)?;
    ensure!(
        original["result_id"] == binding.plan.current_id && baseline <= binding.worker.at,
        SNAPSHOT
    );
    let (after, revised, published) = binding.publication(runtime, delivered_turn)?;
    let session = runtime
        .sessions
        .inspect_session(session_id)
        .map_err(|_| anyhow::anyhow!(OUTSIDE))?;
    {
        let chat = session.read();
        ensure!(!chat.archived && chat.id == session_id, OUTSIDE);
        let (_, slice, end) = turns(&chat.events, &binding)
            .into_iter()
            .find(|(id, _, _)| *id == delivered_turn)
            .context(MISSING)?;
        ensure!(end <= published, SNAPSHOT);
        let mut answer = None;
        for event in slice {
            match event {
                SessionEvent::AssistantMessage { id, text, .. } if !text.trim().is_empty() => {
                    answer = Some((id, text))
                }
                SessionEvent::ToolCall { .. } => answer = None,
                _ => {}
            }
        }
        ensure!(
            match answer {
                Some((id, text)) => !id.is_empty() && *id == after.event_id && *text == after.text,
                None => after.event_id.is_empty() && after.text.is_empty(),
            },
            SNAPSHOT
        );
    }
    ensure!(enabled(runtime), CLOSED);
    Ok(
        json!({"workspace":runtime.workspace_root,"team_id":team_id,"agent_id":agent_id,
        "session_id":session_id,"request_id":request_id,"delivered_turn":delivered_turn,
        "plan":binding.plan,"before":read_payload(&original, before),"after":read_payload(&revised, after)}),
    )
}
