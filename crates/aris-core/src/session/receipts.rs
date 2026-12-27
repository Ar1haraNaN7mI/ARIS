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

enum Hits {
    Live(ReceiptIndex),
    Cold(Arc<super::CachedSummary>),
}

pub(crate) struct ReceiptSnapshot<'a> {
    pub summary: SessionSummary,
    pub live_model: Option<(String, String)>,
    hits: Hits,
    only: Option<&'a str>,
}

impl ReceiptSnapshot<'_> {
    // Keep the cold index borrowed until after the workspace check. Do not
    // clone every hit of every other project just to inspect the summary.
    fn index(&self) -> &HashMap<String, Vec<Receipt>> {
        match &self.hits {
            Hits::Live(index) => &index.0,
            Hits::Cold(saved) => &saved.receipts.0,
        }
    }

    pub(crate) fn visit(&self, mut visit: impl FnMut(&str, &[Receipt])) {
        let hits = self.index();
        if let Some(id) = self.only {
            if let Some(rows) = hits.get(id) {
                visit(id, rows);
            }
        } else {
            for (id, rows) in hits {
                visit(id, rows);
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        let hits = self.index();
        self.only
            .map_or_else(|| hits.is_empty(), |id| !hits.contains_key(id))
    }
}

impl SessionStore {
    pub(crate) fn note_receipts<'a>(
        &self,
        id: &str,
        only: Option<&'a str>,
        accepts: impl FnOnce(Option<&str>) -> bool,
    ) -> anyhow::Result<Option<ReceiptSnapshot<'a>>> {
        if let Some(chat) = self.get(id) {
            let chat = chat.read();
            // Project windows share live transcripts. Apply scope to the same
            // snapshot before indexing any of its events or result metadata.
            if !accepts(chat.cwd.as_deref()) {
                return Ok(None);
            }
            let live_model = chat.events.iter().rev().find_map(|event| match event {
                SessionEvent::TurnStart {
                    id,
                    model_id: Some(model),
                    ..
                } => Some((id.clone(), model.clone())),
                _ => None,
            });
            return Ok(Some(ReceiptSnapshot {
                summary: SessionSummary::from_chat(&chat, || None),
                hits: Hits::Live(ReceiptIndex::read(&chat, only)),
                only,
                live_model,
            }));
        }
        // Never populate the live transcript store for a read-only lookup.
        let saved = self.saved_summary(id)?;
        Ok(accepts(saved.row.cwd.as_deref()).then(|| ReceiptSnapshot {
            summary: saved.row.clone(),
            hits: Hits::Cold(saved),
            only,
            live_model: None,
        }))
    }
}
