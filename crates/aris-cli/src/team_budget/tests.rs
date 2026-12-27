use super::*;
use crate::{Cli, Commands, TeamCmd};
use aris_core::AppConfig;
use clap::Parser;

const ID: &str = "543bdb01-9ec1-4aae-8fb2-be3215340392";

fn parse(args: &[&str]) -> Result<TeamCmd> {
    let cli = Cli::try_parse_from(["aris", "team"].into_iter().chain(args.iter().copied()))?;
    let Some(Commands::Team { action }) = cli.command else {
        anyhow::bail!("expected a team command")
    };
    Ok(action)
}

fn budget(args: &[&str]) -> Args {
    let TeamCmd::Budget(args) = parse(args).unwrap() else {
        panic!("expected a budget command")
    };
    args
}

#[test]
fn cli_checks_limit_types_and_keeps_changes_separate_from_resuming() {
    for bad in [
        &["budget", "not-an-id"][..],
        &["budget", ID, "--max-requests", "0"],
        &["budget", ID, "--max-tokens", "1.5"],
        &["budget", ID, "--max-tokens", "9007199254740992"],
        &["budget", ID, "--max-usd", "NaN"],
        &["create", "spec.json", "--max-usd", "inf"],
        &["admin", "task", "--max-usd", "0"],
        &["budget", ID, "--clear", "--max-tokens", "10"],
        &["budget", ID, "--clear=false"],
        &["admin", "task", "--last", "--max-requests", "3"],
        &["admin", "task", "--id", ID, "--max-usd", "0.01"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
    for args in [
        &["budget", ID][..],
        &["prices"],
        &["prices", "--refresh", "--json"],
        &["budget", ID, "--max-requests", "10"],
        &["budget", ID, "--clear", "--json"],
    ] {
        assert!(parse(args).unwrap().inspection_only());
    }
    let TeamCmd::Admin { budget, .. } = parse(&[
        "admin",
        "task",
        "--max-requests",
        "3",
        "--max-tokens",
        "150",
        "--max-usd",
        "0.05",
    ])
    .unwrap() else {
        panic!()
    };
    let params = budget.attach(json!({"message":"task"})).unwrap();
    assert_eq!(
        params["budget"],
        json!({"max_requests":3,"max_tokens":150,"max_usd":0.05})
    );
    let TeamCmd::Create { budget, .. } =
        parse(&["create", "spec.json", "--max-tokens", "8"]).unwrap()
    else {
        panic!()
    };
    assert!(budget.attach(json!({"budget":{"max_usd":1}})).is_err());
    let TeamCmd::Admin { budget, .. } = parse(&["admin", "more", "--last"]).unwrap() else {
        panic!()
    };
    assert_eq!(budget.attach(json!({})).unwrap(), json!({}));
}

fn fixture() -> (tempfile::TempDir, Arc<Runtime>) {
    let root = tempfile::tempdir().unwrap();
    let mut config = AppConfig::builtin_default();
    config.paths.outer_home = root.path().join("outer").display().to_string();
    let runtime = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
    (root, runtime)
}

fn spec() -> Value {
    json!({"name":"测试团队","goal":"分析","agents":[{"name":"分析员","profile_id":"gpt"}]})
}

async fn rpc(runtime: &Arc<Runtime>, method: &str, params: Value) -> Result<Value> {
    crate::team_service::dispatch(runtime.clone(), method, &params)
        .await
        .unwrap()
}

#[tokio::test]
async fn creation_validates_limits_before_creating_a_team_and_does_not_start_work() {
    let (_root, rt) = fixture();
    for invalid in [
        Value::Null,
        json!({}),
        json!([2, 4, 0.1]),
        json!({"max_tokens":null}),
        json!({"max_requests":"3"}),
        json!({"max_requests":true}),
        json!({"max_tokens":-1}),
        json!({"max_requests":0}),
        json!({"max_usd":0}),
        json!({"max_usd":1,"max_token":4}),
    ] {
        let mut params = spec();
        params["budget"] = invalid;
        assert!(rpc(&rt, "teams/create", params).await.is_err());
    }
    let mut params = spec();
    params["budget"] = json!({"max_tokens":123});
    let created = rpc(&rt, "teams/create", params).await.unwrap();
    let team = &created["team"];
    assert_eq!(team["status"], "idle");
    assert_eq!(team["usage_budget"]["requests"], 0);
    assert_eq!(team["usage_budget"]["limits"]["max_tokens"], 123);
    let id = team["id"].as_str().unwrap();
    let edit = budget(&["budget", id, "--max-usd", "0.001000004", "--json"]);
    assert!(edit.json);
    let mut updated = edit.apply(rt.clone()).await.unwrap().unwrap();
    assert_eq!(updated.limits.max_tokens, None);
    assert_eq!(updated.limits.max_usd, Some(0.001000004));
    updated.requests = 2;
    updated.unknown_tokens = 1;
    updated.unpriced = 2;
    updated.blocked = Some("缺少用量".into());
    let text = render(id, Some(&updated));
    assert!(text.contains("公开价上界 未知"));
    for expected in [
        "$0.001000004",
        "1 次缺用量",
        "2 次未计价",
        "缺少用量",
        "--with-billing",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    let cleared = budget(&["budget", id, "--clear"])
        .apply(rt.clone())
        .await
        .unwrap();
    assert!(cleared.is_none());
    assert!(rt.teams.budget(id).unwrap().is_none());
}

#[tokio::test]
async fn set_requires_current_project_revision_and_explicit_clear() {
    let (_root, rt) = fixture();
    let created = rpc(&rt, "teams/create", spec()).await.unwrap();
    let id = created["team"]["id"].as_str().unwrap();
    assert!(created["team"]["usage_budget"].is_null());
    let method = "teams/setBudget";
    let mut change = json!({
        "workspace":rt.workspace_root, "id":id, "expected_revision":null, "limits":{"max_requests":5}
    });
    for field in ["workspace", "id", "expected_revision", "limits"] {
        let mut bad = change.clone();
        bad.as_object_mut().unwrap().remove(field);
        assert!(rpc(&rt, method, bad).await.is_err());
    }
    let changed = rpc(&rt, method, change.clone()).await.unwrap();
    let revision = &changed["team"]["usage_budget"]["revision"];
    assert!(revision.is_string());
    change["limits"] = Value::Null;
    assert!(rpc(&rt, method, change.clone()).await.is_err());
    change["expected_revision"] = revision.clone();
    for (key, value) in [
        ("workspace", json!("another project")),
        ("id", json!("../team")),
        ("expected_revision", json!("stale")),
        ("expected_revision", json!(false)),
        ("limits", json!([1, 2, 0.1])),
        ("limits", json!({"max_usd":"1"})),
        ("force", json!(true)),
    ] {
        let mut bad = change.clone();
        bad[key] = value;
        assert!(rpc(&rt, method, bad).await.is_err(), "{key}");
    }
    let mut missing = change.clone();
    missing.as_object_mut().unwrap().remove("limits");
    missing["other"] = Value::Null;
    assert!(rpc(&rt, method, missing).await.is_err());
    assert_eq!(
        rt.teams.budget(id).unwrap().unwrap().limits.max_requests,
        Some(5)
    );
    let cleared = rpc(&rt, method, change).await.unwrap();
    assert!(cleared["team"]["usage_budget"].is_null());
    assert_eq!(cleared["team"]["status"], "idle");
}

#[tokio::test]
async fn view_does_not_recover_or_rewrite_an_unattended_running_team() {
    let (_root, rt) = fixture();
    let mut params = spec();
    params["budget"] = json!({"max_requests":8});
    let mut team = rpc(&rt, "teams/create", params).await.unwrap()["team"].take();
    team["status"] = json!("running");
    let id = team["id"].as_str().unwrap();
    let path = rt
        .workspace_root
        .join(&rt.config.paths.workspace_outer)
        .join("teams")
        .join(id)
        .join("team.json");
    let bytes = serde_json::to_vec(&team).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let current = budget(&["budget", id]).apply(rt).await.unwrap().unwrap();
    assert_eq!(current.limits.max_requests, Some(8));
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}
