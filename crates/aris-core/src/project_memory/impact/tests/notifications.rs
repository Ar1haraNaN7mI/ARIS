use super::*;
use crate::project_memory::{Change, ChangeKind, ReferenceKey};

fn update(id: &str, old: &Entry, head: &Entry, call: Option<&str>) -> SessionEvent {
    let key = |entry: &Entry| ReferenceKey {
        id: entry.id.clone(),
        updated_at: entry.updated_at,
    };
    SessionEvent::MemoryUpdate {
        id: id.into(),
        turn_id: "round".into(),
        model_call_id: call.map(str::to_owned),
        stage: UpdateStage::Refreshed,
        changes: vec![Change {
            kind: ChangeKind::Updated,
            previous: key(old),
            current: Some(key(head)),
        }],
        at: Utc::now(),
    }
}

fn receipt(attempt: u32, status: &str, role: &str) -> SessionEvent {
    serde_json::from_value(json!({
        "type":"model_receipt", "id": format!("attempt-{attempt}"), "turn_id":"round",
        "at": Utc::now(), "receipt":{
            "stage":role,"call_id":"bound", "attempt":attempt, "route":"primary", "status":status,
            "elapsed_ms":7, "metered":true,
            "usage":{"protocol":"responses","model":"model","request_id":"private-gateway-id"}
        }
    }))
    .unwrap()
}

fn revise(store: &ProjectMemory, old: &Entry, content: &str) -> Entry {
    store
        .save(
            &old.title,
            content,
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap()
}

#[test]
fn update_only_sessions_keep_the_latest_verified_head_without_manufacturing_a_read() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let old = store.save("口径", "按自然周", None).unwrap();
    let middle = revise(store, &old, "按自然月");
    let head = revise(store, &middle, "按季度");
    let other = store.save("其他", "按天", None).unwrap();
    let mut chat = turn("plain", &rt.workspace_root, &old, None);
    chat.events.truncate(1);
    let mut earlier = update("later-clock", &old, &head, None);
    if let SessionEvent::MemoryUpdate { stage, at, .. } = &mut earlier {
        *stage = UpdateStage::Late;
        *at = Utc::now() + chrono::Duration::days(1);
    }
    chat.append(earlier);
    chat.append(receipt(1, "failed", "chat"));
    chat.append(receipt(2, "success", "chat"));
    chat.append(update("exact", &middle, &head, Some("bound")));
    chat.append(update("stale", &old, &middle, None));
    chat.append(update("cross-id", &other, &head, None));
    chat.append(update("backwards", &head, &old, None));
    let mut unknown = old.clone();
    unknown.updated_at -= chrono::Duration::nanoseconds(1);
    chat.append(update("unknown", &unknown, &head, None));
    let mut flagged = update("flagged", &old, &head, None);
    if let SessionEvent::MemoryUpdate { changes, .. } = &mut flagged {
        changes[0].kind = ChangeKind::Flagged;
    }
    chat.append(flagged);
    chat.append(SessionEvent::TurnEnd {
        id: "round".into(),
        at: Utc::now(),
    });
    chat.append(update("outside", &old, &head, None));
    let mut foreign = chat.clone();
    foreign.id = "foreign".into();
    let path = rt.workspace_root.join("other");
    fs::create_dir_all(&path).unwrap();
    foreign.cwd = Some(path.to_string_lossy().into_owned());
    rt.sessions.insert(foreign);
    rt.sessions.insert(chat);
    let cold = SessionStore::with_dir(rt.outer_home.join("sessions"));
    let scan = || store.impact(&head.id, &cold, &rt.workspace_outer).unwrap();
    let report = scan();
    assert!(report.rows.is_empty() && !report.incomplete);
    assert_eq!(report.updates.len(), 1);
    let notice = &report.updates[0];
    assert_eq!(notice.source.session_id, "plain");
    assert_eq!(notice.event_id, "exact");
    assert_eq!(notice.turn_id, "round");
    assert_eq!(notice.model_call_id.as_deref(), Some("bound"));
    assert_eq!((notice.previous_version, notice.version), (2, 3));
    assert_eq!(notice.previous_updated_at, middle.updated_at);
    assert_eq!(notice.updated_at, head.updated_at);
    let encoded = json!(notice);
    assert_eq!(encoded["kind"], "chat");
    for private in ["按季度", "按自然月", "private-gateway-id"] {
        assert!(!encoded.to_string().contains(private));
    }
    let (reports, partial) = store.project_impacts(&cold, &rt.workspace_outer).unwrap();
    assert!(!partial);
    assert_eq!(
        json!(reports.iter().find(|(_, r)| r.id == head.id).unwrap().1),
        json!(report)
    );
    assert!(store
        .impact(&other.id, &cold, &rt.workspace_outer)
        .unwrap()
        .updates
        .is_empty());
    assert!(cold.get("plain").is_none());
    let next = revise(store, &head, "按季度修订");
    assert!(scan().updates.is_empty());
    store
        .delete(&next.id, &next.updated_at.to_rfc3339())
        .unwrap();
    assert!(scan().updates.is_empty());
}

#[test]
fn compacted_notices_stay_visible_without_guessing_missing_or_ambiguous_calls() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let old = store.save("预算", "10", None).unwrap();
    let head = revise(store, &old, "20");
    let original = update("sync", &old, &head, Some("bound"));
    let mut chat = Session::with_id("owner".into());
    chat.cwd = Some(rt.workspace_root.to_string_lossy().into_owned());
    let live = rt.sessions.insert(chat);
    let scan = |events: Vec<SessionEvent>| {
        live.write().events = events;
        let report = store
            .impact(&head.id, &rt.sessions, &rt.workspace_outer)
            .unwrap();
        assert!(report.rows.is_empty());
        report.updates
    };
    let ok = receipt(1, "success", "chat");
    let end = SessionEvent::TurnEnd {
        id: "round".into(),
        at: Utc::now(),
    };
    let valid = scan(vec![ok.clone(), original.clone(), end.clone()]);
    assert_eq!(valid[0].model_call_id.as_deref(), Some("bound"));
    let mut wrong = ok.clone();
    if let SessionEvent::ModelReceipt { turn_id, .. } = &mut wrong {
        *turn_id = "different".into();
    }
    for events in [
        vec![ok.clone(), update("legacy", &old, &head, None)],
        vec![original.clone()],
        vec![wrong, original.clone()],
        vec![receipt(2, "success", "chat"), original.clone()],
        vec![receipt(1, "failed", "chat"), original.clone()],
        vec![receipt(1, "success", "worker"), original.clone()],
        vec![original.clone(), ok.clone()],
        vec![ok.clone(), ok.clone(), original.clone()],
        vec![
            ok.clone(),
            original.clone(),
            update("reuse", &old, &head, Some("bound")),
        ],
    ] {
        let kept = scan(events);
        assert_eq!(kept.len(), 1);
        assert!(json!(kept[0]).get("model_call_id").is_none());
    }
    let mut late = original.clone();
    if let SessionEvent::MemoryUpdate { stage, .. } = &mut late {
        *stage = UpdateStage::Late;
    }
    let kept = scan(vec![ok, late, end]);
    assert_eq!(kept[0].stage, UpdateStage::Late);
    assert!(kept[0].model_call_id.is_none());
    let mut other = turn("owner", &rt.workspace_root, &old, None)
        .events
        .remove(0);
    if let SessionEvent::TurnStart { id, .. } = &mut other {
        *id = "different".into();
    }
    assert!(scan(vec![other, original.clone()]).is_empty());
    let closed = SessionEvent::TurnEnd {
        id: "different".into(),
        at: Utc::now(),
    };
    assert!(scan(vec![original, closed]).is_empty());
}

#[test]
fn request_identity_stays_with_the_exact_team_role_and_session() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let old = store.save("权限", "只读", None).unwrap();
    let head = revise(store, &old, "可编辑");
    let id = uuid::Uuid::new_v4().to_string();
    let dir = rt.workspace_outer.join("teams").join(&id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("team.json"),
        json!({
            "id":id,"name":"协作组","status":"completed","archived":true,
            "created_at":Utc::now(),"admin":{"session_id":"lead"},
            "agents":[{"session_id":"first","id":"one","name":"编辑"},
                      {"session_id":"second","id":"two","name":"编辑"}]
        })
        .to_string(),
    )
    .unwrap();
    for (sid, stage) in [("lead", "admin"), ("first", "worker"), ("second", "chat")] {
        let mut chat = turn(sid, &rt.workspace_root, &old, None);
        chat.events.truncate(1);
        chat.append(receipt(1, "success", stage));
        chat.append(update("sync", &old, &head, Some("bound")));
        rt.sessions.insert(chat);
    }
    let report = store
        .impact(&head.id, &rt.sessions, &rt.workspace_outer)
        .unwrap();
    assert!(report.rows.is_empty());
    assert_eq!(report.updates.len(), 3);
    for notice in report.updates {
        assert_eq!(notice.source.kind, "team");
        assert_eq!(notice.source.id, id);
        assert!(notice.source.archived);
        let sid = notice.source.session_id.as_str();
        assert_eq!(
            notice.model_call_id.as_deref(),
            (sid != "second").then_some("bound")
        );
        let expected = match sid {
            "lead" => None,
            "first" => Some("one"),
            "second" => Some("two"),
            _ => panic!("unexpected source session"),
        };
        assert_eq!(notice.source.agent_id.as_deref(), expected);
    }
}
