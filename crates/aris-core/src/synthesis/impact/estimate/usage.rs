//! Historical worker usage for verified delivery turns. Prefer the complete
//! transcript and fall back to one workspace-scoped pass over the event log.
use crate::model_usage::{visit_receipts, Transport};
use crate::{Runtime, Session, SessionEvent};
use aris_llm::ModelUsage;
use std::collections::{HashMap, HashSet};

type Target = (String, String);

#[derive(Default, Debug)]
pub(super) struct Usage {
    pub calls: usize,
    pub attempts: usize,
    pub missing_attempts: bool,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub previous_model: Option<String>,
    pub models: Vec<String>,
    pub request_models: HashMap<String, String>,
    pub request_ids: Vec<String>,
    // Only populated for attempts on a backup. An empty model deliberately
    // fails matching instead of silently looking up the primary account.
    pub backup_requests: HashMap<String, String>,
}

#[derive(Default)]
pub(super) struct Counter {
    attempts: HashMap<String, HashSet<u32>>,
    usage: Usage,
}

impl Counter {
    pub(super) fn request_count(&self) -> usize {
        self.usage.request_ids.len()
    }

    pub(super) fn finish(mut self) -> Usage {
        // HTTP attempts are one-based and contiguous within a logical call.
        // A retained backup receipt alone cannot establish the primary's cost.
        self.usage.missing_attempts = self.attempts.iter().any(|(call, seen)| {
            call.is_empty()
                || seen.contains(&0)
                || seen.iter().max().copied().unwrap_or(0) as usize != seen.len()
        });
        if self.usage.missing_attempts {
            self.usage.input_tokens = None;
            self.usage.output_tokens = None;
            self.usage.cache_read_tokens = None;
            self.usage.cache_write_tokens = None;
        }
        self.usage
    }

    /// True for the first copy of a physical attempt, even when unmetered.
    pub(super) fn add(&mut self, transport: &Transport, usage: &ModelUsage) -> bool {
        if !self
            .attempts
            .entry(transport.call_id.clone())
            .or_default()
            .insert(transport.attempt)
        {
            return false;
        }
        let total = &mut self.usage;
        let read = usage
            .cache_read_tokens
            .filter(|&n| usage.input_tokens.is_none_or(|input| n <= input));
        // Even a failed attempt may have consumed tokens. Missing counters on
        // any one attempt make that field unknown for the turn.
        for (sum, value) in [
            (&mut total.input_tokens, usage.input_tokens),
            (&mut total.output_tokens, usage.output_tokens),
            (&mut total.cache_read_tokens, read),
            (&mut total.cache_write_tokens, usage.cache_write_tokens),
        ] {
            *sum = if total.attempts == 0 {
                value
            } else {
                sum.and_then(|n| n.checked_add(value?))
            };
        }
        total.calls = self.attempts.len();
        total.attempts += 1;
        total.previous_model = usage
            .requested_model
            .as_ref()
            .filter(|s| !s.is_empty())
            .or(transport.assigned_model.as_ref())
            .cloned();
        if let Some(model) = &total.previous_model {
            if !total.models.contains(model) {
                total.models.push(model.clone());
            }
        }
        if let Some(id) = transport.kei_request_id.as_ref().filter(|id| {
            transport.kei_gateway && !id.is_empty() && id.bytes().all(|b| b.is_ascii_graphic())
        }) {
            total.request_ids.push(id.clone());
            if let Some(model) = &total.previous_model {
                total.request_models.insert(id.clone(), model.clone());
            }
            if transport.route == aris_llm::AttemptRoute::Fallback
                || (transport.route == aris_llm::AttemptRoute::ProtocolRetry
                    && usage.requested_model != transport.assigned_model)
            {
                total.backup_requests.insert(
                    id.clone(),
                    usage.requested_model.clone().unwrap_or_default(),
                );
            }
        }
        true
    }
}

fn complete_turns(chat: &Session, targets: &HashSet<&str>, found: &mut HashMap<Target, Usage>) {
    // Compaction can leave an apparent tail of receipts and a TurnEnd.
    // Require both boundaries before treating the transcript as authoritative.
    let mut active = None;
    for event in &chat.events {
        match event {
            SessionEvent::TurnStart { id, .. } => {
                active = targets
                    .contains(id.as_str())
                    .then(|| (id, Counter::default()));
            }
            SessionEvent::ModelReceipt {
                turn_id, receipt, ..
            } if receipt.stage == "worker" => {
                if let Some((id, counter)) = &mut active {
                    if *id == turn_id {
                        counter.add(&receipt.transport, &receipt.usage);
                    }
                }
            }
            SessionEvent::TurnEnd { id, .. } => {
                if let Some((start, counter)) = active.take() {
                    if start == id && counter.usage.attempts > 0 {
                        found.insert((chat.id.clone(), id.clone()), counter.finish());
                    }
                }
            }
            _ => {}
        }
    }
}

/// A missing target means no attributable history. The flag distinguishes
/// a failed history scan from a successful scan with no matching receipts.
pub(super) fn collect(runtime: &Runtime, targets: &[Target]) -> (HashMap<Target, Usage>, bool) {
    let mut sessions: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (sid, turn) in targets {
        sessions.entry(sid).or_default().insert(turn);
    }
    let mut found = HashMap::new();
    for (sid, turns) in sessions {
        if let Some(chat) = runtime.sessions.get(sid) {
            complete_turns(&chat.read(), &turns, &mut found);
        } else if !sid.is_empty() && !sid.contains(['/', '\\', ':']) && !sid.contains("..") {
            if let Ok(Some(chat)) = runtime.sessions.durable_snapshot(sid) {
                if chat.id == sid {
                    complete_turns(&chat, &turns, &mut found);
                }
            }
        }
    }
    let mut pending: HashMap<_, _> = targets
        .iter()
        .filter(|target| !found.contains_key(*target))
        .map(|target| (target.clone(), Counter::default()))
        .collect();
    if pending.is_empty() {
        return (found, false);
    }
    let scan = visit_receipts(
        &runtime.outer_home,
        &runtime.workspace_root,
        None,
        true,
        |row| {
            let payload = row.payload;
            if payload.stage.as_deref() != Some("worker") {
                return;
            }
            if let (Some(sid), Some(turn), Some(transport)) =
                (payload.session_id, row.turn_id, payload.transport)
            {
                if let Some(counter) = pending.get_mut(&(sid, turn)) {
                    counter.add(&transport, &payload.usage);
                }
            }
        },
    );
    // A malformed record may cut off a run midway. Do not expose partial
    // totals from that pass, even for targets with a matching receipt.
    if scan.is_ok() {
        for (target, counter) in pending {
            if counter.usage.attempts > 0 {
                found.insert(target, counter.finish());
            }
        }
    }
    (found, scan.is_err())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::RuntimeFixture;
    use aris_llm::{AttemptReceipt, AttemptRoute, AttemptStatus};
    use chrono::Utc;
    use std::io::Write;

    fn start(turn: &str) -> SessionEvent {
        SessionEvent::TurnStart {
            id: turn.into(),
            at: Utc::now(),
            model_id: None,
            profile_id: None,
            family: None,
        }
    }

    fn end(turn: &str) -> SessionEvent {
        SessionEvent::TurnEnd {
            id: turn.into(),
            at: Utc::now(),
        }
    }

    fn attempt(n: u32) -> AttemptReceipt {
        AttemptReceipt {
            usage: serde_json::from_value(serde_json::json!({
                "protocol": "responses", "model": "upstream",
                "requested_model": "requested", "reported_model": "upstream",
                "request_id": format!("kei-{n}"),
                "input_tokens": 80, "output_tokens": 10, "cache_read_tokens": 0
            }))
            .unwrap(),
            elapsed_ms: 1,
            status: AttemptStatus::Success,
            http_status: Some(200),
            route: if n == 1 {
                AttemptRoute::Primary
            } else {
                AttemptRoute::Fallback
            },
            attempt: n,
            metered: true,
            kei_gateway: true,
            kei_request_id: Some(format!("kei-{n}")),
            skipped_routes: Vec::new(),
        }
    }

    #[test]
    fn completed_turn_counts_unique_worker_attempts_and_keeps_zero_distinct_from_missing() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let rt = &fixture.runtime;
        let session = rt.sessions.create();
        let sid = session.read().id.clone();
        session.write().append(start("old"));
        rt.model_call("worker", None, Some(&sid), Some("old"))(attempt(1));
        session.write().append(end("old"));
        session.write().append(start("t"));
        let emit = rt.model_call("worker", Some("assigned"), Some(&sid), Some("t"));
        let mut failed = attempt(1);
        failed.status = AttemptStatus::Failed;
        failed.usage.output_tokens = None;
        emit(failed.clone());
        emit(failed);
        emit(attempt(2));
        let mut external = attempt(1);
        external.kei_gateway = false;
        rt.model_call("worker", Some("assigned"), Some(&sid), Some("t"))(external);
        rt.model_call("reviewer", None, Some(&sid), Some("t"))(attempt(1));
        session.write().append(end("t"));
        let target = (sid, "t".to_owned());
        let (rows, incomplete) = collect(rt, &[target.clone(), target.clone()]);
        assert!(!incomplete);
        assert_eq!(rows.len(), 1);
        let usage = &rows[&target];
        assert_eq!((usage.calls, usage.attempts), (2, 3));
        assert_eq!(usage.input_tokens, Some(240));
        assert_eq!(usage.output_tokens, None);
        assert_eq!(usage.cache_read_tokens, Some(0));
        assert_eq!(usage.cache_write_tokens, None);
        assert_eq!(usage.previous_model.as_deref(), Some("requested"));
        assert_eq!(usage.request_ids, ["kei-1", "kei-2"]);
        assert_eq!(
            usage.backup_requests,
            HashMap::from([("kei-2".into(), "requested".into())])
        );
    }

    #[test]
    fn compacted_tail_is_replaced_by_worker_history_for_the_exact_session_and_turn() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let rt = &fixture.runtime;
        let session = rt.sessions.create();
        let sid = session.read().id.clone();
        session.write().append(start("t"));
        for _ in 0..8 {
            rt.model_call("worker", None, Some(&sid), Some("t"))(attempt(1));
        }
        session.write().append(end("t"));
        session.write().compact(8);
        rt.model_call("worker", None, Some(&sid), Some("other"))(attempt(1));
        rt.model_call("reviewer", None, Some(&sid), Some("t"))(attempt(1));
        let emit = rt.model_call("worker", None, Some("other"), Some("t"));
        let mut unmetered = attempt(1);
        unmetered.status = AttemptStatus::Timeout;
        unmetered.metered = false;
        unmetered.usage.input_tokens = None;
        unmetered.usage.output_tokens = None;
        unmetered.usage.cache_read_tokens = None;
        unmetered.kei_request_id = None;
        emit(unmetered);
        emit(attempt(2));
        emit(attempt(2));
        let compacted = (sid, "t".into());
        let other = ("other".into(), "t".into());
        let (rows, incomplete) = collect(
            rt,
            &[
                compacted.clone(),
                other.clone(),
                ("missing".into(), "t".into()),
            ],
        );
        assert!(!incomplete);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[&compacted].calls, 8);
        assert_eq!(rows[&compacted].input_tokens, Some(640));
        assert_eq!((rows[&other].calls, rows[&other].attempts), (1, 2));
        assert_eq!(rows[&other].input_tokens, None);
        assert_eq!(rows[&other].request_ids, ["kei-2"]);
    }

    #[test]
    fn damaged_log_never_turns_partial_history_into_a_complete_estimate() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let rt = &fixture.runtime;
        let session = rt.sessions.create();
        let sid = session.read().id.clone();
        session.write().append(start("t"));
        rt.model_call("worker", None, Some(&sid), Some("t"))(attempt(1));
        session.write().append(end("t"));
        rt.model_call("worker", None, Some("other"), Some("t"))(attempt(1));
        std::fs::OpenOptions::new()
            .append(true)
            .open(rt.outer_home.join("events/events.jsonl"))
            .unwrap()
            .write_all(b"malformed\n")
            .unwrap();
        let target = (sid, "t".into());
        assert!(!collect(rt, std::slice::from_ref(&target)).1);
        let (rows, incomplete) = collect(rt, &[target.clone(), ("other".into(), "t".into())]);
        assert!(incomplete);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[&target].calls, 1);
    }
}
