//! Forecast one roster, not a reservation or an account balance. Key caps
//! apply across models and dependency levels. A wallet or subscription can
//! fund several credentials, so neither is a per-Key capacity signal.
use super::{CatalogProfile, ModelChoice};
use aris_core::harness::{KeyFit, KeyFitStatus};
use std::collections::HashMap;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Default)]
struct Demand {
    roles: usize,
    requests: u64,
    cost: f64,
    missing_price: bool,
}

impl Demand {
    fn with(mut self, p: &CatalogProfile, kind: &str) -> Self {
        let requests = p
            .signals
            .history
            .get(kind)
            .and_then(|h| h.median_requests)
            .unwrap_or(1)
            .max(1);
        self.roles += 1;
        self.requests = self.requests.saturating_add(requests);
        match p.signals.reference_usd {
            Some(price) if price.is_finite() && price >= 0. => self.cost += requests as f64 * price,
            _ => self.missing_price = true,
        }
        self
    }

    fn status(self, remaining: Option<f64>) -> KeyFitStatus {
        match remaining {
            None => KeyFitStatus::Unlimited,
            Some(_) if self.missing_price || !self.cost.is_finite() => KeyFitStatus::UnknownCost,
            Some(cap) if self.cost > cap * (1. + 8. * f64::EPSILON) => KeyFitStatus::Shortfall,
            Some(_) => KeyFitStatus::Fits,
        }
    }
}

#[derive(Default)]
pub(super) struct Ledger(HashMap<usize, Demand>);

impl Ledger {
    pub(super) fn record(&mut self, profile: &CatalogProfile, kind: &str) {
        if let Some(allowance) = profile.signals.allowance {
            let demand = self.0.entry(allowance.bucket).or_default();
            *demand = demand.with(profile, kind);
        }
    }

    /// Do not let a timeout, missing price or an entirely tight pool decide.
    /// Only demote known shortfalls when a known alternative fits.
    pub(super) fn prefer_fit(
        &self,
        pool: &mut Vec<usize>,
        profiles: &[CatalogProfile],
        kind: &str,
    ) {
        let outcome = |i: usize| {
            let p = &profiles[i];
            let allowance = p.signals.allowance?;
            let sum = self.0.get(&allowance.bucket).copied().unwrap_or_default();
            Some(sum.with(p, kind).status(allowance.remaining_usd))
        };
        if pool.iter().any(|&i| {
            matches!(
                outcome(i),
                Some(KeyFitStatus::Fits | KeyFitStatus::Unlimited)
            )
        }) {
            pool.retain(|&i| outcome(i) != Some(KeyFitStatus::Shortfall));
        }
    }

    // Stamp every new role only after assigning the entire roster, so that
    // the first and last roles sharing a Key see the same projection.
    pub(super) fn receipt(
        &self,
        choice: &ModelChoice,
        catalog: &[CatalogProfile],
    ) -> Option<KeyFit> {
        let allowance = catalog
            .iter()
            .find(|p| p.id == choice.profile_id)?
            .signals
            .allowance?;
        let total = *self.0.get(&allowance.bucket)?;
        Some(KeyFit {
            status: total.status(allowance.remaining_usd),
            roles: total.roles,
            requests: total.requests,
        })
    }
}
