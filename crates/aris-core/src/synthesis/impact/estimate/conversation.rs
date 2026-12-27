//! Read-only usage snapshots. The same per-attempt counter feeds dispatch
//! history and live sessions; estimates and exact charges have separate gates.
mod comparison;
mod history;
mod recovery;
pub use comparison::{planning_estimates, Activity, Basis, Cost, Followup};
pub use recovery::{recovery_usage, RecoveryUsage};
#[cfg(test)]
mod tests;

use super::{
    accounts::{append_models, Accounts},
    gateway,
    pricing::Catalog,
    reference,
    usage::Usage,
};
use crate::{harness::followup::Plan, Runtime};
use anyhow::Result;
use aris_llm::ModelUsage;
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::{path::Path, sync::Arc};

pub enum Target {
    Team(String),
    Session {
        session_id: String,
        turn_id: Option<String>,
    },
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub workspace: String,
    pub team_id: Option<String>,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub with_billing: bool,
    pub prices_at: Option<String>,
    pub price_refresh_failed: bool,
    pub totals: Summary,
    pub lanes: Vec<Lane>,
    /// Only delegated follow-ups with a recorded pre-dispatch plan.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub followups: Vec<Followup>,
}

#[derive(Debug, Serialize)]
pub struct Lane {
    pub agent_id: Option<String>,
    pub session_id: String,
    pub name: String,
    pub stage: &'static str,
    pub models: Vec<String>,
    pub totals: Summary,
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub turns: usize,
    pub calls: usize,
    pub attempts: usize,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub incomplete: bool,
    pub priced_attempts: usize,
    pub low_usd: Option<f64>,
    pub high_usd: Option<f64>,
    pub billing: &'static str,
    pub matched_attempts: usize,
    pub billed_usd: Option<f64>,
}

impl Default for Summary {
    fn default() -> Self {
        Self {
            turns: 0,
            calls: 0,
            attempts: 0,
            input_tokens: Some(0),
            output_tokens: Some(0),
            cache_read_tokens: Some(0),
            incomplete: false,
            priced_attempts: 0,
            low_usd: None,
            high_usd: None,
            billing: "off",
            matched_attempts: 0,
            billed_usd: None,
        }
    }
}

impl Summary {
    fn add(&mut self, usage: &Usage) {
        if usage.attempts == 0 {
            return;
        }
        self.turns += 1;
        self.calls += usage.calls;
        self.attempts += usage.attempts;
        self.incomplete |= usage.missing_attempts;
        for (sum, tokens) in [
            (&mut self.input_tokens, usage.input_tokens),
            (&mut self.output_tokens, usage.output_tokens),
            (&mut self.cache_read_tokens, usage.cache_read_tokens),
        ] {
            *sum = sum.and_then(|n| n.checked_add(tokens?));
        }
    }

    fn finish(&mut self, quote: Quote, billing: bool, rates: &gateway::Rates, ids: &[String]) {
        self.priced_attempts = quote.count;
        if self.incomplete {
            self.input_tokens = None;
            self.output_tokens = None;
            self.cache_read_tokens = None;
        } else if self.attempts > 0 && quote.count == self.attempts && quote.high.is_finite() {
            self.low_usd = Some(quote.low);
            self.high_usd = Some(quote.high);
        }
        if billing {
            let (status, matched, cost) = rates.reconcile(ids, self.attempts);
            self.matched_attempts = matched;
            if self.incomplete {
                self.billing = if matched == 0 {
                    "unavailable"
                } else {
                    "partial"
                };
            } else {
                self.billing = status;
                self.billed_usd = cost;
            }
        }
    }
}

#[derive(Default)]
struct Quote {
    count: usize,
    low: f64,
    high: f64,
}

impl Quote {
    fn observe(&mut self, prices: &Catalog, attempts: &[ModelUsage]) {
        for usage in attempts {
            if let Some((low, high)) = usage
                .requested_model
                .as_deref()
                .and_then(|model| prices.observed(model, usage))
            {
                self.count += 1;
                self.low += low;
                self.high += high;
            }
        }
    }
}

struct Prepared {
    report: Report,
    // Both views consume the exact same read, including recovered attempts.
    rows: Vec<history::Row>,
    plans: Vec<Plan>,
    refresh: Option<DateTime<Utc>>,
}

fn prepare(
    rt: &Runtime,
    target: Target,
    refresh: bool,
    billing: bool,
) -> Result<(Prepared, gateway::Lookup)> {
    let (rows, plans) = history::collect(rt, &target, billing)?;
    let (team_id, session_id, turn_id) = match target {
        Target::Team(id) => (Some(id), None, None),
        Target::Session {
            session_id,
            turn_id,
        } => (None, Some(session_id), turn_id),
    };
    let report = Report {
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
        team_id,
        session_id,
        turn_id,
        with_billing: billing,
        prices_at: None,
        price_refresh_failed: false,
        totals: Summary::default(),
        lanes: Vec::new(),
        followups: Vec::new(),
    };
    let mut lookup = gateway::Lookup::default();
    lookup.catalog = refresh;
    if billing {
        let mut accounts = None;
        for turn in rows.iter().flat_map(|row| row.turns.values()) {
            if !turn.usage.request_ids.is_empty() {
                accounts
                    .get_or_insert_with(|| Accounts::new(rt, true))
                    .register(&mut lookup, turn.profile.as_deref(), &turn.usage);
            }
        }
    }
    Ok((
        Prepared {
            report,
            rows,
            plans,
            refresh: refresh.then(Utc::now),
        },
        lookup,
    ))
}

impl Prepared {
    fn finish(mut self, home: &Path, rates: gateway::Rates) -> Report {
        let report = &mut self.report;
        if let Some(at) = self.refresh {
            report.price_refresh_failed = rates
                .catalog
                .as_ref()
                .is_none_or(|catalog| reference::store(home, at, catalog).is_err());
        }
        // Use the newest valid local snapshot even if a concurrent price fetch
        // finished first, or the requested refresh failed.
        let cached = reference::cached_catalog(home);
        report.prices_at = cached.as_ref().map(|(at, _)| at.to_rfc3339());
        let prices = cached.as_ref().map(|(_, catalog)| catalog);
        report.followups =
            comparison::compare(self.plans, &self.rows, prices, report.with_billing, &rates);
        let mut total = Quote::default();
        let mut ids = vec![];
        for row in self.rows {
            let mut lane = row.lane;
            let mut quote = Quote::default();
            let start = ids.len();
            for turn in row.turns.into_values() {
                let usage = turn.usage;
                lane.totals.add(&usage);
                report.totals.add(&usage);
                if let Some(prices) = prices {
                    quote.observe(prices, &turn.attempts);
                }
                if report.with_billing {
                    ids.extend(usage.request_ids);
                }
                append_models(&mut lane.models, usage.models);
            }
            report.totals.incomplete |= lane.totals.incomplete;
            total.count += quote.count;
            total.low += quote.low;
            total.high += quote.high;
            lane.totals
                .finish(quote, report.with_billing, &rates, &ids[start..]);
            report.lanes.push(lane);
        }
        // Match the union once using integer quotas; a single incomplete lane
        // must not turn partial charges into a supposed project total.
        report
            .totals
            .finish(total, report.with_billing, &rates, &ids);
        self.report
    }
}

/// Both network operations are opt-in. Capture the entire local snapshot
/// before awaiting either request; no session locks are held across I/O.
pub async fn usage(
    runtime: Arc<Runtime>,
    target: Target,
    refresh_prices: bool,
    with_billing: bool,
) -> Result<Report> {
    let rt = runtime.clone();
    let (snapshot, lookup) =
        tokio::task::spawn_blocking(move || prepare(&rt, target, refresh_prices, with_billing))
            .await??;
    let rates = if lookup.needed() {
        lookup.fetch().await
    } else {
        gateway::Rates::default()
    };
    Ok(tokio::task::spawn_blocking(move || snapshot.finish(&runtime.outer_home, rates)).await?)
}
