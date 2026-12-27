//! Short-lived evidence for model requests that have no published answer yet.
//! Only this project runtime can see these registrations. A crashed host leaves
//! no durable "running" markers for its replacement to clean up or guess about.
use super::{MemoryReference, ProjectMemory};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

#[derive(Debug)]
pub struct ActiveTurn {
    pub session_id: String,
    pub turn_id: String,
    pub at: DateTime<Utc>,
    pub references: Vec<MemoryReference>,
}

#[derive(Clone, Default)]
pub(super) struct LiveTurns(Arc<Mutex<HashMap<Uuid, ActiveTurn>>>);

/// Owned by the ephemeral MemoryTrace, never by the task or session store.
/// Dropping or cancelling an async operation unregisters precisely its own slot.
pub(super) struct Registration {
    turns: LiveTurns,
    slot: Uuid,
}

impl LiveTurns {
    pub(super) fn register(
        &self,
        session_id: &str,
        turn_id: &str,
        references: Vec<MemoryReference>,
    ) -> Registration {
        let slot = Uuid::new_v4();
        let turn = ActiveTurn {
            session_id: session_id.to_owned(),
            turn_id: turn_id.to_owned(),
            at: Utc::now(),
            references,
        };
        self.0.lock().insert(slot, turn);
        Registration {
            turns: self.clone(),
            slot,
        }
    }
}

impl Registration {
    pub(super) fn refresh(&self, references: Vec<MemoryReference>) {
        if let Some(turn) = self.turns.0.lock().get_mut(&self.slot) {
            turn.references = references;
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.turns.0.lock().remove(&self.slot);
    }
}

impl ProjectMemory {
    /// Snapshot turn metadata for one note. A turn may receive multiple
    /// versions across searches. Only published answers can claim a citation.
    pub fn active_turns(&self, id: &str) -> Vec<ActiveTurn> {
        self.active_for_notes(Some(id))
    }

    pub(super) fn active_for_notes(&self, only: Option<&str>) -> Vec<ActiveTurn> {
        self.live
            .0
            .lock()
            .values()
            .filter_map(|turn| {
                let references: Vec<_> = turn
                    .references
                    .iter()
                    .filter(|reference| only.is_none_or(|id| reference.id == id))
                    .cloned()
                    .collect();
                (!references.is_empty()).then(|| ActiveTurn {
                    session_id: turn.session_id.clone(),
                    turn_id: turn.turn_id.clone(),
                    at: turn.at,
                    references,
                })
            })
            .collect()
    }
}
