//! Price what Admin proposed from the earlier deliveries. Measure what ran
//! separately: an unassigned role can still accept a co-work invitation.
mod activity;
use super::{gateway, history, reference, Catalog, Quote, Summary, Target};
use crate::harness::{admin_workers, continuation::Continuation, followup, Team};
use crate::Runtime;
pub use activity::{Activity, Cost};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Default, Serialize)]
pub struct Basis {
    pub roles: usize,
    pub usage_roles: usize,
    pub priced_roles: usize,
    pub calls: usize,
    pub attempts: usize,
    pub low_usd: Option<f64>,
    pub high_usd: Option<f64>,
}

impl Basis {
    fn one(
        previous: Option<&history::Evidence>,
        model: Option<&str>,
        backups: &[String],
        prices: Option<&Catalog>,
    ) -> Self {
        let mut basis = Self {
            roles: 1,
            ..Self::default()
        };
        let Some(turn) = previous.filter(|e| {
            e.stage == Some("worker") && !e.incomplete && !e.unfinished && e.usage.attempts > 0
        }) else {
            return basis;
        };
        let usage = &turn.usage;
        basis.usage_roles = 1;
        basis.calls = usage.calls;
        basis.attempts = usage.attempts;
        if let (Some(catalog), Some(model)) = (prices, model) {
            if let (_, Some(low), Some(high)) = catalog.quote_routes(model, backups, usage) {
                basis.priced_roles = 1;
                basis.low_usd = Some(low);
                basis.high_usd = Some(high);
            }
        }
        basis
    }

    // Never compare a subtotal with a fully priced alternative. In particular
    // a first-time role has no measured workload and cannot be valued at $0.
    fn combine<'a>(roles: impl Iterator<Item = &'a Role>) -> Self {
        let mut total = Self::default();
        let mut low = 0.;
        let mut high = 0.;
        for role in roles {
            let item = &role.previous;
            total.roles += 1;
            total.usage_roles += item.usage_roles;
            total.priced_roles += item.priced_roles;
            total.calls += item.calls;
            total.attempts += item.attempts;
            if let (Some(a), Some(b)) = (item.low_usd, item.high_usd) {
                low += a;
                high += b;
            }
        }
        if total.roles != 0 && total.roles == total.priced_roles && high.is_finite() {
            total.low_usd = Some(low);
            total.high_usd = Some(high);
        }
        total
    }
}

#[derive(Debug, Serialize)]
pub struct Followup {
    pub id: String,
    pub at: String,
    pub selected: Basis,
    pub skipped: Basis,
    pub all: Basis,
    pub admin: Summary,
    pub admin_activity: Activity,
    pub workers: Summary,
    pub roles: Vec<Role>,
}

#[derive(Debug, Serialize)]
pub struct Role {
    pub agent_id: String,
    pub session_id: String,
    pub name: String,
    pub selected: bool,
    pub previous_status: String,
    pub previous_turn: Option<String>,
    pub model: Option<String>,
    pub fallback_models: Vec<String>,
    pub previous: Basis,
    pub actual: Summary,
    pub activity: Activity,
}

#[derive(Default)]
pub(super) struct Observed {
    pub(super) totals: Summary,
    ids: Vec<String>,
    quote: Quote,
}

impl Observed {
    pub(super) fn observe(
        &mut self,
        data: &history::Evidence,
        prices: Option<&Catalog>,
        billing: bool,
    ) {
        self.totals.add(&data.usage);
        self.totals.incomplete |= data.incomplete || data.unfinished;
        if let Some(catalog) = prices {
            self.quote.observe(catalog, &data.attempts);
        }
        if billing {
            self.ids.extend(data.usage.request_ids.iter().cloned());
        }
    }

    pub(super) fn finish(mut self, billing: bool, rates: &gateway::Rates) -> Summary {
        self.totals.finish(self.quote, billing, rates, &self.ids);
        self.totals
    }
}

fn worker<'a>(rows: &'a [history::Row], id: &str, session: &str) -> Option<&'a history::Row> {
    rows.iter().find(|r| {
        !session.is_empty()
            && r.lane.session_id == session
            && r.lane.agent_id.as_deref() == Some(id)
    })
}

pub(super) fn compare(
    plans: Vec<followup::Plan>,
    rows: &[history::Row],
    prices: Option<&Catalog>,
    billing: bool,
    rates: &gateway::Rates,
) -> Vec<Followup> {
    let mut reports = Vec::with_capacity(plans.len());
    for plan in plans.into_iter().rev() {
        let mut admin = Observed::default();
        let mut admin_trace = activity::Trace::new(prices, billing, rates);
        let controller = rows
            .iter()
            .find(|r| r.lane.stage == "admin" && r.lane.session_id == plan.admin_session)
            .and_then(|r| r.turns.get(&plan.admin_turn))
            .filter(|e| e.stage == Some("admin"));
        admin_trace.admin(plan.admin_turn, controller);
        if let Some(turn) = controller {
            admin.observe(turn, prices, billing);
        } else {
            admin.totals.incomplete = true;
        }
        let mut workers = Observed::default();
        let mut roles = Vec::with_capacity(plan.roles.len());
        let mut seen = HashSet::new();
        for role in plan.roles {
            let row = worker(rows, &role.agent_id, &role.session_id);
            let mut trace = activity::Trace::new(prices, billing, rates);
            let prior = role.previous_turn.as_ref().and_then(|t| row?.turns.get(t));
            trace.previous(prior);
            let previous = Basis::one(prior, role.model.as_deref(), &role.fallback_models, prices);
            let mut actual = Observed::default();
            for id in role.turns {
                if id.is_empty()
                    || role.previous_turn.as_ref() == Some(&id)
                    || !seen.insert((role.session_id.clone(), id.clone()))
                {
                    workers.totals.incomplete = true;
                    actual.totals.incomplete = true;
                    continue;
                }
                let evidence = row
                    .and_then(|r| r.turns.get(&id))
                    .filter(|e| e.stage == Some("worker"));
                let action = row.and_then(|_| role.actions.get(&id));
                trace.worker(id, action, evidence);
                if let Some(turn) = evidence {
                    actual.observe(turn, prices, billing);
                    workers.observe(turn, prices, billing);
                } else {
                    workers.totals.incomplete = true;
                    actual.totals.incomplete = true;
                }
            }
            roles.push(Role {
                agent_id: role.agent_id,
                session_id: role.session_id,
                name: role.name,
                selected: role.selected,
                previous_status: role.previous_status,
                previous_turn: role.previous_turn,
                model: role.model,
                fallback_models: role.fallback_models,
                previous,
                activity: trace.finish(actual.totals.incomplete),
                actual: actual.finish(billing, rates),
            });
        }
        reports.push(Followup {
            id: plan.id,
            at: plan.at,
            selected: Basis::combine(roles.iter().filter(|r| r.selected)),
            skipped: Basis::combine(roles.iter().filter(|r| !r.selected)),
            all: Basis::combine(roles.iter()),
            admin_activity: admin_trace.finish(admin.totals.incomplete),
            admin: admin.finish(billing, rates),
            workers: workers.finish(billing, rates),
            roles,
        });
    }
    reports
}

/// Optional guidance for an existing dollar budget, never a reservation.
/// No keys, account lookup, model request or price refresh on the planning path.
pub fn planning_estimates(
    rt: &Runtime,
    team: &Team,
    prior: &Continuation,
) -> Option<serde_json::Value> {
    team.usage_budget.as_ref()?.limits.max_usd?;
    let (_, prices) = reference::cached_catalog(&rt.outer_home)?;
    let kei = crate::load_kei_config(&rt.outer_home, &rt.config.kei).ok()?;
    let (rows, _) = history::collect(rt, &Target::Team(team.id.clone()), false).ok()?;
    let mut entries = vec![];
    for agent in admin_workers(team) {
        let (_, Some(previous)) = prior.previous(agent) else {
            continue;
        };
        let (model, backups) = followup::models(&kei, &agent.profile_id);
        let row = worker(&rows, &agent.id, &agent.session_id);
        let basis = Basis::one(
            row.and_then(|r| r.turns.get(previous)),
            model.as_deref(),
            &backups,
            Some(&prices),
        );
        if let (Some(low), Some(high)) = (basis.low_usd, basis.high_usd) {
            entries.push(serde_json::json!({
                "agent_id": agent.id, "calls":basis.calls, "attempts":basis.attempts,
                "low_usd":low, "high_usd":high,
            }));
        }
    }
    (!entries.is_empty()).then(|| serde_json::json!({
        "workers":entries,
        "basis":"Reference only. Each row replays one previous delivery at current KEI rates including backup routes. Missing roles are unknown. The next task can differ. Avoid unnecessary work, preserve required checks and allow for Admin and retries."
    }))
}
