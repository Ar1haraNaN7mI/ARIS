//! Selection across one roster. Explicit assignments reserve their models
//! first, regardless of the order in which the controller listed the roles.
use super::{
    contenders, quota::Ledger, select, CatalogProfile, ModelChoice, PlannedAgent, Result, AUTO,
};
use aris_core::harness::{
    budget::{BudgetFit, TeamBudget},
    AdminAssignment, TeamAgent,
};
use aris_core::model_evidence::category;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

pub(in crate::team_planner) struct Batch {
    depth: HashMap<String, usize>,
    load: HashMap<usize, HashMap<String, usize>>,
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
                batch.record(id, &p.model);
                if p.signals.allowance.is_some() {
                    batch.keys.record(p, category(role, prompt));
                }
            }
        }
        batch
    }

    fn record(&mut self, id: &str, model: &str) {
        *self
            .load
            .entry(self.depth[id])
            .or_default()
            .entry(model.to_owned())
            .or_default() += 1;
    }

    pub(in crate::team_planner) fn choose(
        &mut self,
        agent: &PlannedAgent,
        catalog: &[CatalogProfile],
        fixed: Option<&str>,
    ) -> Result<ModelChoice> {
        let choice = select(agent, catalog, fixed, self.budget, &self.keys, |model| {
            self.load
                .get(&self.depth[&agent.id])
                .and_then(|m| m.get(model))
                .copied()
                .unwrap_or_default()
        })?;
        if agent.profile_id == AUTO {
            self.record(&agent.id, &choice.model);
            if let Some(p) = catalog.iter().find(|p| p.id == choice.profile_id) {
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
            .map(|(_, mut choice)| {
                choice.key_fit = self.keys.receipt(&choice, catalog);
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
