//! The index lives exactly as long as its cold session summary. It contains
//! no prompts, note bodies or generated text. Live sessions are read directly.
use super::{Session, SessionEvent, SessionStore, SessionSummary};
use crate::project_memory::{ChangeKind, UpdateStage};
use aris_llm::AttemptStatus;
use chrono::{DateTime, Utc};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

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

/// A change can reach a request even if no public answer follows. Keep
/// those pointers separate from the evidence of an actual search/citation.
pub(crate) struct Update {
    pub event_id: String,
    pub turn_id: String,
    pub at: DateTime<Utc>,
    pub stage: UpdateStage,
    pub call: Option<(String, &'static str)>,
}

pub(crate) struct UpdateHit {
    pub event: Arc<Update>,
    pub previous: DateTime<Utc>,
    pub current: DateTime<Utc>,
}

#[derive(Default)]
pub(super) struct ReceiptIndex {
    answers: HashMap<String, Vec<Receipt>>,
    updates: HashMap<String, Vec<UpdateHit>>,
}

impl ReceiptIndex {
    pub(super) fn read(chat: &Session, only: Option<&str>) -> Self {
        let mut index = Self::default();
        let mut turn = None;
        let mut ended = false;
        let mut first_update = 0;
        let mut updates: Vec<usize> = Vec::new();
        for (pos, event) in chat.events.iter().enumerate() {
            match event {
                SessionEvent::TurnStart { id, model_id, .. } => {
                    first_update = updates.len();
                    turn = Some((id, model_id));
                }
                SessionEvent::TurnEnd { id, .. } => {
                    // A compacted prefix may retain only the closing boundary.
                    if turn.is_some_and(|(start, _)| start != id) {
                        updates.truncate(first_update);
                    } else if turn.is_none() && !ended {
                        updates.retain(|&i| {
                            matches!(&chat.events[i],
                            SessionEvent::MemoryUpdate { turn_id, .. } if turn_id == id)
                        });
                    }
                    ended = true;
                    turn = None;
                }
                SessionEvent::MemoryUpdate {
                    id,
                    turn_id,
                    changes,
                    ..
                } if !id.trim().is_empty()
                    && !turn_id.trim().is_empty()
                    && turn.map_or(!ended, |(id, _)| id == turn_id)
                    && changes.iter().any(|c| {
                        c.kind == ChangeKind::Updated && only.is_none_or(|key| key == c.previous.id)
                    }) =>
                {
                    updates.push(pos);
                }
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
                        let hits = match index.answers.get_mut(&r.id) {
                            Some(hits) => hits,
                            None => index.answers.entry(r.id.clone()).or_default(),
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
        if !updates.is_empty() {
            index.read_updates(chat, updates, only);
        }
        index
    }

    // Only transcripts with candidate updates need the temporary transport
    // lookup. Never cache the attempts, model output or gateway identifiers.
    fn read_updates(&mut self, chat: &Session, updates: Vec<usize>, only: Option<&str>) {
        let mut calls: HashMap<&str, Vec<usize>> = HashMap::new();
        for &i in &updates {
            if let SessionEvent::MemoryUpdate {
                model_call_id: Some(id),
                ..
            } = &chat.events[i]
            {
                calls.entry(id).or_default();
            }
        }
        let mut seen = HashSet::new();
        let mut duplicate = HashSet::new();
        let mut linked = HashSet::new();
        for (i, event) in chat.events.iter().enumerate() {
            if !seen.insert(event.id()) {
                duplicate.insert(event.id());
            }
            match event {
                SessionEvent::ModelReceipt { receipt, .. } => {
                    if let Some(indices) = calls.get_mut(receipt.transport.call_id.as_str()) {
                        indices.push(i);
                    }
                }
                SessionEvent::MemoryUpdate {
                    model_call_id: Some(id),
                    ..
                } => {
                    if !linked.insert(id) {
                        calls.remove(id.as_str());
                    }
                }
                _ => {}
            }
        }
        for pos in updates {
            let SessionEvent::MemoryUpdate {
                id,
                turn_id,
                at,
                stage,
                changes,
                model_call_id,
            } = &chat.events[pos]
            else {
                continue;
            };
            if duplicate.contains(id.as_str()) {
                continue;
            }
            let call = model_call_id.as_deref().and_then(|key| {
                if *stage != UpdateStage::Refreshed || key.trim().is_empty() {
                    return None;
                }
                let positions = calls.get(key)?;
                let role = confirmed_role(chat, positions, pos, turn_id, &duplicate)?;
                Some((key.to_owned(), role))
            });
            let event = Arc::new(Update {
                event_id: id.clone(),
                turn_id: turn_id.clone(),
                at: *at,
                stage: *stage,
                call,
            });
            for change in changes {
                let Some(current) = &change.current else {
                    continue;
                };
                let old = &change.previous;
                if change.kind != ChangeKind::Updated
                    || old.id != current.id
                    || old.updated_at >= current.updated_at
                    || only.is_some_and(|key| key != old.id)
                {
                    continue;
                }
                self.updates
                    .entry(current.id.clone())
                    .or_default()
                    .push(UpdateHit {
                        previous: old.updated_at,
                        current: current.updated_at,
                        event: event.clone(),
                    });
            }
        }
    }
}

// Mirror web/src/memoryDelivery.ts. A missing retry after compaction or an
// ambiguous call leaves the notice usable, but without an exact request.
fn confirmed_role(
    chat: &Session,
    positions: &[usize],
    pos: usize,
    turn: &str,
    duplicates: &HashSet<&str>,
) -> Option<&'static str> {
    if *positions.last()? >= pos
        || chat.events[positions[0]..pos].iter().any(|event| {
            matches!(
                event,
                SessionEvent::TurnStart { .. } | SessionEvent::TurnEnd { .. }
            )
        })
    {
        return None;
    }
    let mut role = None;
    for (i, &p) in positions.iter().enumerate() {
        let SessionEvent::ModelReceipt {
            id,
            turn_id,
            receipt,
            ..
        } = &chat.events[p]
        else {
            return None;
        };
        let stage = match receipt.stage.as_str() {
            "admin" => "admin",
            "chat" => "chat",
            "worker" => "worker",
            _ => return None,
        };
        let status = receipt.transport.status;
        let valid = if i + 1 == positions.len() {
            status == AttemptStatus::Success
        } else {
            matches!(
                status,
                AttemptStatus::Failed | AttemptStatus::Timeout | AttemptStatus::Truncated
            )
        };
        if !valid
            || id.trim().is_empty()
            || duplicates.contains(id.as_str())
            || turn_id != turn
            || receipt.transport.attempt as usize != i + 1
            || role.is_some_and(|old| old != stage)
        {
            return None;
        }
        role = Some(stage);
    }
    role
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
    fn index(&self) -> &ReceiptIndex {
        match &self.hits {
            Hits::Live(index) => index,
            Hits::Cold(saved) => &saved.receipts,
        }
    }

    pub(crate) fn visit(&self, mut visit: impl FnMut(&str, &[Receipt])) {
        let hits = &self.index().answers;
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

    pub(crate) fn visit_updates(&self, mut visit: impl FnMut(&str, &[UpdateHit])) {
        let updates = &self.index().updates;
        if let Some(id) = self.only {
            if let Some(rows) = updates.get(id) {
                visit(id, rows);
            }
        } else {
            for (id, rows) in updates {
                visit(id, rows);
            }
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        let hits = self.index();
        self.only.map_or_else(
            || hits.answers.is_empty() && hits.updates.is_empty(),
            |id| !hits.answers.contains_key(id) && !hits.updates.contains_key(id),
        )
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
            anyhow::ensure!(chat.id == id, "session id does not match lookup: {id}");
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
