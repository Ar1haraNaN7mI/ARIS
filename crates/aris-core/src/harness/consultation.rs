//! A direct discussion runs as another charged task in the same session. Its
//! reply stays in chat. The worker's public result keeps its original receipt.
use super::{proposal_followup, proposal_retention, Team, TeamAgent, TeamEvent, TeamMessage};
use crate::{synthesis::DeliveryKind, Runtime, TaskStore};
use anyhow::{ensure, Context, Result};
use aris_protocol::{RunState, TaskRecord, TaskState};
use serde_json::{json, Value};

#[cfg(test)]
mod tests;

const MARKER: &str = "【仅协商，保留原交付】";

fn target<'a>(team: &Team, message: &'a TeamMessage) -> Option<&'a str> {
    if message.cascade
        || message.source.as_deref() != Some("user")
        || (message.text.lines().next() != Some(MARKER)
            && proposal_followup::policy(team, message).is_none())
    {
        return None;
    }
    message.agent_id.as_deref()
}

// Check the previous lane status before apply_queued_messages resets it.
// A batch, a late instruction during a run or a fresh assignment cannot
// borrow an earlier discussion's permission to suppress publication.
pub(super) fn requested(team: &Team, count: usize) -> Option<(String, String)> {
    if count != 1 || team.status != "completed" || team.execution_budget.is_some() {
        return None;
    }
    let message = team.messages.last().filter(|m| m.queued)?;
    let id = target(team, message)?;
    let agent = team.agents.iter().find(|a| a.id == id)?;
    let draft = proposal_followup::policy(team, message).is_some();
    if agent.status != "completed"
        || agent.task_id.is_none()
        || agent.run_id.is_none()
        || (!draft && agent.delivery == Some(DeliveryKind::Supporting))
        || (!draft
            && agent.delivery.is_none()
            && team.agents.iter().any(|a| a.depends_on.contains(&agent.id)))
    {
        return None;
    }
    Some((agent.id.clone(), message.id.clone()))
}

fn trigger(team: &Team, running: bool) -> Option<&TeamAgent> {
    let message = team.messages.iter().rev().find(|m| !m.queued)?;
    let id = target(team, message)?;
    if team.execution_budget.is_some()
        || !matches!(team.dispatch_agent_ids.as_deref(), Some([only]) if only == id)
    {
        return None;
    }
    // Only the first start following this exact message may consume it.
    let mut events = team.events.iter().rev().filter(|e| {
        matches!(
            e.kind.as_str(),
            "started" | "agent_started" | "messages_applied" | "consultation_requested"
        )
    });
    if running && events.next()?.kind != "started" {
        return None;
    }
    let request = events.next()?;
    if request.kind != "consultation_requested"
        || request.agent_id.as_deref() != Some(id)
        || request.message != message.id
    {
        return None;
    }
    team.agents.iter().find(|a| a.id == id)
}

pub(super) fn pending(team: &Team) -> Option<&TeamAgent> {
    trigger(team, false)
}

pub(super) fn starting(team: &Team, agent: &TeamAgent) -> bool {
    trigger(team, true).is_some_and(|a| {
        a.id == agent.id
            && a.session_id == agent.session_id
            && a.task_id == agent.task_id
            && a.run_id == agent.run_id
    })
}

pub(crate) fn active(team: &Team, agent: &TeamAgent, task_id: &str) -> bool {
    agent.task_id.as_deref() == Some(task_id)
        && team
            .events
            .iter()
            .rev()
            .take_while(|e| {
                !matches!(
                    e.kind.as_str(),
                    "started" | "agent_started" | "agent_finished"
                )
            })
            .any(|e| {
                e.kind == "consultation_started"
                    && e.agent_id.as_ref() == Some(&agent.id)
                    && e.message == task_id
            })
}

pub(super) struct Plan {
    publication: String,
    message: String,
    pub(super) proposal: Option<proposal_followup::Policy>,
}

impl Plan {
    pub(super) fn new(runtime: &Runtime, team: &Team, agent: &TeamAgent) -> Result<Self> {
        let message = team
            .messages
            .iter()
            .rev()
            .find(|m| !m.queued)
            .context("缺少本轮协商指令")?;
        let proposal = proposal_followup::policy(team, message);
        ensure!(
            proposal_retention::is_active(team) == proposal.is_some(),
            "审阅转交记录已变化"
        );
        Ok(Self {
            publication: crate::synthesis::consultation_turn(runtime, team, agent)?,
            message: message.id.clone(),
            proposal,
        })
    }

    pub(super) fn prompt(&self, team: &Team, agent: &TeamAgent) -> String {
        let request = team.messages.iter().rev().find(|m| m.id == self.message);
        if self.proposal.is_some() {
            let mut packet = json!({"type":"aris.brief","agent_id":agent.id,"name":agent.name,
                "instructions":[{"id":self.message,"source":"user","to":agent.id,
                    "at":request.map(|m| &m.at),"text":request.map(|m| &m.text)}]});
            let mut resume = "";
            if let Some(link) = team
                .events
                .iter()
                .rev()
                .filter(|e| {
                    e.kind == "proposal_followup_retry" && e.agent_id.as_ref() == Some(&agent.id)
                })
                .filter_map(|e| serde_json::from_str::<Value>(&e.message).ok())
                .find(|link| link["message_id"] == self.message)
            {
                packet["retry_of"] = link["retry_of"].clone();
                resume = "用户已确认续办 retry_of 对应的未完成指派。沿用原会话中已有的分析，重新核对当前回执后只补齐未完成的工作。\n";
            }
            return format!("{resume}只处理本轮审阅意见。先用 agent_tunnel 的 read 和 project_memory_search 取回指定意见和稿件，收到回执后再决定如何答复。仅允许按本轮指派续写指定备选稿。\n{packet}");
        }
        format!("This is a discussion only. Keep the existing publication and all files unchanged. Follow this user's current request using project_results and agent_tunnel. Report the actual outcome in chat.\n{}",
            json!({"type":"aris.brief","agent_id":agent.id,"name":agent.name,
                "instructions":[{"id":self.message,"source":"user","text":request.map(|m| &m.text)}]}))
    }

    pub(super) fn record_turn(
        &self,
        team: &mut Team,
        agent: &TeamAgent,
        task: &str,
        run: Option<&str>,
        turn: &str,
    ) {
        if self.proposal.is_some() {
            let identity = json!({"message_id":self.message, "session_id":agent.session_id,
                "task_id":task, "run_id":run, "turn_id":turn});
            super::TeamStore::event(
                team,
                Some(&agent.id),
                "proposal_followup_turn",
                &identity.to_string(),
            );
        }
    }

    pub(super) fn receipt(
        self,
        runtime: &Runtime,
        team: &Team,
        agent: &TeamAgent,
        task: &TaskRecord,
        run: Option<&str>,
        turn: Option<&str>,
    ) -> Result<String> {
        let run = run.context("缺少本轮协商运行记录")?;
        let turn = turn.context("缺少本轮协商会话记录")?;
        ensure!(
            task.session_id.as_ref() == Some(&agent.session_id)
                && task.owner.as_ref().is_some_and(|o| o.team_id == team.id
                    && o.agent_id == agent.id
                    && Some(&o.subagent_id) == agent.subagent_id.as_ref())
                && runtime
                    .tasks
                    .run(run)
                    .is_some_and(|r| r.task_id == task.id && r.state == RunState::Completed)
                && turn != self.publication
                && crate::synthesis::consultation_turn(runtime, team, agent)? == self.publication,
            "协商期间交付或执行身份发生变化，请重新核对原交付"
        );
        Ok(json!({
            "message_id":self.message, "session_id":agent.session_id, "turn_id":turn,
            "task_id":task.id, "run_id":run, "retained_turn_id":self.publication,
            "retained_task_id":agent.task_id, "retained_run_id":agent.run_id
        })
        .to_string())
    }
}

/// Startup and peer reuse normally require the newest task. Accept exactly
/// the latest completed consultation pointing back to this retained worker.
pub(crate) fn retained(
    tasks: &TaskStore,
    events: &[TeamEvent],
    agent: &TeamAgent,
    task: &TaskRecord,
) -> bool {
    if proposal_retention::retained(tasks, events, agent, task) {
        return true;
    }
    let Some((prior, run)) = agent.task_id.as_deref().zip(agent.run_id.as_deref()) else {
        return false;
    };
    if prior == task.id
        || task.state != TaskState::Completed
        || task.session_id.as_ref() != Some(&agent.session_id)
        || !task.owner.as_ref().is_some_and(|o| {
            o.agent_id == agent.id && Some(&o.subagent_id) == agent.subagent_id.as_ref()
        })
    {
        return false;
    }
    let Some(proof) = events
        .iter()
        .rev()
        .find(|e| e.kind == "consultation_preserved" && e.agent_id.as_ref() == Some(&agent.id))
        .and_then(|e| serde_json::from_str::<Value>(&e.message).ok())
    else {
        return false;
    };
    proof["session_id"] == agent.session_id
        && proof["task_id"] == task.id
        && proof["retained_task_id"] == prior
        && proof["retained_run_id"] == run
        && tasks
            .latest_run_for_task(&task.id)
            .is_some_and(|r| r.state == RunState::Completed && proof["run_id"] == r.id)
        && tasks.task(prior).is_some_and(|t| {
            t.state == TaskState::Completed
                && t.session_id == task.session_id
                && t.owner == task.owner
        })
        && tasks
            .latest_run_for_task(prior)
            .is_some_and(|r| r.state == RunState::Completed && r.id == run)
}
