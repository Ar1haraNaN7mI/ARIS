use super::*;
use crate::harness::native_tests::{
    fixture_with_learning, request, settled, worker, worker_tool_reply,
};
use crate::project_memory::{Entry, RecallQuery, SEARCH};
use tokio::sync::mpsc;

fn activity(store: &ProjectMemory, entry: &Entry) -> Option<DateTime<Utc>> {
    store
        .policy_snapshot()
        .unwrap()
        .2
        .items
        .into_iter()
        .find(|item| item.id == entry.id && item.updated_at == entry.updated_at)
        .unwrap()
        .last_used_at
}

fn publish(trace: &MemoryTrace, answer: &str) -> Vec<ReferenceKey> {
    let mut chat = Session::new();
    chat.append(SessionEvent::AssistantMessage {
        id: "answer".into(),
        text: answer.into(),
        reasoning: None,
        provider_items: None,
        replay_route: None,
        at: Utc::now(),
    });
    let uses = trace.append_answer_to(&mut chat, "turn", "answer", answer);
    // Replaying the operation cannot collect a trace from an earlier event.
    assert!(trace
        .append_answer_to(&mut chat, "turn", "answer", answer)
        .is_empty());
    uses
}

#[test]
fn only_direct_uses_from_a_published_answer_count_once_per_version() {
    let mut trace = MemoryTrace::from_context(&json!({"entries":[
        row("seen","随附"), row("cited","发布区域"), row("both","主色")
    ]}));
    let mut flagged = row("disputed", "待确认");
    flagged["needs_confirmation"] = json!(["conflict"]);
    let search = json!({"entries":[row("both","主色"),row("lookup","运价"),flagged]}).to_string();
    trace.record_search(&search);
    trace.record_search(&search);
    trace.record_result(
        ResultSource {
            result_id: "paper".into(),
            ..Default::default()
        },
        vec![(
            ReferenceKey {
                id: "indirect".into(),
                updated_at: Utc::now(),
            },
            "searched".into(),
        )],
    );
    assert!(publish(&trace, "  ").is_empty());
    let keys = publish(
        &trace,
        "华东。【记忆：发布区域】主色为天青色。【记忆：主色】",
    );
    assert_eq!(
        keys.iter().map(|key| key.id.as_str()).collect::<Vec<_>>(),
        ["cited", "both", "lookup"]
    );
}

#[tokio::test]
async fn activity_respects_both_switches_and_rechecks_the_answer_version() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let original = store.put("市场范围", "华东", None, "agent").unwrap();
    let trace = MemoryTrace::from_context(&rt.project_context("市场范围"));
    let uses = publish(&trace, "【记忆：市场范围】");
    assert_eq!(uses.len(), 1);
    for (inject, generate) in [(false, true), (true, false)] {
        rt.settings.write().memory_inject = inject;
        rt.settings.write().memory_generate = generate;
        MemoryTrace::record_turn_use(rt, uses.clone()).await;
        assert_eq!(activity(store, &original), None);
    }
    rt.settings.write().memory_generate = true;
    let updated = store
        .put(
            "市场范围",
            "华南",
            Some((&original.id, &original.updated_at.to_rfc3339())),
            "agent",
        )
        .unwrap();
    MemoryTrace::record_turn_use(rt, uses).await;
    assert_eq!(activity(store, &updated), None);
}

#[tokio::test]
async fn chat_search_counts_only_after_successful_delivery_and_worker_citation_is_direct() {
    let (fixture, mut requests, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    let _reviews = rt.reviewer_drain.lock().await;
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    let store = &rt.project_memory;
    let price = store.put("运价", "按吨计价", None, "agent").unwrap();
    let color = store.put("主色", "天青色", None, "agent").unwrap();
    rt.preview_recall(&RecallQuery::plain("运价")).unwrap();
    assert_eq!(activity(store, &price), None);
    let (tx, mut events) = mpsc::channel(256);
    crate::AgentLoop::new(rt.clone())
        .run_turn(rt.sessions.create(), "查运价".into(), tx)
        .await
        .unwrap();
    worker_tool_reply(
        request(&mut requests).await,
        "lookup",
        SEARCH,
        json!({"query":"运价"}),
    );
    let response = request(&mut requests).await;
    assert!(response.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["role"] == "tool" && row["content"].to_string().contains("按吨计价")));
    assert_eq!(activity(store, &price), None);
    response.reply.send("运费按吨计价。".into()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                crate::AgentEvent::Done => break,
                crate::AgentEvent::Error(error) => panic!("{error}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let searched = activity(store, &price).unwrap();
    assert_eq!(activity(store, &color), None);

    let team = rt
        .teams
        .create(
            rt,
            crate::harness::TeamSpec {
                name: "复核".into(),
                goal: "核对主色".into(),
                agents: vec![worker("author", &[])],
                files: vec![],
            },
        )
        .unwrap();
    rt.teams.start(rt.clone(), &team.id).unwrap();
    let response = request(&mut requests).await;
    assert!(response.body["messages"].to_string().contains("天青色"));
    response
        .reply
        .send("主色为天青色。【记忆：主色】".into())
        .unwrap();
    assert_eq!(settled(rt, &team.id).await.status, "completed");
    assert!(activity(store, &color).is_some());
    assert_eq!(activity(store, &price), Some(searched));
    server.abort();
}

#[tokio::test]
async fn an_answer_that_fails_delivery_verification_does_not_refresh_memory() {
    let (fixture, mut requests, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    let _reviews = rt.reviewer_drain.lock().await;
    let note = rt
        .project_memory
        .put("版式", "横版", None, "agent")
        .unwrap();
    let (tx, mut events) = mpsc::channel(256);
    crate::AgentLoop::new(rt.clone())
        .with_required_files(vec!["required-report.md".into()])
        .unwrap()
        .with_execution_limits(1, 1024, 4)
        .run_turn(rt.sessions.create(), "按版式交付报告".into(), tx)
        .await
        .unwrap();
    request(&mut requests)
        .await
        .reply
        .send("横版。【记忆：版式】".into())
        .unwrap();
    let mut failed = false;
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            match events.recv().await.unwrap() {
                crate::AgentEvent::Done => break,
                crate::AgentEvent::Error(_) => failed = true,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(failed);
    assert_eq!(activity(&rt.project_memory, &note), None);
    server.abort();
}
