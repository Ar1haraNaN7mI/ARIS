use super::*;
use crate::{Cli, Commands, TeamCmd};
use aris_core::{AppConfig, Session};
use clap::Parser;

const METHOD: &str = "teams/recoveryUsage";

fn parse(args: &[&str]) -> Result<Args> {
    let cli = Cli::try_parse_from(
        ["aris", "team", "recovery-history"]
            .into_iter()
            .chain(args.iter().copied()),
    )?;
    let Some(Commands::Team { action }) = cli.command else {
        anyhow::bail!("expected team")
    };
    assert!(action.inspection_only());
    let TeamCmd::RecoveryHistory(opts) = action else {
        anyhow::bail!("expected history")
    };
    Ok(opts)
}

#[test]
fn requires_one_explicit_run_for_billing() {
    let local = parse(&["T"]).unwrap();
    assert!(local.run.is_none() && !local.with_billing);
    let query = parse(&["T", "--run", "R", "--with-billing", "--json"]).unwrap();
    assert!(query.json && query.with_billing);
    assert_eq!(query.run.as_deref(), Some("R"));
    for bad in [
        &["T", "--with-billing"][..],
        &["T", "--run", ""],
        &["T", "--run", "R", "--run", "R2"],
        &["T", "--run", "../bad"],
        &["", "--run", "R"],
        &["T", "--run", "R", "--with-billing=false"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn reports_measured_times_and_does_not_infer_interrupted_duration() {
    let a = "2026-01-01T00:00:00.000Z";
    let b = "2026-01-01T08:00:02.150+08:00";
    assert!(timing("completed", Some(a), Some(b)).contains("2.150 秒"));
    assert!(!timing("interrupted", Some(a), None).contains("耗时"));
    assert!(!timing("completed", Some(b), Some(a)).contains("耗时"));
    assert!(timing("pending", None, None).contains("无开工记录"));
    assert_eq!(reason("completed", None), "受邀协作");
    assert!(!reason("failed", Some("private-token")).contains("private"));
}

#[tokio::test]
async fn scopes_history_and_rpc_to_local_workspace_and_leaves_orphaned_team_intact() {
    let root = tempfile::tempdir().unwrap();
    let mut cfg = AppConfig::builtin_default();
    cfg.paths.outer_home = root.path().join("outer").display().to_string();
    let rt = Runtime::open_for_inspection(cfg, root.path().to_owned()).unwrap();
    let mut session = Session::new();
    session.cwd = Some(rt.workspace_root.display().to_string());
    session
        .save_json(
            &rt.outer_home
                .join("sessions")
                .join(format!("{}.json", session.id)),
        )
        .unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let run = uuid::Uuid::new_v4().to_string();
    let at = "2026-02-03T04:05:06Z";
    let team = json!({
        "id":id,"name":"local","goal":"private-conversation","status":"running","created_at":at,
        "agents":[{"id":"writer","name":"作者","profile_id":"new","session_id":session.id,
            "status":"pending","error":"private-error"}],
        "files":[],"handoffs":[],"checkpoints":[],
        "events":[{"kind":"recovery_started","at":at,"agent_id":"writer","message":run}],
        "recoveries":[{"id":run,"status":"running","started_at":at,"ended_at":null,"retained":[],
            "lanes":[{"agent_id":"writer","name":"作者","session_id":session.id,
                "previous_status":"failed","from_profile":"old","to_profile":"new","cause":"auth",
                "status":"pending","started_at":null,"ended_at":null,"turns":[]}]}]
    })
    .to_string();
    let dir = rt.workspace_outer.join("teams").join(&id);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("team.json");
    std::fs::write(&file, &team).unwrap();
    parse(&[&id, "--json"])
        .unwrap()
        .run(rt.clone())
        .await
        .unwrap();
    let workspace = &rt.workspace_root;
    let params = json!({"workspace":workspace,"id":id,"run_id":run});
    let reply = crate::app_server::dispatch_http(rt.clone(), METHOD, params.clone()).await;
    let result = &reply["result"];
    assert_eq!(result["run"]["id"], run, "{reply}");
    assert_eq!(result["with_billing"], false);
    assert_eq!(result["lanes"][0]["agent_id"], "writer");
    assert_eq!(result["retry_totals"]["attempts"], 0);
    assert!(!result.to_string().contains("private-"));
    let report = Query::deserialize(&params)
        .unwrap()
        .report(rt.clone())
        .await
        .unwrap();
    let text = render(&id, std::slice::from_ref(&report.run), Some(&report));
    assert!(text.contains("重试 · 认证失败") && text.contains("old → new"));
    assert!(!text.contains("额度折算"));
    for malformed in [
        json!([workspace, id, run, true]),
        json!({"workspace":workspace,"id":id}),
        json!({"workspace":"other","id":id,"run_id":run,"with_billing":true}),
        json!({"workspace":workspace,"id":id,"run_id":run,"with_billing":null}),
        json!({"workspace":workspace,"id":id,"run_id":run,"with_billing":"false"}),
        json!({"workspace":workspace,"id":id,"run_id":run,"session_id":session.id}),
        json!({"workspace":workspace,"id":id,"run_id":" "}),
    ] {
        assert!(rpc(rt.clone(), &malformed).await.is_err(), "{malformed}");
    }
    assert_eq!(std::fs::read_to_string(file).unwrap(), team);
    assert!(!dir.join("run.lock").exists());
}
