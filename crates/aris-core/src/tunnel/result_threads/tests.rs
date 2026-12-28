use super::*;
use crate::harness::{
    native_tests::{
        file_tools, fixture_with_learning, request, settled, worker, worker_tool_reply, Request,
    },
    TeamSpec,
};

mod reminders;

fn response(req: &Request, id: &str) -> Value {
    let tool = req.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == id)
        .unwrap();
    let result = tool["content"].as_str().unwrap();
    serde_json::from_str(result).unwrap_or_else(|e| panic!("{id}: {e}: {result}"))
}

fn editor_team(rt: &Runtime, name: &str) -> Team {
    let mut role = worker("editor", &[]);
    role.delivery = Some(crate::synthesis::DeliveryKind::Independent);
    rt.teams
        .create(
            rt,
            TeamSpec {
                name: name.into(),
                goal: "Report on Aurora freight".into(),
                agents: vec![role],
                files: vec![],
            },
        )
        .unwrap()
}

fn discussion(rt: &Runtime, reader: &Team, publisher: &Team, text: &str) -> Thread {
    let actor = |team: &Team| endpoint(&team.id, "editor", &team.agents[0].session_id);
    let binding = Binding {
        reader: actor(reader),
        publisher: actor(publisher),
        result_id: format!("{}.{}", publisher.id, "a".repeat(64)),
        reader_turn: "reader-1".into(),
        published_turn: "publisher-1".into(),
    };
    store::open(rt, binding, text, false).unwrap().0
}

fn open_for(rt: &Runtime, team: &Team, thread: &Thread) -> Result<Value> {
    inspect_pending(
        rt,
        &team.id,
        "editor",
        &team.agents[0].session_id,
        &thread.id,
        &thread.messages.last().unwrap().id,
    )
}

#[tokio::test]
async fn project_inbox_shows_only_headers_and_only_the_current_recipient_can_open_one() {
    let (fixture, rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    file_tools(rt);
    let dir = rt.project_memory.home().join("result-threads");
    assert!(!dir.exists());
    assert_eq!(
        inbox(rt).unwrap(),
        json!({
            "workspace":rt.workspace_root, "enabled":true, "incomplete":false, "items":[]
        })
    );
    assert!(!dir.exists());
    let publisher = editor_team(rt, "Publisher");
    let reader = editor_team(rt, "Reader");
    let other = editor_team(rt, "Other");
    let first = discussion(rt, &reader, &publisher, "Private return counts?");
    let second = discussion(rt, &other, &publisher, "Private invoice details?");
    let list = inbox(rt).unwrap();
    assert_eq!(list["incomplete"], false);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    let item = items.iter().find(|v| v["tunnel_id"] == first.id).unwrap();
    let actor = |t: &Team| {
        json!({"team_id":t.id,"agent_id":"editor",
        "session_id":t.agents[0].session_id,"team_name":t.name,"agent_name":t.agents[0].name})
    };
    assert_eq!(
        *item,
        json!({
            "tunnel_id":first.id, "message_id":first.messages[0].id,
            "kind":"question", "at":first.messages[0].at, "result_id":first.binding.result_id,
            "reader_turn":"reader-1","published_turn":"publisher-1",
            "reader":actor(&reader),"publisher":actor(&publisher)
        })
    );
    assert!(!list.to_string().contains("Private"));
    let view = open_for(rt, &publisher, &first).unwrap();
    assert_eq!(view["threads"].as_array().unwrap().len(), 1);
    assert_eq!(
        view["threads"][0]["messages"][0]["text"],
        first.messages[0].text
    );
    assert!(!view.to_string().contains("invoice"));
    assert_eq!(inbox(rt).unwrap(), list);
    assert!(open_for(rt, &reader, &first).is_err());
    assert!(open_for(rt, &other, &first).is_err());
    assert!(inspect_pending(
        rt,
        &publisher.id,
        "editor",
        &other.agents[0].session_id,
        &first.id,
        &first.messages[0].id
    )
    .is_err());

    let post = |thread: &Thread, who: &Endpoint, kind: &str, text: &str| {
        store::append(
            rt,
            &thread.id,
            who,
            &thread.messages.last().unwrap().id,
            kind,
            text,
            "new-turn",
            false,
        )
        .unwrap()
        .0
    };
    let reply = post(
        &first,
        &first.binding.publisher,
        "reply",
        "Returns excluded.",
    );
    assert!(open_for(rt, &publisher, &first).is_err());
    assert!(open_for(rt, &publisher, &reply).is_err());
    assert!(open_for(rt, &reader, &reply).is_ok());
    let more = post(
        &reply,
        &first.binding.reader,
        "followup",
        "What about discounts?",
    );
    assert!(open_for(rt, &reader, &reply).is_err());
    assert!(open_for(rt, &publisher, &first).is_err());
    assert!(open_for(rt, &publisher, &more).is_ok());
    let list = inbox(rt).unwrap();
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    assert!(list["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["kind"] == "followup" && v["message_id"] == more.messages.last().unwrap().id));
    let closed = post(&more, &first.binding.reader, "close", "");
    assert!(open_for(rt, &publisher, &more).is_err());
    assert!(open_for(rt, &publisher, &closed).is_err());
    assert_eq!(inbox(rt).unwrap()["items"].as_array().unwrap().len(), 1);
    rt.update_settings(crate::SettingsPatch {
        memory_inject: Some(false),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        inbox(rt).unwrap(),
        json!({
            "workspace":rt.workspace_root, "enabled":false, "incomplete":false, "items":[]
        })
    );
    assert!(open_for(rt, &publisher, &second).is_err());
    assert!(rx.is_empty());
    server.abort();
}

#[tokio::test]
async fn inbox_orders_by_instant_hides_archived_roles_and_isolates_broken_records() {
    use std::fs;
    let (fixture, rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    file_tools(rt);
    let publisher = editor_team(rt, "Publisher");
    let reader = editor_team(rt, "Reader");
    let other = editor_team(rt, "Other");
    let first = discussion(rt, &reader, &publisher, "First question");
    let second = discussion(rt, &other, &publisher, "Second question");
    let dir = rt.project_memory.home().join("result-threads");
    let path = |t: &Thread| {
        dir.join(format!(
            "{}.{}.{}.json",
            t.binding.reader.team_id, publisher.id, t.id
        ))
    };
    let stamp = |t: &Thread, at: &str| {
        let mut record: Value = serde_json::from_slice(&fs::read(path(t)).unwrap()).unwrap();
        record["thread"]["messages"][0]["at"] = json!(at);
        fs::write(path(t), serde_json::to_vec(&record).unwrap()).unwrap();
    };
    stamp(&first, "2026-01-01T12:00:00+08:00");
    stamp(&second, "2026-01-01T05:00:00Z");
    assert_eq!(inbox(rt).unwrap()["items"][0]["tunnel_id"], second.id);
    stamp(&second, "2026-01-01T04:00:00Z");
    assert_eq!(
        inbox(rt).unwrap()["items"][0]["tunnel_id"],
        std::cmp::min(&first.id, &second.id).as_str()
    );
    let only_second = |incomplete: bool| {
        let list = inbox(rt).unwrap();
        assert_eq!(list["incomplete"], incomplete);
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        assert_eq!(list["items"][0]["tunnel_id"], second.id);
        assert!(open_for(rt, &publisher, &first).is_err());
        assert!(open_for(rt, &publisher, &second).is_ok());
    };
    rt.sessions
        .set_archived(&reader.agents[0].session_id, true)
        .unwrap();
    only_second(false);
    rt.sessions
        .set_archived(&reader.agents[0].session_id, false)
        .unwrap();
    let archive = |flag| {
        rt.teams
            .mutate(&reader.id, |t| {
                t.archived = flag;
                Ok(())
            })
            .unwrap()
    };
    archive(true);
    only_second(false);
    archive(false);
    assert_eq!(inbox(rt).unwrap()["items"].as_array().unwrap().len(), 2);

    let duplicate = dir.join(format!("{}.{}.{}.json", other.id, publisher.id, first.id));
    fs::copy(path(&first), &duplicate).unwrap();
    only_second(true);
    fs::remove_file(duplicate).unwrap();
    let mut record: Value = serde_json::from_slice(&fs::read(path(&first)).unwrap()).unwrap();
    record["workspace"] = json!(rt.workspace_root.join("elsewhere"));
    fs::write(path(&first), serde_json::to_vec(&record).unwrap()).unwrap();
    only_second(true);
    record["workspace"] = json!(rt.workspace_root);
    record["thread"]["binding"]["reader"]["session_id"] = json!(other.agents[0].session_id);
    fs::write(path(&first), serde_json::to_vec(&record).unwrap()).unwrap();
    only_second(true);
    fs::write(path(&first), b"{").unwrap();
    only_second(true);
    assert!(rx.is_empty());
    server.abort();
}

#[tokio::test]
async fn real_worker_turns_can_discuss_one_publication_without_waking_other_teams() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    let author = editor_team(rt, "Aurora author");
    let reader = editor_team(rt, "Aurora reader");
    let other = editor_team(rt, "Another reader");
    let view = |team: &Team| inspect(rt, &team.id, "editor", &team.agents[0].session_id).unwrap();
    rt.teams.start(rt.clone(), &author.id).unwrap();
    request(&mut rx)
        .await
        .reply
        .send("April shipments total 1405.".into())
        .unwrap();
    let published = settled(rt, &author.id).await;
    assert_eq!(published.status, "completed");
    let mut messages = vec![aris_llm::ChatMessage::user(
        r#"{"message":"Aurora freight"}"#,
    )];
    rt.attach_project_results(&mut messages, "Aurora freight", None)
        .await
        .unwrap();
    let prompt: Value = serde_json::from_str(&messages[0].text()).unwrap();
    let result_id = prompt["project_results"]["results"][0]["result_id"]
        .as_str()
        .unwrap();
    let ask = json!({"action":"ask_author","result_id":result_id,"text":"Did you count returns?"});
    rt.teams.start(rt.clone(), &reader.id).unwrap();
    let first = request(&mut rx).await;
    let participant = super::super::actor(rt, &reader.agents[0].session_id).unwrap();
    assert!(perform(rt, &participant, "ask_author", &ask).is_err());
    worker_tool_reply(
        first,
        "read",
        "project_results",
        json!({"action":"read","result_id":result_id}),
    );
    let received = request(&mut rx).await;
    assert_eq!(
        response(&received, "read")["result"]["result_id"],
        result_id
    );
    // The next request is still in flight. No delivery proof yet.
    assert!(perform(rt, &participant, "ask_author", &ask).is_err());
    worker_tool_reply(received, "check", "agent_tunnel", ask.clone());
    let asked = request(&mut rx).await;
    let sent = response(&asked, "check");
    assert_eq!(sent["kind"], "question", "{sent}");
    assert_eq!(sent["scheduled"], false);
    let thread = &sent["tunnel_id"];
    let question = &sent["message_id"];
    let duplicate = perform(rt, &participant, "ask_author", &ask).unwrap();
    assert_eq!(duplicate["written"], false);
    assert_eq!(duplicate["message_id"], *question);
    assert_eq!(inbox(rt).unwrap()["items"][0]["message_id"], *question);
    assert_eq!(view(&author)["threads"], view(&reader)["threads"]);
    assert!(view(&other)["threads"].as_array().unwrap().is_empty());
    assert_eq!(
        rt.teams.read(&author.id).unwrap().agents[0].run_id,
        published.agents[0].run_id
    );
    let reader_article =
        "April freight report. Aurora reported 1405 shipments. Returns are awaiting clarification.";
    asked.reply.send(reader_article.into()).unwrap();
    let prior = settled(rt, &reader.id).await;
    assert_eq!(prior.status, "completed");
    let prior_delivery = crate::synthesis::reusable_result(rt, &prior, &prior.agents[0])
        .unwrap()
        .unwrap();
    assert!(rx.is_empty());
    let resume = |team: &Team| {
        rt.teams
            .chat_message(&team.id, Some("editor"), "Review the pending question.")
            .unwrap();
        rt.teams.start(rt.clone(), &team.id).unwrap();
    };
    let read = json!({"action":"read_thread","tunnel_id":thread,"include_original":true});
    resume(&author);
    let incoming = request(&mut rx).await;
    let visible = incoming.body["messages"].to_string();
    assert!(visible.contains(thread.as_str().unwrap()));
    assert!(!visible.contains("Did you count returns?"));
    let reply = json!({"action":"reply_thread","tunnel_id":thread,"reply_to":question,"text":"Returns are counted separately."});
    let writer = super::super::actor(rt, &author.agents[0].session_id).unwrap();
    assert!(perform(rt, &writer, "reply_thread", &reply).is_err());
    let plain = json!({"action":"read_thread","tunnel_id":thread});
    assert!(perform(rt, &writer, "read_thread", &plain)
        .unwrap()
        .get("original")
        .is_none());
    let mut mismatched = store::get(rt, thread.as_str().unwrap()).unwrap().binding;
    mismatched.published_turn = "not-the-original-turn".into();
    assert!(original(rt, &mismatched).is_err());
    worker_tool_reply(incoming, "read-thread", "agent_tunnel", read.clone());
    let read_back = request(&mut rx).await;
    assert_eq!(
        response(&read_back, "read-thread")["original"]["text"],
        "April shipments total 1405."
    );
    assert_eq!(
        response(&read_back, "read-thread")["thread"]["messages"][0]["text"],
        ask["text"]
    );
    worker_tool_reply(read_back, "answer", "agent_tunnel", reply);
    let answered = request(&mut rx).await;
    let receipt = response(&answered, "answer");
    assert_eq!(receipt["kind"], "reply", "{receipt}");
    assert_eq!(
        inbox(rt).unwrap()["items"][0]["message_id"],
        receipt["message_id"]
    );
    answered
        .reply
        .send("April shipments total 1405. Returns listed separately.".into())
        .unwrap();
    assert_eq!(settled(rt, &author.id).await.status, "completed");
    assert!(rx.is_empty());
    rt.teams
        .submit_followup(
            &reader.id,
            Some("editor"),
            "【仅协商，保留原交付】\nCheck and accept the reply.",
            false,
        )
        .await
        .unwrap();
    rt.teams.start(rt.clone(), &reader.id).unwrap();
    let incoming = request(&mut rx).await;
    let names = incoming.body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["function"]["name"].as_str())
        .collect::<Vec<_>>();
    assert!(names.contains(&"agent_tunnel") && !names.contains(&"write_file"));
    worker_tool_reply(
        incoming,
        "stale-schema",
        "write_file",
        json!({"path":"unintended.txt","content":"wrong"}),
    );
    let incoming = request(&mut rx).await;
    assert!(!rt.workspace_root.join("unintended.txt").exists());
    worker_tool_reply(incoming, "see-answer", "agent_tunnel", read);
    let reading = request(&mut rx).await;
    assert_eq!(
        response(&reading, "see-answer")["original"]["text"],
        "April shipments total 1405."
    );
    assert_eq!(
        response(&reading, "see-answer")["thread"]["messages"][1]["id"],
        receipt["message_id"]
    );
    worker_tool_reply(
        reading,
        "accept",
        "agent_tunnel",
        json!({"action":"accept_thread","tunnel_id":thread,
        "reply_to":receipt["message_id"]}),
    );
    let accepted = request(&mut rx).await;
    assert_eq!(response(&accepted, "accept")["scheduled"], false);
    assert_eq!(inbox(rt).unwrap()["items"], json!([]));
    accepted.reply.send("Reviewed.".into()).unwrap();
    let after = settled(rt, &reader.id).await;
    assert_eq!(after.status, "completed");
    assert_eq!(after.agents[0].output, reader_article);
    let retained = crate::synthesis::reusable_result(rt, &after, &after.agents[0])
        .unwrap()
        .unwrap();
    assert_eq!(retained.0.text, reader_article);
    assert_eq!(retained.0.turn_id, prior_delivery.0.turn_id);
    assert_eq!(retained.1, prior_delivery.1);
    for team in [&author, &reader] {
        let record = view(team);
        assert_eq!(record["threads"][0]["messages"][2]["kind"], "accept");
        assert_eq!(
            record["threads"][0]["messages"].as_array().unwrap().len(),
            3
        );
        assert!(rt.teams.read(&team.id).unwrap().tunnels.is_empty());
        assert!(hints(rt, &team.id, "editor", &team.agents[0].session_id).is_none());
    }
    assert!(rx.is_empty());
    rt.update_settings(crate::SettingsPatch {
        memory_inject: Some(false),
        ..Default::default()
    })
    .unwrap();
    assert!(inspect(rt, &reader.id, "editor", &reader.agents[0].session_id).is_err());
    server.abort();
}
