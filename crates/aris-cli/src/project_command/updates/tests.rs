use super::*;
use crate::project_command::MemoryCmd;
use crate::{Cli, Commands};
use aris_core::{
    project_memory::{Entry, MemoryReference, ProjectMemory, ResultSource},
    synthesis::impact::memory_updates,
    AppConfig, Runtime, Session, SessionEvent,
};
use clap::Parser;
use serde_json::{json, Value};

#[test]
fn only_local_display_options_are_accepted() {
    let parse = |flags: &[&str]| {
        Cli::try_parse_from(
            ["aris", "memory", "updates"]
                .into_iter()
                .chain(flags.iter().copied()),
        )
    };
    for flags in [
        &[][..],
        &["--json"],
        &["--pending"],
        &["--json", "--pending"],
    ] {
        let Some(Commands::Memory {
            action: MemoryCmd::Updates { pending, json },
        }) = parse(flags).unwrap().command
        else {
            panic!("unexpected action")
        };
        assert_eq!(pending, flags.contains(&"--pending"));
        assert_eq!(json, flags.contains(&"--json"));
    }
    for bad in [
        "--yes",
        "--with-billing",
        "--refresh-prices",
        "foreign-project",
    ] {
        assert!(parse(&[bad]).is_err());
    }
}

fn receipt(entry: &Entry, relation: &str) -> MemoryReference {
    MemoryReference {
        id: entry.id.clone(),
        updated_at: entry.updated_at,
        provided: relation == "provided",
        searched: relation == "searched",
        cited: relation == "cited",
        via_results: if relation == "result" {
            vec![ResultSource {
                result_id: "original".into(),
                team_name: "调研组".into(),
                agent_name: "组长".into(),
                files: vec!["prices.csv".into()],
                relation: "searched".into(),
                ..Default::default()
            }]
        } else {
            vec![]
        },
        needs_confirmation: false,
    }
}

fn conversation(rt: &Runtime, id: &str, references: Vec<MemoryReference>) {
    let at = chrono::Utc::now();
    let mut chat = Session::with_id(id.into());
    chat.cwd = Some(
        if id == "outside" {
            &rt.outer_home
        } else {
            &rt.workspace_root
        }
        .display()
        .to_string(),
    );
    chat.archived = id == "archive";
    chat.append(SessionEvent::AssistantMessage {
        id: "reply".into(),
        text: "private reply".into(),
        at,
        reasoning: None,
        provider_items: None,
        replay_route: None,
    });
    chat.append(SessionEvent::MemoryTrace {
        id: "receipt".into(),
        turn_id: "round".into(),
        assistant_id: "reply".into(),
        at,
        references,
    });
    chat.save_json(&rt.outer_home.join("sessions").join(format!("{id}.json")))
        .unwrap();
}

#[tokio::test]
async fn rpc_and_cli_share_the_project_and_cli_alone_filters_stale_readers() {
    let root = tempfile::tempdir().unwrap();
    let mut config = AppConfig::builtin_default();
    config.paths.outer_home = root.path().join("profile").display().to_string();
    let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
    let memory = ProjectMemory::open(&rt.outer_home, &rt.workspace_root).unwrap();
    let old = memory.save("原口径", "private v1", None).unwrap();
    let new = memory
        .save(
            "定价",
            "private v2",
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap();
    let removed = memory.save("失效", "private old", None).unwrap();
    memory
        .delete(&removed.id, &removed.updated_at.to_rfc3339())
        .unwrap();
    let current = memory.save("另一条", "private only", None).unwrap();
    for id in ["archive", "outside", "awaiting"] {
        conversation(
            &rt,
            id,
            vec![receipt(&old, "result"), receipt(&new, "provided")],
        );
    }
    conversation(&rt, "updated", vec![receipt(&current, "searched")]);
    conversation(
        &rt,
        "both",
        vec![receipt(&old, "cited"), receipt(&new, "searched")],
    );
    conversation(&rt, "deleted", vec![receipt(&removed, "cited")]);
    conversation(&rt, "passive", vec![receipt(&removed, "provided")]);
    let rpc = crate::harness_settings::dispatch(
        &rt,
        "projectMemory/updates",
        &json!({"pending":true,"workspace":rt.outer_home,"id":"outside"}),
    )
    .unwrap()
    .unwrap();
    assert_eq!(rpc["workspace"], json!(rt.workspace_root));
    assert_eq!(rpc["readers"].as_array().unwrap().len(), 6);
    let mut full = Vec::new();
    let mut report = memory_updates(&rt).unwrap();
    let text = render(&report, false);
    assert!(text.contains("已归档") && text.contains("已检索或引用新版"));
    report.generated_at = rpc["generated_at"].as_str().unwrap().into();
    write(&mut full, report, false, true).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&full).unwrap(), rpc);
    assert!(!rpc.to_string().contains("outside") && !rpc.to_string().contains("private"));
    let mut pending = Vec::new();
    write(&mut pending, memory_updates(&rt).unwrap(), true, true).unwrap();
    let data: Value = serde_json::from_slice(&pending).unwrap();
    assert_eq!(data["notes"].as_array().unwrap().len(), 2);
    assert!(!data.to_string().contains("另一条"));
    let readers = data["readers"].as_array().unwrap();
    assert_eq!(readers.len(), 3);
    for (id, status) in [
        ("awaiting", "pending"),
        ("both", "mixed"),
        ("deleted", "deleted"),
    ] {
        assert!(readers
            .iter()
            .any(|r| r["latest"]["session_id"] == id && r["status"] == status));
    }
    let mut pending = Vec::new();
    write(&mut pending, memory_updates(&rt).unwrap(), true, false).unwrap();
    let text = String::from_utf8(pending).unwrap();
    for expected in [
        "未见新版查阅记录",
        "旧版 v1 · 经项目成果",
        "当前 v2 · 系统提供",
        "调研组 · 组长",
        "prices.csv",
        "aris team result-diff awaiting round original",
        "aris memory impact",
        "记忆已删除",
        "旧版更晚",
    ] {
        assert!(text.contains(expected), "{expected}: {text}");
    }
    assert!(!text.contains("archive") && !text.contains("private"));
    assert!(rt.sessions.get("awaiting").is_none());
    assert!(!rt.outer_home.join("events/events.jsonl").exists());
}

#[tokio::test]
async fn notices_and_publications_are_visible_without_readers_and_follow_only_their_own_session() {
    use aris_core::project_memory::{Change, ChangeKind, ReferenceKey};
    use aris_core::synthesis::impact::tracked_updates;
    let root = tempfile::tempdir().unwrap();
    let mut config = AppConfig::builtin_default();
    config.paths.outer_home = root.path().join("profile").display().to_string();
    let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
    let memory = ProjectMemory::open(&rt.outer_home, &rt.workspace_root).unwrap();
    let old = memory.save("标准", "private old", None).unwrap();
    let head = memory
        .save(
            "标准",
            "private new",
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap();
    let key = |e: &Entry| ReferenceKey {
        id: e.id.clone(),
        updated_at: e.updated_at,
    };
    let mut chat = Session::with_id("synced".into());
    chat.cwd = Some(rt.workspace_root.display().to_string());
    let at = chrono::Utc::now();
    chat.append(SessionEvent::TurnStart {
        id: "round".into(),
        at,
        profile_id: None,
        model_id: None,
        family: None,
    });
    chat.append(SessionEvent::UserMessage {
        id: "user".into(),
        at,
        text: "确认".into(),
    });
    chat.append(SessionEvent::MemoryUpdate {
        id: "notice".into(),
        turn_id: "round".into(),
        at,
        model_call_id: None,
        stage: UpdateStage::Refreshed,
        changes: vec![Change {
            kind: ChangeKind::Updated,
            previous: key(&old),
            current: Some(key(&head)),
        }],
    });
    chat.append(SessionEvent::TurnEnd {
        id: "round".into(),
        at,
    });
    chat.save_json(&rt.outer_home.join("sessions/synced.json"))
        .unwrap();
    let mut report = tracked_updates(&rt).unwrap();
    assert!(report.readers.is_empty() && report.teams.is_empty());
    assert_eq!(report.notices.len(), 1);
    assert_eq!(report.notes.len(), 1);
    assert!(memory_updates(&rt).unwrap().notes.is_empty());
    let text = render(&report, false);
    assert!(
        text.contains("已同步变更 v1 → v2") && text.contains("会话 synced"),
        "{text}"
    );
    assert!(!text.contains("没有匹配") && !text.contains("private"));
    report.publications.push(Publication {
        team_id: "t".into(),
        name: "项目".into(),
        archived: false,
        agent_id: "writer".into(),
        agent_name: "作者".into(),
        session_id: "writer-chat".into(),
        note_id: head.id.clone(),
        version: 2,
        updated_at: head.updated_at,
        relation: "cited".into(),
        turn_id: "new".into(),
        at: at.to_rfc3339(),
        files: vec!["brief.md".into()],
        status: "current".into(),
        previous: None,
        revision: "rev".into(),
    });
    let text = render(&report, false);
    assert!(
        text.contains("当前版交付 · 引用 v2")
            && text.contains("brief.md")
            && text.contains("暂无可核对的旧稿")
    );
    conversation(&rt, "awaiting", vec![receipt(&old, "cited")]);
    report.readers = tracked_updates(&rt).unwrap().readers;
    retain_pending(&mut report);
    assert_eq!(report.readers.len(), 1);
    assert!(report.publications.is_empty() && report.notices.is_empty());
    assert_eq!(report.notes.len(), 1);
    assert!(rt.sessions.get("synced").is_none());
}

#[test]
fn pending_includes_downstream_and_blocked_deliveries_without_matching_chat() {
    let team = json!({
        "team_id":"publisher","name":"月报","archived":false,"revision":"rev",
        "lanes":[
            {"agent_id":"writer","session_id":"w","name":"撰稿","status":"affected","files":["draft.md"],
             "memories":[{"id":"old","version":1,"relation":"cited","change":"memory_updated"},
                         {"id":"other","version":1,"relation":"provided","change":"memory_provided"}]},
            {"agent_id":"publisher","session_id":"p","name":"发布","status":"affected","files":["public.html"],
             "memories":[{"id":"old","version":null,"relation":"downstream","change":"downstream"}]},
            {"agent_id":"reviewer","session_id":"r","name":"编辑","status":"review","files":["passive.md"],
             "memories":[{"id":"other","version":1,"relation":"provided","change":"memory_provided"}]}
        ],
        "plan":[{"agent_id":"writer","session_id":"w"},{"agent_id":"publisher","session_id":"p"},
                {"agent_id":"extra","session_id":"e"}]
    });
    let mut archived = team.clone();
    archived["team_id"] = json!("archived");
    archived["archived"] = json!(true);
    let mut blocked = team.clone();
    blocked["team_id"] = json!("blocked");
    blocked["blocked"] = json!("等待用户确认");
    blocked["plan"] = json!([]);
    let mut report = MemoryUpdates {
        workspace:"local".into(), generated_at:"now".into(), incomplete:true,
        warnings:vec!["部分会话缺失".into()], readers: vec![], notices: vec![], publications: vec![],
        notes:serde_json::from_value(json!([
            {"id":"old","title":"价格","version":2,"updated_at":"2026-12-01T00:00:00Z","deleted":false},
            {"id":"other","title":"无关","version":2,"updated_at":"2026-12-01T00:00:00Z","deleted":false}
        ])).unwrap(),
        teams:serde_json::from_value(json!([team,archived,blocked])).unwrap(),
    };
    retain_pending(&mut report);
    assert_eq!(report.notes.len(), 1);
    assert_eq!(report.teams.len(), 2);
    assert_eq!(report.teams[0].lanes.len(), 2);
    assert_eq!(report.teams[0].plan.len(), 3);
    let text = render(&report, true);
    for phrase in [
        "部分会话缺失",
        "v1 → v2",
        "下游依赖",
        "public.html",
        "等待用户确认",
        "aris team impact blocked",
        "aris team estimate publisher",
        "其他待更新角色  extra",
    ] {
        assert!(text.contains(phrase), "{phrase}: {text}");
    }
    for absent in [
        "无关",
        "passive.md",
        "archived",
        "aris team estimate blocked",
    ] {
        assert!(!text.contains(absent));
    }
}
