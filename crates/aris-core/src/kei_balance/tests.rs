use super::*;
use crate::{
    credentials::save_named_api_key, save_kei_config, tests::RuntimeFixture, KeiConfig,
    ModelFamily, ModelProfileConfig,
};
use serde_json::{json, Value};

fn fixture() -> RuntimeFixture {
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    let mut gateway = KeiConfig {
        profiles: vec![],
        ..Default::default()
    };
    for (id, model, key, url) in [
        ("first", "shared", "key-one", "https://kei-code.com/v1"),
        ("alias", "shared", "key-one", "https://kei-code.com"),
        ("second", "other", "key-one", "https://kei-code.com/v1/"),
        ("distinct", "shared", "key-two", "https://kei-code.com/v1"),
        (
            "third_party",
            "hidden",
            "external",
            "https://kei-code.com.example/v1",
        ),
        ("custom", "hidden", "custom", "https://kei-code.com/other"),
        ("missing", "hidden", "", "https://kei-code.com/v1"),
    ] {
        let mut profile = ModelProfileConfig::new(ModelFamily::Gpt, model);
        profile.id = id.to_string();
        let alias = format!("ARIS_KEY_BALANCE_FIXTURE_{id}");
        if !key.is_empty() {
            save_named_api_key(&rt.outer_home, &alias, key).unwrap();
        }
        profile.api_key_env = Some(alias);
        profile.base_url = Some(url.to_string());
        gateway.profiles.push(profile);
    }
    save_kei_config(&rt.outer_home, &gateway).unwrap();
    f
}

fn receipt() -> Value {
    json!({
        "object":"token_usage_summary","isValid":true,"is_active":true,"status":"active","unit":"USD",
        "group":"private-group","tokenName":"private-name","items":[{"planName":"private-plan"}],
        "remaining":0,"balance":0,"used":55,"unlimitedQuota":false,
        "quota":{"unit":"USD","unlimited":false,"limit":2,"remaining":1.2,"used":0.8},
        "wallet":{"unit":"USD","remaining":0,"used":55},
        "subscription":{"unit":"USD","remaining":6.5,"limit":10,"expires_at":1900000000},
        "expiresAt":2000000000
    })
}

#[test]
fn wallet_subscription_and_key_are_distinct_even_when_wallet_is_empty() {
    let mut source = receipt();
    let g = gateway::parse(200, &source).unwrap();
    assert_eq!(g.status, Status::Active);
    assert_eq!(g.wallet_usd, Some(0.));
    assert_eq!(g.key_remaining_usd, Some(1.2));
    assert_eq!(g.key_limit_usd, Some(2.));
    assert_eq!(g.expires_at.as_deref(), Some("2033-05-18T03:33:20+00:00"));
    let sub = g.subscription.unwrap();
    assert_eq!(sub.remaining_usd, 6.5);
    assert_eq!(sub.expires_at.as_deref(), Some("2030-03-17T17:46:40+00:00"));
    source["quota"]["remaining"] = json!(0);
    assert_eq!(
        gateway::parse(200, &source).unwrap().status,
        Status::Exhausted
    );
    source["unlimitedQuota"] = json!(true);
    source["quota"] = json!({"unlimited":true,"unit":"USD","limit":0,"remaining":0});
    source["subscription"] = Value::Null;
    let g = gateway::parse(200, &source).unwrap();
    assert_eq!(g.status, Status::Active);
    assert!(g.key_limit_usd.is_none() && g.key_remaining_usd.is_none() && g.subscription.is_none());
}

#[test]
fn only_definitive_receipts_disqualify_a_key() {
    let invalid = json!({"error":{"code":"invalid_api_key","type":"authentication_error","message":"private"}});
    assert_eq!(
        gateway::parse(401, &invalid).unwrap().status,
        Status::Invalid
    );
    assert!(gateway::parse(403, &invalid).is_none());
    assert!(gateway::parse(401, &json!({})).is_none());
    assert_eq!(
        gateway::parse(429, &Value::Null).unwrap().status,
        Status::RateLimited
    );
    for reason in ["账号已停用", "密钥已手动停用", "密钥已过期", "unknown"] {
        let body = json!({"isValid":false,"is_active":false,"unit":"USD","invalidMessage":reason});
        assert_eq!(
            gateway::parse(200, &body).map(|g| g.status),
            match reason {
                "密钥已过期" => Some(Status::Expired),
                "unknown" => None,
                _ => Some(Status::Disabled),
            }
        );
    }
    for (path, value) in [
        ("/quota/unit", json!("CNY")),
        ("/quota/limit", json!(0)),
        ("/quota/remaining", json!(-1)),
        ("/quota/unlimited", json!(true)),
        ("/wallet/remaining", Value::Null),
        ("/expiresAt", json!("bad")),
        ("/subscription/expires_at", json!(i64::MAX)),
    ] {
        let mut source = receipt();
        *source.pointer_mut(path).unwrap() = value;
        assert!(gateway::parse(200, &source).is_none());
    }
}

fn responses(keys: Vec<String>) -> std::future::Ready<Vec<Group>> {
    assert_eq!(keys, ["key-one", "key-two"]);
    let mut receipt = receipt();
    receipt["quota"]["remaining"] = json!(0);
    std::future::ready(vec![
        gateway::parse(200, &receipt).unwrap(),
        Group {
            status: Status::Unavailable,
            ..Default::default()
        },
    ])
}

async fn unexpected(_: Vec<String>) -> Vec<Group> {
    panic!("read-only/disabled/cached check issued a network query")
}

#[tokio::test]
async fn allowance_tracks_the_credential_across_models_and_stays_out_of_reports() {
    let f = fixture();
    let rt = &f.runtime;
    let mut config = LlmConfig {
        backend: LlmBackend::Kei,
        base_url: "https://kei-code.com/v1".into(),
        api_key: "key-one".into(),
        model: "shared".into(),
        ..Default::default()
    };
    let active = |keys: Vec<String>| {
        assert_eq!(keys, ["key-one", "key-two"]);
        let mut source = receipt();
        source["expiresAt"] = Value::Null;
        let capped = gateway::parse(200, &source).unwrap();
        source["unlimitedQuota"] = json!(true);
        source["quota"] = json!({"unlimited":true,"unit":"USD","limit":0,"remaining":0});
        std::future::ready(vec![capped, gateway::parse(200, &source).unwrap()])
    };
    let (_, disabled) = rt.balance_check(true, active).await.unwrap();
    assert!(disabled.allowance(&config).is_none());
    rt.set_kei_preflight(None, true).unwrap();
    let (report, checks) = rt.balance_check(true, active).await.unwrap();
    let first = checks.allowance(&config).unwrap();
    assert_eq!(first.bucket, 0);
    assert_eq!(first.remaining_usd, Some(1.2)); // Wallet $0, subscription $6.50.
    config.model = "other".into();
    config.base_url = "https://kei-code.com".into();
    assert!(checks.allowance(&config) == Some(first));
    config.model = "shared".into();
    config.api_key = "key-two".into();
    let other = checks.allowance(&config).unwrap();
    assert_ne!(other.bucket, first.bucket);
    assert!(other.remaining_usd.is_none());
    assert!(checks.blocked(&config).is_none());
    let (_, mut cached) = rt.balance_check(false, unexpected).await.unwrap();
    assert!(cached.allowance(&config) == Some(other));
    // Simulate a planner holding this result beyond its lifetime without sleeping.
    let state = cached.states.get_mut(&identity(&config).unwrap()).unwrap();
    state.allowance.as_mut().unwrap().1 = Instant::now();
    assert!(cached.allowance(&config).is_none());
    let public = serde_json::to_string(&report.unwrap()).unwrap();
    for hidden in ["bucket", "allowance", "private", "key-one", "key-two"] {
        assert!(!public.contains(hidden));
    }

    {
        let mut cache = rt.kei_balances.snapshot.lock();
        let snapshot = cache.as_mut().unwrap();
        snapshot.received -= FRESH;
        assert!(snapshot.decisions().allowance(&config).is_none());
    }
    config.backend = LlmBackend::DeepSeek;
    assert!(checks.allowance(&config).is_none());
    config.backend = LlmBackend::Kei;
    config.base_url = "https://kei-code.com.example/v1".into();
    assert!(checks.allowance(&config).is_none());
    config.base_url = "https://kei-code.com/v1".into();
    config.api_key = "replacement".into();
    assert!(checks.allowance(&config).is_none());
}

#[test]
fn allowance_requires_a_valid_active_key_cap_or_explicitly_unlimited_key() {
    let now = Instant::now();
    let mut group = gateway::parse(200, &receipt()).unwrap();
    for status in [
        Status::Unchecked,
        Status::Unavailable,
        Status::RateLimited,
        Status::Disabled,
        Status::Expired,
        Status::Invalid,
        Status::Exhausted,
    ] {
        group.status = status;
        assert!(group.allowance(0, now).is_none());
    }
    group.status = Status::Active;
    for expiry in ["invalid", "2000-01-01T00:00:00Z"] {
        group.expires_at = Some(expiry.into());
        assert!(group.allowance(0, now).is_none());
    }
    group.expires_at = None;
    for (left, limit) in [
        (None, Some(1.)),
        (Some(1.), None),
        (Some(0.), Some(1.)),
        (Some(-1.), Some(1.)),
        (Some(2.), Some(1.)),
        (Some(f64::NAN), Some(1.)),
        (Some(1.), Some(f64::INFINITY)),
    ] {
        group.key_remaining_usd = left;
        group.key_limit_usd = limit;
        assert!(group.allowance(0, now).is_none());
    }
}

#[tokio::test]
async fn groups_use_actual_credential_not_name_and_never_serialize_remote_metadata() {
    let f = fixture();
    let rt = &f.runtime;
    let first = rt.kei_balance().unwrap();
    assert_eq!(first.groups.len(), 2);
    assert_eq!(first.groups[0].profiles, ["first", "alias", "second"]);
    assert_eq!(first.groups[0].models, ["shared", "other"]);
    assert_eq!(first.groups[1].profiles, ["distinct"]);
    assert_eq!(first.groups[0].status, Status::Unchecked);
    assert!(!first.preflight && first.checked_at.is_none() && !first.stale);
    rt.balance_check(false, unexpected).await.unwrap();
    let (report, disabled) = rt.balance_check(true, responses).await.unwrap();
    assert!(disabled.states.is_empty());
    let public = serde_json::to_string(&report.unwrap()).unwrap();
    for secret in ["private", "key-one", "key-two", "ARIS_KEY_", "hidden"] {
        assert!(!public.contains(secret));
    }
    assert_eq!(
        rt.kei_balance().unwrap().groups[1].status,
        Status::Unavailable
    );
    let saved = rt.set_kei_preflight(None, true).unwrap();
    assert!(saved.preflight && saved.checked_at.is_none() && saved.revision.is_some());
    assert!(rt.set_kei_preflight(None, false).is_err());
    rt.balance_check(false, responses).await.unwrap();
    let (_, d) = rt.balance_check(false, unexpected).await.unwrap();
    let mut config = LlmConfig {
        backend: LlmBackend::Kei,
        base_url: "https://kei-code.com/v1".into(),
        api_key: "key-one".into(),
        ..Default::default()
    };
    assert!(d.blocked(&config).is_some());
    assert!(d.allowance(&config).is_none());
    config.api_key = "key-two".into();
    assert!(d.blocked(&config).is_none());
    assert!(d.allowance(&config).is_none());
    config.api_key = "key-one".into();
    config.base_url = "https://example.org/v1".into();
    assert!(d.blocked(&config).is_none());
    rt.kei_balances.snapshot.lock().as_mut().unwrap().received -= FRESH;
    assert!(rt.kei_balance().unwrap().stale);
    rt.balance_check(false, responses).await.unwrap();
    assert!(!rt.kei_balance().unwrap().stale);
}

#[tokio::test]
async fn changing_key_or_preference_during_a_check_discards_the_result() {
    let f = fixture();
    let rt = &f.runtime;
    let pref = rt.set_kei_preflight(None, true).unwrap();
    rt.balance_check(false, responses).await.unwrap();
    let result = rt
        .balance_check(true, |keys| {
            std::fs::write(
                rt.outer_home
                    .join("credentials.d/ARIS_KEY_BALANCE_FIXTURE_first"),
                "replacement",
            )
            .unwrap();
            responses(keys)
        })
        .await;
    assert!(result.is_err());
    let after = rt.kei_balance().unwrap();
    assert!(after.checked_at.is_none() && after.groups.len() == 3);
    let result = rt
        .balance_check(false, |keys| {
            rt.set_kei_preflight(pref.revision.as_deref(), false)
                .unwrap();
            std::future::ready(vec![Group::default(); keys.len()])
        })
        .await;
    assert!(result.is_err());
    assert!(!rt.kei_balance().unwrap().preflight);
    rt.balance_check(false, unexpected).await.unwrap();
}

#[tokio::test]
async fn settings_persist_per_workspace_but_balances_do_not_and_concurrent_refreshes_coalesce() {
    let f = fixture();
    let rt = &f.runtime;
    rt.set_kei_preflight(None, true).unwrap();
    let (a, b) = tokio::join!(biased;
        rt.balance_check(true, |keys| async move {
            tokio::task::yield_now().await;
            responses(keys).await
        }),
        rt.balance_check(true, unexpected),
    );
    let first = a.unwrap().0.unwrap();
    let second = b.unwrap().0.unwrap();
    assert_eq!(first.checked_at, second.checked_at);
    assert!(first.checked_at.is_some());
    let again = Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let saved = again.kei_balance().unwrap();
    assert!(saved.preflight && saved.checked_at.is_none());
    let path = rt.workspace_root.join("another");
    std::fs::create_dir(&path).unwrap();
    let other = Runtime::open_for_inspection(rt.config.clone(), path).unwrap();
    assert!(!other.kei_balance().unwrap().preflight);
    again
        .set_kei_preflight(saved.revision.as_deref(), false)
        .unwrap();
    assert!(rt.kei_balance().unwrap().checked_at.is_none());
    rt.balance_check(false, unexpected).await.unwrap();
    let bytes = std::fs::read(rt.project_memory.home().join("budget/kei-preflight.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        2
    );
}
