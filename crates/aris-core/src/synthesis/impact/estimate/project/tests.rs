use super::super::{pricing, reference};
use super::*;
use crate::{
    tests::RuntimeFixture, EventEnvelope, EventStore, KeiConfig, ModelFamily, ModelProfileConfig,
};
use chrono::TimeDelta;
use serde_json::{json, Value};

fn now() -> DateTime<Utc> {
    "2026-07-20T01:05:00Z".parse().unwrap()
}

fn payload(rt: &Runtime, call: &str, n: u32, invoice: &str) -> Value {
    let model = if n == 1 { "alpha" } else { "beta" };
    json!({
        "workspace":rt.workspace_root.canonicalize().unwrap(), "session_id":null,
        "stage":"planner","profile_id":"private-profile",
        "usage":{"protocol":"responses","model":"upstream","requested_model":model,
            "reported_model":"upstream","input_tokens":100,"output_tokens":5,
            "cache_read_tokens":64,"request_id":"private-provider-id"},
        "transport":{"call_id":call,"attempt":n,"assigned_model":"alpha",
            "route": if n==1 {"primary"} else {"fallback"},"status":"success","elapsed_ms":22,
            "metered":true,"kei_gateway":true,"kei_request_id":invoice}
    })
}

fn record(rt: &Runtime, time: DateTime<Utc>, data: Value) {
    let kind = if data["transport"]["metered"] == false {
        "model.attempt"
    } else {
        "model.usage"
    };
    let mut event = EventEnvelope::new(kind, data);
    event.occurred_at = time;
    rt.events.append(event).unwrap();
}
fn local(rt: &Runtime, days: u8) -> Report {
    Snapshot::read(rt, days, now())
        .unwrap()
        .finish(None)
        .unwrap()
}

#[test]
fn project_totals_partition_physical_attempts_across_midnight_and_archive() {
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    let chat = rt.sessions.create();
    let sid = chat.read().id.clone();
    chat.write().rename("周报");
    chat.write().archived = true;
    let mut first = payload(rt, "call-one", 1, "first-id");
    first["session_id"] = json!(sid);
    first["stage"] = json!("chat");
    first["transport"]["status"] = json!("timeout");
    first["transport"]["metered"] = json!(false);
    first["usage"] = json!({"protocol":"responses","model":"alpha","requested_model":"alpha"});
    let mut retry = payload(rt, "call-one", 2, "second-id");
    retry["stage"] = json!("chat");
    retry["session_id"] = json!(sid);
    record(rt, now() - TimeDelta::hours(2), first);
    record(rt, now(), retry.clone());
    record(rt, now(), retry.clone());
    let mut foreign = retry;
    foreign["workspace"] = json!(rt.outer_home);
    foreign["transport"]["call_id"] = json!("different-project");
    record(rt, now(), foreign);
    let mut review = payload(rt, "review", 1, "third-id");
    review["session_id"] = json!(sid);
    review["stage"] = json!("reviewer");
    record(rt, now(), review);
    record(
        rt,
        now() - TimeDelta::days(7),
        payload(rt, "background", 1, "fourth-id"),
    );
    let all = local(rt, 0);
    assert_eq!(
        (all.totals.calls, all.totals.attempts, all.totals.successful),
        (3, 4, 3)
    );
    assert_eq!(
        (
            all.totals.elapsed_ms,
            all.totals.timeouts,
            all.totals.retries,
            all.totals.fallbacks
        ),
        (88, 1, 1, 1)
    );
    assert_eq!(
        (
            all.totals.input_tokens,
            all.totals.output_tokens,
            all.totals.cache_read_tokens
        ),
        (300, 15, 192)
    );
    assert_eq!(
        (
            all.totals.token_samples,
            all.totals.cache_samples,
            all.totals.billing_attempts
        ),
        (3, 3, 4)
    );
    assert_eq!(all.conversations.len(), 2);
    let c = &all.conversations[0];
    assert_eq!(c.id.as_deref(), Some(sid.as_str()));
    assert!(c.archived && c.lanes.len() == 2);
    assert_eq!(c.lanes[0].models, ["alpha", "beta"]);
    assert_eq!(c.lanes[1].stage, "reviewer");
    assert_eq!(all.models[0].reported, ["upstream"]);
    assert_eq!(all.models[1].name, "beta");
    assert_eq!(all.models[1].totals.calls, 1);
    assert_eq!(all.daily.len(), 3);
    let week = local(rt, 7);
    assert_eq!(week.daily.len(), 2);
    assert_eq!(week.totals.attempts, 3);
    let today = local(rt, 1);
    assert_eq!(
        (
            today.totals.calls,
            today.totals.attempts,
            today.totals.retries
        ),
        (2, 2, 1)
    );
    assert!(!today.incomplete);
    assert_eq!(today.snapshot, local(rt, 1).snapshot);
    assert_ne!(today.snapshot, week.snapshot);
    let raw = json!(all).to_string();
    for hidden in [
        "private-provider-id",
        "private-profile",
        "call-one",
        "first-id",
        "second-id",
        "third-id",
    ] {
        assert!(!raw.contains(hidden), "{hidden}");
    }
}

#[test]
fn gaps_legacy_rows_conflicting_duplicates_and_unsafe_labels_do_not_create_charges() {
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    let mut old = payload(rt, "old", 1, "private");
    old.as_object_mut().unwrap().remove("transport");
    record(rt, now(), old);
    let mut conflict = payload(rt, "same", 1, "ambiguous");
    record(rt, now(), conflict.clone());
    conflict["usage"]["output_tokens"] = json!(17);
    record(rt, now(), conflict);
    let mut gap = payload(rt, "gap", 2, "req-b");
    gap["usage"]["requested_model"] = json!("sk-secret");
    gap["usage"]["reported_model"] = json!("https://example.org/?private");
    gap["usage"]["cache_read_tokens"] = json!(101);
    gap["transport"]["kei_gateway"] = json!(false);
    gap["session_id"] = json!("not-this-project-private");
    gap["stage"] = json!("worker");
    record(rt, now(), gap);
    let r = local(rt, 7);
    assert!(r.incomplete);
    assert_eq!(r.legacy_records, 1);
    assert_eq!(
        (
            r.totals.attempts,
            r.totals.cache_samples,
            r.totals.billing_attempts
        ),
        (1, 0, 0)
    );
    assert_eq!(r.conversations[0].kind, "unassigned");
    assert!(r.models[0].reported.is_empty());
    let text = json!(r).to_string();
    for hidden in ["sk-secret", "https://", "private", "ambiguous"] {
        assert!(!text.contains(hidden));
    }
}

fn profiles(rt: &Runtime) {
    let key = format!("ARIS_KEY_{}", uuid::Uuid::new_v4().simple());
    crate::credentials::save_named_api_key(&rt.outer_home, &key, "fixture-key").unwrap();
    let mut primary = ModelProfileConfig::new(ModelFamily::Gpt, "alpha");
    primary.id = "private-profile".into();
    primary.api_key_env = Some(key);
    primary.base_url = Some("https://kei-code.com/v1".into());
    let mut backup = primary.clone();
    backup.id = "backup".into();
    backup.model = "beta".into();
    primary.fallback_profile_ids.push("backup".into());
    crate::save_kei_config(
        &rt.outer_home,
        &KeiConfig {
            profiles: vec![primary, backup],
            ..Default::default()
        },
    )
    .unwrap();
    let prices=pricing::parse(&serde_json::to_vec(&json!({
        "success":true,"group_ratio":{"standard":1},
        "data":[{"model_name":"alpha","quota_type":1,"model_price":0.08,"enable_groups":["standard"]}]
    })).unwrap()).unwrap();
    reference::store(&rt.outer_home, Utc::now(), &prices).unwrap();
}

#[tokio::test]
async fn local_prices_and_one_optional_key_lookup_cover_actual_routes_and_unique_charges() {
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    profiles(rt);
    record(rt, now(), payload(rt, "co", 1, "req-a"));
    record(rt, now(), payload(rt, "co", 2, "req-b"));
    let mut no_key = payload(rt, "legacy", 1, "other-key");
    no_key["profile_id"] = Value::Null;
    record(rt, now(), no_key);
    record(rt, now(), payload(rt, "same-id", 1, "ambiguous"));
    record(
        rt,
        now() - TimeDelta::days(14),
        payload(rt, "beyond-window", 1, "ambiguous"),
    );
    let snapshot = Snapshot::read(rt, 7, now()).unwrap();
    let primary = local(rt, 7);
    assert_eq!(primary.totals.priced_attempts, 3);
    assert_eq!(primary.totals.high_usd, Some(0.24));
    assert_eq!(primary.totals.billing_attempts, 2);
    assert_eq!(primary.totals.billed_usd, None);
    let (lookup, unconfigured) = snapshot.lookup(rt);
    assert!(unconfigured.is_empty());
    let (rates, requests) = lookup.fetch_fixture().await;
    assert_eq!(requests.len(), 2);
    assert!(requests.contains(&("/api/log/token".into(), Some("Bearer fixture-key".into()))));
    let charged = snapshot
        .finish(Some(&Billing {
            rates,
            unconfigured,
        }))
        .unwrap();
    assert_eq!(primary.snapshot, charged.snapshot);
    assert_eq!(charged.totals.matched_attempts, 2);
    assert_eq!(charged.totals.billed_usd, Some(0.375));
    assert_eq!(charged.models[0].totals.billed_usd, Some(0.125));
    assert_eq!(charged.models[1].totals.billed_usd, Some(0.25));
    assert_eq!(charged.conversations[0].totals.billed_usd, Some(0.375));
    assert_eq!(charged.daily[0].totals.billed_usd, Some(0.375));
    assert!(!json!(charged).to_string().contains("fixture-key"));
}

#[tokio::test]
async fn protocol_retries_follow_their_route_and_account_errors_stay_distinct() {
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    profiles(rt);
    for (n, route, model, invoice) in [
        (1, "primary", "alpha", "req-a"),
        (2, "protocol_retry", "alpha", "unmatched"),
        (3, "fallback", "beta", "req-b"),
        (4, "protocol_retry", "beta", "retired-key"),
    ] {
        let mut item = payload(rt, "one-call", n, invoice);
        item["transport"]["route"] = json!(route);
        item["usage"]["requested_model"] = json!(model);
        if n == 4 {
            item["profile_id"] = json!("retired");
        }
        record(rt, now(), item);
    }
    let snapshot = Snapshot::read(rt, 7, now()).unwrap();
    let local = snapshot.finish(None).unwrap();
    assert_eq!(
        (
            local.totals.calls,
            local.totals.retries,
            local.totals.fallbacks
        ),
        (1, 3, 2)
    );
    assert_eq!(local.totals.unconfigured_attempts, 0);
    assert_eq!(local.totals.unavailable_attempts, 0);
    let (lookup, unconfigured) = snapshot.lookup(rt);
    assert_eq!(unconfigured, HashSet::from(["retired-key".to_string()]));
    let mut billing = Billing {
        unconfigured,
        ..Default::default()
    };
    let offline = snapshot.finish(Some(&billing)).unwrap();
    assert_eq!(offline.totals.unavailable_attempts, 3);
    assert_eq!(offline.totals.unconfigured_attempts, 1);
    assert!(offline.totals.billed_usd.is_none());
    billing.rates = lookup.fetch_fixture().await.0;
    let checked = snapshot.finish(Some(&billing)).unwrap();
    assert_eq!(checked.totals.billing_attempts, 4);
    assert_eq!(checked.totals.matched_attempts, 2);
    assert_eq!(checked.totals.unavailable_attempts, 0);
    assert_eq!(checked.totals.unconfigured_attempts, 1);
    assert_eq!(checked.models[1].name, "beta");
    assert_eq!(checked.models[1].totals.fallbacks, 2);
    assert_eq!(checked.models[1].totals.unconfigured_attempts, 1);
    assert_eq!(checked.daily[0].totals.unconfigured_attempts, 1);
    assert_eq!(
        checked.conversations[0].lanes[0]
            .totals
            .unconfigured_attempts,
        1
    );
    assert!(!json!(checked).to_string().contains("retired"));
}

#[tokio::test]
async fn project_read_is_local_and_billing_rejects_changed_scope_without_a_key() {
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    let empty = usage(rt.clone(), 0, false, None).await.unwrap();
    assert_eq!(empty.totals.attempts, 0);
    assert!(empty.conversations.is_empty());
    let mut item = payload(rt, "new", 1, "req-a");
    item["profile_id"] = Value::Null;
    record(rt, Utc::now(), item);
    assert!(usage(rt.clone(), 0, true, Some(empty.snapshot))
        .await
        .is_err());
    assert!(usage(rt.clone(), 31, false, None).await.is_err());
    let local = usage(rt.clone(), 0, false, None).await.unwrap();
    assert!(usage(rt.clone(), 1, true, Some(local.snapshot.clone()))
        .await
        .is_err());
    let checked = usage(rt.clone(), 0, true, Some(local.snapshot.clone()))
        .await
        .unwrap();
    assert_eq!(checked.snapshot, local.snapshot);
    assert_eq!(checked.totals.billed_usd, None);
    assert!(checked.with_billing);
}
