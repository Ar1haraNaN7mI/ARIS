use super::*;
use crate::{Cli, Commands, TeamCmd};
use aris_core::synthesis::impact::queue::{Counts, ReviewUsageBatch, ReviewUsageTeam};
use clap::Parser;
use serde_json::json;

#[test]
fn review_usage_inspects_a_single_revision_and_billing_is_opt_in() {
    let parse = |args: &[&str]| {
        Cli::try_parse_from(
            ["aris", "team", "review-usage"]
                .into_iter()
                .chain(args.iter().copied()),
        )
    };
    for (args, billing) in [
        (&["note", "4"][..], false),
        (&["note", "v4", "--with-billing", "--json"], true),
    ] {
        let Some(Commands::Team { action }) = parse(args).unwrap().command else {
            panic!("expected team command");
        };
        assert!(action.inspection_only());
        let TeamCmd::ReviewUsage(opts) = action else {
            panic!("expected review-usage");
        };
        assert_eq!((opts.id.as_str(), opts.version), ("note", 4));
        assert_eq!((opts.with_billing, opts.json), (billing, billing));
    }
    for bad in [
        &[][..],
        &["note"],
        &["", "2"],
        &["../note", "3"],
        &["note", "v0"],
        &["note", "3.4"],
        &["note", "2", "D1"],
        &["note", "2", "--with-billing=false"],
        &["note", "3", "--snapshot", "unknown"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn rpc_billing_needs_the_local_snapshot_and_named_explicit_consent() {
    let local = json!({"workspace":"project","id":"note","version":4,
        "updated_at":"2026-07-04T12:34:56Z","with_billing":false});
    assert!(!query(&local, "project").unwrap().with_billing);
    let mut online = local.clone();
    online["with_billing"] = json!(true);
    assert!(query(&online, "project").is_err());
    online["snapshot"] = json!("b".repeat(64));
    assert!(query(&online, "project").unwrap().with_billing);
    assert!(query(&online, "other").is_err());
    for key in ["workspace", "updated_at", "id", "version", "with_billing"] {
        let mut missing = local.clone();
        missing.as_object_mut().unwrap().remove(key);
        assert!(query(&missing, "project").is_err(), "{missing}");
    }
    for (key, value) in [
        ("id", json!(" ")),
        ("version", json!(0)),
        ("updated_at", json!("tomorrow")),
        ("with_billing", json!(1)),
        ("with_billing", json!("false")),
        ("with_billing", json!(null)),
        ("snapshot", json!(null)),
        ("snapshot", json!("a".repeat(64))),
        ("request_ids", json!([])),
    ] {
        let mut invalid = local.clone();
        invalid[key] = value;
        assert!(query(&invalid, "project").is_err(), "{invalid}");
    }
    for value in [
        json!(null),
        json!(""),
        json!("g".repeat(64)),
        json!("a".repeat(63)),
    ] {
        online["snapshot"] = value;
        assert!(query(&online, "project").is_err(), "{online}");
    }
    let positional = json!(["note", 4, "project", "2026-07-04T12:34:56Z", false, null]);
    assert!(query(&positional, "project").is_err());
}

#[test]
fn text_preserves_review_scope_across_retries_unknowns_and_shared_costs() {
    let totals = |requests: usize| UsageSummary {
        roles: requests,
        started_roles: requests,
        verified_roles: requests,
        actual: Counts {
            calls: requests,
            attempts: requests,
            ..Counts::default()
        },
        billing_attempts: requests,
        ..UsageSummary::default()
    };
    let batch = |retry: bool| ReviewUsageBatch {
        id: if retry { "second" } else { "first" }.into(),
        status: if retry { "completed" } else { "partial" }.into(),
        resumed_from: retry.then(|| "first".into()),
        created_at: "start".into(),
        updated_at: "end".into(),
        teams: vec![ReviewUsageTeam {
            team_id: "unit".into(),
            name: "财务".into(),
            status: if retry { "completed" } else { "failed" }.into(),
            checks: vec!["D1".into(), "D2".into()],
            published: vec![if retry { "D2" } else { "D1" }.into()],
            shared: true,
            totals: Some(totals(if retry { 1 } else { 2 })),
        }],
    };
    let mut report = ReviewUsage {
        workspace: "project".into(),
        id: "note".into(),
        version: 4,
        updated_at: chrono::Utc::now(),
        snapshot: "a".repeat(64),
        with_billing: false,
        incomplete: false,
        accepted: vec!["D1".into(), "D2".into(), "D3".into()],
        completed_teams: 1,
        total_teams: 1,
        duration_ms: Some(4302),
        timed_batches: 2,
        totals: Some(totals(3)),
        batches: vec![batch(true), batch(false)],
    };
    let text = render(&report);
    for token in [
        "曾采纳 3 条",
        "关联派工 2 条",
        "有更新稿回执 2 条",
        "未查到关联派工  D3",
        "相关批次 2 批",
        "续办 1 批",
        "团队完成 1/1",
        "4.302 秒",
        "续办自 first",
        "已收尾用量  3 次调用 · 3 次请求 · 输入 未知",
        "用量按整队计一次",
        "本批更新稿回执  D2",
        "aris team review-usage note 4 --with-billing",
    ] {
        assert!(text.contains(token), "{token}: {text}");
    }
    assert!(!text.contains("折算小计"));
    report.incomplete = true;
    report.with_billing = true;
    let sum = report.totals.as_mut().unwrap();
    sum.billed_roles = 1;
    sum.matched_attempts = 1;
    sum.billed_usd = Some(0.01);
    let text = render(&report);
    assert!(text.contains("仅汇总可查的回执"));
    assert!(text.contains("KEI 折算小计 $0.01 · 完整核对 1 个角色 · 匹配 1/3"));
    assert!(text.contains("KEI 折算小计 未核实"));
    report.with_billing = false;
    report.totals = None;
    report.duration_ms = None;
    report.timed_batches = 0;
    report.batches.truncate(1);
    report.batches[0].status = "running".into();
    report.batches[0].teams[0].totals = None;
    let text = render(&report);
    assert!(text.contains("本批收尾后统计用量"));
    assert!(!text.contains("已收尾用量"));
    assert!(!text.contains("--with-billing"));
}
