//! Exercise the same lookup and report builder with a local KEI protocol peer.
use super::*;
use crate::KeiConfig;
use crate::{
    kei::{ModelFamily, ModelProfileConfig},
    tests::RuntimeFixture,
};
use aris_llm::{AttemptReceipt, AttemptRoute, AttemptStatus};
use serde_json::json;

fn fixture(second_key: bool) -> RuntimeFixture {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut profiles = vec![];
    for (id, model, key) in [
        ("private-profile", "alpha", "fixture-key"),
        (
            "backup",
            "beta",
            if second_key {
                "second-key"
            } else {
                "fixture-key"
            },
        ),
    ] {
        let mut profile = ModelProfileConfig::new(ModelFamily::Gpt, model);
        let reference = format!("ARIS_KEY_{}", uuid::Uuid::new_v4().simple());
        profile.id = id.into();
        profile.base_url = Some("https://kei-code.com/v1".into());
        profile.api_key_env = Some(reference.clone());
        crate::credentials::save_named_api_key(&rt.outer_home, &reference, key).unwrap();
        profiles.push(profile);
    }
    profiles[0].fallback_profile_ids.push("backup".into());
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

fn attempt(id: &str, n: u32) -> AttemptReceipt {
    AttemptReceipt {
        usage: serde_json::from_value(json!({
            "protocol":"responses", "model":"upstream",
            "requested_model": if n == 1 {"alpha"} else {"beta"},
            "reported_model":"upstream", "request_id":"different-provider-header",
            "input_tokens":80, "output_tokens":10, "cache_read_tokens":5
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
        kei_request_id: Some(id.to_owned()),
        skipped_routes: vec![],
    }
}

fn turn(name: &str) -> RefreshTurn {
    RefreshTurn {
        agent_id: name.into(),
        session_id: format!("session-{name}"),
        turn_id: format!("turn-{name}"),
        name: name.into(),
        profile_id: "private-profile".into(),
    }
}

fn batch(rt: &Runtime, names: &[&str]) -> queue::Queue {
    let items: Vec<_> = names
        .iter()
        .map(|name| {
            json!({
                "team_id":name,"name":name,"revision":"a".repeat(64),
                "roles":1,"high_usd":0.5,"status":"completed","message":""
            })
        })
        .collect();
    let mut q: queue::Queue = serde_json::from_value(json!({
        "id":uuid::Uuid::new_v4().to_string(),"workspace":rt.workspace_root,"memory_id":"test",
        "latest_updated_at":"t","created_at":"t1","updated_at":"t2","items":items,
        "concurrency":2,"high_usd":0.5*names.len() as f64,"budget_usd":1.0,"status":"completed"
    }))
    .unwrap();
    for name in names {
        let observed = turn(name);
        q.accounting.insert(
            name.to_string(),
            Scope {
                plan: vec![Baseline {
                    agent_id: observed.agent_id.clone(),
                    session_id: observed.session_id.clone(),
                    name: name.to_string(),
                    model: Some("alpha".into()),
                    planned: Counts {
                        calls: 1,
                        attempts: 1,
                        input_tokens: Some(60),
                        output_tokens: Some(15),
                        cache_read_tokens: Some(3),
                    },
                    high_usd: Some(0.5),
                }],
                turns: Some(vec![observed]),
            },
        );
    }
    q
}

fn record(rt: &Runtime, name: &str, requests: &[(&str, u32)]) {
    let turn = turn(name);
    let emit = rt.model_call(
        "worker",
        Some("alpha"),
        Some(&turn.session_id),
        Some(&turn.turn_id),
    );
    for (id, n) in requests {
        emit(attempt(id, *n));
    }
}

#[tokio::test]
async fn compares_the_dispatch_quote_with_only_its_own_worker_attempts() {
    let fixture = fixture(false);
    let rt = &fixture.runtime;
    record(rt, "a", &[("req-a", 1), ("req-b", 2)]);
    rt.model_call("worker", None, Some("session-a"), Some("later"))(attempt("req-a", 1));
    rt.model_call("reviewer", None, Some("session-a"), Some("turn-a"))(attempt("req-a", 1));
    let q = batch(rt, &["a"]);
    let (local, lookup) = collect::prepare(rt, q.clone(), false).unwrap();
    assert!(!lookup.needed());
    let local = local.finish(&gateway::Rates::default()).unwrap();
    assert_eq!(local.totals.planned.input_tokens, Some(60));
    assert_eq!(local.totals.actual.input_tokens, Some(160));
    assert_eq!(local.totals.actual.cache_read_tokens, Some(10));
    assert_eq!(
        (local.totals.actual.calls, local.totals.actual.attempts),
        (1, 2)
    );
    assert_eq!(local.totals.billing_attempts, 2);
    assert_eq!(local.totals.billed_usd, None);
    assert!(!local.incomplete);
    let (prepared, lookup) = collect::prepare(rt, q, true).unwrap();
    let (rates, requests) = lookup.fetch_fixture().await;
    assert_eq!(
        requests,
        vec![
            ("/api/status".into(), None),
            ("/api/log/token".into(), Some("Bearer fixture-key".into())),
        ]
    );
    let report = prepared.finish(&rates).unwrap();
    assert_eq!(report.teams[0].lanes[0].models, ["alpha", "beta"]);
    assert_eq!(report.totals.billed_usd, Some(0.375));
    assert_eq!(report.totals.delta_usd, Some(-0.125));
    assert_eq!(report.totals.matched_attempts, 2);
    for json in [
        serde_json::to_string(&report),
        serde_json::to_string(&local),
    ] {
        let json = json.unwrap();
        for private in [
            "req-a",
            "req-b",
            "fixture-key",
            "private-profile",
            "turn-a",
            "session-a",
            "different-provider-header",
        ] {
            assert!(!json.contains(private), "{private}");
        }
    }
}

#[tokio::test]
async fn backup_key_is_independent_and_unmatched_attempts_cannot_lower_the_bill() {
    let fixture = fixture(true);
    let rt = &fixture.runtime;
    record(rt, "a", &[("req-a", 1), ("other-key", 2)]);
    record(rt, "b", &[("req-b", 1)]);
    let (prepared, lookup) = collect::prepare(rt, batch(rt, &["a", "b"]), true).unwrap();
    let (rates, requests) = lookup.fetch_fixture().await;
    assert_eq!(requests.len(), 3);
    assert!(requests.contains(&("/api/log/token".into(), Some("Bearer second-key".into()))));
    let report = prepared.finish(&rates).unwrap();
    assert_eq!(report.teams[0].lanes[0].billing, "partial");
    assert_eq!(report.teams[0].totals.billed_usd, None);
    assert_eq!(report.teams[1].totals.delta_usd, Some(-0.25));
    assert_eq!(report.totals.billed_usd, Some(0.25));
    assert_eq!(
        (report.totals.billed_roles, report.totals.matched_attempts),
        (1, 2)
    );
    assert_eq!(report.totals.delta_usd, None);
}

#[tokio::test]
async fn omissions_and_request_collisions_do_not_produce_a_full_charge_or_savings() {
    let fixture = fixture(false);
    let rt = &fixture.runtime;
    for name in ["a", "b"] {
        record(rt, name, &[("req-a", 1)]);
    }
    record(rt, "c", &[("req-b", 2)]);
    let mut q = batch(rt, &["a", "b", "c", "d", "e"]);
    q.accounting.get_mut("d").unwrap().turns = None;
    q.accounting.get_mut("e").unwrap().turns = Some(vec![]);
    q.items[4].status = "skipped".into();
    let (prepared, lookup) = collect::prepare(rt, q, true).unwrap();
    let (rates, _) = lookup.fetch_fixture().await;
    let report = prepared.finish(&rates).unwrap();
    assert!(report.incomplete);
    assert_eq!(report.totals.billing_attempts, 1);
    assert_eq!(report.totals.billed_usd, None);
    assert_eq!(report.totals.delta_usd, None);
    assert_eq!(report.teams[2].lanes[0].status, "partial");
    assert_eq!(report.teams[2].lanes[0].matched_attempts, 1);
    assert_eq!(report.teams[3].lanes[0].status, "missing");
    assert_eq!(report.teams[4].lanes[0].status, "not_started");
    assert_eq!(report.totals.actual.input_tokens, None);
}

#[test]
fn legacy_batches_are_explicitly_untracked_and_duplicate_turns_are_rejected() {
    let fixture = fixture(false);
    let rt = &fixture.runtime;
    let mut q = batch(rt, &["a"]);
    assert!(serde_json::to_value(&q)
        .unwrap()
        .get("accounting")
        .is_none());
    q.accounting
        .get_mut("a")
        .unwrap()
        .turns
        .as_mut()
        .unwrap()
        .push(turn("a"));
    assert!(collect::prepare(rt, q.clone(), false).is_err());
    q.accounting.clear();
    let (prepared, lookup) = collect::prepare(rt, q, true).unwrap();
    assert!(!lookup.needed());
    let report = prepared.finish(&gateway::Rates::default()).unwrap();
    assert!(report.incomplete && report.teams[0].lanes.is_empty());
    assert_eq!(report.totals.roles, 1);
    assert_eq!(report.totals.verified_roles, 0);
    assert_eq!(report.totals.high_usd, Some(0.5));
    assert_eq!(report.totals.billed_usd, None);
    assert_eq!(report.totals.actual.input_tokens, None);
}

fn selected(rt: &Runtime, names: &[&str]) -> queue::Queue {
    let mut q = batch(rt, names);
    q.budget_usd = None;
    q
}

#[tokio::test]
async fn retries_share_one_lookup_but_keep_their_own_turns_and_quotes() {
    let fixture = fixture(false);
    let rt = &fixture.runtime;
    let mut original = selected(rt, &["a"]);
    original.status = "partial".into();
    original.items[0].status = "failed".into();
    let mut retry = selected(rt, &["a"]);
    retry.resumed_from = Some(original.id.clone());
    retry
        .accounting
        .get_mut("a")
        .unwrap()
        .turns
        .as_mut()
        .unwrap()[0]
        .turn_id = "retry".into();
    let queues = vec![original, retry];
    record(rt, "a", &[("req-a", 1)]);
    let initial = Group::prepare(rt, queues.clone(), false)
        .unwrap()
        .signature()
        .unwrap();
    rt.model_call("worker", Some("alpha"), Some("session-a"), Some("retry"))(attempt("req-b", 1));

    let local = Group::prepare(rt, queues.clone(), false).unwrap();
    assert!(!local.lookup.needed());
    let signature = local.signature().unwrap();
    assert_ne!(initial, signature);
    let (_, local) = local.finish().await.unwrap();
    let local = local.unwrap();
    assert_eq!(local.billed_usd, None);
    assert_eq!(local.actual.input_tokens, Some(160));
    assert_eq!(local.actual.attempts, 2);
    let group = Group::prepare(rt, queues.clone(), true).unwrap();
    assert_eq!(signature, group.signature().unwrap());
    let (batches, lookup) = group.ready();
    let (rates, requests) = lookup.fetch_fixture().await;
    assert_eq!(
        requests,
        vec![
            ("/api/status".into(), None),
            ("/api/log/token".into(), Some("Bearer fixture-key".into())),
        ]
    );
    let (reports, totals) = Group::combine(batches, &rates).unwrap();
    let totals = totals.unwrap();
    assert_eq!(reports[0].id, queues[0].id);
    assert_eq!(reports[1].id, queues[1].id);
    assert_eq!(reports[0].totals.billed_usd, Some(0.125));
    assert_eq!(reports[1].totals.billed_usd, Some(0.25));
    assert_eq!(totals.actual, local.actual);
    assert_eq!(totals.billed_roles, 2);
    assert_eq!(totals.billed_usd, Some(0.375));
    assert_eq!(totals.high_usd, Some(1.));
    assert_eq!(totals.delta_usd, Some(-0.625));
    let json = serde_json::to_string(&(signature, reports, totals)).unwrap();
    for private in [
        "req-a",
        "req-b",
        "fixture-key",
        "private-profile",
        "session-a",
    ] {
        assert!(!json.contains(private), "{private}");
    }
}

#[tokio::test]
async fn repeated_ids_across_batches_disqualify_both_claims_and_keep_partial_totals() {
    let fixture = fixture(false);
    let rt = &fixture.runtime;
    record(rt, "a", &[("req-a", 1)]);
    record(rt, "b", &[("ambiguous", 1)]);
    record(rt, "c", &[("ambiguous", 1)]);
    record(rt, "d", &[("req-b", 2)]);
    let mut first = selected(rt, &["a", "b"]);
    // An ID seen on an unavailable route must still disqualify the other owner.
    first
        .accounting
        .get_mut("b")
        .unwrap()
        .turns
        .as_mut()
        .unwrap()[0]
        .profile_id = "gone".into();
    let second = selected(rt, &["c", "d"]);
    let mut legacy = selected(rt, &["e"]);
    legacy.accounting.clear();
    legacy.high_usd = None;
    legacy.items[0].high_usd = None;
    let (batches, lookup) = Group::prepare(rt, vec![first, second, legacy], true)
        .unwrap()
        .ready();
    let (rates, requests) = lookup.fetch_fixture().await;
    assert_eq!(requests.len(), 2);
    let (reports, totals) = Group::combine(batches, &rates).unwrap();
    let totals = totals.unwrap();
    assert_eq!(reports[0].teams[1].totals.billing_attempts, 0);
    assert_eq!(reports[1].teams[0].totals.billing_attempts, 0);
    assert_eq!(reports[1].teams[1].lanes[0].billing, "partial");
    assert!(reports[1].incomplete && reports[2].incomplete);
    assert_eq!(
        (totals.roles, totals.started_roles, totals.verified_roles),
        (5, 4, 3)
    );
    assert_eq!(totals.actual.attempts, 4);
    assert_eq!(totals.actual.input_tokens, None);
    assert_eq!(totals.planned.input_tokens, None);
    assert_eq!((totals.billing_attempts, totals.matched_attempts), (2, 2));
    assert_eq!(totals.billed_roles, 1);
    assert_eq!(totals.billed_usd, Some(0.125));
    assert_eq!(totals.high_usd, None);
    assert_eq!(totals.delta_usd, None);
}

#[tokio::test]
async fn no_settled_batches_give_no_usage_and_invalid_scopes_are_rejected() {
    let fixture = fixture(false);
    let rt = &fixture.runtime;
    let empty = Group::prepare(rt, vec![], true).unwrap();
    assert!(!empty.lookup.needed());
    let (reports, totals) = empty.finish().await.unwrap();
    assert!(reports.is_empty() && totals.is_none());
    let first = selected(rt, &["a"]);
    // Distinct batches, same physical turn.
    assert!(Group::prepare(rt, vec![first.clone(), selected(rt, &["a"])], false).is_err());
    let mut repeated = selected(rt, &["b"]);
    repeated.id = first.id.clone();
    assert!(Group::prepare(rt, vec![first.clone(), repeated], false).is_err());
    let mut foreign = first.clone();
    foreign.workspace.push_str("-other");
    let mut active = first.clone();
    active.status = "stopping".into();
    let mut unselected = first;
    unselected.items[0].selected = false;
    for invalid in [foreign, active, unselected, batch(rt, &["b"])] {
        assert!(Group::prepare(rt, vec![invalid], false).is_err());
    }
}
