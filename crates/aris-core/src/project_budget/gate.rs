//! Project first, then the caller's narrower team or memory-review permit.
//! Never hold two store locks at once. If the second gate refuses dispatch,
//! return the project slot before reporting that refusal.
use super::{
    activity,
    store::{Charge, Lease, Reservation, Store},
};
use crate::{
    harness::{budget::CapacityReserve, LaneMeter},
    synthesis::impact::estimate::BudgetRate,
    Runtime,
};
use anyhow::{ensure, Context, Result};
use aris_llm::{AttemptGate, AttemptPermit, AttemptReceipt};
use std::{
    path::PathBuf,
    sync::{Arc, OnceLock},
};

struct Gate {
    store: Store,
    home: PathBuf,
    activity_dir: PathBuf,
    inner: Option<Arc<dyn AttemptGate>>,
    denied: Option<Arc<OnceLock<String>>>,
    capacity: Option<CapacityReserve>,
    meter: Option<LaneMeter>,
}

impl Runtime {
    // Check the live policy on every transport attempt, including for turns
    // which were started while the project had no budget.
    pub fn project_attempt_gate(
        &self,
        inner: Option<Arc<dyn AttemptGate>>,
    ) -> Option<Arc<dyn AttemptGate>> {
        self.project_attempt_gate_with_notice(inner, None)
    }

    /// Only the local rejection is safe to display in flows that intentionally
    /// discard arbitrary gateway errors. Never infer it from a response string.
    pub fn project_attempt_gate_with_notice(
        &self,
        inner: Option<Arc<dyn AttemptGate>>,
        denied: Option<Arc<OnceLock<String>>>,
    ) -> Option<Arc<dyn AttemptGate>> {
        self.project_gate(inner, denied, None, None)
    }

    pub(crate) fn project_attempt_gate_with_reserve(
        &self,
        inner: Option<Arc<dyn AttemptGate>>,
        capacity: Option<CapacityReserve>,
        meter: Option<LaneMeter>,
    ) -> Option<Arc<dyn AttemptGate>> {
        self.project_gate(inner, None, capacity, meter)
    }

    fn project_gate(
        &self,
        inner: Option<Arc<dyn AttemptGate>>,
        denied: Option<Arc<OnceLock<String>>>,
        capacity: Option<CapacityReserve>,
        meter: Option<LaneMeter>,
    ) -> Option<Arc<dyn AttemptGate>> {
        Some(Arc::new(Gate {
            store: Store::new(self),
            home: self.outer_home.clone(),
            activity_dir: activity::directory(self),
            inner,
            denied,
            capacity,
            meter,
        }))
    }
}

struct Permit {
    store: Store,
    lease: Option<Lease>,
    rate: Option<BudgetRate>,
    inner: Option<Box<dyn AttemptPermit>>,
    activity_dir: PathBuf,
    active: Option<activity::Request>,
    meter: Option<LaneMeter>,
}

impl Gate {
    fn reserve(&self, model: &str, official: bool) -> Result<Permit> {
        let mut rate = None;
        // Never acquire a team lock from inside the project transaction.
        // Both ledgers already include active requests in the request count.
        let requests = self
            .capacity
            .as_ref()
            .map(CapacityReserve::snapshot)
            .transpose()?;
        let lease = self.store.reserve(|status| {
            let limits = status.limits.as_ref().context("项目预算已关闭")?;
            let selected = official
                .then(|| BudgetRate::get(&self.home, model))
                .flatten();
            let sample = selected.as_ref().and_then(BudgetRate::reservation);
            let usd = if let Some(cap) = limits.max_usd {
                ensure!(
                    official,
                    "项目美元预算仅适用于 KEI 官方线路，请切换模型或调整项目预算"
                );
                let (price, fixed) = sample
                    .context("项目预算缺少该模型的有效 KEI 公开价，请刷新公开价或调整项目预算")?;
                let room = (cap - status.usd_high - status.reserved_usd).max(0.);
                ensure!(
                    !fixed || price <= room + cap * 8. * f64::EPSILON,
                    "项目剩余预算不足以支付本次按次计价的模型请求，请切换模型或调整项目预算"
                );
                price.min(room)
            } else {
                sample.map_or(0., |(price, _)| price)
            };
            if let (Some(guard), Some(count), Some(cap)) =
                (&self.capacity, requests, limits.max_requests)
            {
                guard.check("project", Some(cap.saturating_sub(status.requests)), count)?;
            }
            rate = selected;
            // Standard request estimate used by Admin scheduling. A short
            // final turn can use the remainder; actual usage replaces this
            // estimate on receipt, including overages.
            let tokens = limits.max_tokens.map_or(12_000, |n| {
                n.saturating_sub(status.tokens)
                    .saturating_sub(status.reserved_tokens)
                    .min(12_000)
            });
            Ok(Reservation { tokens, usd })
        })?;
        Ok(Permit {
            store: self.store.clone(),
            lease,
            rate,
            inner: None,
            activity_dir: self.activity_dir.clone(),
            active: None,
            meter: None,
        })
    }
}

impl AttemptGate for Gate {
    fn acquire(&self, model: &str, kei_gateway: bool) -> Result<Box<dyn AttemptPermit>, String> {
        let mut permit = self.reserve(model, kei_gateway).map_err(|error| {
            let reason = format!("项目预算 · {error}");
            if let Some(denied) = &self.denied {
                let _ = denied.set(reason.clone());
            }
            reason
        })?;
        if let Some(inner) = &self.inner {
            match inner.acquire(model, kei_gateway) {
                Ok(local) => permit.inner = Some(local),
                Err(error) => {
                    permit.not_dispatched();
                    return Err(error);
                }
            }
        }
        if let Some(meter) = &self.meter {
            meter.admit(permit.lease.as_ref().map(|l| l.id));
            permit.meter = Some(meter.clone());
        }
        Ok(Box::new(permit))
    }
}

impl Permit {
    fn settle(&mut self, charge: Option<Charge>) {
        let id = self.lease.as_ref().map(|l| l.id);
        let sent = charge.is_some();
        let tokens = charge.as_ref().and_then(|c| c.tokens);
        if let Some(lease) = self.lease.take() {
            if let Err(error) = self.store.settle(&lease, charge) {
                tracing::warn!(%error, "Project spending receipt unavailable, reservation retained");
            }
        }
        if let Some(meter) = self.meter.take() {
            meter.settle(id, sent, tokens);
        }
    }
}

impl AttemptPermit for Permit {
    fn dispatched(&mut self, route: &aris_llm::RouteIdentity) {
        // Load is advisory. Marker storage failure must never veto an
        // already authorised request or change either budget.
        self.active = activity::Request::start(&self.activity_dir, route).ok();
    }

    fn protocol_rejected(&mut self, receipt: &AttemptReceipt) {
        self.active = None;
        if let Some(mut local) = self.inner.take() {
            local.protocol_rejected(receipt);
        }
        // Keep the physical request. The unsupported protocol never started
        // a completion. The original failed receipt remains unmetered.
        self.settle(Some(Charge {
            tokens: Some(0),
            usd: Some(0.),
        }));
    }

    fn finish(&mut self, receipt: &AttemptReceipt) {
        self.active = None;
        if let Some(mut local) = self.inner.take() {
            local.finish(receipt);
        }
        let usage = &receipt.usage;
        let tokens = usage
            .input_tokens
            .zip(usage.output_tokens)
            .filter(|_| receipt.metered)
            .and_then(|(i, o)| i.checked_add(o));
        let usd = self
            .rate
            .as_ref()
            .filter(|_| receipt.kei_gateway && receipt.metered)
            .and_then(|p| p.high(usage));
        self.settle(Some(Charge { tokens, usd }));
    }

    fn not_dispatched(&mut self) {
        self.active = None;
        if let Some(mut local) = self.inner.take() {
            local.not_dispatched();
        }
        self.settle(None);
    }
}
