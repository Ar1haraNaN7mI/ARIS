//! The index lives exactly as long as its cold session summary. It contains
//! no prompts, note bodies or generated text. Live sessions are read directly.
use super::{Session, SessionEvent, SessionStore, SessionSummary};
use chrono::{DateTime, Utc};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug)]
pub(crate) struct Answer {
    pub turn_id: String,
    pub assistant_id: String,
    pub model_id: Option<String>,
    pub at: DateTime<Utc>,
}

#[derive(Clone, Debug)]
pub(crate) struct Receipt {
    pub answer: Arc<Answer>,
    pub updated_at: DateTime<Utc>,
    pub provided: bool,
    pub searched: bool,
    pub cited: bool,
    pub via_results: Vec<crate::project_memory::ResultSource>,
}

#[derive(Default)]
pub(super) struct ReceiptIndex(HashMap<String, Vec<Receipt>>);

impl ReceiptIndex {
    pub(super) fn read(chat: &Session, only: Option<&str>) -> Self {
        let mut index = Self::default();
        let mut turn = None;
        for (pos, event) in chat.events.iter().enumerate() {
            match event {
                SessionEvent::TurnStart { id, model_id, .. } => turn = Some((id, model_id)),
                SessionEvent::TurnEnd { .. } => turn = None,
                SessionEvent::MemoryTrace {
                    assistant_id,
                    turn_id,
                    references,
                    ..
                } => {
                    // Match the exact pair used by the transcript renderer.
                    // Compaction can remove a turn header, but never invent one.
                    let Some(SessionEvent::AssistantMessage { id, text, at, .. }) =
                        pos.checked_sub(1).and_then(|i| chat.events.get(i))
                    else {
                        continue;
                    };
                    if id != assistant_id
                        || text.trim().is_empty()
                        || turn.is_some_and(|(id, _)| id != turn_id)
                        || assistant_id.is_empty()
                        || turn_id.is_empty()
                    {
                        continue;
                    }
                    let mut answer = None;
                    for r in references
                        .iter()
                        .filter(|r| only.is_none_or(|key| key == r.id))
                    {
                        let owner = answer.get_or_insert_with(|| {
                            Arc::new(Answer {
                                turn_id: turn_id.clone(),
                                assistant_id: assistant_id.clone(),
                                model_id: turn.and_then(|(_, model)| model.clone()),
                                at: *at,
                            })
                        });
                        let hits = match index.0.get_mut(&r.id) {
                            Some(hits) => hits,
                            None => index.0.entry(r.id.clone()).or_default(),
                        };
                        hits.push(Receipt {
                            answer: owner.clone(),
                            updated_at: r.updated_at,
                            provided: r.provided,
                            searched: r.searched,
                            cited: r.cited,
                            via_results: r.via_results.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        index
    }
}

pub(crate) struct ReceiptSnapshot {
    pub summary: SessionSummary,
    pub hits: Vec<Receipt>,
    pub live_model: Option<(String, String)>,
}

impl SessionStore {
    pub(crate) fn note_receipts(&self, id: &str, note: &str) -> anyhow::Result<ReceiptSnapshot> {
        if let Some(chat) = self.get(id) {
            let chat = chat.read();
            let live_model = chat.events.iter().rev().find_map(|event| match event {
                SessionEvent::TurnStart {
                    id,
                    model_id: Some(model),
                    ..
                } => Some((id.clone(), model.clone())),
                _ => None,
            });
            return Ok(ReceiptSnapshot {
                summary: SessionSummary::from_chat(&chat, || None),
                hits: ReceiptIndex::read(&chat, Some(note))
                    .0
                    .remove(note)
                    .unwrap_or_default(),
                live_model,
            });
        }
        // Never populate the live transcript store for a read-only lookup.
        let saved = self.saved_summary(id)?;
        Ok(ReceiptSnapshot {
            summary: saved.row.clone(),
            hits: saved.receipts.0.get(note).cloned().unwrap_or_default(),
            live_model: None,
        })
    }
}
