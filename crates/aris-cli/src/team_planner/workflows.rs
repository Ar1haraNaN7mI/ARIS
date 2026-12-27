//! Present only anonymous, rated role graphs in the current planning request.
//! Keep these hints out of durable chat messages and public answer rewrites.
use super::{ChatMessage, Runtime};
use anyhow::{Context, Result};
use aris_core::model_evidence::{self, feedback::matching_workflows, WorkflowScope, WorkflowTask};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

const GUIDE: &str = "Each pattern counts distinct teams whose users adopted the delivery or requested revision. Nodes are roles, depends_on uses zero-based node positions, and the last node delivered the result. Adapt useful splits with strong adoption to this request. Keep independent work parallel and prefer fewer handoffs when outcomes are similar. Follow current user requirements, existing roles, fixed models, verified deliveries, budget and schema first. Choose fresh role IDs. Keep these statistics private.";

const MODE_GUIDE: &str = "Modes count only fully measured teams. Solo means one worker, serial means multiple workers with no overlap, parallel means workers actually overlapped. Medians cover dispatch to completion, excluding Admin and Reviewer. Cost is an upper estimate in micro-USD at current local KEI public rates. Missing figures are unknown. For comparable scope and final role, preferred highlights the strongest observed adoption, then time, comparable cost and requests. Use it as a hint. Choose one worker when sufficient, overlap independent contributions when useful, and require dependencies only for real handoffs. Keep historical data out of assignments and answers.";

pub(super) struct Hints<'a> {
    pub task: WorkflowTask,
    team: Option<&'a str>,
    sampled_at: DateTime<Utc>,
    sent: Option<Value>,
    scope_sent: bool,
}

impl<'a> Hints<'a> {
    pub(super) fn new(goal: &str, team: Option<&'a str>, sampled_at: DateTime<Utc>) -> Self {
        Self::for_task(WorkflowTask::new(goal), team, sampled_at)
    }

    pub(super) fn for_task(
        task: WorkflowTask,
        team: Option<&'a str>,
        sampled_at: DateTime<Utc>,
    ) -> Self {
        Self {
            task,
            team,
            sampled_at,
            sent: None,
            scope_sent: false,
        }
    }

    // A current-task cue also works in an empty project. Never convert
    // requested breadth or brevity into a preset number of workers.
    fn scope(&self) -> Option<Value> {
        let scope = self.task.scope?;
        let guidance = match scope {
            WorkflowScope::Focused if self.team.is_some() =>
                "Narrow task or short output. Answer directly when possible. Reuse a suitable worker for necessary operations.",
            WorkflowScope::Focused =>
                "Narrow task or short output. Choose the simplest valid plan and minimize handoffs.",
            WorkflowScope::Extended =>
                "Look for independent items or sources to process concurrently. Merge evidence through actual dependencies. Length alone does not justify extra roles.",
            WorkflowScope::Condensed =>
                "Investigate the requested sources or items, parallelizing independent checks when useful. Keep verification thorough and the final delivery concise.",
        };
        Some(json!({"kind":scope, "hint":guidance}))
    }

    fn packet(&self, rt: &Runtime) -> Option<Value> {
        let patterns = matching_workflows(rt, &self.task, self.team);
        if patterns.is_empty() || !model_evidence::still_current(rt, self.sampled_at) {
            return None;
        }
        let mut guidance = GUIDE.to_owned();
        if patterns.iter().any(|pattern| !pattern.modes.is_empty()) {
            guidance.push(' ');
            guidance.push_str(MODE_GUIDE);
        }
        if self.team.is_some() {
            guidance.push_str(" Answer simple requests directly. Reuse existing workers and create only missing roles.");
        }
        Some(json!({"patterns":patterns,"guidance":guidance}))
    }

    /// Re-read before each retry. A withdrawn sample can invalidate an
    /// unpublished answer draft even when the current call has no tools.
    pub(super) fn refresh(
        &mut self,
        rt: &Runtime,
        current: &mut ChatMessage,
        planning: bool,
    ) -> Result<bool> {
        if !planning && self.sent.is_none() && !self.scope_sent {
            return Ok(false);
        }
        let packet = self.packet(rt);
        let changed = self.sent.is_some() && self.sent != packet;
        let next = if planning { packet } else { None };
        let include_scope = planning && self.task.scope.is_some();
        if self.sent != next || self.scope_sent != include_scope {
            let mut body: Value = serde_json::from_str(&current.text())?;
            let fields = body.as_object_mut().context("Missing planning request")?;
            if let Some(value) = &next {
                fields.insert("project_workflows".into(), value.clone());
            } else {
                fields.remove("project_workflows");
            }
            if let Some(scope) = self.scope().filter(|_| include_scope) {
                fields.insert("request_scope".into(), scope);
            } else {
                fields.remove("request_scope");
            }
            self.scope_sent = include_scope;
            *current = ChatMessage::user(serde_json::to_string(&body)?);
            self.sent = next;
        }
        Ok(changed)
    }
}
