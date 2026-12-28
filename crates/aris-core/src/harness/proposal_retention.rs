//! A proposal follow-up temporarily borrows the writer's conversation. Retain
//! its publication identity across *all* terminal paths, including recovery.
use super::{Team, TeamAgent, TeamEvent, TeamExecutionBudget, TeamStore};
use crate::{Runtime, TaskStore};
use anyhow::{ensure, Context, Result};
use aris_protocol::{RunState, TaskRecord, TaskState};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[cfg(test)]
mod tests;
pub(crate) mod proof;
mod retry;
pub(super) use retry::check_retry;

const OPEN: &str = "proposal_retention_started";
const CLOSE: &str = "proposal_retention_finished";

#[derive(Serialize, Deserialize)]
struct Prior {
    team_id: String,
    session_id: String,
    subagent_id: String,
    task_id: String,
    run_id: String,
    dispatch_agent_ids: Option<Vec<String>>,
    execution_budget: Option<TeamExecutionBudget>,
    message_count: usize,
}

fn active(team: &Team) -> Option<usize> {
    team.events
        .iter()
        .rposition(|e| matches!(e.kind.as_str(), OPEN | CLOSE))
        .filter(|&i| team.events[i].kind == OPEN)
}

pub(super) fn is_active(team: &Team) -> bool {
    active(team).is_some()
}

// This and the system's proposal_followup event are committed in the same
// transaction. The original output and delivery files stay in place.
pub(super) fn begin(team: &mut Team, agent_id: &str) -> Result<()> {
    ensure!(
        !is_active(team) && team.status == "completed" && !team.messages.iter().any(|m| m.queued),
        "请等原团队完成当前任务后再转交。"
    );
    let agent = super::admin_workers(team)
        .find(|a| a.id == agent_id)
        .context("找不到原作者")?;
    ensure!(
        agent.status == "completed" && !agent.session_id.is_empty(),
        "原作者尚未完成任务。"
    );
    let prior = Prior {
        team_id: team.id.clone(),
        session_id: agent.session_id.clone(),
        subagent_id: agent
            .subagent_id
            .clone()
            .filter(|id| !id.is_empty())
            .context("原作者未注册")?,
        task_id: agent.task_id.clone().context("原交付任务缺失")?,
        run_id: agent.run_id.clone().context("原交付运行记录缺失")?,
        dispatch_agent_ids: team.dispatch_agent_ids.clone(),
        execution_budget: team.execution_budget.clone(),
        message_count: team.messages.len(),
    };
    TeamStore::event(team, Some(agent_id), OPEN, &serde_json::to_string(&prior)?);
    Ok(())
}

// A session can contain earlier consultations and later ordinary revisions.
// Require this specific instruction in the native task's actual brief.
fn owns(task: &TaskRecord, team_id: &str, agent: &TeamAgent, message_id: &str) -> bool {
    if task.session_id.as_ref() != Some(&agent.session_id)
        || !task.owner.as_ref().is_some_and(|o| {
            o.team_id == team_id
                && o.agent_id == agent.id
                && agent.subagent_id.as_ref() == Some(&o.subagent_id)
        })
    {
        return false;
    }
    let Some(brief) = task
        .goal
        .outcome
        .trim_end()
        .lines()
        .last()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
    else {
        return false;
    };
    brief["type"] == "aris.brief"
        && brief["agent_id"] == agent.id
        && brief["instructions"].as_array().is_some_and(|rows| {
            rows.len() == 1
                && rows[0]["id"] == message_id
                && rows[0]["source"] == "user"
                && rows[0]["to"] == agent.id
        })
}

pub(super) fn finish(runtime: &Runtime, team: &mut Team) -> Result<bool> {
    let Some(start) = active(team) else {
        return Ok(false);
    };
    let event = &team.events[start];
    let prior: Prior = serde_json::from_str(&event.message)?;
    let id = event.agent_id.clone().context("转交记录缺少原作者")?;
    let agent = team
        .agents
        .iter()
        .find(|a| a.id == id)
        .context("找不到原作者")?;
    let message = team
        .messages
        .get(prior.message_count)
        .context("转交指令缺失")?;
    let events = &team.events[start + 1..];
    ensure!(
        prior.team_id == team.id
            && agent.session_id == prior.session_id
            && agent.subagent_id.as_ref() == Some(&prior.subagent_id)
            && team.messages.len() == prior.message_count + 1
            && !message.queued
            && !message.cascade
            && message.agent_id.as_ref() == Some(&id)
            && message.source.as_deref() == Some("user")
            && events.iter().any(|e| e.kind == "proposal_followup"
                && e.message == message.id
                && e.agent_id.as_ref() == Some(&id))
            && events.iter().filter(|e| e.kind == "started").count() <= 1,
        "转交期间原作者或指派已变化，无法恢复原交付。"
    );

    // Success has already rebound the lane. A crash may instead have
    // occurred between attaching the native task and consultation_started.
    let lane = |e: &&TeamEvent| e.agent_id.as_ref() == Some(&id);
    let proof = events
        .iter()
        .rev()
        .filter(lane)
        .find(|e| e.kind == "consultation_preserved")
        .and_then(|e| serde_json::from_str::<Value>(&e.message).ok())
        .filter(|p| p["message_id"] == message.id && p["session_id"] == prior.session_id);
    let bound = events
        .iter()
        .rev()
        .filter(lane)
        .find(|e| e.kind == "consultation_started")
        .map(|e| e.message.as_str())
        .or_else(|| proof.as_ref()?.get("task_id")?.as_str())
        .or_else(|| {
            agent
                .task_id
                .as_deref()
                .filter(|s| *s != prior.task_id.as_str())
        });
    // create_task is durable before prepare_task updates team.json. If the
    // latter write failed, only the matching, one-instruction brief may
    // identify the orphan. Never interrupt a previous task in this session.
    let mut task = if let Some(key) = bound {
        runtime.tasks.task(key)
    } else {
        runtime.tasks.task_for_session(&agent.session_id)
    }
    .filter(|t| t.id != prior.task_id && owns(t, &team.id, agent, &message.id));
    ensure!(
        bound.is_none() || task.is_some(),
        "转交任务与原作者会话不匹配。"
    );
    let cancelled =
        matches!(team.status.as_str(), "cancelled" | "cancelling") || agent.status == "cancelled";
    if let Some(row) = task.as_mut() {
        // An interrupted coordinator can have allocated the task before the
        // worker created a run. interrupt_team_task skips queued records.
        runtime.tasks.interrupt_team_task(&row.id)?;
        if row.state == TaskState::Queued {
            runtime.tasks.transition_task(
                &row.id,
                if cancelled {
                    TaskState::Cancelled
                } else {
                    TaskState::Failed
                },
            )?;
        }
        *row = runtime.tasks.task(&row.id).context("原作者转交任务缺失")?;
    }
    let run = task
        .as_ref()
        .and_then(|t| runtime.tasks.latest_run_for_task(&t.id));
    let success = team.status == "completed"
        && agent.status == "completed"
        && proof.as_ref().is_some_and(|p| {
            p["retained_task_id"] == prior.task_id
                && p["retained_run_id"] == prior.run_id
                && task
                    .as_ref()
                    .is_some_and(|t| t.state == TaskState::Completed && p["task_id"] == t.id)
                && run
                    .as_ref()
                    .is_some_and(|r| r.state == RunState::Completed && p["run_id"] == r.id)
        });
    let status = if events.iter().any(|e| e.kind == "interrupted") || team.status == "running" {
        "interrupted"
    } else if cancelled {
        "cancelled"
    } else if success {
        "completed"
    } else {
        "failed"
    };
    let result = json!({
        "team_id":team.id, "session_id":agent.session_id, "subagent_id":agent.subagent_id,
        "message_id":message.id, "status":status, "error":agent.error,
        "task_id":task.as_ref().map(|t| &t.id), "task_state":task.as_ref().map(|t| t.state),
        "run_id":run.as_ref().map(|r| &r.id), "run_state":run.as_ref().map(|r| r.state),
        "turn_id":proof.as_ref().and_then(|p| p.get("turn_id")),
        "retained_task_id":prior.task_id, "retained_run_id":prior.run_id,
    });
    let author = team
        .agents
        .iter_mut()
        .find(|a| a.id == id)
        .context("找不到原作者")?;
    author.task_id = Some(prior.task_id);
    author.run_id = Some(prior.run_id);
    author.status = "completed".into();
    author.error = None;
    team.status = "completed".into();
    team.dispatch_agent_ids = prior.dispatch_agent_ids;
    team.execution_budget = prior.execution_budget;
    TeamStore::event(team, Some(&id), CLOSE, &result.to_string());
    Ok(true)
}

// Reconciliation and peer reuse compare against the latest native task.
// A retained side task can have failed without invalidating the publication.
// A later ordinary task, different worker or retry must never inherit this.
pub(super) fn retained(
    tasks: &TaskStore,
    events: &[TeamEvent],
    agent: &TeamAgent,
    task: &TaskRecord,
) -> bool {
    if agent.task_id.as_ref() == Some(&task.id)
        || !matches!(
            task.state,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        )
    {
        return false;
    }
    let Some(proof) = events
        .iter()
        .rev()
        .filter(|e| e.kind == CLOSE && e.agent_id.as_ref() == Some(&agent.id))
        .filter_map(|e| serde_json::from_str::<Value>(&e.message).ok())
        .find(|p| p["task_id"].is_string())
    else {
        return false;
    };
    let (Some(team), Some(message)) = (proof["team_id"].as_str(), proof["message_id"].as_str())
    else {
        return false;
    };
    if proof["task_id"] != task.id
        || proof["session_id"] != agent.session_id
        || proof["subagent_id"] != json!(agent.subagent_id)
        || !owns(task, team, agent, message)
        || proof["task_state"] != json!(task.state)
        || proof["retained_task_id"] != json!(agent.task_id)
        || proof["retained_run_id"] != json!(agent.run_id)
    {
        return false;
    }
    let run = tasks.latest_run_for_task(&task.id);
    if proof["run_id"] != json!(run.as_ref().map(|r| &r.id))
        || proof["run_state"] != json!(run.as_ref().map(|r| r.state))
    {
        return false;
    }
    match (&agent.task_id, &agent.run_id) {
        (Some(id), Some(run)) => {
            tasks.task(id).is_some_and(|prior| {
                prior.state == TaskState::Completed
                    && prior.owner == task.owner
                    && prior.session_id == task.session_id
            }) && tasks
                .latest_run_for_task(id)
                .is_some_and(|r| r.state == RunState::Completed && &r.id == run)
        }
        _ => false,
    }
}
