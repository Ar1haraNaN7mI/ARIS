//! Selection across one roster. Explicit assignments reserve their models
//! first, regardless of the order in which the controller listed the roles.
use super::{
    contenders, prefer_efficiency, prefer_rated, prefer_requests, quota::Ledger, select,
    CatalogProfile, ModelChoice, PlannedAgent, Reason, Result, AUTO,
};
use aris_core::harness::{
    budget::{BudgetFit, TeamBudget},
    AdminAssignment, RouteLoadFit, TeamAgent,
};
use aris_core::model_evidence::{assignment_category, Collaboration, Partner, Quality};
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
    // Freeze the same task category for every pass over the roster. Retain
    // neither the instruction text nor any change to the worker's profile.
    categories: HashMap<String, &'static str>,
    load: HashMap<usize, Cohort>,
    assigned: HashMap<String, Partner>,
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
        let active: HashMap<_, _> = assignments
            .iter()
            .map(|a| (a.agent_id.as_str(), a.instruction.as_str()))
            .collect();
        let roles = new
            .iter()
            .map(|a| (&a.id, &a.depends_on, &a.profile_id, &a.role, &a.prompt))
            .chain(
                existing
                    .iter()
                    .filter(|a| active.contains_key(a.id.as_str()))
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
                    .filter(|d| active.contains_key(d.as_str()) || new.iter().any(|a| a.id == **d))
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
            categories: HashMap::with_capacity(roles.len()),
            load: HashMap::new(),
            assigned: HashMap::new(),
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
            let kind = assignment_category(role, prompt, active.get(id.as_str()).copied());
            batch.categories.insert(id.clone(), kind);
            if let Some(p) = catalog
                .iter()
                .find(|p| p.id == crate::kei_failover::canonical(profile))
            {
                batch.record(id, p);
            }
        }
        batch
    }

    fn record(&mut self, id: &str, profile: &CatalogProfile) {
        let kind = self.categories[id];
        self.assigned.insert(
            id.into(),
            Partner {
                model: profile.model.clone(),
                category: kind.into(),
            },
        );
        self.keys.record(profile, kind);
        self.load.entry(self.depth[id]).or_default().roles.push((
            profile.model.clone(),
            profile.signals.route.map(|r| r.key_group),
        ));
    }

    /// A missing role (including an idle worker from a previous run) makes
    /// the whole combination unknown. Distinct IDs can have identical models.
    fn inputs(&self, agent: &PlannedAgent) -> Vec<Partner> {
        let mut seen = HashSet::new();
        let mut inputs = Vec::with_capacity(agent.depends_on.len());
        for id in &agent.depends_on {
            let Some(partner) = self.assigned.get(id) else {
                return Vec::new();
            };
            if !seen.insert(id) {
                return Vec::new();
            }
            inputs.push(partner.clone());
        }
        inputs.sort_unstable();
        inputs
    }

    pub(in crate::team_planner) fn choose(
        &mut self,
        agent: &PlannedAgent,
        catalog: &[CatalogProfile],
        fixed: Option<&str>,
    ) -> Result<ModelChoice> {
        let inputs = self.inputs(agent);
        let choice = select(
            (agent, self.categories[&agent.id]),
            catalog,
            fixed,
            self.budget,
            &self.keys,
            self.load.entry(self.depth[&agent.id]).or_default(),
            &inputs,
        )?;
        if agent.profile_id == AUTO {
            if let Some(p) = catalog.iter().find(|p| p.id == choice.profile_id) {
                self.record(&agent.id, p);
            }
        }
        Ok(choice)
    }

    /// Wait only for a possible combination that can distinguish models
    /// within this quota tier. Ranking still uses resolved assignments only.
    fn waits_for_inputs(
        &self,
        agent: &PlannedAgent,
        peers: &[usize],
        agents: &[PlannedAgent],
        catalog: &[CatalogProfile],
    ) -> bool {
        if agent.profile_id != AUTO
            || agent
                .depends_on
                .iter()
                .all(|id| self.assigned.contains_key(id))
        {
            return false;
        }
        let pool = |a: &PlannedAgent| {
            let kind = self.categories[&a.id];
            let mut pool = contenders(catalog, kind, a.requires_vision, self.budget)
                .map(|(pool, _)| pool)
                .unwrap_or_default();
            self.keys.prefer_fit(&mut pool, catalog, kind);
            pool
        };
        let mut options = Vec::new();
        for id in &agent.depends_on {
            if let Some(known) = self.assigned.get(id) {
                options.push(vec![known.clone()]);
                continue;
            }
            let Some(upstream) = peers
                .iter()
                .map(|&i| &agents[i])
                .find(|a| a.id == *id && a.profile_id == AUTO)
            else {
                return false;
            };
            let kind = self.categories[&upstream.id];
            options.push(
                pool(upstream)
                    .into_iter()
                    .map(|i| Partner {
                        model: catalog[i].model.clone(),
                        category: kind.into(),
                    })
                    .collect(),
            );
        }
        options.sort_by_key(Vec::len);
        let kind = self.categories[&agent.id];
        // Aliases share a model's votes. Compare rates only for the same
        // complete set of inputs and count each downstream model once.
        let candidates = pool(agent);
        let mut groups = HashMap::<&[Partner], HashMap<&str, &Collaboration>>::new();
        for &i in &candidates {
            let profile = &catalog[i];
            for row in &profile.signals.collaborations {
                let inputs = row.inputs.as_slice();
                if row.category == kind && inputs.len() == options.len() {
                    groups
                        .entry(inputs)
                        .or_default()
                        .entry(&profile.model)
                        .or_insert(row);
                }
            }
        }
        groups.into_iter().any(|(inputs, rows)| {
            if rows.len() < 2 {
                return false;
            }
            let lookup = |i: usize| rows.get(catalog[i].model.as_str()).copied();
            let mut remaining = candidates.clone();
            prefer_rated(&mut remaining, |i| {
                let row = lookup(i)?;
                Some(Quality {
                    adopted: row.adopted,
                    revise: row.revise,
                })
            });
            if remaining.len() != candidates.len() {
                return possible(&options, inputs, 0);
            }
            // Quality across all handoffs is independent of these inputs.
            prefer_rated(&mut remaining, |i| {
                catalog[i].signals.quality.get(kind).copied()
            });
            let before = remaining.len();
            let Some(metric) = prefer_efficiency(&mut remaining, catalog, lookup) else {
                return false;
            };
            if remaining.len() == before {
                // Even a whole-turn tie can change eligibility by suppressing
                // a misleading single-request comparison. Defer only if the
                // dispatcher's two fallback branches leave different pools.
                let mut without = remaining.clone();
                prefer_requests(&mut without, catalog, kind, None);
                prefer_requests(&mut remaining, catalog, kind, Some(metric));
                if without == remaining {
                    return false;
                }
            }
            possible(&options, inputs, 0)
        })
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
        let mut scarcity = vec![0; agents.len()];
        if catalog.iter().any(|p| {
            p.signals
                .allowance
                .is_some_and(|a| a.remaining_usd.is_some())
        }) {
            for (i, agent) in agents.iter().enumerate() {
                if agent.profile_id != AUTO {
                    continue;
                }
                let kind = self.categories[&agent.id];
                let Some((pool, _)) = contenders(catalog, kind, agent.requires_vision, self.budget)
                else {
                    continue;
                };
                scarcity[i] = pool
                    .into_iter()
                    .map(|idx| match catalog[idx].signals.allowance {
                        Some(a) => (true, a.bucket),
                        None => (false, idx),
                    })
                    .collect::<HashSet<_>>()
                    .len();
            }
            order.sort_by_key(|&i| scarcity[i]);
        }
        let has_history =
            fixed.is_none() && catalog.iter().any(|p| !p.signals.collaborations.is_empty());
        let mut choices = Vec::with_capacity(agents.len());
        while let Some(&first) = order.first() {
            let next = if has_history {
                let end = order.partition_point(|&i| scarcity[i] == scarcity[first]);
                let peers = &order[..end];
                // Preserve controller order among ready roles. Invalid cycles
                // are rejected by graph validation; never stall here.
                peers
                    .iter()
                    .position(|&i| !self.waits_for_inputs(&agents[i], peers, agents, catalog))
                    .unwrap_or(0)
            } else {
                0
            };
            let index = order.remove(next);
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

/// At most eight roles. Consume each occurrence once, even when a vision
/// requirement gives two roles of the same category different model pools.
fn possible(options: &[Vec<Partner>], inputs: &[Partner], used: usize) -> bool {
    let Some((choices, rest)) = options.split_first() else {
        return true;
    };
    inputs.iter().enumerate().any(|(i, input)| {
        let bit = 1 << i;
        used & bit == 0 && choices.contains(input) && possible(rest, inputs, used | bit)
    })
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
