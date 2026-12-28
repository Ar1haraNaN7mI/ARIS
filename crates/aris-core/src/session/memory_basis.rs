//! Per-conversation pointers for changes between successful turns. Supplying
//! a newer version in a prompt doesn't establish a new direct use.
use super::Session;
use crate::project_memory::{Change, ChangeKind, ReferenceKey};

impl Session {
    /// A single answer can cite and search multiple versions of one note.
    pub fn remember_memory_use(&mut self, keys: &[ReferenceKey]) {
        for key in keys {
            self.memory_basis
                .entry(key.id.clone())
                .and_modify(|at| *at = (*at).max(key.updated_at))
                .or_insert(key.updated_at);
        }
    }

    pub fn memory_basis(&self) -> Vec<ReferenceKey> {
        self.memory_basis
            .iter()
            .map(|(id, &updated_at)| ReferenceKey {
                id: id.clone(),
                updated_at,
            })
            .collect()
    }

    /// A delayed notification must not erase a more recent use, even one
    /// between the two compared versions. Only consume the notified baseline.
    pub fn acknowledge_memory(&mut self, changes: &[Change]) {
        for change in changes {
            let Some(next) = &change.current else {
                continue;
            };
            let before = &change.previous;
            if change.kind == ChangeKind::Updated
                && next.id == before.id
                && next.updated_at > before.updated_at
                && self
                    .memory_basis
                    .get(&before.id)
                    .is_some_and(|at| *at <= before.updated_at)
            {
                self.memory_basis.remove(&before.id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SessionEvent;
    use chrono::Utc;
    use serde_json::json;

    fn key(id: &str, nanos: u32) -> ReferenceKey {
        ReferenceKey {
            id: id.into(),
            updated_at: chrono::DateTime::from_timestamp(1_700_000_000, nanos).unwrap(),
        }
    }

    fn update(id: &str, from: u32, to: u32) -> Change {
        Change {
            kind: ChangeKind::Updated,
            previous: key(id, from),
            current: Some(key(id, to)),
        }
    }

    #[test]
    fn latest_use_survives_compaction_and_reload_but_never_forks() {
        let mut session = Session::new();
        session.remember_memory_use(&[key("b", 4), key("a", 2), key("a", 1)]);
        session.remember_memory_use(&[key("b", 2), key("a", 3)]);
        for i in 0..12 {
            session.append(SessionEvent::UserMessage {
                id: i.to_string(),
                text: "继续".into(),
                at: Utc::now(),
            });
        }
        session.compact(8);
        let file = std::env::temp_dir().join(format!("aris-basis-{}.json", session.id));
        session.save_json(&file).unwrap();
        let restored = Session::load_json(&file).unwrap();
        std::fs::remove_file(file).unwrap();
        assert_eq!(restored.memory_basis(), [key("a", 3), key("b", 4)]);
        assert!(restored.fork_clone().memory_basis().is_empty());
        assert!(restored
            .fork_from_last_user()
            .unwrap()
            .0
            .memory_basis()
            .is_empty());
    }

    #[test]
    fn only_a_forward_update_consumes_its_own_baseline_once() {
        let mut session: Session =
            serde_json::from_value(json!({"id":"legacy","events":[]})).unwrap();
        assert!(session.memory_basis().is_empty());
        assert!(serde_json::to_value(&session)
            .unwrap()
            .get("memory_basis")
            .is_none());
        session.remember_memory_use(&[key("a", 2), key("b", 1)]);
        session.acknowledge_memory(&[
            update("a", 1, 4),
            update("a", 2, 2),
            update("a", 2, 1),
            Change {
                kind: ChangeKind::Flagged,
                ..update("a", 2, 4)
            },
            Change {
                current: None,
                ..update("a", 2, 4)
            },
            Change {
                current: Some(key("b", 4)),
                ..update("a", 2, 4)
            },
        ]);
        assert_eq!(session.memory_basis(), [key("a", 2), key("b", 1)]);
        session.acknowledge_memory(&[update("a", 2, 4), update("b", 2, 4)]);
        assert!(session.memory_basis().is_empty());
        assert!(serde_json::to_value(&session)
            .unwrap()
            .get("memory_basis")
            .is_none());
        session.remember_memory_use(&[key("a", 4)]);
        session.acknowledge_memory(&[update("a", 2, 4)]);
        assert_eq!(session.memory_basis(), [key("a", 4)]);
    }
}
