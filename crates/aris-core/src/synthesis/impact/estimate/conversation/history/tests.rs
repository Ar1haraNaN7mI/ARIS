use super::*;
use crate::tests::RuntimeFixture;
use aris_llm::{AttemptReceipt, AttemptRoute, AttemptStatus};
use chrono::Utc;
use serde_json::json;

fn start(rt: &Runtime, sid: &str, turn: &str) {
    rt.sessions
        .get(sid)
        .unwrap()
        .write()
        .append(SessionEvent::TurnStart {
            id: turn.into(),
            profile_id: Some("frozen".into()),
            model_id: None,
            family: None,
            at: Utc::now(),
        });
}

fn end(rt: &Runtime, sid: &str, turn: &str) {
    rt.sessions
        .get(sid)
        .unwrap()
        .write()
        .append(SessionEvent::TurnEnd {
            id: turn.into(),
            at: Utc::now(),
        });
}

fn receipt(id: &str, attempt: u32) -> AttemptReceipt {
    AttemptReceipt {
        usage: serde_json::from_value(json!({
            "protocol":"responses","model":"actual","requested_model":"sample",
            "request_id":"private","gateway_request_id":"private","upstream_request_id":"private",
            "response_id":"private","input_tokens":21,"output_tokens":7,"cache_read_tokens":4
        }))
        .unwrap(),
        elapsed_ms: 1,
        status: AttemptStatus::Success,
        http_status: Some(200),
        route: if attempt == 1 {
            AttemptRoute::Primary
        } else {
            AttemptRoute::Fallback
        },
        attempt,
        metered: true,
        kei_gateway: true,
        kei_request_id: Some(id.into()),
        skipped_routes: vec![],
    }
}

fn session(rt: &Runtime) -> String {
    let chat = rt.sessions.create();
    let mut chat = chat.write();
    chat.cwd = Some(rt.workspace_root.to_string_lossy().into_owned());
    chat.id.clone()
}

fn read(rt: &Runtime, sid: &str) -> Row {
    let (mut rows, plans) = collect(
        rt,
        &Target::Session {
            session_id: sid.into(),
            turn_id: None,
        },
        false,
    )
    .unwrap();
    assert!(plans.is_empty());
    rows.pop().unwrap()
}

#[test]
fn overlap_recovery_and_a_missing_prefix_belong_to_the_exact_turn() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let sid = session(rt);
    start(rt, &sid, "old");
    for id in ["prefix", "tail"] {
        rt.model_call("worker", None, Some(&sid), Some("old"))(receipt(id, 1));
    }
    end(rt, &sid, "old");
    for turn in ["current", "gap"] {
        start(rt, &sid, turn);
        rt.model_call("worker", None, Some(&sid), Some(turn))(receipt(
            turn,
            if turn == "gap" { 2 } else { 1 },
        ));
        end(rt, &sid, turn);
    }
    // Drop the first TurnStart and one of two unrelated primary calls. The
    // journal has both as well as the retained receipts of the other turns.
    let chat = rt.sessions.get(&sid).unwrap();
    chat.write().compact(8);
    assert_eq!(chat.read().compacted_attempts.as_ref().unwrap()["old"], 1);
    let row = read(rt, &sid);
    let old = &row.turns["old"];
    assert_eq!(old.stage, Some("worker"));
    assert_eq!(old.profile.as_deref(), Some("frozen"));
    assert!(!old.incomplete && !old.unfinished);
    assert_eq!(
        (old.usage.calls, old.usage.attempts, old.attempts.len()),
        (2, 2, 2)
    );
    assert_eq!(old.usage.input_tokens, Some(42));
    assert!(old.attempts.iter().all(|u| u.request_id.is_none()
        && u.gateway_request_id.is_none()
        && u.upstream_request_id.is_none()
        && u.response_id.is_none()));
    assert!(row.turns["gap"].incomplete);
    assert!(!row.turns["current"].incomplete);

    let path = rt.outer_home.join("events/events.jsonl");
    let journal = std::fs::read_to_string(&path).unwrap();
    let filtered = journal
        .lines()
        .filter(|line| !line.contains("\"prefix\""))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(&path, format!("{filtered}\n")).unwrap();
    let row = read(rt, &sid);
    assert!(row.turns["old"].incomplete);
    assert_eq!(row.turns["old"].usage.request_ids, ["tail"]);
    assert_eq!(row.turns["old"].requests.len(), 1);
    assert!(!row.turns["current"].incomplete);
    std::fs::write(&path, format!("{journal}broken\n")).unwrap();
    let row = read(rt, &sid);
    assert!(row.turns["old"].incomplete && row.lane.totals.incomplete);
    assert!(!row.turns["current"].incomplete);
}

#[tokio::test]
async fn cold_open_turn_uses_the_matching_session_and_stage_without_waking_it() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let sid = session(rt);
    let other = session(rt);
    start(rt, &sid, "first");
    rt.model_call("admin", None, Some(&sid), Some("first"))(receipt("plan", 1));
    end(rt, &sid, "first");
    start(rt, &sid, "mixed");
    for stage in ["worker", "chat"] {
        rt.model_call(stage, None, Some(&sid), Some("mixed"))(receipt(stage, 1));
    }
    end(rt, &sid, "mixed");
    start(rt, &sid, "open");
    rt.sessions
        .persist_now_result(&rt.sessions.get(&sid).unwrap())
        .unwrap();
    let pending = read(rt, &sid);
    assert!(pending.turns["open"].unfinished);
    assert_eq!(pending.turns["open"].stage, None);
    let send = rt.model_call("worker", None, Some(&sid), Some("open"));
    send(receipt("primary", 1));
    send(receipt("backup", 2));
    send(receipt("backup", 2));
    rt.model_call("reviewer", None, Some(&sid), Some("open"))(receipt("excluded", 1));
    rt.model_call("worker", None, Some(&other), Some("open"))(receipt("other", 1));

    let reader =
        Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let row = read(&reader, &sid);
    assert_eq!(row.lane.stage, "admin");
    assert_eq!(row.turns["first"].stage, Some("admin"));
    assert_eq!(row.turns["mixed"].stage, None);
    assert_eq!(row.turns["mixed"].usage.attempts, 2);
    let current = &row.turns["open"];
    assert_eq!(current.stage, Some("worker"));
    assert!(current.unfinished && !current.incomplete);
    assert_eq!(
        (
            current.usage.calls,
            current.usage.attempts,
            current.attempts.len()
        ),
        (1, 2, 2)
    );
    assert_eq!(current.usage.request_ids, ["primary", "backup"]);
    assert_eq!(current.requests.len(), 2);
    assert!(reader.sessions.get(&sid).is_none());
}

#[test]
fn each_http_request_keeps_its_own_price_and_billing_indices_after_compaction() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let sid = session(rt);
    let turn = "requests";
    start(rt, &sid, turn);
    let send = rt.model_call("worker", Some("assigned"), Some(&sid), Some(turn));
    let mut primary = receipt("invoice-primary", 1);
    primary.metered = false;
    primary.status = AttemptStatus::Failed;
    primary.http_status = Some(400);
    send(primary);
    let mut retry = receipt("invalid id", 2);
    retry.metered = false;
    retry.route = AttemptRoute::ProtocolRetry;
    retry.status = AttemptStatus::Failed;
    retry.http_status = Some(429);
    send(retry);
    let mut backup = receipt("invoice-backup", 3);
    backup.usage.requested_model = Some("org/backup-v2:fast".into());
    backup.skipped_routes.push(aris_llm::SkippedRoute {
        model: "cooling".into(),
        health: aris_llm::KeiHealth {
            state: aris_llm::KeiHealthState::Cooldown,
            reason: aris_llm::KeiFailure::RateLimit,
            http_status: Some(429),
            failures: 2,
            retry_after_secs: 15,
            last_failure_at_ms: 100,
        },
    });
    send(backup.clone());
    send(backup);

    let mut external = receipt("foreign", 1);
    external.kei_gateway = false;
    external.usage.requested_model = None;
    rt.model_call("worker", Some("assigned"), Some(&sid), Some(turn))(external);
    let mut local = receipt("", 1);
    local.usage.requested_model = Some("other".into());
    local.status = AttemptStatus::Truncated;
    rt.model_call("worker", None, Some(&sid), Some(turn))(local);
    let mut cancelled = receipt("", 1);
    cancelled.status = AttemptStatus::Cancelled;
    cancelled.metered = false;
    cancelled.http_status = None;
    cancelled.usage.requested_model = Some("https://example.org/model".into());
    rt.model_call("worker", None, Some(&sid), Some(turn))(cancelled);
    end(rt, &sid, turn);

    let verify = |e: &Evidence| {
        assert!(!e.incomplete);
        assert_eq!(
            (e.usage.calls, e.usage.attempts, e.requests.len()),
            (4, 6, 6)
        );
        assert_eq!((e.attempts.len(), e.usage.request_ids.len()), (2, 2));
        let requests = &e.requests;
        let first = &requests[0];
        assert_eq!(
            (first.route, first.status, first.attempt),
            (AttemptRoute::Primary, AttemptStatus::Failed, 1)
        );
        assert_eq!(first.metered_index, None);
        assert_eq!(
            e.usage.request_ids[first.id_index.unwrap()],
            "invoice-primary"
        );
        let retry = &requests[1];
        assert_eq!(
            (retry.route, retry.attempt),
            (AttemptRoute::ProtocolRetry, 2)
        );
        assert_eq!((retry.id_index, retry.metered_index), (None, None));
        let backup = &requests[2];
        assert_eq!(
            (backup.route, backup.attempt, backup.skipped),
            (AttemptRoute::Fallback, 3, 1)
        );
        assert_eq!(backup.model.as_deref(), Some("org/backup-v2:fast"));
        assert_eq!(
            e.attempts[backup.metered_index.unwrap()].requested_model,
            backup.model
        );
        assert_eq!(
            e.usage.request_ids[backup.id_index.unwrap()],
            "invoice-backup"
        );
        let external = &requests[3];
        assert_eq!((external.id_index, external.metered_index), (None, None));
        assert!(external.model.is_none());
        let local = &requests[4];
        assert_eq!(local.status, AttemptStatus::Truncated);
        assert_eq!(
            e.attempts[local.metered_index.unwrap()]
                .requested_model
                .as_deref(),
            Some("other")
        );
        assert!(local.id_index.is_none());
        assert_eq!(requests[5].status, AttemptStatus::Cancelled);
        assert!(requests[5].model.is_none());
    };
    verify(&read(rt, &sid).turns[turn]);
    // Recover primary + protocol retry from the journal. The retained tail
    // already includes a duplicated backup receipt and three unrelated calls.
    let chat = rt.sessions.get(&sid).unwrap();
    for n in 0..2 {
        chat.write().append(SessionEvent::SystemNote {
            id: format!("note-{n}"),
            text: "note".into(),
            at: Utc::now(),
        });
    }
    chat.write().compact(8);
    assert_eq!(chat.read().compacted_attempts.as_ref().unwrap()[turn], 2);
    verify(&read(rt, &sid).turns[turn]);
}

#[test]
fn legacy_model_labels_never_substitute_provider_or_sensitive_identifiers() {
    let mut usage = receipt("billing", 1).usage;
    usage.reported_model = Some("provider".into());
    for name in [
        "",
        "sk-example",
        "API_KEY=example",
        "//example.org",
        "bad name",
        "bad\rname",
    ] {
        usage.requested_model = Some(name.into());
        assert_eq!(requested_model(&usage), None);
    }
}
