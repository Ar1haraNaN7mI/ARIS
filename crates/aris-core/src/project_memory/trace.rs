//! Per-answer provenance. A receipt records what the runtime made available
//! and explicit citations in published text. It does not claim model attention.
use crate::{Session, SessionEvent};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

pub(super) mod updates;

#[derive(Clone, Debug, Deserialize, Serialize, Hash, PartialEq, Eq)]
pub struct ReferenceKey {
    pub id: String,
    pub updated_at: DateTime<Utc>,
}

/// The verified publication that reached this turn. Only keep its catalog
/// metadata, never the historical answer, files, note text or title.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResultSource {
    pub result_id: String,
    pub team_id: String,
    pub team_name: String,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub turn_id: String,
    pub saved_at: String,
    pub files: Vec<String>,
    #[serde(default)]
    pub relation: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryReference {
    pub id: String,
    pub updated_at: DateTime<Utc>,
    pub provided: bool,
    pub searched: bool,
    pub cited: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_confirmation: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via_results: Vec<ResultSource>,
}

// Retain titles only in the active turn. Never persist another copy of the
// title or note in a trace, even when the user later purges all revisions.
#[derive(Default)]
pub struct MemoryTrace {
    items: Vec<(String, MemoryReference)>,
    positions: HashMap<ReferenceKey, usize>,
    live: Option<super::live::Registration>,
    watched: updates::Watched,
}

#[derive(Deserialize)]
struct Row {
    id: String,
    title: String,
    updated_at: DateTime<Utc>,
    #[serde(default)]
    needs_confirmation: Vec<super::Kind>,
}

impl MemoryTrace {
    /// Call immediately before the first model request. Continuations and
    /// retries reuse this trace, including any subsequent successful searches.
    pub fn track_turn(&mut self, store: &super::ProjectMemory, session_id: &str, turn_id: &str) {
        if self.live.is_none() {
            self.live = Some(store.live.register(session_id, turn_id, self.metadata()));
        }
    }

    fn metadata(&self) -> Vec<MemoryReference> {
        self.items.iter().map(|(_, item)| item.clone()).collect()
    }

    pub fn from_context(context: &Value) -> Self {
        let mut trace = Self::default();
        if let Some(items) = context["entries"].as_array() {
            for item in items {
                // Borrow the already constructed JSON so note bodies aren't cloned.
                if let Ok(row) = Row::deserialize(item) {
                    trace.observe(row, false);
                }
            }
        }
        trace
    }

    // Called only for a successful native project_memory_search tool result.
    // Parse metadata directly, skipping the (potentially large) content field.
    pub(crate) fn record_search(&mut self, output: &str) {
        #[derive(Deserialize)]
        struct Response {
            entries: Vec<Row>,
        }
        if let Ok(result) = serde_json::from_str::<Response>(output) {
            if result.entries.is_empty() {
                return;
            }
            for row in result.entries {
                self.observe(row, true);
            }
            if let Some(live) = &self.live {
                live.refresh(self.metadata());
            }
        }
    }

    fn position(&mut self, key: ReferenceKey) -> usize {
        *self.positions.entry(key.clone()).or_insert_with(|| {
            self.items.push((
                String::new(),
                MemoryReference {
                    id: key.id,
                    updated_at: key.updated_at,
                    provided: false,
                    searched: false,
                    cited: false,
                    needs_confirmation: false,
                    via_results: vec![],
                },
            ));
            self.items.len() - 1
        })
    }

    // A successful publication read proves access to a prior result, not
    // direct access to the note. No title means no citation can be inferred.
    pub(crate) fn record_result(
        &mut self,
        source: ResultSource,
        keys: Vec<(ReferenceKey, String)>,
    ) {
        let mut changed = false;
        for (key, relation) in keys {
            if !matches!(relation.as_str(), "cited" | "searched" | "result") {
                continue;
            }
            self.watched.observe_result(&key);
            let index = self.position(key);
            let via = &mut self.items[index].1.via_results;
            if !via.iter().any(|r| r.result_id == source.result_id) {
                via.push(ResultSource {
                    relation,
                    ..source.clone()
                });
                changed = true;
            }
        }
        if let Some(live) = self.live.as_ref().filter(|_| changed) {
            live.refresh(self.metadata());
        }
    }

    fn observe(&mut self, row: Row, searched: bool) {
        self.watched.observe(&row);
        let index = self.position(ReferenceKey {
            id: row.id,
            updated_at: row.updated_at,
        });
        self.items[index].0 = row.title;
        let item = &mut self.items[index].1;
        item.provided |= !searched;
        item.searched |= searched;
        item.needs_confirmation |= !row.needs_confirmation.is_empty();
    }

    pub fn append_to(
        &self,
        session: &mut Session,
        turn_id: &str,
        assistant_id: &str,
        answer: &str,
    ) {
        if self.items.is_empty() || answer.trim().is_empty() {
            return;
        }
        if !matches!(session.events.last(),
            Some(SessionEvent::AssistantMessage { id, text, .. }) if id == assistant_id && text == answer)
        {
            return;
        }
        let mut titles = citation_titles(answer);
        // Two different versions with the same title can be seen in a single
        // turn. A title-only citation cannot tell which version was used.
        let mut unique = HashSet::new();
        if !titles.is_empty() {
            for (title, _) in &self.items {
                if !unique.insert(title.as_str()) {
                    titles.remove(title.as_str());
                }
            }
        }
        let references = self
            .items
            .iter()
            .map(|(title, item)| MemoryReference {
                cited: !title.is_empty() && titles.contains(title.as_str()),
                ..item.clone()
            })
            .collect();
        session.append(SessionEvent::MemoryTrace {
            id: Uuid::new_v4().to_string(),
            turn_id: turn_id.into(),
            assistant_id: assistant_id.into(),
            at: Utc::now(),
            references,
        });
    }

    /// Capture only the trace actually attached to this answer. The trace is
    /// already unique by (id, version), even across repeated search receipts.
    /// A caller may discard these keys if the answer needs repair or fails.
    pub fn append_answer_to(
        &self,
        session: &mut Session,
        turn_id: &str,
        assistant_id: &str,
        answer: &str,
    ) -> Vec<ReferenceKey> {
        let cursor = session.events.len();
        self.append_to(session, turn_id, assistant_id, answer);
        let Some(SessionEvent::MemoryTrace { references, .. }) = session.events.get(cursor) else {
            return Vec::new();
        };
        references
            .iter()
            .filter(|item| (item.searched || item.cited) && !item.needs_confirmation)
            .map(|item| ReferenceKey {
                id: item.id.clone(),
                updated_at: item.updated_at,
            })
            .collect()
    }

    /// Run once after a successful publication, outside the session lock and
    /// model loop. A failed activity write must not change the task outcome.
    pub async fn record_turn_use(
        runtime: &std::sync::Arc<crate::Runtime>,
        keys: Vec<ReferenceKey>,
    ) {
        if keys.is_empty() || runtime.memory_access() != (true, true) {
            return;
        }
        let runtime = runtime.clone();
        let at = Utc::now();
        let result = tokio::task::spawn_blocking(move || {
            if runtime.memory_access() != (true, true) {
                return Ok(());
            }
            runtime.project_memory.record_recall_use(&keys, at)
        })
        .await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!(%error, "could not record project memory use"),
            Err(error) => tracing::warn!(%error, "project memory activity worker failed"),
        }
    }
}

/// Only recognize a deliberate label in prose. Exclude quoted examples,
/// code spans and fenced snippets. No fuzzy matching of words in answers.
fn citation_titles(text: &str) -> HashSet<&str> {
    let mut titles = HashSet::new();
    if !text.contains("【记忆：") {
        return titles;
    }
    let mut fence = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some((mark, width)) = fence {
            let n = trimmed.bytes().take_while(|&b| b == mark).count();
            if n >= width && trimmed[n..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with('>') || line.starts_with("    ") || line.starts_with('\t') {
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let mark = trimmed.as_bytes()[0];
            fence = Some((mark, trimmed.bytes().take_while(|&b| b == mark).count()));
            continue;
        }
        let mut rest = trimmed;
        let mut inline = 0;
        while !rest.is_empty() {
            let Some(start) = rest.find(['`', '【', '\\']) else {
                break;
            };
            rest = &rest[start..];
            if let Some(escaped) = rest.strip_prefix('\\') {
                rest = escaped
                    .chars()
                    .next()
                    .map_or("", |c| &escaped[c.len_utf8()..]);
            } else if rest.starts_with('`') {
                let n = rest.bytes().take_while(|&b| b == b'`').count();
                if inline == 0 {
                    inline = n;
                } else if inline == n {
                    inline = 0;
                }
                rest = &rest[n..];
            } else if inline == 0 && rest.starts_with("【记忆：") {
                let suffix = &rest["【记忆：".len()..];
                let Some((title, after)) = suffix.split_once('】') else {
                    break;
                };
                titles.insert(title);
                rest = after;
            } else {
                rest = &rest['【'.len_utf8()..];
            }
        }
    }
    titles
}

#[cfg(test)]
mod tests;
