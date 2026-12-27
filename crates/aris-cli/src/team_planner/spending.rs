//! Bind planning to the remaining shared budget. Transport reservations are
//! authoritative, including retries made while generating the proposal.
use super::*;
use aris_core::{harness::budget::TeamBudget, synthesis::impact::estimate};

/// Check availability before there is a team ID or any billable request.
pub(crate) async fn budget_prices(runtime: Arc<Runtime>, refresh: bool, json: bool) -> Result<()> {
    if refresh {
        estimate::refresh_reference_prices(runtime.outer_home.clone()).await?;
    }
    let catalog = configured_catalog(&runtime)?;
    let priced = estimate::priced_models(
        &runtime.outer_home,
        catalog.iter().map(|(_, c)| c.model.as_str()),
    );
    #[derive(Serialize)]
    struct Row<'a> {
        profile_id: &'a str,
        model: &'a str,
        kei: bool,
        priced: bool,
    }
    let rows = catalog
        .iter()
        .map(|(p, c)| {
            let kei = estimate::official(&c.base_url);
            Row {
                profile_id: &p.id,
                model: &c.model,
                kei,
                priced: kei && priced.contains(&c.model),
            }
        })
        .collect::<Vec<_>>();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"refreshed":refresh, "profiles":rows})
            )?
        );
    } else {
        if refresh {
            println!("已刷新 KEI 公开价，有效期 24 小时。");
        }
        if rows.is_empty() {
            println!("请先导入 KEI 模型。");
        }
        for row in rows {
            let status = if !row.kei {
                "其他网关"
            } else if row.priced {
                "可使用美元预算"
            } else {
                "缺少有效公开价"
            };
            println!("{} · {} · {status}", row.profile_id, row.model);
        }
        if !refresh {
            println!("匿名刷新公开价  aris team prices --refresh");
        }
    }
    Ok(())
}

pub(super) const GUIDE: &str = "\n\nRespect the current team_budget on every decision. It reflects the tighter remaining allowance for each metric across this task and its project. Other conversations may use project capacity concurrently. The remaining request count includes this planning call. Each assignment needs at least one later request. Keep room for tools, follow-ups and final delivery. Use existing evidence and the listed priced profiles. Choose only necessary owners within max_assignments. If max_assignments is zero, return mode=answer with the useful work possible from current evidence and identify outstanding actions. Never report unperformed work as complete.";

pub(super) fn filter_priced(
    runtime: &Runtime,
    catalog: &mut Vec<(CatalogProfile, LlmConfig)>,
    fixed: Option<&str>,
) -> Result<()> {
    let priced = estimate::priced_models(
        &runtime.outer_home,
        catalog.iter().map(|(_, c)| c.model.as_str()),
    );
    catalog.retain(|(_, c)| estimate::official(&c.base_url) && priced.contains(&c.model));
    ensure!(
        !catalog.is_empty(),
        "美元预算需要有公开价的 KEI 官方模型，请刷新公开价（aris team prices --refresh）或调整预算"
    );
    if let Some(id) = fixed {
        ensure!(
            catalog
                .iter()
                .any(|(p, _)| p.id == crate::kei_failover::canonical(id)),
            "指定的 Admin 模型缺少有效的 KEI 官方参考价，请刷新公开价或调整预算"
        );
    }
    Ok(())
}

// Always identify the real team period by the lease's original stamp.
// The effective balance is transient and must never become a team ledger.
pub(super) fn snapshot(
    runtime: &Runtime,
    id: &str,
    period: Option<&str>,
) -> Result<Option<TeamBudget>> {
    let current = period
        .map(|stamp| {
            runtime
                .teams
                .budget(id)?
                .filter(|b| b.started_at == stamp)
                .context("任务预算已切换，请重新开始本轮")
        })
        .transpose()?;
    Ok(runtime.project_budget()?.effective(current.as_ref()))
}

pub(super) fn balance(budget: &TeamBudget) -> Value {
    let remaining = budget.remaining(1);
    serde_json::json!({
        "remaining_requests_including_this":remaining.requests,
        "remaining_tokens":remaining.tokens,
        "remaining_reference_usd":remaining.usd,
    })
}

pub(super) fn clear(team: &Team, current: &mut ChatMessage, allow_new: bool) -> Result<()> {
    let mut body: Value = serde_json::from_str(&current.text())?;
    if let Some(object) = body.as_object_mut() {
        object.remove("team_budget");
    }
    body["worker_limit"] = Value::from(ADMIN_WORKER_LIMIT);
    body["new_worker_slots"] = Value::from(if allow_new {
        admin_worker_capacity(team)
    } else {
        0
    });
    body["allow_new_roles"] = Value::from(allow_new);
    *current = ChatMessage::user(serde_json::to_string(&body)?);
    Ok(())
}

pub(super) fn apply(
    budget: &TeamBudget,
    team: &Team,
    current: &mut ChatMessage,
    tools: &mut Vec<ToolSpec>,
    allow_new: bool,
    replanned: bool,
) -> Result<()> {
    if let Some(reason) = &budget.blocked {
        bail!("{reason}");
    }
    let count = budget.remaining_requests();
    let capacity = count.map_or(ADMIN_WORKER_LIMIT, |n| {
        n.saturating_sub(1).min(ADMIN_WORKER_LIMIT as u64) as usize
    });
    let slots = if allow_new {
        admin_worker_capacity(team).min(capacity)
    } else {
        0
    };
    let mut body: Value = serde_json::from_str(&current.text())?;
    body["team_budget"] = balance(budget);
    body["team_budget"]["max_assignments"] = Value::from(capacity);
    if replanned {
        body["team_budget"]["correction"] = Value::from("The previous proposal exceeded the remaining requests. No work was assigned. Fit the updated budget.");
    }
    body["worker_limit"] = Value::from(capacity);
    body["new_worker_slots"] = Value::from(slots);
    body["allow_new_roles"] = Value::from(slots > 0);
    *current = ChatMessage::user(serde_json::to_string(&body)?);
    if capacity == 0 {
        tools.clear();
    }
    for tool in tools {
        let options = &mut tool.function.parameters["properties"];
        if let Some(agents) = options.get_mut("new_agents") {
            agents["maxItems"] = Value::from(slots);
            agents["description"] = Value::from(format!(
                "Create up to {slots} necessary owners within the combined assignment budget."
            ));
        }
        if let Some(assignments) = options.get_mut("assignments") {
            assignments["maxItems"] = Value::from(capacity);
        }
    }
    Ok(())
}
