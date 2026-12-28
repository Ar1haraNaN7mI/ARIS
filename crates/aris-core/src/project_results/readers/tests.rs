use super::*;
use crate::tests::RuntimeFixture;
use std::fs;
use uuid::Uuid;

fn source(turn: &str) -> DeliverySource {
    DeliverySource {
        agent_id: "writer".into(),
        session_id: "author".into(),
        task_id: Some("task".into()),
        run_id: Some(format!("run-{turn}")),
        turn_id: turn.into(),
        event_id: format!("answer-{turn}"),
        text: format!("private report {turn}"),
        references: vec![],
        artifacts: vec![],
    }
}

fn append(chat: &mut Session, turn: &str, team: &str, stage: &str, ok: bool) {
    let at = Utc::now();
    let result_id = format!("{team}.{}", "a".repeat(64));
    chat.events.push(SessionEvent::TurnStart {
        id: turn.into(),
        at,
        profile_id: None,
        model_id: None,
        family: None,
    });
    chat.events.push(
        serde_json::from_value(json!({
            "type":"model_receipt", "id":format!("request-{turn}"), "turn_id":turn, "at":at,
            "receipt":{"stage":stage,"usage":{"protocol":"responses","model":"mock"},
                "call_id":"request","attempt":1,"route":"primary","status":"success",
                "elapsed_ms":1,"metered":false}
        }))
        .unwrap(),
    );
    chat.events.push(SessionEvent::ToolCall {
        id: format!("tool-{turn}"),
        call_id: "call_0".into(),
        name: NAME.into(),
        arguments: json!({"action":"read","result_id":result_id}),
        at,
    });
    chat.events.push(SessionEvent::ToolResult {
        id: format!("response-{turn}"),
        call_id: "call_0".into(),
        name: NAME.into(),
        ok,
        at,
        content: json!({"action":"read","result":{"team_id":team,"result_id":result_id,
            "agent_id":"writer","session_id":"author"}})
        .to_string(),
    });
}

#[test]
fn reads_do_not_require_a_memory_or_a_final_answer_but_belong_to_the_native_session() {
    let team = Uuid::new_v4().to_string();
    let author = source("new");
    let mut chat = Session::new();
    append(&mut chat, "first", &team, "chat", true);
    append(&mut chat, "failed", &team, "chat", false);
    let rounds = collect(&chat, &team, &author, "chat");
    assert_eq!(rounds.len(), 1);
    assert_eq!(rounds[0].turn, "first");
    assert!(!rounds[0].uncertain);
    assert_eq!(rounds[0].reads.len(), 1);
    assert!(collect(&chat, &team, &author, "worker").is_empty());
    let mut fork = chat.fork_clone();
    assert!(collect(&fork, &team, &author, "chat").is_empty());
    let mut partial = chat.clone();
    partial.events.remove(0);
    assert!(collect(&partial, &team, &author, "chat")[0].uncertain);
    append(&mut fork, "own", &team, "chat", true);
    let owned = collect(&fork, &team, &author, "chat");
    assert_eq!(owned.len(), 1);
    assert_eq!(owned[0].turn, "own");
    let mut replacement = author;
    replacement.session_id = "replacement".into();
    assert!(collect(&fork, &team, &replacement, "chat").is_empty());
}

#[test]
fn a_corrupt_followup_or_duplicated_turn_keeps_the_latest_read_uncertain() {
    let team = Uuid::new_v4().to_string();
    let author = source("new");
    let mut worker = Session::new();
    append(&mut worker, "first", &team, "worker", true);
    append(&mut worker, "latest", &team, "worker", true);
    let SessionEvent::ToolResult { content, .. } = worker.events.last_mut().unwrap() else {
        unreachable!()
    };
    content.pop();
    let reads = collect(&worker, &team, &author, "worker");
    assert_eq!(reads.len(), 2);
    assert!(!reads[0].uncertain);
    assert!(reads[1].uncertain);
    append(&mut worker, "first", &team, "worker", true);
    assert!(collect(&worker, &team, &author, "worker")
        .iter()
        .all(|r| r.uncertain));
}

#[test]
fn version_checks_the_historical_body_and_preserves_the_current_turn_on_rename() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let runtime = &fixture.runtime;
    let team = Uuid::new_v4().to_string();
    let path = runtime
        .workspace_outer
        .join("teams")
        .join(&team)
        .join("deliveries");
    fs::create_dir_all(&path).unwrap();
    let publish = |turn: &str| {
        let source = source(turn);
        let at = Utc::now().to_rfc3339();
        let snapshot = json!({"team_id":team,"owner":source,"at":at,"sources":[],"tunnels":[]});
        let key = format!("{}\0{}", source.agent_id, source.turn_id);
        fs::write(
            path.join(format!("run-{:x}.json", Sha256::digest(key.as_bytes()))),
            snapshot.to_string(),
        )
        .unwrap();
        let meta = publication_meta(runtime, &team, "原团队", "编辑", &source, &at).unwrap();
        (read_payload(&meta, source.clone()), source, at)
    };
    let (old, _, _) = publish("old");
    let (new, author, at) = publish("new");
    let current = Publication {
        meta: publication_meta(runtime, &team, "新团队名", "主编", &author, &at).unwrap(),
        source: author,
        memory: vec![],
    };
    assert_ne!(current.meta["result_id"], new["result"]["result_id"]);
    let mut cache = HashMap::new();
    assert_eq!(
        version(runtime, &team, &current, &old, &mut cache),
        Some(false)
    );
    assert_eq!(
        version(runtime, &team, &current, &new, &mut cache),
        Some(true)
    );
    let mut tampered = new;
    tampered["text"] = json!("other body");
    assert_eq!(
        version(runtime, &team, &current, &tampered, &mut cache),
        None
    );
    assert_eq!(cache.len(), 2);
}

#[test]
fn roster_handles_admin_aliases_and_reserves_ambiguous_or_archived_workers() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let runtime = &fixture.runtime;
    let ledger = |archived, agents: Value, admin: Value| {
        let id = Uuid::new_v4().to_string();
        let root = runtime.workspace_outer.join("teams").join(&id);
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("team.json"),
            json!({"id":id,"name":"团队","archived":archived,
             "status":"completed","created_at":Utc::now(),"agents":agents,"admin":admin})
            .to_string(),
        )
        .unwrap();
    };
    ledger(
        false,
        json!([{"id":"editor","session_id":"worker"},{"id":"controller","session_id":"admin"}]),
        json!({"session_id":"admin"}),
    );
    ledger(
        true,
        json!([{"id":"archived","session_id":"old"}]),
        Value::Null,
    );
    let (owners, partial) = roster(runtime).unwrap();
    assert!(!partial);
    assert_eq!(
        owners["worker"].as_ref().unwrap().agent_id.as_deref(),
        Some("editor")
    );
    let admin = owners["admin"].as_ref().unwrap();
    assert!(admin.agent_id.is_none());
    assert_eq!(admin.agent_name.as_deref(), Some("Admin"));
    assert!(owners["old"].is_none());
    ledger(
        false,
        json!([{"id":"other","session_id":"worker"}]),
        json!({"session_id":"controller"}),
    );
    let (owners, partial) = roster(runtime).unwrap();
    assert!(partial);
    assert!(owners["worker"].is_none());
    assert!(owners["controller"].as_ref().unwrap().agent_id.is_none());
}
