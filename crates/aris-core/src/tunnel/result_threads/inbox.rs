//! Project sidebar and CLI index. A pending item belongs to the recipient of
//! the latest message. Reading it neither acknowledges the item nor wakes a role.
use super::{
    available_role, enabled, endpoint, named, own_team, project_results, store, transcript,
    Binding, Endpoint, Runtime, Thread, DENIED,
};
use anyhow::{ensure, Result};
use chrono::{DateTime, FixedOffset};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const UPDATED: &str = "这条协商待办已变化或已处理，请刷新协商收件箱。";

struct Head {
    binding: Binding,
    tunnel_id: String,
    message_id: String,
    kind: String,
    at: String,
    time: DateTime<FixedOffset>,
}

// Retain only locators after verifying each chain. Never serialize a
// transcript, file, prompt, model setting or tool argument into the index.
fn head(mut thread: Thread) -> Option<Head> {
    let locator = |id: &str| {
        id.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    };
    if !locator(&thread.binding.reader_turn)
        || !locator(&thread.binding.published_turn)
        || !thread
            .messages
            .iter()
            .all(|m| project_results::shareable(&m.text))
    {
        return None;
    }
    let last = thread.messages.pop()?;
    Some(Head {
        binding: thread.binding,
        tunnel_id: thread.id,
        message_id: last.id,
        kind: last.kind,
        time: DateTime::parse_from_rfc3339(&last.at).ok()?,
        at: last.at,
    })
}

// Verify each distinct role once. Drop the (potentially large) team ledger
// before opening the next one. Archived roles are omitted without a warning.
fn participants<'a>(rt: &Runtime, heads: &'a [Head]) -> HashMap<&'a Endpoint, Option<Value>> {
    let mut teams = HashMap::<&str, HashSet<&Endpoint>>::new();
    for h in heads {
        for who in [&h.binding.reader, &h.binding.publisher] {
            teams.entry(&who.team_id).or_default().insert(who);
        }
    }
    let mut rows = HashMap::new();
    for (team_id, actors) in teams {
        let Ok(team) = rt.teams.inspection(rt, team_id) else {
            continue;
        };
        for who in actors {
            if let Ok(agent) = available_role(rt, &team, who) {
                rows.insert(who, agent.map(|agent| named(&team, agent, who)));
            }
        }
    }
    rows
}

pub fn inbox(rt: &Runtime) -> Result<Value> {
    let disabled =
        || json!({"workspace":rt.workspace_root,"enabled":false,"items":[],"incomplete":false});
    if !enabled(rt) {
        return Ok(disabled());
    }
    let mut heads = Vec::new();
    let mut malformed = false;
    let mut incomplete = store::visit_pending(rt, |thread| match head(thread) {
        Some(item) => heads.push(item),
        None => malformed = true,
    })? || malformed;
    heads.sort_unstable_by(|a, b| {
        b.time
            .cmp(&a.time)
            .then_with(|| a.tunnel_id.cmp(&b.tunnel_id))
    });
    let roles = participants(rt, &heads);
    let mut items = Vec::new();
    let mut messages = HashMap::new();
    let mut editions = HashMap::new();
    for h in &heads {
        let b = &h.binding;
        *messages.entry(&h.message_id).or_insert(0usize) += 1;
        *editions
            .entry((&b.reader, &b.publisher, &b.published_turn))
            .or_insert(0usize) += 1;
    }
    for h in &heads {
        let b = &h.binding;
        let pair = (roles.get(&b.reader), roles.get(&b.publisher));
        if matches!(pair, (Some(None), _) | (_, Some(None))) {
            continue;
        }
        let (Some(Some(reader)), Some(Some(publisher))) = pair else {
            incomplete = true;
            continue;
        };
        if messages[&h.message_id] != 1
            || editions[&(&b.reader, &b.publisher, &b.published_turn)] != 1
        {
            incomplete = true;
            continue;
        }
        items.push(json!({
            "tunnel_id":h.tunnel_id,"message_id":h.message_id,"kind":h.kind,"at":h.at,
            "result_id":b.result_id,"reader_turn":b.reader_turn,"published_turn":b.published_turn,
            "reader":reader,"publisher":publisher,
        }));
    }
    if !enabled(rt) {
        return Ok(disabled());
    }
    Ok(json!({"workspace":rt.workspace_root,"enabled":true,"items":items,"incomplete":incomplete}))
}

/// Resolve exactly one live inbox row. A stale link must not open a different
/// discussion, a more recent message or the rest of this worker's history.
pub fn inspect_pending(
    rt: &Runtime,
    team_id: &str,
    agent_id: &str,
    session_id: &str,
    tunnel_id: &str,
    message_id: &str,
) -> Result<Value> {
    ensure!(enabled(rt), DENIED);
    let who = endpoint(team_id, agent_id, session_id);
    let lookup = || store::get(rt, tunnel_id).map_err(|_| anyhow::anyhow!(UPDATED));
    let thread = lookup()?;
    let last = thread
        .messages
        .last()
        .ok_or_else(|| anyhow::anyhow!(UPDATED))?;
    let recipient = match last.kind.as_str() {
        "question" | "followup" => &thread.binding.publisher,
        "reply" => &thread.binding.reader,
        _ => anyhow::bail!(UPDATED),
    };
    ensure!(&who == recipient && last.id == message_id, UPDATED);
    let team = own_team(rt, &who)?;
    let view = transcript(rt, &who, &team, &thread)?;
    // The other side can respond or close while we check both ledgers.
    ensure!(lookup()? == thread, UPDATED);
    ensure!(enabled(rt), DENIED);
    Ok(
        json!({"workspace":rt.workspace_root,"team_id":team_id,"agent_id":agent_id,
        "session_id":session_id,"threads":[view],"incomplete":false}),
    )
}
