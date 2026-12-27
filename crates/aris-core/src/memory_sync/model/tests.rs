use super::*;
use crate::{synthesis::impact::estimate::store_fixture_prices, tests::RuntimeFixture};
use serde_json::json;

const KEY: &str = "memory-local-test-credential";
const MODEL: &str = "memory-model";
const ID: &str = "memory-test";

fn prices(rt: &Runtime, hours: i64) {
    store_fixture_prices(
        &rt.outer_home,
        chrono::Utc::now() - chrono::TimeDelta::hours(hours),
        json!({
            "success":true, "group_ratio":{"basic":0.5,"fast":1.5},
            "data":[{"model_name":MODEL,"quota_type":0,"model_ratio":1,
                "completion_ratio":4,"cache_ratio":0,"create_cache_ratio":3,"enable_groups":["basic","fast"]}]
        }),
    );
}

pub(in crate::memory_sync) fn configure(rt: &Runtime) {
    let credential = format!(
        "ARIS_KEY_MEMORY_{}",
        uuid::Uuid::new_v4().simple().to_string().to_uppercase()
    );
    crate::credentials::save_named_api_key(&rt.outer_home, &credential, KEY).unwrap();
    let mut p = crate::ModelProfileConfig::new(crate::ModelFamily::Deepseek, MODEL);
    p.id = ID.into();
    p.name = "复核模型".into();
    p.base_url = Some("https://kei-code.com/v1".into());
    p.api_key_env = Some(credential);
    p.max_tokens = Some(8192);
    let config = KeiConfig {
        profiles: vec![p],
        ..Default::default()
    };
    crate::save_kei_config(&rt.outer_home, &config).unwrap();
    prices(rt, 0);
}

fn packet() -> Value {
    json!({
        "current":{"version":2,"title":"试验周期","content":"延长至 28 天"},
        "previous":[{"version":1,"title":"试验周期","content":"14 天"}],
        "evidence":[
            {"id":"A1","kind":"answer","role":"研究员","conversation":"方案","version":1,"relation":"cited","text":"周期 14 天"},
            {"id":"D1","kind":"delivery","role":"编辑","conversation":"数据组","versions":[1],"relation":"downstream","files":["简报.md"]}
        ],
        "scientific":false, "omitted":0
    })
}

fn recommendation() -> Value {
    json!({"summary":"观察周期已延长至 28 天。","checks":[
        {"id":"A1","reason":"旧答复使用 14 天。","action":"按 28 天重算随访日。"},
        {"id":"D1","reason":"简报属于下游交付。","action":"核实简报中的观察截止日。"}
    ]})
}

#[test]
fn only_grounded_chinese_checks_reach_the_report() {
    let run = |body: Value| report(&body.to_string(), &packet(), KEY);
    let good = recommendation();
    let parsed = run(good.clone()).unwrap();
    assert_eq!(parsed.checks.len(), 2);
    assert_eq!(parsed.checks[1].id, "D1");
    let text = parsed.text;
    for part in [
        "研究员",
        "编辑",
        "下游交付（v1 → v2）",
        "简报.md",
        "观察截止日",
        "按 28 天",
    ] {
        assert!(text.contains(part));
    }
    for id in ["A1", "D2"] {
        let mut invalid = good.clone();
        invalid["checks"][1]["id"] = id.into();
        assert!(run(invalid).is_none());
    }
    for action in ["", "change everything", &format!("请使用 {KEY}")] {
        let mut invalid = good.clone();
        invalid["checks"][0]["action"] = action.into();
        assert!(run(invalid).is_none());
    }
    let mut forged = good;
    forged["checks"][0]["files"] = json!(["其他项目.md"]);
    assert!(run(forged).is_none());
}

#[test]
fn quote_includes_full_utf8_and_science_prompt_and_requires_fresh_price() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    configure(rt);
    let mut data = packet();
    let plan = prepare(rt, ID, MODEL, &data).unwrap();
    let bytes = serde_json::to_vec(&plan.messages).unwrap().len() as f64;
    let expected = ((bytes + 1024.) * 3. + 2048. * 4.) * 2e-6 * 1.5;
    assert!((expected - plan.reserve_usd).abs() < 1e-10);
    data["scientific"] = true.into();
    data["current"]["content"] = "完整上下文".repeat(10_000).into();
    let science = prepare(rt, ID, MODEL, &data).unwrap();
    assert!(science.reserve_usd > plan.reserve_usd);
    assert!(science.messages[0]
        .text()
        .contains(aris_skill::scientific_workflow::BODY));
    assert_eq!(science.messages[1].text(), data.to_string());
    std::fs::remove_file(rt.outer_home.join("kei-public-prices-v1.json")).unwrap();
    prices(rt, 25);
    assert!(!profiles(rt).unwrap()[0].priced);
    assert!(prepare(rt, ID, MODEL, &data).is_err());
    assert!(plan.quote(rt).is_err());
}

#[test]
fn binds_exact_profile_and_id_excludes_unofficial_channels_and_redacts_credentials() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    configure(rt);
    let mut config = gateway(rt).unwrap();
    config.profiles[0].name = KEY.into();
    config.profiles[0].extra_body = Some(json!({"tools":[{"type":"shell"}]}));
    let mut other = config.profiles[0].clone();
    other.id = "backup".into();
    other.model = "unpriced".into();
    let mut external = other.clone();
    external.id = "external".into();
    external.model = MODEL.into();
    external.base_url = Some("https://example.invalid/v1".into());
    config.profiles[0]
        .fallback_profile_ids
        .push(other.id.clone());
    config.profiles.push(other);
    config.profiles.push(external);
    crate::save_kei_config(&rt.outer_home, &config).unwrap();
    let rows = profiles(rt).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[0].ready && rows[0].priced);
    assert!(!rows[1].priced);
    assert!(!serde_json::to_string(&rows).unwrap().contains(KEY));
    assert!(prepare(rt, "external", MODEL, &packet()).is_err());
    assert!(prepare(rt, ID, "other", &packet()).is_err());
    let plan = prepare(rt, ID, MODEL, &packet()).unwrap();
    let (request, _, _) = plan.quote(rt).unwrap();
    assert!(request.fallbacks.is_empty() && !request.auto_protocol && request.extra_body.is_none());
    let mut sensitive = packet();
    sensitive["current"]["content"] = KEY.into();
    assert!(prepare(rt, ID, MODEL, &sensitive).is_err());
    config.profiles[0].model = "another".into();
    crate::save_kei_config(&rt.outer_home, &config).unwrap();
    assert!(plan.quote(rt).is_err());
}

#[test]
fn permit_is_single_use_and_only_for_the_selected_model_on_kei() {
    let gate = SingleRequest {
        model: MODEL.into(),
        used: AtomicBool::new(false),
        authorize: Box::new(|| true),
        not_dispatched: Arc::new(AtomicBool::new(false)),
    };
    assert!(gate.acquire("other", true).is_err());
    assert!(gate.acquire(MODEL, false).is_err());
    let mut permit = gate.acquire(MODEL, true).unwrap();
    assert!(!gate.not_dispatched.load(Ordering::Acquire));
    permit.not_dispatched();
    assert!(gate.not_dispatched.load(Ordering::Acquire));
    assert!(gate.acquire(MODEL, true).is_err());
}

#[test]
fn receipt_uses_bound_rate_and_cache_counts_but_never_guesses_missing_usage() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    prices(rt, 0);
    let rate = BudgetRate::get(&rt.outer_home, MODEL).unwrap();
    let mut attempt: AttemptReceipt = serde_json::from_value(json!({
        "usage":{"model":"alias","reported_model":"alias","requested_model":MODEL,
            "input_tokens":1000,"output_tokens":200,"cache_read_tokens":600,"cache_write_tokens":100,
            "protocol":"responses"},
        "elapsed_ms":33,"status":"success","route":"primary","attempt":1,"metered":true,"kei_gateway":true
    })).unwrap();
    let cost = |a: &AttemptReceipt| {
        let mut out = Outcome::default();
        receipt(&mut out, a, MODEL, &rate);
        out.estimated_usd
    };
    assert!((cost(&attempt).unwrap() - (300. + 100. * 3. + 200. * 4.) * 2e-6 * 1.5).abs() < 1e-10);
    attempt.metered = false;
    assert_eq!(cost(&attempt), None);
    attempt.metered = true;
    attempt.usage.output_tokens = None;
    assert_eq!(cost(&attempt), None);
}

#[tokio::test]
async fn loopback_receives_only_the_packet_and_no_tools_and_never_retries() {
    let (fixture, mut requests, server) = crate::harness::native_tests::fixture().await;
    let rt = &fixture.runtime;
    let url = rt.llm.config().base_url;
    assert!(url.starts_with("http://127.0.0.1:"));
    configure(rt);
    let plan = prepare(rt, ID, MODEL, &packet()).unwrap();
    let answer = json!({"model":"returned-alias","choices":[{"message":{"role":"assistant","content":recommendation().to_string()},"finish_reason":"stop"}],"usage":{"prompt_tokens":199,"completion_tokens":58}});
    for (success, reply) in [
        (true, format!("LOCAL_TOOL_FIXTURE:{answer}")),
        (false, "LOCAL_KEI_THROTTLED".into()),
    ] {
        let (mut config, rate, _) = plan.quote(rt).unwrap();
        // Only the private stream reader sees a loopback URL. Public
        // admission and receipt pricing both reject it.
        config.base_url = url.clone();
        let client = OpenAiCompatibleClient::new(config).unwrap();
        let run = execute(rt, &plan, client, rate);
        let serve = async {
            let request = requests.recv().await.unwrap();
            let body = request.body;
            assert_eq!(body["model"], MODEL);
            assert_eq!(body["messages"].as_array().unwrap().len(), 2);
            assert_eq!(body["messages"][1]["content"], packet().to_string());
            assert_eq!(body["max_tokens"], 2048);
            assert!(body.get("tools").is_none());
            assert!(!body.to_string().contains(KEY));
            request.reply.send(reply).unwrap();
        };
        let (out, ()) =
            tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(run, serve) })
                .await
                .unwrap();
        assert!(requests.try_recv().is_err());
        assert!(out.estimated_usd.is_none());
        let events =
            crate::model_usage::attempts(&rt.outer_home, &rt.workspace_root, None, None).unwrap();
        let last = events.last().unwrap();
        assert_eq!(last.payload.stage.as_deref(), Some("memory_sync"));
        assert_eq!(last.payload.profile_id.as_deref(), Some(ID));
        assert!(last.payload.session_id.is_none() && last.turn_id.is_none());
        assert!(serde_json::to_value(last).unwrap()["payload"]
            .get("profile_id")
            .is_none());
        if success {
            assert!(out.error.is_none());
            assert!(out.report.unwrap().text.contains("简报.md"));
            assert_eq!(out.returned_model.as_deref(), Some("returned-alias"));
            assert_eq!((out.input_tokens, out.output_tokens), (Some(199), Some(58)));
        } else {
            assert!(out.report.is_none());
            assert!(out.error.is_some());
        }
    }
    server.abort();
}
