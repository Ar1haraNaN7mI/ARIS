use super::*;
use crate::{Cli, Commands, TeamCmd};
use clap::Parser;
use serde_json::json;

const ID: &str = "418fb314-f356-4449-933f-77e35e65fb65";
const METHOD: &str = "teams/refreshQueueUsage";

#[test]
fn queue_usage_inspects_locally_unless_billing_is_explicit() {
    let parse = |args: &[&str]| {
        Cli::try_parse_from(
            ["aris", "team", "queue-usage"]
                .into_iter()
                .chain(args.iter().copied()),
        )
    };
    let Some(Commands::Team { action }) = parse(&[]).unwrap().command else {
        panic!("expected queue-usage");
    };
    assert!(action.inspection_only());
    assert!(matches!(
        action,
        TeamCmd::QueueUsage {
            id: None,
            with_billing: false,
            json: false
        }
    ));
    let Some(Commands::Team { action }) = parse(&["--id", ID, "--json", "--with-billing"])
        .unwrap()
        .command
    else {
        panic!("expected queue-usage");
    };
    assert!(action.inspection_only());
    assert!(
        matches!(action, TeamCmd::QueueUsage { id: Some(id), with_billing: true, json: true } if id == ID)
    );
    for bad in [
        &["--id", ""][..],
        &["--id", "../batch"],
        &["--id", ID, "--id", ID],
        &["--team", ID],
        &["--with-billing=false"],
        &["--with-billing", "true"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn queue_usage_rpc_binds_one_receipt_and_rejects_implicit_or_malformed_billing() {
    let root = tempfile::tempdir().unwrap();
    let mut config = aris_core::AppConfig::builtin_default();
    config.paths.outer_home = root.path().join("outer").display().to_string();
    let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
    let ledger = rt.workspace_outer.join("refresh-queue");
    std::fs::create_dir_all(&ledger).unwrap();
    let receipt = |id: &str| {
        json!({
            "id":id,"workspace":rt.workspace_root,"memory_id":"note","latest_updated_at":"2026-01-04T03:00:00Z",
            "created_at":"2026-01-04T04:00:00Z","updated_at":"2026-01-04T04:01:00Z",
            "status":"completed","concurrency":2,"high_usd":0.001000004,"budget_usd":0.5,
            "items":[
                {"team_id":uuid::Uuid::new_v4().to_string(),"name":"本轮","status":"completed",
                    "revision":"a".repeat(64),"roles":2,"high_usd":0.001000004,"message":"","selected":true},
                {"team_id":uuid::Uuid::new_v4().to_string(),"name":"上轮","status":"completed",
                    "revision":"b".repeat(64),"roles":4,"high_usd":2,"message":"","selected":false}
            ]
        })
    };
    let latest = uuid::Uuid::new_v4().to_string();
    let current = ledger.join("current.json");
    let original = receipt(&latest).to_string();
    std::fs::write(&current, &original).unwrap();
    std::fs::write(
        ledger.join(format!("receipt-{ID}.json")),
        receipt(ID).to_string(),
    )
    .unwrap();
    let report = queue::usage(rt.clone(), None, false).await.unwrap();
    assert_eq!(report.id, latest);
    assert!(report.incomplete);
    let text = render(&report);
    assert!(text.contains("缺少角色明细"));
    assert!(text.contains("无法核实"));
    assert!(text.contains(&format!("queue-usage --id {latest} --with-billing")));
    assert!(!text.contains("上轮"));
    assert!(!text.contains("额度折算小计"));
    let result =
        crate::app_server::dispatch_http(rt.clone(), METHOD, json!({"id":ID,"with_billing":false}))
            .await;
    let actual = &result["result"];
    assert_eq!(actual["id"], ID, "{result}");
    assert_eq!(actual["with_billing"], false);
    assert_eq!(actual["totals"]["roles"], 2);
    assert_eq!(actual["teams"].as_array().unwrap().len(), 1);
    assert_eq!(actual["teams"][0]["lanes"], json!([]));
    assert!(actual["totals"]["billed_usd"].is_null());
    assert!(actual.get("accounting").is_none());
    for invalid in [
        json!({}),
        json!(null),
        json!([ID, true]),
        json!({"id":ID}),
        json!({"with_billing":false}),
        json!({"id":null,"with_billing":false}),
        json!({"id":ID,"with_billing":"false"}),
        json!({"id":ID,"with_billing":1}),
        json!({"id":ID,"with_billing":null}),
        json!({"id":ID,"with_billing":false,"unknown":true}),
        json!({"id":"../file","with_billing":true}),
        json!({"id":"","with_billing":false}),
        json!({"id":uuid::Uuid::new_v4().to_string(),"with_billing":false}),
    ] {
        assert!(
            crate::team_service::dispatch(rt.clone(), METHOD, &invalid)
                .await
                .unwrap()
                .is_err(),
            "{invalid}"
        );
    }
    assert_eq!(std::fs::read_to_string(current).unwrap(), original);
    assert!(!rt.outer_home.join("plugins").exists());
}

fn sample_counts() -> Counts {
    Counts {
        calls: 1,
        attempts: 2,
        input_tokens: Some(100),
        output_tokens: None,
        cache_read_tokens: Some(0),
    }
}

#[test]
fn usage_text_distinguishes_retries_unknowns_partial_billing_and_complete_deltas() {
    let mut totals = UsageSummary {
        roles: 2,
        started_roles: 2,
        verified_roles: 2,
        planned: sample_counts(),
        actual: sample_counts(),
        high_usd: Some(0.001000004),
        matched_attempts: 1,
        billing_attempts: 2,
        billed_roles: 1,
        billed_usd: Some(0.),
        delta_usd: None,
    };
    let role = LaneUsage {
        agent_id: "agent".into(),
        name: "交叉审阅".into(),
        model: Some("primary".into()),
        models: vec!["primary".into(), "backup".into()],
        turns: 1,
        status: "partial",
        planned: sample_counts(),
        actual: sample_counts(),
        high_usd: None,
        matched_attempts: 1,
        billing_attempts: 2,
        billing: "partial",
        billed_usd: None,
    };
    let mut lines = vec![];
    summary(&mut lines, &totals, true);
    lane(&mut lines, &role, true);
    let text = lines.join("\n");
    for part in [
        "1 次调用 · 2 次请求",
        "输入 100 · 输出 未知 · 缓存读取 0",
        "$0.00100001",
        "折算小计 $0.00",
        "匹配 1/2",
        "部分匹配，未计入小计",
        "实际请求 primary、backup",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("相比"));
    totals.billed_roles = 2;
    totals.billed_usd = Some(0.000500004);
    totals.matched_attempts = 2;
    totals.delta_usd = Some(-0.0005);
    lines.clear();
    summary(&mut lines, &totals, true);
    assert!(lines.join("\n").contains("低 $0.0005"));
}
