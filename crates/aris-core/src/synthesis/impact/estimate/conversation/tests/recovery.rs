use super::super::recovery::prepare as batch;
use super::*;
use serde_json::Value;
use std::path::PathBuf;

fn complete(rt: &Runtime, session: &str, id: &str, key: &str) {
    let s = rt.sessions.get(session).unwrap();
    s.write().append(start(id));
    rt.model_call("worker", Some("sample"), Some(session), Some(id))(attempt(key, 1));
    s.write().append(SessionEvent::TurnEnd {
        id: id.into(),
        at: Utc::now(),
    });
    rt.sessions.persist_now_result(&s).unwrap();
}

fn recovery(rt: &Runtime) -> (String, PathBuf, Value) {
    let (admin, writer, peer) = (chat(rt, "before"), chat(rt, "before"), chat(rt, "before"));
    complete(rt, &writer, "prior", "old");
    complete(rt, &writer, "shared", "req-a");
    complete(rt, &peer, "shared", "req-b");
    complete(rt, &writer, "later", "unrelated");
    let Target::Team(id) = team(rt, &admin, &writer) else {
        unreachable!()
    };
    let path = rt.workspace_outer.join("teams").join(&id).join("team.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    doc["agents"].as_array_mut().unwrap().push(json!({
        "id":"peer","name":"同事","profile_id":"other","session_id":peer,"status":"completed"
    }));
    let role = |id: &str, sid: &str, why: &str| {
        json!({
            "agent_id":id,"name":id,"session_id":sid,"cause":why,
            "previous_status":"failed","from_profile":"source","to_profile":"primary-private",
            "status":"completed","started_at":"2026-11-02T00:00:01Z","ended_at":"2026-11-02T00:01:00Z",
            "turns":["shared"]
        })
    };
    doc["recoveries"] = json!([{"id":"one","started_at":"2026-11-02T00:00:00Z",
        "ended_at":"2026-11-02T00:01:00Z","retained":[],"status":"completed",
        "lanes":[role("writer",&writer,"auth"),role("peer",&peer,"dependency")]}]);
    std::fs::write(&path, doc.to_string()).unwrap();
    (id, path, doc)
}

#[tokio::test]
async fn one_account_lookup_for_only_resumed_turns_and_no_double_charging_of_dependents() {
    let f = fixture();
    let rt = &f.runtime;
    let (id, path, doc) = recovery(rt);
    let (_, lookup) = batch(rt, &id, "one", false).unwrap();
    assert!(!lookup.needed());
    let reader =
        Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let report = recovery_usage(reader, &id, "one", false).await.unwrap();
    assert_eq!(report.totals.attempts, 2);
    assert_eq!(report.retry_totals.attempts, 1);
    assert_eq!(report.totals.billing, "off");
    assert_eq!(report.lanes[0].models, ["sample"]);
    let (view, lookup) = batch(rt, &id, "one", true).unwrap();
    let (rates, calls) = lookup.fetch_fixture().await;
    let report = view.finish(&rt.outer_home, rates);
    assert_eq!(
        calls
            .iter()
            .filter(|(path, _)| path == "/api/log/token")
            .count(),
        1
    );
    assert_eq!(calls.len(), 2);
    assert_eq!(report.totals.billed_usd, Some(0.375));
    assert_eq!(report.retry_totals.billed_usd, Some(0.125));
    assert_eq!(report.lanes[1].totals.billed_usd, Some(0.25));
    let json = serde_json::to_string(&report).unwrap();
    for secret in [
        "req-a",
        "req-b",
        "unrelated",
        "private-provider-id",
        "fixture-key",
    ] {
        assert!(!json.contains(secret));
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap(), doc.to_string());
}

#[tokio::test]
async fn missing_turn_keeps_retries_incomplete_and_does_not_adopt_a_later_turn() {
    let f = fixture();
    let rt = &f.runtime;
    let (id, path, mut doc) = recovery(rt);
    doc["recoveries"][0]["lanes"][0]["turns"] = json!(["shared", "missing"]);
    std::fs::write(&path, doc.to_string()).unwrap();
    let (view, lookup) = batch(rt, &id, "one", true).unwrap();
    let report = view.finish(&rt.outer_home, lookup.fetch_fixture().await.0);
    assert_eq!(report.totals.attempts, 2);
    assert!(report.retry_totals.incomplete && report.totals.incomplete);
    assert_eq!(report.totals.billed_usd, None);
    assert_eq!(report.retry_totals.billed_usd, None);
    assert_eq!(report.lanes[1].totals.billed_usd, Some(0.25));
}

#[test]
fn validation_precedes_account_access_and_rejects_reused_turns_and_swapped_sessions() {
    let f = fixture();
    let rt = &f.runtime;
    let (id, path, doc) = recovery(rt);
    assert!(batch(rt, &id, "other", true).is_err());
    for case in 0..5 {
        let mut bad = doc.clone();
        let r = &mut bad["recoveries"][0];
        match case {
            0 => r["lanes"][0]["turns"] = json!(["shared", "shared"]),
            1 => r["lanes"][0]["session_id"] = r["lanes"][1]["session_id"].clone(),
            2 => r["status"] = json!("running"),
            3 => r["retained"] = json!(["writer"]),
            _ => {
                let mut second = r.clone();
                second["id"] = json!("two");
                bad["recoveries"].as_array_mut().unwrap().push(second);
            }
        }
        std::fs::write(&path, bad.to_string()).unwrap();
        assert!(batch(rt, &id, "one", true).is_err());
    }
}
