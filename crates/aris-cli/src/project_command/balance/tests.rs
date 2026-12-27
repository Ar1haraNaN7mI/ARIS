use super::*;
use crate::{project_command::ProjectCmd, Cli, Commands};
use aris_core::{
    kei_balance::{Group, Subscription},
    AppConfig,
};
use clap::Parser;
use serde_json::json;

fn parse(args: &[&str]) -> Result<Options> {
    let cli = Cli::try_parse_from(
        ["aris", "project", "balance"]
            .into_iter()
            .chain(args.iter().copied()),
    )?;
    let Some(Commands::Project {
        action: ProjectCmd::Balance(options),
    }) = cli.command
    else {
        bail!("expected project balance")
    };
    Ok(options)
}

fn fixture() -> (tempfile::TempDir, Arc<Runtime>) {
    let root = tempfile::tempdir().unwrap();
    let mut config = AppConfig::builtin_default();
    config.paths.outer_home = root.path().join("outer").display().to_string();
    // No profiles means even an explicit refresh cannot consult host credentials.
    config.kei.profiles.clear();
    let runtime = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
    (root, runtime)
}

async fn dispatch(rt: &Arc<Runtime>, params: Value) -> Value {
    crate::app_server::dispatch_http(rt.clone(), "usage/keiBalance", params).await
}

#[test]
fn cli_requires_an_explicit_single_action() {
    let read = parse(&[]).unwrap();
    assert!(!read.refresh && read.preflight.is_none() && !read.json);
    let refresh = parse(&["--refresh", "--json"]).unwrap();
    assert!(refresh.refresh && refresh.json);
    for bad in [
        &["--refresh", "--preflight", "on"][..],
        &["--preflight", "off", "--refresh"],
        &["--preflight"],
        &["--preflight", "yes"],
        &["--preflight", "true"],
        &["--refresh=false"],
        &["--preflight", "on", "--preflight", "off"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn cli_and_rpc_share_a_project_setting_and_reject_stale_updates() {
    let (_dir, rt) = fixture();
    let read = json!({"workspace":rt.workspace_root});
    let initial = dispatch(&rt, read.clone()).await;
    assert_eq!(initial["result"]["preflight"], false, "{initial}");
    assert!(initial["result"]["revision"].is_null());
    let refresh = dispatch(&rt, json!({"workspace":rt.workspace_root,"refresh":true})).await;
    assert_eq!(refresh, initial);
    let empty = parse(&["--refresh"])
        .unwrap()
        .apply(rt.clone())
        .await
        .unwrap();
    assert!(empty.groups.is_empty() && empty.checked_at.is_none());
    assert!(render(&empty).contains("模型设置"));

    let on = parse(&["--preflight", "on", "--json"]).unwrap();
    let saved = on.apply(rt.clone()).await.unwrap();
    assert!(saved.preflight && saved.revision.is_some() && saved.checked_at.is_none());
    let mut out = Vec::new();
    on.write(&saved, &mut out).unwrap();
    let json: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(dispatch(&rt, read.clone()).await["result"], json);

    let mut change = json!({"workspace":rt.workspace_root,"revision":null,"preflight":false});
    assert_eq!(dispatch(&rt, change.clone()).await["error"]["code"], -32602);
    change["revision"] = json["revision"].clone();
    let off = dispatch(&rt, change.clone()).await;
    assert_eq!(off["result"]["preflight"], false, "{off}");
    assert!(off["result"]["checked_at"].is_null());
    assert_ne!(off["result"]["revision"], json["revision"]);
    assert_eq!(dispatch(&rt, change).await["error"]["code"], -32602);
    let local = parse(&[]).unwrap().apply(rt.clone()).await.unwrap();
    assert_eq!(serde_json::to_value(local).unwrap(), off["result"]);

    let other = rt.workspace_root.join("another");
    std::fs::create_dir(&other).unwrap();
    let other = Runtime::open_for_inspection(rt.config.clone(), other).unwrap();
    assert_eq!(dispatch(&other, read).await["error"]["code"], -32602);
    assert!(other.kei_balance().unwrap().revision.is_none());
}

#[tokio::test]
async fn rpc_rejects_typos_and_mixed_requests_without_saving() {
    let (_dir, rt) = fixture();
    for mut bad in [
        json!({"refresh":false}),
        json!({"refresh":"true"}),
        json!({"refresh":null}),
        json!({"refresh":true,"extra":null}),
        json!({"refresh":true,"revision":null,"preflight":true}),
        json!({"refresh":false,"revision":null,"preflight":true}),
        json!({"preflight":true}),
        json!({"revision":null}),
        json!({"revision":null,"preflight":"false"}),
        json!({"revision":null,"preflight":null}),
        json!({"revision":null,"preflight":true,"extra":false}),
        json!({"rev":null,"preflight":true}),
        json!({"revision":" ","preflight":true}),
        json!({"revision":5,"preflight":true}),
    ] {
        bad["workspace"] = json!(rt.workspace_root);
        assert_eq!(
            dispatch(&rt, bad.clone()).await["error"]["code"],
            -32602,
            "{bad}"
        );
    }
    for bad in [
        Value::Null,
        json!({}),
        json!({"workspace":42}),
        json!({"workspace":"elsewhere","refresh":true}),
    ] {
        assert_eq!(
            dispatch(&rt, bad.clone()).await["error"]["code"],
            -32602,
            "{bad}"
        );
    }
    assert!(rt.kei_balance().unwrap().revision.is_none());
}

#[test]
fn text_keeps_wallet_key_and_subscription_separate_and_marks_stale_data() {
    let report = Report {
        workspace: "demo".into(),
        stale: true,
        checked_at: Some("2026-01-01T00:00:00Z".into()),
        groups: vec![
            Group {
                profiles: vec!["research".into(), "review".into()],
                models: vec!["a".into(), "b".into()],
                status: Status::Active,
                wallet_usd: Some(2.5),
                key_limit_usd: Some(1.0),
                key_remaining_usd: Some(0.000012),
                expires_at: Some("2026-04-01T00:00:00Z".into()),
                subscription: Some(Subscription {
                    remaining_usd: 3.0,
                    limit_usd: 4.0,
                    expires_at: Some("2026-03-01T00:00:00Z".into()),
                }),
            },
            Group {
                profiles: vec!["chat".into()],
                models: vec!["c".into()],
                status: Status::Active,
                wallet_usd: Some(2.5),
                ..Group::default()
            },
            Group {
                profiles: vec!["backup".into()],
                models: vec!["d".into()],
                status: Status::RateLimited,
                ..Group::default()
            },
        ],
        ..Report::default()
    };
    let text = render(&report);
    for expected in [
        "记录已过期",
        "research、review",
        "a、b",
        "剩余 $0.000012 / 上限 $1.00",
        "2026-04-01T00:00:00Z 到期",
        "剩余 $3.00 / 上限 $4.00",
        "最早 2026-03-01T00:00:00Z 到期",
        "查询过于频繁",
        "共用钱包",
        "aris project balance --refresh",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert_eq!(text.matches("钱包余额  $2.50").count(), 2);
    assert_eq!(text.matches("不限额").count(), 1);
    assert!(!text.contains("$5.00"));
}
