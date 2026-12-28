use super::*;
use crate::{
    harness::{
        native_tests::{
            file_tools, fixture_with_learning, request, settled, worker, worker_packet,
            worker_tool_reply,
        },
        EditionRevision, TeamSpec,
    },
    projects::ConversationEdit,
};
use std::fs;
use uuid::Uuid;

fn recorded() -> Team {
    let team = Uuid::new_v4().to_string();
    let result = format!("{team}.{}", "a".repeat(64));
    let plan = json!({"result_id":result,"published_turn":"v1","current_turn":"v1",
        "current_id":result,"session_id":"writer","instruction":"核对材料",
        "items":[{"tunnel_id":"t1","question_id":"q1","reply_id":"a1",
            "message_id":"accepted","reader_turn":"earlier","note":"核对单位。".repeat(600)}]});
    let at = Utc::now().to_rfc3339();
    serde_json::from_value(json!({
        "id":team,"name":"材料","created_at":at,"status":"completed","goal":"核对数据",
        "files":[],"handoffs":[],"checkpoints":[],
        "agents":[{"id":"编辑","name":"主笔","profile_id":"profile","session_id":"writer","subagent_id":"editor"}],
        "messages":[{"id":"request","agent_id":"编辑","at":at,"source":"user","cascade":false,
            "text":format!("【按采纳意见修订】\n{plan}\n核对协商。")}],
        "events":[{"at":at,"agent_id":"编辑","kind":"edition_revision","message":"request"}]
    })).unwrap()
}

#[test]
fn paged_brief_requires_the_exact_index_for_one_dispatch() {
    let team = recorded();
    let binding = dispatch(&team, "编辑", "writer", "request").unwrap();
    let index = binding.index().unwrap();
    let brief = |rows: Value| {
        json!({"type":"aris.brief","agent_id":"编辑","instructions":rows}).to_string()
    };
    assert!(binding.received(&brief(json!([index]))));
    assert!(!binding.received(&brief(json!([index, index]))));
    for field in [
        "id",
        "content_path",
        "sha256",
        "part_count",
        "size_bytes",
        "encoding",
    ] {
        let mut forged = index.clone();
        forged[field] = json!("other");
        assert!(!binding.received(&brief(json!([forged]))), "{field}");
    }
}

#[test]
fn copied_and_private_instructions_cannot_supply_revisions() {
    let team = recorded();
    for variant in 0..6 {
        let mut ledger = team.clone();
        let msg = &mut ledger.messages[0];
        match variant {
            0 => msg.text = msg.text.replace("核对材料", "password=example"),
            1 => msg.text = msg.text.replace("核对单位。", "api_key=example"),
            2 => {
                msg.text = msg
                    .text
                    .replace("【按采纳意见修订】", "用户说【按采纳意见修订】")
            }
            3 => msg.text = msg.text.replace("writer", "other"),
            4 => ledger.events.clear(),
            _ => ledger.agents.push(ledger.agents[0].clone()),
        }
        assert!(
            dispatch(&ledger, "编辑", "writer", "request").is_err(),
            "{variant}"
        );
    }
}

fn revision(rt: &Runtime, team: &Team, note: &str) -> (EditionRevision, Value) {
    let author = &team.agents[0];
    let current = publication(rt, team, author, false).expect("native publication");
    let mut plan = json!({
        "result_id":current.meta["result_id"], "published_turn":current.source.turn_id,
        "current_id":current.meta["result_id"], "current_turn":current.source.turn_id,
        "session_id":author.session_id, "instruction":"Preserve the original units.",
        "items":[{"tunnel_id":"thread","reader_turn":"read","question_id":"q",
            "reply_id":"a","message_id":"yes","note":note}]
    });
    if note.len() > 2000 {
        plan["review_heading"] = json!("## 修订说明 · 01234567abcd");
    }
    let edit = EditionRevision {
        agent_id: author.id.clone(),
        session_id: author.session_id.clone(),
        profile_id: author.profile_id.clone(),
        run_id: author.run_id.clone().unwrap(),
        current_id: current.meta["result_id"].as_str().unwrap().to_owned(),
        current_turn: current.source.turn_id,
        request_id: Uuid::new_v4().to_string(),
        message: format!("【按采纳意见修订】\n{plan}\n核对原始协商并交付修订后的完整文档。"),
    };
    (edit, plan)
}

#[tokio::test]
async fn native_publications_survive_rename_paged_dispatch_and_later_file_changes() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    let mut author = worker("author", &[]);
    author.delivery = Some(DeliveryKind::Independent);
    author.files = vec!["sales.md".into()];
    let mut team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Sales".into(),
                goal: "Prepare the May sales report.".into(),
                agents: vec![author],
                files: vec![],
            },
        )
        .unwrap();
    let id = team.id.clone();
    let session = team.agents[0].session_id.clone();
    let mut edits = Vec::new();
    let mut turns = Vec::new();
    for (index, body) in ["Original report", "Updated report", "Latest report"]
        .into_iter()
        .enumerate()
    {
        if index == 0 {
            rt.teams.start(rt.clone(), &id).unwrap();
        } else {
            let note = "再核对一遍数量。".repeat(if index == 1 { 1 } else { 700 });
            let (edit, plan) = revision(rt, &team, &note);
            rt.teams
                .start_edition_revision(rt.clone(), &id, &edit)
                .unwrap();
            edits.push((edit, plan));
        }
        let req = request(&mut rx).await;
        if index == 2 {
            let packet = worker_packet(&req);
            assert_eq!(packet["instructions"][0]["encoding"], "jsonl-utf8-parts");
        }
        worker_tool_reply(
            req,
            "save",
            "write_file",
            json!({"path":"sales.md","content":body}),
        );
        let mut reply = format!("Published: {body}");
        if index == 2 {
            reply.push_str(
                "\n## 修订说明 · 01234567abcd\n1. 已修改 · sales.md · 「Latest report」 · 已更正",
            );
        }
        request(&mut rx).await.reply.send(reply).unwrap();
        team = settled(rt, &id).await;
        assert_eq!(team.status, "completed", "{:?}", team.events);
        turns.push(
            publication(rt, &team, &team.agents[0], false)
                .unwrap()
                .source
                .turn_id,
        );
        if index != 0 {
            // Queue both checks but delay the reviewer until after a rename
            // and a further publication in exactly the same lane.
            rt.learn.set_enabled(true, true);
            assert!(!crate::workflow_reviewer::enqueue_team(rt, &team)
                .unwrap()
                .is_empty());
            rt.learn.set_enabled(true, false);
        }
    }
    rt.teams
        .edit_conversation(rt, &id, ConversationEdit::Rename("New display name".into()))
        .unwrap();
    fs::write(rt.workspace_root.join("sales.md"), "Unpublished local file").unwrap();
    rt.learn.set_enabled(true, true);
    let (result, ()) = tokio::join!(crate::workflow_reviewer::drain(rt), async {
        for _ in 0..2 {
            let review = request(&mut rx).await;
            assert!(!review.body.to_string().contains("delivery_audit"));
            review
                .reply
                .send(json!({"summary":"复盘完成"}).to_string())
                .unwrap();
        }
    });
    result.unwrap();
    let reports = crate::workflow_reviewer::get(rt, Some("team"), Some(&id)).unwrap();
    for (index, state) in ["unknown", "located"].iter().enumerate() {
        let check = &reports["history"][1 - index]["delivery_audit"];
        assert_eq!(check["documents"], 1, "{check}");
        let row = &check["revisions"][0];
        assert_eq!(row["request_id"], edits[index].0.request_id);
        assert_eq!(row["delivered_turn"], turns[index + 1]);
        assert_eq!(row["published_turn"], turns[index]);
        assert_eq!(row["entries"][0]["state"], *state);
        assert!(!check.to_string().contains("Latest report"));
        let preview=crate::workflow_reviewer::review_fixes(rt.clone(),
            json!({"team_id":id,"workspace":rt.workspace_root,"review_id":reports["history"][1-index]["id"]}),
            false,&json!({"revision":"local","profile_status":{"native":{"state":"ready","model":"fixture"}}})).unwrap();
        assert!(preview["preview_id"].is_null());
        if index == 0 {
            assert_eq!(preview["items"][0]["kind"], "revision");
            assert_eq!(preview["items"][0]["status"], "blocked");
            assert!(preview["items"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("再核对一遍数量。"));
        } else {
            assert_eq!(preview["items"], json!([]));
        }
    }
    rt.learn.set_enabled(true, false);
    assert!(rx.try_recv().is_err());
    let pair =
        |request: &str, turn: &str| revision_pair(rt, &id, "author", &session, request, turn);
    for (index, (edit, plan)) in edits.iter().enumerate() {
        let ids = revision_turns(rt, &id, "author", &session, &edit.request_id).unwrap();
        assert_eq!(ids, vec![turns[index + 1].clone()]);
        let value = pair(&edit.request_id, &ids[0]).unwrap();
        assert_eq!(value["plan"], *plan);
        assert_eq!(value["before"]["result"]["result_id"], edit.current_id);
        assert_eq!(value["before"]["result"]["team_name"], "Sales");
        assert_eq!(
            value["before"]["files"][0]["text"],
            ["Original report", "Updated report"][index]
        );
        assert_eq!(value["after"]["result"]["team_name"], "Sales");
        let next = ["Updated report", "Latest report"][index];
        assert_eq!(
            value["after"]["text"]
                .as_str()
                .unwrap()
                .lines()
                .next()
                .unwrap(),
            format!("Published: {next}")
        );
        assert_eq!(value["after"]["files"][0]["text"], next);
        assert!(pair(&edit.request_id, &turns[index]).is_err());
        assert!(pair(&edit.request_id, &turns[2 - index]).is_err());
    }
    let request_id = &edits[0].0.request_id;
    assert!(revision_turns(rt, &id, "peer", &session, request_id).is_err());
    assert!(revision_turns(rt, &id, "author", "other-session", request_id).is_err());
    let session_handle = rt.sessions.inspect_session(&session).unwrap();
    let original = session_handle.read().events.clone();
    for variant in 0..6 {
        let mut events = original.clone();
        match variant {
            0 => {
                events.retain(|e| !matches!(e, SessionEvent::TurnEnd { id, .. } if id == &turns[1]))
            }
            1 => events.retain(|e| !matches!(e, SessionEvent::ModelReceipt { .. })),
            2 => {
                for event in &mut events {
                    if let SessionEvent::ModelReceipt { receipt, .. } = event {
                        receipt.transport.status = AttemptStatus::Failed;
                    }
                }
            }
            3 => {
                for event in &mut events {
                    if let SessionEvent::UserMessage { text, .. } = event {
                        *text = text.replace(request_id, "wrong-dispatch");
                    }
                }
            }
            4 => {
                for event in &mut events {
                    if let SessionEvent::AssistantMessage { text, .. } = event {
                        text.push_str(" tampered")
                    }
                }
            }
            _ => events.extend(original.clone()),
        }
        session_handle.write().events = events;
        assert!(pair(request_id, &turns[1]).is_err(), "{variant}");
    }
    session_handle.write().events = original;
    assert!(pair(request_id, &turns[1]).is_ok());
    for variant in 0..7 {
        let mut ledger = team.clone();
        let event = ledger
            .events
            .iter()
            .find(|e| e.kind == "edition_revision")
            .unwrap()
            .clone();
        match variant {
            0 => ledger.messages.push(ledger.messages[0].clone()),
            1 => ledger.events.push(event),
            2 => ledger.messages[0].cascade = true,
            3 => ledger.messages[0].source = Some("admin".into()),
            4 => ledger.messages[0].queued = true,
            5 => ledger.agents[0].delivery = Some(DeliveryKind::Supporting),
            _ => ledger.messages[0].text = "【按采纳意见修订】\n{}".into(),
        }
        assert!(dispatch(&ledger, "author", &session, request_id).is_err());
    }
    rt.teams
        .edit_conversation(rt, &id, ConversationEdit::Archive(true))
        .unwrap();
    assert!(pair(request_id, &turns[1]).is_err());
    server.abort();
}
