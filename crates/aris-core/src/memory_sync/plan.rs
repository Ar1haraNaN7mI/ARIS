//! Convert accepted KEI suggestions to a local review plan. Answers remain
//! interactive drafts. A delivery selects the existing full team refresh,
//! never arbitrary roles, model instructions or file paths from the caller.
use super::{checks, evidence, CheckRequest, DecisionStatus, ReviewCheck, State};
use crate::synthesis::impact::{estimate, memory_updates, InboxTeam};
use crate::Runtime;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    sync::Arc,
};

const CHANGED: &str = "采纳记录或记忆版本已变化，请刷新复核状态再准备更新。";
const STALE: &str = "原回答或交付已变化，请查看最新回执。";
const SCOPE: &str = "所选团队与已采纳的交付建议不一致，请重新准备更新。";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AcceptedReview {
    pub pointer: CheckRequest,
    pub expected_sequence: u64,
}

#[derive(Debug, Serialize)]
pub struct ReviewPlan {
    pub workspace: String,
    pub generated_at: String,
    pub incomplete: bool,
    pub items: Vec<ReviewStep>,
    pub teams: Vec<ReviewTeam>,
}

#[derive(Debug, Serialize)]
pub struct ReviewStep {
    pub request: AcceptedReview,
    pub title: String,
    pub check: ReviewCheck,
    pub team_id: Option<String>,
    pub unavailable: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ReviewTeam {
    pub team_id: String,
    pub name: String,
    pub revision: String,
    pub roles: Vec<ReviewRole>,
}

#[derive(Debug, Serialize)]
pub struct ReviewRole {
    pub name: String,
    pub agent_id: String,
    pub session_id: String,
    pub files: Vec<String>,
}

#[derive(PartialEq, Eq)]
struct Selected {
    request: AcceptedReview,
    title: String,
    check: ReviewCheck,
    digest: String,
}

// One catalog read and one ledger read, regardless of the number of checks.
// A decision on another suggestion should not invalidate this selection.
fn selected_locked(rt: &Runtime, filter: Option<&[AcceptedReview]>) -> Result<Vec<Selected>> {
    ensure!(rt.memory_access().0, "项目记忆读取已关闭");
    let state = State::read(&rt.project_memory)?;
    let mut wanted = BTreeMap::new();
    if let Some(requests) = filter {
        ensure!(!requests.is_empty(), "请选择已采纳的建议");
        for (i, request) in requests.iter().enumerate() {
            let p = &request.pointer;
            ensure!(
                request.expected_sequence > 0
                    && wanted.insert((&p.id, &p.check_id), (i, request)).is_none(),
                "建议重复或处理序号无效，请重新选择"
            );
        }
    }
    let mut selected = Vec::new();
    for note in rt.project_memory.sync_notes_locked()? {
        let Some(watch) = state.watched.get(&note.id) else {
            continue;
        };
        for log in &watch.decisions {
            let last = log.events.last().context(CHANGED)?;
            if last.status != DecisionStatus::Accepted || log.version != note.version {
                continue;
            }
            let request = AcceptedReview {
                pointer: CheckRequest {
                    id: note.id.clone(),
                    version: note.version,
                    updated_at: note.updated_at,
                    reviewed_at: log.reviewed_at,
                    check_id: log.check.id.clone(),
                },
                expected_sequence: last.sequence,
            };
            let order = if filter.is_some() {
                let Some((i, expected)) = wanted.remove(&(&log.id, &log.check.id)) else {
                    continue;
                };
                ensure!(&request == expected, CHANGED);
                i
            } else {
                selected.len()
            };
            let (review, check, digest) = checks::saved_check(&state, &request.pointer)?;
            ensure!(
                log.updated_at == note.updated_at
                    && &log.check == check
                    && log.model == review.model
                    && log.returned_model == review.returned_model,
                CHANGED
            );
            selected.push((
                order,
                Selected {
                    request,
                    title: note.title.clone(),
                    check: check.clone(),
                    digest: digest.into(),
                },
            ));
        }
    }
    ensure!(wanted.is_empty(), CHANGED);
    selected.sort_unstable_by_key(|(i, _)| *i);
    Ok(selected.into_iter().map(|(_, s)| s).collect())
}

pub(crate) fn lock_accepted(rt: &Runtime, requests: &[AcceptedReview]) -> Result<File> {
    let lock = rt.project_memory.lock_notes()?;
    selected_locked(rt, Some(requests))?;
    Ok(lock)
}

fn roster(rt: &Runtime, delivery: &InboxTeam) -> Result<ReviewTeam> {
    ensure!(
        !delivery.archived && delivery.blocked.is_none() && !delivery.plan.is_empty(),
        STALE
    );
    let team = rt.teams.project_ledger(&delivery.team_id)?.context(STALE)?;
    ensure!(team.id == delivery.team_id && !team.archived, STALE);
    let mut roles = Vec::new();
    let mut seen = HashSet::new();
    for role in &delivery.plan {
        ensure!(seen.insert(&role.agent_id), STALE);
        let worker = team
            .agents
            .iter()
            .find(|a| a.id == role.agent_id && a.session_id == role.session_id)
            .context(STALE)?;
        roles.push(ReviewRole {
            name: evidence::label(&worker.name, "团队成员").into(),
            agent_id: role.agent_id.clone(),
            session_id: role.session_id.clone(),
            files: worker
                .files
                .iter()
                .map(|f| evidence::label(f, ""))
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect(),
        });
    }
    Ok(ReviewTeam {
        team_id: team.id,
        name: evidence::label(&team.name, "协作团队").into(),
        revision: delivery.revision.clone(),
        roles,
    })
}

pub fn accepted_plan(rt: &Runtime) -> Result<ReviewPlan> {
    build(rt, None)
}

pub fn review_plan(rt: &Runtime, requests: &[AcceptedReview]) -> Result<ReviewPlan> {
    build(rt, Some(requests))
}

fn build(rt: &Runtime, filter: Option<&[AcceptedReview]>) -> Result<ReviewPlan> {
    let mut plan = ReviewPlan {
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
        generated_at: chrono::Utc::now().to_rfc3339(),
        incomplete: false,
        items: Vec::new(),
        teams: Vec::new(),
    };
    if !rt.project_memory.home().join(super::FILE).try_exists()? {
        ensure!(filter.is_none(), CHANGED);
        return Ok(plan);
    }
    let selected = {
        let _lock = rt.project_memory.lock_notes()?;
        selected_locked(rt, filter)?
    };
    if selected.is_empty() {
        return Ok(plan);
    }
    // Don't call resolve_check once per card. Share the project scan, then
    // collect each memory once and discard the evidence body immediately.
    let updates = memory_updates(rt)?;
    plan.generated_at = updates.generated_at.clone();
    plan.incomplete = updates.incomplete;
    let mut groups = BTreeMap::<&str, Vec<usize>>::new();
    for (i, row) in selected.iter().enumerate() {
        groups.entry(&row.request.pointer.id).or_default().push(i);
        plan.items.push(ReviewStep {
            request: row.request.clone(),
            title: row.title.clone(),
            check: row.check.clone(),
            team_id: None,
            unavailable: Some(STALE.into()),
        });
    }
    let mut rosters = BTreeMap::new();
    for (id, indices) in groups {
        let version = selected[indices[0]].request.pointer.version;
        let sources = match evidence::collect(rt, &updates, id, version) {
            Ok(evidence::Evidence::Ready(packet)) => packet.sources,
            other => {
                let reason = match other {
                    Ok(
                        evidence::Evidence::Deferred(reason) | evidence::Evidence::Skipped(reason),
                    ) => reason,
                    Err(_) => {
                        plan.incomplete = true;
                        "原始记录读取失败，请刷新后再试。"
                    }
                    _ => unreachable!(),
                };
                for i in indices {
                    plan.items[i].unavailable = Some(reason.into());
                }
                continue;
            }
        };
        for i in indices {
            let item = &mut plan.items[i];
            let Some(source) = checks::matching_source(&sources, &item.check, &selected[i].digest)
            else {
                continue;
            };
            if source.answer(&updates, id).is_some() {
                item.unavailable = None;
                continue;
            }
            let Some(team) = source.delivery(&updates) else {
                continue;
            };
            if let Some(reason) = &team.blocked {
                item.unavailable = Some(reason.clone());
                continue;
            }
            if !team
                .plan
                .iter()
                .any(|role| Some(role.agent_id.as_str()) == source.agent_id())
            {
                continue;
            }
            if !rosters.contains_key(&team.team_id) {
                let Ok(roster) = roster(rt, team) else {
                    plan.incomplete = true;
                    continue;
                };
                rosters.insert(team.team_id.clone(), roster);
            }
            item.team_id = Some(team.team_id.clone());
            item.unavailable = None;
        }
    }
    for item in &plan.items {
        if let Some(roster) = item.team_id.as_ref().and_then(|id| rosters.remove(id)) {
            plan.teams.push(roster);
        }
    }
    let _lock = rt.project_memory.lock_notes()?;
    ensure!(selected_locked(rt, filter)? == selected, CHANGED);
    Ok(plan)
}

/// A quote or start may cover a subset of a plan, but every submitted team
/// must be reached by an accepted delivery, and every receipt must resolve.
pub fn verify_review_teams(
    rt: &Runtime,
    requests: &[AcceptedReview],
    revisions: &[estimate::Revision],
) -> Result<()> {
    checked_plan(rt, requests, revisions).map(drop)
}

fn checked_plan(
    rt: &Runtime,
    requests: &[AcceptedReview],
    revisions: &[estimate::Revision],
) -> Result<ReviewPlan> {
    ensure!(!revisions.is_empty(), SCOPE);
    let plan = review_plan(rt, requests)?;
    ensure!(
        plan.items
            .iter()
            .all(|item| item.team_id.is_some() && item.unavailable.is_none()),
        SCOPE
    );
    let mut expected = plan
        .teams
        .iter()
        .map(|t| (&t.team_id, &t.revision))
        .collect::<BTreeMap<_, _>>();
    ensure!(
        expected.len() == revisions.len()
            && revisions
                .iter()
                .all(|r| expected.remove(&r.team_id) == Some(&r.revision)),
        SCOPE
    );
    Ok(plan)
}

pub async fn estimate_accepted(
    rt: Arc<Runtime>,
    requests: Vec<AcceptedReview>,
    revisions: Vec<estimate::Revision>,
    billing: bool,
) -> Result<estimate::Report> {
    Ok(quote_accepted(rt, requests, revisions, billing).await?.0)
}

pub(crate) async fn quote_accepted(
    rt: Arc<Runtime>,
    requests: Vec<AcceptedReview>,
    revisions: Vec<estimate::Revision>,
    billing: bool,
) -> Result<(estimate::Report, ReviewPlan)> {
    let owner = rt.clone();
    let (requests, revisions, plan) = tokio::task::spawn_blocking(move || -> Result<_> {
        let plan = checked_plan(&owner, &requests, &revisions)?;
        Ok((requests, revisions, plan))
    })
    .await??;
    let report = estimate::run(rt.clone(), estimate::Target::Inbox { revisions }, billing).await?;
    // A price or billing lookup can be slow. Never keep notes locked over
    // the network, and never present a quote for a since-withdrawn choice.
    tokio::task::spawn_blocking(move || lock_accepted(&rt, &requests).map(drop)).await??;
    Ok((report, plan))
}
