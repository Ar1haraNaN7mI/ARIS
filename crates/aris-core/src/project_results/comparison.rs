//! Compare a receipt the reader already holds with the same publisher's
//! current public delivery. Never open a file from a model-supplied path.
use super::*;
use crate::SessionEvent;
use chrono::{DateTime, Utc};
use std::collections::HashMap;

#[cfg(test)]
mod tests;

const MISSING: &str = "这一轮没有对应的成功读取记录，请从原会话中选择已读取的项目成果";
const INVALID: &str = "项目成果读取回执不完整或与原始交付不符";
const AMBIGUOUS: &str = "读取记录存在冲突，无法确认原稿";
const OUTSIDE: &str = "请在当前项目中选择未归档的原接收会话";

pub(super) fn turns(events: &[SessionEvent]) -> impl Iterator<Item = (&str, &[SessionEvent])> {
    events.iter().enumerate().filter_map(|(i, event)| {
        let SessionEvent::TurnStart { id, .. } = event else {
            return None;
        };
        let tail = &events[i + 1..];
        // An interrupted turn can lack TurnEnd. A receipt never crosses a
        // boundary, even if a provider recycles a call ID in the next turn.
        let end = tail
            .iter()
            .position(|e| {
                matches!(
                    e,
                    SessionEvent::TurnStart { .. } | SessionEvent::TurnEnd { .. }
                )
            })
            .unwrap_or(tail.len());
        Some((id.as_str(), &tail[..end]))
    })
}

fn same_read(a: &Value, b: &Value) -> bool {
    // Usage guidance can change between ARIS releases.
    [
        "action",
        "result",
        "saved_at",
        "text",
        "files",
        "references",
    ]
    .iter()
    .all(|&field| a[field] == b[field])
}

pub(super) fn receipt(
    events: &[SessionEvent],
    result_id: &str,
) -> Result<Option<(Value, DateTime<Utc>)>> {
    // Some adapters synthesize call_0 in every model step. Never pair a
    // request and response across steps, or reject an independent earlier
    // search for having used the same provider ID as a subsequent read.
    let mut found = None;
    for step in events.split(|event| {
        matches!(
            event,
            SessionEvent::StepStart { .. } | SessionEvent::StepEnd { .. }
        )
    }) {
        if let Some((value, at)) = step_read(step, result_id)? {
            if let Some((prior, _)) = &found {
                ensure!(same_read(prior, &value), AMBIGUOUS);
            }
            found = Some((value, at));
        }
    }
    Ok(found)
}

fn step_read(events: &[SessionEvent], result_id: &str) -> Result<Option<(Value, DateTime<Utc>)>> {
    // Count both calls and responses for the selected IDs only. A duplicate
    // call ID on another tool cannot lend its response to project_results.
    let mut calls = HashMap::new();
    for event in events {
        if let SessionEvent::ToolCall {
            call_id,
            name,
            arguments,
            ..
        } = event
        {
            if action(name, arguments) == Some("read") && arguments["result_id"] == result_id {
                ensure!(!call_id.trim().is_empty(), INVALID);
                calls.insert(call_id, 0);
            }
        }
    }
    if calls.is_empty() {
        return Ok(None);
    }
    let mut found = None;
    for event in events {
        match event {
            SessionEvent::ToolCall { call_id, .. } => {
                if let Some(step) = calls.get_mut(call_id) {
                    ensure!(*step == 0, AMBIGUOUS);
                    *step = 1;
                }
            }
            SessionEvent::ToolResult {
                call_id,
                name,
                ok,
                content,
                at,
                ..
            } => {
                let Some(step) = calls.get_mut(call_id) else {
                    continue;
                };
                ensure!(*step == 1 && name == NAME, AMBIGUOUS);
                *step = 2;
                if !ok {
                    continue;
                }
                let value: Value =
                    serde_json::from_str(content).map_err(|_| anyhow::anyhow!(INVALID))?;
                ensure!(
                    value["action"] == "read" && value["result"]["result_id"] == result_id,
                    INVALID
                );
                if let Some((prior, _)) = &found {
                    ensure!(same_read(prior, &value), AMBIGUOUS);
                }
                found = Some((value, *at));
            }
            _ => {}
        }
    }
    Ok(found)
}

fn selected_turn<'a>(events: &'a [SessionEvent], turn_id: &str) -> Result<&'a [SessionEvent]> {
    let mut matches = turns(events).filter(|(id, _)| *id == turn_id);
    let (_, selected) = matches.next().context(MISSING)?;
    ensure!(matches.next().is_none(), AMBIGUOUS);
    Ok(selected)
}

pub(super) fn native(events: &[SessionEvent], turn: &str, stage: &str) -> bool {
    events.iter().any(|e| {
        matches!(e, SessionEvent::ModelReceipt { turn_id, receipt, .. }
        if turn_id == turn && receipt.stage == stage)
    })
}

#[cfg(test)]
fn original(events: &[SessionEvent], turn_id: &str, result_id: &str) -> Result<Value> {
    Ok(receipt(selected_turn(events, turn_id)?, result_id)?
        .context(MISSING)?
        .0)
}

fn reread(events: &[SessionEvent], turn_id: &str, current: &Value) -> Option<Value> {
    let result_id = current["result"]["result_id"].as_str()?;
    let history = turns(events).collect::<Vec<_>>();
    let selected = history.iter().position(|(id, _)| *id == turn_id)?;
    let mut counts = HashMap::new();
    for &(id, _) in &history {
        *counts.entry(id).or_insert(0) += 1;
    }
    for &(id, events) in history[selected + 1..].iter().rev() {
        if id.trim().is_empty() || counts[id] != 1 {
            continue;
        }
        if let Ok(Some((value, at))) = receipt(events, result_id) {
            if same_read(&value, current) {
                return Some(json!({"turn_id":id,"at":at}));
            }
        }
        // A rename changes the catalog ID, but not the immutable author
        // turn. Check the full contents now, then authenticate the old
        // label against that snapshot outside the session guard.
        let meta = &current["result"];
        let Some(team) = meta["team_id"].as_str() else {
            continue;
        };
        let mut checked = HashSet::new();
        for event in events.iter().rev() {
            let SessionEvent::ToolCall {
                name, arguments, ..
            } = event
            else {
                continue;
            };
            let Some(alias) = arguments["result_id"].as_str() else {
                continue;
            };
            if alias == result_id
                || action(name, arguments) != Some("read")
                || result_team(alias).ok() != Some(team)
                || !checked.insert(alias)
            {
                continue;
            }
            let Ok(Some((mut prior, at))) = receipt(events, alias) else {
                continue;
            };
            if !["team_id", "agent_id", "session_id", "turn_id", "saved_at"]
                .iter()
                .all(|&key| prior["result"][key] == meta[key])
            {
                continue;
            }
            let old = std::mem::replace(&mut prior["result"], meta.clone());
            if same_read(&prior, current) {
                return Some(json!({"turn_id":id,"at":at,"result":old}));
            }
        }
    }
    None
}

// A missing historical snapshot must not turn a directory entry, an indexed
// page or a truncated receipt into an apparent publication.
fn complete(value: &Value, source: &ResultSource) -> bool {
    let (Some(text), Some(files), Some(links)) = (
        value["text"].as_str(),
        value["files"].as_array(),
        value["references"].as_array(),
    ) else {
        return false;
    };
    let mut paths = HashSet::new();
    (!text.trim().is_empty() || !files.is_empty())
        && shareable(text)
        && value["saved_at"] == source.saved_at
        && DateTime::parse_from_rfc3339(&source.saved_at).is_ok()
        && files.len() == source.files.len()
        && files.iter().zip(&source.files).all(|(file, path)| {
            file["path"] == *path
                && !path.trim().is_empty()
                && paths.insert(path)
                && shareable(path)
                && file["text"].as_str().is_some_and(|body| {
                    shareable(body) && file["sha256"] == format!("{:x}", Sha256::digest(body))
                })
        })
        && value["result"]["reference_count"] == links.len()
        && links.iter().all(|link| {
            link["tool"] == "web_crawl"
                && link["url"]
                    .as_str()
                    .and_then(synthesis::reusable_url)
                    .is_some()
                && link["event_id"].as_str().is_some_and(|s| !s.is_empty())
                && link["source_agent_id"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
        })
}

pub(super) fn verify(runtime: &Runtime, before: &Value, team_id: &str) -> Result<bool> {
    let author: ResultSource =
        serde_json::from_value(before["result"].clone()).map_err(|_| anyhow::anyhow!(INVALID))?;
    ensure!(
        author.team_id == team_id
            && [&author.agent_id, &author.session_id, &author.turn_id]
                .iter()
                .all(|id| !id.trim().is_empty())
            && shareable(&author.team_name)
            && shareable(&author.agent_name)
            && shareable(&author.agent_id)
            && complete(before, &author),
        INVALID
    );
    let Some((source, at)) =
        synthesis::historical_result(runtime, team_id, &author.agent_id, &author.turn_id)
            .map_err(|_| anyhow::anyhow!(INVALID))?
    else {
        // Preserve the reader's own receipt but never redirect a lookup to
        // an author whose identity can no longer be verified.
        return Ok(false);
    };
    // Use names as recorded at read time, even if the team has been renamed.
    let meta = publication_meta(
        runtime,
        team_id,
        &author.team_name,
        &author.agent_name,
        &source,
        &at,
    )
    .context(INVALID)?;
    ensure!(same_read(before, &read_payload(&meta, source)), INVALID);
    Ok(true)
}

/// Inspect a historical read without adding a tool call, a new receipt, or
/// a memory dependency. The selected turn belongs to the *reader*.
pub fn compare(
    runtime: &Runtime,
    session_id: &str,
    turn_id: &str,
    result_id: &str,
) -> Result<Value> {
    inspect(runtime, session_id, turn_id, result_id, None)
}

/// Recheck both endpoints just before navigating. Only the locator travels
/// through the workspace switch, never a copied document or a transcript.
pub fn link(
    runtime: &Runtime,
    session_id: &str,
    turn_id: &str,
    result_id: &str,
    current_id: &str,
) -> Result<Value> {
    inspect(runtime, session_id, turn_id, result_id, Some(current_id))
}

fn inspect(
    runtime: &Runtime,
    session_id: &str,
    turn_id: &str,
    result_id: &str,
    expected: Option<&str>,
) -> Result<Value> {
    ensure!(enabled(runtime), "项目成果读取已关闭");
    ensure!(!turn_id.trim().is_empty(), MISSING);
    let team_id = result_team(result_id)?;
    ensure!(runtime.session_id_in_project(session_id), OUTSIDE);
    // Archiving a team changes its ledger, not the worker session files.
    let stage =
        if runtime.teams.owns_session(session_id)? || runtime.tasks.is_team_session(session_id) {
            let team = runtime
                .teams
                .cached_session_team(session_id)
                .context(OUTSIDE)?;
            ensure!(!team.archived, OUTSIDE);
            if team
                .admin
                .as_ref()
                .is_some_and(|a| a.session_id == session_id)
            {
                "admin"
            } else {
                "worker"
            }
        } else {
            "chat"
        };
    let chat = runtime
        .sessions
        .inspect_session(session_id)
        .map_err(|_| anyhow::anyhow!(OUTSIDE))?;
    let (before, native_read) = {
        let chat = chat.read();
        ensure!(!chat.archived && chat.id == session_id, OUTSIDE);
        let selected = selected_turn(&chat.events, turn_id)?;
        let owned = native(selected, turn_id, stage);
        ensure!(
            expected.is_none() || owned,
            "请从实际发起读取的原会话联系作者。"
        );
        (receipt(selected, result_id)?.context(MISSING)?.0, owned)
    };
    // No session guard while inspecting the publisher (which may itself
    // have delivered a report in this session).
    let verified = verify(runtime, &before, team_id)?;
    let current = if verified {
        publisher_result(runtime, &before["result"])?
    } else {
        None
    };
    let run = current.as_ref().and_then(|p| p.source.run_id.clone());
    if let Some(id) = expected {
        ensure!(
            current.as_ref().is_some_and(|p| p.meta["result_id"] == id)
                && run.as_deref().is_some_and(|r| !r.trim().is_empty()),
            "原作者或交付版本已变化，请刷新读取记录。"
        );
    }
    let (status, current) = match current {
        None => ("unavailable", Value::Null),
        Some(p) if p.meta["result_id"] == result_id => ("same", Value::Null),
        Some(p) => ("changed", read_payload(&p.meta, p.source)),
    };
    let mut reread = {
        let chat = chat.read();
        ensure!(!chat.archived && chat.id == session_id, OUTSIDE);
        match status {
            "same" => reread(&chat.events, turn_id, &before),
            "changed" => reread(&chat.events, turn_id, &current),
            _ => None,
        }
    };
    if let Some(alias) = reread.as_ref().and_then(|read| read.get("result")) {
        let mut renamed = if status == "same" {
            before.clone()
        } else {
            current.clone()
        };
        renamed["result"] = alias.clone();
        if !verify(runtime, &renamed, team_id).unwrap_or(false) {
            reread = None;
        }
    }
    ensure!(enabled(runtime), "项目成果读取已关闭");
    if expected.is_some() {
        let publisher = if status == "same" {
            &before["result"]
        } else {
            &current["result"]
        };
        return Ok(json!({
            "workspace":runtime.workspace_root, "publisher":publisher, "run_id":run,
            "session_id":session_id, "turn_id":turn_id, "result_id":result_id,
            "current":before["result"]["turn_id"] == publisher["turn_id"],
            "reread":reread.is_some()
        }));
    }
    let mut result = json!({"session_id":session_id,"turn_id":turn_id,"result_id":result_id,
        "status":status,"reread":reread,"native_read":native_read});
    result["before"] = before;
    result["current"] = current;
    if !verified {
        result["reason"] = json!("missing_snapshot");
    }
    Ok(result)
}
