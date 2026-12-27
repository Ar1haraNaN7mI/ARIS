use super::*;
use crate::{Cli, Commands, TeamCmd};
use aris_core::{credentials::save_named_api_key, harness::Team, AppConfig};
use aris_llm::DeepSeekClient;
use aris_tools::ToolRegistry;
use clap::Parser;

fn parse(args: &[&str]) -> Result<Args> {
    let cli = Cli::try_parse_from(
        ["aris", "team", "recover"]
            .into_iter()
            .chain(args.iter().copied()),
    )?;
    let Some(Commands::Team {
        action: TeamCmd::Recover(parsed),
    }) = cli.command
    else {
        anyhow::bail!("expected team recover")
    };
    Ok(parsed)
}

fn fixture() -> (tempfile::TempDir, Arc<Runtime>, Team) {
    let root = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::builtin_default();
    cfg.paths.outer_home = root.path().join("home").display().to_string();
    cfg.agent.scheduler_enabled = false;
    cfg.ctm.enabled = false;
    cfg.kei.api_key_env = super::super::new_credential_name();
    cfg.kei.profiles = serde_json::from_value(json!([
        {"id":"writer","family":"gpt","model":"local-writer","base_url":"http://127.0.0.1:1/v1"},
        {"id":"other","family":"gpt","model":"local-other","base_url":"http://127.0.0.1:1/v1"}
    ]))
    .unwrap();
    let llm = DeepSeekClient::new(cfg.to_llm_config(String::new())).unwrap();
    let rt = Runtime::bootstrap(
        cfg,
        root.path().join("project"),
        llm,
        Arc::new(ToolRegistry::new()),
    )
    .unwrap();
    save_named_api_key(&rt.outer_home, &rt.config.kei.api_key_env, "fixture-only").unwrap();
    let mut team = rt
        .teams
        .create(
            &rt,
            serde_json::from_value(json!({
                "name":"test","goal":"local","agents":[
                    {"id":"source","name":"Source","profile_id":"writer"},
                    {"id":"write","name":"Writer","profile_id":"writer","depends_on":["source"]}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
    team.status = "failed".into();
    team.agents[0].status = "completed".into();
    team.agents[1].status = "failed".into();
    std::fs::write(
        rt.workspace_outer
            .join("teams")
            .join(&team.id)
            .join("team.json"),
        serde_json::to_vec(&team).unwrap(),
    )
    .unwrap();
    (root, rt, team)
}

#[test]
fn requires_explicit_preview_version_and_well_formed_changes() {
    assert!(parse(&["T"]).unwrap().apply.is_none());
    assert!(parse(&["T", "--profile", "a=b"]).is_err());
    for bad in ["a", "=profile", "agent=", "a=b=c"] {
        assert!(parse(&["T", "--apply", "v", "--profile", bad]).is_err());
    }
    let opts = parse(&[
        "T",
        "--apply",
        "v",
        "--profile",
        "a=one",
        "--profile",
        "b=two",
        "--output",
        "json",
    ])
    .unwrap();
    assert_eq!(opts.changes.len(), 2);
}

#[tokio::test]
async fn recovery_preview_is_local_and_cli_and_rpc_share_guards() {
    let (_dir, rt, team) = fixture();
    let inspect =
        Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let target = json!({"workspace":rt.workspace_root,"id":team.id});
    let web = preview(&rt, &target).unwrap();
    assert_eq!(web["retained"], json!(["source"]));
    assert_eq!(web["lanes"][0]["agent_id"], "write");
    assert_eq!(web["blocked"], Value::Null);
    assert!(!web.to_string().contains("fixture-only"));
    assert_eq!(web, preview(&inspect, &target).unwrap());
    let plan = inspect.teams.recovery_preview(&inspect, &team.id).unwrap();
    let config = local_snapshot(&rt.outer_home, &rt.config.kei).unwrap();
    let token = version(&plan, config["revision"].as_str().unwrap());
    let params = parse(&[&team.id, "--apply", &token, "--profile", "write=other"])
        .unwrap()
        .prepare(&rt, false)
        .unwrap()
        .unwrap();
    assert_eq!(params["revision"], web["revision"]);
    assert_eq!(params["config_revision"], config["revision"]);
    for (key, val) in [
        ("workspace", json!("other")),
        ("revision", json!("stale")),
        ("config_revision", json!("stale")),
        ("api_key", json!("never-persist-this")),
        (
            "changes",
            json!([{"agent_id":"source","profile_id":"other"}]),
        ),
        (
            "changes",
            json!([{"agent_id":"write","profile_id":"other","api_key":"never-persist-this"}]),
        ),
        (
            "changes",
            json!([{"agent_id":"write","profile_id":"invalid"}]),
        ),
    ] {
        let mut request = params.clone();
        request[key] = val;
        let result = resume(rt.clone(), &request).await.unwrap_err();
        assert!(!result.to_string().contains("never-persist-this"));
        assert_eq!(json!(rt.teams.get(&team.id).unwrap()), json!(team));
    }
    let mut changed = rt.config.kei.clone();
    changed.profiles[1].model = "edited".into();
    aris_core::save_kei_config(&rt.outer_home, &changed).unwrap();
    assert!(parse(&[&team.id, "--apply", &token])
        .unwrap()
        .prepare(&rt, false)
        .is_err());
    assert!(resume(rt.clone(), &params).await.is_err());
    assert_eq!(json!(rt.teams.get(&team.id).unwrap()), json!(team));
}
