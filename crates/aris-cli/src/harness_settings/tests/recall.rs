use super::{json, Fixture, Value};
use crate::{project_command::MemoryCmd, Cli, Commands};
use aris_core::{harness::Team, projects, Runtime, SessionEvent};
use clap::Parser;

const PREVIEW: &str = "projectMemory/previewRecall";

fn cli(rt: &Runtime, args: &[&str]) -> anyhow::Result<String> {
    let parsed = Cli::try_parse_from(
        ["aris", "memory", "preview"]
            .into_iter()
            .chain(args.iter().copied()),
    )?;
    let Some(Commands::Memory {
        action: MemoryCmd::Preview(options),
    }) = parsed.command
    else {
        panic!("unexpected command")
    };
    let mut output = Vec::new();
    options.run(rt, &mut output)?;
    Ok(String::from_utf8(output)?)
}

fn team(rt: &Runtime) -> Team {
    let spec = serde_json::from_value(json!({
        "name":"发布前复核", "goal":"核对开票渠道",
        "agents":[
            {"id":"writer","name":"撰稿","profile_id":"gpt","prompt":"核对退款政策"},
            {"id":"reviewer","name":"审稿","profile_id":"gpt","prompt":"检查品牌色"}
        ]
    }))
    .unwrap();
    rt.teams.create(rt, spec).unwrap()
}

#[tokio::test]
async fn plain_and_followup_previews_are_local_and_return_metadata_only() {
    let f = Fixture::new();
    let rt = f.runtime();
    let note = rt
        .project_memory
        .save("退款政策", "只在记忆正文中出现", None)
        .unwrap();
    let view = f
        .call(
            PREVIEW,
            json!({"workspace":rt.workspace_root,"query":"refund"}),
        )
        .unwrap();
    assert_eq!(view["workspace"], json!(rt.workspace_root));
    assert_eq!(view["enabled"], true);
    assert_eq!(view["total"], 1);
    assert_eq!(view["items"][0]["id"], note.id);
    assert_eq!(view["items"][0]["version"], 1);
    assert_eq!(view["items"][0]["needs_confirmation"], false);
    assert!(view["items"][0]["reasons"]
        .as_array()
        .unwrap()
        .contains(&json!("concept")));
    assert!(view.get("session_id").is_none());
    assert!(!view.to_string().contains("只在记忆正文中出现"));
    assert_eq!(
        serde_json::from_str::<Value>(&cli(rt, &["refund", "--json"]).unwrap()).unwrap(),
        view
    );
    let human = cli(rt, &["refund"]).unwrap();
    assert!(
        human.contains("退款政策")
            && human.contains("跨语言")
            && !human.contains("只在记忆正文中出现")
    );

    let chat = rt.sessions.create();
    chat.write().append(SessionEvent::UserMessage {
        id: "m".into(),
        text: "退款政策和未发布的草案".into(),
        at: chrono::Utc::now(),
    });
    rt.sessions.persist_now_result(&chat).unwrap();
    let id = chat.read().id.clone();
    let next = f
        .call(
            PREVIEW,
            json!({"workspace":rt.workspace_root,"query":"继续","session_id":id}),
        )
        .unwrap();
    assert_eq!(next["session_id"], id);
    assert!(next["items"][0]["reasons"]
        .as_array()
        .unwrap()
        .contains(&json!("background")));
    assert!(!next.to_string().contains("未发布的草案"));
    assert_eq!(chat.read().events.len(), 1);
    let observer =
        Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let result = cli(&observer, &["继续", "--session", &id, "--json"]).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&result).unwrap(), next);
    assert!(observer.sessions.get(&id).is_none());
}

#[tokio::test]
async fn cli_resolves_worker_but_desktop_pins_all_three_ids_and_never_starts_work() {
    let f = Fixture::new();
    let rt = f.runtime();
    let team = team(rt);
    let sid = &team.agents[0].session_id;
    rt.project_memory
        .save("退款政策", "内部资料", None)
        .unwrap();
    let admin = f
        .call(
            PREVIEW,
            json!({"workspace":rt.workspace_root,"query":"继续","team_id":team.id}),
        )
        .unwrap();
    assert_eq!(admin["team_id"], team.id);
    assert!(admin.get("session_id").is_none() && admin.get("agent_id").is_none());
    let args = json!({"workspace":rt.workspace_root,"query":"继续","team_id":team.id,"agent_id":"writer","session_id":sid});
    let worker = f.call(PREVIEW, args.clone()).unwrap();
    assert_eq!(worker["team_id"], team.id);
    assert_eq!(worker["agent_id"], "writer");
    assert_eq!(worker["session_id"], json!(sid));
    assert!(worker["items"][0]["reasons"]
        .as_array()
        .unwrap()
        .contains(&json!("background")));
    assert_ne!(worker["items"], admin["items"]);
    let observer =
        Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let resolved = cli(
        &observer,
        &["继续", "--team", &team.id, "--agent", "writer", "--json"],
    )
    .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&resolved).unwrap(), worker);
    assert!(observer.sessions.get(sid).is_none());
    assert!(cli(&observer, &["继续", "--agent", "writer"]).is_err());
    assert!(cli(
        &observer,
        &[
            "继续",
            "--team",
            &team.id,
            "--agent",
            "writer",
            "--session",
            &team.agents[1].session_id
        ]
    )
    .is_err());
    for field in ["team_id", "agent_id", "session_id"] {
        let mut missing = args.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert!(f.call(PREVIEW, missing).is_err());
    }
    let mut wrong = args.clone();
    wrong["session_id"] = json!(team.agents[1].session_id);
    assert!(f.call(PREVIEW, wrong).is_err());
    assert!(f
        .call(
            PREVIEW,
            json!({"workspace":rt.workspace_root,"query":"继续","session_id":sid})
        )
        .is_err());
    assert_eq!(rt.teams.inspection(rt, &team.id).unwrap().status, "idle");
    projects::edit_conversation(
        rt,
        &rt.workspace_root,
        &rt.workspace_outer,
        "team",
        &team.id,
        projects::ConversationEdit::Archive(true),
    )
    .unwrap();
    assert!(f.call(PREVIEW, args).is_err());
    assert!(cli(rt, &["继续", "--team", &team.id]).is_err());
}

#[tokio::test]
async fn reject_stale_workspace_unsafe_ids_foreign_and_archived_sessions() {
    let f = Fixture::new();
    let rt = f.runtime();
    let chat = rt.sessions.create();
    let id = chat.read().id.clone();
    let mut args = json!({"workspace":rt.workspace_root,"query":"内容","session_id":id});
    for patch in [
        json!({"workspace":rt.outer_home}),
        json!({"query":" \t "}),
        json!({"query":5}),
        json!({"agent_id":"writer"}),
        json!({"session_id":"../secret"}),
        json!({"session_id":"..\\other"}),
        json!({"session_id":""}),
        json!({"session_id":null}),
        json!({"session_id":&id[..6]}),
        json!({"team_id":"../team"}),
        json!({"goal":"外部目标"}),
        json!({"messages":[]}),
    ] {
        let mut bad = args.clone();
        bad.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(f.call(PREVIEW, bad).is_err());
    }
    assert!(f.call(PREVIEW, json!({"query":"内容"})).is_err());
    chat.write().archived = true;
    assert!(f.call(PREVIEW, args.clone()).is_err());
    chat.write().archived = false;
    chat.write().cwd = Some(rt.outer_home.to_string_lossy().into_owned());
    assert!(f.call(PREVIEW, args.clone()).is_err());
    args["session_id"] = json!(".");
    assert!(f.call(PREVIEW, args).is_err());
}

#[tokio::test]
async fn disabled_recall_preserves_target_but_hides_all_note_metadata() {
    let f = Fixture::new();
    let rt = f.runtime();
    let team = team(rt);
    let sid = &team.agents[0].session_id;
    rt.project_memory
        .save("退款政策", "内部资料", None)
        .unwrap();
    f.call("settings/update", json!({"patch":{"memory_inject":false}}))
        .unwrap();
    let args = json!({"workspace":rt.workspace_root,"query":"退款政策","team_id":team.id,"agent_id":"writer","session_id":sid});
    let expected = json!({"workspace":rt.workspace_root,"team_id":team.id,"agent_id":"writer","session_id":sid,
        "enabled":false,"total":0,"items":[]});
    assert_eq!(f.call(PREVIEW, args.clone()).unwrap(), expected);
    assert_eq!(
        serde_json::from_str::<Value>(
            &cli(
                rt,
                &[
                    "退款政策",
                    "--team",
                    &team.id,
                    "--agent",
                    "writer",
                    "--json"
                ]
            )
            .unwrap()
        )
        .unwrap(),
        expected
    );
    assert!(cli(rt, &["退款政策"]).unwrap().contains("已关闭"));
    let chat_id = rt.sessions.create().read().id.clone();
    for (field, id) in [("team_id", &team.id), ("session_id", &chat_id)] {
        let mut request = json!({"workspace":rt.workspace_root,"query":"退款政策"});
        request[field] = json!(id);
        let mut expected =
            json!({"workspace":rt.workspace_root,"enabled":false,"total":0,"items":[]});
        expected[field] = json!(id);
        assert_eq!(f.call(PREVIEW, request).unwrap(), expected);
    }
    rt.sessions.set_archived(sid, true).unwrap();
    assert!(f.call(PREVIEW, args).is_err());
}

#[tokio::test]
async fn an_idle_team_referencing_another_workspace_has_no_valid_preview_target() {
    let f = Fixture::new();
    let rt = f.runtime();
    let team = team(rt);
    let sid = &team.agents[0].session_id;
    let worker = rt.sessions.get_or_load(sid).unwrap();
    worker.write().cwd = Some(rt.outer_home.to_string_lossy().into_owned());
    let args = json!({"workspace":rt.workspace_root,"query":"继续","team_id":team.id,"agent_id":"writer","session_id":sid});
    assert!(f.call(PREVIEW, args).is_err());
    assert!(cli(rt, &["继续", "--team", &team.id]).is_err());
    assert!(cli(rt, &["继续", "--team", &team.id, "--agent", "writer"]).is_err());
}
