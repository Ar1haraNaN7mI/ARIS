//! Every write here shares the scheduler's state transaction and controller
//! lease. In particular we never infer a turn from the latest session, run id,
//! event order, or a time range.
use super::{admin_workers, selected_for_run, Team, TeamAgent, TeamStore};
use crate::harness::{new_id, now, TeamEvent};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Run {
    pub id: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub status: String,
    pub retained: Vec<String>,
    pub lanes: Vec<Record>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Record {
    pub agent_id: String,
    pub session_id: String,
    pub name: String,
    pub previous_status: String,
    pub from_profile: String,
    pub to_profile: String,
    pub cause: Option<String>,
    pub status: String,
    /// First actual admission and last settle, across all co-work turns.
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub turns: Vec<String>,
}

// The original error may include gateway bodies and credentials. This is an
// allowlist of categories only. Do not interpret arbitrary numbers as HTTP codes.
fn category(error: &str) -> &'static str {
    let text = error.to_ascii_lowercase();
    let contains = |parts: &[&str]| parts.iter().any(|&s| text.contains(s));
    if contains(&[
        "dependency did not complete",
        "source still has unfinished work",
    ]) {
        return "dependency";
    }
    if contains(&["previous process stopped", "controller process stopped"]) {
        return "interrupted";
    }
    if contains(&["budget exhausted", "预算"]) {
        return "budget";
    }
    if contains(&[
        "insufficient_quota",
        "insufficient quota",
        "余额不足",
        "额度不足",
    ]) {
        return "quota";
    }
    let code = ["endpoint returned ", "api error: ", "http ", "status code "]
        .iter()
        .filter_map(|&prefix| text.split_once(prefix))
        .find_map(|(_, rest)| {
            rest.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u16>()
                .ok()
        });
    match code {
        Some(401 | 403) => "auth",
        Some(408 | 504) => "timeout",
        Some(429) => "rate_limit",
        Some(500..=599) => "server",
        _ if contains(&["timed out", "timeout", "超时"]) => "timeout",
        _ if contains(&["rate limit", "rate_limit", "限流"]) => "rate_limit",
        _ if contains(&[
            "invalid_api_key",
            "invalid api key",
            "missing llm api key",
            "unauthorized",
        ]) =>
        {
            "auth"
        }
        _ if contains(&[
            "connection refused",
            "connection reset",
            "error sending request",
            "dns error",
            "连接失败",
        ]) =>
        {
            "connection"
        }
        _ => "other",
    }
}

impl Record {
    fn new(a: &TeamAgent) -> Self {
        Self {
            agent_id: a.id.clone(),
            session_id: a.session_id.clone(),
            name: a.name.clone(),
            previous_status: a.status.clone(),
            from_profile: a.profile_id.clone(),
            to_profile: a.profile_id.clone(),
            cause: match a.status.as_str() {
                "failed" => Some(category(a.error.as_deref().unwrap_or_default()).into()),
                "cancelled" => a.error.as_deref().map(|s| category(s).into()),
                _ => None,
            },
            status: "pending".into(),
            started_at: None,
            ended_at: None,
            turns: vec![],
        }
    }

    fn matches(&self, a: &TeamAgent) -> bool {
        self.agent_id == a.id && self.session_id == a.session_id
    }
}

impl Run {
    /// Freeze the failure before stage() changes bindings and clears errors.
    pub(in crate::harness) fn snapshot(team: &Team) -> Self {
        let mut run = Self {
            id: new_id(),
            started_at: now(),
            ended_at: None,
            status: "running".into(),
            retained: vec![],
            lanes: vec![],
        };
        for a in admin_workers(team).filter(|a| selected_for_run(team, a)) {
            if a.status == "completed" {
                run.retained.push(a.id.clone());
            } else {
                run.lanes.push(Record::new(a));
            }
        }
        run
    }

    pub(in crate::harness) fn begin(mut self, team: &mut Team) -> Result<()> {
        ensure!(active(team).is_none(), "已有续办记录正在执行");
        for lane in &mut self.lanes {
            let a = team
                .agents
                .iter()
                .find(|a| lane.matches(a))
                .context("续办角色已变化")?;
            lane.to_profile.clone_from(&a.profile_id);
            TeamStore::event(team, Some(&lane.agent_id), "recovery_started", &self.id);
        }
        team.recoveries.push(self);
        Ok(())
    }
}

fn active(team: &mut Team) -> Option<&mut Run> {
    team.recoveries
        .last_mut()
        .filter(|run| run.status == "running")
}

pub(in crate::harness) fn admit(team: &mut Team, agent: &TeamAgent, at: &str) {
    let Some(run) = active(team) else { return };
    let mut added = None;
    let lane = if let Some(i) = run.lanes.iter().position(|l| l.matches(agent)) {
        &mut run.lanes[i]
    } else {
        // An invitation or a user follow-up can actually wake a retained
        // author. Count that work only upon admission, never on notification.
        let mut lane = Record::new(agent);
        if let Some(i) = run.retained.iter().position(|id| id == &agent.id) {
            run.retained.remove(i);
            lane.previous_status = "completed".into();
        }
        added = Some(run.id.clone());
        run.lanes.push(lane);
        run.lanes.last_mut().unwrap()
    };
    lane.started_at.get_or_insert_with(|| at.into());
    lane.ended_at = None;
    lane.status = "running".into();
    if let Some(id) = added {
        // Same admission as agent_started. Preserve order in time-sorted views.
        team.events.push(TeamEvent {
            at: at.into(),
            edition_names: None,
            agent_id: Some(agent.id.clone()),
            kind: "recovery_started".into(),
            message: id,
        });
    }
}

pub(in crate::harness) fn turn(team: &mut Team, agent: &TeamAgent, id: &str) {
    let Some(lane) = active(team).and_then(|run| run.lanes.iter_mut().find(|l| l.matches(agent)))
    else {
        return;
    };
    if lane.status == "running"
        && !id.is_empty()
        && !lane.turns.iter().any(|existing| existing == id)
    {
        lane.turns.push(id.into());
    }
}

pub(in crate::harness) fn settle(team: &mut Team, agent: &TeamAgent) {
    let Some(run) = team
        .recoveries
        .last_mut()
        .filter(|run| run.status == "running")
    else {
        return;
    };
    if let Some(lane) = run.lanes.iter_mut().find(|l| l.matches(agent)) {
        let Some(current) = team.agents.iter().find(|a| lane.matches(a)) else {
            return;
        };
        lane.status.clone_from(&current.status);
        lane.ended_at = Some(now());
    }
}

pub(in crate::harness) fn finish(team: &mut Team, interrupted: bool) {
    let Some(run) = team
        .recoveries
        .last_mut()
        .filter(|run| run.status == "running")
    else {
        return;
    };
    run.status = if interrupted && team.status != "waiting_input" {
        "interrupted".into()
    } else {
        team.status.clone()
    };
    // The process may have been stopped for days. Avoid billing the downtime
    // as wall time or inventing a completion timestamp for an interrupted lane.
    run.ended_at = (!interrupted).then(now);
    for lane in &mut run.lanes {
        if lane.started_at.is_none() {
            // Scheduler cleanup may mark every blocked dependency failed.
            // It was never dispatched and incurred no worker call.
            continue;
        }
        let Some(agent) = team.agents.iter().find(|a| lane.matches(a)) else {
            continue;
        };
        lane.status = if agent.status == "running" {
            "interrupted".into()
        } else {
            agent.status.clone()
        };
        if lane.ended_at.is_none() && lane.status != "interrupted" {
            lane.ended_at.clone_from(&run.ended_at);
        }
    }
}
