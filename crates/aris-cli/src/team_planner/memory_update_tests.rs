use super::*;
use aris_core::project_memory::{ChangeKind, UpdateStage};

fn sent_note(request: &Value, id: &str) -> Value {
    let current = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .unwrap();
    let body: Value = serde_json::from_str(current["content"].as_str().unwrap()).unwrap();
    body["project_memory"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .cloned()
        .expect("the current admin request recalled the note")
}

#[tokio::test]
async fn admin_highlights_a_cited_revision_once_on_the_next_turn_in_the_same_session() {
    let root = TestRoot::new();
    let replies = [
        "已核对。【记忆：投放预算】",
        "已按新标准核对。",
        "本轮核对完成。",
    ];
    let (url, server) = sequence_server(
        replies
            .iter()
            .map(|response| {
                chat_body(
                    &json!({"mode":"answer","response":response}).to_string(),
                    "stop",
                )
            })
            .collect(),
    )
    .await;
    let rt = test_runtime(&root, url);
    let old = rt
        .project_memory
        .save("投放预算", "预算：10\n渠道：甲", None)
        .unwrap();
    let first = admin(rt.clone(), &json!({"message":"请核对投放预算"}))
        .await
        .unwrap();
    let first = settled(&rt, &first.id).await;
    assert_eq!(first.status, "completed");
    let session_id = &first.admin.as_ref().unwrap().session_id;
    let basis = || {
        rt.sessions
            .get_or_load(session_id)
            .unwrap()
            .read()
            .memory_basis()
    };
    assert_eq!(
        basis(),
        [ReferenceKey {
            id: old.id.clone(),
            updated_at: old.updated_at
        }]
    );
    let new = revise_note(&rt, &old, "预算：20\n渠道：甲");
    for message in ["按最新投放预算再核对一次", "再检查一下投放预算"] {
        let next = admin(rt.clone(), &json!({"id":first.id,"message":message}))
            .await
            .unwrap();
        let next = settled(&rt, &next.id).await;
        assert_eq!(next.status, "completed");
        assert_eq!(&next.admin.as_ref().unwrap().session_id, session_id);
        assert!(
            basis().is_empty(),
            "provided-only notes must not re-arm notifications"
        );
    }

    let calls = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(calls.len(), 3);
    let initial = sent_note(&calls[0], &old.id);
    assert_eq!(initial["content"], old.content);
    assert!(initial.get("edit_focus").is_none());
    let refreshed = sent_note(&calls[1], &old.id);
    assert_eq!(refreshed["updated_at"], json!(new.updated_at));
    assert_eq!(refreshed["edit_focus"]["from"], 1);
    assert_eq!(refreshed["edit_focus"]["to"], 2);
    assert_eq!(refreshed["edit_focus"]["body"], "partial");
    assert_eq!(refreshed["edit_focus"]["title_changed"], false);
    assert!(refreshed.get("content").is_none());
    let parts = refreshed["content_parts"].as_array().unwrap();
    let mut reconstructed = String::new();
    let mut highlighted = String::new();
    for part in parts {
        if let Some(unchanged) = part.as_str() {
            reconstructed.push_str(unchanged);
        } else {
            let updated = part["new"]
                .as_str()
                .expect("change carries only current text");
            reconstructed.push_str(updated);
            highlighted.push_str(updated);
        }
    }
    assert_eq!(reconstructed, new.content);
    assert!(highlighted.contains("20") && !highlighted.contains("渠道"));
    let wire = calls[1]["messages"].to_string();
    assert!(!wire.contains("预算：10"));
    assert_eq!(wire.matches("渠道：甲").count(), 1);
    let repeated = sent_note(&calls[2], &new.id);
    assert_eq!(repeated["content"], new.content);
    assert!(repeated.get("edit_focus").is_none() && repeated.get("content_parts").is_none());

    let session = rt.sessions.get_or_load(session_id).unwrap();
    let session = session.read();
    let traces: Vec<_> = session
        .events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::MemoryTrace {
                turn_id,
                references,
                ..
            } => {
                let row = references.iter().find(|row| row.id == old.id)?;
                Some((turn_id, row.updated_at, row.cited, row.searched))
            }
            _ => None,
        })
        .collect();
    assert_eq!(traces.len(), 3);
    assert_eq!(traces[0].1, old.updated_at);
    assert!(traces[0].2);
    assert!(traces[1..]
        .iter()
        .all(|(_, at, cited, searched)| *at == new.updated_at && !*cited && !*searched));
    let updates: Vec<_> = session
        .events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::MemoryUpdate {
                turn_id,
                model_call_id,
                stage,
                changes,
                ..
            } => Some((turn_id, stage, changes, model_call_id)),
            _ => None,
        })
        .collect();
    assert_eq!(updates.len(), 1);
    let (turn, stage, changes, call) = updates[0];
    assert_eq!(turn, traces[1].0);
    assert!(session.events.iter().any(|event| matches!(event,
        SessionEvent::ModelReceipt { turn_id, receipt, .. }
            if turn_id == turn && receipt.stage == "admin"
                && call.as_ref() == Some(&receipt.transport.call_id))));
    assert_eq!(*stage, UpdateStage::Refreshed);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].kind, ChangeKind::Updated);
    assert_eq!(changes[0].previous.id, old.id);
    assert_eq!(changes[0].previous.updated_at, old.updated_at);
    assert_eq!(
        changes[0].current.as_ref().unwrap().updated_at,
        new.updated_at
    );
    let stored = serde_json::to_string(&session.events).unwrap();
    assert!(
        !stored.contains("渠道：甲")
            && !stored.contains("edit_focus")
            && !stored.contains("content_parts")
    );
}
