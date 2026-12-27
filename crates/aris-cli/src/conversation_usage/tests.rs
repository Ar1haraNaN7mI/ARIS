use super::*;
use crate::{Cli, Commands};
use aris_core::{AppConfig, Session, SessionEvent};
use chrono::Utc;
use clap::Parser;
use serde_json::json;

const METHOD: &str = "usage/conversation";

fn parse(args: &[&str]) -> Result<Args> {
    let cli = Cli::try_parse_from(["aris", "usage"].into_iter().chain(args.iter().copied()))?;
    let Some(Commands::Usage(args)) = cli.command else {
        anyhow::bail!("expected usage")
    };
    Ok(args)
}

#[test]
fn project_usage_has_its_own_scope_and_explicit_network_switches() {
    let local = parse(&["--project"]).unwrap();
    assert!(
        local.project
            && local.days.is_none()
            && !local.query.with_billing
            && !local.query.refresh_prices
    );
    for n in ["0", "1", "7", "30"] {
        let args = parse(&["--project", "--days", n, "--with-billing", "--json"]).unwrap();
        assert_eq!(args.days, n.parse().ok());
        assert!(args.json && args.query.with_billing);
    }
    for bad in [
        &["--project", "--days", "31"][..],
        &["--project", "--team", "s"],
        &["--project", "--session", "s"],
        &["--days", "7"],
        &["--session", "s", "--days", "7"],
        &["--days", "1", "--team", "t"],
        &["--team", "t", "--followups", "--days", "30"],
        &["--session", "s", "--turn", "t", "--days", "0"],
        &["--project", "--followups"],
        &["--project", "--turn", "t"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn dashboard_only_resolves_the_confirmed_workspace_and_local_revision() {
    let root = tempfile::tempdir().unwrap();
    let mut config = AppConfig::builtin_default();
    config.paths.outer_home = root.path().join("outer").display().to_string();
    let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
    let path = rt.outer_home.join("events/events.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let event = json!({"event_type":"model.usage","occurred_at":Utc::now(),
        "payload":{"workspace":rt.workspace_root.canonicalize().unwrap(),"stage":"planner",
        "usage":{"model":"response-id","reported_model":"reported","requested_model":"assigned",
            "protocol":"responses","input_tokens":23,"output_tokens":7,"request_id":"private-request"},
        "transport":{"call_id":"private-call","attempt":1,"route":"primary","status":"success",
            "elapsed_ms":500,"metered":true}}});
    let content = format!("{event}\n");
    std::fs::write(&path, &content).unwrap();
    let local = json!({"workspace":rt.workspace_root,"days":7,"with_billing":false});
    let scope = "usage/project";
    let response = crate::app_server::dispatch_http(rt.clone(), scope, local.clone()).await;
    let data = &response["result"];
    assert_eq!(data["totals"]["attempts"], 1, "{response}");
    assert_eq!(data["conversations"][0]["kind"], "background");
    assert_eq!(data["models"][0]["reported"], json!(["reported"]));
    assert!(!data.to_string().contains("private-"));
    let mut billing = local.clone();
    billing["with_billing"] = json!(true);
    for invalid in [
        billing.clone(),
        json!([rt.workspace_root, 7, true]),
        json!({"workspace":rt.workspace_root,"days":7}),
        json!({"workspace":rt.workspace_root,"days":7,"with_billing":"true"}),
        json!({"workspace":rt.outer_home,"days":7,"with_billing":false}),
        json!({"workspace":rt.workspace_root,"days":7,"with_billing":false,"refresh_prices":true}),
        json!({"workspace":rt.workspace_root,"days":7,"with_billing":true,"snapshot":"0".repeat(64)}),
        json!({"workspace":rt.workspace_root,"days":7,"with_billing":false,"snapshot":null}),
    ] {
        let bad = crate::app_server::dispatch_http(rt.clone(), scope, invalid).await;
        assert_eq!(bad["error"]["code"], -32602, "{bad}");
    }
    billing["snapshot"] = data["snapshot"].clone();
    let checked = crate::app_server::dispatch_http(rt.clone(), scope, billing).await;
    assert_eq!(checked["result"]["with_billing"], true, "{checked}");
    assert!(checked["result"]["totals"]["billed_usd"].is_null());
    let report = aris_core::synthesis::impact::estimate::project::usage(rt, 7, false, None)
        .await
        .unwrap();
    let printed = project::render(&report);
    assert!(
        printed.contains("1 次请求")
            && printed.contains("输入 23 · 输出 7")
            && printed.contains("回执 reported")
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), content);
}

#[test]
fn requires_one_scope_and_keeps_both_network_options_independent() {
    for bad in [
        &[][..],
        &["--session", " "],
        &["--team", ""],
        &["--turn", "t"],
        &["--session", "s", "--turn", "  "],
        &["--session", "s", "--team", "a"],
        &["--session", "s", "--followups"],
        &["--session", "s", "--turn", "t", "--followups"],
        &["--team", "a", "--turn", "t"],
        &["--team", "a", "--with-billing=false"],
        &["--session", "s", "--refresh-prices", "false"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
    let args = parse(&["--session", "s", "--turn", "t", "--json"]).unwrap();
    assert!(args.json && !args.query.with_billing && !args.query.refresh_prices);
    assert!(matches!(args.query.target().unwrap(),
        Target::Session{session_id,turn_id:Some(turn)} if session_id == "s" && turn == "t"));
    let price = parse(&["--team", "a", "--refresh-prices"]).unwrap().query;
    assert!(price.refresh_prices && !price.with_billing);
    assert!(matches!(price.target().unwrap(), Target::Team(team) if team == "a"));
    let billing = parse(&["--session", "s", "--with-billing"]).unwrap().query;
    assert!(!billing.refresh_prices && billing.with_billing);
    let both = parse(&["--team", "a", "--refresh-prices", "--with-billing"])
        .unwrap()
        .query;
    assert!(both.refresh_prices && both.with_billing);
    let args = parse(&["--team", "a", "--followups"]).unwrap();
    assert!(args.followups && !args.query.with_billing && !args.query.refresh_prices);
}

fn add_turn(session: &mut Session, turn: &str, stage: &str, quantity: u64) {
    let at = Utc::now();
    session.append(SessionEvent::TurnStart {
        id: turn.into(),
        at,
        profile_id: None,
        model_id: Some("chat-model".into()),
        family: None,
    });
    session.append(SessionEvent::ModelReceipt {
        id: format!("event-{turn}"),
        turn_id: turn.into(),
        at,
        receipt: Box::new(
            serde_json::from_value(json!({
            "stage":stage,"call_id":format!("call-{turn}"), "attempt":1, "route":"primary",
                "elapsed_ms":9, "status":"success", "http_status":200, "metered":true,
                "kei_gateway":false, "usage":{
                    "protocol":"responses", "model":"chat-model","requested_model":"chat-model",
                    "request_id":format!("private-receipt-{turn}"), "input_tokens":quantity,
                    "output_tokens":1,"cache_read_tokens":0
                }
            }))
            .unwrap(),
        ),
    });
    session.append(SessionEvent::TurnEnd {
        id: turn.into(),
        at,
    });
}

#[tokio::test]
async fn local_queries_filter_exact_turns_preserve_workspace_and_redact_transport_ids() {
    let root = tempfile::tempdir().unwrap();
    let mut config = AppConfig::builtin_default();
    config.paths.outer_home = root.path().join("outer").display().to_string();
    let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
    let mut session = Session::new();
    session.cwd = Some(rt.workspace_root.display().to_string());
    add_turn(&mut session, "first", "chat", 12);
    add_turn(&mut session, "second", "chat", 30);
    let id = session.id.as_str();
    let sessions = rt.outer_home.join("sessions");
    let path = sessions.join(format!("{id}.json"));
    session.save_json(&path).unwrap();
    let original = std::fs::read(&path).unwrap();
    let query = parse(&["--session", id]).unwrap().query;
    let report = query.report(rt.clone()).await.unwrap();
    assert_eq!(report.totals.input_tokens, Some(42));
    assert_eq!(report.totals.attempts, 2);
    assert_eq!(report.totals.turns, 2);
    assert!(!report.with_billing && !report.price_refresh_failed && report.prices_at.is_none());
    let text = render(&report);
    for part in [
        "2 次请求",
        "输入 42",
        "缓存读取 0",
        "chat-model",
        "--refresh-prices",
        "--with-billing",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let scope = json!({"workspace":rt.workspace_root, "session_id":id, "turn_id":"second"});
    let response = crate::app_server::dispatch_http(rt.clone(), METHOD, scope.clone()).await;
    let data = &response["result"];
    assert_eq!(data["workspace"], json!(rt.workspace_root), "{response}");
    assert_eq!(data["session_id"], id);
    assert_eq!(data["turn_id"], "second");
    assert_eq!(data["with_billing"], false);
    assert_eq!(data["totals"]["attempts"], 1);
    assert_eq!(data["totals"]["input_tokens"], 30);
    assert_eq!(data["totals"]["cache_read_tokens"], 0);
    assert!(data["totals"]["billed_usd"].is_null());
    assert!(!data.to_string().contains("private-receipt-"));
    let cli = parse(&["--session", id, "--turn", "second"]).unwrap().query;
    assert_eq!(
        serde_json::to_value(cli.report(rt.clone()).await.unwrap()).unwrap(),
        *data
    );
    for (field, value) in [
        ("team_id", json!("team")),
        ("turn_id", json!(" ")),
        ("session_id", json!(null)),
        ("workspace", json!("elsewhere")),
        ("with_billing", json!("true")),
        ("refresh_prices", json!(1)),
        ("unknown", json!(true)),
    ] {
        let mut invalid = scope.clone();
        invalid[field] = value;
        let error = crate::app_server::dispatch_http(rt.clone(), METHOD, invalid).await;
        assert_eq!(error["error"]["code"], -32602, "{field}: {error}");
    }
    let mut outside = Session::new();
    outside.cwd = Some(rt.outer_home.display().to_string());
    add_turn(&mut outside, "second", "chat", 90);
    outside
        .save_json(&sessions.join(format!("{}.json", outside.id)))
        .unwrap();
    for invalid in [
        json!({"workspace":rt.workspace_root,"session_id":outside.id}),
        json!({"session_id":id}),
        json!({"workspace":rt.workspace_root,"turn_id":"second"}),
        json!({"workspace":rt.workspace_root,"team_id":"team","turn_id":"second"}),
        json!({"workspace":rt.workspace_root,"session_id":id,"turn_id":"missing"}),
    ] {
        let response = crate::app_server::dispatch_http(rt.clone(), METHOD, invalid).await;
        assert!(response.get("error").is_some(), "{response}");
    }
    assert_eq!(std::fs::read(path).unwrap(), original);
    assert!(!rt.outer_home.join("plugins").exists());
    assert!(!rt.outer_home.join("events/events.jsonl").exists());
}

#[tokio::test]
async fn team_usage_keeps_running_team_intact_and_counts_shared_admin_session_once() {
    let root = tempfile::tempdir().unwrap();
    let mut config = AppConfig::builtin_default();
    config.paths.outer_home = root.path().join("outer").display().to_string();
    let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
    let write_session = |name: &str, amount| {
        let mut session = Session::new();
        session.cwd = Some(rt.workspace_root.display().to_string());
        add_turn(&mut session, name, name, amount);
        let path = rt
            .outer_home
            .join("sessions")
            .join(format!("{}.json", session.id));
        session.save_json(&path).unwrap();
        session.id
    };
    let admin = write_session("admin", 17);
    let worker = write_session("worker", 32);
    let id = uuid::Uuid::new_v4().to_string();
    let team = json!({
        "id":id,"name":"运营","goal":"核对文案","status":"running","created_at":"2026-10-01T00:00:00Z",
        "agents":[
            {"id":"lead","name":"主编","profile_id":"editor","session_id":admin,"status":"running"},
            {"id":"writer","name":"文案","profile_id":"copy","session_id":worker,"status":"running"}
        ],
        "admin":{"request_id":"private-team-request","session_id":admin,"profile_id":"editor",
            "model_id":"chat-model","family":"gpt","phase":"running","response":""},
        "files":[],"handoffs":[],"messages":[],"checkpoints":[],"events":[]
    }).to_string();
    let directory = rt.workspace_outer.join("teams").join(&id);
    std::fs::create_dir_all(&directory).unwrap();
    let file = directory.join("team.json");
    std::fs::write(&file, &team).unwrap();
    let response = crate::app_server::dispatch_http(rt.clone(), METHOD, json!({
        "workspace":rt.workspace_root, "team_id":id, "refresh_prices":false, "with_billing":false
    })).await;
    let data = &response["result"];
    assert_eq!(data["team_id"], id, "{response}");
    assert_eq!(data["lanes"].as_array().unwrap().len(), 2);
    assert_eq!(data["totals"]["input_tokens"], 49);
    assert_eq!(data["totals"]["attempts"], 2);
    assert!(!data.to_string().contains("private-"));
    let report = parse(&["--team", &id])
        .unwrap()
        .query
        .report(rt)
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(&report).unwrap(), *data);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), team);
    assert!(!directory.join("run.lock").exists());
}

#[test]
fn followup_groups_keep_missing_prices_and_explicit_zero_separate() {
    let mut group = Basis {
        roles: 2,
        usage_roles: 1,
        priced_roles: 1,
        calls: 1,
        attempts: 2,
        low_usd: None,
        high_usd: None,
    };
    let partial = basis(&group);
    assert!(partial.contains("1/2") && partial.contains("上次已知 2 次请求"));
    assert!(partial.contains("未完整计价") && !partial.contains('$'));
    group.roles = 1;
    group.low_usd = Some(0.);
    group.high_usd = Some(0.);
    assert!(basis(&group).contains("$0.00"));
    assert_eq!(basis(&Basis::default()), "无角色");
    let plan = Followup {
        admin_activity: Default::default(),
        id: "dispatch".into(),
        at: "2026-05-01T00:00:00Z".into(),
        selected: group,
        skipped: Basis::default(),
        all: Basis::default(),
        admin: Summary {
            attempts: 2,
            calls: 2,
            turns: 1,
            ..Default::default()
        },
        workers: Summary {
            attempts: 1,
            calls: 1,
            turns: 1,
            ..Default::default()
        },
        roles: vec![],
    };
    let mut lines = vec![];
    compare(&mut lines, &plan, false, false);
    let s = lines.join("\n");
    assert!(s.contains("本次续办实际回执 · Admin\n  1 轮 · 2 次调用 · 2 次请求"));
    assert!(s.contains("本次续办实际回执 · 工作角色\n  1 轮 · 1 次调用 · 1 次请求"));
}

#[test]
fn only_complete_matching_charges_are_rendered_and_zero_remains_distinct() {
    let mut value = Summary {
        turns: 1,
        calls: 1,
        attempts: 2,
        input_tokens: Some(20),
        output_tokens: None,
        cache_read_tokens: Some(0),
        incomplete: false,
        priced_attempts: 2,
        low_usd: Some(0.001),
        high_usd: Some(0.001000004),
        matched_attempts: 1,
        billing: "partial",
        billed_usd: None,
    };
    let mut lines = vec![];
    summary(&mut lines, &value, true);
    let text = lines.join("\n");
    for part in [
        "1 次调用 · 2 次请求",
        "输出 未知",
        "缓存读取 0",
        "$0.001 – $0.00100001",
        "未完整匹配",
        "匹配 1/2",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    value.billing = "matched";
    value.matched_attempts = 2;
    value.billed_usd = Some(0.);
    lines.clear();
    summary(&mut lines, &value, true);
    assert!(lines.join("\n").contains("额度折算 $0.00"));
    lines.clear();
    summary(&mut lines, &value, false);
    assert!(!lines.join("\n").contains("额度折算"));
}
