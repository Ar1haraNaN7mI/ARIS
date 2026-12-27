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
    assert!(reader.sessions.get(&sid).is_none());
}
