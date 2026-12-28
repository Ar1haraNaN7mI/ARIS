//! One turn's private receipt queue. A search and a verdict can occur in the
//! same tool batch. Only grant a read after the draft reaches the next prompt.
use super::{project_memory, Runtime};
use crate::{Session, SessionEvent};
use aris_llm::{ChatMessage, ContentPart, Role};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};

enum Pending {
    Search(Value),
    Page(String),
}

#[derive(Default)]
pub(crate) struct Reads {
    pending: Vec<(String, Pending)>,
    pages: HashMap<String, Pages>,
}

struct Pages {
    proof: Value,
    hash: String,
    count: usize,
    parts: BTreeMap<usize, String>,
}

impl Pages {
    fn receive(&mut self, body: &str) -> bool {
        // Use actual read_file output, not requested offsets or an editable
        // page's own claims. Repeated and out-of-order pages are harmless.
        for line in body.lines() {
            let Some((_, json)) = line.split_once('|') else {
                continue;
            };
            let Ok(row) = serde_json::from_str::<Value>(json) else {
                continue;
            };
            let (Some(n), Some(text)) = (row["part"].as_u64(), row["text"].as_str()) else {
                continue;
            };
            if (1..=self.count as u64).contains(&n) {
                self.parts.insert(n as usize, text.into());
            }
        }
        if self.parts.len() != self.count {
            return false;
        }
        let mut digest = Sha256::new();
        for part in self.parts.values() {
            digest.update(part.as_bytes());
        }
        format!("{:x}", digest.finalize()) == self.hash
    }
}

impl Reads {
    pub(crate) fn search(&mut self, receipt: &str, proof: Value) {
        self.pending.push((receipt.into(), Pending::Search(proof)));
    }

    pub(crate) fn page(&mut self, rt: &Runtime, receipt: &str, args: &Value) {
        if self.pages.is_empty() {
            return;
        }
        let Some(path) = args["path"].as_str() else {
            return;
        };
        let path = std::path::Path::new(path);
        let path = path
            .strip_prefix(&rt.workspace_root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let path = path.trim_start_matches("./");
        if self.pages.contains_key(path) {
            self.pending
                .push((receipt.into(), Pending::Page(path.into())));
        }
    }

    pub(crate) fn prepare(
        &mut self,
        rt: &Runtime,
        session: &str,
        messages: &[ChatMessage],
    ) -> Vec<Value> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let Ok(chat) = rt.sessions.get_or_load(session) else {
            return Vec::new();
        };
        let session = chat.read();
        self.projected(&session, messages)
    }

    // Native event IDs identify the exact tool execution. Provider call IDs
    // may repeat, so also compare the full content or its immutable digest.
    fn projected(&mut self, chat: &Session, messages: &[ChatMessage]) -> Vec<Value> {
        let mut ready = Vec::new();
        for (receipt, kind) in self.pending.drain(..) {
            let Some(SessionEvent::ToolResult {
                name,
                call_id,
                content,
                ok: true,
                ..
            }) = chat
                .events
                .iter()
                .rev()
                .find(|e| matches!(e, SessionEvent::ToolResult { id, .. } if id == &receipt))
            else {
                continue;
            };
            let Some(body) = messages.iter().rev().find_map(|m| match &m.content {
                Some(ContentPart::Text(body))
                    if m.role == Role::Tool && m.tool_call_id.as_ref() == Some(call_id) =>
                {
                    Some(body)
                }
                _ => None,
            }) else {
                continue;
            };
            match kind {
                Pending::Search(proof)
                    if name == project_memory::SEARCH && proof["bytes"] == content.len() =>
                {
                    if content == body {
                        ready.push(proof);
                        continue;
                    }
                    // A long tool result is a reference and opening excerpt.
                    // Reading all of the referenced pages is equivalent.
                    let Some(reference) = body
                        .lines()
                        .nth(1)
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    else {
                        continue;
                    };
                    let (Some(path), Some(count)) = (
                        reference["content_path"].as_str(),
                        reference["part_count"].as_u64(),
                    ) else {
                        continue;
                    };
                    let hash = format!("{:x}", Sha256::digest(content.as_bytes()));
                    if reference["sha256"] == hash && count > 0 && count <= content.len() as u64 {
                        self.pages.entry(path.into()).or_insert_with(|| Pages {
                            proof,
                            hash,
                            count: count as usize,
                            parts: BTreeMap::new(),
                        });
                    }
                }
                Pending::Page(path) if name == "read_file" && content == body => {
                    if self
                        .pages
                        .get_mut(&path)
                        .is_some_and(|pages| pages.receive(body))
                    {
                        if let Some(page) = self.pages.remove(&path) {
                            ready.push(page.proof);
                        }
                    }
                }
                _ => {}
            }
        }
        ready
    }
}
