//! Exact, local attribution of approved reviews to queue receipts. Neither
//! source prose nor private decision notes are copied to the queue. The two
//! proofs point at immutable publications, never the latest workspace files.
mod usage;
pub use usage::{review_usage, ReviewUsage, ReviewUsageBatch, ReviewUsageRequest, ReviewUsageTeam};

use super::{estimate, Ledger, Queue, Runtime};
use crate::{
    memory_sync::{decision_history, CheckRequest, DecisionLog, DecisionStatus, ReviewPlan},
    synthesis::{self, reuse, DeliverySource},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
};

const STALE: &str = "找不到对应的已采纳交付建议，请刷新版本历史。";
const INVALID: &str = "采纳记录和批次回执不一致，请重新核对。";

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Proof {
    turn: String,
    digest: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Binding {
    tag: String,
    sequence: u64,
    team: String,
    agent: String,
    session: String,
    before: Proof,
    after: Option<Proof>,
}

#[derive(Debug, Serialize)]
pub struct ReviewBatches {
    pub workspace: String,
    pub pointer: CheckRequest,
    pub incomplete: bool,
    pub batches: Vec<ReviewBatch>,
}

#[derive(Debug, Serialize)]
pub struct ReviewBatch {
    pub id: String,
    pub team_id: String,
    pub team_name: String,
    pub agent_id: String,
    pub role: String,
    pub created_at: String,
    pub updated_at: String,
    pub status: String,
    pub team_status: String,
    pub sequence: u64,
    pub resumed_from: Option<String>,
    pub roles: usize,
    pub before_available: bool,
    pub after_available: bool,
}

#[derive(Debug, Serialize)]
pub struct ReviewDelivery {
    pub workspace: String,
    pub pointer: CheckRequest,
    pub batch: ReviewBatch,
    pub before: Option<DeliverySnapshot>,
    pub after: Option<DeliverySnapshot>,
}

#[derive(Debug, Serialize)]
pub struct DeliverySnapshot {
    pub text: String,
    pub at: String,
    pub files: Vec<String>,
    pub artifacts: Vec<ReviewArtifact>,
}

#[derive(Debug, Serialize)]
pub struct ReviewArtifact {
    pub path: String,
    pub text: String,
    pub sha256: String,
    pub size_bytes: usize,
}

impl Binding {
    // Scope a review to its original acceptance event, publication and team,
    // not a reused D1 label or the status of the most recent decision.
    fn fingerprint(
        &self,
        pointer: &CheckRequest,
        check: &crate::memory_sync::ReviewCheck,
        origin: &str,
    ) -> Result<String> {
        Ok(synthesis::hash(&serde_json::to_vec(&(
            "review-v1",
            pointer,
            self.sequence,
            check,
            &self.team,
            &self.session,
            &self.agent,
            &self.before,
            origin,
        ))?))
    }
}

fn publication(rt: &Runtime, team_id: &str, agent: &str, session: &str) -> Result<Proof> {
    let team = rt.teams.project_ledger(team_id)?.context(INVALID)?;
    let role = team
        .agents
        .iter()
        .find(|a| a.id == agent && a.session_id == session)
        .context(INVALID)?;
    let (snapshot, digest) = reuse::verified_receipt(rt, &team, role)?.context(INVALID)?;
    Ok(Proof {
        turn: snapshot.owner.turn_id,
        digest,
    })
}

pub(super) fn bind(
    rt: &Runtime,
    report: &estimate::Report,
    plan: &ReviewPlan,
) -> Result<Vec<Binding>> {
    let mut claims = vec![];
    let mut seen = HashMap::new();
    for item in &plan.items {
        let team_id = item.team_id.as_deref().context(INVALID)?;
        let agent = item.check.agent_id.as_deref().context(INVALID)?;
        let team = report
            .teams
            .iter()
            .find(|t| t.team_id == team_id)
            .context(INVALID)?;
        let lane = team
            .lanes
            .iter()
            .find(|l| l.agent_id == agent)
            .context(INVALID)?;
        let before = match seen.entry((team_id, agent)) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(publication(rt, team_id, agent, &lane.session_id)?)
            }
        };
        ensure!(before.turn == lane.turn_id, INVALID);
        let mut binding = Binding {
            tag: String::new(),
            sequence: item.request.expected_sequence,
            team: team_id.into(),
            agent: agent.into(),
            session: lane.session_id.clone(),
            before: before.clone(),
            after: None,
        };
        binding.tag = binding.fingerprint(&item.request.pointer, &item.check, &team.revision)?;
        claims.push(binding);
    }
    Ok(claims)
}

pub(super) fn continued(mut bindings: Vec<Binding>) -> Vec<Binding> {
    for binding in &mut bindings {
        binding.after = None;
    }
    bindings
}

// A queue can contain failed or waiting teams alongside published work.
// Attribute a publication only if its exact turn belongs to this controller.
// A later chat or an old retained slot must never fill in for a missing run.
pub(super) fn settle(rt: &Runtime, queue: &mut Queue, index: usize) {
    let item = &queue.items[index];
    let Some(turns) = queue
        .accounting
        .get(&item.team_id)
        .and_then(|s| s.turns.as_ref())
    else {
        return;
    };
    let mut seen = HashMap::new();
    for binding in queue.reviews.iter_mut().filter(|b| b.team == item.team_id) {
        if !turns
            .iter()
            .any(|t| t.agent_id == binding.agent && t.session_id == binding.session)
        {
            continue;
        }
        let proof = seen
            .entry((&binding.agent, &binding.session))
            .or_insert_with(|| {
                publication(rt, &binding.team, &binding.agent, &binding.session)
                    .ok()
                    .filter(|p| {
                        p.turn != binding.before.turn
                            && turns.iter().any(|t| {
                                t.turn_id == p.turn
                                    && t.session_id == binding.session
                                    && t.agent_id == binding.agent
                            })
                    })
            });
        binding.after = proof.clone();
    }
}

fn validate(rt: &Runtime, pointer: &CheckRequest) -> Result<DecisionLog> {
    ensure!(rt.memory_access().0, "项目记忆读取已关闭");
    let mut decisions = decision_history(rt, Some(&pointer.id))?
        .into_iter()
        .filter(|d| {
            d.id == pointer.id
                && d.version == pointer.version
                && d.updated_at == pointer.updated_at
                && d.reviewed_at == pointer.reviewed_at
                && d.check.id == pointer.check_id
                && d.check.kind == "delivery"
                && d.events
                    .iter()
                    .any(|e| e.status == DecisionStatus::Accepted)
        });
    let log = decisions.next().context(STALE)?;
    ensure!(decisions.next().is_none(), INVALID);
    Ok(log)
}

enum Attribution {
    Role,
    Team,
}

fn batch(
    queue: &Queue,
    pointer: &CheckRequest,
    log: &DecisionLog,
    attribution: Attribution,
) -> Result<Option<(ReviewBatch, Binding)>> {
    let mut found = None;
    for b in &queue.reviews {
        if Some(&b.agent) != log.check.agent_id.as_ref() {
            continue;
        }
        let Some(item) = queue
            .items
            .iter()
            .find(|item| item.team_id == b.team && item.selected)
        else {
            continue;
        };
        if !item
            .memories
            .iter()
            .any(|m| m.id == pointer.id && m.updated_at == pointer.updated_at)
        {
            continue;
        }
        if b.fingerprint(
            pointer,
            &log.check,
            item.origin.as_deref().context(INVALID)?,
        )? != b.tag
        {
            continue;
        }
        ensure!(
            found.is_none()
                && queue.inbox
                && log
                    .events
                    .iter()
                    .any(|e| e.sequence == b.sequence && e.status == DecisionStatus::Accepted),
            INVALID
        );
        let scope = queue.accounting.get(&b.team).context(INVALID)?;
        // A downstream-only continuation counts toward the team's workload.
        // It never creates a second publication for a retained author.
        if !scope.includes(&b.agent, &b.session) {
            if matches!(attribution, Attribution::Role) {
                continue;
            }
            ensure!(queue.resumed_from.is_some() && b.after.is_none(), INVALID);
        }
        if let Some(proof) = &b.after {
            ensure!(
                proof.turn != b.before.turn
                    && scope.turns.iter().flatten().any(|t| t.agent_id == b.agent
                        && t.session_id == b.session
                        && t.turn_id == proof.turn),
                INVALID
            );
        }
        let created = chrono::DateTime::parse_from_rfc3339(&queue.created_at)?;
        chrono::DateTime::parse_from_rfc3339(&queue.updated_at)?;
        let event = log
            .events
            .iter()
            .find(|e| e.sequence == b.sequence)
            .context(INVALID)?;
        ensure!(created >= event.at && item.roles > 0, INVALID);
        found = Some((
            ReviewBatch {
                id: queue.id.clone(),
                team_id: b.team.clone(),
                team_name: item.name.clone(),
                agent_id: b.agent.clone(),
                role: log.check.role.clone(),
                created_at: queue.created_at.clone(),
                updated_at: queue.updated_at.clone(),
                status: queue.status.clone(),
                team_status: item.status.clone(),
                sequence: b.sequence,
                resumed_from: queue.resumed_from.clone(),
                roles: item.roles,
                before_available: true,
                after_available: b.after.is_some(),
            },
            b.clone(),
        ));
    }
    Ok(found)
}

pub fn review_batches(rt: &Runtime, pointer: &CheckRequest) -> Result<ReviewBatches> {
    let log = validate(rt, pointer)?;
    let mut batches = vec![];
    let incomplete = Ledger::new(rt).inspect(None, |queue| {
        if let Some((batch, _)) = batch(&queue, pointer, &log, Attribution::Role)? {
            batches.push(batch);
        }
        Ok(())
    })?;
    ensure!(log == validate(rt, pointer)?, STALE);
    batches.sort_by_cached_key(|b| {
        std::cmp::Reverse((
            chrono::DateTime::parse_from_rfc3339(&b.created_at).ok(),
            b.id.clone(),
        ))
    });
    Ok(ReviewBatches {
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
        pointer: pointer.clone(),
        incomplete,
        batches,
    })
}

// Parse only the owner's retained text, never source packets or chat events.
// Read and hash the same bytes. The live path in the workspace may already
// refer to a later draft, or have been removed altogether.
fn snapshot(rt: &Runtime, binding: &Binding, proof: &Proof) -> Result<DeliverySnapshot> {
    #[derive(Deserialize)]
    struct Published {
        team_id: String,
        owner: DeliverySource,
        at: String,
    }

    let root = synthesis::directory(&rt.workspace_outer, &binding.team)?;
    let path = root.join(synthesis::publication_name(&binding.agent, &proof.turn));
    ensure!(
        fs::symlink_metadata(&path)?.is_file()
            && root
                .canonicalize()?
                .starts_with(rt.workspace_outer.canonicalize()?),
        INVALID
    );
    let bytes = fs::read(path)?;
    ensure!(synthesis::hash(&bytes) == proof.digest, INVALID);
    let Published { team_id, owner, at } = serde_json::from_slice(&bytes)?;
    chrono::DateTime::parse_from_rfc3339(&at)?;
    ensure!(
        team_id == binding.team
            && owner.agent_id == binding.agent
            && owner.turn_id == proof.turn
            && owner.session_id == binding.session
            && rt.session_id_in_project(&owner.session_id),
        INVALID
    );
    let task = rt
        .tasks
        .task(owner.task_id.as_deref().context(INVALID)?)
        .context(INVALID)?;
    let run = rt
        .tasks
        .run(owner.run_id.as_deref().context(INVALID)?)
        .context(INVALID)?;
    ensure!(
        task.session_id.as_ref() == Some(&owner.session_id)
            && run.task_id == task.id
            && task
                .owner
                .as_ref()
                .is_some_and(|o| o.team_id == team_id && o.agent_id == binding.agent)
            && rt.task_in_project(&task),
        INVALID
    );
    let mut files = HashSet::new();
    let mut artifacts = vec![];
    for f in owner.artifacts {
        ensure!(
            !f.path.trim().is_empty()
                && files.insert(f.path.clone())
                && !f.event_id.is_empty()
                && f.size_bytes == f.text.len()
                && synthesis::hash(f.text.as_bytes()) == f.sha256,
            INVALID
        );
        artifacts.push(ReviewArtifact {
            path: f.path,
            text: f.text,
            size_bytes: f.size_bytes,
            sha256: f.sha256,
        });
    }
    Ok(DeliverySnapshot {
        at,
        text: owner.text,
        files: artifacts.iter().map(|a| a.path.clone()).collect(),
        artifacts,
    })
}

pub fn review_delivery(
    rt: &Runtime,
    pointer: &CheckRequest,
    batch_id: &str,
) -> Result<ReviewDelivery> {
    ensure!(
        uuid::Uuid::parse_str(batch_id)?.to_string() == batch_id,
        INVALID
    );
    let log = validate(rt, pointer)?;
    let mut found = None;
    Ledger::new(rt).inspect(Some(batch_id), |queue| {
        found = batch(&queue, pointer, &log, Attribution::Role)?;
        Ok(())
    })?;
    let (mut batch, binding) = found.context(INVALID)?;
    let before = snapshot(rt, &binding, &binding.before).ok();
    let after = binding
        .after
        .as_ref()
        .and_then(|proof| snapshot(rt, &binding, proof).ok());
    batch.before_available = before.is_some();
    batch.after_available = after.is_some();
    ensure!(log == validate(rt, pointer)?, STALE);
    Ok(ReviewDelivery {
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
        pointer: pointer.clone(),
        batch,
        before,
        after,
    })
}
