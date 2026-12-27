//! Restore the last published inputs of unfinished lanes for comparison only.
//! No old answer is copied back into the live team or trusted as a new result.
use super::super::{self as impact, admin_workers, hash, memory, reuse, Impact, Reason};
use super::inbox::{self, Source};
use crate::{harness::Team, Runtime};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Copy)]
pub(crate) struct Ticket<'a> {
    pub(super) origin: &'a str,
    pub(super) source: Source<'a>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Checkpoint {
    origin: String,
    scope: String,
    workers: Vec<Original>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Original {
    id: String,
    task: String,
    run: String,
}

const CHANGED: &str = "任务、记忆或交付已变化，请重新核对";
const UNVERIFIED: &str = "无法核对原交付，请到团队确认";

pub(super) fn matches_origin(team: &Team, origin: &str) -> bool {
    team.refresh_checkpoint
        .as_ref()
        .is_some_and(|cp| cp.origin == origin)
}

fn scope(team: &Team, ticket: Ticket<'_>) -> Result<String> {
    let workers = admin_workers(team)
        .map(|a| {
            (
                &a.id,
                &a.session_id,
                &a.subagent_id,
                &a.name,
                &a.role,
                &a.prompt,
                &a.depends_on,
                &a.files,
                &a.delivery,
            )
        })
        .collect::<Vec<_>>();
    // Keep the original single-note checkpoint digest byte-for-byte. The
    // empty note id is reserved for the sorted list of confirmed targets.
    let encoded;
    let (id, stamp) = match ticket.source {
        Source::Note { id, updated_at } => (id, updated_at),
        Source::Inbox(notes) => {
            encoded = serde_json::to_string(notes)?;
            ("", encoded.as_str())
        }
    };
    Ok(hash(&serde_json::to_vec(&(
        ticket.origin,
        id,
        stamp,
        &team.id,
        &team.goal,
        &team.files,
        &team.handoffs,
        &team.messages,
        workers,
    ))?))
}

pub(crate) fn capture(team: &Team, ids: &[String], ticket: Ticket<'_>) -> Result<Checkpoint> {
    let workers = ids
        .iter()
        .map(|id| {
            let a = admin_workers(team)
                .find(|a| &a.id == id)
                .context(UNVERIFIED)?;
            Ok(Original {
                id: a.id.clone(),
                task: a.task_id.clone().context(UNVERIFIED)?,
                run: a.run_id.clone().context(UNVERIFIED)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(Checkpoint {
        origin: ticket.origin.into(),
        scope: scope(team, ticket)?,
        workers,
    })
}

/// The controller lease is held both for inspection and for the final
/// admission inside the team transaction. Inspection never calls get(), which
/// would recover a dead coordinator and could enqueue a model review.
pub(crate) fn preview(rt: &Runtime, team: &Team, ticket: Ticket<'_>) -> Result<(Impact, bool)> {
    ticket.source.check(rt)?;
    ensure!(
        !team.archived && !team.messages.iter().any(|m| m.queued),
        CHANGED
    );
    ensure!(
        !team.agents.iter().any(|a| a.status == "waiting_input") && team.status != "waiting_input",
        "请先在原团队补充信息"
    );
    // A retry can mark a previously current lane as affected. Check the live
    // spending period before reconstructing the historical delivery below.
    crate::harness::budget::before_run(team)?;
    let Some(saved) = team
        .refresh_checkpoint
        .as_ref()
        .filter(|c| c.origin == ticket.origin)
    else {
        // Not yet dispatched, including a crash between claiming and dispatch.
        let id = match ticket.source {
            Source::Inbox(expected) => {
                let (impact, memories, _) = inbox::inspect(rt, team, ticket.origin)?;
                ensure!(memories == expected, CHANGED);
                return Ok((impact, false));
            }
            Source::Note { id, .. } => id,
        };
        let (impact, _) = impact::preview_for(rt, team, Some(id))?;
        let impact = impact.context(CHANGED)?;
        ensure!(
            impact.revision == ticket.origin && impact.blocked.is_none(),
            CHANGED
        );
        let summary = memory::summarize(team, &impact, id)?.context(CHANGED)?;
        ensure!(
            summary.lanes.iter().any(|a| a.status == "affected"),
            CHANGED
        );
        return Ok((impact, false));
    };
    ensure!(
        saved.scope == scope(team, ticket)? && rt.memory_access().0,
        CHANGED
    );
    ensure!(
        matches!(
            team.status.as_str(),
            "failed" | "cancelled" | "running" | "cancelling"
        ),
        CHANGED
    );
    let mut shadow = team.clone();
    shadow.status = "failed".into();
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for original in &saved.workers {
        let a = shadow
            .agents
            .iter_mut()
            .find(|a| a.id == original.id)
            .context(CHANGED)?;
        ensure!(seen.insert(&original.id), CHANGED);
        if a.status == "completed" {
            continue;
        }
        ensure!(
            matches!(
                a.status.as_str(),
                "pending" | "failed" | "running" | "cancelled"
            ),
            CHANGED
        );
        ensure!(crate::harness::selected_for_run(team, a), CHANGED);
        // If the native task completed just before a crash but the publication
        // was not committed, its external effects require human confirmation.
        if a.status == "running" {
            if let Some(task) = a
                .task_id
                .as_deref()
                .filter(|id| *id != original.task)
                .and_then(|id| rt.tasks.task(id))
            {
                ensure!(
                    task.state != aris_protocol::TaskState::Completed,
                    UNVERIFIED
                );
            }
        }
        a.task_id = Some(original.task.clone());
        a.run_id = Some(original.run.clone());
        a.status = "completed".into();
        let (snapshot, _) = reuse::verified_receipt(rt, team, a)?.context(UNVERIFIED)?;
        a.output = snapshot.owner.text;
        ids.push(a.id.clone());
    }
    ensure!(!ids.is_empty(), "没有需要重试的角色");
    // Recompute dependencies using the retained successful upstream runs,
    // *not* their versions at the time of the original estimate.
    let mut plan = impact::preview(rt, &shadow)?;
    ensure!(plan.blocked.is_none(), CHANGED);
    if let Source::Inbox(expected) = ticket.source {
        // Completed authors may already have absorbed the change. An
        // unfinished role may not silently add a newly changed note.
        ensure!(
            inbox::targets(&plan)
                .iter()
                .all(|key| expected.contains(key)),
            CHANGED
        );
    }
    for lane in &mut plan.lanes {
        if ids.contains(&lane.agent_id) {
            ensure!(
                matches!(lane.status.as_str(), "current" | "affected"),
                UNVERIFIED
            );
            lane.changed(Reason::new("resume_unfinished", None));
        } else {
            if seen.contains(&lane.agent_id) {
                ensure!(lane.status == "current", CHANGED)
            }
            ensure!(lane.status != "affected", CHANGED);
        }
    }
    ensure!(
        impact::blocked(rt, &shadow, &plan.lanes)?.is_none(),
        "请先在原团队核对文件或补充信息"
    );
    // Even if an upstream author confirmed identical content, a failed lane
    // still has no published output for this run. Bind its profile as well.
    let config = crate::load_kei_config(&rt.outer_home, &rt.config.kei)?;
    let models = admin_workers(team)
        .filter(|a| ids.contains(&a.id))
        .map(|a| config.route_snapshot(&a.profile_id))
        .collect::<Result<Vec<_>>>()?;
    plan.waves = vec![ids];
    plan.revision = hash(&serde_json::to_vec(&(
        "queue-retry",
        &plan,
        saved,
        &team.status,
        &team.agents,
        models,
        &config.api_key_env,
        &team.dispatch_agent_ids,
        &team.execution_budget,
    ))?);
    Ok((plan, true))
}

pub(crate) fn close_interrupted(rt: &Runtime, team: &mut Team) -> Result<()> {
    for a in team
        .agents
        .iter()
        .filter(|a| a.status == "pending" && crate::harness::selected_for_run(team, a))
    {
        let Some(task) = a.task_id.as_deref().and_then(|id| rt.tasks.task(id)) else {
            continue;
        };
        ensure!(
            task.owner.as_ref().is_some_and(|o| o.team_id == team.id
                && o.agent_id == a.id
                && Some(&o.subagent_id) == a.subagent_id.as_ref())
                && task.session_id.as_ref() == Some(&a.session_id)
                && rt.task_in_project(&task),
            UNVERIFIED
        );
        rt.tasks.interrupt_team_task(&task.id)?;
    }
    crate::tunnel::close_all(
        team,
        "interrupted",
        "Previous controller stopped; resuming unfinished roles",
    );
    Ok(())
}
