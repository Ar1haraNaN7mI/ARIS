//! Cross-team reuse has a stricter contract than viewing a historical delivery.
//! A stale retained publication remains readable in its original conversation.
use super::*;
use crate::project_memory::{Kind, MemoryReference};
use aris_protocol::RunState;

/// Public HTTP references only. Signed links and session-bearing URLs are
/// inappropriate to forward to another role, even on public documentation sites.
pub(crate) fn reusable_url(raw: &str) -> Option<String> {
    let normalized = public_evidence_url(raw)?;
    let url = reqwest::Url::parse(&normalized).ok()?;
    let private = |name: &str| {
        let key = name.to_ascii_lowercase().replace(['_', '-', '.'], "");
        matches!(
            key.as_str(),
            "key" | "auth" | "sig" | "code" | "pass" | "pwd" | "jwt" | "sid" | "session"
        ) || [
            "token",
            "secret",
            "signature",
            "credential",
            "password",
            "apikey",
            "sessionid",
            "authorization",
        ]
        .iter()
        .any(|part| key.contains(*part))
    };
    if crate::project_memory::sensitive(&normalized)
        || url
            .query_pairs()
            .any(|(key, value)| private(&key) || crate::project_memory::sensitive(&value))
        || url
            .fragment()
            .is_some_and(|fragment| fragment.contains('='))
    {
        return None;
    }
    Some(normalized)
}

fn bound_to_completed_run(runtime: &Runtime, team: &Team, agent: &TeamAgent) -> bool {
    let Some((task_id, run_id)) = agent.task_id.as_deref().zip(agent.run_id.as_deref()) else {
        return false;
    };
    let Some(task) = runtime.tasks.task(task_id) else {
        return false;
    };
    agent.status == "completed"
        && !task_id.is_empty()
        && !run_id.is_empty()
        && task.state == TaskState::Completed
        && task.session_id.as_deref() == Some(agent.session_id.as_str())
        && task.owner.as_ref().is_some_and(|o| {
            o.team_id == team.id
                && o.agent_id == agent.id
                && !o.subagent_id.is_empty()
                && agent.subagent_id.as_ref() == Some(&o.subagent_id)
        })
        && runtime.task_in_project(&task)
        && runtime.session_id_in_project(&agent.session_id)
        && runtime
            .tasks
            .latest_run_for_task(task_id)
            .is_some_and(|r| r.id == run_id && r.state == RunState::Completed)
}

// The immutable per-turn copy and the replaceable latest slot are published
// from exactly the same serialization. Check both before forwarding anything.
pub(super) fn verified_receipt(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
) -> Result<Option<(Snapshot, String)>> {
    if !bound_to_completed_run(runtime, team, agent) {
        return Ok(None);
    }
    let root = directory(&runtime.workspace_outer, &team.id)?;
    let latest = root.join(latest_name(&agent.id));
    if !latest.try_exists()?
        || !fs::symlink_metadata(&latest)?.is_file()
        || !root
            .canonicalize()?
            .starts_with(runtime.workspace_outer.canonicalize()?)
    {
        return Ok(None);
    }
    let bytes = fs::read(latest)?;
    let snapshot: Snapshot = serde_json::from_slice(&bytes)?;
    let source = &snapshot.owner;
    if snapshot.team_id != team.id
        || source.agent_id != agent.id
        || source.session_id != agent.session_id
        || source.task_id != agent.task_id
        || source.run_id != agent.run_id
        || source.turn_id.is_empty()
        || chrono::DateTime::parse_from_rfc3339(&snapshot.at).is_err()
        || (!source.text.trim().is_empty() && source.event_id.is_empty())
        || (source.text.trim().is_empty() && source.artifacts.is_empty())
    {
        return Ok(None);
    }
    let immutable = root.join(publication_name(&source.agent_id, &source.turn_id));
    let digest = hash(&bytes);
    if !immutable.try_exists()?
        || !fs::symlink_metadata(&immutable)?.is_file()
        || file_digest(&immutable)? != digest
    {
        return Ok(None);
    }
    let mut paths = HashSet::new();
    for file in &source.artifacts {
        if !agent.files.contains(&file.path)
            || !paths.insert(file.path.as_str())
            || file.event_id.is_empty()
            || file.size_bytes != file.text.len()
            || hash(file.text.as_bytes()) != file.sha256
            || (!file.reused && (file.task_id != source.task_id || file.run_id != source.run_id))
        {
            return Ok(None);
        }
    }
    if agent.delivery.is_some()
        && agent
            .files
            .iter()
            .filter(|path| is_text_output(path))
            .any(|path| !paths.contains(path.as_str()))
    {
        return Ok(None);
    }
    Ok(Some((snapshot, digest)))
}

fn verified(runtime: &Runtime, team: &Team, agent: &TeamAgent) -> Result<Option<Snapshot>> {
    let Some((mut snapshot, _)) = verified_receipt(runtime, team, agent)? else {
        return Ok(None);
    };
    let source = &snapshot.owner;
    // File publications don't have chat citations on the public delivery.
    // Consult the exact turn's recorded references for invalidation only.
    if !source.artifacts.is_empty() {
        let inspect = |session: &Session| {
            session.events.iter().rev().find_map(|event| match event {
                SessionEvent::MemoryTrace {
                    turn_id,
                    assistant_id,
                    references,
                    ..
                } if turn_id == &source.turn_id && assistant_id == &source.event_id => {
                    Some(references.clone())
                }
                _ => None,
            })
        };
        let refs = if let Some(chat) = runtime.sessions.get(&source.session_id) {
            inspect(&chat.read())
        } else {
            runtime
                .sessions
                .durable_snapshot(&source.session_id)?
                .as_ref()
                .and_then(inspect)
        };
        if let Some(refs) = refs {
            snapshot.memory_references.extend(refs);
        }
    }
    Ok(Some(snapshot))
}

fn references_current(runtime: &Runtime, references: &[MemoryReference]) -> Result<bool> {
    if references.is_empty() {
        return Ok(true);
    }
    let (notes, review) = runtime.project_memory.review_snapshot()?;
    let mut current: HashMap<_, _> = notes
        .into_iter()
        .map(|note| (note.id, note.updated_at))
        .collect();
    for issue in review.issues {
        if matches!(issue.kind, Kind::Expired | Kind::Conflict) {
            current.remove(&issue.entry_id);
            if let Some(other) = issue.related_id {
                current.remove(&other);
            }
        }
    }
    Ok(references
        .iter()
        .all(|r| current.get(&r.id) == Some(&r.updated_at)))
}

/// Only the owner publication crosses the team boundary. Dependencies supply
/// provenance links but never prompts, peer messages or intermediate documents.
pub(crate) fn reusable_result(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
) -> Result<Option<(DeliverySource, String)>> {
    if team.archived || team.status != "completed" || agent.status != "completed" {
        return Ok(None);
    }
    let current = runtime.teams.read(&team.id)?;
    let Some(member) = current.agents.iter().find(|a| {
        a.id == agent.id
            && a.session_id == agent.session_id
            && a.task_id == agent.task_id
            && a.run_id == agent.run_id
            && a.delivery == agent.delivery
    }) else {
        return Ok(None);
    };
    if current.archived || current.status != "completed" {
        return Ok(None);
    }
    let Some(mut snapshot) = verified(runtime, &current, member)? else {
        return Ok(None);
    };
    if snapshot_stale(runtime, &current, &snapshot)? {
        return Ok(None);
    }
    let dependencies = ancestors(&current, member)?;
    if dependencies.len() != snapshot.sources.len() {
        return Ok(None);
    }
    for dep in dependencies {
        let Some(recorded) = snapshot.sources.iter().find(|s| s.agent_id == dep.id) else {
            return Ok(None);
        };
        let Some(prior) = verified(runtime, &current, dep)? else {
            return Ok(None);
        };
        // Even when this writer saw current A and B, B may still rely on
        // a superseded A. Compare each intermediate brief to the same set
        // of immutable inputs before passing the result to another team.
        let ancestors = ancestors(&current, dep)?;
        if prior.owner != *recorded
            || ancestors.len() != prior.sources.len()
            || ancestors.iter().any(|ancestor| {
                let expected = snapshot.sources.iter().find(|s| s.agent_id == ancestor.id);
                expected.is_none()
                    || expected != prior.sources.iter().find(|s| s.agent_id == ancestor.id)
            })
            || snapshot_stale(runtime, &current, &prior)?
        {
            return Ok(None);
        }
        snapshot.memory_references.extend(prior.memory_references);
    }
    if !references_current(runtime, &snapshot.memory_references)? {
        return Ok(None);
    }
    let mut links = vec![];
    let mut seen = HashSet::new();
    for source in std::iter::once(&snapshot.owner).chain(&snapshot.sources) {
        for reference in &source.references {
            let Some(url) = reference["url"].as_str().and_then(reusable_url) else {
                continue;
            };
            let Some(event_id) = reference["event_id"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            if reference["tool"] == "web_crawl" && seen.insert((&source.agent_id, url.clone())) {
                links.push(json!({"url":url,"event_id":event_id,"tool":"web_crawl","source_agent_id":source.agent_id}));
            }
        }
    }
    snapshot.owner.references = links;
    Ok(Some((snapshot.owner, snapshot.at)))
}
