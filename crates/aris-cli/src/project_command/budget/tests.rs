use super::*;
use crate::{project_command::ProjectCmd, Cli, Commands};
use aris_core::AppConfig;
use clap::Parser;
use serde_json::json;

fn parse(args: &[&str]) -> Result<Options> {
    let cli = Cli::try_parse_from(
        ["aris", "project", "budget"]
            .into_iter()
            .chain(args.iter().copied()),
    )?;
    let Some(Commands::Project {
        action: ProjectCmd::Budget(options),
    }) = cli.command
    else {
        anyhow::bail!("expected project budget")
    };
    Ok(options)
}

fn fixture() -> (tempfile::TempDir, Arc<Runtime>) {
    let root = tempfile::tempdir().unwrap();
    let mut config = AppConfig::builtin_default();
    config.paths.outer_home = root.path().join("outer").display().to_string();
    let runtime = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
    (root, runtime)
}

async fn dispatch(rt: &Arc<Runtime>, params: Value) -> Value {
    crate::app_server::dispatch_http(rt.clone(), "usage/projectBudget", params).await
}

#[test]
fn cli_distinguishes_read_replace_and_clear_and_rejects_ambiguous_limits() {
    for bad in [
        &["--max-requests", "0"][..],
        &["--max-tokens", "2.5"],
        &["--max-tokens", "9007199254740992"],
        &["--max-usd", "NaN"],
        &["--max-usd", "inf"],
        &["--max-usd", "0"],
        &["--cycle", "month"],
        &["--cycle", "year", "--max-requests", "4"],
        &["--clear", "--cycle", "day"],
        &["--clear", "--max-requests", "5"],
        &["--max-tokens", "10", "--clear"],
        &["--clear", "--max-usd", "5"],
        &["--clear=false"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
    for cycle in ["month", "day", "manual"] {
        let options = parse(&["--cycle", cycle, "--max-requests", "2"]).unwrap();
        assert_eq!(options.cycle, Some(parse_cycle(cycle).unwrap()));
    }
    assert!(parse(&["--clear", "--json"]).unwrap().clear);
    assert!(!parse(&[]).unwrap().clear);
}

#[tokio::test]
async fn cli_and_browser_share_one_budget_but_not_another_project() {
    let (_dir, rt) = fixture();
    let read = json!({"workspace": rt.workspace_root});
    let previous = dispatch(&rt, read.clone()).await;
    assert_eq!(previous["result"]["cycle"], "month");
    assert!(previous["result"]["limits"].is_null());

    let first = parse(&[
        "--cycle",
        "manual",
        "--max-requests",
        "15",
        "--max-tokens",
        "12000",
        "--max-usd",
        "1.25",
    ])
    .unwrap()
    .apply(&rt)
    .unwrap();
    let view = parse(&["--json"]).unwrap();
    let mut raw = vec![];
    view.write(&view.apply(&rt).unwrap(), &mut raw).unwrap();
    let saved: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(saved["workspace"], json!(rt.workspace_root));
    assert_eq!(saved["cycle"], "manual");
    assert_eq!(saved["revision"], json!(first.revision));
    assert!(saved["revision"].is_string());
    assert_eq!(saved["limits"]["max_tokens"], 12000);
    assert_eq!(saved["limits"]["max_requests"], 15);
    assert_eq!(saved["limits"]["max_usd"], 1.25);
    assert_eq!(dispatch(&rt, read.clone()).await["result"], saved);

    let other = rt.workspace_root.join("second");
    std::fs::create_dir(&other).unwrap();
    let another = Runtime::open_for_inspection(rt.config.clone(), other).unwrap();
    assert!(view.apply(&another).unwrap().limits.is_none());
    assert_eq!(dispatch(&another, read).await["error"]["code"], -32602);

    let replaced = parse(&["--max-requests", "2"]).unwrap().apply(&rt).unwrap();
    assert_eq!(replaced.cycle, Cycle::Manual);
    let limits = replaced.limits.unwrap();
    assert_eq!(limits.max_requests, Some(2));
    assert_eq!(limits.max_tokens, None);
    assert_eq!(limits.max_usd, None);
    assert_ne!(replaced.revision, first.revision);
    let cleared = parse(&["--clear"]).unwrap().apply(&rt).unwrap();
    assert!(cleared.limits.is_none());
    assert!(render(&cleared).contains("项目预算未启用"));
}

#[tokio::test]
async fn project_rpc_accepts_only_full_changes_for_the_displayed_project_and_revision() {
    let (_dir, rt) = fixture();
    let mut set = json!({
        "workspace":rt.workspace_root, "revision":null, "cycle":"day",
        "limits":{"max_requests":5,"max_tokens":null,"max_usd":null}
    });
    let first = dispatch(&rt, set.clone()).await;
    assert_eq!(first["result"]["cycle"], "day", "{first}");
    let revision = first["result"]["revision"].clone();
    assert!(revision.is_string());
    assert_eq!(dispatch(&rt, set.clone()).await["error"]["code"], -32602);
    set["revision"] = revision.clone();

    for name in ["workspace", "limits", "revision", "cycle"] {
        let mut missing = set.clone();
        missing.as_object_mut().unwrap().remove(name);
        missing["extra"] = Value::Null;
        assert_eq!(
            dispatch(&rt, missing).await["error"]["code"],
            -32602,
            "{name}"
        );
    }
    for (name, value) in [
        ("workspace", json!("another project")),
        ("cycle", json!("quarter")),
        ("cycle", json!({"day":null})),
        ("cycle", Value::Null),
        ("revision", json!(" ")),
        ("revision", json!(false)),
        ("limits", json!([1, 2, 3])),
        ("limits", json!({"max_requests":3})),
        (
            "limits",
            json!({"max_requests":3,"max_tokens":null,"max_usd":null,"extra":null}),
        ),
        (
            "limits",
            json!({"max_requests":null,"max_tokens":null,"max_usd":null}),
        ),
        (
            "limits",
            json!({"max_requests":"5","max_tokens":10,"max_usd":null}),
        ),
        (
            "limits",
            json!({"max_requests":0,"max_tokens":null,"max_usd":0}),
        ),
        (
            "limits",
            json!({"max_requests":null,"max_tokens":9007199254740992u64,"max_usd":null}),
        ),
        ("force", json!(true)),
    ] {
        let mut invalid = set.clone();
        invalid[name] = value;
        let result = dispatch(&rt, invalid).await;
        assert_eq!(result["error"]["code"], -32602, "{name} {result}");
    }
    assert_eq!(json!(rt.project_budget().unwrap().revision), revision);
    set["limits"]["max_requests"] = json!(10);
    set["cycle"] = json!("month");
    let changed = dispatch(&rt, set.clone()).await;
    assert_eq!(changed["result"]["limits"]["max_requests"], 10, "{changed}");
    assert_eq!(changed["result"]["cycle"], "month");
    assert_ne!(changed["result"]["revision"], revision);
    set["limits"] = Value::Null;
    assert_eq!(dispatch(&rt, set.clone()).await["error"]["code"], -32602);
    set["revision"] = changed["result"]["revision"].clone();
    let closed = dispatch(&rt, set.clone()).await;
    assert!(closed["result"].is_object(), "{closed}");
    assert!(closed["result"]["limits"].is_null());
    assert!(rt.project_budget().unwrap().limits.is_none());
    // Turning a budget off is a real revision. An old "never configured"
    // editor cannot reactivate it after another user has disabled it.
    assert!(closed["result"]["revision"].is_string());
    set["limits"] = json!({"max_requests":null,"max_tokens":800,"max_usd":null});
    set["revision"] = Value::Null;
    assert_eq!(dispatch(&rt, set.clone()).await["error"]["code"], -32602);
    set["revision"] = closed["result"]["revision"].clone();
    let enabled = dispatch(&rt, set).await;
    assert_eq!(enabled["result"]["limits"]["max_tokens"], 800, "{enabled}");
    assert_eq!(enabled["result"]["requests"], 0);
}

#[test]
fn text_counts_requests_once_and_distinguishes_reservations_from_unknown_usage() {
    let (_dir, rt) = fixture();
    let mut b = parse(&[
        "--max-requests",
        "5",
        "--max-tokens",
        "100",
        "--max-usd",
        "2",
    ])
    .unwrap()
    .apply(&rt)
    .unwrap();
    b.requests = 3;
    b.in_flight = 1;
    b.tokens = 60;
    b.reserved_tokens = 5;
    b.usd_high = 0.25;
    b.reserved_usd = 0.5;
    let text = render(&b);
    assert!(text.contains("其中 1 次进行中） · 上限 5 · 剩余 2"));
    assert!(text.contains("预留 5 · 上限 100 · 剩余 35"));
    assert!(text.contains("预留 $0.50 · 上限 $2.00 · 剩余 $1.25"));
    assert!(text.contains("aris team prices --refresh"));
    b.unknown_tokens = 1;
    b.unpriced = 1;
    b.blocked = Some("缺少回执".into());
    let partial = render(&b);
    assert_eq!(partial.matches("剩余待核对").count(), 2);
    assert!(partial.contains("已暂停新请求 · 缺少回执"));
}
