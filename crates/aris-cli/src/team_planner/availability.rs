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

/// A long planning turn can outlive the balance snapshot. Re-rank only
/// newly proposed @auto roles, never existing roles (even formerly automatic
/// ones). Reuse the same decision without another model request.
pub(super) async fn recheck<'a>(
    runtime: &Runtime,
    catalog: &[CatalogProfile],
    additions: &[TeamAgent],
    existing: impl Iterator<Item = &'a TeamAgent>,
) -> Result<Option<Vec<CatalogProfile>>> {
    let checks = runtime.kei_preflight().await;
    if checks.is_empty() {
        return Ok(None);
    }
    revised_catalog(
        &configured_catalog(runtime)?,
        &checks,
        catalog,
        additions,
        existing,
    )
}

pub(super) fn revised_catalog<'a>(
    routes: &[(CatalogProfile, LlmConfig)],
    checks: &Preflight,
    catalog: &[CatalogProfile],
    additions: &[TeamAgent],
    existing: impl Iterator<Item = &'a TeamAgent>,
) -> Result<Option<Vec<CatalogProfile>>> {
    let blocked = |id: &str| {
        routes
            .iter()
            .find(|(profile, _)| profile.id == crate::kei_failover::canonical(id))
            .and_then(|(_, config)| checks.blocked(config))
    };
    let mut rerank = false;
    for (worker, new) in existing
        .map(|a| (a, false))
        .chain(additions.iter().map(|a| (a, true)))
    {
        let Some(reason) = blocked(&worker.profile_id) else {
            continue;
        };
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
    let available: Vec<_> = catalog
        .iter()
        .filter(|p| blocked(&p.id).is_none())
        .cloned()
        .collect();
    ensure!(
        !available.is_empty(),
        "已无可用的候选模型，请检查 KEI 状态后重试"
    );
    Ok(Some(available))
}
