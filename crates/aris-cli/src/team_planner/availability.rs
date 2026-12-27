//! Keep KEI account checks local. The planner only sees eligible profiles
//! and keeps the results of unavailable workers as read-only context.
use super::{configured_catalog, CatalogProfile, LlmConfig, Runtime, TeamAgent};
use anyhow::{bail, ensure, Result};
use aris_core::{harness::SelectionMode, kei_balance::Preflight};

pub(super) fn filter(
    routes: &mut Vec<(CatalogProfile, LlmConfig)>,
    checks: &Preflight,
    fixed: Option<&str>,
) -> Result<()> {
    if checks.is_empty() {
        return Ok(());
    }
    if let Some(id) = fixed {
        let id = crate::kei_failover::canonical(id);
        if let Some((_, config)) = routes.iter().find(|(profile, _)| profile.id == id) {
            if let Some(reason) = checks.blocked(config) {
                bail!("指定模型 {id} 的 {reason}，请更新绑定或刷新 KEI 状态后重试");
            }
        }
    }
    let mut first_reason = None;
    routes.retain(|(_, config)| {
        if let Some(reason) = checks.blocked(config) {
            first_reason.get_or_insert(reason);
            return false;
        }
        true
    });
    if let Some(reason) = first_reason {
        ensure!(
            !routes.is_empty(),
            "所有已配置的模型均不可用（{reason}），请检查 KEI 状态后重试"
        );
    }
    Ok(())
}

pub(super) fn dispatchable(catalog: &[CatalogProfile], worker: &TeamAgent) -> bool {
    catalog
        .iter()
        .any(|p| p.id == crate::kei_failover::canonical(&worker.profile_id))
}

/// A long planning turn can outlive the balance, health and load snapshots. Re-rank only
/// newly proposed @auto roles, never existing roles (even formerly automatic
/// ones). Reuse the same decision without another model request.
pub(super) async fn recheck<'a>(
    runtime: &Runtime,
    catalog: &[CatalogProfile],
    sampled_at: chrono::DateTime<chrono::Utc>,
    additions: &[TeamAgent],
    existing: impl Iterator<Item = &'a TeamAgent>,
) -> Result<Option<Vec<CatalogProfile>>> {
    let checks = runtime.kei_preflight().await;
    if checks.is_empty() && additions.is_empty() {
        return Ok(None);
    }
    let mut routes = configured_catalog(runtime)?;
    if !additions.is_empty() {
        // Sample after the controller request settled. This local signal is
        // independent of permission to query balances or use past outcomes.
        let configs: Vec<_> = routes.iter().map(|(_, config)| config).collect();
        let load = runtime.route_load(&configs);
        for ((profile, _), row) in routes.iter_mut().zip(load) {
            profile.signals.route = Some(row);
        }
    }
    let mut updated = revised_catalog(&routes, &checks, catalog, additions, existing)?;
    if !additions.is_empty() && !aris_core::model_evidence::still_current(runtime, sampled_at) {
        // The opt-in check can outlast a change to learning preferences.
        if let Some(profiles) = &mut updated {
            super::routing::withdraw_history(profiles);
        } else {
            let mut local = catalog.to_vec();
            if super::routing::withdraw_history(&mut local) {
                updated = Some(local);
            }
        }
    }
    if let Some(profiles) = &mut updated {
        // Only local rates, including a user refresh made during planning.
        // An expired price must never make a Key appear to fit.
        super::routing::apply_prices(runtime, profiles);
    }
    Ok(updated)
}

pub(super) fn revised_catalog<'a>(
    routes: &[(CatalogProfile, LlmConfig)],
    checks: &Preflight,
    catalog: &[CatalogProfile],
    additions: &[TeamAgent],
    existing: impl Iterator<Item = &'a TeamAgent>,
) -> Result<Option<Vec<CatalogProfile>>> {
    // Attach anonymous buckets only here, in one pass over the final
    // snapshot. The original model-visible catalog never contains balances.
    let mut available = Vec::with_capacity(catalog.len());
    let mut excluded = std::collections::HashMap::new();
    for original in catalog {
        let current = routes.iter().find(|(p, _)| p.id == original.id);
        let Some((live, config)) = current.filter(|(p, _)| {
            p.model == original.model
                && p.family == original.family
                && p.signals.vision == original.signals.vision
                && p.signals.official == original.signals.official
        }) else {
            excluded.insert(original.id.as_str(), "模型档案已变更或移除");
            continue;
        };
        if let Some(reason) = checks.blocked(config) {
            excluded.insert(original.id.as_str(), reason);
            continue;
        }
        let mut local = original.clone();
        local.signals.allowance = checks.allowance(config);
        local.signals.route = live.signals.route;
        local.signals.preferred = live.signals.preferred;
        local.signals.availability = live.signals.availability;
        local.signals.health = live.signals.health.clone();
        available.push(local);
    }
    let mut rerank = !additions.is_empty()
        && available
            .iter()
            .any(|p| p.signals.allowance.is_some() || p.signals.route.is_some());
    for (worker, new) in existing
        .map(|a| (a, false))
        .chain(additions.iter().map(|a| (a, true)))
    {
        let id = crate::kei_failover::canonical(&worker.profile_id);
        if available.iter().any(|p| p.id == id) {
            continue;
        }
        let reason = excluded.get(id).copied().unwrap_or("当前候选中没有此档案");
        if new
            && worker
                .model_choice
                .as_ref()
                .is_some_and(|choice| choice.mode == SelectionMode::Auto)
        {
            rerank = true;
        } else {
            bail!(
                "角色 {} 绑定的模型 {} 当前不可用（{reason}），请更新绑定或刷新 KEI 状态后重试",
                worker.name,
                worker.profile_id
            );
        }
    }
    if !rerank {
        return Ok(None);
    }
    ensure!(
        !available.is_empty(),
        "已无可用的候选模型，请检查 KEI 状态后重试"
    );
    Ok(Some(available))
}
