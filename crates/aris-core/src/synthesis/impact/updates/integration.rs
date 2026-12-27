use crate::{
    project_memory::{Actor, Entry, MemoryTrace},
    project_results,
    projects::ConversationEdit,
    synthesis::{
        answer_references,
        impact::{memory_updates, MemoryReader, MemoryUpdates},
        save,
        tests::published_team,
    },
    tests::RuntimeFixture,
    Runtime, Session, SessionEvent,
};
use chrono::Utc;
use serde_json::{json, Value};

fn search(entry: &Entry) -> MemoryTrace {
    let mut trace = MemoryTrace::default();
    trace.record_search(&json!({"entries": [entry]}).to_string());
    trace
}

fn reply(rt: &Runtime, session_id: &str, turn: &str, trace: MemoryTrace) {
    let session = rt.sessions.get(session_id).unwrap();
    let mut chat = session.write();
    let answer = format!("answer-{turn}");
    chat.append(SessionEvent::TurnStart {
        id: turn.into(),
        at: Utc::now(),
        profile_id: None,
        model_id: Some("reader-model".into()),
        family: None,
    });
    let text = "private answer body";
    chat.append(SessionEvent::AssistantMessage {
        id: answer.clone(),
        text: text.into(),
        at: Utc::now(),
        reasoning: None,
        provider_items: None,
        replay_route: None,
    });
    trace.append_to(&mut chat, turn, &answer, text);
    chat.append(SessionEvent::TurnEnd {
        id: turn.into(),
        at: Utc::now(),
    });
    drop(chat);
    rt.sessions.persist_now_result(&session).unwrap();
}

fn reader<'a>(report: &'a MemoryUpdates, session_id: &str) -> &'a MemoryReader {
    report
        .readers
        .iter()
        .find(|r| r.latest.source.session_id == session_id)
        .unwrap()
}

#[tokio::test]
async fn cross_team_reads_and_rechecks_do_not_republish_the_original_file() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let note = rt.project_memory.save("结算日", "按签收日", None).unwrap();
    let (source, mut evidence, _) = published_team(rt);
    let owner = &evidence.owner;
    let writer = &owner.session_id;
    let session = rt.sessions.get(writer).unwrap();
    {
        let mut chat = session.write();
        let end = chat.events.pop().unwrap();
        search(&note).append_to(&mut chat, &owner.turn_id, &owner.event_id, &owner.text);
        chat.append(end);
        evidence.memory_references = answer_references(&chat, owner);
    }
    rt.sessions.persist_now_result(&session).unwrap();
    save(rt, &source, &evidence).unwrap();

    // Reuse the same team name and role ID in a second, independent ledger.
    let receiver = rt
        .teams
        .create(
            rt,
            serde_json::from_value(json!({
                "name": source.name, "goal": "复核上游交付",
                "agents": [{"id":"research","name":"research","profile_id":"gpt"}]
            }))
            .unwrap(),
        )
        .unwrap();
    let recipient = &receiver.agents[0].session_id;
    let ctx = aris_tools::ToolContext {
        agent_id: recipient.clone(),
        cwd: rt.workspace_root.clone(),
        workspace_outer: rt.workspace_outer.clone(),
        outer_home: rt.outer_home.clone(),
        cancel: tokio::sync::watch::channel(false).1,
    };
    let tool = rt.tools.get(project_results::NAME).unwrap();
    let lookup = json!({"action":"search","publisher":{
        "team_id":source.id, "agent_id":"editor", "session_id":source.agents[1].session_id
    }});
    let hits: Value = serde_json::from_str(&tool.call(lookup, &ctx).await.unwrap()).unwrap();
    let args = json!({"action":"read","result_id":hits["results"][0]["result_id"]});
    let result = tool.call_with_receipt(args.clone(), &ctx).await.unwrap();
    let mut trace = MemoryTrace::default();
    project_results::record_read(&mut trace, &args, result.data.unwrap());
    reply(rt, recipient, "read", trace);

    let before = memory_updates(rt).unwrap();
    assert!(!before.incomplete, "{:?}", before.warnings);
    assert_eq!(before.readers.len(), 2);
    assert_eq!(reader(&before, writer).status, "current");
    let via = reader(&before, recipient);
    assert_eq!(via.status, "indirect");
    assert_eq!(via.latest.source.id, receiver.id);
    assert_eq!(via.latest.via_results[0].team_id, source.id);
    assert_eq!(via.latest.via_results[0].result_id, args["result_id"]);
    assert!(before.teams.is_empty());

    let current = rt
        .project_memory
        .save(
            &note.title,
            "按出库日",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    reply(rt, writer, "recheck", search(&current));
    reply(
        rt,
        recipient,
        "context",
        MemoryTrace::from_context(&json!({"entries":[current]})),
    );
    let changed = memory_updates(rt).unwrap();
    let author = reader(&changed, writer);
    assert_eq!(author.status, "current");
    assert_eq!(author.current.as_ref().unwrap().turn_id, "recheck");
    assert_eq!(author.previous.as_ref().unwrap().version, 1);
    let downstream = reader(&changed, recipient);
    assert_eq!(downstream.status, "pending");
    assert!(downstream.current.as_ref().unwrap().provided);
    assert_eq!(downstream.previous.as_ref().unwrap().turn_id, "read");
    assert_eq!(changed.teams.len(), 1);
    let team = &changed.teams[0];
    assert_eq!(team.team_id, source.id);
    assert_eq!(team.lanes[0].session_id, *writer);
    assert_eq!(team.lanes[0].files, ["evidence.md"]);
    assert_eq!(team.lanes[0].memories[0].version, Some(1));
    assert_eq!(team.lanes[1].memories[0].relation, "downstream");
    assert_eq!(team.plan.len(), 2);

    rt.teams
        .edit_conversation(rt, &source.id, ConversationEdit::Archive(true))
        .unwrap();
    let local = Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let disk = memory_updates(&local).unwrap();
    assert!(reader(&disk, writer).latest.source.archived);
    assert!(!reader(&disk, recipient).latest.source.archived);
    assert!(disk.teams[0].archived && disk.teams[0].plan.is_empty());
    assert_eq!(reader(&disk, recipient).status, "pending");
    let serialized = serde_json::to_string(&disk).unwrap();
    for private in [
        "按签收日",
        "按出库日",
        "private draft",
        "private answer body",
    ] {
        assert!(!serialized.contains(private));
    }
}

#[test]
fn restored_text_has_its_own_receipt_and_purge_removes_the_whole_row() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let first = store.save("样本", "上月", None).unwrap();
    let chat = rt.sessions.create().read().id.clone();
    reply(rt, &chat, "original", search(&first));
    let mut foreign = Session::new();
    let other = rt.workspace_root.join("other");
    std::fs::create_dir(&other).unwrap();
    foreign.cwd = Some(other.to_string_lossy().into_owned());
    let sid = rt.sessions.insert(foreign).read().id.clone();
    reply(rt, &sid, "outside", search(&first));
    let changed = store
        .save(
            &first.title,
            "本月",
            Some((&first.id, &first.updated_at.to_rfc3339())),
        )
        .unwrap();
    let restored = store
        .rollback(
            &first.id,
            1,
            &changed.updated_at.to_rfc3339(),
            Actor::user("panel"),
        )
        .unwrap();
    let report = memory_updates(rt).unwrap();
    assert_eq!(report.readers.len(), 1);
    assert_eq!(reader(&report, &chat).status, "pending");
    assert!(reader(&report, &chat).current.is_none());
    assert_eq!(report.notes[0].version, 3);
    reply(rt, &chat, "confirmed", search(&restored));
    let report = memory_updates(rt).unwrap();
    let receipt = reader(&report, &chat);
    assert_eq!(receipt.status, "current");
    assert_eq!(receipt.current.as_ref().unwrap().version, 3);
    assert_eq!(receipt.previous.as_ref().unwrap().version, 1);

    store
        .delete(&first.id, &restored.updated_at.to_rfc3339())
        .unwrap();
    let deleted = memory_updates(rt).unwrap();
    assert_eq!(reader(&deleted, &chat).status, "deleted");
    assert!(deleted.notes[0].deleted);
    store
        .purge(&first.id, &deleted.notes[0].updated_at.to_rfc3339())
        .unwrap();
    let purged = memory_updates(rt).unwrap();
    assert!(purged.readers.is_empty() && purged.notes.is_empty());
}
