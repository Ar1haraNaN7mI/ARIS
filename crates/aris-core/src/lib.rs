//! Core kernel: session log, agent loop, system prompt, CTM thought, self-learning.
//! This layer is immutable at runtime — agents may only mutate the outer layer.

mod agent_loop;
pub mod approvals;
pub mod bg;
pub mod builtin_tools;
mod coding_checks;
pub mod computer;
mod config;
pub mod credentials;
pub mod ctm;
pub mod execpolicy;
pub mod features;
pub mod harness;
pub mod hooks;
pub mod kei;
pub mod kei_balance;
pub mod learn;
pub mod learn_tools;
pub mod mcp;
mod mcp_batch;
mod mcp_catalog;
pub mod mcp_continuation;
mod mcp_rule_actions;
pub mod media;
pub mod memory_sync;
pub mod model_evidence;
pub mod model_profile;
pub mod model_usage;
pub mod permissions;
pub mod policy;
pub mod project_budget;
mod project_checks;
pub mod project_memory;
pub mod project_results;
pub mod projects;
mod public_reply;
pub use public_reply::only_data as is_standalone_json_reply;
mod report_calculate;
mod review_intents;
pub mod reviewer_policy;
pub mod reviewer_rules;
pub mod scheduler;
mod scientific_workflow;
pub use scientific_workflow::{
    append_scientific_workflow, is_context_followup, load_scientific_workflow,
};
mod session;
pub mod settings;
pub mod sim;
mod startup_profile;
pub mod synthesis;
mod system_prompt;
pub mod task;
pub mod templates;
pub mod tunnel;
pub mod verification;
pub mod web_crawl;
pub mod worker;
pub mod workflow_reviewer;

pub use agent_loop::{AgentEvent, AgentEventContext, AgentHandle, AgentLoop};
pub use approvals::{ApprovalQueue, ApprovalScope, DeniedAction, PendingApproval};
pub use aris_protocol::{
    CheckpointRecord, EventEnvelope, EventSource, GoalSpec, RetryPolicy, RunRecord, RunState,
    TaskRecord, TaskState, PROTOCOL_VERSION, SCHEMA_VERSION,
};
pub use bg::{BgJobInfo, BgTerminals};
pub use builtin_tools::register_builtin_tools;
pub use config::{AppConfig, StartupSection};
pub use credentials::{
    api_key_status, clear_api_key, load_api_key, resolve_api_key, resolve_api_key_for_backend,
    save_api_key,
};
pub use ctm::{ContinuousThought, CtmConfig, ThoughtSnapshot};
pub use execpolicy::{
    check_command, load_policy_file, merge_policies, strictest, ExecCheckResult, ExecDecision,
    ExecPolicyFile, ExecRule,
};
pub use features::{load_features, save_features, FeatureFlags, DEFAULT_FLAGS};
pub use hooks::{hooks_path, load_hooks, save_hooks, HookEntry, HooksConfig};
pub use kei::{load_kei_config, save_kei_config, KeiConfig, ModelFamily, ModelProfileConfig};
pub use learn::LearnStore;
pub use learn_tools::register_learn_tools;
pub use mcp::{load_mcp, save_mcp, McpConfig, McpServer, McpTransport};
pub use model_profile::{
    compact_tool_description, compact_tool_result, compact_tool_schema, infer_parameter_count_b,
    select_tools_for_query, ModelOptimizationConfig, ModelOptimizationMode, ModelPolicy,
    ModelProfile, SMALL_MODEL_THRESHOLD_B,
};
pub use permissions::{PermissionMode, PERMISSION_HELP};
pub use policy::{ApprovalPolicy, SandboxMode, APPROVAL_HELP, SANDBOX_HELP};
pub use scheduler::{SchedulerSnapshot, TaskScheduler};
pub use session::{Session, SessionEvent, SessionStore, SESSION_SCHEMA_VERSION};
pub use settings::{
    load_settings, personality_prompt, save_settings, CharacteristicLevel,
    PersonalityCharacteristics, SessionSettings, SettingsPatch, PERSONALITIES, PETS,
    STATUSLINE_FIELDS, THEMES, TITLE_FIELDS,
};
pub use startup_profile::{
    load_startup_profile, save_startup_profile, update_startup_profile, StartupProfile, VisualStyle,
};
pub use system_prompt::{SystemPromptBuilder, SECURITY_RESEARCH_PROMPT, WRITING_GUIDANCE};
pub use task::{
    EventStore, JsonlEventStore, TaskStore, TaskStoreSnapshot, TASK_SNAPSHOT_SCHEMA_VERSION,
};
pub use verification::{verify_goal, VerificationCheck, VerificationReport};
pub use worker::{RunLease, WorkerSupervisor};

use anyhow::Result;
use aris_llm::DeepSeekClient;
use aris_plugin::PluginRegistry;
use aris_skill::SkillCatalog;
use aris_tools::{DefaultPipeline, ToolRegistry};
use parking_lot::{Mutex, RwLock};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{mpsc, watch, Notify};

/// Shared runtime state owned by the core kernel.
pub struct Runtime {
    pub config: AppConfig,
    pub workspace_root: PathBuf,
    pub outer_home: PathBuf,
    pub workspace_outer: PathBuf,
    pub llm: Arc<DeepSeekClient>,
    kei_binding: Mutex<Option<kei::ChatBinding>>,
    kei_balances: kei_balance::Cache,
    pub tools: Arc<ToolRegistry>,
    pub pipeline: Arc<DefaultPipeline>,
    pub sessions: Arc<SessionStore>,
    pub prompt: Arc<RwLock<SystemPromptBuilder>>,
    pub learn: Arc<LearnStore>,
    pub project_memory: project_memory::ProjectMemory,
    pub(crate) reviewer_drain: tokio::sync::Mutex<()>,
    pub ctm: Arc<ContinuousThought>,
    pub skills: RwLock<Option<Arc<SkillCatalog>>>,
    pub plugins: RwLock<Option<Arc<PluginRegistry>>>,
    pub permissions: Arc<RwLock<PermissionMode>>,
    pub settings: Arc<RwLock<SessionSettings>>,
    pub features: RwLock<FeatureFlags>,
    pub mcp: RwLock<McpConfig>,
    pub hooks: RwLock<HooksConfig>,
    pub bg: Arc<BgTerminals>,
    pub computer: Arc<computer::ComputerController>,
    pub teams: Arc<harness::TeamStore>,
    pub approvals: Arc<ApprovalQueue>,
    /// Versioned append-only lifecycle events shared by all frontends.
    pub events: Arc<JsonlEventStore>,
    /// In-process wake-up for long-poll event consumers. Cross-process
    /// writers still use the bounded polling fallback in the app-server.
    pub event_notify: Arc<Notify>,
    /// In-memory task projection rebuilt from the durable event stream.
    pub tasks: Arc<TaskStore>,
    /// Worker lease manager for long-running task runs.
    pub workers: Arc<WorkerSupervisor>,
    /// Background durable task scheduler.
    pub scheduler: Arc<TaskScheduler>,
    /// Live agent controls keyed by durable task id.
    pub active_agents: Arc<Mutex<HashMap<String, AgentHandle>>>,
    /// Short-lived reservations covering the gap before a run record exists.
    pub task_reservations: Arc<Mutex<HashSet<String>>>,
}

enum RuntimeOpen<'a> {
    Host,
    Project(&'a Runtime),
    Inspection,
}

impl Runtime {
    pub fn bootstrap(
        config: AppConfig,
        workspace_root: PathBuf,
        llm: DeepSeekClient,
        tools: Arc<ToolRegistry>,
    ) -> Result<Arc<Self>> {
        Self::bootstrap_inner(config, workspace_root, llm, tools, RuntimeOpen::Host)
    }

    /// Load local task evidence without taking ownership of pending work,
    /// recovering approvals, binding credentials, or activating extensions.
    pub fn open_for_inspection(config: AppConfig, workspace_root: PathBuf) -> Result<Arc<Self>> {
        anyhow::ensure!(workspace_root.is_dir(), "项目文件夹不存在");
        let llm = DeepSeekClient::new(config.to_llm_config(String::new()))?;
        Self::bootstrap_inner(
            config,
            workspace_root,
            llm,
            Arc::new(ToolRegistry::new()),
            RuntimeOpen::Inspection,
        )
    }

    /// Open another workspace in an existing host. Tool bindings, teams, approvals
    /// and review queues belong to the workspace. The home ledger and all live
    /// handles belong to the host and must never be reopened or recovered here.
    /// Call start_scheduler after installing this project's tools and plugins.
    pub fn bootstrap_project(
        config: AppConfig,
        workspace_root: PathBuf,
        llm: DeepSeekClient,
        tools: Arc<ToolRegistry>,
        owner: &Runtime,
    ) -> Result<Arc<Self>> {
        anyhow::ensure!(
            !Arc::ptr_eq(&tools, &owner.tools),
            "each project needs its own tool registry"
        );
        Self::bootstrap_inner(
            config,
            workspace_root,
            llm,
            tools,
            RuntimeOpen::Project(owner),
        )
    }

    fn bootstrap_inner(
        config: AppConfig,
        workspace_root: PathBuf,
        llm: DeepSeekClient,
        tools: Arc<ToolRegistry>,
        mode: RuntimeOpen<'_>,
    ) -> Result<Arc<Self>> {
        let inspect = matches!(mode, RuntimeOpen::Inspection);
        let owner = match mode {
            RuntimeOpen::Project(host) => Some(host),
            _ => None,
        };
        let outer_home = match owner {
            Some(host) => host.outer_home.clone(),
            None => config.resolve_outer_home()?,
        };
        if !inspect {
            std::fs::create_dir_all(&workspace_root)?;
        }
        let workspace_root = dunce::canonicalize(workspace_root)?;
        let workspace_outer = workspace_root.join(&config.paths.workspace_outer);
        if !inspect {
            for directory in ["skills", "plugins", "meta", "sessions", "rules"] {
                std::fs::create_dir_all(outer_home.join(directory))?;
            }
            for directory in ["skills", "plugins"] {
                std::fs::create_dir_all(workspace_outer.join(directory))?;
            }
            media::register(&tools, &config, &workspace_root, &outer_home)?;
        }

        let pipeline = Arc::new(DefaultPipeline::new(tools.clone()));
        let project_memory = if inspect {
            project_memory::ProjectMemory::for_inspection(&outer_home, &workspace_root)?
        } else {
            project_memory::ProjectMemory::open(&outer_home, &workspace_root)?
        };
        let learn = Arc::new(if inspect {
            LearnStore::for_inspection(project_memory.home())
        } else {
            LearnStore::open(project_memory.home())
        });
        let (sessions, events, event_notify, tasks, workers, scheduler) = match owner {
            Some(host) => (
                Arc::new(host.sessions.project_view(workspace_root.clone())),
                host.events.clone(),
                host.event_notify.clone(),
                host.tasks.clone(),
                host.workers.clone(),
                host.scheduler.clone(),
            ),
            None => {
                let dir = outer_home.join("sessions");
                let sessions = Arc::new(if inspect {
                    SessionStore::for_inspection(dir, workspace_root.clone())
                } else {
                    SessionStore::for_workspace(dir, workspace_root.clone())
                });
                let path = outer_home.join("events/events.jsonl");
                let (events, tasks) = if inspect {
                    let events = Arc::new(JsonlEventStore::for_inspection(path));
                    let tasks =
                        TaskStore::for_inspection(events.clone(), &workspace_outer.join("teams"));
                    (events, Arc::new(tasks))
                } else {
                    let events = Arc::new(JsonlEventStore::open(path)?);
                    if let Err(err) = recover_unresolved_approvals(&events) {
                        tracing::warn!(error = %err, "failed to recover approval events");
                    }
                    let tasks = TaskStore::open_with_snapshot(
                        events.clone(),
                        outer_home.join("events/tasks.snapshot.json"),
                    )?;
                    (events, Arc::new(tasks))
                };
                let event_notify = Arc::new(Notify::new());
                tasks.set_event_notifier(event_notify.clone());
                let workers = Arc::new(WorkerSupervisor::local_default(
                    tasks.clone(),
                    std::time::Duration::from_secs(config.agent.worker_heartbeat_secs.max(1)),
                    std::time::Duration::from_secs(config.agent.worker_stale_secs.max(2)),
                ));
                let scheduler = Arc::new(TaskScheduler::new(
                    tasks.clone(),
                    !inspect && config.agent.scheduler_enabled,
                    std::time::Duration::from_secs(config.agent.scheduler_poll_secs.max(1)),
                    config.agent.scheduler_max_concurrency.max(1),
                ));
                (sessions, events, event_notify, tasks, workers, scheduler)
            }
        };
        let prompt = Arc::new(RwLock::new(SystemPromptBuilder::default_sections()));
        let ctm = Arc::new(ContinuousThought::new(config.ctm.clone(), learn.clone()));
        // One settings document and one lock per host. A new workspace must
        // also inherit command-line overrides that have never been persisted.
        let shared_settings = owner
            .map(|host| host.settings.clone())
            .unwrap_or_else(|| Arc::new(RwLock::new(load_settings(&outer_home))));
        let settings = shared_settings.read().clone();
        settings.validate()?;
        learn.set_enabled(
            config.learn.enabled && settings.memory_inject,
            config.learn.enabled && settings.memory_generate,
        );
        let permissions = owner
            .map(|host| host.permissions.clone())
            .unwrap_or_else(|| Arc::new(RwLock::new(settings.permissions)));
        let features = load_features(&outer_home);
        let mcp = load_mcp(&outer_home);
        let hooks = load_hooks(&outer_home);
        let computer = Arc::new(computer::ComputerController::new(outer_home.clone()));
        let teams = Arc::new(harness::TeamStore::from_directory(
            workspace_outer.join("teams"),
            workspace_root.clone(),
            !inspect,
        )?);

        let runtime = Arc::new(Self {
            config,
            workspace_root,
            outer_home,
            workspace_outer,
            llm: Arc::new(llm),
            kei_binding: Mutex::new(None),
            kei_balances: kei_balance::Cache::default(),
            tools,
            pipeline,
            sessions,
            prompt,
            learn,
            project_memory,
            reviewer_drain: tokio::sync::Mutex::new(()),
            ctm,
            skills: RwLock::new(None),
            plugins: RwLock::new(None),
            permissions,
            settings: shared_settings,
            features: RwLock::new(features),
            mcp: RwLock::new(mcp),
            hooks: RwLock::new(hooks),
            bg: Arc::new(BgTerminals::new()),
            computer,
            teams,
            approvals: Arc::new(ApprovalQueue::new()),
            events,
            event_notify,
            tasks,
            workers,
            scheduler,
            active_agents: owner
                .map(|host| host.active_agents.clone())
                .unwrap_or_default(),
            task_reservations: owner
                .map(|host| host.task_reservations.clone())
                .unwrap_or_default(),
        });
        runtime.teams.attach_runtime(&runtime);
        if inspect {
            return Ok(runtime);
        }
        if owner.is_none() {
            runtime.scheduler.attach_runtime(&runtime);
        }
        tunnel::register(&runtime);
        project_memory::register(&runtime);
        project_results::register(&runtime);

        runtime
            .prompt
            .write()
            .set_security_research_mode(settings.security_research_mode);

        if let Some(model) = &settings.model {
            runtime.llm.set_model(model.clone());
        }
        if let Some(thinking) = settings.thinking {
            runtime.llm.set_thinking(thinking);
        }
        runtime.apply_model_service(&settings);
        if let Ok(kei) = kei::load_kei_config(&runtime.outer_home, &runtime.config.kei) {
            runtime.refresh_kei_chat(&kei);
        }
        runtime.sync_personalization();

        runtime.sync_model_optimization();
        runtime.sync_computer_tools(settings.computer_enabled);
        web_crawl::register(&runtime.tools);
        mcp_catalog::register(&runtime.tools);
        mcp_continuation::register(&runtime);
        runtime.teams.reconcile_tasks(&runtime.tasks)?;
        if owner.is_none() {
            match runtime.workers.recover_stale_runs() {
                Ok(recovered) => {
                    for run in recovered {
                        runtime.review_recovered_task(&run.task_id);
                    }
                }
                Err(err) => tracing::warn!(error = %err, "failed to recover stale worker runs"),
            }
        }
        review_intents::recover(&runtime)?;

        Ok(runtime)
    }

    /// Start the local scheduler after tools/plugins have been attached.
    pub fn start_scheduler(self: &Arc<Self>) {
        self.scheduler.attach_project(self);
        self.scheduler.start();
        self.start_pending_reviews();
    }

    fn start_pending_reviews(self: &Arc<Self>) {
        let runtime = self.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                runtime.wait_for_reviews().await;
            });
        }
    }

    /// Flush queued reviews before a short-lived host tears down its Tokio runtime.
    pub async fn wait_for_reviews(&self) {
        if let Err(error) = workflow_reviewer::drain(self).await {
            tracing::warn!(%error, "workflow reviewer queue could not be drained");
        }
    }

    pub(crate) fn review_queued(self: &Arc<Self>, review: Result<String>) {
        match review {
            Ok(id) if !id.is_empty() => self.start_pending_reviews(),
            Err(error) => tracing::warn!(%error, "could not enqueue workflow review"),
            _ => {}
        }
    }

    pub fn review_team_completion(self: &Arc<Self>, team: &harness::Team) {
        let result = workflow_reviewer::enqueue_team(self, team);
        if result.is_ok() {
            review_intents::ack_team(self, team);
        }
        self.review_queued(result);
    }

    /// Recovery may requeue an interrupted attempt. Only settled tasks have a
    /// workflow to review, and team-owned attempts are reviewed by their coordinator.
    fn review_recovered_task(self: &Arc<Self>, id: &str) {
        if let Some(task) = self.tasks.task(id) {
            if matches!(
                task.state,
                TaskState::Completed | TaskState::Failed | TaskState::Cancelled
            ) && task.owner.is_none()
            {
                if let Some(session) = &task.session_id {
                    // Recovery is home-wide, while each review reads the
                    // original project's files and writes its local journal.
                    let Some(runtime) = self.scheduler.runtime_for_task(self, &task) else {
                        return;
                    };
                    if let Some(run) = self.tasks.latest_run_for_task(id) {
                        if review_intents::has_turn(&runtime, &run.id) {
                            review_intents::recover_turn(&runtime, &run.id);
                            return;
                        }
                    }
                    runtime.review_queued(workflow_reviewer::enqueue_task(&runtime, id, session));
                }
            }
        }
    }

    pub fn stop_scheduler(&self) {
        self.scheduler.stop();
    }

    /// Asynchronously stop the scheduler and wait until its polling task has
    /// exited. This is useful for service shutdown/restart boundaries where a
    /// synchronous signal alone could overlap a newly started loop.
    pub async fn stop_scheduler_and_wait(&self) {
        self.scheduler.stop_and_wait().await;
    }

    pub fn register_agent_handle(&self, task_id: impl Into<String>, handle: AgentHandle) {
        self.active_agents.lock().insert(task_id.into(), handle);
    }

    pub fn reserve_task(&self, task_id: impl Into<String>) {
        self.task_reservations.lock().insert(task_id.into());
    }

    pub fn release_task_reservation(&self, task_id: &str) {
        self.task_reservations.lock().remove(task_id);
    }

    pub fn is_task_reserved(&self, task_id: &str) -> bool {
        self.task_reservations.lock().contains(task_id)
    }

    pub fn clear_agent_handle(&self, task_id: &str) {
        self.active_agents.lock().remove(task_id);
    }

    pub fn cancel_active_task(&self, task_id: &str) -> bool {
        let Some(handle) = self.active_agents.lock().get(task_id).cloned() else {
            return false;
        };
        handle.cancel();
        true
    }

    /// An idle, previously executed task has no live AgentLoop to publish its final review.
    pub fn cancel_task(self: &Arc<Self>, task_id: &str) -> Result<TaskRecord> {
        let active = self.cancel_active_task(task_id);
        if !active {
            if let (Some(task), Some(run)) = (
                self.tasks.task(task_id),
                self.tasks.latest_run_for_task(task_id),
            ) {
                review_intents::stage_idle_cancel(self, &task, &run)?;
            } else {
                return review_intents::finish_before_start(
                    self,
                    task_id,
                    TaskState::Cancelled,
                    "cancelled before an agent run started",
                );
            }
        }
        let task = self.tasks.transition_task(task_id, TaskState::Cancelled)?;
        if !active && self.tasks.latest_run_for_task(task_id).is_some() {
            self.review_recovered_task(task_id);
        }
        Ok(task)
    }

    pub fn pause_active_task(&self, task_id: &str) -> bool {
        let Some(handle) = self.active_agents.lock().get(task_id).cloned() else {
            return false;
        };
        handle.pause();
        true
    }

    pub fn attach_skills(&self, skills: Arc<SkillCatalog>) {
        *self.skills.write() = Some(skills);
    }

    pub fn attach_plugins(&self, plugins: Arc<PluginRegistry>) {
        *self.plugins.write() = Some(plugins);
    }

    pub fn set_permissions(&self, mode: PermissionMode) -> anyhow::Result<()> {
        self.commit_settings(SettingsPatch::default(), Some(mode))?;
        Ok(())
    }

    pub fn set_approval(&self, policy: ApprovalPolicy) -> anyhow::Result<()> {
        self.update_settings(SettingsPatch {
            approval: Some(policy),
            ..Default::default()
        })?;
        Ok(())
    }

    pub fn set_sandbox(&self, mode: SandboxMode) -> anyhow::Result<()> {
        self.update_settings(SettingsPatch {
            sandbox: Some(mode),
            ..Default::default()
        })?;
        Ok(())
    }

    pub fn persist_settings(&self) -> anyhow::Result<()> {
        let mut s = self.settings.write();
        s.computer_enabled = load_settings(&self.outer_home).computer_enabled;
        save_settings(&self.outer_home, &s)?;
        self.apply_personalization(&s);
        self.sync_computer_tools(s.computer_enabled);
        Ok(())
    }

    /// Save a validated settings update before changing the live runtime.
    /// Holding the settings lock prevents concurrent patches losing fields.
    pub fn update_settings(&self, patch: SettingsPatch) -> Result<SessionSettings> {
        self.commit_settings(patch, None)
    }

    fn commit_settings(
        &self,
        patch: SettingsPatch,
        permission: Option<PermissionMode>,
    ) -> Result<SessionSettings> {
        let mut settings = self.settings.write();
        let mut next = settings.clone();
        if let Some(mode) = permission {
            next.permissions = mode;
        }
        if patch.computer_enabled.is_none() {
            next.computer_enabled = load_settings(&self.outer_home).computer_enabled;
        }
        patch.clone().apply(&mut next)?;
        save_settings(&self.outer_home, &next)?;
        *self.permissions.write() = next.permissions;
        *settings = next.clone();
        self.apply_settings_patch(&patch, &next);
        for project in self.scheduler.loaded_projects() {
            if !std::ptr::eq(project.as_ref(), self) {
                project.apply_settings_patch(&patch, &next);
            }
        }
        Ok(next)
    }

    // Apply shared preferences through each workspace's own clients and tool
    // registry. Unrelated changes must not reset its selected KEI profile.
    fn apply_settings_patch(&self, patch: &SettingsPatch, next: &SessionSettings) {
        self.detach_changed_kei_profile(patch);
        if let Some(model) = next.model.as_ref().filter(|_| patch.model.is_some()) {
            self.set_model(model.clone());
        }
        if let Some(thinking) = patch.thinking {
            self.llm.set_thinking(thinking);
        }
        if let Some(enabled) = patch.send_local_api_key {
            self.llm.set_send_local_api_key(enabled);
        }
        if let Some(backend) = patch.backend {
            self.llm.set_backend(backend);
        }
        if let Some(url) = next.base_url.as_ref().filter(|_| patch.base_url.is_some()) {
            self.llm.set_base_url(url.clone());
        }
        if let Some(temperature) = patch.temperature {
            self.llm.set_temperature(temperature);
        }
        if let Some(max_tokens) = patch.max_tokens {
            self.llm.set_max_tokens(max_tokens);
        }
        self.prompt
            .write()
            .set_security_research_mode(next.security_research_mode);
        self.apply_personalization(next);
        self.sync_computer_tools(next.computer_enabled);
    }

    pub fn sync_personalization(&self) {
        self.apply_personalization(&self.settings.read());
    }

    fn apply_model_service(&self, settings: &SessionSettings) {
        if let Some(enabled) = settings.send_local_api_key {
            self.llm.set_send_local_api_key(enabled);
        }
        if let Some(backend) = settings.backend {
            self.llm.set_backend(backend);
        }
        if let Some(base_url) = &settings.base_url {
            self.llm.set_base_url(base_url.clone());
        }
        if let Some(temperature) = settings.temperature {
            self.llm.set_temperature(temperature);
        }
        if let Some(max_tokens) = settings.max_tokens {
            self.llm.set_max_tokens(max_tokens);
        }
    }

    fn apply_personalization(&self, settings: &SessionSettings) {
        let inject = self.config.learn.enabled && settings.memory_inject;
        self.learn.set_enabled(
            inject,
            self.config.learn.enabled && settings.memory_generate,
        );
        let mut prompt = self.prompt.write();
        prompt.set_section("personality", settings.personalization_prompt());
        prompt.set_section("custom_instructions", settings.custom_instructions.clone());
        if !inject {
            prompt.set_section("learn", "");
            prompt.set_section("continuous_thought", "");
        }
    }

    pub fn persist_features(&self) -> anyhow::Result<()> {
        let f = self.features.read().clone();
        save_features(&self.outer_home, &f)?;
        Ok(())
    }

    pub fn persist_mcp(&self) -> anyhow::Result<()> {
        let m = self.mcp.read().clone();
        save_mcp(&self.outer_home, &m)?;
        Ok(())
    }

    pub fn persist_hooks(&self) -> anyhow::Result<()> {
        let h = self.hooks.read().clone();
        save_hooks(&self.outer_home, &h)?;
        Ok(())
    }

    /// Append a protocol event without making callers depend on the concrete
    /// JSONL backend.  Lifecycle paths may intentionally ignore the returned
    /// error after emitting a user-facing error; callers that need a hard
    /// durability boundary should propagate it.
    pub fn record_event(&self, event: EventEnvelope) -> anyhow::Result<EventEnvelope> {
        let persisted = self.events.append(event)?;
        self.event_notify.notify_waiters();
        Ok(persisted)
    }

    pub fn record_system_event<T: serde::Serialize>(
        &self,
        event_type: impl Into<String>,
        payload: &T,
    ) -> anyhow::Result<EventEnvelope> {
        let event =
            EventEnvelope::from_serializable(event_type, payload)?.with_source(EventSource::Core);
        self.record_event(event)
    }

    pub fn set_personality(&self, name: &str) -> anyhow::Result<()> {
        self.update_settings(SettingsPatch {
            personality: Some(name.to_string()),
            ..Default::default()
        })?;
        Ok(())
    }

    /// Switch the active model and immediately refresh the small-model prompt
    /// section. Persisting the user preference remains the caller's choice,
    /// matching the existing CLI/TUI settings flow.
    pub fn set_model(&self, model: impl Into<String>) {
        self.llm.set_model(model);
        self.sync_model_optimization();
    }

    /// Switch an OpenAI-compatible backend. If the current URL is still the
    /// built-in DeepSeek default, move to the backend's local preset; an
    /// explicitly configured URL is preserved.
    pub fn set_backend(&self, backend: aris_llm::LlmBackend) {
        let current = self.llm.config();
        let current_url = current.base_url.trim_end_matches('/');
        let current_is_preset = current_url
            == current.backend.default_base_url().trim_end_matches('/')
            || current_url == "https://api.deepseek.com";
        if current_is_preset {
            self.llm.set_base_url(backend.default_base_url());
        }
        self.llm.set_backend(backend);
    }

    /// Compute the active model-size policy from the current model id and
    /// refresh the model-facing prompt section. The request budgets themselves
    /// are read by the agent loop for each turn, so changing `/model` takes
    /// effect without restarting the process.
    pub fn model_profile(&self) -> ModelProfile {
        let mut optimization = self.config.llm.optimization.clone();
        if let Ok(value) = std::env::var("ARIS_MODEL_OPTIMIZATION") {
            if let Ok(mode) = value.parse() {
                optimization.mode = mode;
            }
        }
        if let Ok(value) = std::env::var("ARIS_MODEL_SIZE_B") {
            if let Ok(size) = value.trim().parse::<f32>() {
                if size.is_finite() && size > 0.0 {
                    optimization.parameter_count_b = Some(size);
                }
            }
        }
        ModelProfile::for_model(self.llm.config().model, &optimization)
    }

    pub fn sync_model_optimization(&self) -> ModelProfile {
        let profile = self.model_profile();
        self.prompt
            .write()
            .set_model_optimization(profile.prompt_section());
        profile
    }

    /// Toggle the model-facing authorized security-research directive. This
    /// never bypasses tool permissions, sandbox checks, approvals, or audit
    /// events.
    pub fn set_security_research_mode(&self, enabled: bool) -> anyhow::Result<()> {
        self.update_settings(SettingsPatch {
            security_research_mode: Some(enabled),
            ..Default::default()
        })?;
        Ok(())
    }

    /// Resolve a pending approval from the TUI (y/n).
    pub fn resolve_approval(&self, allow: bool) {
        if let Some(request) = self.approvals.resolve_next_entry(allow) {
            self.record_approval_resolved(
                &request,
                allow,
                if allow { "approved" } else { "denied" },
            );
        }
    }

    /// Resolve a specific pending approval. This is the preferred API for
    /// frontends that can preserve request ids while multiple runs wait.
    pub fn resolve_approval_request(&self, request_id: &str, allow: bool) -> bool {
        let Some(request) = self.approvals.resolve_entry(request_id, allow) else {
            return false;
        };
        self.record_approval_resolved(&request, allow, if allow { "approved" } else { "denied" });
        true
    }

    /// Ask the UI to approve a tool; returns false if denied / cancelled / timed out.
    pub async fn request_tool_approval(
        &self,
        event_tx: &mpsc::Sender<AgentEvent>,
        call_id: &str,
        name: &str,
        summary: &str,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> bool {
        self.request_tool_approval_scoped(
            event_tx,
            call_id,
            name,
            summary,
            ApprovalScope::default(),
            cancel_rx,
        )
        .await
    }

    /// Ask the UI to approve a tool while preserving durable task/run
    /// correlation. Every request is independently resolvable, cancellable,
    /// and auditable in the protocol event stream.
    pub async fn request_tool_approval_scoped(
        &self,
        event_tx: &mpsc::Sender<AgentEvent>,
        call_id: &str,
        name: &str,
        summary: &str,
        scope: ApprovalScope,
        cancel_rx: &mut watch::Receiver<bool>,
    ) -> bool {
        let request = PendingApproval::new(
            call_id,
            name,
            summary,
            scope.task_id.as_deref(),
            scope.run_id.as_deref(),
        );
        let request_id = request.request_id.clone();
        let reply = self.approvals.enqueue(request.clone());
        self.record_approval_requested(&request);

        if event_tx
            .send(AgentEvent::ApprovalNeeded {
                request_id: request_id.clone(),
                call_id: call_id.to_string(),
                name: name.to_string(),
                summary: summary.to_string(),
            })
            .await
            .is_err()
        {
            if self.approvals.cancel(&request_id).is_some() {
                self.record_approval_resolved(&request, false, "event_channel_closed");
            }
            return false;
        }

        let outcome: Result<bool, &'static str> = tokio::select! {
            result = reply => Ok(result.unwrap_or(false)),
            _ = wait_for_cancel(cancel_rx) => Err("cancelled"),
            _ = tokio::time::sleep(std::time::Duration::from_secs(
                self.config.agent.approval_timeout_secs.max(1),
            )) => Err("timed_out"),
        };

        match outcome {
            Ok(allow) => {
                self.record_approval_resolved(
                    &request,
                    allow,
                    if allow { "approved" } else { "denied" },
                );
                allow
            }
            Err(reason) => {
                if self.approvals.cancel(&request_id).is_some() {
                    self.record_approval_resolved(&request, false, reason);
                }
                false
            }
        }
    }

    fn record_approval_requested(&self, request: &PendingApproval) {
        let mut event =
            EventEnvelope::new("approval.requested", json!(request)).with_source(EventSource::Core);
        if let Some(task_id) = &request.task_id {
            event = event.with_task(task_id.clone());
        }
        if let Some(run_id) = &request.run_id {
            event = event.with_run(run_id.clone());
        }
        if let Err(err) = self.record_event(event) {
            tracing::warn!(error = %err, request_id = %request.request_id, "failed to persist approval request");
        }
    }

    fn record_approval_resolved(&self, request: &PendingApproval, allow: bool, reason: &str) {
        let source = if matches!(reason, "approved" | "denied") {
            EventSource::User
        } else {
            EventSource::System
        };
        let mut event = EventEnvelope::new(
            "approval.resolved",
            json!({
                "request": request,
                "allow": allow,
                "reason": reason,
            }),
        )
        .with_source(source);
        if let Some(task_id) = &request.task_id {
            event = event.with_task(task_id.clone());
        }
        if let Some(run_id) = &request.run_id {
            event = event.with_run(run_id.clone());
        }
        if let Err(err) = self.record_event(event) {
            tracing::warn!(error = %err, request_id = %request.request_id, "failed to persist approval resolution");
        }
    }
}

async fn wait_for_cancel(cancel_rx: &mut watch::Receiver<bool>) {
    if *cancel_rx.borrow() {
        return;
    }
    loop {
        if cancel_rx.changed().await.is_err() {
            return;
        }
        if *cancel_rx.borrow() {
            return;
        }
    }
}

fn recover_unresolved_approvals(events: &JsonlEventStore) -> anyhow::Result<usize> {
    let mut pending = HashMap::<String, PendingApproval>::new();
    for event in events.read_all()? {
        match event.event_type.as_str() {
            "approval.requested" => {
                if let Ok(request) = event.payload_as::<PendingApproval>() {
                    pending.insert(request.request_id.clone(), request);
                }
            }
            "approval.resolved" | "approval.recovered" => {
                let request = event
                    .payload
                    .get("request")
                    .cloned()
                    .and_then(|value| serde_json::from_value::<PendingApproval>(value).ok());
                if let Some(request) = request {
                    pending.remove(&request.request_id);
                }
            }
            _ => {}
        }
    }

    let mut requests: Vec<_> = pending.into_values().collect();
    requests.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.request_id.cmp(&right.request_id))
    });
    let mut recovered = 0;
    for request in requests {
        let mut event = EventEnvelope::new(
            "approval.recovered",
            json!({
                "request": &request,
                "allow": false,
                "reason": "runtime_restarted",
            }),
        )
        .with_source(EventSource::Scheduler);
        if let Some(task_id) = &request.task_id {
            event = event.with_task(task_id.clone());
        }
        if let Some(run_id) = &request.run_id {
            event = event.with_run(run_id.clone());
        }
        events.append(event)?;
        recovered += 1;
    }
    Ok(recovered)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) struct RuntimeFixture {
        pub runtime: Arc<Runtime>,
        root: PathBuf,
    }

    impl RuntimeFixture {
        pub(crate) fn new(settings: SessionSettings, learn_enabled: bool) -> Self {
            let root =
                std::env::temp_dir().join(format!("aris-personalization-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            let root = root.canonicalize().unwrap();
            let mut config = AppConfig::builtin_default();
            config.paths.outer_home = root.join("outer").display().to_string();
            config.agent.scheduler_enabled = false;
            config.learn.enabled = learn_enabled;
            config.ctm.enabled = false;
            save_settings(&root.join("outer"), &settings).unwrap();
            let llm = DeepSeekClient::new(config.to_llm_config(String::new())).unwrap();
            let runtime = Runtime::bootstrap(
                config,
                root.join("workspace"),
                llm,
                Arc::new(ToolRegistry::new()),
            )
            .unwrap();
            Self { runtime, root }
        }
    }

    impl Drop for RuntimeFixture {
        fn drop(&mut self) {
            assert_eq!(
                self.root.parent(),
                Some(std::env::temp_dir().canonicalize().unwrap().as_path())
            );
            assert!(self
                .root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("aris-personalization-"));
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[tokio::test]
    async fn personalization_updates_prompt_and_persisted_settings_at_boot_and_live() {
        let mut settings = SessionSettings::default();
        settings.custom_instructions = "Respond in fixture language.".into();
        settings.characteristics.emoji = CharacteristicLevel::Less;
        let fixture = RuntimeFixture::new(settings, true);
        let runtime = &fixture.runtime;
        assert!(runtime
            .prompt
            .read()
            .render()
            .contains("Respond in fixture language."));
        assert!(runtime.prompt.read().render().contains("Avoid emoji."));
        runtime
            .learn
            .record_tool_outcome("prior memory", "shell", true, "remember fixture note");
        runtime
            .prompt
            .write()
            .set_section("learn", runtime.learn.prompt_section("prior memory"));
        let updated = runtime
            .update_settings(SettingsPatch {
                custom_instructions: Some("Use the updated instruction.".into()),
                characteristics: Some(PersonalityCharacteristics {
                    warmth: CharacteristicLevel::More,
                    ..Default::default()
                }),
                memory_inject: Some(false),
                memory_generate: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(updated.custom_instructions, "Use the updated instruction.");
        let prompt = runtime.prompt.read().render();
        assert!(prompt.contains("Use the updated instruction."));
        assert!(prompt.contains("warmer, more considerate"));
        assert!(
            !prompt.contains("Respond in fixture language.")
                && !prompt.contains("remember fixture note")
                && !prompt.contains("Avoid emoji.")
        );
        assert!(runtime.learn.recall("prior memory", 5).is_empty());
        runtime
            .learn
            .record_task_outcome("task", "run", "new memory", 1, true, "ignored");
        assert!(runtime.learn.feedback().is_empty());
        let saved = load_settings(&runtime.outer_home);
        assert_eq!(saved.custom_instructions, updated.custom_instructions);
        assert_eq!(saved.characteristics, updated.characteristics);
        assert!(!saved.memory_generate && !saved.memory_inject);
    }

    #[tokio::test]
    async fn invalid_or_failed_settings_save_does_not_change_runtime() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let runtime = &fixture.runtime;
        let before = runtime.prompt.read().render();
        assert!(runtime
            .update_settings(SettingsPatch {
                custom_instructions: Some("invalid\0control".into()),
                ..Default::default()
            })
            .is_err());
        assert_eq!(runtime.prompt.read().render(), before);
        let path = settings::settings_path(&runtime.outer_home);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let model = runtime.llm.config().model;
        assert!(runtime
            .update_settings(SettingsPatch {
                model: Some("uncommitted-model".into()),
                custom_instructions: Some("not persisted".into()),
                ..Default::default()
            })
            .is_err());
        assert_eq!(runtime.llm.config().model, model);
        assert!(runtime.settings.read().custom_instructions.is_empty());
        assert_eq!(runtime.prompt.read().render(), before);
    }

    #[tokio::test]
    async fn project_preference_updates_keep_host_permissions_and_local_memory_policy() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let host = &fixture.runtime;
        let mut config = host.config.clone();
        config.learn.enabled = false;
        let llm = DeepSeekClient::new(config.to_llm_config(String::new())).unwrap();
        let project = Runtime::bootstrap_project(
            config,
            fixture.root.join("second-project"),
            llm,
            Arc::new(ToolRegistry::new()),
            host,
        )
        .unwrap();
        assert!(Arc::ptr_eq(&project.settings, &host.settings));
        assert!(Arc::ptr_eq(&project.permissions, &host.permissions));
        assert!(!Arc::ptr_eq(&project.tools, &host.tools));
        assert!(!Arc::ptr_eq(&project.approvals, &host.approvals));
        host.set_sandbox(SandboxMode::ReadOnly).unwrap();
        project
            .update_settings(SettingsPatch {
                model: Some("project-model".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(*project.permissions.read(), PermissionMode::ReadOnly);
        assert_eq!(host.settings.read().model.as_deref(), Some("project-model"));
        let saved = load_settings(&host.outer_home);
        assert_eq!(saved.permissions, PermissionMode::ReadOnly);
        assert_eq!(saved.sandbox, SandboxMode::ReadOnly);
        assert!(host.learn.generation_enabled());
        assert!(!project.learn.generation_enabled());
    }

    #[tokio::test]
    async fn disabled_learning_config_overrides_enabled_memory_preferences() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), false);
        fixture
            .runtime
            .learn
            .record_tool_outcome("not saved", "shell", true, "ignored");
        assert!(fixture.runtime.learn.list().episodes.is_empty());
        assert!(fixture.runtime.learn.prompt_section("not saved").is_empty());
    }

    #[tokio::test]
    async fn inspection_leaves_approvals_partial_logs_and_learning_weights_untouched() {
        use std::{fs, io::Write};
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let rt = &fixture.runtime;
        let request = PendingApproval::new("inbox", "shell", "{}", Some("task"), Some("run"));
        rt.events
            .append(EventEnvelope::new("approval.requested", json!(request)))
            .unwrap();
        let log = rt.events.path();
        fs::OpenOptions::new()
            .append(true)
            .open(log)
            .unwrap()
            .write_all(b"{\"partial")
            .unwrap();
        let before = fs::read(log).unwrap();
        let weights = rt.project_memory.home().join("meta/learn-weights.json");
        fs::write(&weights, b"private checkpoint").unwrap();
        let view =
            Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
        let report = synthesis::impact::review_inbox(&view).unwrap();
        assert!(report.notes.is_empty() && report.teams.is_empty() && !report.incomplete);
        assert!(view
            .events
            .read_all()
            .unwrap()
            .iter()
            .any(|e| e.event_type == "approval.requested"));
        assert!(view
            .events
            .append(EventEnvelope::new("unexpected", json!({})))
            .is_err());
        assert_eq!(fs::read(log).unwrap(), before);
        assert_eq!(fs::read(weights).unwrap(), b"private checkpoint");
        // A complete malformed log record invalidates the task proof, but
        // should not take the independent pending decisions offline.
        let note = rt.project_memory.save("政策", "现行文本", None).unwrap();
        rt.project_memory
            .propose(
                project_memory::ProposalInput {
                    id: note.id.clone(),
                    updated_at: note.updated_at.to_rfc3339(),
                    name: "新版".into(),
                    title: note.title,
                    content: "修订文本".into(),
                    proposal_id: None,
                    version: None,
                },
                project_memory::Actor::user("panel"),
            )
            .unwrap();
        fs::write(log, b"corrupted event\n").unwrap();
        let damaged =
            Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
        let partial = synthesis::impact::review_inbox(&damaged).unwrap();
        assert!(partial.incomplete && !partial.warnings.is_empty());
        assert_eq!(partial.proposals[0].entry_id, note.id);
        assert!(partial.teams.is_empty());
        assert_eq!(fs::read(log).unwrap(), b"corrupted event\n");
        let empty = fixture.root.join("empty");
        fs::create_dir(&empty).unwrap();
        let other = Runtime::open_for_inspection(rt.config.clone(), empty.clone()).unwrap();
        assert!(synthesis::impact::review_inbox(&other)
            .unwrap()
            .teams
            .is_empty());
        assert!(!other.project_memory.home().exists());
        assert!(fs::read_dir(empty).unwrap().next().is_none());
    }

    #[test]
    fn unresolved_approval_is_recovered_once() {
        let dir = std::env::temp_dir().join(format!("aris-p1-approval-{}", uuid::Uuid::new_v4()));
        let path = dir.join("events.jsonl");
        let events = JsonlEventStore::open(&path).expect("open events");
        let request = PendingApproval::new("call-1", "shell", "{}", Some("task-1"), Some("run-1"));
        events
            .append(EventEnvelope::new("approval.requested", json!(request)))
            .expect("append request");
        assert_eq!(recover_unresolved_approvals(&events).expect("recover"), 1);
        assert_eq!(
            recover_unresolved_approvals(&events).expect("recover again"),
            0
        );
        let recovered = events
            .read_all()
            .expect("read events")
            .into_iter()
            .filter(|event| event.event_type == "approval.recovered")
            .count();
        assert_eq!(recovered, 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}
