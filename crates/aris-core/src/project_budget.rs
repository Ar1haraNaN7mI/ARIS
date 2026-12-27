//! User-controlled project limits. All sessions and model jobs for one
//! canonical workspace share the same spending period, even across processes.
//! Project configuration never travels in a team, template or prompt.
mod activity;
mod gate;
mod store;
#[cfg(test)]
mod tests;

pub use crate::harness::budget::Limits;
use crate::{harness::budget::TeamBudget, Runtime};
pub use activity::RouteLoad;
use anyhow::{ensure, Result};
use chrono::{DateTime, Datelike, Months, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use store::Store;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cycle {
    #[default]
    Month,
    Day,
    Manual,
}

impl Cycle {
    fn period(self, now: DateTime<Utc>) -> (DateTime<Utc>, Option<DateTime<Utc>>) {
        let day = now.date_naive().and_time(chrono::NaiveTime::MIN).and_utc();
        match self {
            Self::Manual => (now, None),
            Self::Day => (day, Some(day + TimeDelta::days(1))),
            Self::Month => {
                let first = day.with_day(1).expect("every month has day 1");
                (first, Some(first + Months::new(1)))
            }
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ProjectBudget {
    pub workspace: String,
    /// Configuration CAS token. Settling concurrent requests does not
    /// invalidate an edit or let that edit replace the latest counters.
    pub revision: Option<String>,
    pub limits: Option<Limits>,
    pub cycle: Cycle,
    pub started_at: Option<DateTime<Utc>>,
    pub resets_at: Option<DateTime<Utc>>,
    pub requests: u64,
    pub in_flight: u64,
    pub tokens: u64,
    pub unknown_tokens: u64,
    pub usd_high: f64,
    pub unpriced: u64,
    pub reserved_tokens: u64,
    pub reserved_usd: f64,
    pub blocked: Option<String>,
}

impl ProjectBudget {
    fn reason(&self) -> Option<&'static str> {
        let limits = self.limits.as_ref()?;
        if limits.max_requests.is_some_and(|n| self.requests >= n) {
            return Some("项目请求数已达上限，请调整项目预算或等待下一期");
        }
        if let Some(cap) = limits.max_tokens {
            if self.unknown_tokens != 0 {
                return Some("部分项目请求缺少完整的 Token 回执，请核对后调整项目预算");
            }
            if self.tokens >= cap {
                return Some("项目 Token 已达上限，请调整项目预算或等待下一期");
            }
            if self.reserved_tokens >= cap - self.tokens {
                return Some("项目剩余 Token 已为进行中的请求预留，请在结算后继续");
            }
        }
        if let Some(cap) = limits.max_usd {
            if self.unpriced != 0 {
                return Some("部分项目请求无法按 KEI 公开价结算，请核对后调整项目预算");
            }
            if cap - self.usd_high <= cap * 8. * f64::EPSILON {
                return Some("项目 KEI 参考价已达上限，请调整项目预算或等待下一期");
            }
            if cap - self.usd_high - self.reserved_usd <= cap * 8. * f64::EPSILON {
                return Some("项目剩余费用已为进行中的请求预留，请在结算后继续");
            }
        }
        None
    }

    pub fn ensure_available(&self) -> Result<()> {
        if let Some(reason) = &self.blocked {
            anyhow::bail!("{reason}");
        }
        Ok(())
    }

    /// A transient scheduling projection. Each independent dimension uses the
    /// balance with less headroom, retaining the local team's active count.
    /// Never persist this in the team ledger.
    pub fn effective(&self, team: Option<&TeamBudget>) -> Option<TeamBudget> {
        let Some(limits) = self.limits.as_ref() else {
            return team.cloned();
        };
        let tokens = self.tokens.saturating_add(self.reserved_tokens);
        let usd = self.usd_high + self.reserved_usd;
        let mut view = team.cloned().unwrap_or_else(|| TeamBudget {
            revision: self.revision.clone().unwrap_or_default(),
            started_at: self.started_at.map(|v| v.to_rfc3339()).unwrap_or_default(),
            limits: Limits::default(),
            requests: 0,
            in_flight: 0,
            tokens: 0,
            unknown_tokens: 0,
            usd_high: 0.,
            unpriced: 0,
            blocked: None,
        });
        if let Some(cap) = limits.max_requests {
            if view
                .remaining_requests()
                .is_none_or(|n| cap.saturating_sub(self.requests) < n)
            {
                view.limits.max_requests = Some(cap);
                view.requests = self.requests;
            }
        }
        if let Some(cap) = limits.max_tokens {
            if view
                .limits
                .max_tokens
                .is_none_or(|n| cap.saturating_sub(tokens) < n.saturating_sub(view.tokens))
            {
                view.limits.max_tokens = Some(cap);
                view.tokens = tokens;
                view.unknown_tokens = self.unknown_tokens;
            }
        }
        if let Some(cap) = limits.max_usd {
            if view
                .limits
                .max_usd
                .is_none_or(|n| cap - usd < n - view.usd_high)
            {
                view.limits.max_usd = Some(cap);
                view.usd_high = usd;
                view.unpriced = self.unpriced;
            }
        }
        if view.blocked.is_none() {
            view.blocked.clone_from(&self.blocked);
        }
        Some(view)
    }
}

pub(crate) struct DispatchBalance {
    pub view: ProjectBudget,
    pub holds: std::collections::BTreeMap<uuid::Uuid, (u64, f64)>,
}

impl DispatchBalance {
    /// Another process can return a project reservation without any event
    /// in this team. Watch only the competing holds, without mutating the
    /// team, polling a provider or starting another model turn.
    pub(crate) async fn wait_for_return(&self, runtime: &Runtime) {
        let store = Store::new(runtime);
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let reader = store.clone();
            let Ok(Ok(next)) = tokio::task::spawn_blocking(move || reader.dispatch()).await else {
                continue;
            };
            if next.view.revision != self.view.revision
                || self.holds.keys().any(|id| !next.holds.contains_key(id))
            {
                return;
            }
        }
    }
}

impl Runtime {
    pub(crate) fn dispatch_balance(&self) -> Result<DispatchBalance> {
        Store::new(self).dispatch()
    }

    pub fn project_budget(&self) -> Result<ProjectBudget> {
        Store::new(self).read()
    }

    pub fn set_project_budget(
        &self,
        expected_revision: Option<&str>,
        limits: Option<Limits>,
        cycle: Cycle,
    ) -> Result<ProjectBudget> {
        if let Some(limits) = &limits {
            ensure!(limits != &Limits::default(), "请至少设置一项项目预算");
            limits.validate()?;
        }
        Store::new(self).configure(expected_revision, limits, cycle)
    }
}
