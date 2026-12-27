//! Project a single watched note into a read-only review. The update index
//! identifies candidates. Only a matching turn receipt can authorize an
//! answer body. Delivery links authorize names and paths, never file contents.
use crate::{
    harness::Team,
    project_memory::{impact::ImpactRow, sensitive, ReferenceKey, Revision},
    synthesis::{
        self,
        impact::{Impact, InboxLane, InboxTeam, MemoryUpdates},
    },
    Runtime, Session, SessionEvent,
};
use anyhow::Result;
use aris_protocol::TaskState;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

#[derive(Debug)]
pub(super) enum Evidence {
    Ready(Value),
    Skipped(&'static str),
    Deferred(&'static str),
}

const BUSY: &str = "相关会话仍在工作或等待补充信息，结束后自动复核";
const CHANGED: &str = "项目记忆或交付记录已变化，稍后重新核对";
const MISSING: &str = "部分会话或交付记录暂时无法读取，稍后重试";
const EMPTY: &str = "未找到仍需复核的旧版回答或交付";

fn label<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    let text = text.trim();
    if text.is_empty()
        || text.chars().any(char::is_control)
        || sensitive(text)
        || text.contains("://")
        || text.to_ascii_lowercase().starts_with("sk-")
    {
        fallback
    } else {
        text
    }
}

fn note(row: &Revision) -> Value {
    json!({"version":row.version, "updated_at":row.entry.updated_at,
           "title":row.entry.title, "content":row.entry.content})
}

fn research(row: &Revision) -> bool {
    aris_skill::scientific_workflow::matches(&row.entry.title)
        || aris_skill::scientific_workflow::matches(&row.entry.content)
}

fn busy(rt: &Runtime, session: &str) -> bool {
    rt.tasks.task_for_session(session).is_some_and(|task| {
        !matches!(
            task.state,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        )
    })
}

fn unsettled(rt: &Runtime, team: &Team) -> bool {
    matches!(
        team.status.as_str(),
        "planning" | "running" | "cancelling" | "waiting_input"
    ) || team.messages.iter().any(|m| m.queued)
        || team.admin.as_ref().is_some_and(|a| busy(rt, &a.session_id))
        || team.agents.iter().any(|a| {
            matches!(a.status.as_str(), "running" | "waiting_input")
                || busy(rt, &a.session_id)
                || crate::tunnel::pending_peer_turn(team, &a.id)
                || crate::tunnel::blocks_final(team, a)
        })
}

fn member<'a>(team: &'a Team, row: &ImpactRow) -> Option<(&'a str, &'a str)> {
    let source = &row.source;
    let role = match source.agent_id.as_deref() {
        Some(id) => {
            let agent = team
                .agents
                .iter()
                .find(|a| a.id == id && a.session_id == source.session_id)?;
            label(&agent.name, "团队成员")
        }
        None if team
            .admin
            .as_ref()
            .is_some_and(|a| a.session_id == source.session_id) =>
        {
            "Admin"
        }
        _ => return None,
    };
    Some((label(&team.name, "协作团队"), role))
}

type History<'a> = BTreeMap<u64, &'a Revision>;

fn direct_versions<'a>(
    team: &'a InboxTeam,
    id: &str,
    old: &History<'_>,
) -> BTreeMap<&'a str, BTreeSet<u64>> {
    let mut direct = BTreeMap::<_, BTreeSet<_>>::new();
    for lane in team.lanes.iter().filter(|lane| lane.status == "affected") {
        for link in &lane.memories {
            if link.id == id
                && link.change == "memory_updated"
                && matches!(link.relation.as_str(), "cited" | "searched" | "result")
            {
                if let Some(v) = link.version.filter(|v| old.contains_key(v)) {
                    direct.entry(lane.agent_id.as_str()).or_default().insert(v);
                }
            }
        }
    }
    direct
}

/// A preview's global revision also observes every other note in this team.
/// Compare just the affected lane and the watched note's publication inputs.
fn published(
    preview: &Impact,
    lane: &InboxLane,
    head: &Revision,
    versions: &BTreeSet<u64>,
) -> bool {
    let Some(current) = preview.lanes.iter().find(|item| {
        item.agent_id == lane.agent_id
            && item.session_id == lane.session_id
            && item.status == "affected"
            && item.files == lane.files
            && item.published_turn.is_some()
    }) else {
        return false;
    };
    versions.iter().all(|v| {
        current.reasons.iter().any(|reason| {
            reason.kind == "memory_updated"
                && reason.version == Some(*v)
                && reason.current_version == Some(head.version)
                && reason.target.as_ref().is_some_and(|target| {
                    target.id == head.entry.id && target.updated_at == head.entry.updated_at
                })
        })
    })
}

/// Prefer the live view (including unsaved archive edits). Reading an old
/// transcript must not activate it or recover an interrupted run.
fn inspect<T>(rt: &Runtime, sid: &str, read: impl FnOnce(&Session) -> T) -> Result<Option<T>> {
    if sid.is_empty() || sid.contains(['/', '\\', ':']) || sid.contains("..") {
        return Ok(None);
    }
    let check = |chat: &Session| {
        (chat.id == sid && !chat.archived && rt.session_in_project(chat)).then(|| read(chat))
    };
    if let Some(chat) = rt.sessions.get(sid) {
        return Ok(check(&chat.read()));
    }
    Ok(rt.sessions.durable_snapshot(sid)?.as_ref().and_then(check))
}

/// Require a unique, closed turn and its final visible response. A progress
/// message before a tool call is not a completed answer even if it has a trace.
fn answer<'a>(chat: &'a Session, row: &ImpactRow, old: &Revision) -> Option<(&'a str, bool)> {
    use SessionEvent::*;
    let events = &chat.events;
    let aid = row.assistant_id.as_deref()?;
    let unique = |matches: &dyn Fn(&SessionEvent) -> bool| {
        let mut hits = events
            .iter()
            .enumerate()
            .filter(|(_, event)| matches(event));
        let (pos, _) = hits.next()?;
        hits.next().is_none().then_some(pos)
    };
    let start = unique(&|e| matches!(e, TurnStart {id,..} if id == &row.turn_id))?;
    let end = unique(&|e| matches!(e, TurnEnd {id,..} if id == &row.turn_id))?;
    let pos = unique(&|e| matches!(e, AssistantMessage {id,..} if id == aid))?;
    if start >= pos
        || pos + 1 >= end
        || events[start + 1..end]
            .iter()
            .any(|e| matches!(e, TurnStart { .. } | TurnEnd { .. }))
        || events[pos + 2..end]
            .iter()
            .any(|e| matches!(e, AssistantMessage { .. } | ToolCall { .. }))
    {
        return None;
    }
    let AssistantMessage { text, at, .. } = &events[pos] else {
        return None;
    };
    let MemoryTrace {
        turn_id,
        assistant_id,
        references,
        ..
    } = &events[pos + 1]
    else {
        return None;
    };
    if *at != row.at
        || turn_id != &row.turn_id
        || assistant_id != aid
        || text.trim().is_empty()
        || sensitive(text)
    {
        return None;
    }
    let mut refs = references
        .iter()
        .filter(|r| r.id == old.entry.id && r.updated_at == old.entry.updated_at);
    let r = refs.next()?;
    if refs.next().is_some()
        || r.needs_confirmation
        || r.cited != row.cited
        || r.searched != row.searched
        || r.provided != row.provided
        || r.via_results != row.via_results
    {
        return None;
    }
    Some((
        text,
        chat.scientific_context(&events[start..=end])
            || aris_skill::scientific_workflow::matches(text),
    ))
}

pub(super) fn collect(
    rt: &Runtime,
    updates: &MemoryUpdates,
    id: &str,
    version: u64,
) -> Result<Evidence> {
    if !rt.memory_access().0 {
        return Ok(Evidence::Deferred("项目记忆读取已关闭"));
    }
    if updates.workspace != rt.workspace_root.to_string_lossy() {
        return Ok(Evidence::Deferred(CHANGED));
    }
    let memory = &rt.project_memory;
    if !memory.active_turns(id).is_empty() {
        return Ok(Evidence::Deferred(BUSY));
    }
    let Some(index) = updates.notes.iter().find(|n| n.id == id) else {
        return Ok(if updates.incomplete {
            Evidence::Deferred(MISSING)
        } else {
            Evidence::Skipped(EMPTY)
        });
    };
    if index.deleted || version <= 1 {
        return Ok(Evidence::Skipped(EMPTY));
    }
    let history = memory.sync_history(id)?;
    let Some(head) = history.last() else {
        return Ok(Evidence::Deferred(MISSING));
    };
    if head.version != version
        || index.version != version
        || index.updated_at != head.entry.updated_at
        || head.action == "deleted"
        || history
            .windows(2)
            .any(|w| w[0].entry.updated_at >= w[1].entry.updated_at)
    {
        return Ok(Evidence::Deferred(CHANGED));
    }
    let key = ReferenceKey {
        id: id.into(),
        updated_at: index.updated_at,
    };
    let states = memory.delivery_versions(std::slice::from_ref(&key))?;
    if !states.get(&key).is_some_and(|s| {
        s.target.as_ref() == Some(&key)
            && s.current_version == Some(version)
            && s.version == Some(version)
            && s.change.is_none()
    }) {
        return Ok(Evidence::Deferred("请先核对已合并、冲突或过期的记忆"));
    }
    if sensitive(&head.entry.title) || sensitive(&head.entry.content) {
        return Ok(Evidence::Skipped("记忆可能含有凭据，已跳过复核"));
    }
    let old: History<'_> = history
        .iter()
        .filter(|r| {
            r.version < version
                && r.action != "deleted"
                && (r.entry.title != head.entry.title || r.entry.content != head.entry.content)
                && !sensitive(&r.entry.title)
                && !sensitive(&r.entry.content)
        })
        .map(|r| (r.version, r))
        .collect();
    if old.is_empty() {
        return Ok(Evidence::Skipped(EMPTY));
    }
    records(rt, updates, head, &old)
}

fn records(
    rt: &Runtime,
    updates: &MemoryUpdates,
    head: &Revision,
    old: &History<'_>,
) -> Result<Evidence> {
    let id = head.entry.id.as_str();
    let mut readers = Vec::new();
    let mut teams = BTreeSet::new();
    for reader in updates
        .readers
        .iter()
        .filter(|r| r.note_id == id && !r.latest.source.archived)
    {
        if reader.latest.active {
            return Ok(Evidence::Deferred(BUSY));
        }
        let Some(row) = reader.previous.as_ref() else {
            continue;
        };
        if !matches!(reader.status.as_str(), "pending" | "mixed")
            || row.source.archived
            || row.active
            || row.assistant_id.is_none()
            || !old.contains_key(&row.version)
            || (!row.cited && !row.searched && row.via_results.is_empty())
        {
            continue;
        }
        if row.source.kind == "team" {
            teams.insert(row.source.id.as_str());
        }
        readers.push(row);
    }
    let deliveries: Vec<_> = updates
        .teams
        .iter()
        .filter(|t| !t.archived)
        .map(|t| (t, direct_versions(t, id, old)))
        .filter(|(_, direct)| !direct.is_empty())
        .collect();
    teams.extend(deliveries.iter().map(|(t, _)| t.team_id.as_str()));
    let mut ledgers = BTreeMap::new();
    for tid in teams {
        let Some(team) = rt.teams.project_ledger(tid)? else {
            continue;
        };
        if team.id != tid || team.archived {
            continue;
        }
        if unsettled(rt, &team) {
            return Ok(Evidence::Deferred(BUSY));
        }
        ledgers.insert(tid, team);
    }

    let mut used = BTreeSet::new();
    let mut evidence = Vec::new();
    let mut scientific = research(head);
    let mut omitted = 0usize;
    readers.sort_by_key(|row| &row.source.session_id);
    for row in readers {
        let source = &row.source;
        let sid = &source.session_id;
        let owner = match source.kind {
            "chat"
                if sid == &source.id
                    && !rt.tasks.is_team_session(sid)
                    && !rt.teams.owns_session(sid)? =>
            {
                None
            }
            "team" => {
                let Some(names) = ledgers.get(source.id.as_str()).and_then(|t| member(t, row))
                else {
                    continue;
                };
                Some(names)
            }
            _ => continue,
        };
        if busy(rt, sid) {
            return Ok(Evidence::Deferred(BUSY));
        }
        let relation = if row.cited {
            "cited"
        } else if row.searched {
            "searched"
        } else {
            "result"
        };
        let found = inspect(rt, sid, |chat| {
            if chat.pending_mcp.is_some() {
                return Err(BUSY);
            }
            let (conversation, role) = owner.unwrap_or_else(|| {
                (
                    label(chat.name.as_deref().unwrap_or(""), "独立聊天"),
                    "助手",
                )
            });
            Ok(answer(chat, row, old[&row.version]).map(|(text, science)| {
                scientific |= science;
                json!({"id":format!("A{}", evidence.len()+1), "kind":"answer", "conversation":conversation,
                       "role":role,"version":row.version,"relation":relation,"at":row.at,"text":text})
            }))
        })?;
        match found {
            Some(Ok(Some(item))) => {
                evidence.push(item);
                used.insert(row.version);
            }
            Some(Err(reason)) => return Ok(Evidence::Deferred(reason)),
            _ => omitted += 1,
        }
    }

    // A fresh reading supersedes a reader's own old answer, but cannot
    // update an existing publication. Follow only this note's affected graph.
    let mut count = 0;
    for (affected, direct) in deliveries {
        let Some(team) = ledgers.get(affected.team_id.as_str()) else {
            continue;
        };
        let preview = synthesis::impact::preview(rt, team)?;
        for lane in affected
            .lanes
            .iter()
            .filter(|l| l.status == "affected" && l.memories.iter().any(|m| m.id == id))
        {
            let Some(agent) = team
                .agents
                .iter()
                .find(|a| a.id == lane.agent_id && a.session_id == lane.session_id)
            else {
                return Ok(Evidence::Deferred(CHANGED));
            };
            let mut versions = direct
                .get(lane.agent_id.as_str())
                .cloned()
                .unwrap_or_default();
            if !published(&preview, lane, head, &versions) {
                return Ok(Evidence::Deferred(CHANGED));
            }
            let downstream = lane
                .memories
                .iter()
                .any(|m| m.id == id && m.relation == "downstream" && m.change == "downstream");
            if downstream {
                for parent in synthesis::ancestors(team, agent)? {
                    if let Some(prior) = direct.get(parent.id.as_str()) {
                        versions.extend(prior);
                    }
                }
            }
            if versions.is_empty() {
                continue;
            }
            match inspect(rt, &agent.session_id, |chat| chat.pending_mcp.is_some())? {
                Some(true) => return Ok(Evidence::Deferred(BUSY)),
                None => {
                    omitted += 1;
                    continue;
                }
                Some(false) => {}
            }
            scientific |= team.research_for_worker(&agent.id);
            used.extend(&versions);
            count += 1;
            let files: Vec<_> = agent
                .files
                .iter()
                .map(|f| label(f, ""))
                .filter(|f| !f.is_empty())
                .collect();
            evidence.push(json!({"id":format!("D{count}"), "kind":"delivery",
                "conversation":label(&team.name, "协作团队"),"role":label(&agent.name, "团队成员"),
                "versions":versions,"relation":if downstream {"downstream"} else {"direct"},"files":files}));
        }
    }
    if evidence.is_empty() {
        return Ok(if updates.incomplete {
            Evidence::Deferred(MISSING)
        } else {
            Evidence::Skipped(EMPTY)
        });
    }
    let previous: Vec<_> = used
        .iter()
        .map(|v| {
            scientific |= research(old[v]);
            note(old[v])
        })
        .collect();
    Ok(Evidence::Ready(
        json!({"current":note(head),"previous":previous,
        "evidence":evidence,"scientific":scientific,"omitted":omitted}),
    ))
}
