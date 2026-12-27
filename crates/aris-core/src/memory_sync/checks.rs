//! A1/D1 are local to a single KEI request. Bind each accepted check before
//! releasing its lease. On use, match the original evidence, not the ordinal
//! assigned during a later scan (or the name of a conversation).
use super::{
    evidence::{self, Evidence, Source},
    model, ProjectMemory, State, Status,
};
use crate::{
    project_memory::impact::ImpactRow,
    synthesis::impact::{memory_updates, InboxTeam},
    Runtime,
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

const CHANGED: &str = "复核结果或记忆版本已变化，请刷新更新中心。";
const STALE: &str = "原回答或交付已变化，请重新查看当前回执。";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReviewCheck {
    pub id: String,
    pub kind: String,
    pub conversation: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub relation: String,
    pub versions: Vec<u64>,
    pub files: Vec<String>,
    pub reason: String,
    pub action: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CheckRequest {
    pub id: String,
    pub version: u64,
    pub updated_at: DateTime<Utc>,
    pub reviewed_at: DateTime<Utc>,
    pub check_id: String,
}

#[derive(Debug, Serialize)]
pub struct ResolvedCheck {
    pub workspace: String,
    #[serde(flatten)]
    pub request: CheckRequest,
    pub check: ReviewCheck,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<ImpactRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<InboxTeam>,
}

// Save only the display fields and a digest. Neither an additional transcript
// nor another copy of the published files is needed to verify the link.
fn fingerprint(source: &Source, check: &ReviewCheck) -> Option<String> {
    let data = serde_json::to_vec(&("aris-review-check-v1", source, check)).ok()?;
    Some(format!("{:x}", Sha256::digest(data)))
}

pub(super) fn matching_source<'a>(
    sources: &'a BTreeMap<String, Source>,
    check: &ReviewCheck,
    digest: &str,
) -> Option<&'a Source> {
    let mut matches = sources.values().filter(|s| {
        s.kind() == check.kind
            && s.agent_id() == check.agent_id.as_deref()
            && fingerprint(s, check).as_deref() == Some(digest)
    });
    let source = matches.next()?;
    matches.next().is_none().then_some(source)
}

pub(super) fn bind(
    checked: Vec<model::Check>,
    sources: &BTreeMap<String, Source>,
) -> Option<(Vec<ReviewCheck>, BTreeMap<String, String>)> {
    let mut checks = Vec::new();
    let mut bindings = BTreeMap::new();
    for item in checked {
        let source = sources.get(&item.id)?;
        let check = ReviewCheck {
            id: item.id,
            kind: source.kind().into(),
            conversation: source.conversation.clone(),
            role: source.role.clone(),
            agent_id: source.agent_id().map(str::to_owned),
            relation: source.relation.clone(),
            versions: source.versions.clone(),
            files: source.files.clone(),
            reason: item.reason.trim().into(),
            action: item.action.trim().into(),
        };
        let digest = fingerprint(source, &check)?;
        if bindings.insert(check.id.clone(), digest).is_some() {
            return None;
        }
        checks.push(check);
    }
    (!checks.is_empty()).then_some((checks, bindings))
}

fn selected(memory: &ProjectMemory, req: &CheckRequest) -> Result<(ReviewCheck, String)> {
    ensure!(memory.home().join(super::FILE).try_exists()?, CHANGED);
    let _lock = memory.lock_notes()?;
    let state = State::read(memory)?;
    let (_, check, digest) = selected_locked(memory, &state, req)?;
    Ok((check.clone(), digest.to_owned()))
}

pub(super) fn selected_locked<'a>(
    memory: &ProjectMemory,
    state: &'a State,
    req: &CheckRequest,
) -> Result<(&'a super::Review, &'a ReviewCheck, &'a str)> {
    ensure!(
        memory.delivery_head(&req.id)? == (req.version, req.updated_at, false),
        CHANGED
    );
    saved_check(state, req)
}

/// The caller has verified the live head under notes.lock. A batch can
/// validate all heads against the same catalog before joining the receipts.
pub(super) fn saved_check<'a>(
    state: &'a State,
    req: &CheckRequest,
) -> Result<(&'a super::Review, &'a ReviewCheck, &'a str)> {
    let record = state
        .watched
        .get(&req.id)
        .and_then(|w| w.record.as_ref())
        .filter(|r| r.version == req.version && r.status == Status::Complete)
        .context(CHANGED)?;
    let result = record
        .result
        .as_ref()
        .filter(|r| r.at == req.reviewed_at && r.version == req.version)
        .context(CHANGED)?;
    let mut checks = result.checks.iter().filter(|c| c.id == req.check_id);
    let check = checks.next().context(CHANGED)?;
    ensure!(checks.next().is_none(), CHANGED);
    let digest = record.bindings.get(&req.check_id).context(CHANGED)?;
    Ok((result, check, digest))
}

/// A local read, independent of dispatch and price admission. Recheck consent
/// and the memory head on both sides of the potentially slow project scan.
pub fn resolve_check(rt: &Runtime, request: CheckRequest) -> Result<ResolvedCheck> {
    ensure!(rt.memory_access().0, "项目记忆读取已关闭");
    let saved = selected(&rt.project_memory, &request)?;
    let (check, digest) = &saved;
    let updates = memory_updates(rt)?;
    let packet = match evidence::collect(rt, &updates, &request.id, request.version)? {
        Evidence::Ready(packet) => packet,
        Evidence::Deferred(why) => anyhow::bail!("{why}"),
        Evidence::Skipped(_) => anyhow::bail!(STALE),
    };
    let source = matching_source(&packet.sources, check, digest).context(STALE)?;
    let answer = source.answer(&updates, &request.id).cloned();
    let delivery = if let Some(team) = source.delivery(&updates) {
        let id = team.team_id.clone();
        let mut team = updates
            .teams
            .into_iter()
            .find(|t| t.team_id == id)
            .context(STALE)?;
        // Navigation only requires the affected lane, its memory pointer and
        // the team's current revision. Never return other lanes' receipts.
        team.lanes
            .retain(|l| Some(l.agent_id.as_str()) == source.agent_id());
        ensure!(team.lanes.len() == 1, STALE);
        let lane = &mut team.lanes[0];
        lane.memories.retain(|m| m.id == request.id);
        ensure!(!lane.memories.is_empty(), STALE);
        team.plan.clear();
        Some(team)
    } else {
        None
    };
    ensure!(answer.is_some() != delivery.is_some(), STALE);
    ensure!(
        rt.memory_access().0 && selected(&rt.project_memory, &request)? == saved,
        CHANGED
    );
    Ok(ResolvedCheck {
        workspace: updates.workspace,
        request,
        check: saved.0,
        answer,
        delivery,
    })
}
