use crate::project_memory::RecallQuery;
use crate::session::{Session, SessionEvent};
use crate::task::EventStore;
use crate::verification::{verify_goal_with_outputs, LocalOutputs, LOCAL_ARTIFACT};
use crate::worker::RunLease;
use crate::{compact_tool_description, compact_tool_schema};
use crate::{ApprovalScope, Runtime};
use anyhow::Context;
use aris_llm::{FinishReason, LlmEvent, LlmRequestOptions, ToolFunctionSpec, ToolSpec};
use aris_protocol::{
    CheckpointRecord, EventEnvelope, EventSource, GoalSpec, RetryPolicy, RunState, TaskRecord,
    TaskState,
};
use aris_tools::{ToolCall, ToolContext};
use chrono::Utc;
use parking_lot::RwLock;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum AgentEvent {
    TurnStarted(String),
    TurnEnded(String),
    TextDelta(String),
    ReasoningDelta(String),
    ThoughtTick {
        t: usize,
        note: String,
    },
    ToolStarted {
        name: String,
        call_id: String,
        action: Option<&'static str>,
    },
    ToolFinished {
        name: String,
        call_id: String,
        ok: bool,
        preview: String,
    },
    /// Codex on-request / untrusted: wait for human y/n before running the tool.
    ApprovalNeeded {
        request_id: String,
        call_id: String,
        name: String,
        summary: String,
    },
    Error(String),
    Done,
}

/// Correlation context for events emitted to a frontend transport.
///
/// The live UI event enum intentionally stays compact for existing TUI
/// callers.  This context lets CLI, App Server, and MCP adapters project the
/// same event into the versioned protocol envelope without duplicating the
/// execution loop.
#[derive(Debug, Clone, Default)]
pub struct AgentEventContext {
    pub session_id: Option<String>,
    pub task_id: Option<String>,
    pub run_id: Option<String>,
    pub turn_id: Option<String>,
    pub step_id: Option<String>,
}

impl AgentEventContext {
    pub fn for_session(session_id: impl Into<String>) -> Self {
        Self {
            session_id: Some(session_id.into()),
            ..Self::default()
        }
    }
}

impl AgentEvent {
    /// Convert a live agent event to the stable transport envelope.
    ///
    /// `sequence` is assigned by the event store when the adapter persists the
    /// envelope.  A zero sequence therefore means a live event could not be
    /// persisted, while the schema and correlation fields remain available to
    /// the caller.
    pub fn to_protocol_event(&self, context: &AgentEventContext) -> EventEnvelope {
        let (event_type, source, payload) = match self {
            Self::TurnStarted(id) => (
                "agent.turn_started",
                EventSource::Core,
                json!({"turn_id": id}),
            ),
            Self::TurnEnded(id) => (
                "agent.turn_ended",
                EventSource::Core,
                json!({"turn_id": id}),
            ),
            Self::TextDelta(text) => (
                "agent.text_delta",
                EventSource::Model,
                json!({"text": text}),
            ),
            Self::ReasoningDelta(text) => (
                "agent.reasoning_delta",
                EventSource::Model,
                json!({"text": text}),
            ),
            Self::ThoughtTick { t, note } => (
                "agent.thought_tick",
                EventSource::Core,
                json!({"t": t, "note": note}),
            ),
            Self::ToolStarted {
                name,
                call_id,
                action,
            } => {
                let mut payload = json!({"name": name, "call_id": call_id});
                if let Some(action) = action {
                    payload["action"] = json!(action);
                }
                ("agent.tool_started", EventSource::Tool, payload)
            }
            Self::ToolFinished {
                name,
                call_id,
                ok,
                preview,
            } => (
                "agent.tool_finished",
                EventSource::Tool,
                json!({"name": name, "call_id": call_id, "ok": ok, "preview": preview}),
            ),
            Self::ApprovalNeeded {
                request_id,
                call_id,
                name,
                summary,
            } => (
                "agent.approval_needed",
                EventSource::Core,
                json!({"request_id": request_id, "call_id": call_id, "name": name, "summary": summary}),
            ),
            Self::Error(message) => (
                "agent.error",
                EventSource::System,
                json!({"message": message}),
            ),
            Self::Done => ("agent.done", EventSource::Core, json!({})),
        };

        let mut event = EventEnvelope::new(event_type, payload).with_source(source);
        if let Some(id) = &context.task_id {
            event = event.with_task(id.clone());
        }
        if let Some(id) = &context.run_id {
            event = event.with_run(id.clone());
        }
        let turn_id = context.turn_id.clone().or_else(|| match self {
            Self::TurnStarted(id) | Self::TurnEnded(id) => Some(id.clone()),
            _ => None,
        });
        if let Some(id) = turn_id {
            event = event.with_turn(id);
        }
        if let Some(id) = &context.step_id {
            event = event.with_step(id.clone());
        }
        if let Some(id) = &context.session_id {
            event.payload["session_id"] = json!(id);
        }
        event
    }
}

#[derive(Clone)]
pub struct AgentHandle {
    pub session: Arc<RwLock<Session>>,
    cancel_tx: watch::Sender<bool>,
    pause_tx: watch::Sender<bool>,
}

impl AgentHandle {
    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(true);
    }

    pub fn pause(&self) {
        let _ = self.pause_tx.send(true);
    }
}

type DispatchProgress = Arc<parking_lot::Mutex<std::time::Instant>>;
use crate::harness::{budget::CapacityReserve, capacity_offer::SideTurn, LaneMeter};
use crate::harness::{proposal_followup::Policy as ProposalPolicy, proposal_tools::ProposalTools};
use crate::harness::proposal_followup::Route as ProposalRoute;

pub struct AgentLoop {
    runtime: Arc<Runtime>,
    attempt_gate: Option<Arc<dyn aris_llm::AttemptGate>>,
    dispatch_progress: Option<DispatchProgress>,
    profile: Option<crate::kei::ModelProfileConfig>,
    proposal_route: Option<Box<ProposalRoute>>,
    execution_limits: Option<(usize, u32, usize)>,
    side_turn: Option<SideTurn>,
    consultation: bool,
    proposal: Option<ProposalPolicy>,
    required_files: Vec<String>,
}

struct TurnControl {
    memory_query: RecallQuery,
    dispatch_progress: Option<DispatchProgress>,
    cancel_rx: watch::Receiver<bool>,
    pause_rx: watch::Receiver<bool>,
    handle: AgentHandle,
    execution_limits: Option<(usize, u32, usize)>,
    side_turn: Option<SideTurn>,
    consultation: bool,
    proposal: Option<ProposalPolicy>,
    required_files: Vec<String>,
}

struct TurnModelIdentity {
    profile_id: Option<String>,
    model_id: Option<String>,
    family: Option<String>,
    scientific_role: bool,
}

impl AgentLoop {
    pub fn new(runtime: Arc<Runtime>) -> Self {
        Self {
            runtime,
            attempt_gate: None,
            dispatch_progress: None,
            profile: None,
            proposal_route: None,
            execution_limits: None,
            side_turn: None,
            consultation: false,
            proposal: None,
            required_files: Vec::new(),
        }
    }

    pub fn with_profile(
        runtime: Arc<Runtime>,
        profile: crate::kei::ModelProfileConfig,
    ) -> anyhow::Result<Self> {
        let gateway = crate::kei::load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
        profile.resolve_single(&gateway, &runtime.llm.config(), &runtime.outer_home)?;
        Ok(Self {
            runtime,
            attempt_gate: None,
            dispatch_progress: None,
            profile: Some(profile),
            proposal_route: None,
            execution_limits: None,
            side_turn: None,
            consultation: false,
            proposal: None,
            required_files: Vec::new(),
        })
    }

    pub(crate) fn with_proposal_route(runtime: Arc<Runtime>, route: Box<ProposalRoute>) -> Self {
        let mut runner = Self::new(runtime);
        runner.profile = Some(route.profile.clone());
        runner.proposal_route = Some(route);
        runner
    }

    pub(crate) fn with_team_budget(
        mut self,
        team: &crate::harness::Team,
        reserve: Option<CapacityReserve>,
        meter: LaneMeter,
    ) -> Self {
        let local = self
            .runtime
            .team_attempt_gate_with_reserve(team, reserve.clone());
        self.attempt_gate =
            self.runtime
                .project_attempt_gate_with_reserve(local, reserve, Some(meter));
        self
    }

    pub(crate) fn with_dispatch_progress(mut self, progress: Option<DispatchProgress>) -> Self {
        self.dispatch_progress = progress;
        self
    }

    /// Require the task to deliver and verify these workspace-local outputs.
    pub fn with_required_files(mut self, paths: Vec<String>) -> anyhow::Result<Self> {
        for path in &paths {
            crate::verification::resolve_relative(&self.runtime.workspace_root, path)
                .map_err(anyhow::Error::msg)?;
        }
        self.required_files = paths;
        Ok(self)
    }

    /// Limits are local to this invocation, never global model/user settings.
    pub fn with_execution_limits(mut self, steps: usize, tokens: u32, tools: usize) -> Self {
        self.execution_limits = Some((steps.max(1), tokens.max(1), tools.max(1)));
        self
    }

    pub(crate) fn with_consultation(mut self, proposal: Option<ProposalPolicy>) -> Self {
        self.consultation = true;
        self.proposal = proposal;
        self
    }

    pub(crate) fn with_side_turn(mut self, side: Option<SideTurn>) -> Self {
        self.side_turn = side;
        self
    }

    pub async fn run_turn(
        &self,
        session: Arc<RwLock<Session>>,
        user_text: String,
        event_tx: mpsc::Sender<AgentEvent>,
    ) -> anyhow::Result<AgentHandle> {
        self.runtime.check_chat_workspace(&session)?;
        anyhow::ensure!(
            !self.runtime.tasks.is_team_session(&session.read().id)
                && !self.runtime.teams.owns_session(&session.read().id)?,
            "Team conversations must be continued through teams/message or teams/admin"
        );
        self.spawn_turn(session, user_text, event_tx, None, None).await
    }

    /// Start a turn against a scheduler-reserved durable task.
    pub async fn run_task(
        &self,
        task_id: impl Into<String>,
        session: Arc<RwLock<Session>>,
        user_text: String,
        event_tx: mpsc::Sender<AgentEvent>,
    ) -> anyhow::Result<AgentHandle> {
        let task_id = task_id.into();
        self.runtime.check_chat_workspace(&session)?;
        anyhow::ensure!(
            self.runtime
                .tasks
                .task(&task_id)
                .is_none_or(|task| task.owner.is_none()),
            "Team-owned tasks must be resumed through their team coordinator"
        );
        anyhow::ensure!(
            !self.runtime.tasks.is_team_session(&session.read().id)
                && !self.runtime.teams.owns_session(&session.read().id)?,
            "Team conversations must be continued through their team coordinator"
        );
        // A queued task can be resumed after newer, unrelated chat turns.
        let intent = RecallQuery::plain(&user_text);
        self.spawn_reserved_task(task_id, session, user_text, event_tx, intent)
            .await
    }

    /// Only the dependency coordinator can invoke a registered subagent. The
    /// conversation stays bound to the persisted role. A one-off KEI choice
    /// must match the coordinator's exact admitted review and native task.
    pub(crate) async fn run_team_task(
        &self,
        task_id: String,
        session: Arc<RwLock<Session>>,
        user_text: String,
        event_tx: mpsc::Sender<AgentEvent>,
        memory_query: RecallQuery,
    ) -> anyhow::Result<AgentHandle> {
        let task = self
            .runtime
            .tasks
            .task(&task_id)
            .context("team task missing")?;
        let owner = task.owner.as_ref().context("team task ownership missing")?;
        let team = self.runtime.teams.get(&owner.team_id)?;
        let agent = team
            .agents
            .iter()
            .find(|agent| agent.id == owner.agent_id)
            .context("subagent missing")?;
        anyhow::ensure!(
            team.status == "running" && agent.status == "running",
            "subagent is not scheduled"
        );
        anyhow::ensure!(
            agent.subagent_id.as_deref() == Some(&owner.subagent_id)
                && agent.task_id.as_deref() == Some(&task_id)
                && task.session_id.as_deref() == Some(&agent.session_id)
                && session.read().id == agent.session_id,
            "subagent task/session binding mismatch"
        );
        let allowed_profile = match &self.proposal_route {
            Some(route) => self.consultation
                && self.proposal.as_ref().is_some_and(|plan| route.matches(&team, agent, &task_id, plan))
                && self.profile.as_ref().is_some_and(|p| p.id == route.profile.id),
            None => self.profile.as_ref().is_some_and(|p| p.id == agent.profile_id),
        };
        anyhow::ensure!(allowed_profile, "subagent must use its assigned model profile");
        anyhow::ensure!(
            std::path::Path::new(&owner.workspace).canonicalize()?
                == self.runtime.workspace_root.canonicalize()?,
            "subagent workspace mismatch"
        );
        self.spawn_reserved_task(task_id, session, user_text, event_tx, memory_query)
            .await
    }

    async fn spawn_reserved_task(
        &self,
        task_id: String,
        session: Arc<RwLock<Session>>,
        user_text: String,
        event_tx: mpsc::Sender<AgentEvent>,
        memory_query: RecallQuery,
    ) -> anyhow::Result<AgentHandle> {
        self.runtime.reserve_task(task_id.clone());
        match self
            .spawn_turn(
                session,
                user_text,
                event_tx,
                Some(task_id.clone()),
                Some(memory_query),
            )
            .await
        {
            Ok(handle) => Ok(handle),
            Err(error) => {
                self.runtime.release_task_reservation(&task_id);
                Err(error)
            }
        }
    }

    async fn spawn_turn(
        &self,
        session: Arc<RwLock<Session>>,
        user_text: String,
        event_tx: mpsc::Sender<AgentEvent>,
        task_override: Option<String>,
        memory_query: Option<RecallQuery>,
    ) -> anyhow::Result<AgentHandle> {
        session.read().task_resume_prompt(Some(&user_text), "")?;
        // Resolve terse follow-ups before appending the new user message.
        let memory_query = memory_query.unwrap_or_else(|| {
            let current = session.read();
            if self.runtime.session_in_project(&current) {
                crate::harness::chat_memory_query(&current, &user_text)
            } else {
                // An unassigned legacy chat cannot establish the prior topic's workspace.
                RecallQuery::plain(&user_text)
            }
        });
        // Freeze the client and prompt before spawning. Updating another agent's
        // settings cannot alter this turn, including subsequent tool-loop steps.
        let (mut llm_config, profile_id) = if let Some(route) = &self.proposal_route {
            anyhow::ensure!(
                task_override.is_some() && self.consultation && self.proposal.is_some(),
                "本次模型仅用于原作者审阅"
            );
            (route.config.clone(), Some(route.profile.id.clone()))
        } else if let Some(profile) = &self.profile {
            let gateway =
                crate::kei::load_kei_config(&self.runtime.outer_home, &self.runtime.config.kei)?;
            (
                profile.resolve(
                    &gateway,
                    &self.runtime.llm.config(),
                    &self.runtime.outer_home,
                )?,
                Some(profile.id.clone()),
            )
        } else {
            self.runtime.frozen_chat_config()
        };
        if let Some((_, tokens, _)) = self.execution_limits {
            llm_config.cap_output_tokens(tokens);
        }
        let model_identity = TurnModelIdentity {
            family: profile_id
                .as_ref()
                .and(llm_config.model_family)
                .map(|family| family.id().into()),
            profile_id,
            model_id: (!llm_config.model.is_empty()).then(|| llm_config.model.clone()),
            scientific_role: self.profile.as_ref().is_some_and(|p| {
                aris_skill::scientific_workflow::matches(&p.name)
                    || aris_skill::scientific_workflow::matches(&p.instructions)
            }),
        };
        let turn_llm = Arc::new(
            aris_llm::OpenAiCompatibleClient::new(llm_config)?.with_attempt_gate(
                self.attempt_gate
                    .clone()
                    .or_else(|| self.runtime.project_attempt_gate(None)),
            ),
        );
        turn_llm.set_send_local_api_key(self.runtime.llm.sends_local_api_key());
        let mut turn_prompt = self.runtime.prompt.read().clone();
        if let Some(profile) = &self.profile {
            turn_prompt.set_section("agent_role", profile.instructions.clone());
        }
        let vision = self
            .profile
            .as_ref()
            .map(|profile| profile.vision)
            .unwrap_or_else(|| {
                crate::kei::load_kei_config(&self.runtime.outer_home, &self.runtime.config.kei)
                    .ok()
                    .and_then(|config| {
                        config.profiles.into_iter().find(|profile| {
                            profile.model == turn_llm.config().model
                                && profile.base_url.as_deref().unwrap_or(&config.base_url)
                                    == turn_llm.config().base_url
                        })
                    })
                    .is_some_and(|profile| profile.vision)
            });
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (pause_tx, pause_rx) = watch::channel(false);
        let handle = AgentHandle {
            session: session.clone(),
            cancel_tx,
            pause_tx,
        };

        let runtime = self.runtime.clone();
        let runtime_for_release = runtime.clone();
        let control_handle = handle.clone();
        let reservation_id = task_override.clone();
        let execution_limits = self.execution_limits;
        let side_turn = self.side_turn.clone();
        let consultation = self.consultation;
        let proposal = self.proposal.clone();
        let required_files = self.required_files.clone();
        let dispatch_progress = self.dispatch_progress.clone();
        tokio::spawn(async move {
            if let Err(err) = run_turn_inner(
                runtime,
                session,
                user_text,
                event_tx.clone(),
                task_override,
                turn_llm,
                turn_prompt,
                vision,
                model_identity,
                TurnControl {
                    memory_query,
                    dispatch_progress,
                    cancel_rx,
                    pause_rx,
                    handle: control_handle,
                    execution_limits,
                    side_turn,
                    consultation,
                    proposal,
                    required_files,
                },
            )
            .await
            {
                let _ = event_tx.send(AgentEvent::Error(err.to_string())).await;
            }
            if let Some(task_id) = reservation_id {
                runtime_for_release.release_task_reservation(&task_id);
            }
            let _ = event_tx.send(AgentEvent::Done).await;
        });

        Ok(handle)
    }
}

async fn run_turn_inner(
    runtime: Arc<Runtime>,
    session: Arc<RwLock<Session>>,
    user_text: String,
    event_tx: mpsc::Sender<AgentEvent>,
    task_override: Option<String>,
    turn_llm: Arc<aris_llm::OpenAiCompatibleClient>,
    mut turn_prompt: crate::SystemPromptBuilder,
    vision: bool,
    model_identity: TurnModelIdentity,
    control: TurnControl,
) -> anyhow::Result<()> {
    let TurnControl {
        memory_query: query,
        dispatch_progress,
        mut cancel_rx,
        pause_rx,
        handle: control_handle,
        execution_limits,
        side_turn,
        consultation,
        proposal,
        required_files,
    } = control;
    let mut proposal = proposal.map(ProposalTools::new);
    let cowork_only = side_turn.is_some();
    let idle = side_turn.as_ref().filter(|s| s.idle_only());
    let turn_id = Uuid::new_v4().to_string();
    let (session_id, session_goal, goal_paused) = {
        let current = session.read();
        (
            current.id.clone(),
            current.goal.clone(),
            current.goal_paused,
        )
    };
    if goal_paused && session_goal.is_some() {
        anyhow::bail!("session goal is paused; use /goal resume before running it");
    }
    let goal_text = session_goal
        .filter(|goal| !goal.trim().is_empty())
        .unwrap_or_else(|| {
            if user_text.trim().is_empty() {
                "interactive turn".to_string()
            } else {
                user_text.clone()
            }
        });
    let chat_turn = task_override.is_none();
    let pending_task = session
        .read()
        .pending_mcp
        .as_ref()
        .map(|c| c.task_id.clone());
    let _resume_lock = pending_task
        .as_ref()
        .map(|id| crate::mcp_continuation::lock_resume(&runtime, &session, id))
        .transpose()?;
    if let (Some(requested), Some(pending)) = (&task_override, &pending_task) {
        anyhow::ensure!(
            requested == pending,
            "Session is waiting for input on task {pending}; resume that task first"
        );
    }
    let resuming_input = pending_task.is_some();
    let task_id = if let Some(task_id) = task_override.or(pending_task) {
        let task = runtime
            .tasks
            .task(&task_id)
            .ok_or_else(|| anyhow::anyhow!("task not found: {task_id}"))?;
        if task.session_id.as_deref() != Some(session_id.as_str()) {
            anyhow::bail!("task {task_id} is not attached to session {session_id}");
        }
        if matches!(task.state, TaskState::Completed | TaskState::Cancelled) {
            anyhow::bail!("task {task_id} is terminal ({:?})", task.state);
        }
        if task.state == TaskState::Failed {
            runtime.tasks.transition_task(&task.id, TaskState::Queued)?;
        }
        if matches!(
            runtime.tasks.task(&task.id).map(|task| task.state),
            Some(TaskState::Queued | TaskState::Paused | TaskState::WaitingEvent)
        ) {
            runtime
                .tasks
                .transition_task(&task.id, TaskState::Running)?;
        }
        task_id
    } else {
        let reusable_task = runtime
            .tasks
            .task_for_session(&session_id)
            .filter(|task| task.goal.outcome == goal_text)
            .filter(|task| {
                matches!(
                    task.state,
                    TaskState::Queued | TaskState::Paused | TaskState::Failed
                )
            });
        if let Some(task) = reusable_task {
            if task.state == TaskState::Failed {
                runtime.tasks.transition_task(&task.id, TaskState::Queued)?;
            }
            runtime
                .tasks
                .transition_task(&task.id, TaskState::Running)?;
            task.id
        } else {
            let retry_policy = RetryPolicy {
                max_attempts: runtime.config.agent.retry_max_attempts,
                backoff_secs: runtime.config.agent.retry_backoff_secs,
                max_backoff_secs: runtime.config.agent.retry_max_backoff_secs,
            };
            let mut task =
                TaskRecord::new_with_retry_policy(GoalSpec::new(goal_text), retry_policy)
                    .map_err(anyhow::Error::msg)?;
            task.session_id = Some(session_id.clone());
            let task_id = task.id.clone();
            runtime.tasks.create_task(task)?;
            runtime
                .tasks
                .transition_task(&task_id, TaskState::Running)?;
            task_id
        }
    };
    let attempt = runtime
        .tasks
        .latest_run_for_task(&task_id)
        .map(|run| run.attempt.saturating_add(1))
        .unwrap_or(1);
    let run = runtime.tasks.create_run(&task_id, attempt)?;
    // All exits, including model or verification failures, pass this boundary.
    // It is declared before the lease so the run has settled when it fires.
    let tracked = runtime.learn.generation_enabled()
        && runtime
            .tasks
            .task(&task_id)
            .is_some_and(|t| t.owner.is_none());
    let review = TerminalTurnReview {
        runtime: &runtime,
        session: &session,
        run_id: &run.id,
        tracked,
    };
    runtime.register_agent_handle(task_id.clone(), control_handle);
    let _active_agent_guard = ActiveAgentGuard {
        runtime: runtime.clone(),
        task_id: task_id.clone(),
    };
    let lease = runtime.workers.acquire(&run.id)?;
    let run_id = lease.run_id().to_string();
    let reconciled = session
        .write()
        .pending_mcp
        .as_mut()
        .is_some_and(|c| c.reconcile(&user_text));
    if reconciled {
        runtime.sessions.persist_now_result(&session)?;
    }
    {
        let mut s = session.write();
        s.append(SessionEvent::TurnStart {
            id: turn_id.clone(),
            at: Utc::now(),
            profile_id: model_identity.profile_id.clone(),
            model_id: model_identity.model_id.clone(),
            family: model_identity.family.clone(),
        });
        let input_id = Uuid::new_v4();
        s.append(SessionEvent::UserMessage {
            id: if chat_turn && !reconciled {
                input_id.to_string()
            } else {
                format!("{}{input_id}", crate::session::TASK_INPUT_PREFIX)
            },
            text: user_text.clone(),
            at: Utc::now(),
        });
    }
    if tracked {
        runtime.sessions.persist_now_result(&session)?;
        crate::review_intents::stage_turn(
            &runtime,
            &task_id,
            &session_id,
            &run.id,
            chat_turn.then_some(turn_id.as_str()),
        )?;
    }
    record_event(
        &runtime,
        EventEnvelope::new(
            "turn.started",
            json!({"session_id": session_id, "user_text": user_text.clone(),
                "profile_id": model_identity.profile_id, "model_id": model_identity.model_id,
                "family": model_identity.family}),
        )
        .with_source(EventSource::Core)
        .with_turn(turn_id.clone()),
        Some(&task_id),
        Some(&run_id),
    );
    record_event(
        &runtime,
        EventEnvelope::new("user.message", json!({"text": user_text}))
            .with_source(EventSource::User)
            .with_turn(turn_id.clone()),
        Some(&task_id),
        Some(&run_id),
    );
    let _ = event_tx
        .send(AgentEvent::TurnStarted(turn_id.clone()))
        .await;

    {
        let bypass = runtime.settings.read().bypass_hook_trust;
        let notes = runtime
            .hooks
            .read()
            .run_event("turn_start", &runtime.workspace_root, bypass);
        for n in notes {
            session.write().append(SessionEvent::SystemNote {
                id: Uuid::new_v4().to_string(),
                text: n,
                at: Utc::now(),
            });
        }
    }

    // Refresh model-size guidance after a `/model` or CLI override. The policy
    // is immutable for this turn, which keeps all steps internally consistent
    // even if another frontend changes the active model concurrently.
    let model_profile =
        crate::ModelProfile::for_model(turn_llm.config().model, &runtime.config.llm.optimization);
    turn_prompt.set_model_optimization(model_profile.prompt_section());
    let mut model_policy = model_profile.policy.clone();
    let base_llm_config = turn_llm.config();
    if model_profile.small_model {
        if let Some(max_tokens) = model_policy.max_tokens {
            let configured_max = if base_llm_config.max_tokens == 0 {
                256
            } else {
                base_llm_config.max_tokens
            };
            model_policy.max_tokens = Some(max_tokens.min(configured_max).max(1));
        }
        if let Some(max_chars) = model_policy.tool_result_max_chars {
            let configured_max = if runtime.config.agent.tool_result_max_chars == 0 {
                512
            } else {
                runtime.config.agent.tool_result_max_chars
            };
            model_policy.tool_result_max_chars = Some(max_chars.min(configured_max).max(1));
        }
    }
    // Adaptive values are defaults. Explicit ARIS settings must remain effective
    // for small models as well. Read here, not in model_profile(), which is also
    // called while update_settings owns the settings write lock.
    {
        let settings = runtime.settings.read();
        if settings.temperature.is_some() {
            model_policy.temperature = Some(base_llm_config.temperature);
        }
        if settings.thinking.is_some() {
            model_policy.thinking = Some(base_llm_config.thinking);
        }
        if settings.max_tokens.is_some() {
            model_policy.max_tokens = Some(base_llm_config.max_tokens);
        }
    }

    // agent/pre-step analogue: one-pass cognition before first model request.
    let thought_notes = prepare_turn_cognition(
        &runtime,
        &mut turn_prompt,
        &user_text,
        model_profile.small_model,
    );
    // Non-blocking UI ticks — do not delay llm/stream TTFB.
    for (t, note) in thought_notes {
        let _ = event_tx.try_send(AgentEvent::ThoughtTick { t, note });
    }

    let task_goal = if required_files.is_empty() {
        runtime.tasks.task(&task_id).map(|task| task.goal)
    } else {
        Some(
            runtime
                .tasks
                .update_task(&task_id, |task| {
                    for path in required_files {
                        let criterion = format!("{LOCAL_ARTIFACT}{path}");
                        if !task.goal.verification.contains(&criterion) {
                            task.goal.verification.push(criterion);
                        }
                    }
                })?
                .goal,
        )
    };
    let local_outputs = LocalOutputs::capture(&runtime.workspace_root, task_goal.as_ref());
    let required_paths: Vec<_> = local_outputs.paths().collect();
    if !required_paths.is_empty() {
        turn_prompt.set_section("local_deliverables", format!(
            "Deliver the following files in the local ARIS workspace using write_file or an equivalent local action. The runtime reads each file from disk, including JSON syntax validation for .json outputs. Remote service writes affect their own filesystem. If an external dependency is pending, record completed actions and the remaining inputs in the requested local output before waiting. Paths: {}",
            serde_json::to_string(&required_paths)?
        ));
    }
    let max_steps = task_goal
        .as_ref()
        .and_then(|goal| goal.max_steps)
        .map(|steps| steps.min(usize::MAX as u64) as usize)
        .unwrap_or(runtime.config.agent.max_steps_per_turn);
    let mut max_steps = model_policy
        .max_steps
        .map(|limit| max_steps.min(limit))
        .unwrap_or(max_steps)
        .min(execution_limits.map_or(10_000, |limits| limits.0))
        .min(10_000);
    let deadline = task_goal.as_ref().and_then(|goal| goal.deadline);
    let mut completed_response = false;
    let mut answer_uses = Vec::new();
    let mut saved_wait_question = None;
    // Cache tool schemas across steps until registry generation changes.
    let mut tool_gen = u64::MAX;
    let mut memory_policy = None;
    let mut tool_specs: Arc<[ToolSpec]> = Arc::from([]);
    let mut discovered_mcp_tools = Vec::<String>::new();
    let owner = runtime.tasks.task(&task_id).and_then(|task| task.owner);
    let team_worker = owner.is_some();
    if chat_turn && !team_worker {
        let actor = crate::project_memory::Actor::user_chat(&session.read());
        if let Some(receipt) = runtime.remember_declaration_as(&user_text, actor) {
            turn_prompt.set_section("project_memory_receipt", receipt.to_string());
        }
    }
    // A targeted revision can depend on a note outside ordinary relevance
    // ranking. Only consume the controller's bound keys on a primary turn.
    let required_notes = owner
        .as_ref()
        .filter(|_| !cowork_only)
        .map(|o| runtime.teams.refresh_notes(&o.team_id, &o.agent_id))
        .unwrap_or_default();
    let memory = if required_notes.is_empty() {
        runtime.project_context_for(&query)
    } else {
        anyhow::ensure!(
            runtime.memory_access().0,
            "项目记忆读取已关闭，请重新核对交付依赖"
        );
        runtime
            .project_memory
            .recall_for_task(&query, &required_notes)?
    };
    drop(query);
    // A delegated question, co-work assist or MCP continuation is not the
    // role's next primary assignment. Leave its pending comparisons alone.
    let primary_reader = !cowork_only
        && !consultation
        && !resuming_input
        && (team_worker || (chat_turn && runtime.session_in_project(&session.read())));
    let basis = if primary_reader && !memory.is_null() {
        session.read().memory_basis()
    } else {
        Vec::new()
    };
    let (mut memory_trace, opening) =
        crate::project_memory::MemoryTrace::begin(&runtime, memory, basis);
    if !opening.context.is_null() {
        turn_prompt.set_section("project_memory", opening.context.to_string());
    }
    let mut edit_guide = opening.page_guide();
    let mut opening_receipt = opening.into_receipt();
    let mut requested_commands = Vec::new();
    let mut available_renewals = 0;
    if let Some(ref owner) = owner {
        let team = runtime.teams.get(&owner.team_id)?;
        if team.admin.is_some() && execution_limits.is_some() {
            available_renewals =
                crate::harness::work_budget::remaining_renewals(&team, &owner.agent_id);
        }
        let worker = team
            .agents
            .iter()
            .find(|agent| agent.id == owner.agent_id)
            .context("Worker assignment missing")?;
        let instruction = team
            .messages
            .iter()
            .rev()
            .find(|msg| !msg.queued && msg.agent_id.as_deref() == Some(worker.id.as_str()));
        if !cowork_only && !consultation {
            let active_instruction =
                instruction.map_or(worker.prompt.as_str(), |message| message.text.as_str());
            crate::coding_checks::add_requested(active_instruction, &mut requested_commands);
        }
    } else {
        crate::coding_checks::add_requested(&user_text, &mut requested_commands);
    }
    let output_check = if cowork_only || consultation {
        None
    } else {
        crate::synthesis::delivery_check(&runtime, &task_id)?
    };
    let mut requested_correction = false;
    let mut missing_files = Vec::<String>::new();
    let mut check_written_files = false;
    let mut documents_ready = false;
    let context_messages = if execution_limits.is_some() {
        Some(model_policy.context_messages.unwrap_or(32).min(32))
    } else {
        model_policy.context_messages
    };
    let mut command_criteria: Vec<_> = task_goal
        .iter()
        .filter(|_| !consultation)
        .flat_map(|goal| &goal.verification)
        .filter(|criterion| criterion.trim().starts_with(crate::coding_checks::PREFIX))
        .cloned()
        .collect();
    for c in &requested_commands {
        if !command_criteria.contains(c) {
            command_criteria.push(c.clone());
        }
    }
    if !command_criteria.is_empty() {
        turn_prompt.set_section("acceptance_commands",format!("Verify the final workspace edits with the following exact local shell commands. The runtime checks their exit codes from this turn. Diagnose failing tests and rerun after edits. If execution is unavailable, report the actual blocker.\n{}",command_criteria.join("\n")));
    }
    let mut command_correction: Option<String> = None;
    let mut requested_command_correction = false;
    let mut rejected_wait = crate::mcp_continuation::RejectedWait::default();
    let mut wait_correction = None;
    let mut public_reply_draft: Option<String> = None;
    let mut private_tool_notes: Vec<String> = Vec::new();
    let (mut system, mut turn_context) = turn_prompt.render_for_turn();
    let mut reconsidered_actions = false;
    let mut discarded_actions = false;
    let mut needs_scientific = model_identity.scientific_role
        || (!team_worker
            && (task_goal
                .as_ref()
                .is_some_and(|g| aris_skill::scientific_workflow::matches(&g.outcome))
                || {
                    let s = session.read();
                    s.scientific_context(&s.events)
                }));
    let mut scientific_loaded = false;
    let mut indexed_messages = MessageIndex::default();
    use crate::tunnel::proposal_review::{Delivery, Reads};
    let mut reads = Reads::default();
    let mut rule_observations = HashMap::<String, String>::new();
    let mut tool_calls_used = 0usize;
    let mut recovery_failures = std::collections::BTreeSet::new();

    let step_slice = max_steps;
    let tool_slice = execution_limits.map_or(usize::MAX, |limits| limits.2);
    let mut tool_limit = tool_slice;
    let mut receipts = crate::harness::work_budget::WorkReceipts::default();
    let mut sharing = crate::harness::capacity_offer::Opportunity::default();
    let renewable = available_renewals > 0;
    // A goal's explicit step limit and the small-model policy remain hard.
    let absolute_steps =
        if renewable && execution_limits.is_some_and(|limits| step_slice == limits.0) {
            step_slice
                .saturating_mul(1 + available_renewals)
                .min(
                    task_goal
                        .as_ref()
                        .and_then(|goal| goal.max_steps)
                        .unwrap_or(u64::MAX)
                        .min(usize::MAX as u64) as usize,
                )
                .min(model_policy.max_steps.unwrap_or(usize::MAX))
                .min(10_000)
        } else {
            step_slice
        };
    for _step in 0..absolute_steps {
        if *cancel_rx.borrow() || *pause_rx.borrow() {
            break;
        }
        if deadline.is_some_and(|at| Utc::now() >= at) {
            record_event(
                &runtime,
                EventEnvelope::new("task.deadline_exceeded", json!({"deadline": deadline}))
                    .with_source(EventSource::System)
                    .with_turn(turn_id.clone()),
                Some(&task_id),
                Some(&run_id),
            );
            record_task_feedback(&runtime, &task_id, &run_id, false, "goal deadline exceeded");
            review.finish(&lease, TaskState::Failed, RunState::Failed);
            return Err(anyhow::anyhow!("goal deadline exceeded"));
        }

        if _step >= max_steps {
            if !receipts.renew(&runtime.teams, owner.as_ref(), &task_id, "step")? {
                break;
            }
            max_steps = (max_steps + step_slice).min(absolute_steps);
            tool_limit = tool_limit.saturating_add(tool_slice);
        }
        let has_next_step =
            _step + 1 < max_steps || (_step + 1 < absolute_steps && receipts.fresh() > 0);
        let step_id = Uuid::new_v4().to_string();
        session.write().append(SessionEvent::StepStart {
            id: step_id.clone(),
            turn_id: turn_id.clone(),
            at: Utc::now(),
        });
        record_event(
            &runtime,
            EventEnvelope::new("step.started", json!({"step_index": _step + 1}))
                .with_source(EventSource::Core)
                .with_turn(turn_id.clone())
                .with_step(step_id.clone()),
            Some(&task_id),
            Some(&run_id),
        );

        runtime.computer_status();
        if check_written_files {
            if let Some(check) = &output_check {
                documents_ready = check.missing(&session.read())?.is_empty();
            }
            check_written_files = false;
        }
        let access = runtime.memory_access();
        let policy = (
            access,
            crate::project_results::enabled(&runtime),
            runtime
                .permissions
                .read()
                .allows_tool(crate::project_memory::SAVE),
        );
        let policy_changed = memory_policy != Some(policy);
        memory_policy = Some(policy);
        let memory_update = if _step > 0 || !access.0 {
            memory_trace.refresh_for_request(&runtime)
        } else {
            None
        };
        if let Some(update) = &memory_update {
            edit_guide = update.page_guide();
            opening_receipt = None;
            turn_prompt.set_section("project_memory", update.context.to_string());
            // Unpublished scratch notes may refer to withdrawn source material.
            private_tool_notes.clear();
            public_reply_draft = None;
        }
        if policy_changed && !access.0 {
            turn_prompt.set_section("learn", "");
            turn_prompt.set_section("continuous_thought", "");
        }
        if memory_update.is_some() || (policy_changed && !access.0) {
            // Keep any scientific workflow already loaded into the system.
            turn_context = turn_prompt.render_for_turn().1;
        }
        let mut messages = session.read().messages_for_request(
            &system,
            context_messages,
            None,
            model_policy.thinking.unwrap_or(base_llm_config.thinking),
            memory_update.is_some() || !access.0,
        );
        // Crawled pages and long tool batches can evict the current user turn
        // from the bounded history. Keep the actual commission (including its
        // source deliveries) in front of the surviving tool conversation.
        let current_user = messages
            .iter()
            .rposition(|message| {
                message.role == aris_llm::Role::User && message.text() == user_text
            })
            .unwrap_or_else(|| {
                messages.insert(1, aris_llm::ChatMessage::user(user_text.clone()));
                1
            });
        if !turn_context.is_empty() {
            // A fixed position throughout this turn keeps tool continuations
            // append-only. Earlier user turns remain ahead of query-specific
            // retrieval on the next turn, and retain their original wording.
            messages.insert(
                current_user + 1,
                aris_llm::ChatMessage::user(format!(
                    "ARIS context for this request:\n{turn_context}"
                )),
            );
        }
        // A model may return facts alongside a native call. Keep its notes
        // available to this turn without publishing them in the lane.
        messages.extend(
            private_tool_notes
                .iter()
                .cloned()
                .map(aris_llm::ChatMessage::assistant),
        );
        if std::mem::take(&mut discarded_actions) {
            messages.push(aris_llm::ChatMessage::user(
                "Project memory changed while you planned the last operation. ARIS discarded that unexecuted batch. Reassess the remaining work against the current reference data. Keep earlier successful receipts and do not repeat completed actions."
            ));
        }
        let (inbox, scientific_lane) =
            crate::tunnel::context(&runtime, &task_id, &turn_id, &mut messages)?;
        if !scientific_loaded && (needs_scientific || scientific_lane) {
            let context = AgentEventContext {
                session_id: Some(session_id.clone()),
                task_id: Some(task_id.clone()),
                run_id: Some(run_id.clone()),
                turn_id: Some(turn_id.clone()),
                step_id: Some(step_id.clone()),
            };
            let body = crate::load_scientific_workflow(&runtime, &context);
            crate::append_scientific_workflow(&mut system, body);
            messages[0] = aris_llm::ChatMessage::system(&system);
            session.write().append(SessionEvent::SkillLoaded {
                id: Uuid::new_v4().to_string(),
                turn_id: turn_id.clone(),
                name: aris_skill::scientific_workflow::NAME.into(),
                at: Utc::now(),
            });
            runtime.sessions.mark_dirty(&session);
            scientific_loaded = true;
        }
        if let Some(context) = inbox {
            messages.push(aris_llm::ChatMessage::user(context));
        }
        // One metadata-only check on a normal worker's next turn. A
        // conversation in another team never creates or extends a run.
        if _step == 0 && !cowork_only && policy.1 {
            if let Some(owner) = owner.as_ref() {
                if let Some(incoming) = crate::tunnel::result_threads::hints(
                    &runtime,
                    &owner.team_id,
                    &owner.agent_id,
                    &session_id,
                ) {
                    messages.push(aris_llm::ChatMessage::user(incoming));
                }
            }
        }
        if let Some(checkpoint) = &session.read().pending_mcp {
            messages.push(aris_llm::ChatMessage::user(format!(
                "You are resuming a saved MCP workflow after an operator reply. Apply supplied values directly to the matching pending operations with their recorded arguments. Reuse completed receipts and prior lookups. Query again only when the reply leaves a field unresolved and there is new information to look up.\n{}",
                serde_json::to_string(checkpoint)?
            )));
        }
        if let Some(reminder) = command_correction.take() {
            messages.push(aris_llm::ChatMessage::user(reminder));
        }
        if let Some(reminder) = wait_correction.take() {
            messages.push(aris_llm::ChatMessage::user(reminder));
        }
        if team_worker && _step > 0 {
            let mut state = serde_json::Map::new();
            if receipts.take_notice() {
                state.insert("continuation".into(), json!("Continue unfinished work in this session. Reuse successful tool receipts and delivered messages; verify the remaining outputs and conclude."));
            }
            if documents_ready {
                state.insert("documents_ready".into(), json!(true));
            }
            if execution_limits.is_some() {
                let steps = max_steps - _step;
                let calls = tool_limit.saturating_sub(tool_calls_used);
                if steps <= 4 || calls <= 6 {
                    state.insert(
                        "budget_left".into(),
                        json!({"steps":steps,"tool_calls":calls}),
                    );
                }
            }
            if !missing_files.is_empty() {
                state.insert(
                    "write_files".into(),
                    json!(std::mem::take(&mut missing_files)),
                );
                if let Some(hint) = output_check
                    .as_ref()
                    .and_then(|check| check.report_rewrite_hint())
                {
                    state.insert("rewrite_guidance".into(), json!(hint));
                }
            }
            if !state.is_empty() {
                messages.push(aris_llm::ChatMessage::user(
                    json!({"worker_state":state}).to_string(),
                ));
            }
            if let Some(draft) = &public_reply_draft {
                messages.push(aris_llm::ChatMessage::user(format!(
                    "{}\n{}",
                    crate::public_reply::WRITE_FOR_READER,
                    draft
                )));
            }
        }
        if vision {
            session
                .read()
                .append_computer_observation(&mut messages, &runtime.outer_home);
        }
        let gen = runtime.tools.generation();
        if gen != tool_gen || policy_changed {
            tool_gen = gen;
            let mut definitions: Vec<_> = runtime
                .tools
                .definitions()
                .into_iter()
                .filter(|definition| team_worker || definition.name != "agent_tunnel")
                .filter(|definition| idle.is_none() || SideTurn::visible(&definition.name))
                .filter(|definition| {
                    !consultation
                        || match &proposal {
                            Some(scope) => scope.visible(&definition.name),
                            None => crate::tunnel::result_threads::visible(&definition.name),
                        }
                })
                .filter(|definition| match definition.name.as_str() {
                    crate::project_memory::SEARCH => access.0,
                    crate::project_results::NAME => policy.1,
                    crate::project_memory::SAVE => access.1 && policy.2,
                    crate::project_memory::PROPOSE => access.0 && access.1 && policy.2,
                    _ => true,
                })
                .collect();
            let has_native = definitions
                .iter()
                .any(|d| crate::mcp_catalog::is_native(&d.name));
            definitions.retain(|d| d.name != crate::mcp_continuation::REQUEST || has_native);
            let required_tools: Vec<_> = definitions
                .iter()
                .filter(|definition| {
                    definition.name == "read_file"
                        || matches!(
                            definition.name.as_str(),
                            crate::project_memory::SEARCH
                                | crate::project_memory::SAVE
                                | crate::project_memory::PROPOSE
                                | crate::project_results::NAME
                        )
                        || definition.name == crate::mcp_continuation::REQUEST
                        || (!required_paths.is_empty() && definition.name == "write_file")
                        || (!command_criteria.is_empty() && definition.name == "shell")
                        || team_worker
                            && (definition.name == "agent_tunnel"
                                || (output_check.is_some() && definition.name == "write_file"))
                })
                .cloned()
                .collect();
            let mut definitions = crate::mcp_catalog::select(
                definitions,
                &user_text,
                model_policy.tool_budget,
                &discovered_mcp_tools,
            );
            for required in required_tools {
                if !definitions
                    .iter()
                    .any(|definition| definition.name == required.name)
                {
                    definitions.push(required);
                }
            }
            if definitions
                .iter()
                .any(|d| crate::mcp_catalog::is_native(&d.name))
            {
                definitions.push(crate::mcp_batch::definition());
            }
            // Registration may interleave plugin discovery across launches.
            // Preserve the selected tool set, canonicalize only its wire order.
            definitions.sort_by(|a, b| a.name.cmp(&b.name));
            tool_specs = definitions
                .into_iter()
                .map(|definition| model_tool_spec(definition, &model_policy))
                .collect();
        }

        let (llm_tx, mut llm_rx) = mpsc::channel(256);
        let llm = turn_llm.clone();
        // An additional tool call on the final permitted step would have no
        // model response to consume its result. Close with the real documents
        // once their writes have been verified, including any open questions.
        let last_delivery_step = !has_next_step
            && (documents_ready
                || (team_worker && !cowork_only && output_check.is_none() && tool_calls_used > 0));
        let tools_for_llm = if last_delivery_step {
            messages.push(aris_llm::ChatMessage::user(
                "Deliver your verified findings and outstanding uncertainties now so the next owner can proceed.".to_owned(),
            ));
            Arc::from([])
        } else {
            tool_specs.clone()
        };
        // Offer help on a real work step only. A hint never schedules a
        // controller request or forces an extra step to consume the hint.
        if renewable
            && !cowork_only
            && _step >= 1
            && max_steps.saturating_sub(_step) >= 3
            && tool_limit.saturating_sub(tool_calls_used) >= 2
            && !documents_ready
            && public_reply_draft.is_none()
            && recovery_failures.is_empty()
            && session.read().pending_mcp.is_none()
            && tools_for_llm
                .iter()
                .any(|s| s.function.name == "agent_tunnel")
        {
            if let Some(owner) = &owner {
                if let Some(hint) = sharing
                    .next(&runtime, owner, &task_id, &turn_id, receipts.progress())
                    .await
                {
                    messages.push(aris_llm::ChatMessage::user(hint));
                }
            }
        }
        if tools_for_llm.iter().any(|spec| {
            crate::mcp_catalog::is_native(&spec.function.name)
                || spec.function.name == crate::mcp_catalog::SEARCH
        }) {
            messages[0] = aris_llm::ChatMessage::system(format!(
                "{system}\n## MCP operations\n{}",
                crate::mcp_catalog::GUIDANCE
            ));
        }
        let observed_failures = std::mem::take(&mut recovery_failures);
        if !observed_failures.is_empty()
            && ["edit_file", "read_file"]
                .iter()
                .all(|name| tools_for_llm.iter().any(|spec| spec.function.name == *name))
        {
            for failure in observed_failures {
                if let Err(error) = crate::reviewer_rules::apply(&runtime, failure, &mut messages) {
                    tracing::warn!(%error, "Could not read workflow recovery rule");
                }
            }
        }
        let mut cancel_for_llm = cancel_rx.clone();
        if tool_specs
            .iter()
            .any(|spec| spec.function.name == "read_file")
        {
            // This is a packing preference, not an admission limit. The ledger holds
            // the exact original, and the model can read every referenced page.
            let input_page = usize::try_from(base_llm_config.max_tokens)
                .unwrap_or(usize::MAX)
                .saturating_mul(32);
            let tool_page = model_policy
                .tool_result_max_chars
                .unwrap_or(runtime.config.agent.tool_result_max_chars);
            let paged_edit = edit_guide.as_ref().filter(|_| {
                input_page > 0 && !turn_context.is_empty()
                    && turn_context.len() + "ARIS context for this request:\n".len() > input_page
            });
            index_long_messages(
                &runtime,
                &session_id,
                &mut messages,
                input_page,
                tool_page,
                (memory_trace.watching() && !turn_context.is_empty()).then_some(current_user + 1),
                &mut indexed_messages,
            )?;
            if let Some(guide) = paged_edit {
                if let Some(aris_llm::ContentPart::Text(body)) = &mut messages[current_user + 1].content
                {
                    body.push('\n');
                    body.push_str(guide);
                }
            }
        }
        // Attach advisory data at tool authority after the original receipts
        // have been packed. Providers may reuse call IDs across turns.
        if !rule_observations.is_empty() {
            let mut seen = std::collections::HashSet::new();
            for message in messages[current_user + 1..].iter_mut().rev() {
                if message.role != aris_llm::Role::Tool {
                    continue;
                }
                let Some(id) = message.tool_call_id.as_ref() else {
                    continue;
                };
                if seen.insert(id) {
                    if let (Some(note), Some(aris_llm::ContentPart::Text(body))) =
                        (rule_observations.get(id), &mut message.content)
                    {
                        body.push_str(note);
                    }
                }
            }
        }
        let request_options = Some(LlmRequestOptions {
            turn_context_index: (!turn_context.is_empty()).then_some(current_user + 1),
            cache_scope: Some(aris_llm::prompt_cache_scope(
                &runtime.workspace_root,
                &session_id,
            )),
            thinking: model_policy.thinking,
            max_tokens: model_policy.max_tokens,
            temperature: model_policy.temperature,
            parallel_tool_calls: model_policy.parallel_tool_calls,
            extra_body: None,
        });
        let projected = reads
            .pending()
            .then(|| reads.prepare(&runtime, &session_id, &messages[current_user + 1..]));
        let sent_tools = tools_for_llm.clone();
        memory_trace.track_turn(&runtime.project_memory, &session_id, &turn_id);
        let receipt_runtime = runtime.clone();
        let receipt_session = session_id.clone();
        let receipt_turn = turn_id.clone();
        let assigned = model_identity.model_id.clone();
        let progress = dispatch_progress.clone();
        let llm_task = tokio::spawn(async move {
            let stream_cancel = cancel_for_llm.clone();
            let (call_id, record) = receipt_runtime.model_call_with_id(
                if team_worker { "worker" } else { "chat" },
                assigned.as_deref(),
                &receipt_session,
                &receipt_turn,
            );
            let request = llm.stream_chat_cancellable_with_receipts(
                &messages,
                &tools_for_llm,
                llm_tx,
                Some(stream_cancel),
                request_options,
                |attempt| {
                    // A real transport attempt ended. Give the next route its
                    // normal timeout without stretching the idle limit for
                    // workers that never actually tried another model.
                    if let Some(clock) = &progress {
                        *clock.lock() = std::time::Instant::now();
                    }
                    record(attempt);
                },
            );
            // Some gateways do not send response headers until generation has
            // finished. Cancellation must also interrupt that first-byte wait.
            tokio::select! {
                result = request => result.map(|response| (response, call_id)),
                _ = async {
                    loop {
                        if *cancel_for_llm.borrow() { break; }
                        if cancel_for_llm.changed().await.is_err() { break; }
                    }
                } => Err(aris_llm::LlmError::Api("cancelled".into())),
            }
        });

        // Stream path: forward to UI immediately; do NOT append per-token chunk
        // events (official keeps chunks for UI fidelity via live events; durable
        // assistant/message is written once after assemble — preserves token rate).
        let mut public_stream = crate::public_reply::Stream::new(team_worker);
        while let Some(ev) = llm_rx.recv().await {
            match ev {
                LlmEvent::TextDelta(t) => {
                    if let Some(text) = public_stream.push(t) {
                        let _ = event_tx.try_send(AgentEvent::TextDelta(text));
                    }
                }
                LlmEvent::ReasoningDelta(t) => {
                    let _ = event_tx.try_send(AgentEvent::ReasoningDelta(t));
                }
                LlmEvent::Error(e) => {
                    let _ = event_tx.send(AgentEvent::Error(e)).await;
                }
                _ => {}
            }
        }

        let (mut assembled, model_call_id) = match llm_task.await? {
            Ok(a) => a,
            Err(e) if e.to_string().contains("cancelled") => {
                session.write().append(SessionEvent::SystemNote {
                    id: Uuid::new_v4().to_string(),
                    text: "turn cancelled during LLM stream".into(),
                    at: Utc::now(),
                });
                runtime.sessions.persist_now(&session);
                record_event(
                    &runtime,
                    EventEnvelope::new("turn.cancelled", json!({"reason": "llm_cancelled"}))
                        .with_source(EventSource::System)
                        .with_turn(turn_id.clone()),
                    Some(&task_id),
                    Some(&run_id),
                );
                break;
            }
            Err(e) => {
                record_event(
                    &runtime,
                    EventEnvelope::new("turn.failed", json!({"error": e.to_string()}))
                        .with_source(EventSource::System)
                        .with_turn(turn_id.clone()),
                    Some(&task_id),
                    Some(&run_id),
                );
                record_task_feedback(&runtime, &task_id, &run_id, false, &e.to_string());
                review.finish(&lease, TaskState::Failed, RunState::Failed);
                return Err(e.into());
            }
        };
        // Commit before executing newly requested tools, never within the
        // original read batch. No session guard while taking a team lock.
        if let (Some(projected), Some(owner)) = (projected, owner.as_ref()) {
            if *cancel_rx.borrow()
                || *pause_rx.borrow()
                || !Reads::confirmed(&session.read(), &turn_id, &step_id)
            {
                // An unconfirmed request may contain only part of a document.
                reads = Reads::default();
            } else {
                let reader = crate::tunnel::sources::Observation {
                    owner,
                    session_id: &session_id,
                    task_id: &task_id,
                    run_id: &run_id,
                };
                for delivery in projected {
                    match delivery {
                        Delivery::Draft(proof) => crate::tunnel::proposal_review::record_read(
                            &runtime,
                            &session_id,
                            &turn_id,
                            proof,
                        ),
                        Delivery::Worker(grant) => reader.received(&runtime, &turn_id, grant),
                    }
                }
            }
        }
        if let Some(update) = memory_update.or_else(|| opening_receipt.take()) {
            update.record_for_request(&mut session.write(), &turn_id, model_call_id);
            runtime.sessions.mark_dirty(&session);
        }
        let structured_reply = team_worker && crate::public_reply::only_data(&assembled.text);
        let draft = if structured_reply {
            // Preserve native tool/reasoning items when replaying provider
            // history. The public assistant text is projected separately.
            if let Some(items) = assembled.provider_items.as_mut() {
                items.retain(|item| item["type"] != "message");
            }
            Some(std::mem::take(&mut assembled.text))
        } else if let Some(text) = public_stream.finish() {
            let _ = event_tx.send(AgentEvent::TextDelta(text)).await;
            None
        } else {
            None
        };
        let tool_calls = match assembled.parsed_tool_calls() {
            Ok(tool_calls) => tool_calls,
            Err(err) => {
                record_task_feedback(&runtime, &task_id, &run_id, false, &err.to_string());
                review.finish(&lease, TaskState::Failed, RunState::Failed);
                return Err(err);
            }
        };
        let needs_tools =
            !tool_calls.is_empty() && assembled.finish_reason == FinishReason::ToolCalls;
        // A proposed write is still reversible before any tool is dispatched.
        // Reconsider at most one such batch within the existing step budget.
        // Pure lookups proceed; their next normal request refreshes the facts.
        if needs_tools
            && has_next_step
            && !reconsidered_actions
            && memory_trace.watching()
            && !*cancel_rx.borrow()
            && !*pause_rx.borrow()
            && tool_calls.iter().any(|(_, name, _)| {
                runtime.tools.get(name).is_none_or(|handler| {
                    handler.definition().metadata.capabilities != [aris_tools::ToolCapability::Read]
                })
            })
            && memory_trace.late_update(&runtime).is_some()
        {
            reconsidered_actions = true;
            discarded_actions = true;
            session.write().append(SessionEvent::StepEnd {
                id: step_id.clone(),
                turn_id: turn_id.clone(),
                at: Utc::now(),
            });
            record_event(
                &runtime,
                EventEnvelope::new("step.ended", json!({"reason":"project_memory_changed"}))
                    .with_source(EventSource::Core)
                    .with_turn(turn_id.clone())
                    .with_step(step_id.clone()),
                Some(&task_id),
                Some(&run_id),
            );
            save_step_checkpoint(&runtime, &session, &task_id, &run_id, _step);
            continue;
        }
        if needs_tools {
            if let Some(note) = draft {
                if !private_tool_notes.contains(&note) {
                    private_tool_notes.push(note);
                }
            }
        } else if let Some(draft) = draft {
            if public_reply_draft.is_some() || !has_next_step {
                let reason = "智能体返回了内部数据，尚未生成面向读者的最终答复。";
                record_task_feedback(&runtime, &task_id, &run_id, false, reason);
                review.finish(&lease, TaskState::Failed, RunState::Failed);
                anyhow::bail!(reason);
            }
            public_reply_draft = Some(draft);
            session.write().append(SessionEvent::StepEnd {
                id: step_id.clone(),
                turn_id: turn_id.clone(),
                at: Utc::now(),
            });
            record_event(
                &runtime,
                EventEnvelope::new("step.ended", json!({"reason":"public_reply_required"}))
                    .with_source(EventSource::Core)
                    .with_turn(turn_id.clone())
                    .with_step(step_id.clone()),
                Some(&task_id),
                Some(&run_id),
            );
            save_step_checkpoint(&runtime, &session, &task_id, &run_id, _step);
            continue;
        }
        let candidate_uses = {
            let mut chat = session.write();
            let assistant_id = Uuid::new_v4().to_string();
            chat.append(SessionEvent::AssistantMessage {
                provider_items: assembled.provider_items.clone(),
                replay_route: assembled.replay_route.clone(),
                id: assistant_id.clone(),
                text: assembled.text.clone(),
                reasoning: assembled.reasoning.clone(),
                at: Utc::now(),
            });
            if !tool_calls.is_empty() || assembled.finish_reason != FinishReason::Stop {
                memory_trace.append_to(&mut chat, &turn_id, &assistant_id, &assembled.text);
                Vec::new()
            } else {
                memory_trace.append_answer_to(&mut chat, &turn_id, &assistant_id, &assembled.text)
            }
        };
        record_event(
            &runtime,
            EventEnvelope::new(
                "assistant.message",
                json!({"text": assembled.text.clone(), "reasoning": assembled.reasoning.clone()}),
            )
            .with_source(EventSource::Model)
            .with_turn(turn_id.clone())
            .with_step(step_id.clone()),
            Some(&task_id),
            Some(&run_id),
        );

        if !needs_tools {
            let peer_arrived =
                has_next_step && crate::tunnel::has_unread_request_or_result(&runtime, &task_id)?;
            missing_files = match &output_check {
                Some(check) => check.missing(&session.read())?,
                None => vec![],
            };
            let repair = !missing_files.is_empty() && !requested_correction && has_next_step;
            let mut retry_wait = false;
            if let Some(error) = rejected_wait.error() {
                if rejected_wait.reminded || !has_next_step {
                    let reason = format!(
                        "Unresolved MCP work: the request for input was not saved. {error}"
                    );
                    record_task_feedback(&runtime, &task_id, &run_id, false, &reason);
                    review.finish(&lease, TaskState::Failed, RunState::Failed);
                    anyhow::bail!(reason);
                }
                let hint=format!("The previous mcp_request_input was rejected: {error}\nIf a concrete action still needs input, correct the native tool call now, check the response says waiting_for_input, and keep the partial delivery. If lookup has supplied the values, finish the actual operations. For an inapplicable conditional target, cite its actual record and rule in the tool so the runtime can verify the nonmatch.");
                wait_correction = Some(hint.clone());
                session.write().append(SessionEvent::SystemNote {
                    id: Uuid::new_v4().to_string(),
                    text: hint,
                    at: Utc::now(),
                });
                rejected_wait.reminded = true;
                retry_wait = true;
            }
            if repair {
                requested_correction = true;
                session.write().append(SessionEvent::SystemNote {
                    id: Uuid::new_v4().to_string(),
                    text: format!("待补齐交付文件：{}", missing_files.join("、")),
                    at: Utc::now(),
                });
            }
            let mut retry_command_check = false;
            if (!command_criteria.is_empty() || !required_paths.is_empty())
                && !requested_command_correction
                && has_next_step
            {
                let missing: Vec<_> =
                    crate::coding_checks::checks(&command_criteria, &session.read())
                        .into_iter()
                        .chain(local_outputs.checks(&runtime.workspace_root))
                        .filter(|check| !check.passed)
                        .collect();
                if !missing.is_empty() {
                    let reasons = missing
                        .into_iter()
                        .map(|check| format!("{} — {}", check.criterion, check.detail))
                        .collect::<Vec<_>>()
                        .join("\n");
                    let hint=format!("Local acceptance is still open:\n{reasons}\nRepair each open check in the local workspace. For a missing or invalid output, write the requested content with write_file. When an external identifier is missing, include the partial outcome and required input. Reuse completed service actions. For failed command checks, repair and rerun the requested command.");
                    command_correction = Some(hint.clone());
                    requested_command_correction = true;
                    session.write().append(SessionEvent::SystemNote {
                        id: Uuid::new_v4().to_string(),
                        text: hint,
                        at: Utc::now(),
                    });
                    retry_command_check = true;
                }
            }
            completed_response = !peer_arrived && !repair && !retry_command_check && !retry_wait;
            session.write().append(SessionEvent::StepEnd {
                id: step_id.clone(),
                turn_id: turn_id.clone(),
                at: Utc::now(),
            });
            record_event(
                &runtime,
                EventEnvelope::new("step.ended", json!({"reason": "stop"}))
                    .with_source(EventSource::Core)
                    .with_turn(turn_id.clone())
                    .with_step(step_id.clone()),
                Some(&task_id),
                Some(&run_id),
            );
            save_step_checkpoint(&runtime, &session, &task_id, &run_id, _step);
            if peer_arrived || repair || retry_command_check || retry_wait {
                continue;
            }
            if !missing_files.is_empty() {
                let reason = format!(
                    "Assigned delivery is incomplete: {}",
                    missing_files.join(", ")
                );
                record_task_feedback(&runtime, &task_id, &run_id, false, &reason);
                review.finish(&lease, TaskState::Failed, RunState::Failed);
                anyhow::bail!(reason);
            }
            // Peer follow-ups and repair drafts must not extend a note's life.
            answer_uses = candidate_uses;
            break;
        }

        let tool_ctx = ToolContext {
            agent_id: session_id.clone(),
            cwd: runtime.workspace_root.clone(),
            outer_home: runtime.outer_home.clone(),
            workspace_outer: runtime.workspace_outer.clone(),
            cancel: cancel_rx.clone(),
        };

        let mut found_this_step = Vec::new();
        let mut proposals = tool_calls
            .into_iter()
            .map(|(id, name, arguments)| ToolCall {
                id,
                name,
                arguments,
            });
        let mut batch: Option<crate::mcp_batch::Batch> = None;
        loop {
            let mut local_result = None;
            let mut is_member = false;
            let call = if let Some(active) = batch.as_mut() {
                if let Some(next) = active.next_call() {
                    if *cancel_rx.borrow()
                        || *pause_rx.borrow()
                        || deadline.is_some_and(|at| Utc::now() >= at)
                    {
                        active.stop("Execution interrupted before the next operation.");
                        continue;
                    }
                    is_member = true;
                    next.clone()
                } else {
                    let finished = batch.take().unwrap();
                    local_result = Some(finished.result());
                    finished.parent
                }
            } else if let Some(call) = proposals.next() {
                call
            } else {
                break;
            };
            let closing_batch = local_result.is_some();
            let (call_id, name, args) =
                (call.id.clone(), call.name.clone(), call.arguments.clone());
            if !closing_batch && !is_member && (*cancel_rx.borrow() || *pause_rx.borrow()) {
                break;
            }
            if name != crate::mcp_batch::NAME {
                tool_calls_used += 1;
            }
            if renewable
                && tool_calls_used > tool_limit
                && !*cancel_rx.borrow()
                && !*pause_rx.borrow()
                && receipts.renew(&runtime.teams, owner.as_ref(), &task_id, "tool-call")?
            {
                tool_limit = tool_limit.saturating_add(tool_slice);
                max_steps = max_steps.saturating_add(step_slice).min(absolute_steps);
            }
            if tool_calls_used > tool_limit {
                let message =
                    "Admin tool-call budget exhausted; send a new instruction to continue";
                runtime.sessions.persist_now(&session);
                record_task_feedback(&runtime, &task_id, &run_id, false, message);
                review.finish(&lease, TaskState::Failed, RunState::Failed);
                return Err(anyhow::anyhow!(message));
            }
            if !closing_batch && !is_member && deadline.is_some_and(|at| Utc::now() >= at) {
                record_task_feedback(&runtime, &task_id, &run_id, false, "goal deadline exceeded");
                review.finish(&lease, TaskState::Failed, RunState::Failed);
                return Err(anyhow::anyhow!("goal deadline exceeded"));
            }
            let event_id = Uuid::new_v4().to_string();
            if !closing_batch {
                rule_observations.remove(&call_id);
                session.write().append(SessionEvent::ToolCall {
                    id: event_id.clone(),
                    call_id: call_id.clone(),
                    name: name.clone(),
                    arguments: args.clone(),
                    at: Utc::now(),
                });
                record_event(
                &runtime,
                EventEnvelope::new(
                    "tool.called",
                    json!({"call_id": call_id.clone(), "name": name.clone(), "arguments": args.clone()}),
                )
                .with_source(if is_member { EventSource::Core } else { EventSource::Model })
                .with_turn(turn_id.clone())
                .with_step(step_id.clone()),
            Some(&task_id),
            Some(&run_id),
        );
                let _ = event_tx
                    .send(AgentEvent::ToolStarted {
                        name: name.clone(),
                        call_id: call_id.clone(),
                        action: crate::project_results::action(&name, &args),
                    })
                    .await;
            }
            if proposal
                .as_ref()
                .is_some_and(|scope| !scope.allows(&name, &args, _step))
            {
                local_result = Some(aris_tools::ToolResult::error(
                    "本次只处理指定稿件。先取回指定通道和原稿，下一步才能按指派续写该方案。正式记忆和文件保持原样，本次操作未执行。",
                ));
            } else if consultation
                && proposal.is_none()
                && !crate::tunnel::result_threads::allows(&name, &args)
            {
                local_result = Some(aris_tools::ToolResult::error(
                    "This consultation preserves the existing publication. Only read evidence or use the cross-team discussion actions of agent_tunnel. No action ran.",
                ));
            } else if idle.is_some_and(|s| !s.allows(&name, &args)) {
                local_result = Some(aris_tools::ToolResult::error(
                    "This temporary check is read-only. Use agent_tunnel to report findings or decline the original invitation. No action ran.",
                ));
            } else if !closing_batch && name == crate::mcp_batch::NAME {
                match crate::mcp_batch::Batch::prepare(
                    &call,
                    &event_id,
                    &sent_tools,
                    &runtime.tools,
                ) {
                    Ok(plan) => {
                        if let Some(receipt) =
                            crate::mcp_batch::previous_partial(&session.read().events, &plan)
                        {
                            local_result = Some(receipt);
                        } else {
                            let remaining = tool_limit.saturating_sub(tool_calls_used);
                            if plan.len() > remaining
                                && renewable
                                && plan.len() <= remaining.saturating_add(tool_slice)
                                && receipts.renew(
                                    &runtime.teams,
                                    owner.as_ref(),
                                    &task_id,
                                    "tool-batch",
                                )?
                            {
                                tool_limit = tool_limit.saturating_add(tool_slice);
                                max_steps =
                                    max_steps.saturating_add(step_slice).min(absolute_steps);
                            }
                            if plan.len() > tool_limit.saturating_sub(tool_calls_used) {
                                local_result = Some(aris_tools::ToolResult::error(
                                    "Batch exceeds remaining tool budget. No operations ran.",
                                ));
                            } else {
                                batch = Some(plan);
                                continue;
                            }
                        }
                    }
                    Err(err) => {
                        local_result = Some(aris_tools::ToolResult::error(format!(
                            "No operations ran: {err}"
                        )))
                    }
                }
            }
            if is_member {
                runtime.sessions.persist_now_result(&session)?;
            }
            let perm = *runtime.permissions.read();
            let approval = runtime.settings.read().approval;
            // Required partial files must already exist and validate when we accept
            // a handoff. The model can repair these locally using the receipts it has.
            let outstanding_outputs = if name == crate::mcp_continuation::REQUEST {
                local_outputs
                    .paths()
                    .filter(|path| {
                        !args["deferred_outputs"].as_array().is_some_and(|items| {
                            items
                                .iter()
                                .any(|item| item["path"].as_str() == Some(path.as_str()))
                        })
                    })
                    .map(|path| local_outputs.check(&runtime.workspace_root, path))
                    .filter(|check| !check.passed)
                    .map(|check| format!("{} — {}", check.criterion, check.detail))
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            let mut approval_interruption = None;
            let mut tool_result = if let Some(result) = local_result {
                result
            } else if !outstanding_outputs.is_empty() {
                aris_tools::ToolResult::error(format!(
                    "Write or repair these partial local deliverables with the existing service receipts, then submit the outstanding work together. No service lookup needs repeating.\n{}",
                    outstanding_outputs.join("\n")
                ))
            } else {
                match runtime.tools.preflight(&call) {
                    Err(err) => aris_tools::ToolResult::error(err.to_string()),
                    Ok(definition) => {
                        let metadata_aware = !definition.metadata.capabilities.is_empty();
                        let allowed = if metadata_aware {
                            perm.allows_metadata(&definition.metadata)
                        } else {
                            perm.allows_tool(&name)
                        };
                        let needs_approval = if metadata_aware {
                            approval.requires_metadata(&definition.metadata)
                        } else {
                            approval.requires_approval(&name)
                        };
                        if !allowed {
                            let reason = perm.deny_reason(&name);
                            runtime
                                .approvals
                                .record_denial(crate::approvals::DeniedAction {
                                    call_id: call_id.clone(),
                                    name: name.clone(),
                                    arguments: args.clone(),
                                    reason: reason.clone(),
                                });
                            aris_tools::ToolResult::error(reason)
                        } else if needs_approval {
                            transition_durable_state(
                                &runtime,
                                &task_id,
                                &run_id,
                                TaskState::WaitingApproval,
                                RunState::WaitingApproval,
                            );
                            let summary: String = args.to_string().chars().take(240).collect();
                            let allowed = runtime
                                .request_tool_approval_scoped(
                                    &event_tx,
                                    &call_id,
                                    &name,
                                    &summary,
                                    ApprovalScope::new(Some(&task_id), Some(&run_id)),
                                    &mut cancel_rx,
                                )
                                .await;
                            transition_durable_state(
                                &runtime,
                                &task_id,
                                &run_id,
                                TaskState::Running,
                                RunState::Running,
                            );
                            // A pause, cancellation or deadline can arrive while
                            // approval is pending, before the service sees the call.
                            if *cancel_rx.borrow()
                                || *pause_rx.borrow()
                                || deadline.is_some_and(|at| Utc::now() >= at)
                            {
                                let reason = "Execution interrupted during approval; this operation was not dispatched.";
                                approval_interruption = Some(reason);
                                aris_tools::ToolResult::error(reason)
                            } else if !allowed {
                                let reason = format!(
                                    "tool `{name}` denied by user (approval policy {})",
                                    approval.label()
                                );
                                runtime
                                    .approvals
                                    .record_denial(crate::approvals::DeniedAction {
                                        call_id: call_id.clone(),
                                        name: name.clone(),
                                        arguments: args.clone(),
                                        reason: reason.clone(),
                                    });
                                aris_tools::ToolResult::error(reason)
                            } else {
                                execute_tool_with_timeout(
                                    &runtime,
                                    &call,
                                    &tool_ctx,
                                    &indexed_messages.private,
                                    definition.metadata.timeout_secs,
                                )
                                .await
                            }
                        } else {
                            execute_tool_with_timeout(
                                &runtime,
                                &call,
                                &tool_ctx,
                                &indexed_messages.private,
                                definition.metadata.timeout_secs,
                            )
                            .await
                        }
                    }
                }
            };

            let content = tool_result.content.clone();
            if name == crate::project_memory::SEARCH && tool_result.ok {
                memory_trace.record_search(&content);
            }
            if tool_result.ok
                && name == "skill_load"
                && args["name"].as_str() == Some(aris_skill::scientific_workflow::NAME)
            {
                needs_scientific = true;
            }
            rejected_wait.observe(&name, &args, tool_result.ok, &content);
            if renewable && tool_result.ok && !closing_batch {
                receipts.observe(&name, &args);
            }
            if tool_result.ok
                && tool_specs.iter().any(|spec| {
                    crate::mcp_catalog::is_native(&spec.function.name)
                        || spec.function.name == crate::mcp_catalog::SEARCH
                })
            {
                if let Some(note) = crate::mcp_rule_actions::observation(&name, &args, &content) {
                    let page = model_policy
                        .tool_result_max_chars
                        .unwrap_or(runtime.config.agent.tool_result_max_chars);
                    let view = if note.chars().count() > page {
                        crate::synthesis::index_context_text(&runtime, &session_id, &note).ok().map(|reference|
                            format!("\n\nARIS literal rule-table observation, indexed separately from the source receipt:\n{reference}"))
                    } else {
                        Some(note)
                    };
                    if let Some(view) = view {
                        let id = batch.as_ref().map_or(&call_id, |b| &b.parent.id);
                        rule_observations
                            .entry(id.clone())
                            .or_insert_with(String::new)
                            .push_str(&view);
                    }
                }
            }
            if name == crate::mcp_catalog::SEARCH && tool_result.ok {
                if let Ok(matches) = serde_json::from_str::<Vec<String>>(&content) {
                    for matched in matches {
                        if !found_this_step.contains(&matched) {
                            found_this_step.push(matched);
                        }
                    }
                }
            }
            if let Some(class) =
                crate::reviewer_rules::EditFailure::recognize(&name, tool_result.ok, &content)
            {
                recovery_failures.insert(class);
            }

            let receipt_id = Uuid::new_v4().to_string();
            let receipt_at = Utc::now();
            session.write().append(SessionEvent::ToolResult {
                id: receipt_id.clone(),
                call_id: call_id.clone(),
                name: name.clone(),
                ok: tool_result.ok,
                content: content.clone(),
                at: receipt_at,
            });
            if let Some(scope) = proposal.as_mut().filter(|_| tool_result.ok) {
                scope.observe(&name, &args, &content, _step);
            }
            if let Some(receipt) = tool_result.data.take().filter(|_| tool_result.ok) {
                if crate::project_results::action(&name, &args) == Some("read") {
                    if team_worker && idle.is_none() {
                        reads.publication(&receipt_id, &args, &receipt);
                    }
                    crate::project_results::record_read(&mut memory_trace, &args, receipt);
                } else if name == crate::project_memory::SEARCH && owner.is_some() {
                    reads.search(&receipt_id, receipt);
                }
            }
            if name == "read_file" && tool_result.ok {
                reads.page(&runtime, &receipt_id, &args);
            }
            if name == "agent_tunnel" && tool_result.ok && team_worker && idle.is_none() {
                reads.thread(&receipt_id, &args, &content);
            }
            if let Some(owner) = owner.as_ref().filter(|_| tool_result.ok) {
                // Publish only after the original receipt is readable. Do not
                // acquire team locks while holding a session write guard.
                if matches!(name.as_str(), "web_fetch" | "web_crawl") {
                    crate::tunnel::sources::Observation {
                        owner,
                        session_id: &session_id,
                        task_id: &task_id,
                        run_id: &run_id,
                    }
                    .record(
                        &runtime,
                        &args,
                        &name,
                        &receipt_id,
                        receipt_at,
                        &content,
                    );
                }
                if name == "agent_tunnel"
                    && matches!(
                        args["action"].as_str().map(str::trim),
                        Some("read_source" | "read_thread")
                    )
                    && !scientific_loaded
                {
                    needs_scientific |= serde_json::from_str::<serde_json::Value>(&content)
                        .ok()
                        .is_some_and(|v| v["scientific_workflow"] == true)
                        || aris_skill::scientific_workflow::matches(&content);
                }
            }
            if let Some(active) = batch.as_mut() {
                if let Some(reason) = approval_interruption {
                    active.stop(reason);
                } else {
                    active.record(&call, &tool_result);
                }
                runtime.sessions.persist_now_result(&session)?;
            } else if closing_batch {
                runtime.sessions.persist_now_result(&session)?;
            }
            if output_check.is_some()
                && tool_result.ok
                && matches!(
                    name.as_str(),
                    "write_file" | "edit_file" | "create_file" | "apply_patch" | "shell"
                )
            {
                check_written_files = true;
            }
            record_event(
                &runtime,
                EventEnvelope::new(
                    "tool.result",
                    json!({"call_id": call_id.clone(), "name": name.clone(), "ok": tool_result.ok, "content": content.clone()}),
                )
                .with_source(EventSource::Tool)
                .with_turn(turn_id.clone())
                .with_step(step_id.clone()),
            Some(&task_id),
            Some(&run_id),
        );

            if runtime.config.learn.enabled && runtime.settings.read().memory_generate {
                let note = if name == crate::project_results::NAME {
                    format!(
                        "project result {}",
                        crate::project_results::action(&name, &args).unwrap_or("lookup")
                    )
                } else if name == "skill_load" {
                    format!(
                        "loaded skill {}",
                        args.get("name").and_then(|v| v.as_str()).unwrap_or("?")
                    )
                } else {
                    content.chars().take(100).collect::<String>()
                };
                runtime.learn.record_tool_outcome_detailed(
                    &user_text,
                    &name,
                    args.get("name").and_then(|v| v.as_str()),
                    tool_result.ok,
                    note,
                );
            }
            if name == "skill_load" {
                if let Some(sk) = args.get("name").and_then(|v| v.as_str()) {
                    runtime.ctm.observe_skill_load(sk, tool_result.ok);
                }
            } else {
                runtime.ctm.observe_tool(&name, tool_result.ok);
            }

            if tool_result.ok && name == crate::mcp_continuation::REQUEST {
                let response: serde_json::Value = serde_json::from_str(&content)?;
                if response["state"] == "waiting_for_input" {
                    saved_wait_question = Some(
                        response["question"]
                            .as_str()
                            .context("Saved MCP checkpoint has no question")?
                            .to_owned(),
                    );
                }
            }
            let preview: String = content.chars().take(160).collect();
            let _ = event_tx
                .send(AgentEvent::ToolFinished {
                    name,
                    call_id,
                    ok: tool_result.ok,
                    preview,
                })
                .await;
            if saved_wait_question.is_some() {
                // Remaining proposals in this model batch have not run.
                break;
            }
        }
        if !found_this_step.is_empty() && found_this_step != discovered_mcp_tools {
            discovered_mcp_tools = found_this_step;
            tool_gen = u64::MAX;
        }

        session.write().append(SessionEvent::StepEnd {
            id: step_id.clone(),
            turn_id: turn_id.clone(),
            at: Utc::now(),
        });
        record_event(
            &runtime,
            EventEnvelope::new("step.ended", json!({"reason": "tool_calls"}))
                .with_source(EventSource::Core)
                .with_turn(turn_id.clone())
                .with_step(step_id.clone()),
            Some(&task_id),
            Some(&run_id),
        );
        // Debounced durable flush between steps (not per tool / not per token).
        runtime.sessions.mark_dirty(&session);
        runtime.sessions.flush_dirty();
        runtime.learn.flush_dirty();
        save_step_checkpoint(&runtime, &session, &task_id, &run_id, _step);
        if let Some(question) = &saved_wait_question {
            // Publish the durable question immediately. The next model request
            // belongs to the operator's next turn.
            session.write().append(SessionEvent::AssistantMessage {
                provider_items: None,
                replay_route: None,
                id: Uuid::new_v4().to_string(),
                text: question.clone(),
                reasoning: None,
                at: Utc::now(),
            });
            record_event(
                &runtime,
                EventEnvelope::new("assistant.message", json!({"text":question}))
                    .with_source(EventSource::Core)
                    .with_turn(turn_id.clone())
                    .with_step(step_id.clone()),
                Some(&task_id),
                Some(&run_id),
            );
            let _ = event_tx.send(AgentEvent::TextDelta(question.clone())).await;
            completed_response = true;
            break;
        }
    }

    if !completed_response && !*cancel_rx.borrow() && !*pause_rx.borrow() {
        let unresolved_message = rejected_wait
            .error()
            .map(|err| format!("Step budget exhausted with unresolved MCP work: {err}"));
        let message = if let Some(detail) = unresolved_message.as_deref() {
            detail
        } else if max_steps == 0 {
            "goal has no executable steps"
        } else {
            "maximum agent steps exceeded"
        };
        record_event(
            &runtime,
            EventEnvelope::new("task.max_steps_exceeded", json!({"max_steps": max_steps}))
                .with_source(EventSource::System)
                .with_turn(turn_id.clone()),
            Some(&task_id),
            Some(&run_id),
        );
        record_task_feedback(&runtime, &task_id, &run_id, false, message);
        review.finish(&lease, TaskState::Failed, RunState::Failed);
        return Err(anyhow::anyhow!("{message}"));
    }

    // The streamed final answer or a saved input question has already been
    // delivered. Signal late changes without reopening or rerunning the task.
    if completed_response && !*cancel_rx.borrow() && !*pause_rx.borrow() {
        if let Some(update) = memory_trace.late_update(&runtime) {
            update.record(&mut session.write(), &turn_id);
        }
    }
    session.write().append(SessionEvent::TurnEnd {
        id: turn_id.clone(),
        at: Utc::now(),
    });
    memory_trace.retain_current_uses(&mut answer_uses);
    drop(memory_trace);
    runtime.sessions.persist_now(&session);
    runtime.learn.flush_dirty();
    if *cancel_rx.borrow() {
        record_task_feedback(&runtime, &task_id, &run_id, false, "run cancelled");
        review.finish(&lease, TaskState::Cancelled, RunState::Cancelled);
    } else if *pause_rx.borrow() {
        record_task_feedback(&runtime, &task_id, &run_id, false, "run paused");
        match runtime.tasks.task(&task_id).map(|task| task.state) {
            Some(TaskState::Queued) => {
                review.finish(&lease, TaskState::Queued, RunState::Cancelled)
            }
            Some(TaskState::Cancelled) => {
                review.finish(&lease, TaskState::Cancelled, RunState::Cancelled)
            }
            Some(TaskState::Completed) => {
                review.finish(&lease, TaskState::Completed, RunState::Completed)
            }
            _ => review.finish(&lease, TaskState::Paused, RunState::Paused),
        }
    } else {
        let goal = runtime.tasks.task(&task_id).map(|task| {
            let mut goal = task.goal;
            for criterion in requested_commands {
                if !goal.verification.contains(&criterion) {
                    goal.verification.push(criterion)
                }
            }
            goal
        });
        // Final criteria may depend on the missing values. Local partial
        // artifacts were checked before this turn's wait was accepted.
        let report = goal
            .as_ref()
            .filter(|_| saved_wait_question.is_none())
            .map(|goal| {
                if goal.has_verification() {
                    record_event(
                        &runtime,
                        EventEnvelope::new(
                            "verification.started",
                            json!({"criteria": goal.verification}),
                        )
                        .with_source(EventSource::Core)
                        .with_turn(turn_id.clone()),
                        Some(&task_id),
                        Some(&run_id),
                    );
                    verify_goal_with_outputs(
                        &runtime.workspace_root,
                        goal,
                        &session.read(),
                        &local_outputs,
                    )
                } else {
                    record_event(
                        &runtime,
                        EventEnvelope::new(
                            "verification.skipped",
                            json!({"reason": "no_criteria"}),
                        )
                        .with_source(EventSource::Core)
                        .with_turn(turn_id.clone()),
                        Some(&task_id),
                        Some(&run_id),
                    );
                    crate::verification::VerificationReport::skipped()
                }
            });
        let verification_passed = report.as_ref().is_none_or(|report| report.passed);
        if let Some(report) = report.as_ref().filter(|report| !report.checks.is_empty()) {
            let event_type = if report.passed {
                "verification.passed"
            } else {
                "verification.failed"
            };
            record_event(
                &runtime,
                EventEnvelope::new(event_type, json!(report))
                    .with_source(if report.passed {
                        EventSource::Core
                    } else {
                        EventSource::System
                    })
                    .with_turn(turn_id.clone()),
                Some(&task_id),
                Some(&run_id),
            );
        }
        let waiting = session
            .read()
            .pending_mcp
            .as_ref()
            .filter(|c| verification_passed && c.waiting())
            .cloned();
        if let Some(checkpoint) = waiting {
            record_event(&runtime, EventEnvelope::new("task.input_requested", json!({
                "session_id":session_id,"question":checkpoint.question_for_user(),"pending":checkpoint.pending,
                "completed_call_ids":checkpoint.completed.iter().map(|r| &r.call_id).collect::<Vec<_>>()
            })).with_source(EventSource::Core).with_turn(turn_id.clone()), Some(&task_id),Some(&run_id));
            lease.finish(TaskState::WaitingEvent, RunState::WaitingEvent)?;
        } else if verification_passed {
            record_task_feedback(&runtime, &task_id, &run_id, true, "run completed");
            lease.finish(TaskState::Completed, RunState::Completed)?;
            let cleared = session
                .write()
                .pending_mcp
                .take_if(|c| c.task_id == task_id)
                .is_some();
            if cleared {
                runtime.sessions.persist_now_result(&session)?;
            }
            if primary_reader && !answer_uses.is_empty() && runtime.memory_access() == (true, true) {
                session.write().remember_memory_use(&answer_uses);
                runtime.sessions.persist_now(&session);
            }
            crate::project_memory::MemoryTrace::record_turn_use(&runtime, answer_uses).await;
        } else {
            let detail = report
                .as_ref()
                .and_then(|report| report.checks.iter().find(|check| !check.passed))
                .map(|check| format!("{}: {}", check.criterion, check.detail))
                .unwrap_or_else(|| "goal verification failed".into());
            record_task_feedback(&runtime, &task_id, &run_id, false, &detail);
            review.finish(&lease, TaskState::Failed, RunState::Failed);
            return Err(anyhow::anyhow!(detail));
        }
    }
    record_event(
        &runtime,
        EventEnvelope::new("turn.ended", json!({"session_id": session_id}))
            .with_source(EventSource::Core)
            .with_turn(turn_id.clone()),
        Some(&task_id),
        Some(&run_id),
    );
    drop(review);
    let _ = event_tx.send(AgentEvent::TurnEnded(turn_id)).await;
    Ok(())
}

fn model_tool_spec(
    definition: aris_tools::ToolDefinition,
    policy: &crate::ModelPolicy,
) -> ToolSpec {
    // Remote contracts may carry essential field descriptions, examples or
    // constraints. Search bounds how many contracts a compact model sees.
    let native = crate::mcp_catalog::is_native(&definition.name);
    let compact = policy.compact_tool_schemas && !native;
    let description = if native {
        // Provider-safe aliases may truncate names. Keep the discovered
        // identity visible so users' exact references still match.
        format!("[{}] {}", definition.name, definition.description)
    } else if compact {
        compact_tool_description(&definition.description, 320)
    } else {
        definition.description
    };
    ToolSpec {
        kind: "function".into(),
        function: ToolFunctionSpec {
            name: definition.name,
            description,
            parameters: if compact {
                compact_tool_schema(
                    &definition.parameters,
                    policy.tool_schema_chars.unwrap_or(2_400),
                )
            } else {
                definition.parameters
            },
        },
    }
}

/// Official-aligned `agent/pre-step`: assemble routing sections once.
/// Returns CTM tick notes for non-blocking UI fan-out.
fn prepare_turn_cognition(
    runtime: &Runtime,
    prompt: &mut crate::SystemPromptBuilder,
    user_text: &str,
    small_model: bool,
) -> Vec<(usize, String)> {
    let settings = runtime.settings.read().clone();
    let memory_inject = runtime.config.learn.enabled && settings.memory_inject;
    runtime.learn.set_enabled(
        memory_inject,
        runtime.config.learn.enabled && settings.memory_generate,
    );
    let skill_topk = if small_model {
        runtime.config.agent.skill_prompt_topk.min(2)
    } else {
        runtime.config.agent.skill_prompt_topk
    };
    let plugin_topk = if small_model {
        runtime.config.agent.plugin_prompt_topk.min(1)
    } else {
        runtime.config.agent.plugin_prompt_topk
    };
    let weights = runtime.learn.weights();
    let mut boost = weights;

    // Cheap channel registration (names only) — no BM25 before CTM.
    let skill_names: Vec<String> = runtime
        .skills
        .read()
        .as_ref()
        .map(|c| c.list().into_iter().map(|s| s.name).take(64).collect())
        .unwrap_or_default();
    let plugin_ids: Vec<String> = runtime
        .plugins
        .read()
        .as_ref()
        .map(|p| p.ids())
        .unwrap_or_default();

    runtime.ctm.ensure_channels(&skill_names, &plugin_ids);
    let snapshot = runtime.ctm.think(user_text, &skill_names, &plugin_ids);

    for (i, name) in snapshot.recommended_skills.iter().enumerate() {
        let key = format!("skill:{name}");
        let bump = 1.8 - i as f32 * 0.15;
        *boost.entry(key).or_insert(0.0) += bump.max(0.4);
    }
    for (i, id) in snapshot.recommended_plugins.iter().enumerate() {
        let key = format!("plugin:{id}");
        let bump = 1.6 - i as f32 * 0.15;
        *boost.entry(key).or_insert(0.0) += bump.max(0.3);
    }

    let mut sections: HashMap<&str, String> = HashMap::new();
    sections.insert("learn", runtime.learn.prompt_section(user_text));

    // The native discovery tools provide descriptions, examples and resources
    // on demand. The per-turn hint only has to identify their ranked matches.
    if let Some(skills) = runtime.skills.read().clone() {
        let ranked = aris_skill::rank_skills(&skills, user_text, &boost, skill_topk);
        let names: Vec<_> = ranked.into_iter().map(|r| r.summary.name).collect();
        sections.insert("skills", names.join(", "));
    }
    if let Some(plugins) = runtime.plugins.read().clone() {
        let ranked = aris_plugin::rank_plugins(&plugins, user_text, &boost, plugin_topk);
        let ids: Vec<_> = ranked.into_iter().map(|r| r.id).collect();
        sections.insert("plugins", ids.join(", "));
    }
    if memory_inject && !snapshot.prompt_section.is_empty() {
        sections.insert("continuous_thought", snapshot.prompt_section);
    } else if !memory_inject {
        sections.insert("continuous_thought", String::new());
    }

    prompt.set_sections(sections);

    snapshot.ticks.into_iter().map(|t| (t.t, t.note)).collect()
}

#[derive(Default)]
struct MessageIndex {
    views: HashMap<[u8; 32], String>,
    private: crate::tunnel::result_threads::pages::Pages,
}

fn index_long_messages(
    runtime: &Runtime,
    session_id: &str,
    messages: &mut [aris_llm::ChatMessage],
    input_page: usize,
    tool_page: usize,
    context_index: Option<usize>,
    cache: &mut MessageIndex,
) -> anyhow::Result<()> {
    use sha2::{Digest, Sha256};
    let mut evidence_reads = std::collections::HashSet::new();
    let mut result_calls = std::collections::HashSet::new();
    let mut peer_calls = std::collections::HashSet::new();
    let mut discussions = std::collections::HashSet::new();
    for (index, message) in messages.iter_mut().enumerate() {
        for call in message.tool_calls.iter().flatten() {
            let Some(id) = &call.id else { continue };
            // Gateways may reuse call IDs in later turns. Follow actual native
            // calls in sequence; an arbitrary tool's output cannot impersonate a read.
            evidence_reads.remove(id);
            result_calls.remove(id);
            peer_calls.remove(id);
            discussions.remove(id);
            let Some(function) = &call.function else {
                continue;
            };
            if matches!(
                function.name.as_deref(),
                Some(crate::project_results::NAME | crate::project_memory::SEARCH)
            ) {
                result_calls.insert(id.clone());
                continue;
            }
            if !matches!(function.name.as_deref(), Some("read_file" | "agent_tunnel")) {
                continue;
            }
            let Some(args) = function
                .arguments
                .as_deref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            else {
                continue;
            };
            if function.name.as_deref() == Some("agent_tunnel") {
                if matches!(
                    args["action"].as_str().map(str::trim),
                    Some("read_thread" | "result_threads")
                ) {
                    discussions.insert(id.clone());
                } else if crate::tunnel::sources::lookup(&args) {
                    peer_calls.insert(id.clone());
                }
                continue;
            }
            if let Some(path) = args["path"].as_str() {
                let path = std::path::Path::new(path);
                let path = path.strip_prefix(&runtime.workspace_root).unwrap_or(path);
                if path.starts_with(".aris/evidence") {
                    evidence_reads.insert(id.clone());
                }
            }
        }
        if message.role == aris_llm::Role::Tool
            && message
                .tool_call_id
                .as_ref()
                .is_some_and(|id| evidence_reads.remove(id))
        {
            // The page is already the transport representation. A Chinese page,
            // JSON escaping or read_file's line numbers can exceed the inline
            // preference even when the caller requests exactly one line.
            continue;
        }
        let result_page = context_index == Some(index)
            || message.role == aris_llm::Role::Tool
                && message
                    .tool_call_id
                    .as_ref()
                    .is_some_and(|id| result_calls.remove(id));
        let peer_page = message.role == aris_llm::Role::Tool
            && message
                .tool_call_id
                .as_ref()
                .is_some_and(|id| peer_calls.remove(id));
        let discussion = message.role == aris_llm::Role::Tool
            && message
                .tool_call_id
                .as_ref()
                .is_some_and(|id| discussions.remove(id));
        let inline = match message.role {
            aris_llm::Role::Tool => tool_page,
            aris_llm::Role::User => input_page,
            _ => continue,
        };
        let Some(aris_llm::ContentPart::Text(body)) = &mut message.content else {
            continue;
        };
        if inline == 0 || body.len() <= inline {
            continue;
        }
        let mut digest = Sha256::new();
        digest.update([if discussion {
            3
        } else if peer_page {
            2
        } else {
            u8::from(result_page)
        }]);
        digest.update(body.as_bytes());
        let key: [u8; 32] = digest.finalize().into();
        let view = match cache.views.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let scope = if peer_page {
                    Some(crate::tunnel::sources::page_scope(session_id))
                } else {
                    result_page.then(|| crate::project_results::page_scope(session_id))
                };
                let reference = if discussion {
                    cache.private.index(session_id, body)?
                } else {
                    crate::synthesis::index_context_text(
                        runtime,
                        scope.as_deref().unwrap_or(session_id),
                        body,
                    )?
                };
                let opening: String = body.chars().take(320).collect();
                entry.insert(format!("Complete text available via read_file. Read the referenced JSONL pages in order (offset and limit count lines); use each record's text to retrieve the original.\n{reference}\nOpening excerpt:\n{opening}"))
            }
        };
        body.clone_from(view);
    }
    Ok(())
}

fn record_event(
    runtime: &Runtime,
    mut event: EventEnvelope,
    task_id: Option<&str>,
    run_id: Option<&str>,
) {
    if let Some(task_id) = task_id {
        event = event.with_task(task_id.to_string());
    }
    if let Some(run_id) = run_id {
        event = event.with_run(run_id.to_string());
    }
    if let Err(err) = runtime.record_event(event) {
        tracing::error!(error = %err, "failed to persist protocol event");
    }
}

fn save_step_checkpoint(
    runtime: &Runtime,
    session: &Arc<RwLock<Session>>,
    task_id: &str,
    run_id: &str,
    step: usize,
) {
    let mut checkpoint = CheckpointRecord::new(
        task_id.to_string(),
        run_id.to_string(),
        runtime.events.latest_sequence(),
    );
    checkpoint.step_index = (step + 1) as u32;
    checkpoint.session_event_count = session.read().events.len() as u64;
    if let Err(err) = runtime.tasks.save_checkpoint(checkpoint) {
        tracing::warn!(error = %err, task_id, run_id, step = step + 1, "failed to persist step checkpoint");
    }
}

struct TerminalTurnReview<'a> {
    runtime: &'a Arc<Runtime>,
    session: &'a Arc<RwLock<Session>>,
    run_id: &'a str,
    tracked: bool,
}

impl TerminalTurnReview<'_> {
    fn finish(&self, lease: &RunLease, task_state: TaskState, run_state: RunState) {
        // A failed first request can be the only record after TurnStart.
        // Workers and chats with learning off need it on disk as well.
        if task_state == TaskState::Failed {
            self.runtime.sessions.persist_now(self.session);
        }
        if let Err(err) = lease.finish(task_state, run_state) {
            tracing::warn!(
                error = %err,
                task_id = lease.task_id(),
                run_id = lease.run_id(),
                "failed to finish durable run"
            );
        }
    }
}

impl Drop for TerminalTurnReview<'_> {
    fn drop(&mut self) {
        if self.tracked {
            crate::review_intents::recover_turn(self.runtime, self.run_id);
        }
    }
}

struct ActiveAgentGuard {
    runtime: Arc<Runtime>,
    task_id: String,
}

impl Drop for ActiveAgentGuard {
    fn drop(&mut self) {
        self.runtime.clear_agent_handle(&self.task_id);
    }
}

fn record_task_feedback(runtime: &Runtime, task_id: &str, run_id: &str, ok: bool, note: &str) {
    if !runtime.config.learn.enabled || !runtime.settings.read().memory_generate {
        return;
    }
    let Some(task) = runtime.tasks.task(task_id) else {
        return;
    };
    let attempt = runtime
        .tasks
        .run(run_id)
        .map(|run| run.attempt)
        .unwrap_or(1);
    runtime
        .learn
        .record_task_outcome(task_id, run_id, &task.goal.outcome, attempt, ok, note);
    let _ = runtime.record_event(
        EventEnvelope::new(
            "learning.feedback",
            json!({
                "task_id": task_id,
                "run_id": run_id,
                "attempt": attempt,
                "goal": task.goal.outcome,
                "ok": ok,
                "note": note,
            }),
        )
        .with_source(EventSource::System)
        .with_task(task_id.to_string())
        .with_run(run_id.to_string()),
    );
    runtime.learn.flush_dirty();
}

fn transition_durable_state(
    runtime: &Runtime,
    task_id: &str,
    run_id: &str,
    task_state: TaskState,
    run_state: RunState,
) {
    if let Err(err) = runtime.tasks.transition_task(task_id, task_state) {
        tracing::warn!(error = %err, task_id, "failed to transition durable task state");
    }
    if let Err(err) = runtime.tasks.transition_run(run_id, run_state) {
        tracing::warn!(error = %err, run_id, "failed to transition durable run state");
    }
}

async fn execute_tool_with_timeout(
    runtime: &Runtime,
    call: &ToolCall,
    ctx: &ToolContext,
    private: &crate::tunnel::result_threads::pages::Pages,
    metadata_timeout_secs: Option<u64>,
) -> aris_tools::ToolResult {
    let timeout_secs = metadata_timeout_secs
        .unwrap_or(runtime.config.agent.tool_timeout_secs)
        .max(1);
    let guarded = match crate::mcp_continuation::guard_call(runtime, call, &ctx.agent_id) {
        Ok(guarded) => guarded,
        Err(error) => return aris_tools::ToolResult::error(error.to_string()),
    };
    let result = match tokio::time::timeout(
        std::time::Duration::from_secs(timeout_secs),
        private.dispatch(call, ctx, runtime.pipeline.execute_with_receipt(call, ctx)),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => aris_tools::ToolResult::error("tool timed out"),
    };
    if guarded && result.ok {
        if let Err(error) =
            crate::mcp_continuation::acknowledge(runtime, call, &ctx.agent_id, &result.content)
        {
            return aris_tools::ToolResult::error(format!(
                "Service acknowledged this operation but its receipt could not be saved: {error}"
            ));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_policy_preserves_native_mcp_contracts() {
        let input = json!({
            "type": "object",
            "properties": {"item": {"type": "string", "description": "Use the identifier returned by inventory", "examples": ["item_123"]}},
            "required": ["item"],
            "additionalProperties": false,
        });
        let policy = crate::ModelPolicy {
            compact_tool_schemas: true,
            tool_schema_chars: Some(40),
            ..crate::ModelPolicy::standard()
        };
        let tool = aris_tools::ToolDefinition::builtin(
            "mcp.store.reserve",
            "Reserve one item",
            input.clone(),
        );
        let function = model_tool_spec(tool, &policy).function;
        assert_eq!(function.parameters, input);
        assert!(function.description.contains("mcp.store.reserve"));
    }

    #[tokio::test]
    async fn short_host_waits_for_its_claimed_review_and_skips_unrelated_corruption() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), true);
        let runtime = &fixture.runtime;
        let _worker = runtime.reviewer_drain.lock().await;
        let session = runtime.sessions.create();
        let session_id = session.read().id.clone();
        let (tx, mut rx) = mpsc::channel(64);
        AgentLoop::new(runtime.clone())
            .run_turn(session, "First turn".into(), tx)
            .await
            .unwrap()
            .cancel();
        let mut turn = None;
        loop {
            match rx.recv().await.unwrap() {
                AgentEvent::TurnStarted(id) => turn = Some(id),
                AgentEvent::Done => break,
                _ => {}
            }
        }
        let turn = turn.unwrap();
        let root = runtime.project_memory.home().join("workflow-reviews");
        let other = root.join("a".repeat(64));
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("subject.json"), "invalid JSON").unwrap();
        let report =
            crate::workflow_reviewer::get(runtime, Some("chat"), Some(&session_id)).unwrap();
        assert_eq!(report["history"].as_array().unwrap().len(), 1);
        let job = root.join(report["review"]["id"].as_str().unwrap());
        let held = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(job.join("lease"))
            .unwrap();
        fs2::FileExt::lock_exclusive(&held).unwrap();
        let wait = crate::workflow_reviewer::wait_for_revision(runtime, "chat", &session_id, &turn);
        tokio::pin!(wait);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(60), &mut wait)
                .await
                .is_err()
        );
        drop(held);
        tokio::time::timeout(std::time::Duration::from_secs(5), wait)
            .await
            .unwrap()
            .unwrap();
        let report =
            crate::workflow_reviewer::get(runtime, Some("chat"), Some(&session_id)).unwrap();
        assert_eq!(report["review"]["status"], "completed");
    }

    #[tokio::test]
    async fn workflow_reviews_queue_independent_turns_and_replacement_goals_before_done() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), true);
        let runtime = &fixture.runtime;
        let _worker = runtime.reviewer_drain.lock().await;
        let agent = AgentLoop::new(runtime.clone());
        let session = runtime.sessions.create();
        let session_id = session.read().id.clone();
        let (tx, mut rx) = mpsc::channel(64);
        agent
            .run_turn(session.clone(), "A standalone turn".into(), tx)
            .await
            .unwrap()
            .cancel();
        while !matches!(rx.recv().await.unwrap(), AgentEvent::Done) {}
        let review =
            crate::workflow_reviewer::get(runtime, Some("session"), Some(&session_id)).unwrap();
        assert_eq!(review["history"].as_array().unwrap().len(), 1);
        assert_eq!(review["review"]["subject_kind"], "chat");
        assert_eq!(review["review"]["outcome"], "cancelled");

        let mut parent = None;
        // The TUI keeps the previous goal as parent_task_id when the user replaces it.
        for _ in 0..2 {
            let mut task = TaskRecord::new(GoalSpec::new("A durable task")).unwrap();
            task.session_id = Some(session_id.clone());
            task.parent_task_id = parent.clone();
            let task = runtime.tasks.create_task(task).unwrap();
            let (tx, mut rx) = mpsc::channel(64);
            agent
                .run_task(&task.id, session.clone(), task.goal.outcome, tx)
                .await
                .unwrap()
                .cancel();
            while !matches!(rx.recv().await.unwrap(), AgentEvent::Done) {}
            let review =
                crate::workflow_reviewer::get(runtime, Some("task"), Some(&task.id)).unwrap();
            assert_eq!(review["review"]["outcome"], "cancelled");
            assert_eq!(review["review"]["status"], "queued");
            parent = Some(task.id);
        }
        let review = crate::workflow_reviewer::get(runtime, None, None).unwrap();
        assert_eq!(review["history"].as_array().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn project_results_omit_old_pages_without_hiding_unrelated_evidence() {
        use crate::SessionEvent;
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let rt = &fixture.runtime;
        let session = rt.sessions.create();
        let mut session = session.write();
        let text = "retrieved data ".repeat(120);
        let mut search = aris_llm::ChatMessage::assistant("");
        search.tool_calls = Some(vec![serde_json::from_value(json!({
            "index":0, "id":"found", "type":"function",
            "function":{"name":"project_results","arguments":"{}"}
        }))
        .unwrap()]);
        let mut peer = aris_llm::ChatMessage::assistant("");
        peer.tool_calls = Some(vec![serde_json::from_value(json!({
            "index":0, "id":"found", "type":"function",
            "function":{"name":"agent_tunnel","arguments":json!({"action":"read_source","source_id":"shared"}).to_string()}
        })).unwrap()]);
        let mut messages = vec![
            aris_llm::ChatMessage::user(text.clone()),
            search,
            aris_llm::ChatMessage::tool_result("found", text.clone()),
            peer,
            aris_llm::ChatMessage::tool_result("found", text),
        ];
        let mut cache = MessageIndex::default();
        index_long_messages(rt, &session.id, &mut messages, 512, 512, None, &mut cache).unwrap();
        assert_eq!(cache.views.len(), 3);
        let at = chrono::Utc::now();
        session.events.push(SessionEvent::TurnStart {
            id: "old".into(),
            at,
            profile_id: None,
            model_id: None,
            family: None,
        });
        for (index, value) in [
            (2, "prior-publication"),
            (4, "prior-peer"),
            (0, "ordinary-page"),
        ] {
            let data: serde_json::Value =
                serde_json::from_str(messages[index].text().lines().nth(1).unwrap()).unwrap();
            let call_id = "provider-id";
            session.events.push(SessionEvent::ToolCall {
                id: format!("c{index}"),
                call_id: call_id.into(),
                name: "read_file".into(),
                arguments: json!({"path": data["content_path"]}),
                at,
            });
            session.events.push(SessionEvent::ToolResult {
                id: format!("r{index}"),
                call_id: call_id.into(),
                name: "read_file".into(),
                content: value.into(),
                ok: true,
                at,
            });
        }
        let current = serde_json::to_string(&session.derive_messages("test")).unwrap();
        assert!(current.contains("prior-publication") && current.contains("ordinary-page"));
        assert!(current.contains("prior-peer"));
        let fork = session.fork_clone();
        let mut edited = session.clone();
        edited.append(SessionEvent::UserMessage {
            id: "edit".into(),
            text: "Continue".into(),
            at,
        });
        for copy in [fork, edited.fork_from_last_user().unwrap().0] {
            for history in [
                serde_json::to_string(&copy.events).unwrap(),
                serde_json::to_string(&copy.derive_messages("test")).unwrap(),
                copy.transcript_lines().join("\n"),
            ] {
                assert!(history.contains("ordinary-page"));
                assert!(!history.contains("prior-publication") && !history.contains("prior-peer"));
            }
        }
        assert_eq!(
            current,
            serde_json::to_string(&session.derive_messages("test")).unwrap()
        );
        session.events.push(SessionEvent::TurnEnd {
            id: "old".into(),
            at,
        });
        for history in [
            serde_json::to_string(&session.derive_messages("test")).unwrap(),
            session.transcript_lines().join("\n"),
        ] {
            assert!(!history.contains("prior-publication") && history.contains("ordinary-page"));
            assert!(!history.contains("prior-peer"));
        }
    }

    #[tokio::test]
    async fn discussion_pages_live_only_inside_one_workers_turn() {
        let fixture = crate::tests::RuntimeFixture::new(Default::default(), false);
        let rt = &fixture.runtime;
        crate::harness::native_tests::file_tools(rt);
        let id = rt.sessions.create().read().id.clone();
        let owner = ToolContext {
            agent_id: id.clone(),
            cwd: rt.workspace_root.clone(),
            outer_home: rt.outer_home.clone(),
            workspace_outer: rt.workspace_outer.clone(),
            cancel: watch::channel(false).1,
        };
        let other = ToolContext {
            agent_id: "another-session".into(),
            ..owner.clone()
        };
        let body = "稿件内容与历史交付\n".repeat(800);
        let mut request = aris_llm::ChatMessage::assistant("");
        request.tool_calls = Some(vec![serde_json::from_value(json!({
            "index":0, "id":"ask", "type":"function", "function":{"name":"agent_tunnel",
            "arguments":json!({"action":"read_thread","include_original":true}).to_string()}
        }))
        .unwrap()]);
        let mut messages = vec![
            request,
            aris_llm::ChatMessage::tool_result("ask", body.clone()),
        ];
        let mut cache = MessageIndex::default();
        index_long_messages(rt, &id, &mut messages, 512, 512, None, &mut cache).unwrap();
        let reference: serde_json::Value =
            serde_json::from_str(messages[1].text().lines().nth(1).unwrap()).unwrap();
        let path = reference["content_path"].as_str().unwrap();
        assert!(!rt.workspace_root.join(path).exists());
        let mut call = ToolCall {
            id: "page".into(),
            name: "read_file".into(),
            arguments: json!({"path":path, "offset":1, "limit":1}),
        };
        assert!(
            !execute_tool_with_timeout(rt, &call, &other, &cache.private, None)
                .await
                .ok
        );
        let mut recovered = String::new();
        for n in 1..=reference["part_count"].as_u64().unwrap() {
            call.arguments["offset"] = json!(n);
            let result = execute_tool_with_timeout(rt, &call, &owner, &cache.private, None).await;
            assert!(result.ok, "{}", result.content);
            let part: serde_json::Value =
                serde_json::from_str(result.content.split_once('|').unwrap().1).unwrap();
            assert_eq!(part["part"], n);
            recovered.push_str(part["text"].as_str().unwrap());
        }
        assert_eq!(body, recovered);
        drop(cache);
        assert!(
            !execute_tool_with_timeout(rt, &call, &owner, &Default::default(), None)
                .await
                .ok
        );
        assert!(!rt.workspace_root.join(path).exists());
    }

    #[tokio::test]
    async fn read_file_returns_indexed_unicode_pages_to_the_model_without_reindexing() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let rt = &fixture.runtime;
        let guard = aris_fs::PathGuard::new(aris_fs::PathGuardConfig {
            workspace_root: rt.workspace_root.clone(),
            outer_home: rt.outer_home.clone(),
            workspace_outer: rt.workspace_outer.clone(),
            deny_core_writes: true,
            deny_patterns: vec![],
        })
        .unwrap();
        crate::register_builtin_tools(&rt.tools, Arc::new(aris_fs::FsService::new(guard)));
        let session = rt.sessions.create();
        let id = session.read().id.clone();
        let original = format!("{}报告尾部", "中\"\\".repeat(1100));
        let mut cache = MessageIndex::default();
        let mut user = vec![aris_llm::ChatMessage::user(original.clone())];
        index_long_messages(rt, &id, &mut user, 512, 512, None, &mut cache).unwrap();
        let index: serde_json::Value =
            serde_json::from_str(user[0].text().lines().nth(1).unwrap()).unwrap();
        let ctx = aris_tools::ToolContext {
            agent_id: id.clone(),
            cwd: rt.workspace_root.clone(),
            outer_home: rt.outer_home.clone(),
            workspace_outer: rt.workspace_outer.clone(),
            cancel: watch::channel(false).1,
        };
        let reader = rt.tools.get("read_file").unwrap();
        let mut recovered = String::new();
        for n in 1..=index["part_count"].as_u64().unwrap() {
            let args = json!({"path":index["content_path"],"offset":n,"limit":1});
            let page = reader.call(args.clone(), &ctx).await.unwrap();
            assert!(page.len() > 512);
            let mut call = aris_llm::ChatMessage::assistant("");
            call.tool_calls = Some(vec![serde_json::from_value(json!({
                "index":0,"id":"same-provider-id","type":"function",
                "function":{"name":"read_file","arguments":args.to_string()}
            }))
            .unwrap()]);
            let mut messages = vec![
                call,
                aris_llm::ChatMessage::tool_result("same-provider-id", page.clone()),
            ];
            index_long_messages(rt, &id, &mut messages, 512, 512, None, &mut cache).unwrap();
            let delivered = messages[1].text();
            assert_eq!(delivered, page);
            let (_, record) = delivered.lines().next().unwrap().split_once('|').unwrap();
            let record: serde_json::Value = serde_json::from_str(record).unwrap();
            recovered.push_str(record["text"].as_str().unwrap());
        }
        assert_eq!(recovered, original);
        assert_eq!(cache.views.len(), 1);
    }

    #[tokio::test]
    async fn turn_hints_name_the_matching_skill_and_leave_its_metadata_in_discovery() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let runtime = &fixture.runtime;
        let catalog = Arc::new(aris_skill::SkillCatalog::new(
            runtime.outer_home.join("meta"),
        ));
        let path = runtime.outer_home.join("ledger.md");
        std::fs::write(
            &path,
            "---\nname: ledger\ndescription: Check order counts against the closing balance\n---\nUse the dated receipt from the ledger.",
        ).unwrap();
        catalog
            .mount_path(&path, aris_skill::SkillSource::Runtime)
            .unwrap();
        runtime.attach_skills(catalog.clone());
        let mut prompt = runtime.prompt.read().clone();
        prepare_turn_cognition(runtime, &mut prompt, "check the ledger", false);
        let (_, context) = prompt.render_for_turn();
        assert_eq!(context.trim(), "## skills\nledger");
        let skill = catalog.get("ledger").unwrap();
        assert_eq!(
            skill.summary.description,
            "Check order counts against the closing balance"
        );
        assert!(skill.body.contains("dated receipt"));
    }

    #[tokio::test]
    async fn cognition_drops_stale_memory_when_existing_tui_toggle_changes() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), true);
        let runtime = &fixture.runtime;
        runtime
            .learn
            .record_tool_outcome("fixture task", "shell", true, "private learned note");
        let mut prompt = runtime.prompt.read().clone();
        prepare_turn_cognition(runtime, &mut prompt, "fixture task", false);
        assert!(prompt.render().contains("private learned note"));
        runtime.settings.write().memory_inject = false;
        prepare_turn_cognition(runtime, &mut prompt, "fixture task", false);
        assert!(!prompt.render().contains("private learned note"));
        assert!(!runtime
            .prompt
            .read()
            .render()
            .contains("private learned note"));
        assert!(runtime.learn.weights().is_empty());
        assert!(runtime.learn.recall("fixture task", 5).is_empty());
    }

    #[test]
    fn agent_event_protocol_projection_keeps_correlations() {
        let mut context = AgentEventContext::for_session("session-1");
        context.task_id = Some("task-1".into());
        context.run_id = Some("run-1".into());
        context.turn_id = Some("turn-1".into());
        context.step_id = Some("step-1".into());
        let event = AgentEvent::ToolFinished {
            name: "read_file".into(),
            call_id: "call-1".into(),
            ok: true,
            preview: "ok".into(),
        }
        .to_protocol_event(&context);
        assert_eq!(event.schema_version, aris_protocol::SCHEMA_VERSION);
        assert_eq!(event.sequence, 0);
        assert_eq!(event.task_id.as_deref(), Some("task-1"));
        assert_eq!(event.run_id.as_deref(), Some("run-1"));
        assert_eq!(event.turn_id.as_deref(), Some("turn-1"));
        assert_eq!(event.step_id.as_deref(), Some("step-1"));
        assert_eq!(event.payload["session_id"], "session-1");
    }

    #[tokio::test]
    async fn parallel_profiles_keep_models_and_roles_frozen_across_tool_steps() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (ready_tx, mut ready_rx) = mpsc::channel(2);
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let server_release = release.clone();
        let observed = Arc::new(parking_lot::Mutex::new(Vec::<serde_json::Value>::new()));
        let server_observed = observed.clone();
        let server = tokio::spawn(async move {
            let mut workers = Vec::new();
            for _ in 0..5 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let ready = ready_tx.clone();
                let release = server_release.clone();
                let observed = server_observed.clone();
                workers.push(tokio::spawn(async move {
                    let mut request = Vec::new(); let mut buffer = [0u8; 4096];
                    let (offset, length) = loop {
                        let n = socket.read(&mut buffer).await.unwrap(); assert!(n > 0); request.extend_from_slice(&buffer[..n]);
                        if let Some(offset) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                            let headers = String::from_utf8_lossy(&request[..offset]);
                            let length: usize = headers.lines().find_map(|l|l.to_ascii_lowercase().strip_prefix("content-length:").map(|v|v.trim().parse().unwrap())).unwrap();
                            break (offset + 4, length);
                        }
                    };
                    while request.len() < offset + length { let n = socket.read(&mut buffer).await.unwrap(); assert!(n > 0); request.extend_from_slice(&buffer[..n]); }
                    let value: serde_json::Value = serde_json::from_slice(&request[offset..offset+length]).unwrap();
                    let second_step = value["messages"].as_array().unwrap().iter().any(|m|m["role"] == "tool");
                    observed.lock().push(value);
                    if !second_step { ready.send(()).await.unwrap(); release.acquire().await.unwrap().forget(); }
                    let payload = if second_step { json!({"choices":[{"message":{"role":"assistant","content":"complete"},"finish_reason":"stop"}]}) }
                        else { json!({"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"call_one","type":"function","function":{"name":"fixture_noop","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}) };
                    let body = payload.to_string();
                    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes()).await.unwrap();
                }));
            }
            for worker in workers {
                worker.await.unwrap();
            }
        });
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let runtime = fixture.runtime.clone();
        std::fs::write(
            runtime.outer_home.join("credentials.env"),
            "KEI_API_KEY=offline-fixture\n",
        )
        .unwrap();
        let mut drains = Vec::new();
        let mut turn_sessions = Vec::new();
        for (family, model, role) in [
            (crate::ModelFamily::Gpt, "model-a", "role-alpha"),
            (crate::ModelFamily::Gemini, "model-b", "role-beta"),
        ] {
            let mut profile = crate::ModelProfileConfig::new(family, model);
            profile.protocol = Some(aris_llm::LlmProtocol::ChatCompletions);
            profile.base_url = Some(format!("http://{address}/v1"));
            profile.instructions = role.into();
            let agent = AgentLoop::with_profile(runtime.clone(), profile).unwrap();
            let (tx, mut rx) = mpsc::channel(256);
            let session = runtime.sessions.create();
            turn_sessions.push((session.clone(), family.id(), model));
            agent
                .run_turn(session, "Execute fixture task".into(), tx)
                .await
                .unwrap();
            drains.push(tokio::spawn(async move {
                while let Some(event) = rx.recv().await {
                    assert!(!matches!(event, AgentEvent::Error(_)), "{event:?}");
                    if matches!(event, AgentEvent::Done) {
                        break;
                    }
                }
            }));
        }
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            ready_rx.recv().await.unwrap();
            ready_rx.recv().await.unwrap();
        })
        .await
        .unwrap();
        runtime.llm.set_model("mutated-global-model");
        runtime
            .prompt
            .write()
            .set_section("agent_role", "global-poison");
        release.add_permits(2);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            for drain in drains {
                drain.await.unwrap();
            }
        })
        .await
        .unwrap();
        let requests = observed.lock().clone();
        assert_eq!(requests.len(), 4);
        for model in ["model-a", "model-b"] {
            let matching: Vec<_> = requests.iter().filter(|v| v["model"] == model).collect();
            assert_eq!(matching.len(), 2);
            for request in matching {
                let system = request["messages"][0]["content"].as_str().unwrap();
                assert!(system.contains(if model == "model-a" {
                    "role-alpha"
                } else {
                    "role-beta"
                }));
                assert!(!system.contains(if model == "model-a" {
                    "role-beta"
                } else {
                    "role-alpha"
                }));
                assert!(!system.contains("global-poison"));
            }
        }
        for (session, family, model) in &turn_sessions {
            let saved = Session::load_json(
                &runtime
                    .outer_home
                    .join("sessions")
                    .join(format!("{}.json", session.read().id)),
            )
            .unwrap();
            let start = saved
                .events
                .iter()
                .find_map(|event| match event {
                    SessionEvent::TurnStart {
                        profile_id,
                        model_id,
                        family,
                        ..
                    } => Some((profile_id, model_id, family)),
                    _ => None,
                })
                .unwrap();
            assert_eq!(start.0.as_deref(), Some(*family));
            assert_eq!(start.1.as_deref(), Some(*model));
            assert_eq!(start.2.as_deref(), Some(*family));
        }
        // Switching the same session to another profile must not rewrite its first turn.
        let mut profile = crate::ModelProfileConfig::new(crate::ModelFamily::Gemini, "model-b");
        profile.base_url = Some(format!("http://{address}/v1"));
        let agent = AgentLoop::with_profile(runtime.clone(), profile).unwrap();
        let (tx, mut rx) = mpsc::channel(256);
        agent
            .run_turn(
                turn_sessions[0].0.clone(),
                "Continue with the second model".into(),
                tx,
            )
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let Some(event) = rx.recv().await {
                assert!(!matches!(event, AgentEvent::Error(_)), "{event:?}");
                if matches!(event, AgentEvent::Done) {
                    break;
                }
            }
            server.await.unwrap();
        })
        .await
        .unwrap();
        let saved = Session::load_json(
            &runtime
                .outer_home
                .join("sessions")
                .join(format!("{}.json", turn_sessions[0].0.read().id)),
        )
        .unwrap();
        let identities: Vec<_> = saved
            .events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::TurnStart {
                    profile_id,
                    model_id,
                    family,
                    ..
                } => Some((
                    profile_id.as_deref(),
                    model_id.as_deref(),
                    family.as_deref(),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            identities,
            vec![
                (Some("gpt"), Some("model-a"), Some("gpt")),
                (Some("gemini"), Some("model-b"), Some("gemini"))
            ]
        );
    }
}
