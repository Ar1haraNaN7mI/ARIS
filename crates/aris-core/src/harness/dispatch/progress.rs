//! Launch-local observations only. The project permit supplies the exact
//! settlement, including protocol retries and requests refunded before send.
use parking_lot::Mutex;
use std::sync::Arc;
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Reading {
    pub requests: u64,
    pub tokens: Option<u64>,
    pub active: u64,
}

impl Default for Reading {
    fn default() -> Self {
        Self {
            requests: 0,
            tokens: Some(0),
            active: 0,
        }
    }
}

#[derive(Default, Clone)]
pub(in crate::harness) struct Snapshot {
    pub(super) reading: Reading,
    pub(super) leases: Vec<Uuid>,
    generation: u64,
}

#[derive(Default)]
struct State {
    snapshot: Snapshot,
    wake: Option<Arc<Notify>>,
}

impl State {
    fn changed(&mut self) {
        self.snapshot.generation = self.snapshot.generation.wrapping_add(1);
        if let Some(wake) = self.wake.take() {
            wake.notify_one();
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Meter(Arc<Mutex<State>>);

impl Meter {
    pub(in crate::harness) fn snapshot(&self) -> Snapshot {
        self.0.lock().snapshot.clone()
    }

    // Subscribe under the same lock as the generation check. Even a full
    // reserve/refund between two balance reads must wake the scheduler.
    pub(in crate::harness) fn listen(&self, at: &Snapshot, wake: Option<&Arc<Notify>>) {
        let mut state = self.0.lock();
        state.wake = wake.cloned();
        if at.generation != state.snapshot.generation {
            if let Some(wake) = state.wake.take() {
                wake.notify_one();
            }
        }
    }

    pub(crate) fn admit(&self, lease: Option<Uuid>) {
        let mut state = self.0.lock();
        state.snapshot.reading.active += 1;
        state.snapshot.leases.extend(lease);
        state.changed();
    }

    pub(crate) fn settle(&self, lease: Option<Uuid>, sent: bool, tokens: Option<u64>) {
        let mut state = self.0.lock();
        if let Some(id) = lease {
            state.snapshot.leases.retain(|l| *l != id);
        }
        let r = &mut state.snapshot.reading;
        r.active = r.active.saturating_sub(1);
        if sent {
            r.requests = r.requests.saturating_add(1);
            r.tokens = r.tokens.zip(tokens).and_then(|(a, b)| a.checked_add(b));
        }
        state.changed();
    }
}
