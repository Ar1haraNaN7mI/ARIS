use super::*;
use crate::{
    project_memory::{Entry, MemoryTrace},
    tests::RuntimeFixture,
    Session, SessionEvent, SessionSettings,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;

mod notifications;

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
    assert_eq!(latest.updated_at, second.updated_at);
    assert_eq!(old.updated_at, first.updated_at);
    assert!(json!(old).get("updated_at").is_none());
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

#[test]
fn bulk_matches_single_for_restored_deleted_active_and_cold_receipts() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let first = store.save("结算日", "私有正文", None).unwrap();
    let retired = store.save("旧渠道", "私有正文", None).unwrap();
    let unused = store.save("无记录", "私有正文", None).unwrap();
    rt.sessions
        .insert(turn("reader", &rt.workspace_root, &first, Some(&retired)));
    let foreign = rt.workspace_root.join("other");
    fs::create_dir_all(&foreign).unwrap();
    rt.sessions
        .insert(turn("other-reader", &foreign, &first, Some(&retired)));
    let second = store
        .save(
            "临时改名",
            "另一版",
            Some((&first.id, &first.updated_at.to_rfc3339())),
        )
        .unwrap();
    let restored = store
        .rollback(
            &first.id,
            1,
            &second.updated_at.to_rfc3339(),
            crate::project_memory::Actor::user("panel"),
        )
        .unwrap();
    store
        .delete(&retired.id, &retired.updated_at.to_rfc3339())
        .unwrap();
    let cold = SessionStore::with_dir(rt.outer_home.join("sessions"));
    cold.insert(turn("writer", &rt.workspace_root, &restored, None));
    let mut active = MemoryTrace::from_context(&json!({"entries":[first, retired]}));
    active.track_turn(store, "writer", "round");
    active.record_search(&json!({"entries":[restored]}).to_string());
    let scan = || store.project_impacts(&cold, &rt.workspace_outer).unwrap();
    let (reports, partial) = scan();
    assert!(!partial);
    assert_eq!(reports.len(), 3);
    assert!(reports
        .windows(2)
        .all(|pair| pair[0].1.latest_updated_at >= pair[1].1.latest_updated_at));
    for (title, report) in &reports {
        let single = store
            .impact(&report.id, &cold, &rt.workspace_outer)
            .unwrap();
        assert_eq!(json!(single), json!(report));
        if report.id == first.id {
            assert_eq!(title, &first.title);
            assert_eq!(report.latest_version, 3);
            assert_eq!(report.rows.len(), 4);
            assert!(
                report.rows[0].active && report.rows[0].searched && report.rows[0].version == 3
            );
            assert!(
                report.rows[1].active && report.rows[1].provided && report.rows[1].version == 1
            );
            assert!(report
                .rows
                .iter()
                .any(|r| r.cited && r.source.id == "reader" && r.version == 1));
            assert!(report
                .rows
                .iter()
                .any(|r| r.cited && r.source.id == "writer" && r.version == 3));
        } else if report.id == retired.id {
            assert_eq!(title, &retired.title);
            assert!(report.deleted);
            assert_eq!(report.rows.len(), 2);
            assert!(report.rows[0].active && !report.rows[1].active && report.rows[1].searched);
            assert!(report.rows.iter().all(|r| r.version == 1));
        } else {
            assert_eq!(report.id, unused.id);
            assert!(report.rows.is_empty());
        }
    }
    assert!(cold.get("reader").is_none());
    let data = serde_json::to_string(&reports).unwrap();
    for secret in ["私有正文", "临时改名", "private statement", "other-reader"] {
        assert!(!data.contains(secret));
    }
    drop(active);
    let deleted = reports.iter().find(|(_, r)| r.id == retired.id).unwrap();
    store
        .purge(&retired.id, &deleted.1.latest_updated_at.to_rfc3339())
        .unwrap();
    let (remaining, partial) = scan();
    assert!(!partial);
    assert_eq!(remaining.len(), 2);
    assert!(remaining
        .iter()
        .all(|(_, r)| r.id != retired.id && !r.rows.iter().any(|row| row.active)));
}

#[test]
fn bulk_attaches_the_exact_retained_answer_and_preserves_compacted_evidence() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let first = store.save("已引用", "按月", None).unwrap();
    let second = store.save("仅交付", "按年", None).unwrap();
    let other = store.save("时间不符", "按天", None).unwrap();
    rt.sessions
        .insert(turn("final", &rt.workspace_root, &first, None));
    let id = uuid::Uuid::new_v4().to_string();
    let dir = rt.workspace_outer.join("teams").join(&id);
    fs::create_dir_all(dir.join("deliveries")).unwrap();
    fs::write(
        dir.join("team.json"),
        json!({
            "id":id,"name":"汇总","status":"completed","created_at":Utc::now(),
            "agents":[{"session_id":"final","id":"writer","name":"主笔","delivery":"final"}]
        })
        .to_string(),
    )
    .unwrap();
    let receipt = dir
        .join("deliveries")
        .join(format!("latest-{:x}.json", Sha256::digest(b"writer")));
    let mut retained = json!({
        "team_id":id,"at":Utc::now(),
        "owner":{"agent_id":"writer","session_id":"final","turn_id":"round","event_id":"reply","artifacts":[]},
        "memory_references":[
            {"id":first.id,"updated_at":first.updated_at,"provided":true,"searched":false,"cited":true},
            {"id":second.id,"updated_at":second.updated_at,"provided":false,"searched":true,"cited":false},
            {"id":other.id,"updated_at":other.updated_at - chrono::Duration::seconds(1),"provided":true,"searched":false,"cited":true}
        ]
    });
    fs::write(&receipt, retained.to_string()).unwrap();
    let scan = || {
        store
            .project_impacts(&rt.sessions, &rt.workspace_outer)
            .unwrap()
    };
    let (reports, partial) = scan();
    assert!(!partial);
    assert_eq!(reports.len(), 3);
    let rows = |id: &str| &reports.iter().find(|(_, r)| r.id == id).unwrap().1.rows;
    let attached = rows(&first.id);
    assert_eq!(attached.len(), 1);
    assert!(attached[0].delivery && attached[0].assistant_id.as_deref() == Some("reply"));
    let detached = rows(&second.id);
    assert_eq!(detached.len(), 1);
    assert_eq!(detached[0].updated_at, second.updated_at);
    assert!(detached[0].delivery && detached[0].assistant_id.is_none() && detached[0].searched);
    assert!(rows(&other.id).is_empty());
    retained["owner"]["session_id"] = json!("different");
    fs::write(&receipt, retained.to_string()).unwrap();
    let (reports, partial) = scan();
    assert!(partial);
    assert!(reports
        .iter()
        .all(|(_, r)| r.incomplete && !r.rows.iter().any(|row| row.delivery)));
}

#[test]
fn bulk_isolates_broken_logs_and_does_not_complete_a_pending_purge() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let good = store.save("可查", "旧正文", None).unwrap();
    let bad = store.save("损坏", "旧正文", None).unwrap();
    let path = store.home().join("notes.json");
    let log = |id: &str| {
        store
            .home()
            .join("versions")
            .join(format!("{:x}.jsonl", Sha256::digest(id.as_bytes())))
    };
    fs::write(log(&bad.id), "truncated").unwrap();
    let mut catalog: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    catalog["pending_purge"] = json!("pending");
    fs::write(&path, catalog.to_string()).unwrap();
    fs::write(log("pending"), "still here").unwrap();
    let (reports, partial) = store
        .project_impacts(&rt.sessions, &rt.workspace_outer)
        .unwrap();
    assert!(partial);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].1.id, good.id);
    assert!(store
        .impact(&bad.id, &rt.sessions, &rt.workspace_outer)
        .is_err());
    assert!(log("pending").exists());
    assert_eq!(fs::read_to_string(&path).unwrap(), catalog.to_string());
}
