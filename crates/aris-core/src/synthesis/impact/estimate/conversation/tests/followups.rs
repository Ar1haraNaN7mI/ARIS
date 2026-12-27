use super::*;
use serde_json::Value;

fn end(rt: &Runtime, session: &str, turn: &str) {
    let handle = rt.sessions.get(session).unwrap();
    handle.write().append(SessionEvent::TurnEnd {
        id: turn.into(),
        at: Utc::now(),
    });
    rt.sessions.persist_now_result(&handle).unwrap();
}

fn next(rt: &Runtime, session: &str, turn: &str, stage: &str, key: &str) {
    rt.sessions
        .get(session)
        .unwrap()
        .write()
        .append(start(turn));
    rt.model_call(stage, Some("sample"), Some(session), Some(turn))(attempt(key, 1));
    end(rt, session, turn);
}

// All three sessions deliberately share turn IDs. Old request IDs have no
// charges in the mock gateway. The two new ones do, from a single account.
fn dispatch(rt: &Runtime, extra: bool) -> (String, std::path::PathBuf, Value) {
    let admin = chat(rt, "edit");
    let analyst = chat(rt, "old");
    let writer = chat(rt, "old");
    let previous = rt.model_call("worker", Some("sample"), Some(&analyst), Some("old"));
    previous(attempt("old-one", 1));
    previous(attempt("old-two", 2));
    end(rt, &analyst, "old");
    rt.model_call("worker", Some("sample"), Some(&writer), Some("old"))(attempt("old-three", 1));
    end(rt, &writer, "old");
    rt.model_call("admin", Some("sample"), Some(&admin), Some("edit"))(attempt("req-a", 1));
    end(rt, &admin, "edit");
    next(rt, &writer, "edit", "worker", "req-b");
    // A later manual request belongs to the conversation but never to the
    // Admin plan, even when both have identical models and linked sessions.
    next(rt, &writer, "manual", "worker", "other");
    let Target::Team(id) = team(rt, &admin, &writer) else {
        unreachable!()
    };
    let path = rt.workspace_outer.join("teams").join(&id).join("team.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    doc["agents"].as_array_mut().unwrap().push(json!({
        "id":"analyst","name":"研究","profile_id":"other","session_id":analyst,"status":"completed"
    }));
    let mut plan = json!({
        "id":"plan-one","at":"2026-06-01T00:00:00Z","admin_session":admin,"admin_turn":"edit",
        "roles":[
            {"agent_id":"analyst","name":"研究","session_id":analyst,"profile_id":"primary-private","model":"sample",
                "previous_turn":"old","previous_status":"current","selected":false,"turns":[]},
            {"agent_id":"writer","name":"写稿","session_id":writer,"profile_id":"primary-private","model":"sample",
                "previous_turn":"old","previous_status":"current","selected":true,"turns":["edit"]}
        ]
    });
    if extra {
        next(rt, &analyst, "edit", "worker", "co-work");
        next(rt, &writer, "final", "worker", "final-revision");
        plan["roles"][0]["turns"] = json!(["edit"]);
        plan["roles"][1]["turns"] = json!(["edit", "final"]);
    }
    doc["followups"] = json!([plan]);
    std::fs::write(&path, doc.to_string()).unwrap();
    (id, path, doc)
}

fn routed(rt: &Runtime, primary: AttemptReceipt, retry: AttemptReceipt) -> Target {
    let admin = chat(rt, "plan");
    rt.model_call("admin", Some("sample"), Some(&admin), Some("plan"))(attempt("other-plan", 1));
    end(rt, &admin, "plan");
    let worker = chat(rt, "original");
    rt.model_call("worker", Some("sample"), Some(&worker), Some("original"))(attempt(
        "other-receipt",
        1,
    ));
    end(rt, &worker, "original");
    rt.sessions
        .get(&worker)
        .unwrap()
        .write()
        .append(start("answer"));
    let emit = rt.model_call("worker", Some("sample"), Some(&worker), Some("answer"));
    emit(primary);
    emit(retry.clone());
    emit(retry); // duplicated event at the transcript/journal boundary
    end(rt, &worker, "answer");
    let Target::Team(id) = team(rt, &admin, &worker) else {
        unreachable!()
    };
    let file = rt.workspace_outer.join("teams").join(&id).join("team.json");
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    doc["followups"] = json!([{
        "id":"plan-route", "at":"2026-10-01T00:00:00Z", "admin_session":admin, "admin_turn":"plan",
        "roles":[{"agent_id":"writer","name":"撰稿","session_id":worker,"profile_id":"primary-private",
            "previous_turn":"original","previous_status":"current","selected":true,"turns":["answer"],
            "actions":{"answer":{"kind":"work"}}}]
    }]);
    std::fs::write(file, doc.to_string()).unwrap();
    Target::Team(id)
}

#[tokio::test]
async fn first_fallback_cost_is_separate_from_the_following_protocol_retry_even_at_the_same_model()
{
    let f = fixture();
    let rt = &f.runtime;
    let mut primary = attempt("req-a", 1);
    primary.route = AttemptRoute::Fallback;
    primary.status = AttemptStatus::Timeout;
    primary.usage.requested_model = Some("backup".into());
    primary.skipped_routes.push(aris_llm::SkippedRoute {
        model: "hidden-cold-route".into(),
        health: aris_llm::KeiHealth {
            state: aris_llm::KeiHealthState::Cooldown,
            reason: aris_llm::KeiFailure::RateLimit,
            http_status: Some(429),
            failures: 2,
            retry_after_secs: 10,
            last_failure_at_ms: 100,
        },
    });
    let mut retry = attempt("req-b", 2);
    retry.route = AttemptRoute::ProtocolRetry;
    let target = routed(rt, primary, retry);
    let (prepared, lookup) = prepare(rt, target, false, true).unwrap();
    let (rates, calls) = lookup.fetch_fixture().await;
    assert_eq!(calls.len(), 2);
    let report = prepared.finish(&rt.outer_home, rates);
    let p = &report.followups[0];
    let activity = &p.roles[0].activity;
    assert_eq!(p.admin_activity.turns[0].kind, "admin");
    assert_eq!(p.admin_activity.turns[0].id, "plan");
    assert_eq!(activity.turns.len(), 1);
    assert_eq!(activity.turns[0].kind, "work");
    assert_eq!(activity.turns[0].actual.billed_usd, Some(0.375));
    assert_eq!(activity.previous_models, ["sample"]);
    assert_eq!(activity.previous.as_ref().unwrap().attempts, 1);
    assert_eq!((p.workers.calls, p.workers.attempts), (1, 2));
    assert_eq!(activity.routes.len(), 2);
    let first = &activity.routes[0];
    assert_eq!(
        (first.route, first.model.as_deref()),
        (AttemptRoute::Fallback, Some("backup"))
    );
    assert_eq!(
        (
            first.skipped,
            first.timeouts,
            first.failed,
            first.extra_attempts
        ),
        (1, 1, 0, 0)
    );
    assert_eq!(first.cost.billed_usd, Some(0.125));
    let second = &activity.routes[1];
    assert_eq!(second.route, AttemptRoute::ProtocolRetry);
    assert_eq!(second.extra_attempts, 1);
    assert_eq!(second.cost.billed_usd, Some(0.25));
    assert_eq!(activity.extra.attempts, 1);
    assert_eq!(activity.extra.billed_usd, Some(0.25));
    assert_eq!(activity.extra.high_usd, None);
    assert_eq!(p.workers.billed_usd, Some(0.375));
    let wire = serde_json::to_string(&report).unwrap();
    for private in [
        "hidden-cold-route",
        "req-a",
        "req-b",
        "primary-private",
        "private-provider-id",
    ] {
        assert!(!wire.contains(private));
    }
}

#[tokio::test]
async fn a_metered_retry_remains_priced_when_the_failed_initial_attempt_lacks_counters() {
    let f = fixture();
    let rt = &f.runtime;
    let mut primary = attempt("req-a", 1);
    primary.status = AttemptStatus::Failed;
    primary.metered = false;
    primary.usage.input_tokens = None;
    primary.usage.output_tokens = None;
    let mut retry = attempt("req-b", 2);
    retry.route = AttemptRoute::ProtocolRetry;
    retry.usage.requested_model = Some("sample".into());
    retry.kei_request_id = None;
    let target = routed(rt, primary, retry);
    let (prepared, lookup) = prepare(rt, target, true, true).unwrap();
    let (rates, calls) = lookup.fetch_fixture().await;
    assert_eq!(calls.len(), 3);
    let report = prepared.finish(&rt.outer_home, rates);
    let p = &report.followups[0];
    let activity = &p.roles[0].activity;
    assert_eq!(activity.routes[0].failed, 1);
    assert_eq!(activity.routes[0].cost.billed_usd, Some(0.125));
    assert_eq!(activity.routes[0].cost.high_usd, None);
    assert_eq!(activity.routes[1].cost.billed_usd, None);
    assert_eq!(activity.extra.matched_attempts, 0);
    assert_eq!(activity.extra.billed_usd, None);
    assert_eq!(activity.extra.high_usd, Some(0.01));
    assert_eq!(p.workers.billed_usd, None);
    assert_eq!(p.workers.high_usd, None);
    assert_eq!(p.workers.input_tokens, None);
    assert_eq!(p.workers.priced_attempts, 1);
    assert_eq!(p.workers.matched_attempts, 1);
}

#[tokio::test]
async fn price_selected_and_skipped_from_separate_deliveries_and_reconcile_only_observed_turns() {
    let f = fixture();
    let rt = &f.runtime;
    let (id, path, _) = dispatch(rt, false);
    let saved = std::fs::read(&path).unwrap();
    let (snapshot, lookup) = prepare(rt, Target::Team(id.clone()), true, true).unwrap();
    let (rates, calls) = lookup.fetch_fixture().await;
    assert_eq!(calls.len(), 3); // One price, one status, one shared key lookup.
    let report = snapshot.finish(&rt.outer_home, rates);
    assert_eq!(report.totals.attempts, 6);
    assert_eq!(report.totals.billing, "partial");
    assert_eq!(report.followups.len(), 1);
    let p = &report.followups[0];
    assert_eq!(
        (p.selected.roles, p.selected.attempts, p.selected.low_usd),
        (1, 1, Some(0.01))
    );
    assert_eq!(
        (p.skipped.roles, p.skipped.calls, p.skipped.attempts),
        (1, 1, 2)
    );
    assert_eq!(
        (p.skipped.low_usd, p.skipped.high_usd),
        (Some(0.01), Some(0.02))
    );
    assert_eq!(
        (p.all.roles, p.all.usage_roles, p.all.priced_roles),
        (2, 2, 2)
    );
    assert_eq!((p.all.low_usd, p.all.high_usd), (Some(0.02), Some(0.03)));
    assert_eq!(p.admin.billed_usd, Some(0.125));
    assert_eq!(p.workers.billed_usd, Some(0.25));
    assert_eq!(p.workers.attempts, 1);
    assert_eq!(p.roles[1].actual.billed_usd, Some(0.25));
    assert_eq!(p.roles[0].actual.billed_usd, None);
    assert_eq!(p.roles[0].actual.attempts, 0);
    assert_eq!(p.roles[1].activity.turns[0].kind, "unknown");
    assert!(p.roles[1].activity.turns[0].links.is_empty());
    assert_eq!(p.roles[1].activity.extra.attempts, 0);
    assert_eq!(p.roles[1].activity.extra.billed_usd, None);
    let text = serde_json::to_string(&report).unwrap();
    for private in [
        "req-a",
        "req-b",
        "fixture-key",
        "primary-private",
        "old-one",
        "private-provider-id",
    ] {
        assert!(!text.contains(private));
    }
    let cold = Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let local = usage(cold, Target::Team(id), false, false).await.unwrap();
    assert_eq!(local.followups[0].all.high_usd, p.all.high_usd);
    assert_eq!(local.followups[0].workers.low_usd, Some(0.01));
    assert_eq!(local.followups[0].workers.billing, "off");
    assert_eq!(std::fs::read(path).unwrap(), saved);
}

#[tokio::test]
async fn co_work_extra_turns_and_reassigned_profiles_do_not_change_original_selection_or_past_prices(
) {
    let f = fixture();
    let rt = &f.runtime;
    let (id, path, mut doc) = dispatch(rt, true);
    let (snapshot, lookup) = prepare(rt, Target::Team(id.clone()), true, false).unwrap();
    let (rates, calls) = lookup.fetch_fixture().await;
    assert_eq!(calls.len(), 1);
    let original = snapshot.finish(&rt.outer_home, rates);
    let p = &original.followups[0];
    assert_eq!(
        (
            p.selected.roles,
            p.skipped.roles,
            p.workers.turns,
            p.workers.attempts
        ),
        (1, 1, 3, 3)
    );
    assert_eq!(p.workers.high_usd, Some(0.03));
    assert_eq!(p.roles[1].actual.turns, 2);
    assert!(!p.roles[0].selected);
    assert_eq!(p.roles[0].actual.attempts, 1);
    assert_eq!(p.roles[0].actual.input_tokens, Some(120));
    // Add a second follow-up without mutating the historical dispatch.
    let admin = doc["admin"]["session_id"].as_str().unwrap();
    let worker = doc["agents"][0]["session_id"].as_str().unwrap();
    next(rt, admin, "another", "admin", "new-admin");
    next(rt, worker, "another", "worker", "new-editor");
    let mut new = doc["followups"][0].clone();
    new["id"] = json!("plan-two");
    new["admin_turn"] = json!("another");
    new["roles"][0]["turns"] = json!([]);
    new["roles"][1]["turns"] = json!(["another"]);
    new["roles"][1]["previous_turn"] = json!("final");
    new["roles"][1]["fallback_models"] = json!(["unknown-rate"]);
    doc["followups"].as_array_mut().unwrap().push(new);
    std::fs::write(path, doc.to_string()).unwrap();
    let updated = usage(rt.clone(), Target::Team(id), false, false)
        .await
        .unwrap();
    assert_eq!(updated.followups[0].id, "plan-two");
    assert_eq!(updated.followups[0].workers.turns, 1);
    assert_eq!(updated.followups[0].all.usage_roles, 2);
    assert_eq!(updated.followups[0].all.priced_roles, 1);
    assert_eq!(updated.followups[0].all.high_usd, None);
    assert_eq!(updated.followups[0].skipped.high_usd, Some(0.02));
    assert_eq!(
        serde_json::to_value(&updated.followups[1]).unwrap(),
        serde_json::to_value(p).unwrap()
    );
}

#[tokio::test]
async fn missing_history_session_mismatch_and_duplicate_turns_never_turn_into_zero_cost() {
    let f = fixture();
    let rt = &f.runtime;
    let (id, path, mut doc) = dispatch(rt, false);
    let plan = &mut doc["followups"][0];
    plan["roles"][0]["previous_turn"] = Value::Null;
    plan["roles"][0]["previous_status"] = json!("new");
    plan["roles"][1]["turns"] = json!(["edit", "edit", "old", "removed"]);
    plan["admin_turn"] = json!("absent");
    std::fs::write(&path, doc.to_string()).unwrap();
    let (snapshot, lookup) = prepare(rt, Target::Team(id.clone()), true, true).unwrap();
    let (rates, _) = lookup.fetch_fixture().await;
    let report = snapshot.finish(&rt.outer_home, rates);
    let p = &report.followups[0];
    assert_eq!(p.all.usage_roles, 1);
    assert_eq!(p.all.high_usd, None);
    assert_eq!(p.selected.low_usd, Some(0.01));
    assert_eq!(p.skipped.low_usd, None);
    assert!(p.admin.incomplete && p.workers.incomplete);
    assert_eq!(p.workers.attempts, 1);
    assert_eq!(p.workers.matched_attempts, 1);
    assert_eq!(p.roles[1].activity.routes[0].cost.billed_usd, None);
    assert_eq!(p.roles[1].activity.routes[0].cost.high_usd, None);
    assert_eq!(p.workers.billed_usd, None);
    assert_eq!(p.workers.high_usd, None);
    doc["followups"][0]["roles"][1]["session_id"] = doc["agents"][1]["session_id"].clone();
    std::fs::write(path, doc.to_string()).unwrap();
    let report = usage(rt.clone(), Target::Team(id), false, false)
        .await
        .unwrap();
    assert_eq!(report.followups[0].selected.usage_roles, 0);
    assert_eq!(report.followups[0].workers.attempts, 0);
    assert!(report.followups[0].workers.incomplete);
}
