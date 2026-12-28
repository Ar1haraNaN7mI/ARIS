use super::*;
use crate::{
    harness::{
        native_tests::{
            fixture_with_learning, request, settled, worker, worker_packet, worker_tool_reply,
        },
        review_fix_version, ReviewFixBatch, ReviewFixLane, TeamSpec,
    },
    synthesis::{review_fix_turn, DeliveryKind},
};
use aris_tools::{ToolContext, ToolDefinition, ToolError, ToolHandler, ToolMetadata};
use serde_json::{json, Value};

struct Sales;
const LOOKUP: &str = "mcp.sales.lookup";

#[async_trait::async_trait]
impl ToolHandler for Sales {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::builtin(
            LOOKUP,
            "Verify deliveries for one store",
            json!({
                "type":"object","properties":{"store":{"type":"string"}},"required":["store"]
            }),
        )
        .with_metadata(ToolMetadata::read_only())
    }
    async fn call(&self, args: Value, _: &ToolContext) -> Result<String, ToolError> {
        assert_eq!(args, json!({"store":"store-18"}));
        Ok(json!({"deliveries":12}).to_string())
    }
}

#[tokio::test]
async fn resumed_review_requires_native_checkpoint_and_explicit_operator_input() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    rt.tools.register(std::sync::Arc::new(Sales));
    let mut author = worker("author", &[]);
    author.delivery = Some(DeliveryKind::Supporting);
    let original = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Sales".into(),
                goal: "Report May deliveries.".into(),
                agents: vec![author],
                files: vec![],
            },
        )
        .unwrap();
    let id = &original.id;
    rt.teams.start(rt.clone(), id).unwrap();
    request(&mut rx)
        .await
        .reply
        .send("10 deliveries.".into())
        .unwrap();
    let previous = settled(rt, id).await;
    let request_id = Uuid::new_v4().to_string();
    let progress = |t: &Team| status(rt, t, &t.agents[0], &request_id);
    rt.teams
        .start_review_fixes(
            rt.clone(),
            id,
            &ReviewFixBatch {
                expected: review_fix_version(&previous).unwrap(),
                lanes: vec![ReviewFixLane {
                    agent_id: "author".into(),
                    request_id: request_id.clone(),
                    message: "Review sales. Verify May deliveries.".into(),
                }],
            },
        )
        .unwrap();
    let req = request(&mut rx).await;
    let active = rt.teams.read(id).unwrap();
    let task_id = active.agents[0].task_id.as_deref().unwrap();
    let instruction = rt.tasks.task(task_id).unwrap().goal.outcome;
    worker_tool_reply(
        req,
        "ask",
        crate::mcp_continuation::REQUEST,
        json!({
            "question":"Which store?",
            "pending":[{"tool":LOOKUP,"arguments":{},"missing":["store"],
                "basis":{"instruction":instruction,"target":"May","evidence":original.goal,"rule":null,"check":null}}],
            "completed_tools":[]
        }),
    );
    let waiting = tokio::select! {
        team=settled(rt,id)=>team,
        extra=request(&mut rx)=>panic!("Unexpected follow-up before operator reply: {}",extra.body["messages"]),
    };
    assert_eq!(waiting.status, "waiting_input");
    assert_eq!(progress(&waiting), ("waiting", None));
    rt.teams
        .chat_message(id, Some("author"), "Use store-18.")
        .unwrap();
    rt.teams.start(rt.clone(), id).unwrap();
    worker_tool_reply(
        request(&mut rx).await,
        "check",
        &aris_llm::provider_tool_alias(LOOKUP).unwrap(),
        json!({"store":"store-18"}),
    );
    let result = request(&mut rx).await;
    assert!(
        result.body["messages"].to_string().contains("12"),
        "{}",
        result.body["messages"]
    );
    result.reply.send("12 deliveries in May.".into()).unwrap();
    let done = settled(rt, id).await;
    assert_eq!(done.agents[0].task_id, waiting.agents[0].task_id);
    assert_ne!(done.agents[0].run_id, waiting.agents[0].run_id);
    let turn = review_fix_turn(rt, &done, &done.agents[0]).unwrap();
    assert_eq!(progress(&done), ("delivered", Some(turn)));
    let mut altered = done.clone();
    altered.messages.last_mut().unwrap().source = Some("assistant".into());
    assert_eq!(progress(&altered), ("blocked", None));
    let mut altered = done.clone();
    altered.messages.last_mut().unwrap().text = "Use store-19.".into();
    altered
        .events
        .iter_mut()
        .rev()
        .find(|e| e.kind == "user_message")
        .unwrap()
        .message = "Use store-19.".into();
    assert_eq!(progress(&altered), ("blocked", None));
    let mut altered = done.clone();
    altered
        .events
        .retain(|e| e.kind != "user_message" || e.message != "Use store-18.");
    assert_eq!(progress(&altered), ("blocked", None));
    let session = rt.sessions.get(&done.agents[0].session_id).unwrap();
    session
        .write()
        .events
        .retain(|e| !matches!(e, SessionEvent::ToolResult {call_id,..} if call_id=="ask"));
    assert_eq!(progress(&done), ("blocked", None));
    server.abort();
}

fn status(
    rt: &Runtime,
    team: &Team,
    agent: &TeamAgent,
    request: &str,
) -> (&'static str, Option<String>) {
    let (state, source) = super::status(rt, team, agent, request);
    (state, source.map(|s| s.turn_id))
}

// The loopback fixture records real native tasks, model receipts and
// publication snapshots, including the paginated wire instruction.
#[tokio::test]
async fn paged_repairs_stay_with_their_own_supporting_author_turn() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    let mut author = worker("author", &[]);
    author.delivery = Some(DeliveryKind::Supporting);
    let original = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Sales".into(),
                goal: "Report May deliveries.".into(),
                agents: vec![author],
                files: vec![],
            },
        )
        .unwrap();
    let id = &original.id;
    rt.teams.start(rt.clone(), id).unwrap();
    request(&mut rx)
        .await
        .reply
        .send("10 deliveries.".into())
        .unwrap();
    let mut team = settled(rt, id).await;
    let before = review_fix_turn(rt, &team, &team.agents[0]).unwrap();
    let mut completed = Vec::new();
    for (n, message) in ["核对五月份交付数量。".repeat(1000), "Recheck June.".into()]
        .into_iter()
        .enumerate()
    {
        let request_id = Uuid::new_v4().to_string();
        let batch = ReviewFixBatch {
            expected: review_fix_version(&team).unwrap(),
            lanes: vec![ReviewFixLane {
                agent_id: "author".into(),
                request_id: request_id.clone(),
                message,
            }],
        };
        let started = rt.teams.start_review_fixes(rt.clone(), id, &batch).unwrap();
        let progress = |team: &Team| status(rt, team, &team.agents[0], &request_id);
        assert_eq!(progress(&started), ("sent", None));
        let req = request(&mut rx).await;
        if n == 0 {
            assert_eq!(
                worker_packet(&req)["instructions"][0]["encoding"],
                "jsonl-utf8-parts"
            );
        }
        assert_eq!(progress(&rt.teams.get(id).unwrap()), ("running", None));
        req.reply
            .send(format!("Verified {} deliveries.", n + 11))
            .unwrap();
        team = settled(rt, id).await;
        let turn = review_fix_turn(rt, &team, &team.agents[0]).unwrap();
        assert_ne!(turn, before);
        assert_eq!(progress(&team), ("delivered", Some(turn.clone())));
        let mut altered = team.clone();
        altered.messages.last_mut().unwrap().text.push('!');
        assert_eq!(progress(&altered), ("blocked", None));
        let mut interrupted = team.clone();
        interrupted
            .events
            .iter_mut()
            .rev()
            .find(|e| e.kind == "agent_finished")
            .unwrap()
            .message = "author: failed".into();
        assert_eq!(progress(&interrupted), ("interrupted", None));
        completed.push((request_id, turn));
    }
    assert_ne!(completed[0].1, completed[1].1);
    for (request, turn) in completed {
        assert_eq!(
            status(rt, &team, &team.agents[0], &request),
            ("delivered", Some(turn))
        );
    }
    server.abort();
}
