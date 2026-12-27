use super::*;
use crate::{synthesis::DeliveryArtifact, tests::RuntimeFixture};
use uuid::Uuid;

fn start(id: &str) -> SessionEvent {
    SessionEvent::TurnStart {
        id: id.into(),
        at: Utc::now(),
        profile_id: None,
        model_id: None,
        family: None,
    }
}

fn pair(payload: &Value) -> [SessionEvent; 2] {
    let at = Utc::now();
    [
        SessionEvent::ToolCall {
            id: Uuid::new_v4().to_string(),
            call_id: "call".into(),
            name: NAME.into(),
            arguments: json!({"action":"read","result_id":payload["result"]["result_id"]}),
            at,
        },
        SessionEvent::ToolResult {
            id: Uuid::new_v4().to_string(),
            call_id: "call".into(),
            name: NAME.into(),
            ok: true,
            content: payload.to_string(),
            at,
        },
    ]
}

#[test]
fn only_an_unambiguous_success_in_the_selected_turn_can_supply_the_original() {
    let value = json!({"action":"read","result":{"result_id":"target"}});
    let [call, result] = pair(&value);
    let mut failed = result.clone();
    if let SessionEvent::ToolResult { ok, .. } = &mut failed {
        *ok = false;
    }
    let mut search = call.clone();
    if let SessionEvent::ToolCall { arguments, .. } = &mut search {
        arguments["action"] = json!("search");
    }
    let mut truncated = result.clone();
    if let SessionEvent::ToolResult { content, .. } = &mut truncated {
        content.pop();
    }
    let mut renamed = result.clone();
    if let SessionEvent::ToolResult { name, .. } = &mut renamed {
        *name = "read_file".into();
    }
    for body in [
        vec![result.clone(), call.clone()],
        vec![call.clone(), start("next"), result.clone()],
        vec![
            call.clone(),
            SessionEvent::TurnEnd {
                id: "turn".into(),
                at: Utc::now(),
            },
            result.clone(),
        ],
        vec![call.clone(), failed],
        vec![search, result.clone()],
        vec![call.clone(), renamed],
        vec![call.clone(), truncated],
        vec![call.clone(), call.clone(), result.clone()],
        vec![call.clone(), result.clone(), result.clone()],
        vec![call, result, start("turn")],
    ] {
        let mut events = vec![start("turn")];
        events.extend(body);
        assert!(original(&events, "turn", "target").is_err(), "{events:?}");
    }
}

#[test]
fn provider_call_ids_can_restart_each_step_but_a_reply_cannot_cross_steps() {
    let current = json!({"action":"read","result":{"result_id":"target"},"text":"verified"});
    let [mut search, mut hits] = pair(&current);
    if let SessionEvent::ToolCall { arguments, .. } = &mut search {
        *arguments = json!({"action":"search","query":"month"});
    }
    if let SessionEvent::ToolResult { content, .. } = &mut hits {
        *content = json!({"action":"search","results":[]}).to_string();
    }
    let step = |id: &str| SessionEvent::StepStart {
        id: id.into(),
        turn_id: "turn".into(),
        at: Utc::now(),
    };
    let mut transcript = vec![
        start("prior"),
        start("turn"),
        step("search"),
        search,
        hits,
        step("read"),
    ];
    let [call, result] = pair(&current);
    transcript.extend([call.clone(), result.clone()]);
    assert_eq!(original(&transcript, "turn", "target").unwrap(), current);
    assert_eq!(
        reread(&transcript, "prior", &current).unwrap()["turn_id"],
        "turn"
    );
    assert!(original(
        &[start("turn"), step("1"), call, step("2"), result],
        "turn",
        "target"
    )
    .is_err());
    transcript.push(step("again"));
    transcript.extend(pair(
        &json!({"action":"read","result":{"result_id":"target"},"text":"conflicting"}),
    ));
    assert!(original(&transcript, "turn", "target").is_err());
    assert!(reread(&transcript, "prior", &current).is_none());
}

#[test]
fn reread_requires_later_matching_contents_and_retains_the_latest_tool_time() {
    let current =
        json!({"action":"read","result":{"result_id":"current"},"text":"final","files":[]});
    let mut events = vec![start("earlier")];
    events.extend(pair(&current));
    events.push(start("selected"));
    events.extend(pair(&current));
    assert!(reread(&events, "selected", &current).is_none());
    events.push(start("first"));
    events.extend(pair(&current));
    events.push(start("last"));
    let mut alternate_guidance = current.clone();
    alternate_guidance["usage"] = json!("earlier guidance");
    let last = pair(&alternate_guidance);
    let at = last[1].occurred_at();
    events.extend(last);
    events.push(start("mismatch"));
    let mut wrong = current.clone();
    wrong["text"] = json!("edited");
    events.extend(pair(&wrong));
    events.push(start("different"));
    wrong["result"]["result_id"] = json!("different");
    events.extend(pair(&wrong));
    assert_eq!(
        reread(&events, "selected", &current).unwrap(),
        json!({"turn_id":"last","at":at})
    );
}

#[test]
fn missing_snapshot_preserves_only_a_complete_local_receipt_and_never_follows_its_file_path() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let source = DeliverySource {
        agent_id: "editor".into(),
        session_id: Uuid::new_v4().to_string(),
        task_id: None,
        run_id: None,
        turn_id: "publication".into(),
        event_id: "answer".into(),
        text: "report".into(),
        references: vec![],
        artifacts: vec![DeliveryArtifact {
            path: "old.md".into(),
            text: "old".into(),
            size_bytes: 3,
            sha256: format!("{:x}", Sha256::digest(b"old")),
            event_id: "write".into(),
            task_id: None,
            run_id: None,
            reused: false,
        }],
    };
    let team = Uuid::new_v4().to_string();
    let meta = publication_meta(
        rt,
        &team,
        "原团队",
        "编辑",
        &source,
        &Utc::now().to_rfc3339(),
    )
    .unwrap();
    let id = meta["result_id"].as_str().unwrap();
    let value = read_payload(&meta, source);
    let chat = rt.sessions.create();
    let session_id = chat.read().id.clone();
    chat.write().events.push(start("reader"));
    chat.write().events.extend(pair(&value));
    let inspect = || compare(rt, &session_id, "reader", id);
    let output = inspect().unwrap();
    assert_eq!(output["status"], "unavailable");
    assert_eq!(output["reason"], "missing_snapshot");
    assert_eq!(output["before"], value);
    assert!(output["current"].is_null() && output["reread"].is_null());
    assert_eq!(chat.read().events.len(), 3);
    for (path, invalid) in [
        ("/result/team_id", json!(Uuid::new_v4().to_string())),
        ("/files/0/path", json!("other.md")),
        ("/files/0/text", json!("different")),
        ("/result/session_id", json!("")),
        ("/result/reference_count", json!(1)),
        ("/saved_at", Value::Null),
        ("/references", Value::Null),
    ] {
        let mut forged = value.clone();
        *forged.pointer_mut(path).unwrap() = invalid;
        assert!(verify(rt, &forged, &team).is_err(), "{path}");
    }
    chat.write().archived = true;
    assert!(inspect().is_err());
    chat.write().archived = false;
    chat.write().cwd = Some(rt.outer_home.display().to_string());
    assert!(inspect().is_err());
    chat.write().cwd = Some(rt.workspace_root.display().to_string());
    rt.settings.write().memory_inject = false;
    assert!(inspect().is_err());
}
