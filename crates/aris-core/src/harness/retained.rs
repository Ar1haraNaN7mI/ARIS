//! Prior-turn inputs passed to a worker without scheduling their producers.
//! Record only the projection present in the submitted brief, never the entire graph.
use super::{continuation, selected_for_run, Runtime, Team, TeamAgent};
use crate::synthesis::{ancestors, PreparedDelivery};
use anyhow::{ensure, Result};
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct Source {
    agent_id: String,
    session_id: String,
    turn_id: String,
    files: Vec<String>,
}

pub(super) fn inputs(
    runtime: &Runtime,
    team: &Team,
    consumer: &TeamAgent,
    prepared: &PreparedDelivery,
) -> Result<Vec<Source>> {
    if team.execution_budget.is_none()
        || team.admin.is_none()
        || consumer.depends_on.is_empty()
        || !ancestors(team, consumer)?
            .iter()
            .any(|a| !selected_for_run(team, a))
    {
        return Ok(Vec::new());
    }
    // Another project session can change an input after Admin planned the
    // work, especially while an unrelated worker occupied the last slot.
    let state = continuation::inspect(runtime, team)?;
    state.check_inputs(team, consumer)?;
    let mut sources = Vec::new();
    for input in &prepared.sources {
        let Some(owner) = team.agents.iter().find(|a| a.id == input.agent_id) else {
            continue;
        };
        if selected_for_run(team, owner) || !state.is_current(&owner.id, &input.turn_id) {
            continue;
        }
        ensure!(
            owner.session_id == input.session_id
                && owner.task_id == input.task_id
                && owner.run_id == input.run_id
                && owner.status == "completed",
            "上轮交付的来源会话已变化，请重新核对 {}",
            owner.name
        );
        // Untyped manual briefs contain the previous reply only. A file
        // listed on the role is not necessarily an input in this prompt.
        if input.text.trim().is_empty() && input.artifacts.is_empty() {
            continue;
        }
        sources.push(Source {
            agent_id: owner.id.clone(),
            session_id: owner.session_id.clone(),
            turn_id: input.turn_id.clone(),
            files: input
                .artifacts
                .iter()
                .map(|file| file.path.clone())
                .collect(),
        });
    }
    Ok(sources)
}

pub(super) fn guide(prompt: &mut String, sources: &[Source]) {
    if sources.is_empty() {
        return;
    }
    let ids = sources
        .iter()
        .map(|source| source.agent_id.as_str())
        .collect::<Vec<_>>();
    prompt.insert_str(0,&format!("Prior deliveries from {} are included in source_deliveries. Their authors are not scheduled this round. Reuse relevant work directly, check dates and preserve citations. Verify changes and any requested fresh or independent findings yourself. Do not repeat external actions.\n",ids.join(", ")));
}
