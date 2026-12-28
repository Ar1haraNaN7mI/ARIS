//! Trace the exact deliveries in a worker's brief, then compute a bounded
//! dispatch from the validated graph. The UI never supplies paths or roles.
use super::*;
use crate::harness::{admin_workers, validate_graph};
use crate::project_memory::ReferenceKey;
pub mod estimate;
mod followups;
mod inbox;
mod memory;
pub mod queue;
mod updates;
pub(crate) use followups::review_followups;
pub use inbox::{review_inbox, InboxLane, InboxLink, InboxRole, InboxTeam, ReviewInbox};
pub use memory::{memory_impact, MemoryImpact, MemoryLane, MemoryTeam};
pub use updates::{memory_updates, tracked_updates, MemoryReader, MemoryUpdates};
pub use updates::publications::{compare as compare_publication, Publication};

pub(super) fn reference_baseline(snapshot: &Snapshot) -> Vec<(ReferenceKey, &'static str)> {
    memory::baseline(&snapshot.memory_references)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Impact {
    pub workspace: String,
    pub team_id: String,
    pub revision: String,
    pub blocked: Option<String>,
    pub waves: Vec<Vec<String>>,
    pub lanes: Vec<Lane>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lane {
    pub agent_id: String,
    pub session_id: String,
    pub run_id: Option<String>,
    #[serde(skip)]
    pub(crate) published_turn: Option<String>,
    pub status: String,
    pub depends_on: Vec<String>,
    pub files: Vec<String>,
    pub reasons: Vec<Reason>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Reason {
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via_results: Vec<crate::project_memory::ResultSource>,
    #[serde(skip)]
    pub(crate) target: Option<ReferenceKey>,
}

impl Reason {
    fn new(kind: &str, source: Option<&str>) -> Self {
        Self {
            kind: kind.into(),
            source_id: source.map(str::to_owned),
            ..Self::default()
        }
    }
}

impl Lane {
    fn changed(&mut self, reason: Reason) {
        if self.status == "current" {
            self.status = "affected".into();
        }
        self.reasons.push(reason);
    }

    fn unknown(&mut self, kind: &str, source: Option<&str>) {
        self.status = "unverified".into();
        self.reasons.push(Reason::new(kind, source));
    }

    pub(crate) fn instruction(&self) -> String {
        let mut ids = Vec::new();
        for reason in &self.reasons {
            if let Some(id) = reason.source_id.as_deref() {
                if reason.kind != "new_version" && !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        let mut changes = Vec::new();
        if self.reasons.iter().any(|r| r.kind == "resume_unfinished") {
            changes.push(
                "上次执行中断，请先核对已完成的操作和保留的上游交付，再继续未完成的工作".into(),
            );
        }
        if self.reasons.iter().any(|r| r.target.is_some()) {
            changes.push(
                "项目记忆已更新，请核对本轮 project_memory 中 recheck_versions 所指的条目".into(),
            );
        }
        let publishers: std::collections::BTreeSet<_> = self
            .reasons
            .iter()
            .filter(|r| r.target.is_some())
            .flat_map(|r| &r.via_results)
            .map(|source| (&source.team_id, &source.agent_id, &source.session_id))
            .collect();
        if !publishers.is_empty() {
            let lookup: Vec<_> = publishers.into_iter().map(|(team, agent, session)| {
                json!({"action":"search","publisher":{"team_id":team,"agent_id":agent,"session_id":session}})
            }).collect();
            changes.push(format!(
                "上一轮查阅的项目成果涉及变更。继续沿用时，先用 project_results 逐项查找原作者的新稿，再用 read 读取返回的 result_id。查不到新稿时请按最新依据独立核实，标出仍需确认的内容。检索参数 {}",
                json!(lookup)
            ));
        }
        if !ids.is_empty() {
            changes.push(format!("上游交付更新（{}）", ids.join("、")));
        }
        if self.reasons.iter().any(|r| r.kind == "discussion_changed") {
            changes.push("协作讨论有新内容".into());
        }
        if self.reasons.iter().any(|r| r.kind == "graph_changed") {
            changes.push("任务依赖变化".into());
        }
        format!("{}。按最新依据复核上一版，只修订受影响的部分，保留其余内容。避免重复执行已完成的外部操作。", changes.join("，"))
    }
}

fn links(source: &DeliverySource) -> std::collections::BTreeSet<(&str, &str)> {
    source
        .references
        .iter()
        .filter_map(|r| Some((r["tool"].as_str()?, r["url"].as_str()?)))
        .collect()
}

/// Only a new publication can add or replace a revision appendix. Two copies
/// of one receipt must agree verbatim, including any checklist on that turn.
fn same_text(a: &DeliverySource, b: &DeliverySource) -> bool {
    if a.text == b.text {
        return true;
    }
    let (Some(old_run), Some(new_run)) = (&a.run_id, &b.run_id) else {
        return false;
    };
    if old_run.is_empty()
        || new_run.is_empty()
        || old_run == new_run
        || a.turn_id.is_empty()
        || b.turn_id.is_empty()
        || a.turn_id == b.turn_id
    {
        return false;
    }
    let (old, old_heading) = crate::project_results::revision_body(&a.text);
    let (new, new_heading) = crate::project_results::revision_body(&b.text);
    (old_heading.is_some() || new_heading.is_some())
        && old.trim_end_matches(['\r', '\n']) == new.trim_end_matches(['\r', '\n'])
}

fn same_inputs(a: &DeliverySource, b: &DeliverySource) -> bool {
    a.session_id == b.session_id
        && a.agent_id == b.agent_id
        && a.artifacts.len() == b.artifacts.len()
        && a.artifacts.iter().all(|file| {
            b.artifacts.iter().any(|now| {
                now.path == file.path && now.sha256 == file.sha256 && now.text == file.text
            })
        })
        && links(a) == links(b)
}

/// A repeated call can give an identical answer with different event IDs.
/// Compare the public content and provenance links, retaining the old receipt.
pub(crate) fn same_content(a: &DeliverySource, b: &DeliverySource) -> bool {
    same_text(a, b) && same_inputs(a, b)
}

fn compare_source(lane: &mut Lane, old: &DeliverySource, now: &DeliverySource, manual: bool) {
    let id = old.agent_id.as_str();
    if old.session_id != now.session_id {
        lane.unknown("source_unavailable", Some(id));
        return;
    }
    let text_equal = same_text(old, now);
    let equal = text_equal && (manual || same_inputs(old, now));
    if old.task_id == now.task_id && old.run_id == now.run_id {
        if !equal || old.turn_id != now.turn_id || old.event_id != now.event_id {
            lane.unknown("unverified", Some(id));
        }
        return;
    }
    let mut reason = Reason::new(
        if equal {
            "new_version"
        } else {
            "source_updated"
        },
        Some(id),
    );
    reason.before = old.run_id.clone();
    reason.after = now.run_id.clone();
    if equal {
        lane.reasons.push(reason);
        return;
    }
    let paths: std::collections::BTreeSet<_> = old
        .artifacts
        .iter()
        .chain(&now.artifacts)
        .map(|f| f.path.as_str())
        .collect();
    let mut changed_files = false;
    if !manual {
        for path in paths {
            let digest = |source: &DeliverySource| {
                source
                    .artifacts
                    .iter()
                    .find(|f| f.path == path)
                    .map(|f| f.sha256.clone())
            };
            let (before, after) = (digest(old), digest(now));
            if before != after {
                changed_files = true;
                lane.changed(Reason {
                    path: Some(path.into()),
                    before,
                    after,
                    ..reason.clone()
                });
            }
        }
    }
    if !changed_files || !text_equal {
        lane.changed(reason);
    }
}

fn check_files(root: &Path, source: &DeliverySource, lane: &mut Lane) {
    for file in &source.artifacts {
        let digest = artifact_path(root, &file.path).and_then(|path| file_digest(&path));
        let kind = match &digest {
            Ok(current) if current == &file.sha256 => continue,
            Ok(_) => "file_changed",
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
                "file_missing"
            }
            Err(_) => "file_unavailable",
        };
        lane.changed(Reason {
            path: Some(file.path.clone()),
            before: Some(file.sha256.clone()),
            after: digest.ok(),
            ..Reason::new(kind, None)
        });
    }
}

fn inspect(
    runtime: &Runtime,
    team: &Team,
    agent: &TeamAgent,
    snapshots: &HashMap<&str, Snapshot>,
) -> Result<Lane> {
    let mut lane = Lane {
        agent_id: agent.id.clone(),
        session_id: agent.session_id.clone(),
        run_id: agent.run_id.clone(),
        published_turn: snapshots
            .get(agent.id.as_str())
            .map(|s| s.owner.turn_id.clone()),
        status: "current".into(),
        depends_on: agent.depends_on.clone(),
        files: agent.files.clone(),
        reasons: vec![],
    };
    if agent.status != "completed" {
        lane.status = if agent.status == "running" {
            "active"
        } else {
            "unpublished"
        }
        .into();
        lane.reasons.push(Reason::new("unpublished", None));
        return Ok(lane);
    }
    let Some(snapshot) = snapshots.get(agent.id.as_str()) else {
        lane.unknown("unverified", None);
        return Ok(lane);
    };
    check_files(&runtime.workspace_root, &snapshot.owner, &mut lane);
    // Never auto-rewrite an output without an original digest to compare,
    // including binary files and legacy outputs without publication proof.
    for path in &agent.files {
        if !snapshot.owner.artifacts.iter().any(|f| &f.path == path) {
            lane.status = "unverified".into();
            lane.reasons.push(Reason {
                path: Some(path.clone()),
                ..Reason::new("unverified", None)
            });
        }
    }
    let manual = agent.delivery.is_none();
    let deps = ancestors(team, agent)?
        .into_iter()
        .filter(|a| !manual || agent.depends_on.contains(&a.id))
        .collect::<Vec<_>>();
    let mut owners = HashSet::from([agent.id.clone()]);
    for dep in &deps {
        owners.insert(dep.id.clone());
        let Some(prior) = snapshot.sources.iter().find(|s| s.agent_id == dep.id) else {
            if manual {
                lane.unknown("unverified", Some(&dep.id));
            } else {
                lane.changed(Reason::new("graph_changed", Some(&dep.id)));
            }
            continue;
        };
        if let Some(latest) = snapshots.get(dep.id.as_str()) {
            if manual && dep.output != latest.owner.text {
                lane.unknown("unverified", Some(&dep.id));
            } else {
                compare_source(&mut lane, prior, &latest.owner, manual);
            }
        } else {
            lane.unknown("source_unavailable", Some(&dep.id));
        }
    }
    if snapshot
        .sources
        .iter()
        .any(|s| !owners.contains(&s.agent_id))
        || snapshot.sources.len() > deps.len()
    {
        lane.changed(Reason::new("graph_changed", None));
    }
    if !manual
        && tunnel_semantics(&relevant_tunnels(team, &owners)?)
            != tunnel_semantics(&snapshot.tunnels)
    {
        lane.changed(Reason::new("discussion_changed", None));
    }
    Ok(lane)
}

/// Visit each edge after its source. A writer can have the latest A in its
/// brief while still depending on a summary B that was written from old A.
fn propagate(lanes: &mut [Lane], mode: PreviewMode) -> Result<Vec<Vec<String>>> {
    let mut seen: HashMap<String, (String, usize)> = HashMap::new();
    while seen.len() < lanes.len() {
        let before = seen.len();
        for lane in lanes.iter_mut() {
            if seen.contains_key(&lane.agent_id)
                || lane.depends_on.iter().any(|id| !seen.contains_key(id))
            {
                continue;
            }
            let mut previous = 0;
            if matches!(lane.status.as_str(), "current" | "affected")
                || (mode == PreviewMode::Continuation && lane.status == "unverified")
            {
                for id in lane.depends_on.clone() {
                    let (status, depth) = &seen[&id];
                    match status.as_str() {
                        "affected" => {
                            previous = previous.max(*depth);
                            lane.changed(Reason::new("upstream_affected", Some(&id)));
                        }
                        "current" => (),
                        _ => {
                            if !lane.reasons.iter().any(|r| {
                                r.kind == "source_unavailable" && r.source_id.as_ref() == Some(&id)
                            }) {
                                lane.unknown("source_unavailable", Some(&id));
                            }
                        }
                    }
                }
                // Automatic refresh never overwrites an unverified output.
                // In an admin plan, an unknown sibling must not hide a proven
                // change to another input of the same worker.
                if mode == PreviewMode::Continuation
                    && lane.status == "unverified"
                    && lane.reasons.iter().any(|r| {
                        matches!(
                            r.kind.as_str(),
                            "file_changed"
                                | "file_missing"
                                | "file_unavailable"
                                | "graph_changed"
                                | "discussion_changed"
                                | "source_updated"
                                | "upstream_affected"
                                | "memory_updated"
                                | "memory_merged"
                                | "memory_deleted"
                                | "memory_conflict"
                                | "memory_expired"
                        )
                    })
                {
                    lane.status = "affected".into();
                }
            }
            let depth = if lane.status == "affected" {
                previous + 1
            } else {
                0
            };
            seen.insert(lane.agent_id.clone(), (lane.status.clone(), depth));
        }
        ensure!(before != seen.len(), "请先检查角色之间的依赖关系");
    }
    let mut waves: Vec<Vec<String>> = vec![];
    for lane in lanes {
        let depth = seen[&lane.agent_id].1;
        if depth > 0 {
            if depth > waves.len() {
                waves.resize(depth, vec![]);
            }
            waves[depth - 1].push(lane.agent_id.clone());
        }
    }
    Ok(waves)
}

fn blocked(runtime: &Runtime, team: &Team, lanes: &[Lane]) -> Result<Option<String>> {
    if team.archived {
        return Ok(Some("请先恢复已归档的会话".into()));
    }
    if team.status == "waiting_input" || team.agents.iter().any(|a| a.status == "waiting_input") {
        return Ok(Some("请先在原会话补齐待确认的信息".into()));
    }
    if matches!(team.status.as_str(), "planning" | "running" | "cancelling")
        || team.messages.iter().any(|m| m.queued)
        || team.agents.iter().any(|a| a.status == "running")
    {
        return Ok(Some(
            "当前任务仍有工作或消息待处理，请结束后重新检查".into(),
        ));
    }
    if lanes.iter().any(|lane| lane.status == "affected") {
        if let Err(reason) = crate::harness::budget::before_run(team) {
            return Ok(Some(reason.to_string()));
        }
    }
    for lane in lanes {
        if let Some(path) = lane
            .reasons
            .iter()
            .find(|r| {
                matches!(
                    r.kind.as_str(),
                    "file_changed" | "file_missing" | "file_unavailable"
                )
            })
            .and_then(|r| r.path.as_deref())
        {
            return Ok(Some(format!(
                "请先在所属角色会话核对 {path}，保留本地改动并重新交付，或恢复原文件。"
            )));
        }
    }
    for lane in lanes.iter().filter(|l| l.status == "affected") {
        let waiting = if let Some(session) = runtime.sessions.get(&lane.session_id) {
            session.read().pending_mcp.is_some()
        } else {
            runtime
                .sessions
                .durable_snapshot(&lane.session_id)?
                .context("未找到待更新的角色会话")?
                .pending_mcp
                .is_some()
        };
        if waiting {
            return Ok(Some("请先在原会话补齐待确认的信息".into()));
        }
    }
    Ok(None)
}

pub(crate) fn preview(runtime: &Runtime, team: &Team) -> Result<Impact> {
    preview_for(runtime, team, None)?
        .0
        .context("无法核对交付依赖")
}

fn preview_for(
    runtime: &Runtime,
    team: &Team,
    focus: Option<&str>,
) -> Result<(Option<Impact>, bool)> {
    preview_with(runtime, team, focus, &mut |_, _, _| {})
}

// Observe the same verified publications that produced the impact plan.
// Observers cannot alter queued work or the digest used to authorize it.
type Observer<'a> = dyn FnMut(&Team, &Impact, &HashMap<&str, Snapshot>) + 'a;

fn preview_with(
    runtime: &Runtime,
    team: &Team,
    focus: Option<&str>,
    observe: &mut Observer<'_>,
) -> Result<(Option<Impact>, bool)> {
    build(runtime, team, focus, PreviewMode::Refresh, observe)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewMode {
    Refresh,
    Continuation,
}

pub(crate) fn continuation(runtime: &Runtime, team: &Team) -> Result<Impact> {
    build(runtime, team, None, PreviewMode::Continuation, &mut |_, _, _| {})?
        .0
        .context("无法核对历史交付")
}

fn build(
    runtime: &Runtime,
    team: &Team,
    focus: Option<&str>,
    mode: PreviewMode,
    observe: &mut Observer<'_>,
) -> Result<(Option<Impact>, bool)> {
    validate_graph(&team.agents)?;
    let mut incomplete = false;
    let mut snapshots = HashMap::new();
    let mut receipts = Vec::new();
    for agent in admin_workers(team) {
        if let Ok(Some((snapshot, digest))) = reuse::verified_receipt(runtime, team, agent) {
            receipts.push(digest);
            snapshots.insert(agent.id.as_str(), snapshot);
        } else if agent.status == "completed" {
            incomplete = true;
        }
    }
    if focus.is_some_and(|id| {
        !snapshots
            .values()
            .any(|s| s.memory_references.iter().any(|r| r.id == id))
    }) {
        return Ok((None, incomplete));
    }
    let mut lanes = admin_workers(team)
        .map(|a| inspect(runtime, team, a, &snapshots))
        .collect::<Result<Vec<_>>>()?;
    let memory_versions = if mode == PreviewMode::Refresh || runtime.memory_access().0 {
        memory::annotate(runtime, &snapshots, &mut lanes)
    } else {
        String::new()
    };
    let waves = propagate(&mut lanes, mode)?;
    let mut impact = Impact {
        workspace: runtime.workspace_root.to_string_lossy().into_owned(),
        team_id: team.id.clone(),
        revision: String::new(),
        blocked: None,
        waves,
        lanes,
    };
    if mode == PreviewMode::Continuation {
        // Lock only the delivery inputs. Planning can append events, messages
        // and billing receipts while the model is deciding who should work.
        let workers = admin_workers(team).collect::<Vec<_>>();
        let ids = workers.iter().map(|a| a.id.clone()).collect();
        let discussion = tunnel_semantics(&relevant_tunnels(team, &ids)?);
        impact.revision = hash(&serde_json::to_vec(&(
            &impact,
            memory_versions,
            receipts,
            workers,
            discussion,
        ))?);
        return Ok((Some(impact), incomplete));
    }
    impact.blocked = blocked(runtime, team, &impact.lanes)?;
    // A saved KEI profile can be reassigned without changing the role ID.
    // Bind the selected profiles, without resolving or reading any API keys.
    let profiles = if impact.waves.is_empty() {
        None
    } else {
        crate::kei::load_kei_config(&runtime.outer_home, &runtime.config.kei)
            .ok()
            .map(|config| {
                let planned = admin_workers(team)
                    .filter(|a| impact.waves.iter().any(|wave| wave.contains(&a.id)))
                    .map(|a| config.route_snapshot(&a.profile_id).ok())
                    .collect::<Vec<_>>();
                (config.resolved_base_url(), config.api_key_env, planned)
            })
    };
    // Include the inputs used by the dispatch, not unordered scheduling maps.
    // A preview is local to this workspace, team, role/model set and evidence.
    impact.revision = hash(&serde_json::to_vec(&(
        &impact,
        memory_versions,
        profiles,
        receipts,
        &team.status,
        &team.goal,
        &team.agents,
        &team.files,
        &team.handoffs,
        &team.messages,
        &team.tunnels,
        team.events.len(),
        team.events.last(),
    ))?);
    observe(team, &impact, &snapshots);
    Ok((Some(impact), incomplete))
}
