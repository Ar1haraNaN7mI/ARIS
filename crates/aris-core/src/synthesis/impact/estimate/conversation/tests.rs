//! Offline project-bound snapshots and opt-in KEI reconciliation using a local peer.
use super::*;
use crate::{
    kei::{ModelFamily, ModelProfileConfig},
    tests::RuntimeFixture,
    KeiConfig, SessionEvent,
};
use aris_llm::{AttemptReceipt, AttemptRoute, AttemptStatus};
use serde_json::json;

mod followups;
mod recovery;

fn fixture() -> RuntimeFixture {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut profiles = vec![];
    for (id, model) in [
        ("primary-private", "sample"),
        ("secondary-private", "backup"),
    ] {
        let mut profile = ModelProfileConfig::new(ModelFamily::Gpt, model);
        let reference = format!("ARIS_KEY_{}", uuid::Uuid::new_v4().simple());
        profile.id = id.into();
        profile.api_key_env = Some(reference.clone());
        profile.base_url = Some("https://kei-code.com/v1".into());
        crate::credentials::save_named_api_key(&rt.outer_home, &reference, "fixture-key").unwrap();
        profiles.push(profile);
    }
    profiles[0]
        .fallback_profile_ids
        .push("secondary-private".into());
    crate::kei::save_kei_config(
        &rt.outer_home,
        &KeiConfig {
            profiles,
            ..Default::default()
        },
    )
    .unwrap();
    fixture
}

#[test]
fn ordinary_chat_captures_only_the_bound_account_before_a_model_switch() {
    let f = fixture();
    let rt = &f.runtime;
    let gateway = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    let mut config = rt.llm.config();
    config.backend = aris_llm::LlmBackend::Kei;
    config.api_key.clear();
    config.model = "sample".into();
    config.base_url = "https://kei-code.com/v1".into();
    rt.llm.replace_config(config);
    assert_eq!(rt.frozen_chat_config().1, None);
    rt.refresh_kei_chat(&gateway);
    let (frozen, profile) = rt.frozen_chat_config();
    assert_eq!(profile.as_deref(), Some("primary-private"));
    rt.llm.set_api_key("different-account");
    assert_eq!(rt.frozen_chat_config().1, None);
    rt.llm.replace_config(frozen);
    rt.llm.set_model("backup");
    assert_eq!(rt.frozen_chat_config().1, None);
}

#[tokio::test]
async fn cold_inspector_combines_an_open_disk_turn_with_immediate_journal_attempts() {
    let f = fixture();
    let rt = &f.runtime;
    let id = chat(rt, "running");
    let s = rt.sessions.get(&id).unwrap();
    rt.sessions.persist_now_result(&s).unwrap();
    rt.model_call("chat", Some("sample"), Some(&id), Some("running"))(attempt("req-a", 1));
    let reader =
        Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    assert!(reader.sessions.get(&id).is_none());
    let report = usage(reader.clone(), target(&id, Some("running")), false, false)
        .await
        .unwrap();
    assert_eq!(report.totals.input_tokens, Some(120));
    assert_eq!(report.totals.attempts, 1);
    assert!(reader.sessions.get(&id).is_none());
    let (prepared, lookup) = prepare(&reader, target(&id, None), false, true).unwrap();
    let (rates, _) = lookup.fetch_fixture().await;
    assert_eq!(
        prepared.finish(&reader.outer_home, rates).totals.billed_usd,
        Some(0.125)
    );
}

#[tokio::test]
async fn a_retained_tail_cannot_certify_a_missing_compacted_prefix() {
    let f = fixture();
    let rt = &f.runtime;
    let id = chat(rt, "removed");
    rt.model_call("chat", Some("sample"), Some(&id), Some("removed"))(attempt("req-a", 1));
    let s = rt.sessions.get(&id).unwrap();
    {
        let mut chat = s.write();
        chat.append(SessionEvent::TurnEnd {
            id: "removed".into(),
            at: Utc::now(),
        });
        for i in 0..12 {
            chat.append(SessionEvent::SystemNote {
                id: i.to_string(),
                at: Utc::now(),
                text: "note".into(),
            });
        }
        chat.append(start("saved"));
    }
    rt.model_call("chat", Some("sample"), Some(&id), Some("saved"))(attempt("req-b", 1));
    s.write().compact(8);
    s.write().compact(8);
    rt.sessions.persist_now_result(&s).unwrap();
    let saved = rt.sessions.durable_snapshot(&id).unwrap().unwrap();
    assert_eq!(saved.compacted_attempts.as_ref().unwrap()["removed"], 1);
    assert!(saved.fork_clone().compacted_attempts.unwrap().is_empty());
    let log = rt.outer_home.join("events/events.jsonl");
    let data = std::fs::read_to_string(&log).unwrap();
    let rest = data
        .lines()
        .filter(|line| !line.contains("req-a"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&log, rest + "\n").unwrap();
    let (prepared, lookup) = prepare(rt, target(&id, None), false, true).unwrap();
    let (rates, _) = lookup.fetch_fixture().await;
    let report = prepared.finish(&rt.outer_home, rates);
    assert!(report.totals.incomplete);
    assert_eq!(report.totals.billed_usd, None);
    assert_eq!(report.totals.matched_attempts, 1);
    assert_eq!(report.totals.billing, "partial");
}

fn chat(rt: &Runtime, turn: &str) -> String {
    let chat = rt.sessions.create();
    let mut s = chat.write();
    s.cwd = Some(rt.workspace_root.to_string_lossy().into_owned());
    s.append(start(turn));
    s.id.clone()
}

fn start(id: &str) -> SessionEvent {
    SessionEvent::TurnStart {
        id: id.into(),
        at: Utc::now(),
        profile_id: Some("primary-private".into()),
        family: None,
        model_id: Some("sample".into()),
    }
}

fn target(sid: &str, turn: Option<&str>) -> Target {
    Target::Session {
        session_id: sid.into(),
        turn_id: turn.map(String::from),
    }
}

fn attempt(id: &str, n: u32) -> AttemptReceipt {
    AttemptReceipt {
        usage: serde_json::from_value(json!({
            "protocol":"responses", "model":"unrelated-provider-model", "requested_model": if n == 1 {"sample"} else {"backup"},
            "request_id":"private-provider-id","input_tokens":120,"output_tokens":9,"cache_read_tokens":30
        })).unwrap(),
        elapsed_ms: 1, status: AttemptStatus::Success, http_status: Some(200),
        route: if n == 1 { AttemptRoute::Primary } else { AttemptRoute::Fallback },
        attempt: n, metered: true, kei_gateway: true, kei_request_id: Some(id.into()), skipped_routes: vec![],
    }
}

fn team(rt: &Runtime, admin: &str, worker: &str) -> Target {
    let id = uuid::Uuid::new_v4().to_string();
    let team = json!({
        "id":id, "name":"协作", "goal":"例", "status":"running", "created_at":"2026-06-01T00:00:00Z",
        "agents":[{"id":"writer","name":"写稿","profile_id":"changed-since","session_id":worker,"status":"running"}],
        "admin":{"request_id":"private-team-request","session_id":admin,"profile_id":"also-changed",
            "model_id":"sample","family":"gpt","phase":"running","response":""},
        "files":[],"handoffs":[],"messages":[],"checkpoints":[],"events":[]
    });
    let dir = rt.workspace_outer.join("teams").join(&id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("team.json"), team.to_string()).unwrap();
    Target::Team(id)
}

#[tokio::test]
async fn live_admin_and_worker_have_distinct_lanes_and_share_one_key_lookup() {
    let f = fixture();
    let rt = &f.runtime;
    let admin = chat(rt, "first");
    let worker = chat(rt, "first");
    rt.model_call("admin", Some("sample"), Some(&admin), Some("first"))(attempt("req-a", 1));
    rt.model_call("worker", Some("sample"), Some(&worker), Some("first"))(attempt("req-b", 1));
    rt.model_call("reviewer", Some("sample"), Some(&worker), Some("first"))(attempt("req-b", 1));
    let (prepared, lookup) = prepare(rt, team(rt, &admin, &worker), true, true).unwrap();
    let (rates, calls) = lookup.fetch_fixture().await;
    assert_eq!(calls.len(), 3);
    assert!(calls.contains(&("/api/pricing".into(), None)));
    assert!(calls.contains(&("/api/status".into(), None)));
    assert!(calls.contains(&("/api/log/token".into(), Some("Bearer fixture-key".into()))));
    let report = prepared.finish(&rt.outer_home, rates);
    assert_eq!(report.lanes.len(), 2);
    assert_eq!(report.lanes[0].stage, "admin");
    assert_eq!(report.lanes[0].totals.billed_usd, Some(0.125));
    assert_eq!(report.lanes[1].stage, "worker");
    assert_eq!(report.lanes[1].totals.billed_usd, Some(0.25));
    assert_eq!(report.totals.turns, 2);
    assert_eq!(report.totals.input_tokens, Some(240));
    assert_eq!(report.totals.cache_read_tokens, Some(60));
    assert_eq!(report.totals.billing, "matched");
    assert_eq!(report.totals.billed_usd, Some(0.375));
    assert_eq!(report.totals.high_usd, Some(0.02));
    assert!(!report.price_refresh_failed && report.prices_at.is_some());
    let json = serde_json::to_string(&report).unwrap();
    for secret in [
        "req-a",
        "req-b",
        "private-provider-id",
        "primary-private",
        "fixture-key",
        "private-team-request",
    ] {
        assert!(!json.contains(secret));
    }
    let local = usage(rt.clone(), target(&worker, None), false, false)
        .await
        .unwrap();
    assert_eq!(local.totals.low_usd, Some(0.01));
    assert_eq!(local.totals.billed_usd, None);
    assert_eq!(local.totals.billing, "off");
    assert_eq!(local.lanes[0].models, ["sample"]);
}

#[tokio::test]
async fn compressed_chat_finds_writing_turn_and_keeps_its_frozen_backup_profile() {
    let f = fixture();
    let rt = &f.runtime;
    let id = chat(rt, "write");
    let emit = rt.model_call("chat", Some("sample"), Some(&id), Some("write"));
    emit(attempt("req-a", 1));
    emit(attempt("req-b", 2));
    let other = chat(rt, "write");
    rt.model_call("chat", Some("sample"), Some(&other), Some("write"))(attempt("req-b", 1));
    let session = rt.sessions.get(&id).unwrap();
    {
        let mut s = session.write();
        s.append(SessionEvent::TurnEnd {
            id: "write".into(),
            at: Utc::now(),
        });
        for n in 0..10 {
            s.append(SessionEvent::SystemNote {
                id: n.to_string(),
                at: Utc::now(),
                text: "more".into(),
            });
        }
        s.append(start("later"));
    }
    rt.model_call("chat", Some("sample"), Some(&id), Some("later"))(attempt("req-b", 1));
    session.write().compact(8);
    let (single, lookup) = prepare(rt, target(&id, Some("write")), false, true).unwrap();
    let (rates, calls) = lookup.fetch_fixture().await;
    assert_eq!(calls.len(), 2);
    let data = single.finish(&rt.outer_home, rates);
    assert_eq!(data.turn_id.as_deref(), Some("write"));
    assert_eq!(data.lanes[0].models, ["sample", "backup"]);
    assert_eq!(
        (data.totals.turns, data.totals.calls, data.totals.attempts),
        (1, 1, 2)
    );
    assert_eq!(data.totals.billed_usd, Some(0.375));
    let (all, lookup) = prepare(rt, target(&id, None), false, true).unwrap();
    let (rates, _) = lookup.fetch_fixture().await;
    let data = all.finish(&rt.outer_home, rates);
    assert_eq!(
        (data.totals.turns, data.totals.calls, data.totals.attempts),
        (2, 2, 3)
    );
    assert_eq!(data.totals.output_tokens, Some(27));
    assert_eq!(data.totals.matched_attempts, 1);
    assert_eq!(data.totals.billing, "partial");
    assert_eq!(data.totals.billed_usd, None);
}

#[tokio::test]
async fn cached_quotes_survive_refresh_failure_and_exclude_external_traffic() {
    let f = fixture();
    let rt = &f.runtime;
    let id = chat(rt, "one");
    let emit = rt.model_call("chat", Some("sample"), Some(&id), Some("one"));
    emit(attempt("req-a", 1));
    emit(attempt("req-a", 1));
    let (snapshot, lookup) = prepare(rt, target(&id, None), true, false).unwrap();
    let (rates, calls) = lookup.fetch_fixture().await;
    assert_eq!(calls, vec![("/api/pricing".into(), None)]);
    let report = snapshot.finish(&rt.outer_home, rates);
    assert_eq!(report.totals.attempts, 1);
    assert_eq!(report.totals.priced_attempts, 1);
    let (snapshot, _) = prepare(rt, target(&id, None), true, false).unwrap();
    let retained = snapshot.finish(&rt.outer_home, gateway::Rates::default());
    assert!(retained.price_refresh_failed);
    assert_eq!(report.prices_at, retained.prices_at);
    assert_eq!(retained.totals.high_usd, Some(0.01));
    let mut local = attempt("req-b", 1);
    local.kei_gateway = false;
    local.usage.cache_read_tokens = None;
    rt.model_call("chat", Some("sample"), Some(&id), Some("one"))(local);
    let report = usage(rt.clone(), target(&id, None), false, false)
        .await
        .unwrap();
    assert_eq!(report.totals.attempts, 2);
    assert_eq!(report.totals.input_tokens, Some(240));
    assert_eq!(report.totals.cache_read_tokens, None);
    assert_eq!(report.totals.priced_attempts, 1);
    assert_eq!(report.totals.high_usd, None);
}

#[tokio::test]
async fn gaps_damage_or_foreign_sessions_cannot_publish_complete_totals() {
    use std::io::Write;
    let f = fixture();
    let rt = &f.runtime;
    let id = chat(rt, "one");
    rt.model_call("chat", Some("sample"), Some(&id), Some("one"))(attempt("req-b", 2));
    let (snapshot, lookup) = prepare(rt, target(&id, None), false, true).unwrap();
    let (rates, _) = lookup.fetch_fixture().await;
    let report = snapshot.finish(&rt.outer_home, rates);
    assert!(report.totals.incomplete);
    assert_eq!(report.totals.input_tokens, None);
    assert_eq!(report.totals.billed_usd, None);
    assert_eq!(report.totals.billing, "partial");
    let other = chat(rt, "first");
    rt.model_call("chat", Some("sample"), Some(&other), Some("first"))(attempt("req-a", 1));
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(rt.outer_home.join("events/events.jsonl"))
        .unwrap();
    writeln!(log, "broken").unwrap();
    drop(log);
    let session = rt.sessions.get(&other).unwrap();
    session.write().compact(8);
    let report = usage(rt.clone(), target(&other, None), false, false)
        .await
        .unwrap();
    assert!(report.totals.incomplete);
    assert_eq!(report.totals.input_tokens, None);
    // The exact intact turn does not need to read an unrelated broken log.
    let report = usage(rt.clone(), target(&other, Some("first")), false, false)
        .await
        .unwrap();
    assert!(!report.totals.incomplete);
    assert_eq!(report.totals.input_tokens, Some(120));
    session.write().cwd = Some(rt.outer_home.to_string_lossy().into_owned());
    for invalid in [
        target(&other, None),
        target("../x", None),
        target(&id, Some("bad/turn")),
        target(&id, Some("absent")),
    ] {
        assert!(prepare(rt, invalid, true, true).is_err());
    }
}
