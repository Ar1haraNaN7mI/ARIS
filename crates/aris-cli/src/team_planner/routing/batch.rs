//! Selection across one roster. Explicit assignments reserve their models
//! first, regardless of the order in which the controller listed the roles.
use super::{
    contenders, quota::Ledger, select, CatalogProfile, ModelChoice, PlannedAgent, Reason, Result,
    AUTO,
};
use aris_core::harness::{
    budget::{BudgetFit, TeamBudget},
    AdminAssignment, RouteLoadFit, TeamAgent,
};
use aris_core::model_evidence::category;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

/// Fixed roles are counted before auto allocation. A bucket exists only in
/// this single catalog snapshot and never leaves the local planner.
#[derive(Default)]
pub(super) struct Cohort {
    roles: Vec<(String, Option<usize>)>,
}

impl Cohort {
    fn fit(&self, profile: &CatalogProfile, include_self: bool) -> Option<RouteLoadFit> {
        let route = profile.signals.route?;
        let peers = self
            .roles
            .iter()
            .filter(|(_, group)| *group == Some(route.key_group));
        let same_model = peers
            .clone()
            .filter(|(model, _)| *model == profile.model)
            .count();
        let own = usize::from(include_self);
        Some(RouteLoadFit {
            active_key: route.active_key,
            active_model: route.active_model,
            parallel_key: peers.count().saturating_sub(own),
            parallel_model: same_model.saturating_sub(own),
        })
    }

    pub(super) fn prefer_light(
        &self,
        pool: &mut Vec<usize>,
        profiles: &[CatalogProfile],
        automatic: bool,
    ) -> Reason {
        // Fall back to the original model-level rule if any binding is
        // unknown. Never reward a route for missing measurements.
        let model_load = |i: usize| {
            self.roles
                .iter()
                .filter(|(model, _)| *model == profiles[i].model)
                .count()
        };
        let min_model = pool
            .iter()
            .map(|&i| model_load(i))
            .min()
            .unwrap_or_default();
        if automatic && pool.iter().all(|&i| profiles[i].signals.route.is_some()) {
            let pressure = |i: usize| {
                let fit = self.fit(&profiles[i], false).unwrap();
                (
                    fit.active_key.saturating_add(fit.parallel_key),
                    fit.active_model.saturating_add(fit.parallel_model),
                )
            };
            if let Some(best) = pool.iter().map(|&i| pressure(i)).min() {
                // Plain model diversification already explains the choice if
                // it would select the identical subset without route data.
                let different = pool
                    .iter()
                    .any(|&i| (pressure(i) == best) != (model_load(i) == min_model));
                pool.retain(|&i| pressure(i) == best);
                if pool.len() == 1 && different {
                    return Reason::RouteLoad;
                }
            }
        }
        if let Some(min) = pool.iter().map(|&i| model_load(i)).min() {
            pool.retain(|&i| model_load(i) == min);
        }
        Reason::Load
    }
}

pub(in crate::team_planner) struct Batch {
    depth: HashMap<String, usize>,
    load: HashMap<usize, Cohort>,
    budget: Option<BudgetFit>,
    keys: Ledger,
}

impl Batch {
    pub(in crate::team_planner) fn new(
        new: &[PlannedAgent],
        existing: &[TeamAgent],
        assignments: &[AdminAssignment],
        catalog: &[CatalogProfile],
        budget: Option<&TeamBudget>,
    ) -> Self {
        let active: HashSet<_> = assignments.iter().map(|a| a.agent_id.as_str()).collect();
        let roles = new
            .iter()
            .map(|a| (&a.id, &a.depends_on, &a.profile_id, &a.role, &a.prompt))
            .chain(
                existing
                    .iter()
                    .filter(|a| active.contains(a.id.as_str()))
                    .map(|a| (&a.id, &a.depends_on, &a.profile_id, &a.role, &a.prompt)),
            )
            .collect::<Vec<_>>();
        // Dependency depth is an estimate of cohort, not an assertion that
        // these roles run at the same instant. Full graph validation follows.
        let mut depth = HashMap::<String, usize>::new();
        for _ in 0..roles.len() {
            let mut changed = false;
            for &(id, deps, ..) in &roles {
                let level = deps
                    .iter()
                    .filter(|d| active.contains(d.as_str()) || new.iter().any(|a| a.id == **d))
                    .map(|dep| depth.get(dep).copied().unwrap_or_default() + 1)
                    .max()
                    .unwrap_or_default();
                changed |= depth.insert(id.clone(), level) != Some(level);
            }
            if !changed {
                break;
            }
        }
        let mut batch = Self {
            depth,
            load: HashMap::new(),
            keys: Ledger::default(),
            // A standalone plan has no Admin assignments. Every new role
            // still takes a share of the prospective project balance.
            budget: budget.map(|b| {
                b.remaining(if assignments.is_empty() {
                    new.len()
                } else {
                    assignments.len()
                })
            }),
        };
        for (id, _, profile, role, prompt) in roles {
            if let Some(p) = catalog
                .iter()
                .find(|p| p.id == crate::kei_failover::canonical(profile))
            {
                batch.record(id, p);
                if p.signals.allowance.is_some() {
                    batch.keys.record(p, category(role, prompt));
                }
            }
        }
        batch
    }

    fn record(&mut self, id: &str, profile: &CatalogProfile) {
        self.load.entry(self.depth[id]).or_default().roles.push((
            profile.model.clone(),
            profile.signals.route.map(|r| r.key_group),
        ));
    }

    pub(in crate::team_planner) fn choose(
        &mut self,
        agent: &PlannedAgent,
        catalog: &[CatalogProfile],
        fixed: Option<&str>,
    ) -> Result<ModelChoice> {
        let choice = select(
            agent,
            catalog,
            fixed,
            self.budget,
            &self.keys,
            self.load.entry(self.depth[&agent.id]).or_default(),
        )?;
        if agent.profile_id == AUTO {
            if let Some(p) = catalog.iter().find(|p| p.id == choice.profile_id) {
                self.record(&agent.id, p);
                self.keys.record(p, &choice.category);
            }
        }
        Ok(choice)
    }

    /// Protect scarce choices (e.g. the only vision-capable Key) before
    /// flexible roles. Keep the controller's role order in the resulting team.
    pub(in crate::team_planner) fn allocate(
        mut self,
        agents: &[PlannedAgent],
        catalog: &[CatalogProfile],
        fixed: Option<&str>,
    ) -> Result<Vec<ModelChoice>> {
        let mut order: Vec<_> = (0..agents.len()).collect();
        if catalog.iter().any(|p| {
            p.signals
                .allowance
                .is_some_and(|a| a.remaining_usd.is_some())
        }) {
            order.sort_by_cached_key(|&i| {
                let agent = &agents[i];
                if agent.profile_id != AUTO {
                    return 0;
                }
                let kind = category(&agent.role, &agent.prompt);
                let Some((pool, _)) = contenders(catalog, kind, agent.requires_vision, self.budget)
                else {
                    return 0;
                };
                pool.into_iter()
                    .map(|idx| match catalog[idx].signals.allowance {
                        Some(a) => (true, a.bucket),
                        None => (false, idx),
                    })
                    .collect::<HashSet<_>>()
                    .len()
            });
        }
        let mut choices = Vec::with_capacity(agents.len());
        for index in order {
            choices.push((index, self.choose(&agents[index], catalog, fixed)?));
        }
        choices.sort_unstable_by_key(|(idx, _)| *idx);
        Ok(choices
            .into_iter()
            .map(|(index, mut choice)| {
                choice.key_fit = self.keys.receipt(&choice, catalog);
                // Freeze the peer counts only after all roles are allocated.
                // The first role also needs to see later reservations.
                if let Some(profile) = catalog.iter().find(|p| p.id == choice.profile_id) {
                    choice.route_load =
                        self.load[&self.depth[&agents[index].id]].fit(profile, true);
                }
                choice
            })
            .collect())
    }
}

/// Only a limit that's tight enough to distinguish candidates can change the
/// ranking. Apply identical baselines across a group missing comparable data.
pub(super) fn prefer_fit(
    pool: &mut Vec<usize>,
    profiles: &[CatalogProfile],
    kind: &str,
    balance: BudgetFit,
) {
    let row = |i: usize| profiles[i].signals.history.get(kind);
    let requests = |i| row(i).and_then(|r| r.median_requests);
    let tokens = |i| row(i).and_then(|r| r.median_tokens);
    let comparable_calls = pool.iter().all(|&i| requests(i).is_some());
    let comparable_tokens = pool.iter().all(|&i| tokens(i).is_some());
    let comparable_prices = pool
        .iter()
        .all(|&i| profiles[i].signals.reference_usd.is_some());
    let share = balance.assignments.max(1) as f64;
    let pressure = |i: usize| {
        let calls = if comparable_calls {
            requests(i).unwrap_or(1)
        } else {
            1
        };
        let volume = if comparable_tokens {
            tokens(i).unwrap_or(12_000)
        } else {
            12_000
        };
        let mut score = 1.0_f64;
        if let Some(limit) = balance.requests {
            score = score.max(calls as f64 * share / limit.max(1) as f64);
        }
        if let Some(limit) = balance.tokens {
            score = score.max(volume as f64 * share / limit.max(1) as f64);
        }
        if let Some(limit) = balance.usd.filter(|v| *v > 0. && comparable_prices) {
            score = score.max(
                profiles[i].signals.reference_usd.unwrap_or_default() * calls as f64 * share
                    / limit,
            );
        }
        score
    };
    if let Some(best) = pool.iter().map(|&i| pressure(i)).reduce(f64::min) {
        pool.retain(|&i| pressure(i) <= best * (1. + 8. * f64::EPSILON));
    }
}
