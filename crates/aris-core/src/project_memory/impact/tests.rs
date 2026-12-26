use super::*;
use crate::{
    project_memory::{Entry, MemoryTrace},
    tests::RuntimeFixture,
    Session, SessionEvent, SessionSettings,
};
use serde_json::json;
use std::fs;

fn turn(sid: &str, cwd: &Path, note: &Entry, newer: Option<&Entry>) -> Session {
    let mut chat = Session::with_id(sid.into());
    chat.cwd = Some(cwd.to_string_lossy().into_owned());
    chat.append(SessionEvent::TurnStart {
        id: "round".into(),
        at: Utc::now(),
        profile_id: Some("profile-a".into()),
        model_id: Some("original-model".into()),
        family: None,
    });
    chat.append(SessionEvent::UserMessage {
        id: "u".into(),
        text: "Bearer should-not-escape".into(),
        at: Utc::now(),
    });
    let mut trace = MemoryTrace::from_context(&json!({"entries":[note]}));
    if let Some(newer) = newer {
        trace.record_search(&json!({"entries":[newer]}).to_string());
    }
    let text = format!("private statement 【记忆：{}】", note.title);
    chat.append(SessionEvent::AssistantMessage {
        id: "reply".into(),
        text: text.clone(),
        at: Utc::now(),
        provider_items: None,
        replay_route: None,
        reasoning: None,
    });
    trace.append_to(&mut chat, "round", "reply", &text);
    chat.append(SessionEvent::TurnEnd {
        id: "round".into(),
        at: Utc::now(),
    });
    chat
}

#[test]
fn matches_versions_in_one_reply_without_promoting_cold_sessions_or_leaking_content() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let first = store.save("口径", "按自然周", None).unwrap();
    let second = store
        .save(
            "口径",
            "按自然月",
            Some((&first.id, &first.updated_at.to_rfc3339())),
        )
        .unwrap();
    let other = store.save("别的约定", "互不影响", None).unwrap();
    let mut chat = turn("ordinary", &rt.workspace_root, &first, Some(&second));
    chat.archived = true;
    rt.sessions.insert(chat.clone());
    let cold = SessionStore::with_dir(rt.outer_home.join("sessions"));
    let scan = || store.impact(&first.id, &cold, &rt.workspace_outer).unwrap();
    let report = scan();
    assert_eq!(report.latest_version, 2);
    assert!(!report.incomplete);
    assert_eq!(report.rows.len(), 2);
    let latest = &report.rows[0];
    let old = &report.rows[1];
    assert!(latest.searched && !latest.provided && latest.version == 2);
    assert!(old.provided && !old.searched && old.version == 1);
    assert!(!old.cited && !latest.cited);
    assert_eq!(old.assistant_id, latest.assistant_id);
    assert_eq!(latest.model_id.as_deref(), Some("original-model"));
    assert!(latest.source.archived);
    assert_eq!(latest.source.name, "ordinary");
    let json = serde_json::to_string(&report).unwrap();
    for text in [
        "口径",
        "按自然周",
        "按自然月",
        "private statement",
        "should-not-escape",
    ] {
        assert!(!json.contains(text));
    }
    assert!(store
        .impact(&other.id, &cold, &rt.workspace_outer)
        .unwrap()
        .rows
        .is_empty());
    assert!(cold.get("ordinary").is_none());
    // Rewriting a saved transcript (including compaction or deletion) invalidates
    // its summary. A removed answer or changed turn cannot inherit a reference.
    chat.events
        .retain(|e| !matches!(e, SessionEvent::AssistantMessage { .. }));
    rt.sessions.insert(chat);
    assert!(scan().rows.is_empty());
    assert!(cold.get("ordinary").is_none());
    let live = rt
        .sessions
        .insert(turn("ordinary", &rt.workspace_root, &first, None));
    assert!(scan().rows[0].cited);
    if let SessionEvent::TurnStart { id, .. } = &mut live.write().events[0] {
        *id = "different".into();
    }
    assert!(store
        .impact(&first.id, &rt.sessions, &rt.workspace_outer)
        .unwrap()
        .rows
        .is_empty());
    rt.sessions.delete("ordinary").unwrap();
    assert!(scan().rows.is_empty());
}

#[test]
fn scopes_rosters_active_turns_and_archived_chats_without_recovering_a_team() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let note = store.save("发布渠道", "先发站内", None).unwrap();
    let other = rt.workspace_root.join("other");
    fs::create_dir_all(&other).unwrap();
    for sid in ["planner", "worker", "hidden", "foreign", "plain"] {
        let root = if sid == "foreign" {
            &other
        } else {
            &rt.workspace_root
        };
        rt.sessions.insert(turn(sid, root, &note, None));
    }
    let add_team = |name: &str, worker: &str, admin: &str| {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = rt.workspace_outer.join("teams").join(&id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("team.json"),
            json!({
                "id":id,"name":name,"status":"running","archived":true,
                "created_at":Utc::now(),"admin":{"session_id":admin},
                "agents":[{"session_id":worker,"id":"writer","name":"写稿人"}]
            })
            .to_string(),
        )
        .unwrap();
        dir
    };
    let visible = add_team("发布", "worker", "planner");
    add_team("foreign-team", "hidden", "foreign");
    let mut live = MemoryTrace::from_context(&json!({"entries":[note]}));
    live.track_turn(store, "plain", "round");
    let scan = || {
        store
            .impact(&note.id, &rt.sessions, &rt.workspace_outer)
            .unwrap()
    };
    let report = scan();
    assert!(!report.incomplete);
    assert_eq!(report.rows.len(), 4);
    assert!(report.rows[0].active && report.rows[0].assistant_id.is_none());
    assert_eq!(report.rows[0].source.session_id, "plain");
    assert_eq!(
        report
            .rows
            .iter()
            .filter(|r| r.source.kind == "team" && r.source.archived)
            .count(),
        2
    );
    let row = |sid: &str| {
        report
            .rows
            .iter()
            .find(|r| r.source.session_id == sid)
            .unwrap()
    };
    assert_eq!(row("planner").source.agent_name.as_deref(), Some("Admin"));
    assert_eq!(row("worker").source.agent_id.as_deref(), Some("writer"));
    assert_eq!(row("worker").source.agent_name.as_deref(), Some("写稿人"));
    assert_eq!(fs::read_dir(visible).unwrap().count(), 1);
    drop(live);
    assert_eq!(scan().rows.len(), 3);
    fs::write(
        rt.outer_home.join("sessions").join("unreadable.json"),
        "broken",
    )
    .unwrap();
    assert!(scan().incomplete);
    store
        .delete(&note.id, &note.updated_at.to_rfc3339())
        .unwrap();
    let deleted = scan();
    assert!(deleted.deleted);
    assert!(deleted.rows.iter().all(|r| r.version == 1));
    store
        .purge(&note.id, &deleted.latest_updated_at.to_rfc3339())
        .unwrap();
    assert!(store
        .impact(&note.id, &rt.sessions, &rt.workspace_outer)
        .is_err());
}
