use super::*;

fn offer(request: &Request) -> Option<Value> {
    request.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| serde_json::from_str::<Value>(m["content"].as_str()?).ok())
        .find_map(|v| v.get("work_sharing").cloned())
}

fn contains_tool(request: &Request, name: &str) -> bool {
    request.body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == name)
}

async fn prepare(rt: &Arc<Runtime>, rx: &mut mpsc::Receiver<Request>) -> (Team, Request) {
    file_tools(rt);
    for path in ["one.txt", "two.txt", "three.txt"] {
        fs::write(rt.workspace_root.join(path), format!("Input {path}")).unwrap();
    }
    let mut source = worker("source", &[]);
    source.delivery = Some(crate::synthesis::DeliveryKind::Supporting);
    let mut writer = worker("author", &["source"]);
    writer.delivery = Some(crate::synthesis::DeliveryKind::Final);
    let team = start_short_admin_dispatch(rt, vec![source, writer]);
    for (i, path) in ["one.txt", "one.txt", "two.txt"].into_iter().enumerate() {
        let input = request(rx).await;
        assert_eq!(worker_packet(&input)["agent_id"], "source");
        assert!(offer(&input).is_none());
        worker_tool_reply(
            input,
            &format!("read-{i}"),
            "read_file",
            json!({"path":path}),
        );
    }
    let next = request(rx).await;
    let hint = offer(&next).expect("offer after two distinct successful reads");
    assert_eq!(hint["available"], json!(["author"]));
    assert_eq!(hint["waiting_for_you"], json!(["author"]));
    assert!(hint["guidance"].as_str().unwrap().contains("idle_only"));
    for field in [
        "profile_id",
        "session_id",
        "task_id",
        "turn_id",
        "key",
        "price",
    ] {
        assert!(hint.get(field).is_none());
    }
    (team, next)
}

#[tokio::test]
async fn a_suggestion_never_starts_a_worker_or_appears_again_in_a_later_request() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    let (team, request_with_offer) = prepare(rt, &mut rx).await;
    let live = rt.teams.get(&team.id).unwrap();
    assert!(live.tunnels.is_empty() && live.tunnel_turns.is_empty());
    assert_eq!(live.agents[1].status, "pending");
    let event = live
        .events
        .iter()
        .find(|e| e.kind == "capacity_offer")
        .unwrap();
    let meta: Value = serde_json::from_str(&event.message).unwrap();
    assert_eq!(meta["progress"], 2);
    assert_eq!(meta["session_id"], live.agents[0].session_id);
    let turn = meta["turn_id"].as_str().unwrap();
    assert_eq!(capacity_offer::allowed(&live, "source", turn), ["author"]);
    assert!(capacity_offer::allowed(&live, "source", "another").is_empty());
    let mut replaced = live.clone();
    TeamStore::event(&mut replaced, None, "started", "another dispatch");
    assert!(capacity_offer::allowed(&replaced, "source", turn).is_empty());
    assert!(rx.try_recv().is_err());
    worker_tool_reply(
        request_with_offer,
        "last-read",
        "read_file",
        json!({"path":"three.txt"}),
    );
    let last = request(&mut rx).await;
    assert!(offer(&last).is_none());
    last.reply.send("All three inputs checked.".into()).unwrap();
    let writer = request(&mut rx).await;
    assert_eq!(worker_packet(&writer)["agent_id"], "author");
    writer
        .reply
        .send("Verified all three inputs.".into())
        .unwrap();
    let done = settled(rt, &team.id).await;
    assert_eq!(done.status, "completed");
    assert!(done.tunnels.is_empty());
    assert_eq!(
        done.events
            .iter()
            .filter(|e| e.kind == "capacity_offer")
            .count(),
        1
    );
    assert_eq!(
        done.events
            .iter()
            .filter(|e| e.kind == "agent_started")
            .count(),
        2
    );
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn an_idle_writer_can_help_read_only_before_publishing_with_its_original_tools() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    let (team, next) = prepare(rt, &mut rx).await;
    let invite = json!({"action":"invite","to":"author","topic":"check inputs","text":"Check 12 + 8.","idle_only":true});
    tool_reply(next, "invite", invite.clone());
    let a = request(&mut rx).await;
    let b = request(&mut rx).await;
    let (sender, helper) = if worker_packet(&a)["agent_id"] == "source" {
        (a, b)
    } else {
        (b, a)
    };
    let piece = worker_packet(&helper);
    assert_eq!(piece["agent_id"], "author");
    assert_eq!(piece["read_only"], true);
    assert!(piece.get("owned_output_files").is_none());
    assert!(contains_tool(&helper, "agent_tunnel") && contains_tool(&helper, "read_file"));
    for name in [
        "write_file",
        "apply_patch",
        "shell",
        "project_memory_save",
        "mcp_batch",
    ] {
        assert!(!contains_tool(&helper, name));
    }
    let live = rt.teams.get(&team.id).unwrap();
    let tunnel = &live.tunnels[0];
    let first = &tunnel.messages[0];
    assert!(first.idle_only);
    assert_eq!(first.started_as.as_deref(), Some("co_work"));
    assert_eq!(piece["invitations"], json!([first.id]));
    assert!(offer(&sender).is_none());
    tool_reply(sender, "repeated", invite);
    let sender = request(&mut rx).await;
    assert_eq!(rt.teams.get(&team.id).unwrap().tunnels[0].messages.len(), 1);
    tool_reply(
        helper,
        "accept",
        json!({"action":"accept_work","tunnel_id":tunnel.id,"reply_to":first.id}),
    );
    let checking = request(&mut rx).await;
    worker_tool_reply(
        checking,
        "forbidden",
        "write_file",
        json!({"path":"unplanned.txt","content":"side effect"}),
    );
    let reporting = request(&mut rx).await;
    assert!(!rt.workspace_root.join("unplanned.txt").exists());
    assert!(reporting.body["messages"]
        .to_string()
        .contains("temporary check is read-only"));
    tool_reply(
        reporting,
        "deliver",
        json!({"action":"complete_work","tunnel_id":tunnel.id,"reply_to":first.id,"data":{"sum":20}}),
    );
    request(&mut rx)
        .await
        .reply
        .send("Verified the sum.".into())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        while rt.teams.get(&team.id).unwrap().agents[1].status != "pending" {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    worker_tool_reply(sender, "after", "read_file", json!({"path":"three.txt"}));
    let received = request(&mut rx).await;
    assert!(received.body["messages"]
        .to_string()
        .contains("cowork_result"));
    assert!(offer(&received).is_none());
    received
        .reply
        .send("The checked sum is 20.".into())
        .unwrap();
    let main = request(&mut rx).await;
    assert_eq!(worker_packet(&main)["agent_id"], "author");
    assert!(worker_packet(&main).get("read_only").is_none());
    assert!(contains_tool(&main, "write_file"));
    main.reply.send("12 and 8 sum to 20.".into()).unwrap();
    let done = settled(rt, &team.id).await;
    assert_eq!(done.status, "completed");
    assert_eq!(done.agents[1].session_id, live.agents[1].session_id);
    assert_eq!(done.tunnels.len(), 1);
    assert_eq!(done.tunnels[0].messages.len(), 3);
    assert_eq!(
        done.events
            .iter()
            .filter(|e| e.kind == "agent_started")
            .count(),
        3
    );
    let result = &done.tunnels[0].messages[2];
    let score = crate::model_evidence::feedback::access_at(
        rt,
        &done.id,
        "author",
        None,
        Some(crate::model_evidence::feedback::CoworkTarget {
            tunnel_id: &tunnel.id,
            message_id: &result.id,
            turn_id: Some(&result.turn_id),
        }),
        None,
    )
    .unwrap();
    assert!(score.available, "{score:?}");
    assert_eq!(score.run_id, result.run_id);
    assert_ne!(Some(&score.run_id), done.agents[1].run_id.as_ref());
    assert!(rx.try_recv().is_err());
    server.abort();
}
