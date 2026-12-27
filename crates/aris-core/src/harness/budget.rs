//! A user-controlled spending period spans Admin, workers, co-work and resumes.
//! Reserve physical requests under the same cross-process lock as the team.
//! Token and public-price thresholds are checked against settled receipts.
use super::{new_id, now, Runtime, Team, TeamStore};
use crate::synthesis::impact::estimate::BudgetRate;
use anyhow::{ensure, Context, Result};
use aris_llm::{AttemptGate, AttemptPermit, AttemptReceipt};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};

#[cfg(test)]
mod integration;
#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub max_requests: Option<u64>,
    pub max_tokens: Option<u64>,
    pub max_usd: Option<f64>,
}

impl Limits {
    pub fn validate(&self) -> Result<()> {
        ensure!(self != &Self::default(), "请至少设置一项团队预算");
        for count in [self.max_requests, self.max_tokens].into_iter().flatten() {
            ensure!(
                (1..=9_007_199_254_740_991).contains(&count),
                "请求数和 Token 预算需要是有效的正整数"
            );
        }
        if let Some(value) = self.max_usd {
            ensure!(value.is_finite() && value > 0., "美元参考价预算需要大于零");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TeamBudget {
    pub revision: String,
    pub started_at: String,
    pub limits: Limits,
    pub requests: u64,
    pub in_flight: u64,
    pub tokens: u64,
    pub unknown_tokens: u64,
    pub usd_high: f64,
    pub unpriced: u64,
    pub blocked: Option<String>,
}

/// The balance at a decision, never a promise of capacity or an allocation.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct BudgetFit {
    pub assignments: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requests: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usd: Option<f64>,
}

impl TeamBudget {
    pub fn remaining(&self, assignments: usize) -> BudgetFit {
        BudgetFit {
            assignments,
            requests: self.remaining_requests(),
            tokens: self
                .limits
                .max_tokens
                .map(|n| n.saturating_sub(self.tokens)),
            usd: self.limits.max_usd.map(|n| (n - self.usd_high).max(0.)),
        }
    }

    pub(super) fn new(limits: Limits) -> Result<Self> {
        limits.validate()?;
        Ok(Self {
            revision: new_id(),
            started_at: now(),
            limits,
            requests: 0,
            in_flight: 0,
            tokens: 0,
            unknown_tokens: 0,
            usd_high: 0.,
            unpriced: 0,
            blocked: None,
        })
    }

    pub fn remaining_requests(&self) -> Option<u64> {
        self.limits
            .max_requests
            .map(|n| n.saturating_sub(self.requests))
    }

    fn reason(&self) -> Option<&'static str> {
        if self.remaining_requests() == Some(0) {
            return Some("团队请求数已达上限，请调整任务预算后继续");
        }
        if let Some(limit) = self.limits.max_tokens {
            if self.unknown_tokens > 0 {
                return Some("部分请求未返回完整 Token 数，请核对后调整任务预算");
            }
            if self.tokens >= limit {
                return Some("团队 Token 已达上限，请调整任务预算后继续");
            }
        }
        if let Some(limit) = self.limits.max_usd {
            if self.unpriced > 0 {
                return Some("部分请求缺少可用的 KEI 参考价，请核对后调整任务预算");
            }
            if self.usd_high >= limit || limit - self.usd_high <= limit * 8.0 * f64::EPSILON {
                return Some("团队 KEI 参考价已达上限，请调整任务预算后继续");
            }
        }
        None
    }

    fn updated(&mut self) {
        self.blocked = self.reason().map(str::to_owned);
        self.revision = new_id();
    }

    fn check(&self) -> Result<()> {
        self.limits.validate()?;
        if let Some(reason) = self.reason() {
            anyhow::bail!(reason);
        }
        Ok(())
    }

    // After a process exit an in-flight request may have reached the provider.
    // Keep the reservation and prevent a false zero in either metered limit.
    pub(super) fn interrupted(&mut self) {
        if self.in_flight != 0 {
            self.unknown_tokens = self.unknown_tokens.saturating_add(self.in_flight);
            self.unpriced = self.unpriced.saturating_add(self.in_flight);
            self.in_flight = 0;
            self.updated();
        }
    }

    fn admit(
        &mut self,
        official: bool,
        known: bool,
        reserve: Option<(&CapacityReserve, u64)>,
    ) -> Result<()> {
        self.check()?;
        if self.limits.max_usd.is_some() {
            ensure!(
                official,
                "美元预算只适用于 KEI 官方线路，请切换模型或调整任务预算"
            );
            ensure!(
                known,
                "当前模型缺少有效的 KEI 公开价，请刷新公开价或调整任务预算"
            );
        }
        if let Some((guard, requests)) = reserve {
            guard.check("team", self.remaining_requests(), requests)?;
        }
        self.requests = self.requests.checked_add(1).context("团队请求数无效")?;
        self.in_flight = self.in_flight.checked_add(1).context("团队并发数无效")?;
        self.updated();
        Ok(())
    }

    fn close_slot(&mut self) -> Result<()> {
        self.in_flight = self
            .in_flight
            .checked_sub(1)
            .context("没有对应的预留请求")?;
        Ok(())
    }

    fn settle(
        &mut self,
        receipt: Option<&AttemptReceipt>,
        rate: Option<&BudgetRate>,
    ) -> Result<()> {
        self.close_slot()?;
        if let Some(receipt) = receipt {
            let usage = &receipt.usage;
            let tokens = usage
                .input_tokens
                .zip(usage.output_tokens)
                .and_then(|(i, o)| i.checked_add(o))
                .and_then(|n| self.tokens.checked_add(n));
            if let Some(total) = tokens.filter(|_| receipt.metered) {
                self.tokens = total;
            } else {
                self.unknown_tokens = self.unknown_tokens.saturating_add(1);
            }
            let charge = rate
                .filter(|_| receipt.kei_gateway && receipt.metered)
                .and_then(|price| price.high(usage))
                .map(|high| self.usd_high + high);
            if let Some(total) = charge.filter(|total| total.is_finite()) {
                self.usd_high = total;
            } else {
                self.unpriced = self.unpriced.saturating_add(1);
            }
        } else {
            self.requests = self.requests.checked_sub(1).context("没有对应的预留请求")?;
        }
        self.updated();
        Ok(())
    }
}

pub(super) fn before_request(team: &Team) -> Result<()> {
    if let Some(budget) = &team.usage_budget {
        budget.check()?;
    }
    Ok(())
}

pub(crate) fn before_run(team: &Team) -> Result<()> {
    before_request(team)?;
    ensure!(
        team.usage_budget.as_ref().is_none_or(|b| b.in_flight == 0),
        "上轮预算存在未结算的请求，请核对后重新保存任务预算"
    );
    Ok(())
}

impl TeamStore {
    pub fn budget(&self, id: &str) -> Result<Option<TeamBudget>> {
        Ok(self.read(id)?.usage_budget)
    }

    pub fn set_budget(
        &self,
        id: &str,
        expected_revision: Option<&str>,
        limits: Option<Limits>,
    ) -> Result<Team> {
        if let Some(limits) = &limits {
            limits.validate()?;
        }
        let _lease = self
            .run_lock(id)
            .context("团队仍在执行，请在结束后调整任务预算")?;
        self.mutate(id, |team| {
            ensure!(!team.archived, "请先恢复已归档的会话");
            ensure!(
                !matches!(team.status.as_str(), "planning" | "running" | "cancelling"),
                "团队仍在执行，请在结束后调整任务预算"
            );
            ensure!(
                team.usage_budget.as_ref().map(|b| b.revision.as_str()) == expected_revision,
                "任务预算已变更，请刷新后再保存"
            );
            let message = match (team.usage_budget.as_mut(), limits) {
                (Some(current), Some(limits)) => {
                    current.interrupted();
                    current.limits = limits;
                    current.updated();
                    "已调整任务预算，保留本期累计用量"
                }
                (None, Some(limits)) => {
                    team.usage_budget = Some(TeamBudget::new(limits)?);
                    "已启用任务预算，从下一次请求开始累计"
                }
                (Some(_), None) => {
                    team.usage_budget = None;
                    "已关闭任务预算，历史回执已保留"
                }
                (None, None) => return Ok(()),
            };
            Self::event(team, None, "budget_changed", message);
            Ok(())
        })
    }
}

/// A voluntary helper may spend only surplus requests. This is a floor on
/// admission, never a second ledger entry or a charge to a primary role.
/// The notice is scoped to this one idle-only turn and is set locally only.
#[derive(Clone)]
pub(crate) struct CapacityReserve {
    store: Arc<TeamStore>,
    team: String,
    denied: Arc<OnceLock<(&'static str, u64)>>,
}

impl CapacityReserve {
    pub(super) fn new(runtime: &Runtime, id: &str) -> Self {
        Self {
            store: runtime.teams.clone(),
            team: id.to_owned(),
            denied: Arc::new(OnceLock::new()),
        }
    }

    pub(super) fn denied(&self) -> Option<(&'static str, u64)> {
        self.denied.get().copied()
    }

    fn count(team: &Team) -> u64 {
        super::capacity::unfinished(team).count() as u64
    }

    /// Read before entering the project transaction. The local gate also
    /// recounts under its own transaction, after the project lock is released.
    pub(crate) fn snapshot(&self) -> Result<u64> {
        Ok(Self::count(&self.store.read(&self.team)?))
    }

    pub(crate) fn check(
        &self,
        budget: &'static str,
        remaining: Option<u64>,
        requests: u64,
    ) -> Result<()> {
        if requests > 0 && remaining.is_some_and(|n| n <= requests) {
            let _ = self.denied.set((budget, requests));
            anyhow::bail!("临时协助已停止，为未完成的主任务预留 {requests} 次请求");
        }
        Ok(())
    }
}

struct Gate {
    store: Arc<TeamStore>,
    team: String,
    period: String,
    home: PathBuf,
    reserve: Option<CapacityReserve>,
}

impl Runtime {
    /// Never install on the shared model client. Each frozen Admin or worker
    /// client belongs to exactly one team and spending period.
    pub fn team_attempt_gate(&self, team: &Team) -> Option<Arc<dyn AttemptGate>> {
        self.team_attempt_gate_with_reserve(team, None)
    }

    pub(crate) fn team_attempt_gate_with_reserve(
        &self,
        team: &Team,
        reserve: Option<CapacityReserve>,
    ) -> Option<Arc<dyn AttemptGate>> {
        let budget = team.usage_budget.as_ref()?;
        Some(Arc::new(Gate {
            store: self.teams.clone(),
            team: team.id.clone(),
            period: budget.started_at.clone(),
            home: self.outer_home.clone(),
            reserve,
        }))
    }
}

struct Permit {
    store: Arc<TeamStore>,
    team: String,
    period: String,
    rate: Option<BudgetRate>,
}

fn current<'a>(team: &'a mut Team, period: &str) -> Result<&'a mut TeamBudget> {
    team.usage_budget
        .as_mut()
        .filter(|b| b.started_at == period)
        .context("任务预算已切换，请重新开始本轮")
}

impl AttemptGate for Gate {
    fn acquire(&self, model: &str, kei_gateway: bool) -> Result<Box<dyn AttemptPermit>, String> {
        let rate = if kei_gateway {
            BudgetRate::get(&self.home, model)
        } else {
            None
        };
        self.store
            .mutate(&self.team, |team| {
                ensure!(
                    matches!(team.status.as_str(), "running" | "planning"),
                    "团队已停止执行"
                );
                let reserve = self
                    .reserve
                    .as_ref()
                    .map(|guard| (guard, CapacityReserve::count(team)));
                current(team, &self.period)?.admit(kei_gateway, rate.is_some(), reserve)
            })
            .map_err(|e| e.to_string())?;
        Ok(Box::new(Permit {
            store: self.store.clone(),
            team: self.team.clone(),
            period: self.period.clone(),
            rate,
        }))
    }
}

impl Permit {
    fn record(&self, sent: bool, settle: impl FnOnce(&mut TeamBudget) -> Result<()>) {
        let recorded = self.store.mutate(&self.team, |team| {
            let budget = current(team, &self.period)?;
            settle(budget)?;
            if sent && budget.in_flight == 0 {
                if let Some(reason) = budget.blocked.clone() {
                    TeamStore::event(team, None, "budget_reached", &reason);
                }
            }
            Ok(())
        });
        if let Err(error) = recorded {
            tracing::warn!(%error,"Cannot settle team request budget; reservation retained");
        }
    }
}

impl AttemptPermit for Permit {
    fn finish(&mut self, receipt: &AttemptReceipt) {
        self.record(true, |b| b.settle(Some(receipt), self.rate.as_ref()));
    }
    fn protocol_rejected(&mut self, _: &AttemptReceipt) {
        self.record(true, |b| {
            b.close_slot()?;
            b.updated();
            Ok(())
        });
    }
    fn not_dispatched(&mut self) {
        self.record(false, |b| b.settle(None, self.rate.as_ref()));
    }
}
