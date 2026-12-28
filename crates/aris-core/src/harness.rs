//! Durable multi-agent workspaces. File snapshots never touch the user's Git index.
pub(crate) mod brief;
pub use brief::{chat_memory_query, worker_memory_query};
pub mod budget;
pub(crate) mod capacity;
pub use capacity::{branch_capacity, BranchCapacity, BranchSeat};
pub(crate) mod capacity_offer;
pub(crate) mod consultation;
pub mod continuation;
mod dispatch;
pub(crate) use dispatch::Meter as LaneMeter;
mod edition_revision;
pub use edition_revision::EditionRevision;
pub(crate) mod followup;
pub(crate) mod proposal_followup;
pub use proposal_followup::{branch_opinions, BranchOpinion, ProposalFollowup};
pub(crate) mod proposal_retention;
pub(crate) mod proposal_tools;
pub mod recovery;
mod research;
mod retained;
mod review_fixes;
pub(crate) use review_fixes::{review_fix_version, ReviewFixBatch, ReviewFixLane};
mod time_window;
pub(crate) mod work_budget;

use crate::synthesis::impact::queue::checkpoint;
use crate::{AgentEvent, AgentHandle, AgentLoop, Runtime};
use anyhow::{bail, ensure, Context, Result};
use aris_protocol::{GoalSpec, RetryPolicy, TaskRecord, TaskState, TeamTaskOwner};
use chrono::Utc;
use fs2::FileExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    path::{Component, Path, PathBuf},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinSet;
use uuid::Uuid;

/// Automatic administration is bounded independently of manually created teams.
pub const ADMIN_WORKER_LIMIT: usize = 8;
const FINALIZATION_WINDOW_SECS: u64 = 480;
const PEER_CLOSEOUT_SECS: u64 = 180;

fn now() -> String {
    Utc::now().to_rfc3339()
}
fn new_id() -> String {
    Uuid::new_v4().to_string()
}
fn pending() -> String {
    "pending".into()
}

fn record_reserve(team: &mut Team, peer: &str, reserve: Option<&budget::CapacityReserve>) {
    if let Some((budget, requests)) = reserve.and_then(budget::CapacityReserve::denied) {
        TeamStore::event(
            team,
            Some(peer),
            "capacity_reserved",
            &serde_json::json!({"budget":budget,"requests":requests}).to_string(),
        );
    }
}

#[cfg(windows)]
fn team_replace_conflict(error: &std::io::Error, target: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    const DELETE_ACCESS: u32 = 0x0001_0000;

    match error.raw_os_error() {
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION) => true,
        Some(ERROR_ACCESS_DENIED) => {
            // MoveFileEx can report access denied while a normal reader omits
            // FILE_SHARE_DELETE. Distinguish this from a read-only file or ACL.
            if !fs::metadata(target)
                .is_ok_and(|meta| meta.is_file() && !meta.permissions().readonly())
            {
                return false;
            }
            match OpenOptions::new().access_mode(DELETE_ACCESS).open(target) {
                Ok(_) => true, // The conflicting handle may already have closed.
                Err(probe) => matches!(
                    probe.raw_os_error(),
                    Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
                ),
            }
        }
        _ => false,
    }
}

fn replace_team_state(staged: &Path, target: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    for delay_ms in [10, 20, 40, 80, 160, 320] {
        match fs::rename(staged, target) {
            Err(error) if team_replace_conflict(&error, target) => {
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
            result => return result,
        }
    }
    fs::rename(staged, target)
}

/// The local facts available when a new role was assigned. This is never
/// populated from the controller's prose or a caller-supplied template.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelChoice {
    pub profile_id: String,
    pub model: String,
    pub category: String,
    pub mode: SelectionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<SelectionReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<crate::model_evidence::Evidence>,
    /// User decisions known when selecting this role, never per-delivery data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<crate::model_evidence::Quality>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collaboration: Option<crate::model_evidence::Collaboration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<aris_llm::KeiHealth>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_model: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requires_vision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_fit: Option<budget::BudgetFit>,
    /// Aggregate forecast at creation. Never persist account values or the
    /// ephemeral grouping used by the planner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_fit: Option<KeyFit>,
    /// Local snapshot at assignment. No credentials, grouping tokens,
    /// concurrent task names or project paths belong in the receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_load: Option<RouteLoadFit>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct RouteLoadFit {
    pub active_key: usize,
    pub active_model: usize,
    pub parallel_key: usize,
    pub parallel_model: usize,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyFit {
    pub status: KeyFitStatus,
    pub roles: usize,
    pub requests: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KeyFitStatus {
    Fits,
    Shortfall,
    Unlimited,
    UnknownCost,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelectionMode {
    Auto,
    Admin,
    Fixed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelectionReason {
    Only,
    Vision,
    Budget,
    KeyQuota,
    Quality,
    Collaboration,
    PartnerTime,
    PartnerCost,
    Load,
    RouteLoad,
    Health,
    Outcome,
    Time,
    Price,
    Default,
    Order,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamAgent {
    #[serde(default = "new_id")]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: String,
    pub profile_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_choice: Option<ModelChoice>,
    /// A role requirement survives a manual profile replacement, even after
    /// the original model recommendation has been cleared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub requires_vision: bool,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub session_id: String,
    /// Stable native identity; the existing session is the subagent conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<crate::synthesis::DeliveryKind>,
    #[serde(default = "pending")]
    pub status: String,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub error: Option<String>,
}

/// Publication IDs include both display names. Freeze them on the local
/// dispatch event so renaming a team won't break historical comparisons.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditionNames {
    pub team_name: String,
    pub agent_name: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamEvent {
    pub at: String,
    pub agent_id: Option<String>,
    pub kind: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition_names: Option<EditionNames>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handoff {
    pub id: String,
    pub from: String,
    pub to: String,
    pub instruction: String,
    pub summary: String,
    pub at: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamMessage {
    pub id: String,
    pub agent_id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Anonymous user requirements for this specific admin assignment.
    /// The worker brief references the instruction by id, not this metadata.
    #[serde(
        default,
        deserialize_with = "crate::model_evidence::feedback::optional_evidence",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) workflow_task: Option<crate::model_evidence::WorkflowTask>,
    /// Inherited from the controller request that produced this assignment.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scientific_workflow: bool,
    pub at: String,
    #[serde(default)]
    pub queued: bool,
    #[serde(default = "default_cascade")]
    pub cascade: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotFile {
    pub path: String,
    pub exists: bool,
    pub size: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCheckpoint {
    pub id: String,
    pub label: String,
    pub at: String,
    pub files: Vec<SnapshotFile>,
}
/// The controller has a durable conversation separate from its delegated work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamAdmin {
    pub request_id: String,
    pub session_id: String,
    pub profile_id: String,
    pub model_id: String,
    pub family: String,
    pub phase: String,
    pub response: String,
    pub error: Option<String>,
    pub requested_effort: Option<String>,
    pub applied_effort: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scientific_workflow: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamExecutionBudget {
    pub agent_ids: Vec<String>,
    pub max_agent_runs: usize,
    pub max_steps_per_agent: usize,
    pub max_tool_calls_per_agent: usize,
    pub max_tokens_per_step: u32,
    pub max_parallel: usize,
    /// Renewable scheduling window for admin dispatches. Explicit execution
    /// budgets without an admin controller retain their fixed deadline.
    pub max_runtime_secs: u64,
    /// Optional publication reserve for fixed-deadline dispatches.
    #[serde(default)]
    pub finalization_window_secs: u64,
    /// Optional peer reserve for fixed-deadline dispatches.
    #[serde(default)]
    pub peer_closeout_secs: u64,
}

impl TeamExecutionBudget {
    fn dispatch(runtime: &Runtime, agent_ids: Vec<String>, compiling_delivery: bool) -> Self {
        Self {
            max_agent_runs: agent_ids.len() + crate::tunnel::MAX_FOLLOWUPS,
            agent_ids,
            max_steps_per_agent: if compiling_delivery { 18 } else { 12 },
            max_tool_calls_per_agent: if compiling_delivery { 40 } else { 32 },
            max_tokens_per_step: 4096,
            max_parallel: 3,
            max_runtime_secs: u64::from(runtime.config.agent.admin_window_secs.get()),
            finalization_window_secs: 0,
            peer_closeout_secs: 0,
        }
    }

    fn peer_cutoff(&self, started: Instant) -> Instant {
        started
            + Duration::from_secs(self.max_runtime_secs)
            + Duration::from_secs(self.peer_closeout_secs.min(PEER_CLOSEOUT_SECS))
    }
    fn role_deadline(
        &self,
        started: Instant,
        wave_started: Instant,
        role: &TeamAgent,
        publication_deadline: &mut Option<Instant>,
        peer_closeout: Option<Instant>,
    ) -> Instant {
        let base = started + Duration::from_secs(self.max_runtime_secs);
        if role.delivery != Some(crate::synthesis::DeliveryKind::Final) {
            return base;
        }
        let admission = peer_closeout.unwrap_or(base);
        if self.finalization_window_secs == 0 {
            return admission;
        }
        if let Some(deadline) = *publication_deadline {
            return deadline.max(admission);
        }
        if wave_started >= admission {
            return admission;
        }
        let window =
            Duration::from_secs(self.finalization_window_secs.min(FINALIZATION_WINDOW_SECS));
        let deadline = admission.max((wave_started + window).min(base + window));
        *publication_deadline = Some(deadline);
        deadline
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminAssignment {
    pub agent_id: String,
    pub instruction: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Team {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) refresh_checkpoint: Option<checkpoint::Checkpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) followups: Vec<followup::Plan>,
    /// Explicit recovery executions, including their exact worker turns.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recoveries: Vec<recovery::Run>,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub archived: bool,
    pub goal: String,
    pub status: String,
    pub agents: Vec<TeamAgent>,
    pub files: Vec<String>,
    pub handoffs: Vec<Handoff>,
    #[serde(default)]
    pub messages: Vec<TeamMessage>,
    pub checkpoints: Vec<FileCheckpoint>,
    pub events: Vec<TeamEvent>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin: Option<TeamAdmin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_budget: Option<TeamExecutionBudget>,
    /// User spending policy persists across dispatches and continuations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_budget: Option<budget::TeamBudget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_agent_ids: Option<Vec<String>>,
    #[serde(default)]
    pub tunnels: Vec<crate::tunnel::AgentTunnel>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub tunnel_turns: HashMap<String, u8>,
}

enum Preparation<'a> {
    Ordinary,
    Refresh(&'a str, Option<checkpoint::Ticket<'a>>),
    Recover(recovery::Request<'a>),
    Edition(&'a EditionRevision),
    ReviewFixes(&'a ReviewFixBatch),
    Proposal(&'a ProposalFollowup),
}

/// A controller is identified by its durable session, never its role or name.
pub fn admin_workers(team: &Team) -> impl Iterator<Item = &TeamAgent> {
    let controller = team
        .admin
        .as_ref()
        .map(|admin| admin.session_id.as_str())
        .filter(|session| !session.is_empty());
    team.agents
        .iter()
        .filter(move |agent| Some(agent.session_id.as_str()) != controller)
}

/// Larger manual teams may dispatch existing workers without gaining new ones.
pub fn admin_worker_capacity(team: &Team) -> usize {
    ADMIN_WORKER_LIMIT.saturating_sub(admin_workers(team).count())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamSpec {
    pub name: String,
    pub goal: String,
    pub agents: Vec<TeamAgent>,
    #[serde(default)]
    pub files: Vec<String>,
}

/// Identifiers for joining this controller's worker turns to their receipts.
/// A role may have several turns in the same session, including peer work.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RefreshTurn {
    pub agent_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub name: String,
    pub profile_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RefreshOutcome {
    pub status: String,
    pub turns: Vec<RefreshTurn>,
}

#[derive(Default)]
struct ActiveTeam {
    wakeup: Arc<Notify>,
    sources: Arc<crate::tunnel::sources::Book>,
    handles: HashMap<String, AgentHandle>,
    refresh_notes: HashMap<String, Vec<crate::project_memory::ReferenceKey>>,
    refresh_turns: Option<Arc<Mutex<Vec<RefreshTurn>>>>,
    followup: Option<followup::ActiveRun>,
    proposal_route: Option<Box<proposal_followup::Route>>,
}

#[derive(Debug, thiserror::Error)]
#[error("team is finalizing the completed run")]
struct FinalizingTeam;

#[derive(Debug, thiserror::Error)]
#[error("team belongs to another project")]
struct ForeignTeam;

fn foreign_workspace(workspace: &Path, cwd: &str) -> bool {
    let path = Path::new(cwd);
    path.is_absolute()
        && dunce::simplified(path) != dunce::simplified(workspace)
        && !dunce::canonicalize(path).is_ok_and(|p| p == dunce::simplified(workspace))
}

/// A copied .aris directory can still reference the original project's
/// transcripts. Legacy controllers without an absolute cwd rely on the ledger.
pub(crate) fn foreign_team_session(
    store: &crate::SessionStore,
    workspace: &Path,
    session_id: &str,
) -> bool {
    !session_id.is_empty()
        && store
            .session_cwd(session_id)
            .ok()
            .flatten()
            .is_some_and(|cwd| foreign_workspace(workspace, &cwd))
}

pub struct TeamStore {
    root: PathBuf,
    workspace: PathBuf,
    transaction: Mutex<()>,
    active_runs: Mutex<HashMap<String, ActiveTeam>>,
    live_outputs: Mutex<HashMap<(String, String), String>>,
    /// Disposable lookup cache. None is a known ordinary chat; a team ID
    /// locates its ledger. Team.agents remains the only role registry.
    session_ownership: Mutex<HashMap<String, Option<String>>>,
    runtime: Mutex<Weak<Runtime>>,
}

impl TeamStore {
    pub fn open(root: PathBuf, workspace: PathBuf) -> Result<Self> {
        Self::from_directory(root, workspace, true)
    }

    pub(crate) fn from_directory(root: PathBuf, workspace: PathBuf, create: bool) -> Result<Self> {
        if create {
            fs::create_dir_all(&root)?;
        }
        Ok(Self {
            root,
            workspace: workspace.canonicalize()?,
            transaction: Mutex::new(()),
            active_runs: Mutex::new(HashMap::new()),
            live_outputs: Mutex::new(HashMap::new()),
            session_ownership: Mutex::new(HashMap::new()),
            runtime: Mutex::new(Weak::new()),
        })
    }
    fn directory(&self, id: &str) -> Result<PathBuf> {
        Uuid::parse_str(id).context("invalid team id")?;
        Ok(self.root.join(id))
    }
    /// Read the committed, workspace-checked ledger without recovering a run.
    pub(crate) fn read(&self, id: &str) -> Result<Team> {
        let mut team: Team =
            serde_json::from_slice(&fs::read(self.directory(id)?.join("team.json"))?)?;
        ensure!(team.id == id, "mismatched team id");
        if team.status == "archived" {
            team.archived = true;
            team.status = "idle".into();
        }
        // Validate before recovery can interrupt tasks, migrate identities or
        // hand a controller a transcript from a different workspace.
        if let Some(runtime) = self.runtime.lock().upgrade() {
            self.ensure_workspace(&runtime, &team)?;
        }
        Ok(team)
    }
    pub(crate) fn project_ledger(&self, id: &str) -> Result<Option<Team>> {
        match self.read(id) {
            Ok(team) => Ok(Some(team)),
            Err(err) if err.is::<ForeignTeam>() => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub(crate) fn refresh_notes(
        &self,
        team: &str,
        agent: &str,
    ) -> Vec<crate::project_memory::ReferenceKey> {
        self.active_runs
            .lock()
            .get_mut(team)
            .and_then(|active| active.refresh_notes.remove(agent))
            .unwrap_or_default()
    }

    fn ensure_workspace(&self, runtime: &Runtime, team: &Team) -> Result<()> {
        let foreign = |sid: &str| foreign_team_session(&runtime.sessions, &self.workspace, sid);
        if team.admin.as_ref().is_some_and(|a| foreign(&a.session_id))
            || team.agents.iter().any(|agent| {
                foreign(&agent.session_id)
                    || agent
                        .task_id
                        .as_deref()
                        .and_then(|id| runtime.tasks.task(id))
                        .and_then(|t| t.owner)
                        .is_some_and(|owner| foreign_workspace(&self.workspace, &owner.workspace))
            })
        {
            return Err(ForeignTeam.into());
        }
        Ok(())
    }
    fn state_lock(&self, id: &str) -> Result<File> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.directory(id)?.join("state.lock"))?;
        file.lock_exclusive()?;
        Ok(file)
    }
    pub(crate) fn artifact_names(team: &Team) -> Vec<String> {
        let mut names = team
            .files
            .iter()
            .map(|f| f.replace('\\', "/").to_lowercase())
            .collect::<Vec<_>>();
        names.sort();
        names.dedup();
        names
    }
    fn artifact_leases(&self, team: &Team) -> Result<Vec<File>> {
        let directory = self.root.join("file-leases");
        fs::create_dir_all(&directory)?;
        let mut leases = vec![];
        for name in Self::artifact_names(team) {
            let hash = format!("{:x}", Sha256::digest(name.as_bytes()));
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(directory.join(hash))?;
            file.try_lock_exclusive().with_context(|| {
                format!("Another workflow is using {name}; wait for it to finish")
            })?;
            leases.push(file);
        }
        Ok(leases)
    }
    fn save(&self, team: &Team) -> Result<()> {
        let dir = self.directory(&team.id)?;
        fs::create_dir_all(&dir)
            .with_context(|| format!("create team directory {}", dir.display()))?;
        let target = dir.join("team.json");
        let temp = dir.join(format!("{}.tmp", new_id()));
        let bytes = serde_json::to_vec_pretty(team)?;
        let result = fs::write(&temp, bytes)
            .map_err(|e| {
                let message = format!("stage team state {}: {e}", temp.display());
                anyhow::Error::new(e).context(message)
            })
            .and_then(|()| {
                replace_team_state(&temp, &target).map_err(|e| {
                    let message = format!("replace team state {}: {e}", target.display());
                    anyhow::Error::new(e).context(message)
                })
            });
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
    pub(crate) fn run_lock(&self, id: &str) -> Result<File> {
        let file = self.open_run_lock(id)?;
        file.try_lock_exclusive()
            .context("team is already running in another process")?;
        Ok(file)
    }
    fn open_run_lock(&self, id: &str) -> Result<File> {
        Ok(OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.directory(id)?.join("run.lock"))?)
    }
    /// A CLI observer may see a terminal state before the owner has finished
    /// persisting the review job and released the controller lease.
    pub async fn wait_for_controller(&self, id: &str) -> Result<()> {
        let file = self.open_run_lock(id)?;
        tokio::task::spawn_blocking(move || fs2::FileExt::lock_shared(&file)).await??;
        Ok(())
    }
    /// Read-only observers must not interrupt orphaned tasks, create leases
    /// or migrate teams while reporting historical selection decisions.
    pub fn inspection(&self, runtime: &Runtime, id: &str) -> Result<Team> {
        ensure!(
            std::ptr::eq(self, Arc::as_ref(&runtime.teams)),
            "当前项目已切换，请在原项目查看团队"
        );
        let team = self.read(id)?;
        self.ensure_workspace(runtime, &team)?;
        Ok(team)
    }

    pub fn get(&self, id: &str) -> Result<Team> {
        let _guard = self.transaction.lock();
        let _state = self.state_lock(id)?;
        let mut team = self.read(id)?;
        if matches!(team.status.as_str(), "running" | "cancelling" | "planning")
            && !self.active_runs.lock().contains_key(id)
        {
            if let Ok(_lease) = self.run_lock(id) {
                let runtime = self.runtime.lock().upgrade();
                if let Some(runtime) = &runtime {
                    let tasks = &runtime.tasks;
                    for agent in &mut team.agents {
                        if let Some(task) = agent.task_id.as_deref().and_then(|id| tasks.task(id)) {
                            if task.owner.as_ref().is_some_and(|owner| {
                                owner.team_id == team.id
                                    && owner.agent_id == agent.id
                                    && Some(&owner.subagent_id) == agent.subagent_id.as_ref()
                            }) {
                                let question = mcp_question(runtime, &agent.session_id, &task)?;
                                if let Some(question) = question {
                                    agent.status = "waiting_input".into();
                                    append_question(&mut agent.output, &question);
                                } else {
                                    tasks.interrupt_team_task(&task.id)?;
                                }
                            }
                        }
                    }
                }
                let waiting = team.status == "running"
                    && team
                        .agents
                        .iter()
                        .any(|agent| agent.status == "waiting_input")
                    && !team
                        .agents
                        .iter()
                        .any(|agent| matches!(agent.status.as_str(), "failed" | "running"));
                team.status = if waiting { "waiting_input" } else { "failed" }.into();
                recovery::finish(&mut team, true);
                if let Some(budget) = &mut team.usage_budget {
                    budget.interrupted();
                }
                crate::tunnel::close_all(
                    &mut team,
                    "interrupted",
                    "Coordinator stopped; transcript retained for the next explicit dispatch",
                );
                if let Some(admin) = &mut team.admin {
                    if admin.phase == "planning" {
                        admin.phase = "failed".into();
                        admin.error =
                            Some("Controller process stopped; send the message again.".into());
                    }
                }
                for agent in &mut team.agents {
                    if agent.status == "running" {
                        agent.status = "failed".into();
                        agent.error = Some(
                            "Previous process stopped; run again to resume this workspace.".into(),
                        );
                    }
                }
                Self::event(
                    &mut team,
                    None,
                    if waiting {
                        "waiting_input"
                    } else {
                        "interrupted"
                    },
                    "Previous process stopped. Completed outputs and checkpoints were retained.",
                );
                if let Some(runtime) = &runtime {
                    let terminal = team.events.len() - 1;
                    proposal_retention::finish(runtime, &mut team)?;
                    crate::review_intents::stage_team(runtime, &team, &team.events[terminal..])?;
                }
                self.save(&team)?;
                drop(_state);
                drop(_guard);
                if let Some(runtime) = runtime.filter(|_| !waiting) {
                    runtime.review_team_completion(&team);
                }
                return Ok(team);
            }
        }
        for agent in &mut team.agents {
            if agent.status == "running" {
                if let Some(output) = self.live_outputs.lock().get(&(id.into(), agent.id.clone())) {
                    agent.output.clone_from(output);
                }
            }
        }
        Ok(team)
    }

    pub(crate) fn has_terminal_event(
        &self,
        id: &str,
        at: &str,
        kind: &str,
    ) -> Result<Option<bool>> {
        let _guard = self.transaction.lock();
        let _state = self.state_lock(id)?;
        let lease = self.open_run_lock(id)?;
        match lease.try_lock_exclusive() {
            Ok(()) => Ok(Some(
                self.read(id)?
                    .events
                    .iter()
                    .any(|e| e.at == at && e.kind == kind),
            )),
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    pub fn list(&self) -> Result<Vec<Team>> {
        self.list_with_archived(false)
    }
    pub fn list_with_archived(&self, include_archived: bool) -> Result<Vec<Team>> {
        let mut teams = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let id = entry.file_name().to_string_lossy().into_owned();
                if Uuid::parse_str(&id).is_ok() {
                    match self.get(&id) {
                        Ok(team) if team.archived && !include_archived => continue,
                        Ok(team) => teams.push(team),
                        Err(error) if error.is::<ForeignTeam>() => continue,
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        teams.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        Ok(teams)
    }

    pub(crate) fn edit_conversation(
        &self,
        runtime: &Runtime,
        id: &str,
        edit: crate::projects::ConversationEdit,
    ) -> Result<()> {
        use crate::projects::ConversationEdit;
        ensure!(
            self.directory(id)?.symlink_metadata()?.is_dir(),
            "项目中没有这段协作会话"
        );
        // The same lease covers the interval between accepting a turn and
        // recording "planning" or "running" in team.json.
        let _lease = matches!(edit, ConversationEdit::Archive(true))
            .then(|| {
                self.run_lock(id)
                    .context("会话正在执行，请在任务结束后归档")
            })
            .transpose()?;
        self.mutate(id, |team| {
            if self.runtime.lock().upgrade().is_none() {
                self.ensure_workspace(runtime, team)?;
            }
            match edit {
                ConversationEdit::Rename(name) => team.name = name.trim().to_owned(),
                ConversationEdit::Pin(value) => team.pinned = value,
                ConversationEdit::Archive(value) => {
                    ensure!(
                        !value
                            || (!matches!(
                                team.status.as_str(),
                                "planning" | "running" | "cancelling"
                            ) && !self.active_runs.lock().contains_key(id)),
                        "会话正在执行，请在任务结束后归档"
                    );
                    team.archived = value;
                }
            }
            Ok(())
        })?;
        Ok(())
    }
    pub(crate) fn mutate(
        &self,
        id: &str,
        update: impl FnOnce(&mut Team) -> Result<()>,
    ) -> Result<Team> {
        let _guard = self.transaction.lock();
        let _state = self.state_lock(id)?;
        let mut team = self.read(id)?;
        let before = team.events.len();
        update(&mut team)?;
        if let Some(new_events) = team.events.get(before..) {
            if new_events.iter().any(crate::review_intents::is_team_end) {
                if let Some(runtime) = self.runtime.lock().upgrade() {
                    crate::review_intents::stage_team(&runtime, &team, new_events)?;
                }
            }
        }
        self.save(&team)?;
        self.cache_team_sessions(&team);
        Ok(team)
    }
    pub(crate) fn event(team: &mut Team, agent_id: Option<&str>, kind: &str, message: &str) {
        team.events.push(TeamEvent {
            at: now(),
            edition_names: None,
            agent_id: agent_id.map(str::to_owned),
            kind: kind.into(),
            message: message.into(),
        });
    }
    /// Wake the sole coordinator after actionable peer work is durable. A permit
    /// also covers a send between the coordinator's last read and its next wait.
    pub(crate) fn wake_coordinator(&self, id: &str) {
        if let Some(run) = self.active_runs.lock().get(id) {
            run.wakeup.notify_one();
        }
    }

    pub(crate) fn source_book(&self, id: &str) -> Option<Arc<crate::tunnel::sources::Book>> {
        self.active_runs
            .lock()
            .get(id)
            .map(|run| run.sources.clone())
    }
    /// Team.agents is the durable subagent registry. No second conversation or
    /// shadow role store is created. Legacy roles acquire an identity in place.
    fn register_workers(team: &mut Team) {
        let parent = team.admin.as_ref().map(|admin| admin.session_id.as_str());
        for agent in &mut team.agents {
            if Some(agent.session_id.as_str()) == parent {
                continue;
            }
            if agent.subagent_id.is_none() {
                agent.subagent_id = Some(new_id());
            }
        }
    }
    fn task_owner(&self, team: &Team, agent: &TeamAgent) -> Result<TeamTaskOwner> {
        Ok(TeamTaskOwner {
            subagent_id: agent
                .subagent_id
                .clone()
                .context("subagent is not registered")?,
            team_id: team.id.clone(),
            agent_id: agent.id.clone(),
            parent_session_id: team.admin.as_ref().map(|admin| admin.session_id.clone()),
            workspace: self.workspace.to_string_lossy().into_owned(),
        })
    }
    /// Ordinary chat/task entry points must not bypass a team's frozen model,
    /// dependency ordering, artifact leases or cancellation boundaries.
    pub fn owns_session(&self, session_id: &str) -> Result<bool> {
        if let Some(owned) = self.session_ownership.lock().get(session_id) {
            return Ok(owned.is_some());
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let id = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type()?.is_dir() && Uuid::parse_str(&id).is_ok() {
                let Ok(team) = self.read(&id) else { continue };
                if team
                    .agents
                    .iter()
                    .any(|agent| agent.session_id == session_id)
                    || team
                        .admin
                        .as_ref()
                        .is_some_and(|admin| admin.session_id == session_id)
                {
                    self.cache_team_sessions(&team);
                    return Ok(true);
                }
            }
        }
        Ok(self
            .session_ownership
            .lock()
            .entry(session_id.into())
            .or_insert(None)
            .is_some())
    }
    /// Read a committed snapshot only. Unlike get(), this cannot recover a
    /// controller, wake workers or schedule a review during a memory write.
    pub(crate) fn cached_session_team(&self, session_id: &str) -> Option<Team> {
        let id = self.session_ownership.lock().get(session_id)?.clone()?;
        let team = self.read(&id).ok()?;
        (team.agents.iter().any(|a| a.session_id == session_id)
            || team
                .admin
                .as_ref()
                .is_some_and(|a| a.session_id == session_id))
        .then_some(team)
    }
    fn cache_team_sessions(&self, team: &Team) {
        let mut cache = self.session_ownership.lock();
        for agent in &team.agents {
            cache.insert(agent.session_id.clone(), Some(team.id.clone()));
        }
        if let Some(admin) = &team.admin {
            cache.insert(admin.session_id.clone(), Some(team.id.clone()));
        }
    }
    /// Run before the ordinary scheduler starts. Historical task records are
    /// linked by their already-persisted session, without replaying any work.
    pub(crate) fn reconcile_tasks(&self, tasks: &crate::TaskStore) -> Result<()> {
        let mut ids = Vec::new();
        let mut historical: HashMap<String, Vec<TaskRecord>> = HashMap::new();
        for task in tasks.tasks() {
            if let Some(session_id) = &task.session_id {
                historical.entry(session_id.clone()).or_default().push(task);
            }
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let id = entry.file_name().to_string_lossy().into_owned();
            if !entry.file_type()?.is_dir() || Uuid::parse_str(&id).is_err() {
                continue;
            }
            let _guard = self.transaction.lock();
            let _state = self.state_lock(&id)?;
            let mut team = match self.read(&id) {
                Ok(team) => team,
                Err(error) => {
                    tracing::warn!(team_id=%id, %error, "skipping unreadable historical team");
                    continue;
                }
            };
            let before = team
                .agents
                .iter()
                .map(|agent| {
                    (
                        agent.subagent_id.clone(),
                        agent.task_id.clone(),
                        agent.run_id.clone(),
                    )
                })
                .collect::<Vec<_>>();
            Self::register_workers(&mut team);
            let owners: HashMap<_, _> = team
                .agents
                .iter()
                .filter(|agent| agent.subagent_id.is_some())
                .map(|agent| Ok((agent.id.clone(), self.task_owner(&team, agent)?)))
                .collect::<Result<_>>()?;
            for agent in &mut team.agents {
                let Some(owner) = owners.get(&agent.id) else {
                    continue;
                };
                let Some(history) = historical.get(&agent.session_id) else {
                    continue;
                };
                for task in history {
                    if let Some(existing) = &task.owner {
                        ensure!(
                            existing.subagent_id == owner.subagent_id
                                && existing.team_id == owner.team_id
                                && existing.agent_id == owner.agent_id,
                            "task belongs to another subagent"
                        );
                    } else {
                        tasks.update_task(&task.id, |record| record.owner = Some(owner.clone()))?;
                    }
                }
                if let Some(task) = history.iter().max_by(|left, right| {
                    left.updated_at
                        .cmp(&right.updated_at)
                        .then_with(|| left.id.cmp(&right.id))
                }) {
                    if consultation::retained(tasks, &team.events, agent, task) {
                        continue;
                    }
                    agent.task_id = Some(task.id.clone());
                    agent.run_id = tasks.latest_run_for_task(&task.id).map(|run| run.id);
                }
            }
            let changed = team.agents.iter().zip(before).any(|(agent, previous)| {
                (
                    agent.subagent_id.clone(),
                    agent.task_id.clone(),
                    agent.run_id.clone(),
                ) != previous
            });
            if changed {
                self.save(&team)?;
            }
            self.cache_team_sessions(&team);
            ids.push(team.id.clone());
        }
        // Identity migration happens first, so get() can reconcile the real
        // task/run only while it owns the released execution lock.
        for id in ids {
            self.get(&id)?;
        }
        Ok(())
    }
    pub(crate) fn attach_runtime(&self, runtime: &Arc<Runtime>) {
        *self.runtime.lock() = Arc::downgrade(runtime);
    }
    fn prepare_task(
        &self,
        runtime: &Runtime,
        team: &Team,
        agent: &TeamAgent,
        prompt: &str,
    ) -> Result<TaskRecord> {
        let owner = self.task_owner(team, agent)?;
        let session = runtime.sessions.get_or_load(&agent.session_id)?;
        let pending_task = session
            .read()
            .pending_mcp
            .as_ref()
            .map(|c| c.task_id.clone());
        let reusable = pending_task
            .as_deref()
            .or(agent.task_id.as_deref())
            .and_then(|id| runtime.tasks.task(id))
            .filter(|task| {
                task.owner.as_ref() == Some(&owner)
                    && task.session_id.as_deref() == Some(&agent.session_id)
                    && (task.goal.outcome == prompt
                        || pending_task.as_deref() == Some(task.id.as_str()))
                    && matches!(
                        task.state,
                        TaskState::Queued
                            | TaskState::Paused
                            | TaskState::Failed
                            | TaskState::WaitingEvent
                    )
            });
        ensure!(
            pending_task.is_none() || reusable.is_some(),
            "The MCP checkpoint is bound to a different or non-resumable team task"
        );
        let task = if let Some(task) = reusable {
            task
        } else {
            let mut task = TaskRecord::new_with_retry_policy(
                GoalSpec::new(prompt),
                RetryPolicy {
                    max_attempts: runtime.config.agent.retry_max_attempts,
                    backoff_secs: runtime.config.agent.retry_backoff_secs,
                    max_backoff_secs: runtime.config.agent.retry_max_backoff_secs,
                },
            )
            .map_err(anyhow::Error::msg)?;
            task.session_id = Some(agent.session_id.clone());
            task.parent_task_id = owner
                .parent_session_id
                .as_deref()
                .and_then(|id| runtime.tasks.task_for_session(id))
                .map(|parent| parent.id);
            task.owner = Some(owner);
            runtime.tasks.create_task(task)?
        };
        self.mutate(&team.id, |team| {
            let current = team
                .agents
                .iter_mut()
                .find(|candidate| candidate.id == agent.id)
                .context("agent missing")?;
            current.task_id = Some(task.id.clone());
            current.run_id = None;
            Ok(())
        })?;
        Ok(task)
    }
    pub fn create(&self, runtime: &Runtime, spec: TeamSpec) -> Result<Team> {
        self.create_with_budget(runtime, spec, None)
    }

    pub fn create_with_budget(
        &self,
        runtime: &Runtime,
        mut spec: TeamSpec,
        limits: Option<budget::Limits>,
    ) -> Result<Team> {
        for agent in &mut spec.agents {
            agent.model_choice = None;
        }
        self.create_inner(runtime, spec, limits)
    }

    /// Call only with a validated local plan, after attaching routing evidence.
    pub fn create_planned(&self, runtime: &Runtime, spec: TeamSpec) -> Result<Team> {
        self.create_inner(runtime, spec, None)
    }

    fn create_inner(
        &self,
        runtime: &Runtime,
        mut spec: TeamSpec,
        limits: Option<budget::Limits>,
    ) -> Result<Team> {
        let usage_budget = limits.map(budget::TeamBudget::new).transpose()?;
        ensure!(!spec.name.trim().is_empty(), "team name is required");
        ensure!(!spec.goal.trim().is_empty(), "goal is required");
        ensure!(
            !spec.agents.is_empty() && spec.agents.len() <= 32,
            "a team needs 1–32 agents"
        );
        validate_graph(&spec.agents)?;
        let kei = crate::kei::load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
        for agent in &mut spec.agents {
            ensure!(!agent.name.trim().is_empty(), "agent name is required");
            kei.profile(&agent.profile_id)?;
            agent.files = self.validate_files(&agent.files)?;
            spec.files.extend(agent.files.clone());
            // Client-provided session ids and execution state are never trusted.
            let session = runtime.sessions.create();
            {
                let mut s = session.write();
                s.name = Some(format!("{} / {}", spec.name, agent.name));
                s.cwd = Some(self.workspace.to_string_lossy().into());
            }
            runtime.sessions.persist_now_result(&session)?;
            agent.session_id = session.read().id.clone();
            agent.subagent_id = None;
            agent.task_id = None;
            agent.run_id = None;
            agent.status = pending();
            agent.output.clear();
            agent.error = None;
        }
        let mut team = Team {
            refresh_checkpoint: None,
            followups: vec![],
            recoveries: vec![],
            id: new_id(),
            name: spec.name,
            pinned: false,
            archived: false,
            goal: spec.goal,
            status: "idle".into(),
            agents: spec.agents,
            files: self.validate_files(&spec.files)?,
            handoffs: vec![],
            messages: vec![],
            checkpoints: vec![],
            events: vec![],
            created_at: now(),
            admin: None,
            execution_budget: None,
            usage_budget,
            dispatch_agent_ids: None,
            tunnels: vec![],
            tunnel_turns: HashMap::new(),
        };
        Self::register_workers(&mut team);
        Self::event(&mut team, None, "created", "Shared workspace created");
        let _guard = self.transaction.lock();
        self.save(&team)?;
        self.cache_team_sessions(&team);
        Ok(team)
    }
    fn validate_files(&self, files: &[String]) -> Result<Vec<String>> {
        ensure!(files.len() <= 128, "at most 128 managed artifact files");
        let mut result = Vec::new();
        for path in files {
            self.artifact_path(path)?;
            let normalized = path.replace('\\', "/");
            let path = Path::new(&normalized)
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if !result
                .iter()
                .any(|p: &String| p.eq_ignore_ascii_case(&path))
            {
                result.push(path);
            }
        }
        Ok(result)
    }
    fn artifact_path(&self, raw: &str) -> Result<PathBuf> {
        ensure!(
            !raw.is_empty() && raw.len() <= 1024 && !raw.contains([':', '\0']),
            "invalid artifact path"
        );
        let normalized = raw.replace('\\', "/");
        let path = Path::new(&normalized);
        ensure!(
            path.components().all(|c| matches!(c, Component::Normal(_))),
            "artifact paths must be workspace-relative without .."
        );
        for part in path.components() {
            let value = part.as_os_str().to_string_lossy().to_lowercase();
            ensure!(
                !value.ends_with(['.', ' '])
                    && !matches!(
                        value.split('.').next(),
                        Some(
                            "con"
                                | "prn"
                                | "aux"
                                | "nul"
                                | "com1"
                                | "com2"
                                | "com3"
                                | "com4"
                                | "lpt1"
                                | "lpt2"
                                | "lpt3"
                        )
                    ),
                "artifact path has an ambiguous platform filename"
            );
            ensure!(
                !matches!(
                    value.as_str(),
                    ".git" | ".aris" | ".dsh-rust" | "target" | "node_modules"
                ) && !value.starts_with(".env")
                    && value != "credentials.env",
                "artifact path includes a private or generated directory"
            );
        }
        let full = self.workspace.join(path);
        let mut check = self.workspace.clone();
        for part in path.components() {
            check.push(part);
            if let Ok(meta) = fs::symlink_metadata(&check) {
                ensure!(
                    !meta.file_type().is_symlink(),
                    "artifact symlinks are not supported"
                );
                ensure!(
                    check.canonicalize()?.starts_with(&self.workspace),
                    "artifact escapes workspace"
                );
            }
        }
        ensure!(!full.is_dir(), "declare individual files, not directories");
        Ok(full)
    }
    fn capture(&self, team: &mut Team, label: &str) -> Result<()> {
        let id = new_id();
        let directory = self.directory(&team.id)?.join("snapshots").join(&id);
        fs::create_dir_all(&directory)?;
        let mut files = vec![];
        for (index, relative) in team.files.iter().enumerate() {
            let path = self.artifact_path(relative)?;
            let exists = path.try_exists()?;
            let size = if exists {
                fs::metadata(&path)?.len()
            } else {
                0
            };

            if exists {
                fs::copy(&path, directory.join(index.to_string()))?;
            }
            files.push(SnapshotFile {
                path: relative.clone(),
                exists,
                size,
            });
        }
        team.checkpoints.push(FileCheckpoint {
            id,
            label: label.into(),
            at: now(),
            files,
        });
        Self::event(team, None, "checkpoint", label);
        Ok(())
    }
    pub fn checkpoint(&self, id: &str, label: &str) -> Result<Team> {
        let _lease = self.run_lock(id)?;
        let _files = self.artifact_leases(&self.read(id)?)?;
        self.mutate(id, |team| {
            ensure!(
                team.status != "running",
                "stop the team before checkpointing"
            );
            self.capture(team, label)
        })
    }
    pub fn restore(&self, id: &str, checkpoint_id: &str) -> Result<Team> {
        Uuid::parse_str(checkpoint_id).context("invalid checkpoint id")?;
        let _lease = self.run_lock(id)?;
        let _files = self.artifact_leases(&self.read(id)?)?;
        self.mutate(id, |team| {
            ensure!(
                team.status != "running",
                "stop the team before restoring files"
            );
            let snapshot = team
                .checkpoints
                .iter()
                .find(|s| s.id == checkpoint_id)
                .cloned()
                .context("checkpoint not found")?;
            let directory = self.directory(id)?.join("snapshots").join(checkpoint_id);
            // Preflight every file before touching the workspace.
            for (index, file) in snapshot.files.iter().enumerate() {
                self.artifact_path(&file.path)?;
                if file.exists {
                    ensure!(
                        fs::metadata(directory.join(index.to_string()))?.len() == file.size,
                        "checkpoint data is incomplete"
                    );
                }
            }
            self.capture(team, "Before restore (undo)")?;
            // Keep the undo checkpoint discoverable even if a later file write
            // fails (for example, a destination is held open by another app).
            self.save(team)?;
            for (index, file) in snapshot.files.iter().enumerate() {
                let path = self.artifact_path(&file.path)?;
                if file.exists {
                    fs::create_dir_all(path.parent().context("artifact parent missing")?)?;
                    let temp = path.with_extension(format!("{}.tmp", new_id()));
                    fs::copy(directory.join(index.to_string()), &temp)?;
                    fs::rename(temp, path)?;
                } else if path.exists() {
                    fs::remove_file(path)?;
                }
            }
            Self::event(
                team,
                None,
                "restored",
                &format!(
                    "Restored {}. Conversation history was retained.",
                    snapshot.label
                ),
            );
            Ok(())
        })
    }
    pub fn cancel(&self, id: &str) -> Result<Team> {
        let team = self.mutate(id, |team| {
            ensure!(
                matches!(team.status.as_str(), "running" | "planning"),
                "team is not running"
            );
            team.status = "cancelling".into();
            Self::event(
                team,
                None,
                "cancelling",
                "Cancellation requested; waiting for active tools to stop",
            );
            Ok(())
        })?;
        if let Some(run) = self.active_runs.lock().get(id) {
            for handle in run.handles.values() {
                handle.cancel();
            }
        }
        Ok(team)
    }
    pub fn handoff(&self, id: &str, from: &str, to: &str, instruction: &str) -> Result<Team> {
        let _lease = self.run_lock(id)?;
        self.mutate(id, |team| {
            ensure!(
                !matches!(team.status.as_str(), "running" | "cancelling"),
                "wait for the team to stop before handoff"
            );
            ensure!(from != to, "invalid handoff");
            budget::before_run(team)?;
            let source = team
                .agents
                .iter()
                .find(|a| a.id == from)
                .context("source agent not found")?;
            ensure!(
                source.status == "completed",
                "source agent has no completed handoff"
            );
            let summary = source.output.clone();
            let target = team
                .agents
                .iter_mut()
                .find(|a| a.id == to)
                .context("target agent not found")?;
            target.status = pending();
            target.error = None;
            // Downstream outputs were based on the old result and must be rebuilt.
            let mut invalidated = HashSet::from([to.to_owned()]);
            loop {
                let before = invalidated.len();
                for agent in &mut team.agents {
                    if agent.depends_on.iter().any(|d| invalidated.contains(d)) {
                        invalidated.insert(agent.id.clone());
                        agent.status = pending();
                        agent.error = None;
                    }
                }
                if before == invalidated.len() {
                    break;
                }
            }
            team.handoffs.push(Handoff {
                id: new_id(),
                from: from.into(),
                to: to.into(),
                instruction: instruction.into(),
                summary,
                at: now(),
            });
            team.status = "idle".into();
            Self::event(
                team,
                Some(to),
                "handoff",
                &format!("{from} → {to}: {instruction}"),
            );
            Ok(())
        })
    }
    /// Continue a team conversation, or one agent and its dependent subflows.
    /// Durable sessions remain intact so each agent can see its earlier work.
    pub fn message(&self, id: &str, agent_id: Option<&str>, text: &str) -> Result<Team> {
        self.submit_message(id, agent_id, text, true)
    }
    pub fn chat_message(&self, id: &str, agent_id: Option<&str>, text: &str) -> Result<Team> {
        self.submit_message(id, agent_id, text, false)
    }
    pub async fn submit_followup(
        &self,
        id: &str,
        agent_id: Option<&str>,
        text: &str,
        cascade: bool,
    ) -> Result<Team> {
        loop {
            match self.submit_message(id, agent_id, text, cascade) {
                Err(error) if error.is::<FinalizingTeam>() => self.wait_for_controller(id).await?,
                result => return result,
            }
        }
    }
    pub fn set_model(
        &self,
        runtime: &Runtime,
        id: &str,
        agent_id: &str,
        profile_id: &str,
    ) -> Result<Team> {
        let config = crate::kei::load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
        let profile = config.profile(profile_id)?;
        profile.resolve(&config, &runtime.llm.config(), &runtime.outer_home)?;
        let _lease = self.run_lock(id)?;
        self.mutate(id, |team| {
            ensure!(
                !matches!(team.status.as_str(), "running" | "cancelling"),
                "stop the current run before switching models"
            );
            let agent = team
                .agents
                .iter_mut()
                .find(|agent| agent.id == agent_id)
                .context("agent not found")?;
            recovery::bind(agent, &profile)?;
            Self::event(team, Some(agent_id), "model_changed", &profile.id);
            Ok(())
        })
    }
    /// Reserve the same cross-process lease used by execution before any model
    /// request. Other controller requests and structural mutations cannot race it.
    pub fn admin_lease(&self, id: &str) -> Result<File> {
        self.get(id)?;
        self.run_lock(id)
    }
    pub fn reserve_admin(&self, id: &str, admin: TeamAdmin, lease: File) -> Result<(Team, File)> {
        let team = self.mutate(id, |team| {
            ensure!(!team.archived, "请先恢复已归档的会话");
            budget::before_run(team)?;
            ensure!(
                !matches!(team.status.as_str(), "running" | "cancelling" | "planning"),
                "Wait for the current team operation before asking the admin"
            );
            ensure!(
                !team.messages.iter().any(|m| m.queued),
                "Run or resolve queued team messages first"
            );
            if let Some(controller) = team
                .agents
                .iter_mut()
                .find(|a| a.session_id == admin.session_id)
            {
                controller.profile_id.clone_from(&admin.profile_id);
                controller.subagent_id = None;
                controller.task_id = None;
                controller.run_id = None;
            }
            team.admin = Some(admin);
            team.status = "planning".into();
            Self::event(
                team,
                None,
                "admin_started",
                "Admin is answering or planning this message",
            );
            Ok(())
        })?;
        Ok((team, lease))
    }

    /// Record one discarded plan, without saving its instructions or giving
    /// its proposed workers any identity. The caller holds the planning lease.
    pub fn record_admin_replan(&self, id: &str, request_id: &str, reason: &str) -> Result<()> {
        self.mutate(id, |team| {
            ensure!(
                team.status == "planning"
                    && team
                        .admin
                        .as_ref()
                        .is_some_and(|a| a.request_id == request_id && a.phase == "planning"),
                "Admin request cancelled"
            );
            Self::event(team, None, "admin_replanned", reason);
            Ok(())
        })?;
        Ok(())
    }

    /// Called only by the controller that owns the run lease. Existing roles,
    /// profiles, dependencies and sessions are never rewritten by a model plan.
    pub fn finish_admin(
        &self,
        runtime: &Runtime,
        id: &str,
        request_id: &str,
        response: &str,
        additions: Vec<TeamAgent>,
        assignments: Vec<AdminAssignment>,
    ) -> Result<Team> {
        self.finish_admin_checked(
            runtime,
            id,
            request_id,
            response,
            additions,
            assignments,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_admin_checked(
        &self,
        runtime: &Runtime,
        id: &str,
        request_id: &str,
        response: &str,
        additions: Vec<TeamAgent>,
        assignments: Vec<AdminAssignment>,
        prior: Option<(&continuation::Continuation, &str)>,
    ) -> Result<Team> {
        self.finish_admin_dispatch(
            runtime,
            id,
            request_id,
            response,
            additions,
            assignments,
            prior,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_admin_dispatch(
        &self,
        runtime: &Runtime,
        id: &str,
        request_id: &str,
        response: &str,
        additions: Vec<TeamAgent>,
        assignments: Vec<AdminAssignment>,
        prior: Option<(&continuation::Continuation, &str)>,
        task: Option<&crate::model_evidence::WorkflowTask>,
    ) -> Result<Team> {
        self.finish_admin_scoped(runtime, id, request_id, response, additions, assignments, prior, task, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_admin_scoped(
        &self,
        runtime: &Runtime,
        id: &str,
        request_id: &str,
        response: &str,
        mut additions: Vec<TeamAgent>,
        assignments: Vec<AdminAssignment>,
        prior: Option<(&continuation::Continuation, &str)>,
        task: Option<&crate::model_evidence::WorkflowTask>,
        branch_schedule: bool,
    ) -> Result<Team> {
        // A direct answer may have spent the last request. Check only
        // decisions that would create or wake workers, outside the team lock.
        if !assignments.is_empty() {
            let project = runtime.project_budget()?;
            project.ensure_available()?;
            ensure!(
                project
                    .effective(None)
                    .and_then(|b| b.remaining_requests())
                    .is_none_or(|left| assignments.len() as u64 <= left),
                "项目剩余请求数不足以启动全部指派角色，请调整项目预算"
            );
        }
        self.mutate(id, |team| {
            ensure!(
                team.status == "planning",
                "Admin was cancelled before applying its result"
            );
            let admin = team.admin.as_ref().context("admin session missing")?;
            ensure!(
                admin.request_id == request_id && admin.phase == "planning",
                "Stale admin result"
            );
            let admin_session = admin.session_id.clone();
            let scientific_workflow = admin.scientific_workflow;
            if !assignments.is_empty() {
                budget::before_request(team)?;
                ensure!(
                    team.usage_budget
                        .as_ref()
                        .and_then(|b| b.remaining_requests())
                        .is_none_or(|left| assignments.len() as u64 <= left),
                    "剩余请求数不足以启动全部指派角色，请调整任务预算"
                );
            }
            ensure!(
                additions.len() <= admin_worker_capacity(team),
                "Admin may add only enough roles to reach {ADMIN_WORKER_LIMIT} workers"
            );
            ensure!(
                assignments.len() <= ADMIN_WORKER_LIMIT,
                "Admin may assign at most {ADMIN_WORKER_LIMIT} workers per dispatch"
            );
            ensure!(
                team.agents.len() + additions.len() <= 32,
                "Team role limit exceeded"
            );
            let mut combined = team.agents.clone();
            combined.extend(additions.clone());
            validate_graph(&combined)?;
            let mut selected = HashSet::new();
            for assignment in &assignments {
                ensure!(
                    selected.insert(assignment.agent_id.clone()),
                    "duplicate admin assignment"
                );
                ensure!(
                    !assignment.instruction.trim().is_empty(),
                    "invalid admin assignment instructions"
                );
                let agent = combined
                    .iter()
                    .find(|a| a.id == assignment.agent_id)
                    .context("admin selected an unknown role")?;
                ensure!(
                    agent.session_id != admin_session,
                    "Admin cannot recursively delegate to itself"
                );
            }
            for agent in &combined {
                if selected.contains(&agent.id) {
                    for dep in &agent.depends_on {
                        ensure!(
                            selected.contains(dep)
                                || combined
                                    .iter()
                                    .any(|a| &a.id == dep && a.status == "completed"),
                            "A selected role depends on an unfinished role outside this dispatch"
                        );
                    }
                }
            }
            // Only verify a saved proposal against the same receipt versions
            // used to make it. Admin billing and control events are unrelated.
            if !assignments.is_empty()
                && (prior.is_some() || admin_workers(team).any(|a| a.status == "completed"))
            {
                let latest = continuation::inspect(runtime, team)?;
                ensure!(
                    prior.is_none_or(|(expected, _)| expected.unchanged(&latest)),
                    "保存分工前，原交付又发生了变化，请在本会话继续。"
                );
                latest.check(team, &additions, &assignments)?;
            }
            let kei = crate::kei::load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
            let mut files = team.files.clone();
            for agent in &mut additions {
                ensure!(
                    selected.contains(&agent.id),
                    "New roles must have an assignment"
                );
                ensure!(
                    !agent.name.trim().is_empty() && !agent.role.trim().is_empty(),
                    "Invalid new role"
                );
                kei.profile(&agent.profile_id)?.resolve(
                    &kei,
                    &runtime.llm.config(),
                    &runtime.outer_home,
                )?;
                agent.files = self.validate_files(&agent.files)?;
                files.extend(agent.files.clone());
            }
            let files = self.validate_files(&files)?;
            for agent in &mut additions {
                let session = runtime.sessions.create();
                {
                    let mut s = session.write();
                    s.name = Some(format!("{} / {}", team.name, agent.name));
                    s.cwd = Some(self.workspace.to_string_lossy().into());
                }
                runtime.sessions.persist_now_result(&session)?;
                agent.session_id = session.read().id.clone();
                agent.subagent_id = None;
                agent.task_id = None;
                agent.run_id = None;
                agent.status = pending();
                agent.output.clear();
                agent.error = None;
            }
            team.files = files;
            for agent in &additions {
                Self::event(team, Some(&agent.id), "subagent_created", &agent.name);
            }
            team.agents.extend(additions);
            Self::register_workers(team);
            if let Some((previous, turn)) = prior {
                followup::record(team, previous, turn, &selected, &kei)?;
            }
            for agent in &mut team.agents {
                if agent.session_id == admin_session {
                    agent.status = "completed".into();
                    agent.output = response.into();
                    agent.error = None;
                } else if selected.contains(&agent.id) {
                    agent.status = pending();
                    agent.output.clear();
                    agent.error = None;
                }
            }
            for assignment in assignments {
                let message_id = new_id();
                if branch_schedule {
                    Self::event(team, Some(&assignment.agent_id), "branch_schedule", &message_id);
                }
                team.messages.push(TeamMessage {
                    id: message_id,
                    agent_id: Some(assignment.agent_id),
                    text: assignment.instruction,
                    source: Some("admin".into()),
                    workflow_task: task.cloned(),
                    scientific_workflow,
                    at: now(),
                    queued: false,
                    cascade: false,
                });
            }
            let delegated = !selected.is_empty();
            let compiling_delivery = selected.len() > 1
                && team.agents.iter().any(|a| {
                    selected.contains(&a.id)
                        && a.delivery == Some(crate::synthesis::DeliveryKind::Final)
                });
            team.dispatch_agent_ids = None;
            team.execution_budget = delegated.then(|| {
                TeamExecutionBudget::dispatch(
                    runtime,
                    selected.into_iter().collect(),
                    compiling_delivery,
                )
            });
            let admin = team.admin.as_mut().unwrap();
            admin.phase = if delegated { "delegated" } else { "answered" }.into();
            admin.response = response.into();
            admin.error = None;
            team.status = if delegated {
                "planning"
            } else if team.agents.iter().any(|a| a.status != "completed") {
                "idle"
            } else {
                "completed"
            }
            .into();
            Self::event(
                team,
                None,
                if delegated {
                    "admin_delegated"
                } else {
                    "admin_answered"
                },
                response,
            );
            Ok(())
        })
    }

    pub fn fail_admin(&self, id: &str, request_id: &str, error: &str) -> Result<Team> {
        self.mutate(id, |team| {
            let cancelled = team.status == "cancelling";
            let admin = team.admin.as_mut().context("admin session missing")?;
            ensure!(admin.request_id == request_id, "Stale admin result");
            admin.phase = if cancelled { "cancelled" } else { "failed" }.into();
            admin.error = Some(error.into());
            team.status = if cancelled { "cancelled" } else { "failed" }.into();
            Self::event(team, None, "admin_stopped", error);
            Ok(())
        })
    }

    fn submit_message(
        &self,
        id: &str,
        agent_id: Option<&str>,
        text: &str,
        cascade: bool,
    ) -> Result<Team> {
        ensure!(!text.trim().is_empty(), "message is required");
        ensure!(
            text.trim_start().lines().next() != Some("【备选方案 · 请原作者处理审阅意见】"),
            "请从备选方案的审阅记录转交，保留原交付。"
        );
        self.mutate(id, |team| {
            ensure!(!team.archived, "请先恢复已归档的会话");
            ensure!(
                !proposal_retention::is_active(team),
                "原作者正在处理审阅意见，请在本轮结束后继续。"
            );
            budget::before_request(team)?;
            ensure!(team.status != "planning" && !(team.status == "cancelling" && team.admin.as_ref().is_some_and(|a| a.phase == "planning")),
                "Wait for the admin to finish planning, or cancel it first");
            // A controller can already own the lease while preparing its
            // persisted planning state. Do not accept a message in that gap.
            let _idle_lease = if !matches!(team.status.as_str(), "running" | "cancelling") {
                match self.run_lock(id) {
                    Err(error) if matches!(team.status.as_str(), "completed" | "failed" | "cancelled" | "waiting_input")
                        && error.downcast_ref::<std::io::Error>().is_some_and(|e|
                            e.raw_os_error() == fs2::lock_contended_error().raw_os_error()) => {
                        // No message has been appended. The caller can wait outside
                        // the state transaction for the previous owner to release its lease.
                        return Err(error.context(FinalizingTeam));
                    }
                    result => Some(result?),
                }
            } else { None };
            // A direct user instruction starts its own ordinary, explicit run.
            if !matches!(team.status.as_str(), "running" | "cancelling") {
                team.execution_budget = None;
            }
            if let Some(target) = agent_id {
                ensure!(
                    team.agents.iter().any(|a| a.id == target),
                    "agent not found"
                );
            }
            let queued = matches!(team.status.as_str(), "running" | "cancelling");
            if queued {
                if let Some(budget) = &team.execution_budget {
                    ensure!(agent_id.is_some_and(|id| budget.agent_ids.iter().any(|selected| selected == id)) && !cascade,
                        "This admin run has a fixed role budget; wait or cancel before dispatching other roles");
                }
            }
            team.messages.push(TeamMessage {
                id: new_id(),
                agent_id: agent_id.map(str::to_owned),
                text: text.trim().into(),
                source: Some("user".into()),
                workflow_task: None,
                scientific_workflow: false,
                at: now(),
                queued: true,
                cascade,
            });
            Self::event(
                team,
                agent_id,
                if queued {
                    "message_queued"
                } else {
                    "user_message"
                },
                text.trim(),
            );
            if !queued {
                apply_queued_messages(team);
                team.status = "idle".into();
            }
            Ok(())
        })
    }
    pub fn start(self: &Arc<Self>, runtime: Arc<Runtime>, id: &str) -> Result<Team> {
        // Recover a stale process before taking the lease ourselves.
        self.get(id)?;
        let lease = self.run_lock(id)?;
        self.start_reserved(runtime, id, lease)
    }
    pub fn start_all(self: &Arc<Self>, runtime: Arc<Runtime>, id: &str) -> Result<Team> {
        self.get(id)?;
        runtime.project_budget()?.ensure_available()?;
        let lease = self.run_lock(id)?;
        self.mutate(id, |team| {
            budget::before_run(team)?;
            team.dispatch_agent_ids = None;
            Ok(())
        })?;
        self.start_reserved(runtime, id, lease)
    }
    pub fn delivery_impact(
        &self,
        runtime: &Runtime,
        id: &str,
    ) -> Result<crate::synthesis::impact::Impact> {
        let team = self.read(id)?;
        self.ensure_workspace(runtime, &team)?;
        crate::synthesis::impact::preview(runtime, &team)
    }

    pub fn refresh_affected(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        revision: &str,
    ) -> Result<Team> {
        self.start_refresh(runtime, id, revision, None, None)
    }

    /// Observe this exact controller, even if a new turn starts immediately
    /// after it finishes. The receiver is signalled after releasing all leases.
    pub(crate) fn refresh_tracked(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        revision: &str,
        ticket: Option<checkpoint::Ticket<'_>>,
    ) -> Result<(Team, tokio::sync::oneshot::Receiver<RefreshOutcome>)> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let team = self.start_refresh(runtime, id, revision, ticket, Some(tx))?;
        Ok((team, rx))
    }

    fn start_refresh(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        revision: &str,
        ticket: Option<checkpoint::Ticket<'_>>,
        done: Option<tokio::sync::oneshot::Sender<RefreshOutcome>>,
    ) -> Result<Team> {
        ensure!(
            revision.len() == 64 && revision.bytes().all(|b| b.is_ascii_hexdigit()),
            "请重新检查交付变化"
        );
        self.ensure_workspace(&runtime, &self.read(id)?)?;
        let lease = self.run_lock(id)?;
        self.start_with_preview(
            runtime,
            id,
            lease.into(),
            Preparation::Refresh(revision, ticket),
            done,
            None,
        )
    }

    fn stage_refresh(
        runtime: &Runtime,
        team: &mut Team,
        revision: &str,
        ticket: Option<checkpoint::Ticket<'_>>,
    ) -> Result<Vec<crate::synthesis::impact::Lane>> {
        let (preview, retry) = match ticket {
            Some(ticket) => checkpoint::preview(runtime, team, ticket)?,
            None => (crate::synthesis::impact::preview(runtime, team)?, false),
        };
        ensure!(
            preview.revision == revision,
            "交付或任务状态已变化，请重新检查后再更新"
        );
        if let Some(message) = preview.blocked {
            bail!("{message}");
        }
        let ids: Vec<_> = preview.waves.into_iter().flatten().collect();
        ensure!(!ids.is_empty(), "当前没有可自动更新的角色");
        if retry {
            team.status = "failed".into();
        } else {
            team.refresh_checkpoint = ticket
                .map(|t| checkpoint::capture(team, &ids, t))
                .transpose()?;
        }
        let mut publication = false;
        for agent in &mut team.agents {
            if ids.contains(&agent.id) {
                ensure!(
                    retry == (agent.status != "completed"),
                    "角色状态已变化，请重新核对"
                );
                publication |= agent.delivery == Some(crate::synthesis::DeliveryKind::Final);
                agent.status = pending();
            }
        }
        team.execution_budget = Some(TeamExecutionBudget::dispatch(
            runtime,
            ids.clone(),
            publication,
        ));
        team.dispatch_agent_ids = Some(ids);
        Ok(preview
            .lanes
            .into_iter()
            .filter(|lane| lane.status == "affected")
            .collect())
    }

    pub fn answer_proposal(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        request: &ProposalFollowup,
    ) -> Result<Team> {
        let id = &request.team_id;
        self.inspection(&runtime, id)?;
        let lease = self.run_lock(id)?;
        self.start_with_preview(
            runtime,
            id,
            lease.into(),
            Preparation::Proposal(request),
            None,
            None,
        )
    }

    /// Transfers the controller lease directly into execution with no unlock gap.
    pub fn start_reserved(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        lease: impl Into<Arc<File>>,
    ) -> Result<Team> {
        self.start_with_preview(runtime, id, lease.into(), Preparation::Ordinary, None, None)
    }
    pub fn start_admin_reserved(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        lease: Arc<File>,
        prior: Option<&continuation::Continuation>,
    ) -> Result<Team> {
        self.start_with_preview(runtime, id, lease, Preparation::Ordinary, None, prior)
    }
    fn start_with_preview(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        lease: Arc<File>,
        preparation: Preparation<'_>,
        done: Option<tokio::sync::oneshot::Sender<RefreshOutcome>>,
        prior: Option<&continuation::Continuation>,
    ) -> Result<Team> {
        let (revision, repair, edition, fixes, proposal) = match preparation {
            Preparation::Ordinary => (None, None, None, None, None),
            Preparation::Refresh(revision, ticket) => {
                (Some((revision, ticket)), None, None, None, None)
            }
            Preparation::Recover(request) => (None, Some(request), None, None, None),
            Preparation::Edition(request) => (None, None, Some(request), None, None),
            Preparation::ReviewFixes(batch) => (None, None, None, Some(batch), None),
            Preparation::Proposal(request) => (None, None, None, None, Some(request)),
        };
        let author_request = edition.is_some() || fixes.is_some() || proposal.is_some();
        let mut team = if revision.is_some() || repair.is_some() || author_request {
            self.read(id)?
        } else {
            self.get(id)?
        };
        ensure!(!team.archived, "请先恢复已归档的会话");
        budget::before_run(&team)?;
        runtime.project_budget()?.ensure_available()?;
        let file_leases = self.artifact_leases(&team)?;
        let leased_files = author_request.then(|| Self::artifact_names(&team));
        let stage_authors = |team: &mut Team| -> Result<Option<File>> {
            if let Some(request) = edition {
                request.stage(&runtime, team)?;
            }
            if let Some(batch) = fixes {
                batch.stage(&runtime, team)?;
            }
            if let Some(request) = proposal {
                proposal_retention::begin(team, &request.agent_id)?;
                return request.stage(&runtime, team).map(Some);
            }
            Ok(None)
        };
        drop(stage_authors(&mut team)?);
        if let Some((expected, ticket)) = revision {
            Self::stage_refresh(&runtime, &mut team, expected, ticket)?;
        }
        let scheduling = crate::reviewer_policy::for_execution(&runtime);
        let kei = crate::kei::load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
        if let Some(request) = repair {
            self.ensure_workspace(&runtime, &team)?;
            request.stage(&runtime, &mut team, &kei)?;
        }
        // Validate all connections before marking any stage running.
        ensure!(
            !matches!(team.status.as_str(), "running" | "cancelling")
                && (team.status != "planning"
                    || team.admin.as_ref().is_some_and(|a| a.phase == "delegated")),
            "team is already running"
        );
        let proposal_route = proposal
            .map(|request| proposal_followup::Route::prepare(&runtime, &team, request, &kei))
            .transpose()?;
        for agent in &team.agents {
            if !selected_for_run(&team, agent)
                || (repair.is_some() && agent.status == "completed")
                || proposal.is_some_and(|request| request.agent_id == agent.id)
            {
                continue;
            }
            kei.profile(&agent.profile_id)?.resolve(
                &kei,
                &runtime.llm.config(),
                &runtime.outer_home,
            )?;
        }
        let mut active = ActiveTeam {
            refresh_turns: done.as_ref().map(|_| Arc::default()),
            proposal_route,
            ..ActiveTeam::default()
        };
        // During the second check keep the note locked through the durable
        // team write, so a merge or edit cannot overtake the dispatch.
        let mut note_guard = None;
        let team = self.mutate(id, |team| {
            // A model check is deliberately outside the state transaction.
            // Recompute under both leases before saving any pending state.
            let interrupted = matches!(team.status.as_str(), "running" | "cancelling");
            if author_request {
                ensure!(
                    leased_files.as_ref() == Some(&Self::artifact_names(team)),
                    "交付文件清单已变化，请重新核对修订范围。"
                );
                budget::before_run(team)?;
                note_guard = stage_authors(team)?;
            }
            let recovery = if let Some(request) = repair {
                let run = recovery::Run::snapshot(team);
                request.stage(&runtime, team, &kei)?;
                Some(run)
            } else {
                None
            };
            let refresh = revision
                .map(|(expected, ticket)| Self::stage_refresh(&runtime, team, expected, ticket))
                .transpose()?;
            if let Some(prior) = prior {
                active.refresh_notes = prior.notes(team);
                active.followup = followup::ActiveRun::bind(team);
            }
            if refresh.is_none() {
                team.refresh_checkpoint = None;
            }
            if interrupted && refresh.is_some() {
                checkpoint::close_interrupted(&runtime, team)?;
            }
            Self::register_workers(team);
            team.tunnel_turns.clear();
            apply_queued_messages(team);
            ensure!(
                team.agents
                    .iter()
                    .any(|a| selected_for_run(team, a) && a.status != "completed"),
                "all agents completed; send a message to continue"
            );
            self.capture(team, "Before run")?;
            let consulting = consultation::pending(team).map(|a| a.id.clone());
            if let Some(request) = proposal {
                ensure!(
                    consulting.as_ref() == Some(&request.agent_id),
                    "原作者会话已变化。"
                );
                active.proposal_route.as_mut().context("缺少本次转交的模型档案")?.bind(team)?;
            }
            let selected: HashSet<_> = team
                .agents
                .iter()
                .filter(|agent| selected_for_run(team, agent))
                .map(|agent| agent.id.clone())
                .collect();
            for agent in &mut team.agents {
                if !matches!(agent.status.as_str(), "completed" | "waiting_input")
                    && selected.contains(&agent.id)
                {
                    agent.status = pending();
                    agent.error = None;
                    if consulting.as_ref() != Some(&agent.id) {
                        agent.output.clear();
                    }
                }
            }
            team.status = "running".into();
            Self::event(
                team,
                None,
                "started",
                "Executing independent agents in dependency order",
            );
            if let Some(run) = recovery {
                run.begin(team)?;
            }
            if let Some(lanes) = refresh {
                for lane in lanes {
                    let mut keys = Vec::new();
                    for key in lane.reasons.iter().filter_map(|r| r.target.as_ref()) {
                        if !keys.contains(key) {
                            keys.push(key.clone());
                        }
                    }
                    if !keys.is_empty() {
                        active.refresh_notes.insert(lane.agent_id.clone(), keys);
                    }
                    Self::event(
                        team,
                        Some(&lane.agent_id),
                        "dependency_refresh",
                        &lane.instruction(),
                    );
                }
            }
            if scheduling.revision != 0 {
                Self::event(
                    team,
                    None,
                    "scheduler_policy",
                    &serde_json::to_string(&scheduling)?,
                );
            }
            Ok(())
        })?;
        drop(note_guard);
        let preserve_author = proposal.is_some();
        let wakeup = active.wakeup.clone();
        self.active_runs.lock().insert(id.into(), active);
        let store = self.clone();
        let id = id.to_owned();
        tokio::spawn(async move {
            let mut running = JoinSet::new();
            let result = store
                .drive(
                    runtime.clone(),
                    &id,
                    &wakeup,
                    &mut running,
                    scheduling.policy,
                )
                .await;
            let terminal = match result {
                Ok(team) => Ok(team),
                Err(error) => {
                    // Keep leases until active runners (including ones still opening
                    // their native task) have observed cancellation and stopped.
                    if !running.is_empty() {
                        let _ = store.cancel(&id);
                        while running.join_next().await.is_some() {}
                    }
                    store.mutate(&id, |t| {
                        t.status = "failed".into();
                        recovery::finish(t, false);
                        crate::tunnel::close_all(t, "interrupted", &error.to_string());
                        Self::event(t, None, "error", &error.to_string());
                        if preserve_author {
                            proposal_retention::finish(&runtime, t)?;
                        }
                        Ok(())
                    })
                }
            };
            let status = terminal
                .as_ref()
                .map(|t| t.status.clone())
                .unwrap_or_else(|_| "failed".into());
            match terminal {
                Ok(team) if team.status != "waiting_input" => runtime.review_team_completion(&team),
                Ok(_) => {}
                Err(error) => tracing::warn!(%error, team_id=%id, "could not finalize team"),
            }
            let turns = store
                .active_runs
                .lock()
                .remove(&id)
                .and_then(|active| active.refresh_turns);
            drop(file_leases);
            drop(lease);
            if let Some(done) = done {
                let turns = turns
                    .map(|turns| std::mem::take(&mut *turns.lock()))
                    .unwrap_or_default();
                let _ = done.send(RefreshOutcome { status, turns });
            }
        });
        Ok(team)
    }
    async fn drive(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        wakeup: &Arc<Notify>,
        running: &mut JoinSet<(String, Result<()>)>,
        scheduling: crate::reviewer_policy::SchedulingPolicy,
    ) -> Result<Team> {
        let started = Instant::now();
        let initial = self.read(id)?;
        let preserve_author = proposal_retention::is_active(&initial);
        let mut forecast = dispatch::Forecast::default();
        let mut forecast_mode = None;
        let mut admin_window = initial
            .execution_budget
            .as_ref()
            .filter(|_| initial.admin.is_some())
            .map(|budget| time_window::AdminWindow::new(started, budget.max_runtime_secs));
        let mut publication_deadline = None;
        let mut peer_closeout = None;
        let mut deferred_primaries = HashSet::new();
        let mut runs = 0usize;
        let mut in_flight = HashSet::new();
        let mut meters = HashMap::<String, LaneMeter>::new();
        let mut publication_ran = false;
        let mut final_review = false;
        let mut causes = followup::Scheduled::new(
            self.active_runs
                .lock()
                .get(id)
                .is_some_and(|run| run.followup.is_some()),
        );
        loop {
            // Read progress before either balance. A concurrent settlement
            // can then only defer credit, never spend a stale higher balance.
            let receipts: HashMap<_, _> = meters
                .iter()
                .map(|(id, m)| (id.clone(), m.snapshot()))
                .collect();
            let mut team = self.mutate(id, |t| {
                if t.status != "cancelling" {
                    if running.is_empty() {
                        causes.supersede(&apply_queued_messages(t));
                    }
                    causes.schedule(t);
                }
                Ok(())
            })?;
            if team.status == "cancelling" {
                while let Some(joined) = running.join_next().await {
                    joined?.1?;
                }
                let cancelled = self.mutate(id, |t| {
                    t.status = "cancelled".into();
                    crate::tunnel::close_all(t, "cancelled", "Team execution was cancelled");
                    let selected: HashSet<_> = t
                        .agents
                        .iter()
                        .filter(|agent| selected_for_run(t, agent))
                        .map(|agent| agent.id.clone())
                        .collect();
                    for a in &mut t.agents {
                        if a.status == "pending" && selected.contains(&a.id) {
                            a.status = "cancelled".into();
                        }
                    }
                    Self::event(t, None, "cancelled", "All active agents stopped");
                    recovery::finish(t, false);
                    if preserve_author {
                        proposal_retention::finish(&runtime, t)?;
                    }
                    self.capture(t, "After cancellation")
                })?;
                return Ok(cancelled);
            }
            // User follow-ups can change several roles' assignments. Drain
            // existing work before applying them, as for ordinary reruns.
            // Use a detached balance per wave. Only the physical request
            // gates update either ledger. Never cancel a running worker or
            // reject a completed delivery because a later read failed.
            let project = runtime.dispatch_balance();
            let local = team.usage_budget.clone();
            if let Ok(balance) = &project {
                team.usage_budget = balance.view.effective(local.as_ref());
            }
            let mode = team
                .usage_budget
                .as_ref()
                .map(|b| b.limits.max_usd.is_some());
            if mode != forecast_mode {
                forecast = dispatch::Forecast::load(&runtime, &team).await;
                forecast_mode = mode;
            }
            forecast.refresh_access(&runtime);
            let mut wave = if team.messages.iter().any(|message| message.queued) {
                dispatch::Wave::default()
            } else {
                dispatch::schedule(
                    &team,
                    &in_flight,
                    scheduling,
                    &forecast,
                    &receipts,
                    project.as_ref().ok().map(|p| (p, local.as_ref())),
                )
            };
            let mut waiting_for_budget = wave.waits_for_budget();
            let mut ready = std::mem::take(&mut wave.ready);
            // A final response may have consumed the last slot. Let running
            // workers finish and accept a fully delivered team in that case.
            if !ready.is_empty() {
                let admission = project
                    .as_ref()
                    .map_err(|e| anyhow::anyhow!("{e}"))
                    .and_then(|balance| balance.view.ensure_available())
                    .and_then(|_| budget::before_request(&team));
                if let Err(error) = admission {
                    if running.is_empty() {
                        return Err(error);
                    }
                    ready.clear();
                    waiting_for_budget = true;
                }
            }
            let watch = waiting_for_budget.then_some(wakeup);
            for (id, meter) in &meters {
                meter.listen(&receipts[id], watch);
            }
            let competing = project
                .as_ref()
                .ok()
                .filter(|p| waiting_for_budget && dispatch::competing(p, &receipts));
            if ready.is_empty() && running.is_empty() {
                let terminal = self.mutate(id, |t| {
                    // A message may arrive after ready_wave was computed. Keep
                    // the run alive and consume it on the next safe boundary.
                    if t.status == "cancelling" || t.messages.iter().any(|message| message.queued) {
                        return Ok(());
                    }
                    if t.agents.iter().any(|a| selected_for_run(t,a) && a.status=="waiting_input") {
                        ensure!(!preserve_author, "审阅转交不接受参数断点。");
                        t.status="waiting_input".into();
                        recovery::finish(t, false);
                        Self::event(t,None,"waiting_input","A role is waiting for information to continue");
                        return Ok(());
                    }
                    let mut complete = t
                        .agents
                        .iter()
                        .filter(|a| selected_for_run(t, a))
                        .all(|a| a.status == "completed");
                    if complete && publication_ran {
                        if let Some(delivery) = crate::synthesis::deliverable(&runtime, t)?
                            .filter(|delivery| delivery.stale)
                        {
                            // A contributor can complete a co-work revision after
                            // the writer has taken its immutable source snapshot.
                            // One final read of the now-settled sources is charged
                            // against the normal run and time budgets.
                            let sources_settled = delivery.sources.iter().all(|source| {
                                t.agents.iter().any(|a| {
                                    a.id == source.agent_id && a.status == "completed"
                                })
                            });
                            let owner = t.agents.iter_mut().find(|a| a.id == delivery.agent_id)
                                .context("Final delivery owner disappeared")?;
                            if sources_settled && !final_review {
                                owner.status = pending();
                                final_review = true;
                                Self::event(t, Some(&delivery.agent_id), "final_review",
                                    "Source evidence changed during publication; reviewing the latest completed snapshots");
                                return Ok(());
                            }
                            owner.status = "failed".into();
                            owner.error = Some(if sources_settled {
                                "Sources changed again during the final review. The last delivery is retained for inspection."
                            } else {
                                "A source still has unfinished work. Complete it before requesting another final review."
                            }.into());
                            complete = false;
                        }
                    }
                    t.status = if complete { "completed" } else { "failed" }.into();
                    crate::tunnel::close_all(
                        t,
                        "closed",
                        if complete {
                            "Workflow completed"
                        } else {
                            "Workflow stopped with an unfinished role"
                        },
                    );
                    let selected: HashSet<_> = t
                        .agents
                        .iter()
                        .filter(|agent| selected_for_run(t, agent))
                        .map(|agent| agent.id.clone())
                        .collect();
                    for a in &mut t.agents {
                        if a.status == "pending" && selected.contains(&a.id) {
                            a.status = "failed".into();
                            a.error = Some("A dependency did not complete".into());
                        }
                    }
                    Self::event(
                        t,
                        None,
                        "finished",
                        if complete {
                            "All agents completed"
                        } else {
                            "Stopped because a stage failed"
                        },
                    );
                    recovery::finish(t, false);
                    if preserve_author {
                        ensure!(proposal_retention::finish(&runtime, t)?, "原交付记录缺失");
                    }
                    self.capture(t, "After run")
                })?;
                if matches!(terminal.status.as_str(), "running" | "cancelling") {
                    continue;
                }
                return Ok(terminal);
            }
            let wave_started = Instant::now();
            if let Some(window) = admin_window.as_mut().filter(|w| wave_started >= w.next) {
                let waiting = team
                    .agents
                    .iter()
                    .filter(|a| in_flight.contains(&a.id))
                    .filter(|a| {
                        a.task_id
                            .as_ref()
                            .and_then(|id| runtime.tasks.task(id))
                            .is_some_and(|task| task.state == TaskState::WaitingApproval)
                    })
                    .count();
                let tool_timeout = in_flight
                    .iter()
                    .filter_map(|agent_id| {
                        let event = team.events.iter().rev().find(|event| {
                            event.agent_id.as_ref() == Some(agent_id)
                                && matches!(
                                    event.kind.as_str(),
                                    "agent_started" | "tool" | "tool_finished"
                                )
                        })?;
                        if event.kind != "tool" {
                            return None;
                        }
                        let seconds = runtime
                            .tools
                            .get(&event.message)
                            .and_then(|tool| tool.definition().metadata.timeout_secs)
                            .unwrap_or(runtime.config.agent.tool_timeout_secs);
                        Some(Duration::from_secs(seconds.saturating_add(1)))
                    })
                    .max()
                    .unwrap_or_default();
                let number = window.advance(
                    wave_started,
                    waiting > 0,
                    tool_timeout.max(runtime.llm.watchdog_grace()),
                )?;
                if !ready.is_empty() || waiting < in_flight.len() {
                    self.mutate(id, |t| {
                        if t.status == "running" {
                            Self::event(t, None, "admin_continued", &format!(
                                "Admin continued in window {number}; {} active lanes retain their sessions and in-flight work",
                                in_flight.len()
                            ));
                        }
                        Ok(())
                    })?;
                }
            }
            let mut dispatch = Vec::new();
            let mut expired = Vec::new();
            for turn in ready {
                let agent = &turn.agent;
                let deadline = team
                    .execution_budget
                    .as_ref()
                    .filter(|_| admin_window.is_none())
                    .map(|budget| {
                        let base = started + Duration::from_secs(budget.max_runtime_secs);
                        let has_peer_work =
                            turn.cowork_only || crate::tunnel::pending_peer_turn(&team, &agent.id);
                        let cutoff = budget.peer_cutoff(started);
                        // An actual late collaboration may also delay its final writer.
                        // All collaborators share one fixed cutoff across every follow-up.
                        if has_peer_work
                            && cutoff > base
                            && wave_started < cutoff
                            && wave_started
                                + Duration::from_secs(
                                    budget.peer_closeout_secs.min(PEER_CLOSEOUT_SECS),
                                )
                                >= base
                        {
                            peer_closeout = Some(cutoff);
                        }
                        let ordinary = if turn.cowork_only {
                            base
                        } else {
                            budget.role_deadline(
                                started,
                                wave_started,
                                agent,
                                &mut publication_deadline,
                                peer_closeout,
                            )
                        };
                        // A lane that answered early still owes its primary output.
                        // Its prerequisite may finish inside this same closeout.
                        if has_peer_work || deferred_primaries.contains(&agent.id) {
                            ordinary.max(peer_closeout.unwrap_or(ordinary))
                        } else {
                            ordinary
                        }
                    });
                if deadline.is_some_and(|limit| wave_started >= limit) {
                    expired.push(turn.agent.id);
                } else {
                    dispatch.push((turn, deadline));
                }
            }
            if !expired.is_empty() {
                let reason = format!(
                    "Admin execution time budget exhausted before starting the lane (team elapsed {}s)",
                    wave_started.duration_since(started).as_secs()
                );
                self.mutate(id, |t| {
                    for agent_id in &expired {
                        if let Some(agent) = t.agents.iter_mut().find(|a| &a.id == agent_id) {
                            agent.status = "cancelled".into();
                            agent.error = Some(reason.clone());
                        }
                        Self::event(t, Some(agent_id), "agent_error", &reason);
                    }
                    Ok(())
                })?;
            }
            if let Some(budget) = &team.execution_budget {
                let available = budget.max_agent_runs.saturating_sub(runs);
                ensure!(
                    dispatch.is_empty() || available > 0 || !running.is_empty(),
                    "Admin agent-run budget exhausted; send a new instruction to continue"
                );
                dispatch.truncate(available);
            }
            if !dispatch.is_empty() && (team.agents.len() > 1 || team.usage_budget.is_some()) {
                wave.starting = dispatch.iter().map(|(t, _)| t.agent.id.clone()).collect();
                let payload = serde_json::to_string(&wave)?;
                let updated = self.mutate(id, |t| {
                    if t.status == "running" {
                        Self::event(t, None, "dispatch_wave", &payload);
                    }
                    Ok(())
                })?;
                if updated.status == "cancelling" {
                    continue;
                }
            }
            runs += dispatch.len();
            for (turn, deadline) in dispatch {
                let worker_id = turn.agent.id.clone();
                if turn.cowork_only {
                    deferred_primaries.insert(worker_id.clone());
                } else {
                    deferred_primaries.remove(&worker_id);
                }
                let publishing = !turn.cowork_only
                    && turn.agent.delivery == Some(crate::synthesis::DeliveryKind::Final);
                publication_ran |= publishing && !consultation::starting(&team, &turn.agent);
                let launch = causes.take(&worker_id, publishing && final_review);
                in_flight.insert(worker_id.clone());
                let store = self.clone();
                let runtime = runtime.clone();
                let id = id.to_owned();
                let progress = admin_window.as_ref().map(|window| window.progress.clone());
                let meter = LaneMeter::default();
                meter.listen(&Default::default(), watch);
                meters.insert(worker_id.clone(), meter.clone());
                running.spawn(async move {
                    (
                        worker_id,
                        store
                            .run_agent(runtime, &id, turn, deadline, launch, progress, meter)
                            .await,
                    )
                });
            }
            if !running.is_empty() {
                let window_end = admin_window.as_ref().map(|w| w.next);
                tokio::select! {
                    Some(joined) = running.join_next() => {
                        let (worker_id, result) = joined?;
                        in_flight.remove(&worker_id);
                        meters.remove(&worker_id);
                        if let Some(run) = self.active_runs.lock().get_mut(id) {
                            run.handles.remove(&worker_id);
                        }
                        result?;
                        if let Some(window) = &admin_window {
                            *window.progress.lock() = Instant::now();
                        }
                    }
                    _ = wakeup.notified() => {}
                    _ = async {
                        if let Some(balance) = competing {
                            balance.wait_for_return(&runtime).await;
                        }
                    }, if competing.is_some() => {}
                    _ = async {
                        if let Some(end) = window_end {
                            tokio::time::sleep_until(end.into()).await;
                        }
                    }, if window_end.is_some() => {}
                }
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    async fn run_agent(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        turn: LaneTurn,
        deadline: Option<std::time::Instant>,
        launch: followup::Launch,
        progress: Option<Arc<Mutex<Instant>>>,
        meter: LaneMeter,
    ) -> Result<()> {
        let LaneTurn { agent, cowork_only } = turn;
        let lane_started = Instant::now();
        let mut cowork_starts = Vec::new();
        let mut invitations = Vec::new();
        let mut consulting = false;
        let team = self.mutate(id, |t| {
            if cowork_only {
                invitations = crate::tunnel::begin_side_turn(t, &agent.id);
                // The sender may settle/close the invitation just before admission.
                if invitations.is_empty() {
                    return Ok(());
                }
            }
            consulting = !cowork_only && !launch.final_review && consultation::starting(t, &agent);
            ensure!(
                !proposal_retention::is_active(t) || consulting,
                "审阅转交不能作为普通任务执行"
            );
            let current = t
                .agents
                .iter_mut()
                .find(|a| a.id == agent.id)
                .context("agent missing")?;
            current.status = "running".into();
            let at = Utc::now();
            let timestamp = at.to_rfc3339();
            recovery::admit(t, &agent, &timestamp);
            t.events.push(TeamEvent {
                at: timestamp,
                edition_names: None,
                agent_id: Some(agent.id.clone()),
                kind: "agent_started".into(),
                message: agent.name.clone(),
            });
            cowork_starts = crate::tunnel::mark_started(t, &agent.id, at, cowork_only);
            Ok(())
        })?;
        if cowork_only && invitations.is_empty() {
            return Ok(());
        }
        let branch_assignment = if cowork_only || consulting || launch.final_review {
            None
        } else {
            edition_revision::active_branch(&team, &agent.id).map(str::to_owned)
        };
        for (message_id, elapsed_ms) in cowork_starts {
            runtime
                .learn
                .observe_cowork_start(&message_id, &agent.profile_id, elapsed_ms);
        }
        let mut reserve = None;
        let outcome: Result<()> = async {
            let runner = if proposal_retention::is_active(&team) {
                let route = self.active_runs.lock().get_mut(id)
                    .and_then(|run| run.proposal_route.take())
                    .context("本次转交的模型档案已失效，请核对转交记录。")?;
                AgentLoop::with_proposal_route(runtime.clone(), route)
            } else {
                let kei = crate::kei::load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
                AgentLoop::with_profile(runtime.clone(), kei.profile(&agent.profile_id)?)?
            };
            let side = cowork_only.then(|| capacity_offer::SideTurn::scope(&team, &agent.id, &invitations));
            let idle_only = side.as_ref().is_some_and(|s| s.idle_only());
            reserve = idle_only.then(|| budget::CapacityReserve::new(&runtime, id));
            let mut runner = runner
                .with_team_budget(&team, reserve.clone(), meter)
                .with_side_turn(side)
                .with_dispatch_progress(progress.clone());
            if let Some(budget) = &team.execution_budget {
                runner = runner.with_execution_limits(
                    budget.max_steps_per_agent,
                    budget.max_tokens_per_step,
                    budget.max_tool_calls_per_agent,
                );
            }
            let session = runtime.sessions.get_or_load(&agent.session_id)?;
            let checkpoint=session.read().pending_mcp.clone();
            ensure!(
                !proposal_retention::is_active(&team) || checkpoint.is_none(),
                "请先处理原作者会话中的待补充参数。"
            );
            let consultation = if consulting && checkpoint.is_none() {
                Some(consultation::Plan::new(&runtime, &team, &agent)?)
            } else { None };
            let discussion = consultation.is_some();
            if let Some(plan) = &consultation {
                runner = runner.with_consultation(plan.proposal.clone());
            }
            let prepared = if cowork_only || consultation.is_some() { None } else {
                let fallback = if agent.delivery.is_none() { brief::worker_prompt(&team, &agent) } else { String::new() };
                Some(crate::synthesis::prepare(&runtime, &team, &agent, fallback)?)
            };
            let mut prompt = match (&prepared, &consultation) {
                (Some(delivery), _) => delivery.prompt.clone(),
                (_, Some(plan)) => plan.prompt(&team, &agent),
                _ => brief::cowork_prompt(&agent, &invitations, idle_only),
            };
            let mut reused=vec![];
            if let Some(checkpoint)=&checkpoint {
                // A generated team brief also includes old model text. Only the human's
                // supplemental message can supply identifiers on a checkpointed turn.
                prompt=team.messages.iter().filter(|m|m.source.as_deref()==Some("user") &&
                    m.agent_id.as_deref().is_none_or(|id|id==agent.id) &&
                    chrono::DateTime::parse_from_rfc3339(&m.at).is_ok_and(|at|at>=checkpoint.created_at))
                    .map(|m|m.text.as_str()).collect::<Vec<_>>().join("\n");
            } else if let Some(input)=&prepared {
                reused=retained::inputs(&runtime,&team,&agent,input)?;
                retained::guide(&mut prompt,&reused);
            }
            // Freeze the same assignment snapshot the worker will see. The
            // decorated prompt also contains peer outputs and old instructions.
            let memory_query = if checkpoint.is_some() {
                crate::project_memory::RecallQuery::plain(&prompt)
            } else if consultation.is_some() {
                brief::consultation_memory_query(&team, &agent)
            } else if cowork_only {
                brief::cowork_memory_query(&team, &agent, &invitations)
            } else {
                worker_memory_query(&team, &agent, "")
            };
            let supplied = !prompt.trim().is_empty();
            if launch.final_review {
                prompt.insert_str(0, "Final publication review: compare updated sources with the prior draft, apply material changes and confirm the publication. Close this check without new peer requests.\n");
            }
            let task = self.prepare_task(&runtime, &team, &agent, &prompt)?;
            if consultation.is_some() {
                self.mutate(id, |t| {
                    Self::event(t, Some(&agent.id), "consultation_started", &task.id);
                    Ok(())
                })?;
            }
            let mcp = checkpoint.map(|c| c.task_id == task.id && c.waiting() && supplied);
            let (tx, mut rx) = mpsc::channel(256);
            let handle = runner
                .run_team_task(task.id.clone(), session, prompt, tx, memory_query)
                .await?;
            let (refresh_turns, followup) = {
                let mut active = self.active_runs.lock();
                let run = active
                    .get_mut(id)
                    .context("team coordinator missing")?;
                run.handles.insert(agent.id.clone(), handle.clone());
                (run.refresh_turns.clone(), run.followup.clone())
            };
            let mut error = None;
            match self.read(id) {
                Ok(team) if team.status == "cancelling" => handle.cancel(),
                Err(failure) => {
                    error = Some(failure.to_string());
                    handle.cancel();
                }
                _ => {}
            }
            let mut output = String::new();
            let mut consultation_turn = None;
            let mut clock = tokio::time::interval(std::time::Duration::from_millis(100));
            loop {
                let event = tokio::select! {
                    event = rx.recv() => match event { Some(value) => value, None => break },
                    _ = clock.tick() => {
                        if deadline.is_some_and(|limit| std::time::Instant::now() >= limit) {
                            error.get_or_insert_with(|| format!(
                                "Admin execution time budget exhausted during the lane (lane elapsed {}s)",
                                lane_started.elapsed().as_secs()
                            ));
                            handle.cancel();
                        }
                        match self.read(id) {
                            Ok(team) if team.status == "cancelling" => handle.cancel(),
                            Err(failure) => { error = Some(failure.to_string()); handle.cancel(); },
                            _ => {}
                        }
                        continue;
                    }
                };
                if let Some(progress) = &progress {
                    let activity = match &event {
                        AgentEvent::TextDelta(text) | AgentEvent::ReasoningDelta(text) => !text.is_empty(),
                        AgentEvent::TurnStarted(_) | AgentEvent::ToolStarted { .. } | AgentEvent::ToolFinished { .. } => true,
                        _ => false,
                    };
                    if activity { *progress.lock() = Instant::now(); }
                }
                match event {
                    AgentEvent::TurnStarted(turn_id) => {
                        if consultation.is_some() {
                            consultation_turn = Some(turn_id.clone());
                        }
                        // Use the worker's own stream, before any subsequent
                        // failure, cancellation, or replacement of its run ID.
                        if let Some(turns) = &refresh_turns {
                            turns.lock().push(RefreshTurn {
                                agent_id: agent.id.clone(),
                                session_id: agent.session_id.clone(),
                                turn_id:turn_id.clone(),
                                name: agent.name.clone(),
                                profile_id: agent.profile_id.clone(),
                            });
                        }
                        let run_id = runtime
                            .tasks
                            .latest_run_for_task(&task.id)
                            .map(|run| run.id);
                        if let Err(failure) = self.mutate(id, |team| {
                            let current = team
                                .agents
                                .iter_mut()
                                .find(|candidate| candidate.id == agent.id)
                                .context("subagent missing")?;
                            current.run_id = run_id.clone();
                            if let Some(plan) = &consultation {
                                plan.record_turn(team, &agent, &task.id, run_id.as_deref(), &turn_id);
                            }
                            recovery::turn(team, &agent, &turn_id);
                            if let Some(active) = &followup {
                                let action = launch.action(team, &agent, &invitations, mcp);
                                active.started(team, &agent, &turn_id, action);
                            }
                            if !reused.is_empty() {
                                let event=serde_json::json!({"turn":turn_id,"session_id":agent.session_id,"sources":reused});
                                Self::event(team,Some(&agent.id),"delivery_reused",&event.to_string());
                                reused.clear();
                            }
                            Ok(())
                        }) {
                            error = Some(failure.to_string());
                            handle.cancel();
                        }
                    }
                    AgentEvent::TextDelta(text) => {
                        if discussion { continue; }
                        output.push_str(&text);
                        self.live_outputs
                            .lock()
                            .entry((id.into(), agent.id.clone()))
                            .or_default()
                            .push_str(&text);
                    }
                    AgentEvent::Error(message) => {
                        error.get_or_insert(message);
                    }
                    AgentEvent::ToolStarted { name, .. } => {
                        if let Err(failure) = self.mutate(id, |t| {
                            Self::event(t, Some(&agent.id), "tool", &name);
                            Ok(())
                        }) {
                            error = Some(failure.to_string());
                            handle.cancel();
                        }
                    }
                    AgentEvent::ToolFinished { name, ok, .. } => {
                        if let Err(failure) = self.mutate(id, |t| {
                            Self::event(
                                t,
                                Some(&agent.id),
                                "tool_finished",
                                &format!("{name}: {}", if ok { "completed" } else { "failed" }),
                            );
                            Ok(())
                        }) {
                            error = Some(failure.to_string());
                            handle.cancel();
                        }
                    }
                    AgentEvent::ApprovalNeeded { name, summary, .. } => {
                        if let Err(failure) = self.mutate(id, |t| {
                            Self::event(
                                t,
                                Some(&agent.id),
                                "approval_needed",
                                &format!("{name}: {summary}"),
                            );
                            Ok(())
                        }) {
                            error = Some(failure.to_string());
                            handle.cancel();
                        }
                    }
                    AgentEvent::Done => break,
                    _ => {}
                }
            }
            let mut native_task = runtime
                .tasks
                .task(&task.id)
                .context("subagent task missing")?;
            let question = mcp_question(&runtime, &agent.session_id, &native_task)?;
            let waiting = question.is_some();
            if !waiting && matches!(native_task.state, TaskState::Running | TaskState::WaitingApproval | TaskState::WaitingEvent) {
                // The loop has ended. An infrastructure error (for example a
                // failed coordination/session write) must not leave its real
                // native lease looking live after the team role has failed.
                runtime.tasks.interrupt_team_task(&task.id)?;
                native_task = runtime
                    .tasks
                    .task(&task.id)
                    .context("subagent task missing")?;
                error.get_or_insert_with(|| {
                    "Native subagent ended before completing its task".into()
                });
            }
            let latest_run = runtime
                .tasks
                .latest_run_for_task(&task.id)
                .map(|run| run.id);
            if native_task.state == TaskState::Failed && error.is_none() {
                error = Some("Native subagent task failed".into());
            }
            let mut preserved = None;
            if native_task.state == TaskState::Completed
                && error.is_none()
                && self.read(id)?.status != "cancelling"
            {
                if let Some(prepared) = &prepared { crate::synthesis::capture(
                    &runtime,
                    &self.read(id)?,
                    &agent,
                    &task.id,
                    latest_run.as_deref(),
                    prepared,
                )?; }
                if let Some(plan) = consultation {
                    preserved = Some(plan.receipt(&runtime, &team, &agent, &native_task,
                        latest_run.as_deref(), consultation_turn.as_deref())?);
                }
            }
            let published = self.mutate(id, |t| {
                let cancelling = t.status == "cancelling";
                if cowork_only {
                    crate::tunnel::finish_side_turn(t, &agent.id, &invitations, error.as_deref());
                    record_reserve(t, &agent.id, reserve.as_ref());
                }
                let current = t
                    .agents
                    .iter_mut()
                    .find(|a| a.id == agent.id)
                    .context("agent missing")?;
                // Even a failed discussion cannot become the public reply. Its
                // incomplete task remains visible for recovery, without a new receipt.
                if !cowork_only && !discussion { current.output = output; }
                if let Some(question) = question.as_ref().filter(|_| !discussion) {
                    append_question(&mut current.output, question);
                }
                if preserved.is_some() {
                    current.task_id.clone_from(&agent.task_id);
                    current.run_id.clone_from(&agent.run_id);
                } else {
                    current.run_id = latest_run;
                }
                current.status = if cancelling {
                    "cancelled"
                } else if waiting {
                    "waiting_input"
                } else if cowork_only {
                    "pending"
                } else if native_task.state == TaskState::Cancelled {
                    "cancelled"
                } else if error.is_some() {
                    "failed"
                } else if native_task.state != TaskState::Completed {
                    "failed"
                } else {
                    "completed"
                }
                .into();
                current.error = if cowork_only { None } else { error };
                let message = format!("{}: {}", current.name, current.status);
                if current.status == "completed" && !discussion {
                    if let Some(key) = &branch_assignment {
                        Self::event(t, Some(&agent.id), "branch_schedule_completed", key);
                    }
                }
                if let Some(proof) = preserved {
                    Self::event(t, Some(&agent.id), "consultation_preserved", &proof);
                }
                recovery::settle(t, &agent);
                Self::event(t, Some(&agent.id), "agent_finished", &message);
                Ok(())
            })?;
            if !cowork_only && !discussion {
                crate::tunnel::sources::published(&runtime,&published,&agent.id);
            }
            self.live_outputs
                .lock()
                .remove(&(id.into(), agent.id.clone()));
            Ok(())
        }
        .await;
        if let Err(error) = outcome {
            self.live_outputs
                .lock()
                .remove(&(id.into(), agent.id.clone()));
            self.mutate(id, |t| {
                let cancelling = t.status == "cancelling";
                if cowork_only {
                    crate::tunnel::finish_side_turn(
                        t,
                        &agent.id,
                        &invitations,
                        Some(&error.to_string()),
                    );
                    record_reserve(t, &agent.id, reserve.as_ref());
                }
                let a = t
                    .agents
                    .iter_mut()
                    .find(|a| a.id == agent.id)
                    .context("agent missing")?;
                a.status = if cancelling {
                    "cancelled"
                } else if cowork_only {
                    "pending"
                } else {
                    "failed"
                }
                .into();
                a.error = (!cowork_only).then(|| error.to_string());
                if let Some(task) = a.task_id.as_deref().and_then(|id| runtime.tasks.task(id)) {
                    if !matches!(
                        task.state,
                        TaskState::Completed | TaskState::Cancelled | TaskState::Failed
                    ) {
                        runtime.tasks.transition_task(
                            &task.id,
                            if cancelling {
                                TaskState::Cancelled
                            } else {
                                TaskState::Failed
                            },
                        )?;
                    }
                    a.run_id = runtime
                        .tasks
                        .latest_run_for_task(&task.id)
                        .map(|run| run.id);
                }
                recovery::settle(t, &agent);
                Self::event(t, Some(&agent.id), "agent_error", &error.to_string());
                Ok(())
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "harness_tests.rs"]
pub(crate) mod native_tests;

fn default_cascade() -> bool {
    true
}

fn apply_queued_messages(team: &mut Team) -> HashSet<String> {
    let queued: Vec<_> = team
        .messages
        .iter()
        .filter(|message| message.queued)
        .map(|message| (message.agent_id.clone(), message.cascade))
        .collect();
    if queued.is_empty() {
        return HashSet::new();
    }
    let mut affected: HashSet<String> = if queued.iter().any(|(target, _)| target.is_none()) {
        team.agents.iter().map(|agent| agent.id.clone()).collect()
    } else {
        queued
            .iter()
            .filter_map(|(target, _)| target.clone())
            .collect()
    };
    let mut cascade: HashSet<String> = queued
        .iter()
        .filter(|(_, propagate)| *propagate)
        .filter_map(|(target, _)| target.clone())
        .collect();
    loop {
        let before = cascade.len();
        for agent in &team.agents {
            if agent.depends_on.iter().any(|id| cascade.contains(id)) {
                cascade.insert(agent.id.clone());
                affected.insert(agent.id.clone());
            }
        }
        if before == cascade.len() {
            break;
        }
    }
    let consultation = consultation::requested(team, queued.len());
    for agent in &mut team.agents {
        if affected.contains(&agent.id) {
            agent.status = pending();
            agent.error = None;
            if consultation.as_ref().is_none_or(|(id, _)| *id != agent.id) {
                agent.output.clear();
            }
        }
    }
    if !matches!(team.status.as_str(), "running" | "cancelling") {
        team.dispatch_agent_ids = Some(affected.iter().cloned().collect());
    } else if let Some(scope) = &mut team.dispatch_agent_ids {
        for id in &affected {
            if !scope.contains(id) {
                scope.push(id.clone());
            }
        }
    }
    for message in &mut team.messages {
        message.queued = false;
    }
    TeamStore::event(
        team,
        None,
        "messages_applied",
        "Queued instructions applied at the next execution boundary",
    );
    if let Some((id, message)) = consultation {
        TeamStore::event(team, Some(&id), "consultation_requested", &message);
    }
    affected
}

pub(crate) fn validate_graph(agents: &[TeamAgent]) -> Result<()> {
    let finals: Vec<_> = agents
        .iter()
        .filter(|agent| agent.delivery == Some(crate::synthesis::DeliveryKind::Final))
        .collect();
    ensure!(
        finals.len() <= 1,
        "A workflow can have at most one final delivery role"
    );
    if let Some(final_agent) = finals.first() {
        ensure!(
            !agents
                .iter()
                .any(|agent| agent.depends_on.contains(&final_agent.id)),
            "A final delivery role must be terminal; other roles cannot depend on it"
        );
    }
    let ids: HashSet<_> = agents.iter().map(|a| a.id.as_str()).collect();
    ensure!(
        ids.len() == agents.len() && !ids.contains(""),
        "agent ids must be unique and nonempty"
    );
    for agent in agents {
        for dep in &agent.depends_on {
            ensure!(
                ids.contains(dep.as_str()) && dep != &agent.id,
                "invalid dependency {dep}"
            );
        }
    }
    let mut resolved = HashSet::new();
    loop {
        let before = resolved.len();
        for agent in agents {
            if agent
                .depends_on
                .iter()
                .all(|d| resolved.contains(d.as_str()))
            {
                resolved.insert(agent.id.as_str());
            }
        }
        if resolved.len() == agents.len() {
            return Ok(());
        }
        if before == resolved.len() {
            bail!("agent dependency graph contains a cycle");
        }
    }
}
struct LaneTurn {
    agent: TeamAgent,
    cowork_only: bool,
}

#[cfg(test)]
fn ready_wave(team: &Team, in_flight: &HashSet<String>) -> Vec<LaneTurn> {
    ready_wave_with_policy(team, in_flight, Default::default())
}

fn mcp_question(runtime: &Runtime, session_id: &str, task: &TaskRecord) -> Result<Option<String>> {
    if task.state != TaskState::WaitingEvent {
        return Ok(None);
    }
    let session = runtime.sessions.get_or_load(session_id)?;
    let current = session.read();
    Ok(current
        .pending_mcp
        .as_ref()
        .filter(|checkpoint| checkpoint.task_id == task.id && checkpoint.waiting())
        .map(|checkpoint| checkpoint.question_for_user()))
}

fn append_question(output: &mut String, question: &str) {
    if !output.contains(question) {
        if !output.is_empty() {
            output.push_str("\n\n");
        }
        output.push_str(question);
    }
}

#[cfg(test)]
fn ready_wave_with_policy(
    team: &Team,
    in_flight: &HashSet<String>,
    scheduling: crate::reviewer_policy::SchedulingPolicy,
) -> Vec<LaneTurn> {
    dispatch::schedule(
        team,
        in_flight,
        scheduling,
        &dispatch::Forecast::default(),
        &HashMap::new(),
        None,
    )
    .ready
}

pub(crate) fn selected_for_run(team: &Team, agent: &TeamAgent) -> bool {
    team.execution_budget
        .as_ref()
        .is_none_or(|b| b.agent_ids.contains(&agent.id))
        && team
            .dispatch_agent_ids
            .as_ref()
            .is_none_or(|ids| ids.contains(&agent.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn agent(id: &str, deps: &[&str], files: &[&str]) -> TeamAgent {
        serde_json::from_value(serde_json::json!({"id":id,"name":id,"profile_id":"test","depends_on":deps,"files":files})).unwrap()
    }
    pub(super) fn team(agents: Vec<TeamAgent>) -> Team {
        Team {
            refresh_checkpoint: None,
            followups: vec![],
            recoveries: vec![],
            id: new_id(),
            name: "test".into(),
            pinned: false,
            archived: false,
            goal: "research".into(),
            status: "idle".into(),
            agents,
            files: vec!["result.txt".into()],
            handoffs: vec![],
            messages: vec![],
            checkpoints: vec![],
            events: vec![],
            created_at: now(),
            admin: None,
            execution_budget: None,
            usage_budget: None,
            dispatch_agent_ids: None,
            tunnels: vec![],
            tunnel_turns: HashMap::new(),
        }
    }
    #[tokio::test]
    async fn project_team_edits_preserve_workers_and_wait_for_the_execution_lease() {
        use crate::projects::{edit_conversation, history_with_archived, ConversationEdit::*};
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let rt = &fixture.runtime;
        let mut worker = agent("research", &[], &[]);
        worker.session_id = rt.sessions.create().read().id.clone();
        let sid = worker.session_id.clone();
        let mut original = team(vec![worker]);
        original.status = "completed".into();
        rt.teams.save(&original).unwrap();
        let edit = |kind: &str, id: &str, change| {
            edit_conversation(
                rt,
                &rt.workspace_root,
                &rt.workspace_outer,
                kind,
                id,
                change,
            )
        };
        assert!(edit("chat", &sid, Archive(true)).is_err());
        let id = &original.id;
        let lease = rt.teams.run_lock(id).unwrap();
        edit("team", id, Pin(true)).unwrap();
        assert!(edit("team", id, Archive(true)).is_err());
        drop(lease);
        edit("team", id, Rename("项目阶段一".into())).unwrap();
        edit("team", id, Archive(true)).unwrap();
        assert!(rt.teams.list().unwrap().is_empty());
        assert!(rt.teams.chat_message(id, None, "follow up").is_err());
        let all =
            history_with_archived(&rt.sessions, &rt.workspace_root, &rt.workspace_outer, true)
                .unwrap();
        assert_eq!(all.len(), 1);
        assert!(all[0].archived && all[0].pinned);
        edit("team", id, Archive(false)).unwrap();
        let saved = rt.teams.list().unwrap().pop().unwrap();
        assert_eq!(saved.name, "项目阶段一");
        assert!(saved.pinned && !saved.archived);
        assert_eq!(saved.status, original.status);
        assert_eq!(saved.agents[0].session_id, sid);
        assert_eq!(saved.events.len(), original.events.len());
    }

    #[tokio::test]
    async fn copied_team_cannot_recover_or_rebind_another_projects_controller() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let runtime = &fixture.runtime;
        let chat = runtime.sessions.create();
        let sid = chat.read().id.clone();
        let elsewhere = runtime.outer_home.to_string_lossy().into_owned();
        chat.write().cwd = Some(elsewhere.clone());
        let mut copied = team(vec![]);
        copied.status = "planning".into();
        copied.admin = Some(
            serde_json::from_value(serde_json::json!({
                "request_id":new_id(),"session_id":sid,"profile_id":"test","model_id":"test",
                "family":"test","phase":"planning","response":""
            }))
            .unwrap(),
        );
        runtime.teams.save(&copied).unwrap();
        let file = runtime
            .teams
            .directory(&copied.id)
            .unwrap()
            .join("team.json");
        let before = fs::read(&file).unwrap();
        runtime.teams.reconcile_tasks(&runtime.tasks).unwrap();
        assert!(runtime
            .teams
            .get(&copied.id)
            .unwrap_err()
            .is::<ForeignTeam>());
        assert!(runtime.teams.list().unwrap().is_empty());
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(chat.read().cwd.as_deref(), Some(elsewhere.as_str()));

        copied.admin = None;
        copied.status = "idle".into();
        let mut worker = agent("writer", &[], &[]);
        worker.session_id = sid;
        copied.agents.push(worker);
        runtime.teams.save(&copied).unwrap();
        assert!(runtime
            .teams
            .get(&copied.id)
            .unwrap_err()
            .is::<ForeignTeam>());
        for legacy in [None, Some(".".to_owned())] {
            chat.write().cwd = legacy;
            assert!(runtime.teams.get(&copied.id).is_ok());
        }
    }

    #[test]
    fn scientific_exchanges_apply_to_both_participants_and_their_delivery_chain() {
        let mut t = team(vec![
            agent("a", &[], &[]),
            agent("b", &[], &[]),
            agent("editor", &["a"], &[]),
            agent("sales", &[], &[]),
        ]);
        t.goal = "整理活动排期".into();
        assert!(!t.research_for_worker("a"));
        t.tunnels.push(serde_json::from_value(serde_json::json!({
            "id":"channel","participants":["a","b"],"topic":"预算","status":"open",
            "created_at":"2026-01-01T00:00:00Z","updated_at":"2026-01-01T00:00:00Z",
            "messages":[{"id":"m","seq":1,"from":"a","to":"b","text":"请核对。",
                "data":{"work":["为论文复现实验核算经费"]},"kind":"cowork_invite","expects_reply":true,
                "at":"2026-01-01T00:00:00Z","session_id":"s","task_id":"t","turn_id":"turn","run_id":"r"}]
        })).unwrap());
        for id in ["a", "b", "editor"] {
            assert!(t.research_for_worker(id), "{id}");
        }
        assert!(!t.research_for_worker("sales"));
        t.tunnels[0].status = "closed".into();
        t.messages.push(
            serde_json::from_value(serde_json::json!({
                "id":"next","agent_id":"b","text":"给客户写销售文案","at":"2026-01-02T00:00:00Z"
            }))
            .unwrap(),
        );
        assert!(!t.research_for_worker("b"));
        t.messages[0].text = "继续整理这篇论文".into();
        assert!(t.research_for_worker("b"));
        assert!(!t.research_for_worker("sales"));
        t.messages[0].scientific_workflow = true;
        t.messages[0].text = "核对表格".into();
        assert!(t.research_for_worker("b"));
        t.messages[0].queued = true;
        t.tunnels.clear();
        assert!(!t.research_for_worker("b"));
        t.handoffs.push(Handoff {
            id: "h".into(),
            from: "a".into(),
            to: "b".into(),
            instruction: "核对".into(),
            summary: "文献中报告的置信区间".into(),
            at: now(),
        });
        assert!(t.research_for_worker("a") && t.research_for_worker("b"));
        assert!(!t.research_for_worker("sales"));
    }

    #[cfg(windows)]
    #[test]
    fn team_state_replace_waits_for_a_reader_and_preserves_the_prior_ledger_on_failure() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = std::env::temp_dir().join(format!("aris-team-share-{}", new_id()));
        let store = TeamStore::open(root.join("teams"), root.clone()).unwrap();
        let mut team = team(vec![]);
        store.save(&team).unwrap();
        let dir = store.directory(&team.id).unwrap();
        let target = dir.join("team.json");
        let staged_files = || {
            fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "tmp"))
                .count()
        };
        let reader = || {
            OpenOptions::new()
                .read(true)
                .share_mode(0x1 | 0x2)
                .open(&target)
                .unwrap()
        };

        let blocker = reader(); // FILE_SHARE_READ | FILE_SHARE_WRITE, no FILE_SHARE_DELETE.
        assert!(team_replace_conflict(
            &std::io::Error::from_raw_os_error(5),
            &target
        ));
        TeamStore::event(
            &mut team,
            Some("editor"),
            "tool_finished",
            "read_file: completed",
        );
        std::thread::scope(|scope| {
            let update = scope.spawn(|| store.save(&team));
            let until = Instant::now() + Duration::from_secs(2);
            while staged_files() == 0 && Instant::now() < until && !update.is_finished() {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!(staged_files(), 1);
            assert!(store.read(&team.id).unwrap().events.is_empty());
            std::thread::sleep(Duration::from_millis(40));
            drop(blocker);
            update.join().unwrap().unwrap();
        });
        let committed = fs::read(&target).unwrap();
        assert_eq!(store.read(&team.id).unwrap().events.len(), 1);
        assert_eq!(staged_files(), 0);

        // A reader that never moves must not remove the last good ledger or
        // strand the new one. The watchdog releases it on a broken retry loop.
        let blocker = reader();
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let holder = std::thread::spawn(move || {
            let _ = wait.recv_timeout(Duration::from_secs(4));
            drop(blocker);
        });
        team.name = "not committed".into();
        let error = store.save(&team).unwrap_err();
        drop(done);
        holder.join().unwrap();
        assert!(error.to_string().contains(target.to_str().unwrap()));
        assert!(error
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .raw_os_error()
            .is_some());
        assert_eq!(fs::read(&target).unwrap(), committed);
        assert_eq!(staged_files(), 0);

        let writable = fs::metadata(&target).unwrap().permissions();
        let mut readonly = writable.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&target, readonly).unwrap();
        let denied = std::io::Error::from_raw_os_error(5);
        assert!(!team_replace_conflict(&denied, &target));
        let error = store.save(&team).unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .raw_os_error(),
            Some(5)
        );
        assert_eq!(fs::read(&target).unwrap(), committed);
        assert_eq!(staged_files(), 0);
        fs::set_permissions(&target, writable).unwrap();
        fs::remove_dir_all(root).unwrap();
    }
    pub(super) fn admin(session_id: &str) -> TeamAdmin {
        TeamAdmin {
            request_id: "capacity-request".into(),
            session_id: session_id.into(),
            profile_id: "test".into(),
            model_id: "local-capacity-fixture".into(),
            family: "gpt".into(),
            phase: "planning".into(),
            response: String::new(),
            error: None,
            requested_effort: None,
            applied_effort: None,
            scientific_workflow: false,
        }
    }
    #[test]
    fn peer_turns_share_role_grants_until_a_new_dispatch() {
        let mut t = team(vec![agent("a", &[], &[]), agent("b", &[], &[])]);
        TeamStore::event(&mut t, None, "started", "");
        TeamStore::event(&mut t, Some("a"), "worker_continued", "");
        TeamStore::event(&mut t, None, "admin_continued", "");
        TeamStore::event(&mut t, Some("a"), "agent_started", "follow-up");
        assert_eq!(work_budget::remaining_renewals(&t, "a"), 1);
        TeamStore::event(&mut t, Some("a"), "worker_continued", "");
        assert_eq!(work_budget::remaining_renewals(&t, "a"), 0);
        assert_eq!(work_budget::remaining_renewals(&t, "b"), 2);
        TeamStore::event(&mut t, None, "started", "");
        assert_eq!(work_budget::remaining_renewals(&t, "a"), 2);
    }

    #[test]
    fn publication_clock_is_bounded_and_isolated_from_other_workers() {
        let legacy = serde_json::json!({
            "agent_ids":["first","second","writer"], "max_agent_runs":11, "max_steps_per_agent":18,
            "max_tool_calls_per_agent":40, "max_context_chars":64000, "max_tokens_per_step":4096,
            "max_parallel":3, "max_runtime_secs":900
        });
        let mut budget: TeamExecutionBudget = serde_json::from_value(legacy).unwrap();
        let started = Instant::now();
        let at = |seconds| started + Duration::from_secs(seconds);
        let mut publication = None;
        let other = agent("second", &[], &[]);
        let mut writer = agent("writer", &["first", "second"], &[]);
        writer.delivery = Some(crate::synthesis::DeliveryKind::Final);
        assert_eq!(
            budget.role_deadline(started, at(899), &writer, &mut publication, None),
            at(900)
        );
        assert!(
            publication.is_none(),
            "an old budget keeps its shared deadline"
        );
        budget.finalization_window_secs = 480;
        assert_eq!(
            budget.role_deadline(started, at(900), &writer, &mut publication, None),
            at(900)
        );
        assert!(
            publication.is_none(),
            "eligibility cannot be granted after the research cutoff"
        );
        assert_eq!(
            budget.role_deadline(started, at(899), &writer, &mut publication, None),
            at(1379)
        );
        assert_eq!(
            budget.role_deadline(started, at(899), &other, &mut publication, None),
            at(900)
        );
        assert_eq!(
            budget.role_deadline(started, at(1200), &writer, &mut publication, None),
            at(1379)
        );
        assert_eq!(
            budget.role_deadline(started, at(1380), &writer, &mut publication, None),
            at(1379)
        );
        assert_eq!(
            budget.role_deadline(started, at(1200), &other, &mut publication, None),
            at(900)
        );
        assert_eq!(
            budget.role_deadline(started, at(100), &writer, &mut None, None),
            at(900)
        );
        // A peer resumed in the tail of the run, so the writer becomes
        // eligible later. All actors still share absolute end times.
        budget.peer_closeout_secs = 180;
        let closeout = budget.peer_cutoff(started);
        assert_eq!(closeout, at(1080));
        assert_eq!(
            budget.role_deadline(started, at(1020), &writer, &mut None, Some(closeout)),
            at(1380)
        );
        assert_eq!(
            budget.role_deadline(started, at(1020), &other, &mut None, Some(closeout)),
            at(900)
        );
    }

    #[tokio::test]
    async fn admin_publication_uses_the_same_renewable_window_at_each_dependency_depth() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let runtime = &fixture.runtime;
        for (upstream, delivery) in [
            (vec![], Some(crate::synthesis::DeliveryKind::Final)),
            (vec!["source"], Some(crate::synthesis::DeliveryKind::Final)),
            (vec!["source"], None),
        ] {
            let mut source = agent("source", &[], &[]);
            source.status = "completed".into();
            let mut analysis = agent("analysis", &upstream, &[]);
            analysis.status = "completed".into();
            let mut writer = agent("writer", &["analysis"], &[]);
            writer.delivery = delivery;
            let mut original = team(vec![source, analysis, writer]);
            original.status = "planning".into();
            original.admin = Some(admin("controller-session"));
            runtime.teams.save(&original).unwrap();
            let result = runtime
                .teams
                .finish_admin(
                    runtime,
                    &original.id,
                    "capacity-request",
                    "Publish the existing research",
                    vec![],
                    vec![AdminAssignment {
                        agent_id: "writer".into(),
                        instruction: "Write the report".into(),
                    }],
                )
                .unwrap();
            let budget = result.execution_budget.unwrap();
            assert_eq!(budget.max_runtime_secs, 900);
            assert_eq!(
                (budget.finalization_window_secs, budget.peer_closeout_secs),
                (0, 0)
            );
        }
    }

    #[test]
    fn admin_worker_capacity_counts_real_controller_and_saturates() {
        for count in [0, 1, 2, 7, 8, 9, 32] {
            let mut workers: Vec<_> = (0..count)
                .map(|index| {
                    let mut worker = agent(&format!("worker-{index}"), &[], &[]);
                    worker.session_id = format!("session-{index}");
                    worker
                })
                .collect();
            if let Some(first) = workers.first_mut() {
                // A manually named admin remains a worker, even without a native ID.
                first.id = "admin".into();
                first.role = "admin".into();
            }
            let mut t = team(workers);
            let capacity = ADMIN_WORKER_LIMIT.saturating_sub(count);
            assert_eq!(admin_worker_capacity(&t), capacity);
            t.admin = Some(admin("controller-session"));
            assert_eq!(admin_workers(&t).count(), count);
            assert_eq!(admin_worker_capacity(&t), capacity);
            let mut controller = agent("different-controller-name", &[], &[]);
            controller.session_id = "controller-session".into();
            t.agents.insert(0, controller);
            assert_eq!(admin_workers(&t).count(), count);
            assert_eq!(admin_worker_capacity(&t), capacity);
        }
        let mut legacy = team(vec![agent("admin", &[], &[])]);
        legacy.admin = Some(admin(""));
        assert_eq!(admin_workers(&legacy).count(), 1);
    }
    #[tokio::test]
    async fn admin_capacity_rejection_is_atomic_without_cli_validation() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let runtime = &fixture.runtime;
        for (existing, added, assigned, expected_error) in
            [(7, 2, 2, "reach 8 workers"), (9, 0, 9, "at most 8 workers")]
        {
            let mut before = team(
                (0..existing)
                    .map(|index| agent(&format!("existing-{index}"), &[], &[]))
                    .collect(),
            );
            before.status = "planning".into();
            before.admin = Some(admin("controller-session"));
            runtime.teams.save(&before).unwrap();
            let session_count = runtime.sessions.list_ids().len();
            let additions = (0..added)
                .map(|index| agent(&format!("new-{index}"), &[], &[]))
                .collect();
            let assignments = (0..assigned)
                .map(|index| AdminAssignment {
                    agent_id: format!("{}-{index}", if added > 0 { "new" } else { "existing" }),
                    instruction: "Complete this assignment".into(),
                })
                .collect();

            // The core guard must reject before provider resolution or session creation.
            let error = runtime
                .teams
                .finish_admin(
                    runtime,
                    &before.id,
                    "capacity-request",
                    "Reject the oversized dispatch",
                    additions,
                    assignments,
                )
                .unwrap_err();
            assert!(error.to_string().contains(expected_error));
            assert_eq!(runtime.sessions.list_ids().len(), session_count);
            assert_eq!(
                serde_json::to_value(runtime.teams.read(&before.id).unwrap()).unwrap(),
                serde_json::to_value(before).unwrap()
            );
        }
    }
    #[test]
    fn admin_message_source_preserves_legacy_unknown_and_explicit_authors() {
        let old: TeamMessage = serde_json::from_value(serde_json::json!({
            "id":"message","agent_id":"a","text":"existing instruction","at":"2026-01-01T00:00:00Z"
        }))
        .unwrap();
        assert!(old.source.is_none());
        assert!(serde_json::to_value(&old).unwrap().get("source").is_none());
        for source in ["user", "admin"] {
            let mut message = old.clone();
            message.source = Some(source.into());
            let restored: TeamMessage =
                serde_json::from_value(serde_json::to_value(&message).unwrap()).unwrap();
            assert_eq!(restored.source.as_deref(), Some(source));
        }
    }
    #[test]
    fn workflow_policy_changes_live_eligible_lane_order_and_respects_files() {
        let mut t = team(vec![
            agent("a", &[], &["one"]),
            agent("b", &[], &[]),
            agent("c", &[], &["ONE"]),
            agent("d", &["c"], &[]),
        ]);
        t.execution_budget=Some(serde_json::from_value(serde_json::json!({
            "agent_ids":["a","b","c","d"],"max_parallel":2,"max_agent_runs":4,
            "max_steps_per_agent":12,"max_tool_calls_per_agent":32,"max_tokens_per_step":4096,"max_runtime_secs":900})).unwrap());
        let pick = |p| {
            ready_wave_with_policy(&t, &HashSet::new(), p)
                .into_iter()
                .map(|turn| turn.agent.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(pick(Default::default()), ["a", "b"]);
        assert_eq!(
            pick(crate::reviewer_policy::SchedulingPolicy::LongestDependencyChain),
            ["c", "b"]
        );
    }
    #[test]
    fn graph_and_shared_file_scheduling() {
        let agents = vec![
            agent("a", &[], &["report.md"]),
            agent("b", &[], &["REPORT.md"]),
            agent("c", &[], &["notes.md"]),
            agent("d", &["a", "b"], &[]),
        ];
        validate_graph(&agents).unwrap();
        assert_eq!(
            ready_wave(&team(agents), &HashSet::new())
                .iter()
                .map(|turn| turn.agent.id.as_str())
                .collect::<Vec<_>>(),
            vec!["a", "c"]
        );
        assert!(validate_graph(&[agent("a", &["b"], &[]), agent("b", &["a"], &[])]).is_err());
    }
    #[test]
    fn a_co_work_continuation_keeps_its_slot_and_file_constraints() {
        use serde_json::json;
        let mut t = team(vec![
            agent("sender", &[], &["budget.md"]),
            agent("other", &[], &[]),
            agent("helper", &["sender"], &["receipt.md"]),
        ]);
        t.execution_budget = Some(serde_json::from_value(json!({
            "agent_ids":["sender","other","helper"], "max_agent_runs":8, "max_steps_per_agent":12,
            "max_tool_calls_per_agent":24, "max_context_chars":64000, "max_tokens_per_step":4096,
            "max_parallel":2, "max_runtime_secs":120
        })).unwrap());
        t.tunnels.push(
            serde_json::from_value(json!({
                "id":"work","topic":"verify","status":"open","participants":["sender","helper"],
                "created_at":now(), "updated_at":now(), "messages":[{
                    "id":"invite","seq":1,"from":"sender","to":"helper","text":"check the budget",
                    "kind":"cowork_invite","expects_reply":true,"at":now(),
                    "session_id":"s","task_id":"t","turn_id":"turn","run_id":"r"
                }]
            }))
            .unwrap(),
        );
        t.agents[0].status = "running".into();
        let active = HashSet::from(["sender".to_owned()]);
        let selected = |team: &Team| {
            ready_wave(team, &active)
                .into_iter()
                .map(|turn| turn.agent.id)
                .collect::<Vec<_>>()
        };
        // An unstarted helper can answer the invite while its primary assignment
        // remains gated on the sender. A free slot does not bypass file leases.
        assert_eq!(selected(&t), ["helper"]);
        // A forecast alone must not leave two live collaborators waiting on
        // each other. A physically exhausted request budget still wins.
        let mut constrained = t.clone();
        constrained.usage_budget = Some(
            budget::TeamBudget::new(budget::Limits {
                max_tokens: Some(100),
                max_requests: Some(1),
                ..Default::default()
            })
            .unwrap(),
        );
        assert_eq!(selected(&constrained), ["helper"]);
        constrained.usage_budget.as_mut().unwrap().requests = 1;
        assert!(selected(&constrained).is_empty());
        assert!(ready_wave(&t, &active)[0].cowork_only);
        // An upstream analyst can ask a downstream editor for a brand choice
        // before publishing the handoff on which the editor's main task depends.
        let mut consulted = t.clone();
        consulted.tunnels[0].messages[0].kind = "question".into();
        assert_eq!(selected(&consulted), ["helper"]);
        assert!(ready_wave(&consulted, &active)[0].cowork_only);
        assert_eq!(
            crate::tunnel::begin_side_turn(&mut consulted, "helper"),
            ["invite"]
        );
        assert!(crate::tunnel::mark_started(&mut consulted, "helper", Utc::now(), true).is_empty());
        assert!(crate::tunnel::begin_side_turn(&mut consulted, "helper").is_empty());
        let mut notice = t.clone();
        notice.tunnels[0].messages[0].kind = "message".into();
        notice.tunnels[0].messages[0].expects_reply = false;
        assert_eq!(selected(&notice), ["other"]);
        // A helper may ask for missing inputs and yield. The requested answer
        // can resume the side turn while the primary prerequisite is still busy.
        let mut missing = t.clone();
        let original = missing.tunnels[0].messages[0].clone();
        let first = crate::tunnel::begin_side_turn(&mut missing, "helper");
        crate::tunnel::mark_started(&mut missing, "helper", Utc::now(), true);
        let mut question = original.clone();
        question.id = "need-quote".into();
        question.kind = "question".into();
        question.from = "helper".into();
        question.to = "sender".into();
        question.resume_on_reply = true;
        missing.tunnels[0].messages.push(question);
        crate::tunnel::finish_side_turn(&mut missing, "helper", &first, None);
        assert_eq!(selected(&missing), ["other"]);
        let mut answer = original;
        answer.id = "quote".into();
        answer.kind = "answer".into();
        answer.expects_reply = false;
        answer.reply_to = Some("need-quote".into());
        missing.tunnels[0].messages.push(answer);
        let followup = ready_wave(&missing, &active);
        assert_eq!(followup[0].agent.id, "helper");
        assert!(followup[0].cowork_only);
        assert_eq!(
            crate::tunnel::begin_side_turn(&mut missing, "helper"),
            first
        );
        assert!(crate::tunnel::begin_side_turn(&mut missing, "helper").is_empty());
        t.agents[2].status = "completed".into();
        crate::tunnel::schedule(&mut t);
        // An idle helper already satisfied the same dependency on its first
        // turn. The requester stays in flight while the helper has priority.
        assert_eq!(selected(&t), ["helper"]);
        assert!(!ready_wave(&t, &active)[0].cowork_only);
        t.agents[2].files = vec!["BUDGET.md".into()];
        assert_eq!(selected(&t), ["other"]);
        t.execution_budget.as_mut().unwrap().max_parallel = 1;
        assert!(selected(&t).is_empty());
    }

    #[test]
    fn graph_rejects_multiple_or_nonterminal_explicit_final_roles() {
        let mut first = agent("a", &[], &[]);
        first.delivery = Some(crate::synthesis::DeliveryKind::Final);
        let mut second = agent("b", &[], &[]);
        second.delivery = Some(crate::synthesis::DeliveryKind::Final);
        assert!(validate_graph(&[first.clone(), second])
            .unwrap_err()
            .to_string()
            .contains("at most one"));
        assert!(validate_graph(&[first, agent("b", &["a"], &[])])
            .unwrap_err()
            .to_string()
            .contains("terminal"));
        let supporting = agent("a", &[], &[]);
        let mut final_agent = agent("b", &["a"], &[]);
        final_agent.delivery = Some(crate::synthesis::DeliveryKind::Final);
        validate_graph(&[supporting, final_agent]).unwrap();
    }
    #[test]
    fn restart_bridges_native_terminal_commits_to_the_review_queue() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), true);
        let runtime = &fixture.runtime;
        let mut old = team(vec![]);
        old.status = "completed".into();
        TeamStore::event(
            &mut old,
            None,
            "finished",
            "Completed before workflow reviews existed",
        );
        runtime.teams.save(&old).unwrap();
        let mut source = team(vec![]);
        source.status = "running".into();
        runtime.teams.save(&source).unwrap();
        // The normal mutation persists an intent before it publishes the native terminal event.
        runtime
            .teams
            .mutate(&source.id, |team| {
                team.status = "completed".into();
                TeamStore::event(team, None, "finished", "All agents completed");
                Ok(())
            })
            .unwrap();
        let session = runtime.sessions.create();
        let sid = session.read().id.clone();
        session.write().append(crate::SessionEvent::TurnStart {
            id: "real-turn".into(),
            at: chrono::Utc::now(),
            profile_id: None,
            model_id: None,
            family: None,
        });
        runtime.sessions.persist_now_result(&session).unwrap();
        let mut task = TaskRecord::new(GoalSpec::new("chat run")).unwrap();
        task.session_id = Some(sid.clone());
        let task = runtime.tasks.create_task(task).unwrap();
        runtime
            .tasks
            .transition_task(&task.id, TaskState::Running)
            .unwrap();
        let run = runtime.tasks.create_run(&task.id, 1).unwrap();
        crate::review_intents::stage_turn(runtime, &task.id, &sid, &run.id, Some("real-turn"))
            .unwrap();
        runtime
            .tasks
            .claim_run(&run.id, "retired-worker", chrono::Utc::now())
            .unwrap();
        runtime
            .tasks
            .finish_run(
                &run.id,
                "retired-worker",
                TaskState::Completed,
                crate::RunState::Completed,
                chrono::Utc::now(),
            )
            .unwrap();
        // Neither top-level finalizer had a chance to run after these commits.
        assert!(!runtime
            .project_memory
            .home()
            .join("workflow-reviews")
            .exists());
        for _ in 0..2 {
            let reopened = Runtime::bootstrap(
                runtime.config.clone(),
                runtime.workspace_root.clone(),
                crate::DeepSeekClient::new(runtime.llm.config()).unwrap(),
                runtime.tools.clone(),
            )
            .unwrap();
            let all = crate::workflow_reviewer::get(&reopened, None, None).unwrap();
            assert_eq!(all["history"].as_array().unwrap().len(), 2);
            for (kind, id) in [("team", &source.id), ("chat", &sid)] {
                let rec = crate::workflow_reviewer::get(&reopened, Some(kind), Some(id)).unwrap();
                assert_eq!(rec["review"]["outcome"], "completed");
            }
            assert!(
                crate::workflow_reviewer::get(&reopened, Some("team"), Some(&old.id)).unwrap()
                    ["review"]
                    .is_null()
            );
            assert_eq!(
                std::fs::read_dir(reopened.project_memory.home().join("review-intents"))
                    .unwrap()
                    .count(),
                0
            );
        }
    }

    #[test]
    fn recovering_an_interrupted_coordinator_queues_one_review_for_the_team() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), true);
        let runtime = &fixture.runtime;
        let mut original = team(vec![agent("worker", &[], &[])]);
        original.status = "running".into();
        original.agents[0].status = "running".into();
        runtime.teams.save(&original).unwrap();
        for _ in 0..2 {
            let recovered = runtime.teams.get(&original.id).unwrap();
            assert_eq!(recovered.status, "failed");
        }
        let report = crate::workflow_reviewer::get(runtime, None, None).unwrap();
        assert_eq!(report["history"].as_array().unwrap().len(), 1);
        assert_eq!(report["review"]["subject_kind"], "team");
        assert_eq!(report["review"]["subject_id"], original.id);
        assert_eq!(report["review"]["outcome"], "failed");
    }

    #[test]
    fn worker_brief_shares_exact_repeats_and_keeps_revisions_in_order() {
        let mut source = agent("a", &[], &[]);
        source.output = "evidence\n结论 \"A\"".into();
        let mut writer = agent("b", &["a"], &["result.txt"]);
        writer.prompt = "首要任务\n不要改变数据".into();
        let mut t = team(vec![source.clone(), writer.clone()]);
        let message = |id: &str, text: &str, from: &str| TeamMessage {
            id: id.into(),
            agent_id: Some("b".into()),
            text: text.into(),
            source: Some(from.into()),
            workflow_task: None,
            scientific_workflow: false,
            at: "now".into(),
            queued: false,
            cascade: false,
        };
        t.messages = vec![
            message("1", &writer.prompt, "admin"),
            message("2", "请引用 https://example.org/source#page", "user"),
        ];
        for (id, summary) in [("1", source.output.as_str()), ("2", "older revision")] {
            t.handoffs.push(Handoff {
                id: id.into(),
                from: source.id.clone(),
                to: writer.id.clone(),
                at: "then".into(),
                instruction: "inspect the source".into(),
                summary: summary.into(),
            });
        }
        let prompt = brief::worker_prompt(&t, &writer);
        let body: serde_json::Value = serde_json::from_str(prompt.lines().last().unwrap()).unwrap();
        assert_eq!(body["type"], "aris.brief");
        assert_eq!(body["assignment"], writer.prompt);
        assert_eq!(body["instructions"][0]["text_ref"], "assignment");
        assert_eq!(body["instructions"][0]["source"], "admin");
        assert_eq!(body["instructions"][1]["text"], t.messages[1].text);
        assert_eq!(body["instructions"][1]["source"], "user");
        assert_eq!(body["source_deliveries"][0]["text"], source.output);
        assert_eq!(body["handoffs"][0]["summary_from"], "a");
        assert_eq!(body["handoffs"][1]["summary"], "older revision");
        assert_eq!(prompt.matches("首要任务").count(), 1);
        assert_eq!(prompt.matches("evidence\\n").count(), 1);
        writer.prompt = t.goal.clone();
        let body = brief::assignment(&t, &writer);
        assert_eq!(body["assignment_ref"], "goal");
        assert!(body.get("assignment").is_none());
    }

    #[tokio::test]
    async fn followup_waits_for_controller_lease_and_records_message_once() {
        let root = std::env::temp_dir().join(format!("aris-finalizing-{}", new_id()));
        fs::create_dir_all(&root).unwrap();
        let store = TeamStore::open(root.join("teams"), root.clone()).unwrap();
        for (status, reply) in [
            ("completed", "Review the figures"),
            ("waiting_input", "Use repository acme/demo"),
        ] {
            let mut t = team(vec![agent("a", &[], &[])]);
            t.status = status.into();
            t.agents[0].status = status.into();
            store.save(&t).unwrap();
            let lease = store.run_lock(&t.id).unwrap();
            let followup = store.submit_followup(&t.id, Some("a"), reply, false);
            tokio::pin!(followup);
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(50), &mut followup)
                    .await
                    .is_err()
            );
            assert!(store.get(&t.id).unwrap().messages.is_empty());
            drop(lease);
            let resumed = followup.await.unwrap();
            assert_eq!(resumed.status, "idle");
            assert_eq!(resumed.agents[0].status, "pending");
            assert_eq!(resumed.messages.len(), 1);
            assert_eq!(resumed.messages[0].text, reply);
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn chat_instructions_queue_without_interrupting_then_continue_only_target() {
        let root = std::env::temp_dir().join(format!("aris-queue-{}", new_id()));
        fs::create_dir_all(&root).unwrap();
        let store = TeamStore::open(root.join("teams"), root.clone()).unwrap();
        let mut t = team(vec![agent("a", &[], &[]), agent("b", &["a"], &[])]);
        t.status = "running".into();
        t.agents[0].status = "running".into();
        t.agents[1].status = "completed".into();
        t.agents[1].output = "existing result".into();
        store.save(&t).unwrap();
        let lease = store.run_lock(&t.id).unwrap();
        let mut queued = store
            .chat_message(&t.id, Some("a"), "Please explain the sources")
            .unwrap();
        assert_eq!(queued.status, "running");
        assert!(queued.messages[0].queued);
        assert_eq!(queued.agents[0].status, "running");
        assert!(!brief::worker_prompt(&queued, &queued.agents[0])
            .contains("Please explain the sources"));
        apply_queued_messages(&mut queued);
        assert!(!queued.messages[0].queued);
        assert_eq!(queued.agents[0].status, "pending");
        assert_eq!(queued.agents[1].status, "completed");
        assert_eq!(queued.agents[1].output, "existing result");
        assert!(
            brief::worker_prompt(&queued, &queued.agents[0]).contains("Please explain the sources")
        );
        for index in 0..9 {
            store
                .chat_message(&t.id, Some("a"), &format!("queued-note-{index}"))
                .unwrap();
        }
        let mut batch = store.read(&t.id).unwrap();
        apply_queued_messages(&mut batch);
        let prompt = brief::worker_prompt(&batch, &batch.agents[0]);
        for index in 0..9 {
            assert!(prompt.contains(&format!("queued-note-{index}")));
        }
        drop(lease);
        store.save(&queued).unwrap();
        let mut cascaded = store
            .message(&t.id, Some("a"), "Revise the deliverable")
            .unwrap();
        apply_queued_messages(&mut cascaded);
        assert_eq!(cascaded.agents[1].status, "pending");
        drop(store);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn restore_snapshots_preserves_unmanaged_files_and_creates_undo() {
        let root = std::env::temp_dir().join(format!("aris-snapshots-{}", new_id()));
        fs::create_dir_all(&root).unwrap();
        let store = TeamStore::open(root.join(".aris/teams"), root.clone()).unwrap();
        let mut t = team(vec![agent("a", &[], &[])]);
        store.save(&t).unwrap();
        fs::write(root.join("unmanaged.txt"), "untouched").unwrap();
        t = store.checkpoint(&t.id, "empty").unwrap();
        let empty = t.checkpoints[0].id.clone();
        fs::write(root.join("result.txt"), "first").unwrap();
        t = store.checkpoint(&t.id, "first").unwrap();
        let first = t.checkpoints[1].id.clone();
        fs::write(root.join("result.txt"), "second").unwrap();
        t = store.restore(&t.id, &first).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("result.txt")).unwrap(),
            "first"
        );
        assert_eq!(t.checkpoints.last().unwrap().label, "Before restore (undo)");
        store.restore(&t.id, &empty).unwrap();
        assert!(!root.join("result.txt").exists());
        assert_eq!(
            fs::read_to_string(root.join("unmanaged.txt")).unwrap(),
            "untouched"
        );
        assert!(store.artifact_path("../outside").is_err());
        assert!(store.artifact_path(".git/config").is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
