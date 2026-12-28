//! Optional, project-scoped second look at answers affected by new memory.
//! The standing permission lives in the user's project store, never in the
//! workspace or a model tool. Readers, estimates and settings cannot dispatch.
mod attention;
mod checks;
mod decisions;
mod evidence;
mod model;
mod plan;
#[cfg(test)]
pub(crate) mod tests;
mod worker;

use crate::{
    project_memory::{InboxNote, ProjectMemory},
    settings::atomic_write,
    Runtime,
};
use anyhow::{ensure, Context, Result};
pub use attention::{attention, Attention, ConversationAttention};
pub use checks::{resolve_check, CheckRequest, ResolvedCheck, ReviewCheck};
use chrono::{DateTime, NaiveDate, Utc};
pub use decisions::{
    decide_review, decision_history, decisions_for_versions, DecisionEvent, DecisionLog,
    DecisionRequest, DecisionStatus, DecisionVia,
};
pub use model::Profile;
pub use plan::{
    accepted_plan, estimate_accepted, review_plan, verify_review_teams, AcceptedReview, ReviewPlan,
    ReviewRole, ReviewStep, ReviewTeam,
};
pub(crate) use plan::{lock_accepted, quote_accepted};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs};
pub(crate) use worker::poll;

const FILE: &str = "memory-rechecks.json";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub revision: String,
    pub paused: bool,
    pub profile_id: Option<String>,
    pub model: Option<String>,
    pub budget_usd: Option<f64>,
    pub note_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub workspace: String,
    pub revision: String,
    pub paused: bool,
    pub profile_id: Option<String>,
    pub model: Option<String>,
    pub budget_usd: Option<f64>,
    pub day: NaiveDate,
    pub spent_usd: f64,
    pub can_review: bool,
    pub scheduler_enabled: bool,
    pub profiles: Vec<Profile>,
    pub notes: Vec<Note>,
}

#[derive(Debug, Serialize)]
pub struct Note {
    #[serde(flatten)]
    pub note: InboxNote,
    pub enabled: bool,
    pub after_version: Option<u64>,
    pub status: Status,
    pub reason: Option<String>,
    pub result: Option<Review>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Notify,
    Watching,
    Pending,
    Paused,
    Reviewing,
    Complete,
    Skipped,
    Blocked,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Review {
    pub version: u64,
    pub at: DateTime<Utc>,
    pub report: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<ReviewCheck>,
    // Only populated on a snapshot. The durable copy belongs to the watch,
    // separate from the immutable model receipt and its source fingerprints.
    #[serde(skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<DecisionLog>,
    pub model: String,
    pub returned_model: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub estimated_usd: f64,
    pub reserved: bool,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    version: u64,
    status: Status,
    reason: Option<String>,
    result: Option<Review>,
    retry_after: Option<DateTime<Utc>>,
    // Private fingerprints, never part of the user-facing snapshot.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    bindings: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Watch {
    after: u64,
    record: Option<Record>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    decisions: Vec<DecisionLog>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    schema: u8,
    project: String,
    /// Changes only on explicit policy edits, not accounting updates.
    generation: u64,
    paused: bool,
    profile_id: Option<String>,
    model: Option<String>,
    budget_usd: Option<f64>,
    day: NaiveDate,
    spent_usd: f64,
    watched: BTreeMap<String, Watch>,
}

impl State {
    fn empty(day: NaiveDate, project: String) -> Self {
        Self {
            schema: 1,
            project,
            generation: 0,
            paused: false,
            profile_id: None,
            model: None,
            budget_usd: None,
            day,
            spent_usd: 0.0,
            watched: BTreeMap::new(),
        }
    }

    /// All writers use notes.lock so policy, usage and version membership
    /// are checked together even when a second desktop or CLI is open.
    fn read(memory: &ProjectMemory) -> Result<Self> {
        let today = Utc::now().date_naive();
        let project = memory
            .home()
            .file_name()
            .and_then(|name| name.to_str())
            .context("无法核对项目记忆目录")?;
        let bytes = match fs::read(memory.home().join(FILE)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::empty(today, project.to_owned()))
            }
            Err(_) => anyhow::bail!("自动复核设置无法读取，已停止派发"),
        };
        let mut state: Self = serde_json::from_slice(&bytes)
            .map_err(|_| anyhow::anyhow!("自动复核记录损坏，已停止派发并保留原文件"))?;
        ensure!(state.project == project, "复核设置来自其他项目，已停止派发");
        for (id, watch) in &state.watched {
            decisions::validate(id, watch)?;
        }
        ensure!(
            state.schema == 1 && state.spent_usd.is_finite() && state.spent_usd >= 0.0,
            "自动复核账本异常，已停止派发"
        );
        // Clock rollback must never earn another daily allowance.
        if today > state.day {
            state.day = today;
            state.spent_usd = 0.0;
        }
        Ok(state)
    }

    fn write(&self, memory: &ProjectMemory) -> Result<()> {
        atomic_write(&memory.home().join(FILE), &serde_json::to_vec(self)?)
            .context("自动复核设置写入失败")
    }

    fn revision(&self, workspace: &str, notes: &[InboxNote]) -> Result<String> {
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&(workspace, self.generation, notes))?);
        Ok(format!("{:x}", hash.finalize()))
    }

    fn snapshot(
        self,
        rt: &Runtime,
        notes: Vec<InboxNote>,
        profiles: Vec<Profile>,
    ) -> Result<Snapshot> {
        let workspace = rt.workspace_root.to_string_lossy().into_owned();
        let revision = self.revision(&workspace, &notes)?;
        let can_review = rt.can_organize_memory();
        let notes = notes
            .into_iter()
            .map(|note| {
                let watch = self.watched.get(&note.id);
                let record = watch
                    .and_then(|w| w.record.as_ref())
                    .filter(|r| r.version == note.version);
                let (status, reason) = match (watch, record) {
                    (None, _) => (Status::Notify, None),
                    (_, Some(r)) if r.status != Status::Blocked => (r.status, r.reason.clone()),
                    _ if self.paused => (Status::Paused, None),
                    _ if !can_review => {
                        (Status::Blocked, Some("项目记忆读取或自动整理已关闭".into()))
                    }
                    (Some(w), _) if note.version <= w.after => (Status::Watching, None),
                    (_, Some(r)) => (r.status, r.reason.clone()),
                    _ => (Status::Pending, None),
                };
                let mut result = record.and_then(|r| r.result.clone());
                if let (Some(watch), Some(review)) = (watch, &mut result) {
                    review.decisions = watch
                        .decisions
                        .iter()
                        .filter(|log| {
                            log.version == note.version
                                && log.updated_at == note.updated_at
                                && log.reviewed_at == review.at
                                && review.checks.contains(&log.check)
                        })
                        .cloned()
                        .collect();
                }
                Note {
                    note,
                    enabled: watch.is_some(),
                    after_version: watch.map(|w| w.after),
                    status,
                    reason,
                    result,
                }
            })
            .collect();
        Ok(Snapshot {
            workspace,
            revision,
            paused: self.paused,
            profile_id: self.profile_id,
            model: self.model,
            budget_usd: self.budget_usd,
            day: self.day,
            spent_usd: self.spent_usd,
            can_review,
            scheduler_enabled: rt.config.agent.scheduler_enabled,
            profiles,
            notes,
        })
    }

    fn apply(
        &mut self,
        selection: Selection,
        notes: &[InboxNote],
        profiles: &[Profile],
        can_review: bool,
    ) -> Result<()> {
        let Selection {
            paused,
            profile_id,
            model,
            budget_usd,
            note_ids,
            ..
        } = selection;
        let index: BTreeMap<_, _> = notes.iter().map(|n| (n.id.as_str(), n.version)).collect();
        let desired: BTreeMap<_, _> = note_ids
            .iter()
            .filter_map(|id| index.get(id.as_str()).map(|v| (id.clone(), *v)))
            .collect();
        ensure!(
            desired.len() == note_ids.len(),
            "请重新选择当前项目的记忆，列表中有重复或失效记录"
        );
        let bound = profiles
            .iter()
            .find(|p| Some(&p.id) == profile_id.as_ref() && Some(&p.model) == model.as_ref());
        let keep = profile_id == self.profile_id && model == self.model;
        if !desired.is_empty() {
            ensure!(
                budget_usd.is_some_and(|usd| usd.is_finite() && usd > 0.0),
                "请设置正数的每日预估费用上限"
            );
            let withdrawal = keep
                && self.budget_usd == budget_usd
                && (paused || !self.paused)
                && desired.keys().all(|id| self.watched.contains_key(id))
                && (desired.len() < self.watched.len() || paused);
            if !withdrawal {
                ensure!(can_review, "请先启用项目记忆读取和自动整理");
                let route = bound.context("KEI 档案或模型已变化，请重新选择")?;
                ensure!(
                    route.ready && route.priced,
                    "请选择已就绪且有有效公开价的 KEI 模型"
                );
            }
            self.profile_id = profile_id;
            self.model = model;
            self.budget_usd = budget_usd;
        } else {
            self.profile_id = None;
            self.model = None;
            self.budget_usd = None;
        }
        self.generation = self.generation.checked_add(1).context("设置版本异常")?;
        self.paused = paused && !desired.is_empty();
        self.watched.retain(|id, _| desired.contains_key(id));
        for (id, after) in desired {
            let w = self.watched.entry(id).or_insert(Watch {
                after,
                record: None,
                decisions: Vec::new(),
            });
            // A change to the model or budget may resolve a local preflight
            // block. A started attempt is never automatically charged again.
            if w.record
                .as_ref()
                .is_some_and(|r| r.status == Status::Blocked)
            {
                w.record = None;
            }
        }
        Ok(())
    }
}

fn available(rt: &Runtime) -> Vec<Profile> {
    // An invalid gateway configuration must not prevent withdrawing consent.
    model::profiles(rt).unwrap_or_default()
}

pub fn snapshot(rt: &Runtime) -> Result<Snapshot> {
    let memory = &rt.project_memory;
    let profiles = available(rt);
    let _lock = memory
        .home()
        .try_exists()?
        .then(|| memory.lock_notes())
        .transpose()?;
    State::read(memory)?.snapshot(rt, memory.sync_notes_locked()?, profiles)
}

pub fn configure(rt: &Runtime, selection: Selection) -> Result<Snapshot> {
    let profiles = available(rt);
    let memory = &rt.project_memory;
    fs::create_dir_all(memory.home())?;
    let _lock = memory.lock_notes()?;
    let mut state = State::read(memory)?;
    let notes = memory.sync_notes_locked()?;
    ensure!(
        selection.revision == state.revision(&rt.workspace_root.to_string_lossy(), &notes)?,
        "项目记忆或同步策略已变化，请刷新后重新核对"
    );
    state.apply(selection, &notes, &profiles, rt.can_organize_memory())?;
    state.write(memory)?;
    state.snapshot(rt, notes, profiles)
}

pub(crate) fn forget_locked(memory: &ProjectMemory, id: &str) -> Result<()> {
    let path = memory.home().join(FILE);
    if !path.try_exists()? {
        return Ok(());
    }
    let mut state = match State::read(memory) {
        Ok(state) => state,
        Err(e) => {
            // Keep a broken or foreign policy out of normal note deletion and
            // purge recovery. Never import it again, even on a later rollback.
            let saved = path.with_extension(format!("{}.invalid", uuid::Uuid::new_v4()));
            fs::rename(path, saved).context("无法隔离失效的复核记录")?;
            tracing::warn!(error = %e, "disabled invalid memory recheck policy during note removal");
            return Ok(());
        }
    };
    if state.watched.remove(id).is_some() {
        state.generation = state.generation.checked_add(1).context("设置版本异常")?;
        if state.watched.is_empty() {
            state.paused = false;
            state.profile_id = None;
            state.model = None;
            state.budget_usd = None;
        }
        state.write(memory)?;
    }
    Ok(())
}
