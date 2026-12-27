//! Workspace-wide transport receipts. One scan includes background calls,
//! archived sessions, failed attempts and work outside the retained chat tail.
//! Never recover a controller or resolve a credential while opening a report.
mod journal;
mod roster;
#[cfg(test)]
mod tests;

use super::gateway;
use crate::Runtime;
use anyhow::{ensure, Context, Result};
use aris_llm::AttemptStatus;
use chrono::{DateTime, Utc};
use journal::{Observation, Snapshot};
use roster::Owner;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};
use tokio::task::spawn_blocking;

const STALE: &str = "项目用量已变化，请刷新后再核对 KEI 费用。";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Tasks {
    pub completed: usize,
    pub failed: usize,
    pub cancelled: usize,
    pub active: usize,
}

impl Tasks {
    fn add(&mut self, other: &Self) {
        self.completed += other.completed;
        self.failed += other.failed;
        self.cancelled += other.cancelled;
        self.active += other.active;
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Metrics {
    pub calls: usize,
    pub attempts: usize,
    pub successful: usize,
    pub retries: usize,
    pub fallbacks: usize,
    pub timeouts: usize,
    pub elapsed_ms: u64,
    pub token_samples: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_samples: usize,
    pub cache_read_tokens: u64,
    pub priced_attempts: usize,
    pub low_usd: Option<f64>,
    pub high_usd: Option<f64>,
    pub billing_attempts: usize,
    pub matched_attempts: usize,
    pub unconfigured_attempts: usize,
    pub unavailable_attempts: usize,
    pub billed_usd: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub workspace: String,
    pub days: u8,
    pub as_of: DateTime<Utc>,
    pub snapshot: String,
    pub with_billing: bool,
    pub prices_at: Option<DateTime<Utc>>,
    pub incomplete: bool,
    pub legacy_records: usize,
    pub tasks: Tasks,
    pub totals: Metrics,
    pub conversations: Vec<Conversation>,
    pub models: Vec<Model>,
    pub daily: Vec<Day>,
}

#[derive(Debug, Serialize)]
pub struct Conversation {
    pub kind: &'static str,
    pub id: Option<String>,
    pub name: String,
    pub archived: bool,
    pub tasks: Tasks,
    pub totals: Metrics,
    pub lanes: Vec<Lane>,
}

#[derive(Debug, Serialize)]
pub struct Lane {
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub name: String,
    pub stage: &'static str,
    pub models: Vec<String>,
    pub tasks: Tasks,
    pub totals: Metrics,
}

#[derive(Debug, Serialize)]
pub struct Model {
    pub name: String,
    pub reported: Vec<String>,
    pub totals: Metrics,
}

#[derive(Debug, Serialize)]
pub struct Day {
    pub date: chrono::NaiveDate,
    pub totals: Metrics,
}

// Journal rows are visited in call/attempt order, not wall-clock order. The
// same call can span more than one request model, UTC day or protocol.
#[derive(Default)]
struct Accumulator<'a> {
    last: Option<&'a str>,
    metrics: Metrics,
}

// Keep historical eligibility separate from local route availability.
// An absent charge on a readable log is different from a failed log request.
#[derive(Clone, Copy)]
enum Charge {
    Unverified,
    Unconfigured,
    Unavailable,
    Matched(f64),
}

#[derive(Default)]
struct Billing {
    rates: gateway::Rates,
    unconfigured: HashSet<String>,
}

impl Billing {
    fn charge(&self, id: &String) -> Charge {
        if self.unconfigured.contains(id) {
            return Charge::Unconfigured;
        }
        match self.rates.reconcile(std::slice::from_ref(id), 1) {
            (_, _, Some(amount)) => Charge::Matched(amount),
            ("unavailable", _, _) => Charge::Unavailable,
            _ => Charge::Unverified,
        }
    }
}

impl<'a> Accumulator<'a> {
    fn observe(&mut self, call: &'a str, row: &Observation, charge: Charge) -> Result<()> {
        let m = &mut self.metrics;
        let overflow = "本项目用量数值超出可统计范围";
        if self.last != Some(call) {
            m.calls += 1;
            self.last = Some(call);
        }
        m.attempts += 1;
        m.successful += usize::from(row.status == AttemptStatus::Success);
        m.timeouts += usize::from(row.status == AttemptStatus::Timeout);
        m.retries += usize::from(row.retry);
        m.fallbacks += usize::from(row.backup);
        m.elapsed_ms = m.elapsed_ms.checked_add(row.elapsed_ms).context(overflow)?;
        if let Some((input, output)) = row.tokens {
            m.token_samples += 1;
            m.input_tokens = m.input_tokens.checked_add(input).context(overflow)?;
            m.output_tokens = m.output_tokens.checked_add(output).context(overflow)?;
        }
        if let Some(read) = row.cache {
            m.cache_samples += 1;
            m.cache_read_tokens = m.cache_read_tokens.checked_add(read).context(overflow)?;
        }
        let add = |total: &mut Option<f64>, v: f64| -> Result<()> {
            let next = total.unwrap_or_default() + v;
            ensure!(next.is_finite() && v >= 0., overflow);
            *total = Some(next);
            Ok(())
        };
        if let Some((low, high)) = row.price {
            m.priced_attempts += 1;
            add(&mut m.low_usd, low)?;
            add(&mut m.high_usd, high)?;
        }
        m.billing_attempts += usize::from(row.invoice.is_some());
        match charge {
            Charge::Unverified => {}
            Charge::Unconfigured => m.unconfigured_attempts += 1,
            Charge::Unavailable => m.unavailable_attempts += 1,
            Charge::Matched(cost) => {
                m.matched_attempts += 1;
                add(&mut m.billed_usd, cost)?;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Slice<'a> {
    totals: Accumulator<'a>,
    models: BTreeSet<&'a str>,
    tasks: Tasks,
}

#[derive(Default)]
struct Thread<'a> {
    totals: Accumulator<'a>,
    tasks: Tasks,
    lanes: BTreeMap<&'a Owner, Slice<'a>>,
}

impl Snapshot {
    fn finish(&self, billing: Option<&Billing>) -> Result<Report> {
        let mut tasks = Tasks::default();
        let mut totals = Accumulator::default();
        let mut threads = BTreeMap::<_, Thread>::new();
        let mut models = BTreeMap::<_, Slice>::new();
        let mut daily = BTreeMap::<_, Accumulator>::new();
        for (owner, counts) in self.roster.tasks() {
            let thread = threads.entry((owner.kind, &owner.id)).or_default();
            thread.tasks.add(counts);
            thread.lanes.entry(owner).or_default().tasks.add(counts);
            tasks.add(counts);
        }
        for ((call, _), row) in &self.rows {
            let owner = self.owners.get(&row.source).context("项目会话归属已变化")?;
            let thread = threads.entry((owner.kind, &owner.id)).or_default();
            let lane = thread.lanes.entry(owner).or_default();
            let model = models.entry(&row.model).or_default();
            if let Some(reported) = &row.reported {
                model.models.insert(reported);
            }
            lane.models.insert(&row.model);
            // Credit each unique, fully reconciled physical attempt once.
            // Missing, refunded and ambiguous attempts stay outside the subtotal.
            let charge = row
                .invoice
                .as_ref()
                .zip(billing)
                .map_or(Charge::Unverified, |(id, b)| b.charge(id));
            for sum in [
                &mut totals,
                &mut thread.totals,
                &mut lane.totals,
                &mut model.totals,
                daily.entry(row.date).or_default(),
            ] {
                sum.observe(call, row, charge)?;
            }
        }
        let mut conversations = vec![];
        for ((kind, id), thread) in threads {
            let first = thread.lanes.keys().next().context("缺少项目会话归属")?;
            let name = first.name.clone();
            let archived = first.archived;
            let mut lanes = thread
                .lanes
                .into_iter()
                .map(|(o, s)| Lane {
                    session_id: o.session_id.clone(),
                    agent_id: o.agent_id.clone(),
                    name: o.lane.clone(),
                    stage: o.stage,
                    tasks: s.tasks,
                    totals: s.totals.metrics,
                    models: s.models.into_iter().map(str::to_owned).collect(),
                })
                .collect::<Vec<_>>();
            lanes.sort_by_key(|l| std::cmp::Reverse(l.totals.attempts));
            conversations.push(Conversation {
                kind,
                id: id.clone(),
                name,
                archived,
                tasks: thread.tasks,
                totals: thread.totals.metrics,
                lanes,
            });
        }
        conversations.sort_by_key(|c| std::cmp::Reverse(c.totals.attempts));
        let mut models = models
            .into_iter()
            .map(|(name, s)| Model {
                name: name.clone(),
                reported: s.models.into_iter().map(str::to_owned).collect(),
                totals: s.totals.metrics,
            })
            .collect::<Vec<_>>();
        models.sort_by_key(|m| std::cmp::Reverse(m.totals.attempts));
        let daily = daily
            .into_iter()
            .map(|(date, sum)| Day {
                date,
                totals: sum.metrics,
            })
            .collect();
        Ok(Report {
            workspace: self.workspace.clone(),
            days: self.days,
            as_of: self.as_of,
            snapshot: self.signature.clone(),
            with_billing: billing.is_some(),
            prices_at: self.prices_at,
            incomplete: self.incomplete,
            legacy_records: self.legacy_records,
            tasks,
            totals: totals.metrics,
            conversations,
            models,
            daily,
        })
    }
}

pub async fn usage(
    runtime: Arc<Runtime>,
    days: u8,
    with_billing: bool,
    expected: Option<String>,
) -> Result<Report> {
    ensure!(
        matches!(days, 0 | 1 | 7 | 30),
        "请选择今天、近 7 天、近 30 天或全部记录"
    );
    ensure!(expected.is_none() || with_billing, STALE);
    let rt = runtime.clone();
    let (snapshot, lookup) = spawn_blocking(move || {
        let snapshot = Snapshot::read(&rt, days, Utc::now())?;
        ensure!(
            expected.is_none_or(|token| token == snapshot.signature),
            STALE
        );
        let lookup = with_billing.then(|| snapshot.lookup(&rt));
        Ok::<_, anyhow::Error>((snapshot, lookup))
    })
    .await??;
    let Some((lookup, unconfigured)) = lookup else {
        return spawn_blocking(move || snapshot.finish(None)).await?;
    };
    let mut billing = Billing {
        unconfigured,
        ..Default::default()
    };
    if lookup.needed() {
        billing.rates = lookup.fetch().await;
        spawn_blocking(move || {
            let current = Snapshot::read(&runtime, days, Utc::now())?;
            ensure!(snapshot.signature == current.signature, STALE);
            current.finish(Some(&billing))
        })
        .await?
    } else {
        spawn_blocking(move || snapshot.finish(Some(&billing))).await?
    }
}
