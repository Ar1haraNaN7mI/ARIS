//! One turn's private receipt queue. Reads and replies may be in the same
//! tool batch. Only confirm a read after it reaches a successful next request.
use super::{project_memory, Runtime};
use crate::{
    project_results,
    tunnel::sources::{self, Grant},
    Session, SessionEvent,
};
use aris_llm::{ChatMessage, ContentPart, Role};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    Draft(Value),
    Worker(Grant),
}

impl Delivery {
    fn tool(&self) -> &'static str {
        match self {
            Self::Draft(_) => project_memory::SEARCH,
            Self::Worker(Grant::Publication(_)) => project_results::NAME,
            Self::Worker(Grant::Thread(_)) => "agent_tunnel",
        }
    }

    fn scope(&self, session: &str) -> String {
        match self {
            Self::Worker(Grant::Thread(_)) => sources::page_scope(session),
            _ => project_results::page_scope(session),
        }
    }
}

enum Pending {
    Document(Delivery, usize),
    Page(String),
}

#[derive(Default)]
pub(crate) struct Reads {
    pending: Vec<(String, Pending)>,
    pages: HashMap<String, Pages>,
}

struct Pages {
    proof: Delivery,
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
    pub(crate) fn pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// A tool result can be saved even when the next request is cancelled.
    /// Only use the last transport attempt from this exact model step.
    pub(crate) fn confirmed(chat: &Session, turn: &str, step: &str) -> bool {
        let mut success = None;
        for event in chat.events.iter().rev() {
            match event {
                SessionEvent::ModelReceipt {
                    turn_id, receipt, ..
                } if success.is_none() => {
                    success = Some(
                        turn_id == turn
                            && receipt.stage == "worker"
                            && receipt.transport.status == aris_llm::AttemptStatus::Success,
                    );
                }
                SessionEvent::StepStart { id, turn_id, .. } => {
                    return id == step && turn_id == turn && success == Some(true)
                }
                SessionEvent::StepEnd { .. }
                | SessionEvent::TurnStart { .. }
                | SessionEvent::TurnEnd { .. } => return false,
                _ => {}
            }
        }
        false
    }

    pub(crate) fn search(&mut self, receipt: &str, proof: Value) {
        if let Some(bytes) = proof["bytes"].as_u64() {
            self.pending.push((
                receipt.into(),
                Pending::Document(Delivery::Draft(proof), bytes as usize),
            ));
        }
    }

    pub(crate) fn publication(&mut self, receipt: &str, args: &Value, data: &Value) {
        let (Some(id), Some(bytes)) =
            (data["source"]["result_id"].as_str(), data["bytes"].as_u64())
        else {
            return;
        };
        if !id.is_empty() && args["action"] == "read" && args["result_id"] == id {
            let proof = Delivery::Worker(Grant::Publication(id.into()));
            self.pending
                .push((receipt.into(), Pending::Document(proof, bytes as usize)));
        }
    }

    pub(crate) fn thread(&mut self, receipt: &str, args: &Value, content: &str) {
        if args["action"].as_str().map(str::trim) != Some("read_thread") {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(content) else {
            return;
        };
        let thread = &value["thread"];
        let requested = args["tunnel_id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if value["type"] != "aris.result_thread"
            || requested.is_none()
            || thread["id"].as_str() != requested
        {
            return;
        }
        if let Some(id) = thread["messages"]
            .as_array()
            .and_then(|messages| messages.last())
            .and_then(|last| last["id"].as_str())
            .filter(|id| !id.is_empty())
        {
            let proof = Delivery::Worker(Grant::Thread(id.into()));
            self.pending
                .push((receipt.into(), Pending::Document(proof, content.len())));
        }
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
    ) -> Vec<Delivery> {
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
    fn projected(&mut self, chat: &Session, messages: &[ChatMessage]) -> Vec<Delivery> {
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
                Pending::Document(proof, bytes)
                    if name == proof.tool() && bytes == content.len() =>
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
                    let scoped = project_results::is_scoped_page(
                        &proof.scope(&chat.id),
                        "read_file",
                        &serde_json::json!({"path":path}),
                    );
                    if scoped
                        && reference["sha256"] == hash
                        && count > 0
                        && count <= content.len() as u64
                    {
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
