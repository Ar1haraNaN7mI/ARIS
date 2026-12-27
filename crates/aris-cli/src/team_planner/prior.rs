//! Check same-conversation deliveries locally, within the original planning
//! deadline. A rejected draft is never a tool invocation or a worker session.
use super::{admin_workers, AdminAssignment, ChatMessage, Runtime, Team, TeamAgent};
use anyhow::{ensure, Result};
use aris_core::harness::continuation::{inspect, Continuation};
use serde_json::{json, Value};
use std::sync::Arc;

const GUIDE: &str = "Plan the smallest set of workers needed for this request. prior_deliveries describes local evidence for existing_roles. Use current dependencies directly by leaving their owners out of assignments. Their saved deliveries flow to the consumers automatically. For a wording-only change, assign just the editor. Recheck fresh, time-sensitive or explicitly independent work as requested. If you update a source, include every intermediate consumer on the path to the requested deliverable. For affected inputs, dispatch their necessary updates in dependency order. refresh_waves is a map of changes across the team, not a request to rerun all affected roles. Treat affected and unverified outputs as historical. Verify unknown evidence before relying on it. Preserve local edits and unresolved user decisions. No worker may repeat an external action simply because its result is old.";

pub(super) async fn load(
    runtime: &Arc<Runtime>,
    team: &Team,
    planning: bool,
) -> Result<(Option<Continuation>, Option<Value>)> {
    if !admin_workers(team).any(|a| a.status == "completed") {
        return Ok((None, None));
    }
    let rt = runtime.clone();
    let id = team.id.clone();
    tokio::task::spawn_blocking(move || {
        let mut team = rt.teams.get(&id)?;
        ensure!(team.status == "planning", "Admin request cancelled");
        let prior = inspect(&rt, &team)?;
        let prices = if planning {
            // This detached copy is used only to decide whether to include
            // reference prices for completed work in the planning prompt.
            team.usage_budget = rt.project_budget()?.effective(team.usage_budget.as_ref());
            aris_core::synthesis::impact::estimate::conversation::planning_estimates(
                &rt, &team, &prior,
            )
        } else {
            None
        };
        Ok((Some(prior), prices))
    })
    .await?
}

pub(super) fn attach(
    message: &mut ChatMessage,
    prior: Option<&Continuation>,
    prices: Option<Value>,
    correction: Option<&str>,
) -> Result<()> {
    let Some(prior) = prior else { return Ok(()) };
    let mut body: Value = serde_json::from_str(&message.text())?;
    body["prior_deliveries"] = prior.packet();
    body["prior_deliveries"]["guidance"] = json!(GUIDE);
    if let Some(prices) = prices {
        body["prior_deliveries"]["reference_workload"] = prices;
    }
    if let Some(reason) = correction {
        body["delivery_correction"]=json!(format!("上一方案未执行。{reason} 依据最新交付状态提交一份完整方案。仅补齐本轮目标需要的环节，保留无关分支。需要独立核查时按用户要求执行。"));
    }
    *message = ChatMessage::user(serde_json::to_string(&body)?);
    Ok(())
}

pub(super) fn correction(
    team: &Team,
    before: &Continuation,
    latest: &Continuation,
    additions: &[TeamAgent],
    assignments: &[AdminAssignment],
) -> Option<String> {
    if let Err(error) = latest.check(team, additions, assignments) {
        return Some(error.to_string());
    }
    (!before.unchanged(latest)).then(|| "规划期间已有交付发生变化，请按最新依据重新核对。".into())
}
