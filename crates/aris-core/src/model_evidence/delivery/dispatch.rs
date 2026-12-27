//! Optional whole-dispatch measurements require stricter evidence than the
//! publication itself. Never add durations of parallel roles or price a subset.
use super::{Author, Runtime, SessionEvent, Team, TeamAgent};
use crate::{model_evidence::WorkflowRun, review_intents::is_team_end};
use aris_llm::AttemptStatus;
use chrono::{DateTime, Utc};
use std::collections::HashMap;

type Stamp = DateTime<Utc>;

#[derive(Default)]
pub(super) struct Trace {
    pub start: Option<Stamp>,
    pub end: Option<Stamp>,
    before: Option<Stamp>,
    after: Option<Stamp>,
    last: Option<Stamp>,
    step: Option<String>,
    request: Option<String>,
    success: bool,
    incomplete: bool,
}

impl Trace {
    /// Compute the optional coverage proof in the same pass that validates
    /// authorship. Other conversations and response bodies never enter it.
    pub(super) fn observe(&mut self, e: &SessionEvent, turn: &str, active: bool, ended: bool) {
        use SessionEvent::*;
        let id = match e {
            TurnStart { id, .. } | TurnEnd { id, .. } => id,
            StepStart { turn_id, .. } | StepEnd { turn_id, .. } | ModelReceipt { turn_id, .. } => {
                turn_id
            }
            _ => return,
        };
        let at = e.occurred_at();
        if id != turn {
            self.incomplete |= active;
            if ended {
                self.after = Some(self.after.map_or(at, |old| old.min(at)));
            } else {
                self.before = Some(self.before.map_or(at, |old| old.max(at)));
            }
            return;
        }
        self.incomplete |= self.last.replace(at).is_some_and(|old| old > at);
        match e {
            TurnStart { .. } => self.start = Some(at),
            TurnEnd { .. } => self.end = Some(at),
            StepStart { id, .. } => {
                self.incomplete |=
                    !active || id.is_empty() || self.step.replace(id.clone()).is_some();
                self.success = false;
                self.request = None;
            }
            StepEnd { id, .. } => {
                self.incomplete |=
                    !active || self.step.take().as_ref() != Some(id) || !self.success;
            }
            ModelReceipt { receipt, .. } => {
                let t = &receipt.transport;
                self.incomplete |=
                    !active || self.step.is_none() || self.success || receipt.stage != "worker";
                if let Some(id) = &self.request {
                    self.incomplete |= id != &t.call_id;
                } else {
                    self.incomplete |= t.attempt != 1;
                    self.request = Some(t.call_id.clone());
                }
                self.success = t.status == AttemptStatus::Success;
            }
            _ => unreachable!(),
        }
    }
}

pub(super) struct Capture<'a> {
    start: Stamp,
    end: Stamp,
    spans: HashMap<&'a str, (Stamp, Stamp)>,
    run: WorkflowRun,
}

impl<'a> Capture<'a> {
    pub(super) fn begin(team: &'a Team, count: usize) -> Option<Self> {
        let events = &team.events;
        let last = events.iter().rposition(is_team_end)?;
        if events[last].kind != "finished"
            || !team.tunnel_turns.is_empty()
            || events[last + 1..].iter().any(|e| {
                matches!(
                    e.kind.as_str(),
                    "started" | "admin_started" | "agent_started" | "agent_finished"
                )
            })
        {
            return None;
        }
        let from = events[..last]
            .iter()
            .rposition(is_team_end)
            .map_or(0, |i| i + 1);
        let round = &events[from..last];
        let first = round.iter().position(|e| e.kind == "started")?;
        if round[..first]
            .iter()
            .any(|e| matches!(e.kind.as_str(), "agent_started" | "agent_finished"))
        {
            return None;
        }
        let start = round[first].at.parse::<Stamp>().ok()?;
        let end = events[last].at.parse::<Stamp>().ok()?;
        let elapsed_ms = u64::try_from((end - start).num_milliseconds()).ok()?;
        if elapsed_ms == 0 || end > Utc::now() {
            return None;
        }
        // A busy peer can also be invited without a second agent_started.
        for msg in team
            .tunnels
            .iter()
            .flat_map(|t| &t.messages)
            .filter(|m| m.kind.starts_with("cowork_"))
        {
            for stamp in [
                Some(&msg.at),
                msg.started_at.as_ref(),
                msg.resumed_at.as_ref(),
                msg.delivered_at.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                if (start..=end).contains(&stamp.parse::<Stamp>().ok()?) {
                    return None;
                }
            }
        }
        let mut spans = HashMap::new();
        let mut active = HashMap::new();
        let mut last_at = start;
        let mut parallel = false;
        for event in &round[first + 1..] {
            match event.kind.as_str() {
                "started"
                | "admin_started"
                | "waiting_input"
                | "agent_error"
                | "delivery_reused"
                | "final_review"
                | "dependency_refresh"
                | "cowork_turn_started"
                | "cowork_turn_finished"
                | "recovery_started"
                | "recovery_finished" => return None,
                "agent_started" | "agent_finished" => {}
                _ => continue,
            }
            let id = event.agent_id.as_deref()?;
            let at = event.at.parse::<Stamp>().ok()?;
            if at < last_at || at > end || spans.contains_key(id) {
                return None;
            }
            last_at = at;
            if event.kind == "agent_started" {
                if active.insert(id, at).is_some() {
                    return None;
                }
            } else {
                let open = active.remove(id)?;
                if at <= open || !event.message.ends_with(": completed") {
                    return None;
                }
                // The intervals overlap iff another still running role has
                // already started strictly before this one finished.
                parallel |= active.values().any(|other| *other < at);
                spans.insert(id, (open, at));
            }
        }
        if !active.is_empty() || spans.len() != count {
            return None;
        }
        Some(Self {
            start,
            end,
            spans,
            run: WorkflowRun {
                elapsed_ms,
                parallel,
                lanes: Vec::with_capacity(count),
            },
        })
    }

    /// The publication proof already binds this task, session and latest
    /// completed run. Require their clocks to nest within the same dispatch.
    pub(super) fn include(
        mut self,
        rt: &Runtime,
        agent: &TeamAgent,
        author: &Author,
    ) -> Option<Self> {
        let &(open, close) = self.spans.get(agent.id.as_str())?;
        let run = rt.tasks.run(agent.run_id.as_deref()?)?;
        let trace = &author.trace;
        if trace.incomplete
            || trace.step.is_some()
            || !trace.success
            || trace.before.is_some_and(|t| t >= self.start)
            || trace.after.is_some_and(|t| t <= self.end)
            || run.attempt != 1
            || run.task_id != *agent.task_id.as_ref()?
            || run.started_at < open
            || run.started_at > trace.start?
            || run.updated_at < trace.end?
            || run.updated_at > close
            || agent.depends_on.iter().any(|p| {
                self.spans
                    .get(p.as_str())
                    .is_none_or(|(_, end)| *end > open)
            })
        {
            return None;
        }
        self.run
            .lanes
            .push((author.partner.model.clone(), author.effort.clone()?));
        Some(self)
    }

    pub(super) fn finish(self) -> Option<WorkflowRun> {
        (self.run.lanes.len() == self.spans.len()).then_some(self.run)
    }
}
