//! Exercise the controller and the HTTP gate together against the loopback model.
use super::Limits;
use crate::harness::{
    native_tests::{fixture, request, worker, worker_packet, Request},
    Team, TeamSpec,
};
use crate::Runtime;
use serde_json::json;
use std::{collections::HashSet, time::Duration};
use tokio::sync::mpsc;

fn limit(n: u64) -> Limits {
    Limits {
        max_requests: Some(n),
        ..Default::default()
    }
}

fn answer(req: Request) -> String {
    let id = worker_packet(&req)["agent_id"].as_str().unwrap().to_owned();
    let response = json!({
        "choices":[{"message":{"role":"assistant","content": format!("Report from {id}.")},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":20,"completion_tokens":5}
    });
    req.reply
        .send(format!("LOCAL_TOOL_FIXTURE:{response}"))
        .unwrap();
    id
}

async fn finish(rt: &Runtime, id: &str, rx: &mut mpsc::Receiver<Request>) -> Team {
    // Reject excess wire calls immediately instead of waiting for an unanswered
    // mock request to time out. The lease also covers the final state write.
    tokio::select! {
        biased;
        extra = rx.recv() => panic!("unexpected HTTP request: {}", worker_packet(&extra.unwrap())),
        result = tokio::time::timeout(Duration::from_secs(10), rt.teams.wait_for_controller(id)) => {
            result.unwrap().unwrap();
        }
    }
    assert!(rx.is_empty());
    rt.teams.get(id).unwrap()
}

#[tokio::test]
async fn raising_the_request_limit_resumes_only_unstarted_roles_and_can_finish_on_the_last_slot() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    let spec = TeamSpec {
        name: "Market report".into(),
        goal: "Review evidence from three regions.".into(),
        agents: vec![
            worker("east", &[]),
            worker("west", &[]),
            worker("north", &[]),
            worker("editor", &["east", "west", "north"]),
        ],
        files: vec![],
    };
    let team = rt
        .teams
        .create_with_budget(rt, spec, Some(limit(2)))
        .unwrap();
    let id = &team.id;
    rt.teams.start_all(rt.clone(), id).unwrap();

    // Hold both responses until the two independent roles are really in flight.
    let first = request(&mut rx).await;
    let second = request(&mut rx).await;
    let live = rt.teams.budget(id).unwrap().unwrap();
    assert_eq!((live.requests, live.in_flight), (2, 2));
    assert!(rt
        .teams
        .set_budget(id, Some(&live.revision), Some(limit(4)))
        .is_err());
    let mut seen = HashSet::from([answer(first), answer(second)]);
    assert_eq!(seen.len(), 2);
    assert!(!seen.contains("editor"));
    let paused = finish(rt, id, &mut rx).await;
    let spent = paused.usage_budget.as_ref().unwrap();
    assert_eq!((spent.requests, spent.in_flight, spent.tokens), (2, 0, 50));
    assert!(spent.blocked.is_some());
    assert_eq!(paused.agents.len(), team.agents.len());
    for role in &paused.agents {
        if seen.contains(&role.id) {
            assert_eq!(role.status, "completed");
            assert!(role.run_id.is_some());
        } else {
            assert_eq!(role.status, "pending");
            assert!(role.task_id.is_none() && role.run_id.is_none());
        }
    }
    assert!(rt.teams.start_all(rt.clone(), id).is_err());
    let raised = rt
        .teams
        .set_budget(id, Some(&spent.revision), Some(limit(4)))
        .unwrap();
    let updated = raised.usage_budget.unwrap();
    assert_eq!(updated.started_at, spent.started_at);
    assert_eq!((updated.requests, updated.tokens), (2, 50));
    assert!(updated.blocked.is_none());
    assert_ne!(raised.status, "running");

    rt.teams.start_all(rt.clone(), id).unwrap();
    let remaining = answer(request(&mut rx).await);
    assert_ne!(remaining, "editor");
    assert!(seen.insert(remaining));
    let editor = request(&mut rx).await;
    let packet = worker_packet(&editor);
    let sources = packet["source_deliveries"].as_array().unwrap();
    assert_eq!(sources.len(), seen.len());
    for source in sources {
        let author = source["agent_id"].as_str().unwrap();
        assert!(seen.remove(author));
        assert_eq!(source["text"], format!("Report from {author}."));
    }
    assert_eq!(answer(editor), "editor");
    let done = finish(rt, id, &mut rx).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    let budget = done.usage_budget.as_ref().unwrap();
    assert_eq!(
        (budget.requests, budget.in_flight, budget.tokens),
        (4, 0, 100)
    );
    assert!(budget.blocked.is_some());
    assert!(rt
        .teams
        .handoff(id, "east", "editor", "one more revision")
        .is_err());
    let preserved = rt.teams.get(id).unwrap();
    assert_eq!(preserved.status, "completed");
    assert_eq!(preserved.handoffs.len(), done.handoffs.len());
    assert!(preserved
        .agents
        .iter()
        .all(|agent| agent.status == "completed"));
    for before in &paused.agents {
        let after = done.agents.iter().find(|a| a.id == before.id).unwrap();
        assert_eq!(after.status, "completed");
        assert_eq!(after.session_id, before.session_id);
        if before.status == "completed" {
            assert_eq!(after.task_id, before.task_id);
            assert_eq!(after.run_id, before.run_id);
            assert_eq!(after.output, before.output);
        }
    }
    server.abort();
}

#[tokio::test]
async fn parallel_failovers_share_one_remaining_physical_request() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    let mut config = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    let mut backup = config.profile("native").unwrap();
    backup.id = "standby".into();
    backup.model = "standby-analyst".into();
    config.profiles.push(backup);
    config
        .profiles
        .iter_mut()
        .find(|p| p.id == "native")
        .unwrap()
        .fallback_profile_ids = vec!["standby".into()];
    crate::save_kei_config(&rt.outer_home, &config).unwrap();
    let spec = TeamSpec {
        name: "Backup routing".into(),
        goal: "Review regional costs.".into(),
        agents: vec![worker("east", &[]), worker("west", &[])],
        files: vec![],
    };
    let team = rt
        .teams
        .create_with_budget(rt, spec, Some(limit(3)))
        .unwrap();
    rt.teams.start_all(rt.clone(), &team.id).unwrap();
    for primary in [request(&mut rx).await, request(&mut rx).await] {
        assert_eq!(primary.body["model"], "local-subagent-fixture");
        primary.reply.send("LOCAL_KEI_THROTTLED".into()).unwrap();
    }
    let last = request(&mut rx).await;
    assert_eq!(last.body["model"], "standby-analyst");
    let completed = answer(last);
    let end = finish(rt, &team.id, &mut rx).await;
    let budget = end.usage_budget.as_ref().unwrap();
    assert_eq!((budget.requests, budget.in_flight), (3, 0));
    assert_eq!((budget.tokens, budget.unknown_tokens), (25, 2));
    assert!(budget.blocked.is_some());
    assert_ne!(end.status, "completed");
    for role in &end.agents {
        assert_eq!(role.status == "completed", role.id == completed);
    }
    server.abort();
}
