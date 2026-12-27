use super::*;
use crate::{Cli, Commands, TeamCmd};
use aris_core::AppConfig;
use clap::Parser;

#[test]
fn team_feedback_always_inspects_without_booting_agents_and_rejects_partial_targets() {
    let parse = |options: &[&str]| {
        Cli::try_parse_from(
            ["aris", "team", "feedback"]
                .into_iter()
                .chain(options.iter().copied()),
        )
    };
    for options in [
        &[][..],
        &["t", "writer"],
        &["t", "writer", "adopted", "--run", "run-id"],
        &["t", "writer", "revise", "--json"],
        &["t", "writer", "clear"],
        &["--forget", "exact-token"],
        &["--partners", "--json"],
        &["--helpers", "--json"],
        &["--workflows"],
        &["--workflows", "--for-goal", "调研后写推广文案", "--json"],
        &["--cowork", "team-id"],
        &[
            "t",
            "writer",
            "adopted",
            "--tunnel",
            "c",
            "--message",
            "m",
            "--run",
            "r",
        ],
    ] {
        let Some(Commands::Team { action }) = parse(options).unwrap().command else {
            panic!()
        };
        assert!(matches!(action, TeamCmd::Feedback(_)) && action.inspection_only());
    }
    for options in [
        &["t"][..],
        &["t", "writer", "maybe"],
        &["t", "writer", "--forget", "other"],
        &["--run", "r"],
        &["--partners", "--forget", "other"],
        &["t", "writer", "revise", "--partners"],
        &["--helpers", "--partners"],
        &["--workflows", "--partners"],
        &["--workflows", "--forget", "t"],
        &["--workflows", "t", "a"],
        &["--for-goal", "写推广文案"],
        &["--helpers", "--cowork", "t"],
        &["t", "writer", "--helpers"],
        &["t", "writer", "--tunnel", "c"],
        &["t", "writer", "--message", "m"],
        &["--tunnel", "c", "--message", "m"],
    ] {
        assert!(parse(options).is_err());
    }
}

#[test]
fn the_feedback_endpoints_reject_mixed_projects_unpinned_edits_and_injected_scores() {
    let temp = tempfile::tempdir().unwrap();
    let mut config = AppConfig::builtin_default();
    config.paths.outer_home = temp.path().join("outer").display().to_string();
    let rt = Runtime::open_for_inspection(config, temp.path().to_owned()).unwrap();
    let workspace = &rt.workspace_root;
    assert_eq!(
        rpc(&rt, true, &json!({"workspace": workspace})).unwrap()["records"],
        json!([])
    );
    assert!(rpc(&rt, true, &json!({"workspace":"another","forget":"token"})).is_err());
    assert!(rpc(
        &rt,
        true,
        &json!({"workspace":workspace,"rating":"adopted"})
    )
    .is_err());
    let base = json!({"workspace":workspace,"id":"t","session_id":"s","agent_id":"a","run_id":"r"});
    for field in ["tunnel_id", "message_id", "turn_id"] {
        for value in [Value::Null, json!("id")] {
            let mut partial = base.clone();
            partial[field] = value;
            assert!(rpc(&rt, false, &partial)
                .unwrap_err()
                .to_string()
                .contains("同时指定"));
        }
    }
    for field in ["expected", "revision", "rating"] {
        let mut update = base.clone();
        update[field] = Value::Null;
        let error = rpc(&rt, false, &update).unwrap_err();
        assert!(error.to_string().contains("重新打开交付评价"), "{error}");
    }
    for field in [
        "model",
        "weight",
        "quality",
        "category",
        "efficiency",
        "effort",
        "cowork",
        "workflow",
        "workflows",
        "requester_model",
        "start_ms",
        "result_ms",
    ] {
        let mut update = base.clone();
        update[field] = json!("untrusted");
        assert!(rpc(&rt, false, &update)
            .unwrap_err()
            .to_string()
            .contains("评价参数"));
    }
    assert!(!rt.project_memory.home().join("learn").exists());
}
