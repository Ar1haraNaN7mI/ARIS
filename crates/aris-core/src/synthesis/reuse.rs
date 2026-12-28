//! Reuse has a stricter contract than viewing a historical delivery.
//! A stale retained publication remains readable in its original conversation.
use super::*;
use crate::harness::{admin_workers, selected_for_run};
use crate::project_memory::ReferenceKey;
use crate::project_results::shareable;
use aris_protocol::RunState;

#[cfg(test)]
mod tests;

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

// A historical follow-up must still satisfy the file contract of its original
// assignment, even after the author's latest slot has been replaced.
pub(crate) fn verified_files(agent: &TeamAgent, source: &DeliverySource) -> bool {
    let mut paths = HashSet::new();
    for file in &source.artifacts {
        if !agent.files.contains(&file.path)
            || !paths.insert(file.path.as_str())
            || file.event_id.is_empty()
            || file.size_bytes != file.text.len()
            || hash(file.text.as_bytes()) != file.sha256
            || (!file.reused && (file.task_id != source.task_id || file.run_id != source.run_id))
        {
            return false;
        }
    }
    agent.delivery.is_none()
        || agent
            .files
            .iter()
            .filter(|path| is_text_output(path))
            .all(|path| paths.contains(path.as_str()))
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
    let mut snapshot: Snapshot = serde_json::from_slice(&bytes)?;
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
    if !verified_files(agent, source) {
        return Ok(None);
    }
    // Older file deliveries have no stored turn metadata. Recover only the
    // trace bound to this publication, never another answer in that session.
    if !source.artifacts.is_empty() && snapshot.memory_references.is_empty() {
        snapshot.memory_references = if let Some(chat) = runtime.sessions.get(&source.session_id) {
            answer_references(&chat.read(), source)
        } else {
            runtime
                .sessions
                .durable_snapshot(&source.session_id)?
                .as_ref()
                .map(|chat| answer_references(chat, source))
                .unwrap_or_default()
        };
    }
    Ok(Some((snapshot, digest)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Published,
    Peer,
}

impl Scope {
    fn allows(self, team: &Team, agent: &TeamAgent) -> bool {
        !team.archived
            && agent.status == "completed"
            && match self {
                Self::Published => team.status == "completed",
                Self::Peer => {
                    team.status == "running"
                        && selected_for_run(team, agent)
                        && admin_workers(team).any(|a| a.id == agent.id)
                        && shareable(&agent.id)
                        && shareable(&agent.name)
                }
            }
    }
}

// An ordinary worker's brief contains only its direct peers' final replies.
// Compare exactly the projection made in prepare(), without substituting any
// files or references that the worker did not see.
fn recorded_reply(recorded: &DeliverySource, owner: &DeliverySource, output: &str) -> bool {
    recorded.artifacts.is_empty()
        && recorded.references.is_empty()
        && recorded.agent_id == owner.agent_id
        && recorded.session_id == owner.session_id
        && recorded.task_id == owner.task_id
        && recorded.run_id == owner.run_id
        && recorded.turn_id == owner.turn_id
        && recorded.event_id == owner.event_id
        && recorded.text == owner.text
        && recorded.text == output
}

fn shareable_owner(source: &DeliverySource) -> bool {
    shareable(&source.text)
        && shareable(&source.turn_id)
        && shareable(&source.event_id)
        && source
            .artifacts
            .iter()
            .all(|file| shareable(&file.path) && shareable(&file.text) && shareable(&file.event_id))
}

/// Only the owner publication crosses the team boundary. Dependencies supply
/// provenance links but never prompts, peer messages or intermediate documents.
pub(crate) fn reusable_result(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
) -> Result<Option<(DeliverySource, String)>> {
    Ok(reusable_with_memory(runtime, team, agent)?.map(|(owner, at, _)| (owner, at)))
}

type VerifiedPublication = (DeliverySource, String, Vec<(ReferenceKey, &'static str)>);

/// Keep the internal provenance separate from the text and links that can
/// be sent to the model. Re-reading the latest slot after a successful call
/// could otherwise bind the reader to a different publication.
pub(crate) fn reusable_with_memory(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
) -> Result<Option<VerifiedPublication>> {
    resolve(runtime, team, agent, Scope::Published, None)
}

/// The direct handoff can still be attributed when the publication is only
/// one branch of a larger team. Only a whole dispatch gets the ordered graph.
#[derive(Default)]
pub(crate) struct RatingInputs {
    pub direct: Vec<DeliverySource>,
    pub upstream: Option<Vec<DeliverySource>>,
}

/// For local attribution only. Use the exact inputs checked in the same
/// graph traversal, without reopening the mutable latest slots for each peer.
pub(crate) fn rating_result(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
) -> Result<Option<(DeliverySource, String, RatingInputs)>> {
    let mut inputs = RatingInputs::default();
    Ok(
        resolve(runtime, team, agent, Scope::Published, Some(&mut inputs))?
            .map(|(owner, at, _)| (owner, at, inputs)),
    )
}

/// Same-team readers may also request supporting work from a selected worker.
/// Never use the mutable lane output as a substitute for a missing publication.
pub(crate) fn reusable_peer_result(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
) -> Result<Option<(DeliverySource, String)>> {
    Ok(resolve(runtime, team, agent, Scope::Peer, None)?.map(|(owner, at, _)| (owner, at)))
}

fn resolve(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
    scope: Scope,
    rating: Option<&mut RatingInputs>,
) -> Result<Option<VerifiedPublication>> {
    if !scope.allows(team, agent) {
        return Ok(None);
    }
    // read() does not recover leases and can be used inside the caller's
    // team transaction. A selection or task may have changed since listing.
    let current = runtime.teams.read(&team.id)?;
    let Some(member) = current.agents.iter().find(|a| {
        a.id == agent.id
            && a.session_id == agent.session_id
            && a.task_id == agent.task_id
            && a.run_id == agent.run_id
            && a.delivery == agent.delivery
            && a.subagent_id == agent.subagent_id
    }) else {
        return Ok(None);
    };
    if current.id != team.id || !scope.allows(&current, member) {
        return Ok(None);
    }
    // Validate every edge, including indirect inputs of a manual brief. The
    // topological order allows us to verify each receipt just once. A newer
    // citation in one lane cannot cancel another lane's obsolete input.
    let mut inputs = HashMap::new();
    let mut keys = vec![];
    let mut relations = HashMap::new();
    let mut snapshot = None;
    let upstream = ancestors(&current, member)?;
    for lane in upstream.iter().copied().chain(std::iter::once(member)) {
        let Some((receipt, _)) = verified_receipt(runtime, &current, lane)? else {
            return Ok(None);
        };
        if snapshot_stale(runtime, &current, &receipt)? {
            return Ok(None);
        }
        // A peer must be able to verify every declared file, including
        // manual and non-text outputs with no digest in older snapshots.
        if scope == Scope::Peer
            && (lane
                .files
                .iter()
                .any(|path| !receipt.owner.artifacts.iter().any(|f| f.path == *path))
                || runtime
                    .tasks
                    .task_for_session(&lane.session_id)
                    .is_none_or(|t| {
                        Some(&t.id) != lane.task_id.as_ref()
                            && !crate::harness::consultation::retained(
                                &runtime.tasks,
                                &current.events,
                                lane,
                                &t,
                            )
                    }))
        {
            return Ok(None);
        }
        // A local rating, like a peer, can validate a manual chain one
        // edge at a time. Keep cross-team publication reuse unchanged.
        let manual = (scope == Scope::Peer || rating.is_some()) && lane.delivery.is_none();
        let mut count = 0;
        for dep in ancestors(&current, lane)? {
            if manual && !lane.depends_on.contains(&dep.id) {
                continue;
            }
            count += 1;
            let Some(recorded) = receipt.sources.iter().find(|s| s.agent_id == dep.id) else {
                return Ok(None);
            };
            let Some(owner) = inputs.get(dep.id.as_str()) else {
                return Ok(None);
            };
            let matches = if manual {
                recorded_reply(recorded, owner, &dep.output)
            } else {
                owner == recorded
            };
            if !matches {
                return Ok(None);
            }
        }
        if count != receipt.sources.len() {
            return Ok(None);
        }
        // Even prompt-only rows have to pass the normal reuse gate. Only
        // stronger evidence may become a dependency of the new publication.
        for (key, relation) in impact::reference_baseline(&receipt) {
            let rank = |kind: &str| match kind {
                "cited" => 3,
                "searched" => 2,
                "result" => 1,
                _ => 0,
            };
            relations
                .entry(key.clone())
                .and_modify(|old: &mut &'static str| {
                    if rank(relation) > rank(old) {
                        *old = relation;
                    }
                })
                .or_insert_with(|| {
                    keys.push(key);
                    relation
                });
        }
        if lane.id == member.id {
            snapshot = Some(receipt);
        } else {
            inputs.insert(lane.id.as_str(), receipt.owner);
        }
    }
    let Some(mut snapshot) = snapshot else {
        return Ok(None);
    };
    if scope == Scope::Peer && !shareable_owner(&snapshot.owner) {
        return Ok(None);
    }
    if runtime
        .project_memory
        .delivery_versions(&keys)?
        .values()
        .any(|state| state.change.is_some())
    {
        return Ok(None);
    }
    let memory = keys
        .into_iter()
        .filter_map(|key| {
            let relation = relations[&key];
            matches!(relation, "cited" | "searched" | "result").then_some((key, relation))
        })
        .collect();
    project_links(&mut snapshot, scope);
    if let Some(rating) = rating.filter(|_| member.depends_on == agent.depends_on) {
        rating.direct.extend(
            snapshot
                .sources
                .into_iter()
                .filter(|s| member.depends_on.contains(&s.agent_id)),
        );
        // Ignore idle custom roles outside the dispatch. Never vote for a
        // partial team, e.g. one of several independent publications.
        let whole = member.delivery != Some(DeliveryKind::Supporting)
            && upstream.len() < crate::harness::ADMIN_WORKER_LIMIT
            && admin_workers(&current).all(|a| {
                !a.depends_on.contains(&member.id)
                    && (a.id == member.id
                        || inputs.contains_key(a.id.as_str())
                        || !selected_for_run(&current, a)
                        || a.status != "completed")
            })
            && upstream
                .iter()
                .copied()
                .chain(std::iter::once(member))
                .all(|lane| {
                    selected_for_run(&current, lane)
                        && admin_workers(&current).any(|a| a.session_id == lane.session_id)
                        && admin_workers(team).any(|a| {
                            a.id == lane.id
                                && a.session_id == lane.session_id
                                && a.task_id == lane.task_id
                                && a.run_id == lane.run_id
                                && a.delivery == lane.delivery
                                && a.depends_on == lane.depends_on
                                && selected_for_run(team, a)
                        })
                });
        if whole {
            rating.upstream = upstream
                .into_iter()
                .map(|lane| inputs.remove(lane.id.as_str()))
                .collect();
        }
    }
    Ok(Some((snapshot.owner, snapshot.at, memory)))
}

/// Only for verifying a receipt already in the reader's history. Never use
/// this historical copy to supply the current version or to initiate a read.
pub(crate) fn historical_result(
    runtime: &Runtime,
    team_id: &str,
    agent_id: &str,
    turn_id: &str,
) -> Result<Option<(DeliverySource, String)>> {
    let root = directory(&runtime.workspace_outer, team_id)?;
    let path = root.join(publication_name(agent_id, turn_id));
    if !path.try_exists()? {
        return Ok(None);
    }
    ensure!(
        fs::symlink_metadata(&path)?.is_file()
            && root
                .canonicalize()?
                .starts_with(runtime.workspace_outer.canonicalize()?),
        "原始交付快照位置无效"
    );
    let mut snapshot: Snapshot = serde_json::from_reader(BufReader::new(fs::File::open(path)?))?;
    ensure!(
        snapshot.team_id == team_id
            && snapshot.owner.agent_id == agent_id
            && snapshot.owner.turn_id == turn_id,
        "原始交付快照身份不符"
    );
    project_links(&mut snapshot, Scope::Published);
    Ok(Some((snapshot.owner, snapshot.at)))
}

fn project_links(snapshot: &mut Snapshot, scope: Scope) {
    let mut links = vec![];
    let mut seen = HashSet::new();
    // A peer receives only the publisher's own links, never a third party's
    // private source material, transcript, or intermediate documents.
    let sources = snapshot
        .sources
        .iter()
        .filter(|_| scope == Scope::Published);
    for source in std::iter::once(&snapshot.owner).chain(sources) {
        for reference in &source.references {
            let Some(url) = reference["url"].as_str().and_then(reusable_url) else {
                continue;
            };
            let Some(event_id) = reference["event_id"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            if reference["tool"] == "web_crawl"
                && (scope == Scope::Published || shareable(event_id))
                && seen.insert((&source.agent_id, url.clone()))
            {
                links.push(json!({"url":url,"event_id":event_id,"tool":"web_crawl","source_agent_id":source.agent_id}));
            }
        }
    }
    snapshot.owner.references = links;
}
