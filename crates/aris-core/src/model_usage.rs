use crate::{EventEnvelope, EventSource, Runtime, SessionEvent};
use anyhow::{Context, Result};
use aris_llm::{AttemptReceipt, AttemptRoute, AttemptStatus, LlmProtocol, ModelUsage};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};

const EVENT_TYPE: &str = "model.usage";
const ATTEMPT_EVENT: &str = "model.attempt";

/// Frozen when ARIS issues a logical call. A retried protocol or a secondary
/// route shares the call id but has its own one-based HTTP attempt number.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Transport {
    pub call_id: String,
    pub assigned_model: Option<String>,
    pub attempt: u32,
    pub route: AttemptRoute,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_routes: Vec<aris_llm::SkippedRoute>,
    pub status: AttemptStatus,
    pub elapsed_ms: u64,
    pub http_status: Option<u16>,
    pub metered: bool,
    #[serde(default)]
    pub kei_gateway: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kei_request_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelReceipt {
    pub stage: String,
    pub usage: ModelUsage,
    #[serde(flatten)]
    pub transport: Transport,
}

/// Distinguish an outer task budget expiring from explicit cancellation.
/// Both drop the transport future, often before any response header arrives.
pub fn until_deadline(
    deadline: tokio::time::Instant,
    emit: impl Fn(AttemptReceipt),
) -> impl Fn(AttemptReceipt) {
    move |mut attempt| {
        if attempt.status == AttemptStatus::Cancelled && tokio::time::Instant::now() >= deadline {
            attempt.status = AttemptStatus::Timeout;
        }
        emit(attempt);
    }
}

impl Runtime {
    /// Bind the call to its original session handle. Lookups by current agent,
    /// elapsed time or model name can misattribute an overlapping worker's data.
    pub fn model_call<'a>(
        &'a self,
        stage: &str,
        assigned_model: Option<&str>,
        session_id: Option<&str>,
        turn_id: Option<&str>,
    ) -> impl Fn(AttemptReceipt) + Send + Sync + 'a {
        self.record_call(stage, assigned_model, session_id, turn_id, None)
            .1
    }

    /// Return the same logical call ID carried by every transport attempt.
    /// Keep it with the request, even if other calls finish in the meantime.
    pub fn model_call_with_id<'a>(
        &'a self,
        stage: &str,
        assigned_model: Option<&str>,
        session_id: &str,
        turn_id: &str,
    ) -> (String, impl Fn(AttemptReceipt) + Send + Sync + 'a) {
        self.record_call(stage, assigned_model, Some(session_id), Some(turn_id), None)
    }

    /// Background jobs have no TurnStart. Pin the selected primary profile
    /// before dispatch, even if the job shares an open chat's session ID.
    /// Neither the resolved config nor any credential is held by the callback.
    pub fn background_model_call<'a>(
        &'a self,
        stage: &str,
        config: &aris_llm::LlmConfig,
        profile_id: Option<&str>,
        session_id: Option<&str>,
    ) -> impl Fn(AttemptReceipt) + Send + Sync + 'a {
        let profile = profile_id.filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                && !id.to_ascii_lowercase().starts_with("sk-")
                && !crate::project_memory::sensitive(id)
                && !std::iter::once(config.api_key.as_str())
                    .chain(
                        config
                            .fallbacks
                            .iter()
                            .filter_map(|ep| ep.api_key.as_deref()),
                    )
                    .any(|key| !key.is_empty() && id.contains(key))
        });
        self.record_call(stage, Some(&config.model), session_id, None, profile)
            .1
    }

    fn record_call<'a>(
        &'a self,
        stage: &str,
        assigned_model: Option<&str>,
        session_id: Option<&str>,
        turn_id: Option<&str>,
        background_profile: Option<&str>,
    ) -> (String, impl Fn(AttemptReceipt) + Send + Sync + 'a) {
        let call_id = uuid::Uuid::new_v4().to_string();
        let background_profile = background_profile.map(str::to_owned);
        let target = turn_id.and_then(|_| self.sessions.get(session_id?));
        let session_id = session_id.map(str::to_owned);
        let turn_id = turn_id.map(str::to_owned);
        let stage = stage.to_owned();
        let assigned_model = assigned_model
            .filter(|m| {
                !m.is_empty()
                    && !m.contains("://")
                    && !m.chars().any(char::is_control)
                    && !crate::project_memory::sensitive(m)
            })
            .map(str::to_owned);
        let workspace = self
            .workspace_root
            .canonicalize()
            .unwrap_or_else(|_| self.workspace_root.clone());
        let id = call_id.clone();
        let record = move |attempt: AttemptReceipt| {
            let transport = Transport {
                call_id: call_id.clone(),
                assigned_model: assigned_model.clone(),
                attempt: attempt.attempt,
                route: attempt.route,
                skipped_routes: attempt.skipped_routes,
                status: attempt.status,
                elapsed_ms: attempt.elapsed_ms,
                http_status: attempt.http_status,
                metered: attempt.metered,
                kei_gateway: attempt.kei_gateway,
                kei_request_id: attempt.kei_request_id,
            };
            // One durable envelope per HTTP attempt. Rejections, cancellations
            // and protocol retries with no usage keep the old counters intact.
            let mut event = EventEnvelope::new(
                if attempt.metered {
                    EVENT_TYPE
                } else {
                    ATTEMPT_EVENT
                },
                json!({"workspace": workspace, "session_id":session_id,"stage":stage,
                    "usage":attempt.usage,"transport":transport}),
            )
            .with_source(EventSource::Model);
            event.turn_id = turn_id.clone();
            if let Some(profile) = &background_profile {
                event.payload["profile_id"] = json!(profile);
            }
            if let (Some(session), Some(turn)) = (&target, &turn_id) {
                let mut chat = session.write();
                let current = chat.events.iter().rev().find(|e| {
                    matches!(
                        e,
                        SessionEvent::TurnStart { .. } | SessionEvent::TurnEnd { .. }
                    )
                });
                if let Some(SessionEvent::TurnStart { profile_id, .. }) =
                    current.filter(|e| matches!(e, SessionEvent::TurnStart{id,..} if id == turn))
                {
                    // A later /compact can remove the TurnStart. Keep its local
                    // routing identity, never the resolved key, with the exact
                    // attempt instead of guessing from the current profile.
                    if let Some(profile) = profile_id {
                        event.payload["profile_id"] = json!(profile);
                    }
                    chat.append(SessionEvent::ModelReceipt {
                        id: event.event_id.clone(),
                        turn_id: turn.clone(),
                        at: event.occurred_at,
                        receipt: Box::new(ModelReceipt {
                            stage: stage.clone(),
                            usage: attempt.usage,
                            transport,
                        }),
                    });
                    drop(chat);
                    self.sessions.mark_dirty(session);
                }
            }
            if let Err(error) = self.record_event(event) {
                tracing::warn!(%error, "Could not persist model receipt");
            }
        };
        (id, record)
    }

    pub fn record_model_usage(&self, usage: &ModelUsage, stage: &str, session: Option<&str>) {
        let workspace = self
            .workspace_root
            .canonicalize()
            .unwrap_or_else(|_| self.workspace_root.clone());
        let event = EventEnvelope::new(
            EVENT_TYPE,
            json!({
                "workspace":workspace, "stage":stage, "session_id":session, "usage":usage
            }),
        )
        .with_source(EventSource::Model);
        if let Err(error) = self.record_event(event) {
            tracing::warn!(%error, "Could not persist model usage");
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ProviderReceipt {
    pub workspace: PathBuf,
    pub session_id: Option<String>,
    #[serde(default, skip_serializing)]
    pub(crate) profile_id: Option<String>,
    pub stage: Option<String>,
    pub usage: ModelUsage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<Transport>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct TimedReceipt {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub occurred_at: Option<String>,
    pub payload: ProviderReceipt,
}

/// Read a bounded, read-only snapshot, skipping unrelated events and an
/// unfinished final record from a concurrent writer.
pub(crate) fn visit_receipts(
    outer_home: &Path,
    workspace: &Path,
    session: Option<&str>,
    include_unmetered: bool,
    visit: impl FnMut(TimedReceipt),
) -> Result<()> {
    visit_journal(
        outer_home,
        workspace,
        session,
        include_unmetered,
        visit,
        None,
    )
}

pub(crate) fn project_receipts(
    rt: &Runtime,
    visit: impl FnMut(TimedReceipt),
) -> Result<Vec<crate::TaskRecord>> {
    crate::TaskStore::usage_tasks(&rt.events, |task| {
        visit_journal(
            &rt.outer_home,
            &rt.workspace_root,
            None,
            true,
            visit,
            Some(task),
        )
    })
}

fn visit_journal(
    outer_home: &Path,
    workspace: &Path,
    session: Option<&str>,
    include_unmetered: bool,
    mut visit: impl FnMut(TimedReceipt),
    mut task: Option<&mut dyn FnMut(EventEnvelope) -> Result<()>>,
) -> Result<()> {
    #[derive(Deserialize)]
    struct Header<'a> {
        event_type: &'a str,
    }
    let log = outer_home.join("events/events.jsonl");
    let file = match File::open(&log) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("open {}", log.display())),
    };
    let limit = file.metadata()?.len();
    let mut lines = BufReader::new(file.take(limit));
    let workspace = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_owned());
    let mut line = Vec::new();
    let mut number = 0;
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        number += 1;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let header: Header = match serde_json::from_slice(&line) {
            Ok(header) => header,
            Err(error) if !line.ends_with(b"\n") && error.is_eof() => break,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("invalid event at {}:{number}", log.display()))
            }
        };
        if let Some(consume) = &mut task {
            if header.event_type.starts_with("task.") || header.event_type == "run.finished" {
                consume(serde_json::from_slice(&line).context("无法读取任务记录")?)?;
                continue;
            }
        }
        if header.event_type != EVENT_TYPE
            && !(include_unmetered && header.event_type == ATTEMPT_EVENT)
        {
            continue;
        }
        let receipt: TimedReceipt = serde_json::from_slice(&line)
            .with_context(|| format!("invalid model usage at {}:{number}", log.display()))?;
        let row = &receipt.payload;
        if row.workspace != workspace
            || session.is_some_and(|id| row.session_id.as_deref() != Some(id))
        {
            continue;
        }
        visit(receipt);
    }
    Ok(())
}

pub fn receipts(
    outer_home: &Path,
    workspace: &Path,
    session: Option<&str>,
) -> Result<Vec<TimedReceipt>> {
    let mut rows = Vec::new();
    visit_receipts(outer_home, workspace, session, false, |receipt| {
        rows.push(receipt)
    })?;
    Ok(rows)
}

pub fn attempts(
    outer_home: &Path,
    workspace: &Path,
    session: Option<&str>,
    turn: Option<&str>,
) -> Result<Vec<TimedReceipt>> {
    let mut rows = Vec::new();
    visit_receipts(outer_home, workspace, session, true, |r| {
        if r.payload.transport.is_some() && turn.is_none_or(|id| r.turn_id.as_deref() == Some(id)) {
            rows.push(r);
        }
    })?;
    Ok(rows)
}

pub fn cache_stats(
    outer_home: &Path,
    workspace: &Path,
    session: Option<&str>,
) -> Result<Vec<ModelCacheStats>> {
    let mut groups = BTreeMap::new();
    visit_receipts(outer_home, workspace, session, false, |receipt| {
        let row = receipt.payload;
        let group = groups
            .entry((row.usage.model.clone(), row.usage.protocol))
            .or_insert_with(|| ModelCacheStats::new(&row.usage));
        group.add(&row.usage);
    })?;
    Ok(groups.into_values().collect())
}

#[derive(Debug, Serialize)]
pub struct ModelCacheStats {
    pub model: String,
    pub protocol: LlmProtocol,
    pub requests: u64,
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub measured_requests: u64,
    pub measured_input_tokens: u64,
    pub measured_cache_read_tokens: u64,
    pub cache_hit_rate: Option<f64>,
}

impl ModelCacheStats {
    fn new(usage: &ModelUsage) -> Self {
        Self {
            model: usage.model.clone(),
            protocol: usage.protocol,
            requests: 0,
            input_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            output_tokens: None,
            measured_requests: 0,
            measured_input_tokens: 0,
            measured_cache_read_tokens: 0,
            cache_hit_rate: None,
        }
    }

    fn add(&mut self, usage: &ModelUsage) {
        self.requests += 1;
        for (total, count) in [
            (&mut self.input_tokens, usage.input_tokens),
            (&mut self.cache_read_tokens, usage.cache_read_tokens),
            (&mut self.cache_write_tokens, usage.cache_write_tokens),
            (&mut self.output_tokens, usage.output_tokens),
        ] {
            if let Some(value) = count {
                *total = Some(total.unwrap_or(0).saturating_add(value));
            }
        }
        if let (Some(input), Some(read)) = (usage.input_tokens, usage.cache_read_tokens) {
            if read <= input {
                self.measured_requests += 1;
                self.measured_input_tokens = self.measured_input_tokens.saturating_add(input);
                self.measured_cache_read_tokens =
                    self.measured_cache_read_tokens.saturating_add(read);
                if self.measured_input_tokens > 0 {
                    self.cache_hit_rate = Some(
                        self.measured_cache_read_tokens as f64 / self.measured_input_tokens as f64,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(n: u32, status: AttemptStatus) -> AttemptReceipt {
        let ok = status == AttemptStatus::Success;
        let id = format!("receipt-{n}");
        AttemptReceipt {
            usage: serde_json::from_value(json!({
                "protocol": "responses", "model": if ok {"provider"} else {"target"},
                "requested_model":"target","reported_model":ok.then_some("provider"),
                "request_id":id,"input_tokens":ok.then_some(240),
                "cache_read_tokens":ok.then_some(0)
            }))
            .unwrap(),
            route: if n == 1 {
                AttemptRoute::Primary
            } else {
                AttemptRoute::Fallback
            },
            attempt: n,
            status,
            elapsed_ms: 45,
            http_status: Some(if ok { 200 } else { 429 }),
            metered: ok,
            kei_gateway: true,
            kei_request_id: Some(id),
            skipped_routes: Vec::new(),
        }
    }

    #[test]
    fn background_receipts_pin_the_explicit_route_without_inheriting_a_live_turn() {
        let fixture = crate::tests::RuntimeFixture::new(Default::default(), false);
        let rt = &fixture.runtime;
        let session = rt.sessions.create();
        let sid = session.read().id.clone();
        session.write().append(SessionEvent::TurnStart {
            id: "in-progress".into(),
            at: chrono::Utc::now(),
            model_id: Some("target".into()),
            profile_id: Some("chat-route".into()),
            family: None,
        });
        let before = session.read().events.len();
        let mut config = aris_llm::LlmConfig {
            model: "target".into(),
            api_key: "fixture-main-secret".into(),
            ..Default::default()
        };
        let mut fallback = aris_llm::LlmEndpoint::new("https://kei-code.com/v1");
        fallback.api_key = Some("fixture-alt-secret".into());
        config.fallbacks.push(fallback);
        let mut selected = "review-route".to_owned();
        let emit = rt.background_model_call("reviewer", &config, Some(&selected), Some(&sid));
        selected.clear();
        emit(attempt(1, AttemptStatus::Failed));
        let mut retry = attempt(2, AttemptStatus::Success);
        retry.usage.requested_model = Some("alternative".into());
        emit(retry);
        rt.background_model_call("reviewer", &config, None, Some(&sid))(attempt(
            1,
            AttemptStatus::Success,
        ));
        assert_eq!(session.read().events.len(), before);
        let rows = attempts(&rt.outer_home, &rt.workspace_root, Some(&sid), None).unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.turn_id.is_none()));
        for row in &rows[..2] {
            assert_eq!(row.payload.profile_id.as_deref(), Some("review-route"));
        }
        assert_eq!(
            rows[1].payload.usage.requested_model.as_deref(),
            Some("alternative")
        );
        assert!(rows[2].payload.profile_id.is_none());
        let public = serde_json::to_string(&rows).unwrap();
        assert!(!public.contains("review-route") && !public.contains("profile_id"));
        for id in [
            "",
            "sk-test",
            "fixture-main-secret",
            "p-fixture-alt-secret",
            "x/y",
        ] {
            rt.background_model_call("optimizer", &config, Some(id), None)(attempt(
                1,
                AttemptStatus::Success,
            ));
        }
        let rows = attempts(&rt.outer_home, &rt.workspace_root, None, None).unwrap();
        assert_eq!(rows.len(), 8);
        assert!(rows[3..].iter().all(|r| r.payload.profile_id.is_none()));
        let journal = std::fs::read_to_string(rt.outer_home.join("events/events.jsonl")).unwrap();
        assert!(
            !journal.contains("fixture-main-secret") && !journal.contains("fixture-alt-secret")
        );
    }

    #[test]
    fn refreshed_memory_binds_its_own_successful_retry_and_never_borrows_another_call() {
        let fixture = crate::tests::RuntimeFixture::new(Default::default(), true);
        let rt = &fixture.runtime;
        let old = rt.project_memory.save("Budget", "10", None).unwrap();
        let mut trace = crate::project_memory::MemoryTrace::from_context(&rt.project_context(""));
        rt.project_memory
            .save(
                "Budget",
                "20",
                Some((&old.id, &old.updated_at.to_rfc3339())),
            )
            .unwrap();
        let late = trace.late_update(rt).unwrap();
        let refresh = trace.refresh(rt).unwrap();
        let session = rt.sessions.create();
        let sid = session.read().id.clone();
        session.write().append(SessionEvent::TurnStart {
            id: "t".into(),
            at: chrono::Utc::now(),
            model_id: None,
            profile_id: None,
            family: None,
        });
        let (id, emit) = rt.model_call_with_id("worker", None, &sid, "t");
        emit(attempt(1, AttemptStatus::Failed));
        emit(attempt(2, AttemptStatus::Success));
        let (failed, reject) = rt.model_call_with_id("worker", None, &sid, "t");
        reject(attempt(1, AttemptStatus::Timeout));
        rt.model_call("worker", None, Some(&sid), Some("t"))(attempt(1, AttemptStatus::Success));
        let mut chat = session.write();
        for event in &chat.events[1..3] {
            assert!(matches!(event, SessionEvent::ModelReceipt { receipt, .. }
                if receipt.transport.call_id == id));
        }
        refresh.record_for_request(&mut chat, "t", id.clone());
        let mut saved = serde_json::to_value(chat.events.last().unwrap()).unwrap();
        assert_eq!(saved["model_call_id"], id);
        saved.as_object_mut().unwrap().remove("model_call_id");
        let legacy: SessionEvent = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(serde_json::to_value(legacy).unwrap(), saved);

        let before = chat.events.len();
        refresh.record_for_request(&mut chat, "t", failed);
        refresh.record_for_request(&mut chat, "other-turn", id.clone());
        refresh.record_for_request(&mut chat, "t", "unknown".into());
        late.record_for_request(&mut chat, "t", id);
        assert!(chat.events[before..].iter().all(|event| matches!(
            event,
            SessionEvent::MemoryUpdate {
                model_call_id: None,
                ..
            }
        )));
    }

    #[test]
    fn receipts_keep_call_turn_and_workspace_without_double_counting_or_replay() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let rt = &fixture.runtime;
        let session = rt.sessions.create();
        let sid = session.read().id.clone();
        let start = |id: &str| SessionEvent::TurnStart {
            id: id.into(),
            at: chrono::Utc::now(),
            model_id: Some("assigned".into()),
            profile_id: None,
            family: None,
        };
        session.write().append(start("t"));
        let cursor = session.read().event_delta(None).2;
        let emit = rt.model_call("worker", Some("assigned"), Some(&sid), Some("t"));
        emit(attempt(1, AttemptStatus::Failed));
        emit(attempt(2, AttemptStatus::Success));
        let emit_next = rt.model_call("worker", Some("assigned"), Some(&sid), Some("t"));
        emit_next(attempt(1, AttemptStatus::Success));
        // A background review shares the session ID, but cannot inject an event into that turn.
        rt.model_call("reviewer", Some("review-model"), Some(&sid), None)(attempt(
            1,
            AttemptStatus::Success,
        ));
        let rows = attempts(&rt.outer_home, &rt.workspace_root, Some(&sid), Some("t")).unwrap();
        assert_eq!(rows.len(), 3);
        let meta = |i: usize| rows[i].payload.transport.as_ref().unwrap();
        assert_eq!(meta(0).call_id, meta(1).call_id);
        assert_ne!(meta(0).call_id, meta(2).call_id);
        assert_eq!(meta(0).attempt, 1);
        assert_eq!(meta(1).attempt, 2);
        assert_eq!(meta(1).assigned_model.as_deref(), Some("assigned"));
        assert_eq!(meta(1).kei_request_id.as_deref(), Some("receipt-2"));
        assert!(!meta(0).metered && meta(1).metered);
        assert_eq!(
            rows[1].payload.usage.reported_model.as_deref(),
            Some("provider")
        );
        assert!(
            attempts(&rt.outer_home, &rt.workspace_root, Some("other"), None)
                .unwrap()
                .is_empty()
        );
        assert!(attempts(&rt.outer_home, &rt.outer_home, None, None)
            .unwrap()
            .is_empty());
        assert_eq!(
            attempts(&rt.outer_home, &rt.workspace_root, Some(&sid), None)
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            receipts(&rt.outer_home, &rt.workspace_root, Some(&sid))
                .unwrap()
                .len(),
            3
        );
        let stats = cache_stats(&rt.outer_home, &rt.workspace_root, Some(&sid)).unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(
            (
                stats[0].requests,
                stats[0].input_tokens,
                stats[0].cache_read_tokens
            ),
            (3, Some(720), Some(0))
        );
        rt.sessions.persist_now_result(&session).unwrap();
        let mut saved = rt.sessions.durable_snapshot(&sid).unwrap().unwrap();
        let (offset, reset, _) = saved.event_delta(Some(&cursor));
        assert!(!reset);
        assert_eq!(saved.events.len() - offset, 3);
        for (record, row) in saved.events[offset..].iter().zip(&rows) {
            let SessionEvent::ModelReceipt {
                id,
                turn_id,
                receipt,
                ..
            } = record
            else {
                panic!("wrong kind")
            };
            assert_eq!(Some(id), row.event_id.as_ref());
            assert_eq!(turn_id, "t");
            assert_eq!(receipt.stage, "worker");
            let event = serde_json::to_value(record).unwrap();
            assert_eq!(event["type"], "model_receipt");
            assert_eq!(
                event["receipt"]["call_id"],
                row.payload.transport.as_ref().unwrap().call_id
            );
            assert_eq!(
                event["receipt"]["usage"]["request_id"],
                json!(row.payload.usage.request_id)
            );
            assert!(event["receipt"].get("workspace").is_none());
        }
        assert!(saved.transcript_lines().is_empty());
        saved.append(SessionEvent::MemoryTrace {
            id: "trace".into(),
            turn_id: "t".into(),
            assistant_id: "previous".into(),
            references: vec![],
            at: chrono::Utc::now(),
        });
        saved.append(SessionEvent::UserMessage {
            id: "user".into(),
            text: "continue".into(),
            at: chrono::Utc::now(),
        });
        let full = saved.fork_clone();
        let (edit, text) = saved.fork_from_last_user().unwrap();
        assert_eq!(text, "continue");
        assert_eq!(full.events.len(), 2);
        assert_eq!(edit.events.len(), 1);
        assert!(matches!(
            full.events.last(),
            Some(SessionEvent::UserMessage { .. })
        ));
        assert!(matches!(
            edit.events.last(),
            Some(SessionEvent::TurnStart { .. })
        ));
        assert!(!serde_json::to_string(&saved.derive_messages("unchanged"))
            .unwrap()
            .contains("receipt-"));
        session.write().append(start("new-turn"));
        emit(attempt(3, AttemptStatus::Cancelled));
        assert!(
            matches!(session.read().events.last(),Some(SessionEvent::TurnStart{id,..}) if id=="new-turn")
        );
    }

    #[test]
    fn dropped_operations_keep_user_cancellation_separate_from_the_outer_deadline() {
        use std::cell::Cell;
        let now = tokio::time::Instant::now();
        for (deadline, expected) in [
            (now, AttemptStatus::Timeout),
            (
                now + std::time::Duration::from_secs(60),
                AttemptStatus::Cancelled,
            ),
        ] {
            let result = Cell::new(None);
            let emit = until_deadline(deadline, |a| result.set(Some(a.status)));
            emit(attempt(1, AttemptStatus::Cancelled));
            assert_eq!(result.get(), Some(expected));
            emit(attempt(1, AttemptStatus::Success));
            assert_eq!(result.get(), Some(AttemptStatus::Success));
        }
    }

    #[test]
    fn reading_usage_is_read_only_and_scopes_an_in_progress_log() {
        let root = std::env::temp_dir().join(format!("aris-read-usage-{}", uuid::Uuid::new_v4()));
        let workspace = root.join("work");
        assert!(cache_stats(&root, &workspace, None).unwrap().is_empty());
        assert!(!root.exists());
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir(root.join("events")).unwrap();
        let log = root.join("events/events.jsonl");
        let entry = |path: &Path, session: &str| {
            json!({"event_type":EVENT_TYPE, "payload":{
            "workspace":path,"session_id":session,"usage":{
                "model":"provider-model","protocol":"responses","input_tokens":100,"cache_read_tokens":40
            }
        }}).to_string()
        };
        let canonical = workspace.canonicalize().unwrap();
        let complete = [
            entry(&canonical, "s1"),
            entry(&root, "s1"),
            entry(&canonical, "s2"),
            entry(&canonical, "s1"),
        ]
        .join("\n");
        for tail in ["", "\n{\"event_type\":\"model.us"] {
            let bytes = format!("{complete}{tail}");
            std::fs::write(&log, &bytes).unwrap();
            let stats = cache_stats(&root, &workspace, Some("s1")).unwrap();
            assert_eq!(stats[0].requests, 2);
            assert_eq!(stats[0].cache_hit_rate, Some(0.4));
            let rows = receipts(&root, &workspace, Some("s1")).unwrap();
            assert_eq!(rows.len(), 2);
            assert!(rows
                .iter()
                .all(|row| row.payload.usage.requested_model.is_none()
                    && row.payload.usage.reported_model.is_none()
                    && row.payload.session_id.as_deref() == Some("s1")));
            assert_eq!(std::fs::read(&log).unwrap(), bytes.as_bytes());
        }
        let corrupt = format!("{complete}\n{{bad}}\n");
        std::fs::write(&log, &corrupt).unwrap();
        assert!(cache_stats(&root, &workspace, None).is_err());
        assert_eq!(std::fs::read(&log).unwrap(), corrupt.as_bytes());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hit_rate_is_input_weighted_and_counts_only_paired_measurements() {
        let mut receipt = ModelUsage {
            protocol: LlmProtocol::Responses,
            model: "gpt".into(),
            requested_model: Some("gpt".into()),
            reported_model: Some("gpt".into()),
            request_id: None,
            gateway_request_id: None,
            upstream_request_id: None,
            response_id: None,
            input_tokens: Some(1000),
            cache_read_tokens: None,
            cache_write_tokens: None,
            output_tokens: None,
        };
        let mut group = ModelCacheStats::new(&receipt);
        group.add(&receipt);
        assert_eq!(group.cache_hit_rate, None);
        assert_eq!(group.cache_read_tokens, None);
        receipt.input_tokens = Some(80);
        receipt.cache_read_tokens = Some(0);
        group.add(&receipt);
        receipt.input_tokens = Some(20);
        receipt.cache_read_tokens = Some(10);
        group.add(&receipt);
        assert_eq!(group.input_tokens, Some(1100));
        assert_eq!(group.cache_hit_rate, Some(0.1));
        assert_eq!((group.measured_requests, group.requests), (2, 3));
    }
}
