use super::super::{actor, perform};
use super::*;
use crate::harness::{
    native_tests::{
        file_tools, fixture_with_learning, request, settled, tool_reply, worker, worker_packet,
        worker_tool_reply, Request,
    },
    TeamSpec,
};
use crate::project_memory::{MergeInput, ProposalInput, PROPOSE, SEARCH};
use tokio::sync::mpsc;

fn tool_content<'a>(req: &'a Request, id: &str) -> &'a str {
    req.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|row| row["role"] == "tool" && row["tool_call_id"] == id)
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

fn result(req: &Request, id: &str) -> Value {
    let content = tool_content(req, id);
    serde_json::from_str(content).unwrap_or_else(|e| panic!("{id}: {e}: {content}"))
}

async fn finish(rt: &Runtime, id: &str, rx: &mut mpsc::Receiver<Request>) -> Team {
    let team = settled(rt, id).await;
    assert_eq!(team.status, "completed", "{:?}", team.events);
    assert!(team.tunnel_turns.is_empty());
    request(rx)
        .await
        .reply
        .send(json!({"summary":"Reviewed","findings":[],"proposal":null}).to_string())
        .unwrap();
    crate::workflow_reviewer::wait_for_team(rt, &team)
        .await
        .unwrap();
    assert!(rx.is_empty());
    team
}

#[test]
fn only_the_exact_projected_native_tool_result_can_authorize_a_read() {
    use aris_llm::ChatMessage;
    let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let chat = rt.sessions.create();
    let session = chat.read().id.clone();
    let content = json!({"proposal":{"content":"原稿"}}).to_string();
    let proof = json!({"bytes":content.len()});
    let mut queue = Reads::default();
    for (id, ok) in [("failed", false), ("complete", true)] {
        chat.write().append(crate::SessionEvent::ToolResult {
            id: id.into(),
            call_id: "shared".into(),
            name: SEARCH.into(),
            ok,
            content: content.clone(),
            at: Utc::now(),
        });
    }
    let full = ChatMessage::tool_result("shared", content.clone());
    queue.search("failed", proof.clone());
    assert!(queue
        .prepare(rt, &session, std::slice::from_ref(&full))
        .is_empty());
    queue.search("complete", proof.clone());
    assert!(queue.prepare(rt, &session, &[]).is_empty());
    queue.search("complete", proof.clone());
    let partial = ChatMessage::tool_result("shared", "{");
    assert!(queue.prepare(rt, &session, &[full, partial]).is_empty());
    queue.search("complete", proof.clone());
    let exact = ChatMessage::tool_result("shared", content);
    assert_eq!(
        queue.prepare(rt, &session, &[exact]),
        vec![Delivery::Draft(proof)]
    );
}

#[test]
fn publication_and_thread_indexes_require_every_original_page_in_the_correct_scope() {
    use crate::tunnel::sources::{self, Grant};
    use aris_llm::ChatMessage;
    let fixture = crate::tests::RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let chat = rt.sessions.create();
    let session = chat.read().id.clone();
    let event = |id: &str, name: &str, body: &str| {
        chat.write().append(crate::SessionEvent::ToolResult {
            id: id.into(),
            call_id: "shared".into(),
            name: name.into(),
            ok: true,
            content: body.to_owned(),
            at: Utc::now(),
        });
    };
    let message = |body: String| ChatMessage::tool_result("shared", body);
    for is_thread in [false, true] {
        let text = "长文".repeat(1300);
        let (name, body, scope, expected) = if is_thread {
            (
                "agent_tunnel",
                json!({"type":"aris.result_thread","thread":{"id":"room","messages":[
                    {"id":"first"},{"id":"latest","text":text}
                ]}})
                .to_string(),
                sources::page_scope(&session),
                Grant::Thread("latest".into()),
            )
        } else {
            (
                crate::project_results::NAME,
                json!({"action":"read","result":{"result_id":"publication"},"text":text})
                    .to_string(),
                crate::project_results::page_scope(&session),
                Grant::Publication("publication".into()),
            )
        };
        let mut queue = Reads::default();
        event(name, name, &body);
        let enqueue = |q: &mut Reads| {
            if is_thread {
                q.thread(
                    name,
                    &json!({"action":"read_thread","tunnel_id":"room"}),
                    &body,
                );
            } else {
                q.publication(
                    name,
                    &json!({"action":"read","result_id":"publication"}),
                    &json!({"source":{"result_id":"publication"},"bytes":body.len()}),
                );
            }
        };
        let indexed = |scope: &str| crate::synthesis::index_context_text(rt, scope, &body).unwrap();
        let send_index = |queue: &mut Reads, index: &Value| {
            enqueue(queue);
            assert!(queue
                .prepare(
                    rt,
                    &session,
                    &[message(format!("Read pages\n{index}\nOpening"))]
                )
                .is_empty());
        };
        let foreign = indexed("another-session");
        send_index(&mut queue, &foreign);
        queue.page(rt, "wrong", &json!({"path":foreign["content_path"]}));
        assert!(!queue.pending());
        let index = indexed(&scope);
        send_index(&mut queue, &index);
        let path = index["content_path"].as_str().unwrap();
        let encoded = std::fs::read_to_string(rt.workspace_root.join(path)).unwrap();
        let pages: Vec<_> = encoded.lines().collect();
        assert_eq!(pages.len(), 2);
        let mut page = |id: &str, line: &str| {
            let body = format!("1|{line}");
            event(id, "read_file", &body);
            queue.page(rt, id, &json!({"path":path}));
            queue.prepare(rt, &session, &[message(body)])
        };
        assert!(page("second", pages[1]).is_empty());
        assert!(page("duplicate", pages[1]).is_empty());
        assert!(page("tamper", r#"{"part":1,"text":"replaced"}"#).is_empty());
        assert_eq!(page("original", pages[0]), vec![Delivery::Worker(expected)]);
        assert!(page("again", pages[0]).is_empty());
    }
}

#[test]
fn only_the_native_read_actions_can_stage_worker_grants() {
    let mut queue = Reads::default();
    let thread =
        json!({"type":"aris.result_thread","thread":{"id":"room","messages":[{"id":"top"}]}})
            .to_string();
    queue.thread(
        "other",
        &json!({"action":"read","tunnel_id":"room"}),
        &thread,
    );
    queue.thread(
        "wrong",
        &json!({"action":"read_thread","tunnel_id":"other"}),
        &thread,
    );
    queue.thread(
        "empty",
        &json!({"action":"read_thread","tunnel_id":"room"}),
        "{}",
    );
    queue.publication(
        "search",
        &json!({"action":"search","result_id":"doc"}),
        &json!({"source":{"result_id":"doc"},"bytes":100}),
    );
    queue.publication(
        "wrong",
        &json!({"action":"read","result_id":"another"}),
        &json!({"source":{"result_id":"doc"},"bytes":100}),
    );
    assert!(!queue.pending());
}

#[test]
fn peer_identity_must_cover_the_entire_draft_and_survive_the_current_dispatch() {
    use crate::tunnel::tests::{participant, setup_with_memory};
    let (fixture, mut team, _lease) = setup_with_memory(true);
    let rt = &fixture.runtime;
    let mut actor = participant(&team, "a");
    actor.scientific_workflow = true;
    let mut reader = rt.memory_agent_actor(&actor.session_id);
    reader.turn_id = Some(actor.turn_id.clone());
    let author = rt.memory_agent_actor(&team.agents[1].session_id);
    let note = rt
        .project_memory
        .save("统计方法", "按组报告", None)
        .unwrap();
    let mut view = rt
        .project_memory
        .propose(
            ProposalInput {
                id: note.id.clone(),
                updated_at: note.updated_at.to_rfc3339(),
                name: "图注".into(),
                title: note.title.clone(),
                content: "按组提供样本数".into(),
                proposal_id: None,
                version: None,
            },
            author,
        )
        .unwrap();
    let proposal = &mut view.proposals[0];
    let read = Read::from_proposal(&reader, &note.id, proposal).unwrap();
    let mut older = proposal.versions[0].clone();
    older.actor.team_id = Some("different-team".into());
    proposal.versions.push(older);
    assert!(Read::from_proposal(&reader, &note.id, proposal).is_none());
    proposal.versions[1].actor = project_memory::Actor::user("panel");
    assert!(Read::from_proposal(&reader, &note.id, proposal).is_none());
    proposal.versions[1].actor = reader.clone();
    assert!(Read::from_proposal(&reader, &note.id, proposal).is_none());

    team.agents[0].status = "running".into();
    team.agents[0].task_id = Some(actor.task_id.clone());
    team.agents[0].run_id = Some(actor.run_id.clone());
    team.dispatch_agent_ids = Some(vec!["b".into()]);
    assert!(read.validate(&team, &actor).is_err());
    team.dispatch_agent_ids = Some(vec!["a".into()]);
    read.validate(&team, &actor).unwrap();
    let original = std::mem::replace(&mut team.agents[1].session_id, id());
    assert!(read.validate(&team, &actor).is_err());
    team.agents[1].session_id = original;
    let mut duplicate = team.agents[1].clone();
    duplicate.id = "other".into();
    team.agents.push(duplicate);
    assert!(read.validate(&team, &actor).is_err());
    team.agents.pop();
    read.validate(&team, &actor).unwrap();
    let receipt = publish(&mut team, &actor, &read, "question", "图中分组依据是什么？").unwrap();
    assert_eq!(receipt["blocking"], false);
    assert_eq!(receipt["tunnel"]["status"], "closed");
    let notice = &team.tunnels[0].messages[0];
    assert!(notice.scientific_workflow);
    assert!(!notice.expects_reply && !notice.resume_on_reply);
}

#[tokio::test]
async fn cancelled_inference_with_draft_in_flight_does_not_publish_a_read() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    let note = rt.project_memory.save("主色", "天青色", None).unwrap();
    let team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Draft cancellation".into(),
                goal: "Check the pending draft.".into(),
                agents: vec![worker("author", &[]), worker("reader", &[])],
                files: vec![],
            },
        )
        .unwrap();
    rt.teams.start(rt.clone(), &team.id).unwrap();
    let mut author = request(&mut rx).await;
    let mut reader = request(&mut rx).await;
    if worker_packet(&author)["agent_id"] == "reader" {
        std::mem::swap(&mut author, &mut reader);
    }
    worker_tool_reply(
        author,
        "proposal",
        PROPOSE,
        json!({
            "id":note.id,"updated_at":note.updated_at,"name":"首页","title":note.title,"content":"按钮用深青色"
        }),
    );
    let pending_author = request(&mut rx).await;
    let saved = result(&pending_author, "proposal");
    worker_tool_reply(
        reader,
        "lookup",
        SEARCH,
        json!({
            "query":"","id":note.id,"proposal_id":saved["proposal_id"],"version":1
        }),
    );
    let in_flight = request(&mut rx).await;
    assert_eq!(
        result(&in_flight, "lookup")["proposal"]["content"],
        "按钮用深青色"
    );
    rt.teams.cancel(&team.id).unwrap();
    let end = settled(rt, &team.id).await;
    assert_eq!(end.status, "cancelled");
    assert!(!end
        .events
        .iter()
        .any(|e| matches!(e.kind.as_str(), "proposal_read" | "proposal_review")));
    assert!(end.tunnels.is_empty());
    drop((pending_author, in_flight));
    server.abort();
}

#[tokio::test]
async fn a_draft_review_is_bound_to_the_exact_read_and_never_starts_the_author() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    let note = rt.project_memory.save("主色", "天青色", None).unwrap();
    let team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Design options".into(),
                goal: "Review the draft without changing the official note.".into(),
                agents: vec![worker("author", &[]), worker("reader", &[])],
                files: vec![],
            },
        )
        .unwrap();
    rt.teams.start(rt.clone(), &team.id).unwrap();
    let mut a = request(&mut rx).await;
    let mut b = request(&mut rx).await;
    if worker_packet(&a)["agent_id"] == "reader" {
        std::mem::swap(&mut a, &mut b);
    }
    assert_eq!(worker_packet(&a)["agent_id"], "author");
    assert_eq!(worker_packet(&b)["agent_id"], "reader");
    let draft = json!({"id":note.id,"updated_at":note.updated_at,"name":"首页",
        "title":note.title,"content":"按钮悬停时用深青色"});
    worker_tool_reply(a, "submit", PROPOSE, draft.clone());
    let a = request(&mut rx).await;
    let saved = result(&a, "submit");
    let key = saved["proposal_id"].as_str().unwrap();
    let view = rt.project_memory.proposal_by_id(&note.id, key).unwrap();
    let version = &view.proposals[0].versions[0];
    let lookup = json!({"query":"","id":note.id,"proposal_id":key,"version":1});
    let verdict = json!({"action":"review_draft","text":"请补上键盘焦点的配色。",
        "data":{"id":note.id,"proposal_id":key,"version":1,"verdict":"revise"}});
    let reader = actor(rt, &team.agents[1].session_id).unwrap();
    assert!(perform(rt, &reader, &verdict).is_err());
    worker_tool_reply(a, "self-read", SEARCH, lookup.clone());
    let a = request(&mut rx).await;
    assert_eq!(
        result(&a, "self-read")["proposal"]["content"],
        draft["content"]
    );
    let author = actor(rt, &team.agents[0].session_id).unwrap();
    assert!(perform(rt, &author, &verdict).is_err());
    a.reply.send("Draft submitted.".into()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if rt.teams.get(&team.id).unwrap().agents[0].status == "completed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // A private result, even if intact, is not yet a delivered read.
    let context = aris_tools::ToolContext {
        agent_id: reader.session_id.clone(),
        cwd: rt.workspace_root.clone(),
        workspace_outer: rt.workspace_outer.clone(),
        outer_home: rt.outer_home.clone(),
        cancel: tokio::sync::watch::channel(false).1,
    };
    let read = rt
        .tools
        .get(SEARCH)
        .unwrap()
        .call_with_receipt(lookup.clone(), &context)
        .await
        .unwrap();
    assert_eq!(read.data.unwrap()["bytes"], read.content.len());
    assert!(perform(rt, &reader, &verdict).is_err());
    // A tool call proposed before the search returns cannot be a verdict.
    let body = json!({"choices":[{"message":{"role":"assistant","content":"","tool_calls":[
        {"id":"read","type":"function","function":{"name":SEARCH,"arguments":lookup.to_string()}},
        {"id":"premature","type":"function","function":{"name":"agent_tunnel","arguments":verdict.to_string()}}
    ]},"finish_reason":"tool_calls"}]});
    b.reply.send(format!("LOCAL_TOOL_FIXTURE:{body}")).unwrap();
    let b = request(&mut rx).await;
    assert!(tool_content(&b, "premature").contains(UNREAD));
    let response = result(&b, "read");
    assert_eq!(
        response["proposal"]["updated_at"],
        json!(version.updated_at)
    );
    assert!(response.get("draft_read").is_none());
    assert!(perform(rt, &reader, &verdict).is_err());
    worker_tool_reply(b, "repeat", SEARCH, lookup.clone());
    let b = request(&mut rx).await;
    assert_eq!(result(&b, "repeat"), response);
    let before = rt.teams.get(&team.id).unwrap();
    let reads: Vec<_> = before
        .events
        .iter()
        .filter(|e| e.kind == "proposal_read")
        .collect();
    assert_eq!(reads.len(), 1);
    assert_eq!(reads[0].agent_id.as_deref(), Some("reader"));
    let mut expected = json!({"id":note.id,"proposal_id":key,"version":1,"updated_at":version.updated_at,
        "author_id":"author","author_session_id":author.session_id,
        "session_id":reader.session_id,"turn_id":reader.turn_id});
    assert_eq!(
        serde_json::from_str::<Value>(&reads[0].message).unwrap(),
        expected
    );
    let mut wrong = verdict.clone();
    wrong["data"]["version"] = json!(2);
    assert!(perform(rt, &reader, &wrong).is_err());
    let mut forged =
        json!({"action":"send","to":"author","topic":"方案审阅","data":verdict["data"]});
    forged["data"]["type"] = json!(TAG);
    assert!(perform(rt, &reader, &forged).is_err());

    tool_reply(b, "verdict", verdict.clone());
    let b = request(&mut rx).await;
    let sent = result(&b, "verdict");
    assert_eq!(sent["type"], TAG);
    assert_eq!(sent["blocking"], false);
    assert_eq!(sent["duplicate"], false);
    let retry = perform(rt, &reader, &verdict).unwrap();
    assert_eq!(retry["duplicate"], true);
    assert_eq!(retry["message_id"], sent["message_id"]);
    let mut changed = verdict.clone();
    changed["data"]["verdict"] = json!("approve");
    assert!(perform(rt, &reader, &changed).is_err());
    b.reply.send("Sent feedback.".into()).unwrap();
    let done = finish(rt, &team.id, &mut rx).await;
    assert_eq!(done.tunnels.len(), 1);
    let channel = &done.tunnels[0];
    assert_eq!(channel.messages.len(), 1);
    let message = &channel.messages[0];
    assert_eq!(message.kind, "notice");
    assert_eq!(message.to, "author");
    assert_eq!(message.text, verdict["text"]);
    assert!(!message.resume_on_reply && !message.expects_reply);
    assert_eq!(
        message.data,
        Some(json!({"type":TAG,"id":note.id,"proposal_id":key,
        "version":1,"updated_at":version.updated_at,"verdict":"revise"}))
    );
    let reviews: Vec<_> = done
        .events
        .iter()
        .filter(|e| e.kind == "proposal_review")
        .collect();
    assert_eq!(reviews.len(), 1);
    assert_eq!(reviews[0].agent_id.as_deref(), Some("reader"));
    expected["tunnel_id"] = json!(channel.id);
    expected["message_id"] = json!(message.id);
    expected["verdict"] = json!("revise");
    assert_eq!(
        serde_json::from_str::<Value>(&reviews[0].message).unwrap(),
        expected
    );
    assert_eq!(rt.project_memory.list().unwrap(), vec![note.clone()]);

    // A single-role follow-up can notify the original author without
    // authorizing ordinary sends to an unselected role via that channel.
    rt.teams
        .chat_message(&team.id, Some("reader"), "Check this version again.")
        .unwrap();
    rt.teams.start(rt.clone(), &team.id).unwrap();
    let b = request(&mut rx).await;
    let next = actor(rt, &reader.session_id).unwrap();
    assert_ne!(next.turn_id, reader.turn_id);
    assert!(perform(rt, &next, &verdict).is_err());
    worker_tool_reply(b, "fresh", SEARCH, lookup.clone());
    let b = request(&mut rx).await;
    tool_reply(b, "approved", changed.clone());
    let b = request(&mut rx).await;
    let second = result(&b, "approved");
    assert_eq!(second["verdict"], "approve");
    assert_ne!(second["message_id"], sent["message_id"]);
    assert!(perform(
        rt,
        &next,
        &json!({"action":"ask","text":"more","tunnel_id":second["tunnel_id"]})
    )
    .is_err());
    assert!(perform(
        rt,
        &next,
        &json!({"action":"send","text":"more","topic":"extra","to":"author"})
    )
    .is_err());
    let mut edit = draft;
    edit["proposal_id"] = json!(key);
    edit["version"] = json!(1);
    edit["content"] = json!("按钮悬停和键盘焦点均用深青色。".repeat(525));
    let amended = rt
        .project_memory
        .propose(
            serde_json::from_value::<ProposalInput>(edit).unwrap(),
            version.actor.clone(),
        )
        .unwrap();
    assert!(perform(rt, &next, &changed).is_err());
    let mut latest = lookup;
    latest["version"] = json!(2);
    worker_tool_reply(b, "revised", SEARCH, latest);
    let b = request(&mut rx).await;
    let current = &amended.proposals[0].versions[0];
    changed["data"]["version"] = json!(2);
    let index: Value =
        serde_json::from_str(tool_content(&b, "revised").lines().nth(1).unwrap()).unwrap();
    assert!(index["part_count"].as_u64().unwrap() > 1);
    assert!(perform(rt, &next, &changed).is_err());
    // Reading the index, or just its final pages, is insufficient. The first
    // page completes the original body even when fetched out of order.
    worker_tool_reply(
        b,
        "tail",
        "read_file",
        json!({"path":index["content_path"],"offset":2}),
    );
    let b = request(&mut rx).await;
    assert!(perform(rt, &next, &changed).is_err());
    worker_tool_reply(
        b,
        "first",
        "read_file",
        json!({"path":index["content_path"],"offset":1,"limit":1}),
    );
    let b = request(&mut rx).await;
    assert!(perform(rt, &next, &changed).is_err());
    worker_tool_reply(b, "baseline", SEARCH, json!({"query":""}));
    let b = request(&mut rx).await;
    assert!(rt
        .teams
        .get(&team.id)
        .unwrap()
        .events
        .iter()
        .any(|e| e.kind == "proposal_read"
            && serde_json::from_str::<Value>(&e.message).unwrap()["version"] == 2));
    rt.project_memory
        .merge_proposal(
            MergeInput {
                id: note.id.clone(),
                updated_at: note.updated_at.to_rfc3339(),
                proposal_id: key.into(),
                version: 2,
                title: current.title.clone(),
                content: current.content.clone(),
            },
            project_memory::Actor::user("panel"),
        )
        .unwrap();
    assert!(perform(rt, &next, &changed).is_err());
    b.reply.send("Checked the new draft.".into()).unwrap();
    let done = finish(rt, &team.id, &mut rx).await;
    assert_eq!(done.agents[0].run_id, before.agents[0].run_id);
    assert_eq!(
        done.events
            .iter()
            .filter(|e| e.kind == "proposal_read")
            .count(),
        3
    );
    assert_eq!(
        done.events
            .iter()
            .filter(|e| e.kind == "proposal_review")
            .count(),
        2
    );
    server.abort();
}
