//! Native worker conversations, real tunnel tools, and a single fake public fetch.
use crate::harness::{
    native_tests::{
        fixture, fixture_with_learning, request, settled, tool_reply, worker, worker_packet,
        worker_tool_reply, Request,
    },
    TeamSpec,
};
use aris_tools::{ToolContext, ToolDefinition, ToolError, ToolHandler, ToolMetadata};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::{sync::mpsc, time::Duration};

const URL: &str = "https://example.org/market/trials";
const BODY: &str = "Cohort-71: 25 applications, 8 activations.";
const QUESTION: &str = "Which count is the denominator?";
const ANSWER: &str = "The denominator is 25 applications.";

#[tokio::test]
async fn project_read_is_granted_only_after_the_same_worker_receives_the_publication() {
    use super::{received_publication, received_thread};
    use crate::{project_results::NAME, tunnel::actor};
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    let start = |name: &str, agents| {
        let team = rt
            .teams
            .create(
                rt,
                TeamSpec {
                    name: name.into(),
                    goal: "Review the figures".into(),
                    agents,
                    files: vec![],
                },
            )
            .unwrap();
        rt.teams.start(rt.clone(), &team.id).unwrap();
        team
    };
    let mut origin = worker("writer", &[]);
    origin.delivery = Some(crate::synthesis::DeliveryKind::Independent);
    let source = start("Aurora figures", vec![origin]);
    request(&mut rx).await.reply.send(BODY.into()).unwrap();
    assert_eq!(settled(rt, &source.id).await.status, "completed");
    let team = start("Review", vec![worker("a", &[]), worker("b", &[])]);
    let (a, b) = pair(&mut rx).await;
    let query = json!({"action":"search", "query":"Aurora"});
    worker_tool_reply(a, "find", NAME, query.clone());
    let found = request(&mut rx).await;
    let listing = result(&found, "find");
    let id = listing["results"][0]["result_id"].as_str().unwrap();
    let mut reader = actor(rt, &team.agents[0].session_id).unwrap();
    let peer = actor(rt, &team.agents[1].session_id).unwrap();
    let book = rt.teams.source_book(&team.id).unwrap();
    worker_tool_reply(found, "read", NAME, json!({"action":"read","result_id":id}));
    let pending = request(&mut rx).await;
    assert_eq!(result(&pending, "read")["text"], BODY);
    assert!(!received_publication(rt, &reader, id));
    worker_tool_reply(pending, "ack", NAME, query);
    let acknowledged = request(&mut rx).await;
    assert!(received_publication(rt, &reader, id));
    assert!(!received_thread(rt, &reader, id));
    assert!(!received_publication(rt, &peer, id));
    assert!(!received_publication(rt, &reader, "another-result"));
    reader.turn_id = "another-turn".into();
    assert!(!received_publication(rt, &reader, id));
    // The second role's in-flight request is cancelled after the identical
    // result reached the HTTP endpoint, before the model replies.
    worker_tool_reply(b, "read", NAME, json!({"action":"read","result_id":id}));
    let interrupted = request(&mut rx).await;
    assert_eq!(result(&interrupted, "read")["text"], BODY);
    rt.teams.cancel(&team.id).unwrap();
    assert_eq!(settled(rt, &team.id).await.status, "cancelled");
    assert_eq!(book.received.lock().len(), 1);
    drop((acknowledged, interrupted));
    server.abort();
}

struct Fetch(AtomicUsize);

#[async_trait::async_trait]
impl ToolHandler for Fetch {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::builtin(
            "web_fetch",
            "Read a public page",
            json!({"type":"object","properties":{"url":{"type":"string"}},"required":["url"]}),
        )
        .with_metadata(ToolMetadata::read_only())
    }

    async fn call(&self, args: Value, _: &ToolContext) -> Result<String, ToolError> {
        assert_eq!(args["url"], URL);
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(format!("HTTP 200 OK\n{BODY}"))
    }
}

async fn pair(rx: &mut mpsc::Receiver<Request>) -> (Request, Request) {
    let mut a = request(rx).await;
    let mut b = request(rx).await;
    if worker_packet(&a)["agent_id"] == "b" {
        std::mem::swap(&mut a, &mut b);
    }
    assert_eq!(worker_packet(&a)["agent_id"], "a");
    assert_eq!(worker_packet(&b)["agent_id"], "b");
    (a, b)
}

async fn wait_completed(rt: &crate::Runtime, team: &str, id: &str) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let state = rt.teams.get(team).unwrap();
            let role = state.agents.iter().find(|a| a.id == id).unwrap();
            if role.status == "completed" {
                break;
            }
            assert_eq!(role.status, "running", "{:?}", role.error);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

fn result(req: &Request, id: &str) -> Value {
    let message = req.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool" && m["tool_call_id"] == id)
        .unwrap();
    serde_json::from_str(message["content"].as_str().unwrap())
        .unwrap_or_else(|e| panic!("invalid {id} tool response: {e} {message}"))
}

fn user_rows(req: &Request, key: &str) -> Vec<Value> {
    req.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| serde_json::from_str::<Value>(m["content"].as_str()?.lines().last()?).ok())
        .find_map(|packet| packet[key].as_array().cloned())
        .unwrap_or_else(|| panic!("missing {key} in user context"))
}

#[tokio::test]
async fn independent_workers_share_one_page_then_resume_for_a_cross_review() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    let fetch = Arc::new(Fetch(AtomicUsize::new(0)));
    rt.tools.register(fetch.clone());
    let team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Market evidence".into(),
                goal: "Check the trial activation rate.".into(),
                agents: vec![worker("a", &[]), worker("b", &[])],
                files: vec![],
            },
        )
        .unwrap();
    let id = &team.id;
    rt.teams.start(rt.clone(), id).unwrap();
    // B's initial request is already in flight when A collects the page.
    let (a, b) = pair(&mut rx).await;
    worker_tool_reply(a, "public-page", "web_fetch", json!({"url":URL}));
    let a = request(&mut rx).await;
    assert_eq!(worker_packet(&a)["agent_id"], "a");
    assert!(a.body["messages"].to_string().contains(BODY));
    a.reply.send("Collected the trial report.".into()).unwrap();
    wait_completed(rt, id, "a").await;

    // A regular tunnel read advances B to its next request without asking
    // for sources. The automatic directory carries provenance, never the body.
    tool_reply(b, "history", json!({"action":"read"}));
    let b = request(&mut rx).await;
    assert_eq!(worker_packet(&b)["agent_id"], "b");
    assert!(!b.body["messages"].to_string().contains(BODY));
    let sources = user_rows(&b, "peer_sources");
    let web = sources
        .iter()
        .find(|s| s["kind"] == "web" && s["owner_id"] == "a")
        .unwrap();
    assert_eq!(web["url"], URL);
    assert_eq!(web["tool"], "web_fetch");
    assert!(web["observed_at"]
        .as_str()
        .is_some_and(|at| chrono::DateTime::parse_from_rfc3339(at).is_ok()));
    let source_id = web["source_id"].as_str().unwrap();
    assert!(!source_id.is_empty());
    tool_reply(
        b,
        "read-page",
        json!({"action":"read_source","source_id":source_id}),
    );
    let b = request(&mut rx).await;
    assert_eq!(worker_packet(&b)["agent_id"], "b");
    let page = result(&b, "read-page");
    assert_eq!(page["type"], "aris.source");
    assert_eq!(page["source"]["source_id"], source_id);
    assert_eq!(page["content"]["text"], BODY);
    let quiet = rt.teams.get(id).unwrap();
    assert!(quiet.tunnels.is_empty() && quiet.tunnel_turns.is_empty());
    assert_eq!(quiet.agents[0].status, "completed");
    assert!(rx.is_empty());

    tool_reply(
        b,
        "review-page",
        json!({
            "action":"review_source","source_id":source_id,"text":QUESTION,"resume_on_reply":true
        }),
    );
    let (resumed_a, b) = pair(&mut rx).await;
    let review = result(&b, "review-page");
    assert_eq!(review["type"], "aris.cross_review");
    assert_eq!(review["source_id"], source_id);
    assert_eq!(review["duplicate"], false);
    // A late retry can arrive while the author is already responding. It
    // receives the first message's ID even though A's run has now changed.
    let actor = super::super::actor(rt, &team.agents[1].session_id).unwrap();
    let retry = super::review(rt, &actor, &json!({"source_id":source_id,"text":QUESTION})).unwrap();
    assert_eq!(retry["duplicate"], true);
    assert_eq!(retry["message_id"], review["message_id"]);
    assert!(super::read(
        rt,
        &actor,
        &json!({"action":"read_source","source_id":source_id})
    )
    .is_err());
    let inbox = user_rows(&resumed_a, "peer_inbox");
    let question = &inbox[0]["messages"][0];
    assert_eq!(inbox[0]["id"], review["tunnel_id"]);
    assert_eq!(question["id"], review["message_id"]);
    assert_eq!(question["kind"], "question");
    assert_eq!(question["data"]["type"], "aris.cross_review");
    assert!(question["text"].as_str().unwrap().contains(QUESTION));
    b.reply
        .send("Checked the source and requested confirmation.".into())
        .unwrap();
    wait_completed(rt, id, "b").await;

    tool_reply(
        resumed_a,
        "confirm",
        json!({
            "action":"send","tunnel_id":review["tunnel_id"],"reply_to":review["message_id"],"text":ANSWER
        }),
    );
    let (a, resumed_b) = pair(&mut rx).await;
    let response = user_rows(&resumed_b, "peer_inbox");
    assert!(response[0]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["kind"] == "answer"
            && m["reply_to"] == review["message_id"]
            && m["text"] == ANSWER));
    a.reply
        .send("Confirmed the application count.".into())
        .unwrap();
    resumed_b
        .reply
        .send("8 of 25 applicants activated, a rate of 32%.".into())
        .unwrap();
    let done = settled(rt, id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    assert_eq!(done.tunnels.len(), 1);
    assert_eq!(done.tunnels[0].status, "closed");
    assert_eq!(done.tunnels[0].messages.len(), 2);
    for kind in ["peer_source_read", "peer_source_review"] {
        let events: Vec<_> = done.events.iter().filter(|e| e.kind == kind).collect();
        assert_eq!(events.len(), 1);
        assert!(!events[0].message.contains(BODY));
        assert_eq!(events[0].agent_id.as_deref(), Some("b"));
    }
    assert!(!resumed_from_source(&done, rt));
    assert!(done.tunnels[0]
        .messages
        .iter()
        .all(|m| m.delivered_at.is_some()));
    for role in &done.agents {
        assert_eq!(done.tunnel_turns.get(&role.id), Some(&1));
        assert_eq!(
            role.session_id,
            team.agents
                .iter()
                .find(|a| a.id == role.id)
                .unwrap()
                .session_id
        );
    }
    assert_eq!(fetch.0.load(Ordering::SeqCst), 1);
    assert!(rx.is_empty());
    server.abort();
}

fn resumed_from_source(team: &crate::harness::Team, rt: &crate::Runtime) -> bool {
    let session = rt.sessions.get_or_load(&team.agents[1].session_id).unwrap();
    let leaked = serde_json::to_string(&session.read().derive_messages("test"))
        .unwrap()
        .contains(BODY);
    leaked
}

#[tokio::test]
async fn finished_peer_has_a_read_only_delivery_scoped_to_the_run() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    let team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Peer receipts".into(),
                goal: "Compare the pilot results".into(),
                agents: vec![worker("a", &[]), worker("b", &[])],
                files: vec![],
            },
        )
        .unwrap();
    rt.teams.start(rt.clone(), &team.id).unwrap();
    let (a, b) = pair(&mut rx).await;
    let answer = "Measured 43 pilot activations in April.";
    a.reply.send(answer.into()).unwrap();
    wait_completed(rt, &team.id, "a").await;
    let book = rt.teams.source_book(&team.id).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while book.items.lock().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("no validated delivery");
    tool_reply(b, "directory", json!({"action":"sources"}));
    let b = request(&mut rx).await;
    let list = result(&b, "directory");
    assert_eq!(list["type"], "aris.sources");
    assert!(!b.body["messages"].to_string().contains(answer));
    let entry = &list["sources"][0];
    assert_eq!(entry["owner_id"], "a");
    assert_eq!(entry["kind"], "delivery");
    let source = &entry["source_id"];
    let actor = super::super::actor(rt, &team.agents[1].session_id).unwrap();
    let perform = |args: Value| super::super::perform(rt, &actor, &args);
    assert!(
        perform(json!({"action":"review_source","source_id":source,"text":"What period?"}))
            .is_err()
    );
    assert!(perform(json!({"action":"read_source","source_id":"unknown"})).is_err());
    assert!(perform(json!({"action":"ask","to":"a","topic":"test","text":"spoof","data":{"type":"aris.cross_review"}})).is_err());
    let read = json!({"action":"read_source","source_id":source});
    tool_reply(b, "details", read.clone());
    let b = request(&mut rx).await;
    assert_eq!(result(&b, "details")["content"]["text"], answer);
    assert_eq!(perform(read).unwrap()["content"]["text"], answer);
    let now = rt.teams.get(&team.id).unwrap();
    assert!(super::hints(rt, &now, "b", &actor.turn_id).is_empty());
    assert_eq!(
        now.events
            .iter()
            .filter(|e| e.kind == "peer_source_read")
            .count(),
        1
    );
    assert!(now.tunnels.is_empty() && now.tunnel_turns.is_empty());
    assert!(rx.is_empty());
    b.reply.send("Compared the April cohort.".into()).unwrap();
    let done = settled(rt, &team.id).await;
    assert_eq!(done.status, "completed");
    assert!(done.tunnel_turns.is_empty());
    assert!(perform(json!({"action":"read_source","source_id":source})).is_err());
    assert!(rx.is_empty());
    server.abort();
}
