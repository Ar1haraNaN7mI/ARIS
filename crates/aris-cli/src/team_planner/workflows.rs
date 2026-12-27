//! Present only anonymous, rated role graphs in the current planning request.
//! Keep these hints out of durable chat messages and public answer rewrites.
use super::{ChatMessage, Runtime};
use anyhow::{Context, Result};
use aris_core::model_evidence::{self, feedback::workflow_hints};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};

const GUIDE: &str = "Each pattern counts distinct teams whose users adopted the delivery or requested revision. Nodes are roles, depends_on uses zero-based node positions, and the last node delivered the result. Adapt useful splits with strong adoption to this request. Keep independent work parallel and prefer fewer handoffs when outcomes are similar. Follow current user requirements, existing roles, fixed models, verified deliveries, budget and schema first. Choose fresh role IDs. Keep these statistics private.";

const MODE_GUIDE: &str = "Modes count only fully measured teams. Solo means one worker, serial means multiple workers with no overlap, parallel means workers actually overlapped. Medians cover dispatch to completion, excluding Admin and Reviewer. Cost is an upper estimate in micro-USD at current local KEI public rates. Missing figures are unknown. For comparable scope and final role, preferred highlights the strongest observed adoption, then time, comparable cost and requests. Use it as a hint. Choose one worker when sufficient, overlap independent contributions when useful, and require dependencies only for real handoffs. Keep historical data out of assignments and answers.";

pub(super) struct Hints<'a> {
    goal: &'a str,
    team: Option<&'a str>,
    sampled_at: DateTime<Utc>,
    sent: Option<Value>,
}

impl<'a> Hints<'a> {
    pub(super) fn new(goal: &'a str, team: Option<&'a str>, sampled_at: DateTime<Utc>) -> Self {
        Self {
            goal,
            team,
            sampled_at,
            sent: None,
        }
    }

    fn packet(&self, rt: &Runtime) -> Option<Value> {
        let patterns = workflow_hints(rt, self.goal, self.team);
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
        if !planning && self.sent.is_none() {
            return Ok(false);
        }
        let packet = self.packet(rt);
        let changed = self.sent.is_some() && self.sent != packet;
        let next = if planning { packet } else { None };
        if self.sent != next {
            let mut body: Value = serde_json::from_str(&current.text())?;
            let fields = body.as_object_mut().context("Missing planning request")?;
            if let Some(value) = &next {
                fields.insert("project_workflows".into(), value.clone());
            } else {
                fields.remove("project_workflows");
            }
            *current = ChatMessage::user(serde_json::to_string(&body)?);
            self.sent = next;
        }
        Ok(changed)
    }
}
