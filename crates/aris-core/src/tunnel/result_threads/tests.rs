use super::*;
use crate::harness::{
    native_tests::{
        file_tools, fixture_with_learning, request, settled, worker, worker_tool_reply, Request,
    },
    TeamSpec,
};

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
    let make = |name: &str| {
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
    };
    let author = make("Aurora author");
    let reader = make("Aurora reader");
    let other = make("Another reader");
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
