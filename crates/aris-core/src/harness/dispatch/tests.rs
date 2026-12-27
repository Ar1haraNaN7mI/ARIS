use super::*;
use crate::harness::{
    budget::{Limits, TeamBudget},
    native_tests::{fixture_with_learning, request, settled, worker, worker_packet, Request},
    tests::{agent, team},
    TeamSpec,
};
use serde_json::{json, Value};

fn forecast() -> Forecast {
    let sample = |n, p| LaneSample {
        calls: Some(n),
        tokens: Some(250 * n),
        price: Some(p),
    };
    Forecast {
        sampled_at: None,
        lanes: HashMap::from([
            ("a".into(), sample(2, 0.01)),
            ("b".into(), sample(3, 0.02)),
            ("c".into(), sample(1, 0.01)),
        ]),
    }
}

fn subject(limits: Limits) -> Team {
    let mut t = team(vec![
        agent("a", &[], &[]),
        agent("b", &[], &[]),
        agent("c", &[], &[]),
    ]);
    t.usage_budget = Some(TeamBudget::new(limits).unwrap());
    t
}

fn planned(t: &Team, running: &[&str], forecast: &Forecast) -> Wave {
    schedule(
        t,
        &running.iter().map(|s| s.to_string()).collect(),
        Default::default(),
        forecast,
    )
}

fn ids(w: &Wave) -> Vec<&str> {
    w.ready.iter().map(|r| r.agent.id.as_str()).collect()
}

#[test]
fn lighter_ready_work_can_fill_the_gap_and_no_forecast_strands_the_last_role() {
    let f = forecast();
    for (limits, cause) in [
        (
            Limits {
                max_requests: Some(3),
                ..Default::default()
            },
            "requests",
        ),
        (
            Limits {
                max_tokens: Some(750),
                ..Default::default()
            },
            "tokens",
        ),
        (
            Limits {
                max_usd: Some(0.03),
                ..Default::default()
            },
            "usd",
        ),
    ] {
        let mut t = subject(limits);
        let w = planned(&t, &[], &f);
        assert_eq!(ids(&w), ["a", "c"]);
        assert_eq!(w.queued.len(), 1);
        assert_eq!((&*w.queued[0].agent_id, w.queued[0].reason), ("b", cause));
        t.agents[0].status = "completed".into();
        t.agents[2].status = "completed".into();
        let budget = t.usage_budget.as_mut().unwrap();
        budget.requests = 2;
        budget.tokens = 740;
        budget.usd_high = 0.029;
        assert_eq!(ids(&planned(&t, &[], &f)), ["b"]);
    }
}

#[test]
fn an_active_request_is_reserved_exactly_once_and_no_price_is_not_free() {
    let mut t = subject(Limits {
        max_requests: Some(5),
        ..Default::default()
    });
    let budget = t.usage_budget.as_mut().unwrap();
    budget.requests = 1;
    budget.in_flight = 1;
    let w = planned(&t, &["a"], &forecast());
    assert_eq!(ids(&w), ["b"]);
    assert_eq!(w.queued[0].reason, "requests");
    assert_eq!(w.remaining_requests, Some(4));
    let budget = t.usage_budget.as_mut().unwrap();
    budget.in_flight = 0;
    assert_eq!(ids(&planned(&t, &["a"], &forecast())), ["c"]);
    let t = subject(Limits {
        max_usd: Some(1.),
        ..Default::default()
    });
    let w = planned(&t, &[], &Forecast::default());
    assert_eq!(ids(&w), ["a"]);
    assert_eq!(w.queued[0].reason, "usd");
}

#[test]
fn wave_explains_dependencies_files_and_parallel_slots_without_paths_or_prompts() {
    let mut t = team(vec![
        agent("a", &[], &["source-secret.csv"]),
        agent("b", &[], &["SOURCE-secret.csv"]),
        agent("c", &["b"], &[]),
        agent("d", &[], &[]),
        agent("e", &[], &[]),
    ]);
    t.agents[0].prompt = "private instructions".into();
    t.execution_budget = Some(
        serde_json::from_value(json!({
            "agent_ids":["a","b","c","d","e"],"max_agent_runs":5,
            "max_steps_per_agent":5,"max_tool_calls_per_agent":5,"max_tokens_per_step":4096,
            "max_parallel":2,"max_runtime_secs":120
        }))
        .unwrap(),
    );
    let mut w = planned(&t, &["a"], &Forecast::default());
    assert_eq!(ids(&w), ["d"]);
    w.starting = vec!["d".into()];
    let raw = serde_json::to_string(&w).unwrap();
    assert!(!raw.contains("secret.csv") && !raw.contains("private instructions"));
    assert_eq!(reviewer_policy::dispatch_summary(&raw).0, "review_dispatch");
    let v: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["active"], json!(["a"]));
    assert_eq!(
        v["queued"],
        json!([
            {"agent_id":"b","reason":"files","blocked_by":["a"]},
            {"agent_id":"c","reason":"dependency","blocked_by":["b"]},
            {"agent_id":"e","reason":"parallel"},
        ])
    );
    t.dispatch_agent_ids = Some(vec!["c".into()]);
    let w = planned(&t, &[], &Forecast::default());
    assert_eq!(ids(&w), ["c"]);
    assert!(w.queued.is_empty());
}

fn respond(req: Request, input: u64) {
    let response = json!({
        "choices":[{"message":{"role":"assistant","content":"Observations summarized."},"finish_reason":"stop"}],
        "usage":{"prompt_tokens":input,"completion_tokens":5}
    });
    req.reply
        .send(format!("LOCAL_TOOL_FIXTURE:{response}"))
        .unwrap();
}

#[tokio::test]
async fn independent_teams_share_the_last_project_slot_and_resume_only_pending_lanes() {
    use crate::project_budget::Cycle;
    let (fixture, mut rx, server) = fixture_with_learning(false).await;
    let rt = &fixture.runtime;
    let limit = |n| Limits {
        max_requests: Some(n),
        ..Default::default()
    };
    let configured = rt
        .set_project_budget(None, Some(limit(2)), Cycle::Manual)
        .unwrap();
    let make = |ids: &[&str]| {
        rt.teams
            .create(
                rt,
                TeamSpec {
                    name: "Shared capacity".into(),
                    goal: "Collect independent observations.".into(),
                    agents: ids.iter().map(|id| worker(id, &[])).collect(),
                    files: vec![],
                },
            )
            .unwrap()
    };
    let first = make(&["east"]);
    let second = make(&["west", "south"]);
    rt.teams.start_all(rt.clone(), &first.id).unwrap();
    let east = request(&mut rx).await;
    rt.teams.start_all(rt.clone(), &second.id).unwrap();
    let remaining = request(&mut rx).await;
    let selected = worker_packet(&remaining)["agent_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let live = rt.teams.get(&second.id).unwrap();
    let record = live
        .events
        .iter()
        .find(|e| e.kind == "dispatch_wave")
        .unwrap();
    let wave: Value = serde_json::from_str(&record.message).unwrap();
    assert_eq!(wave["remaining_requests"], 1);
    assert_eq!(wave["starting"], json!([selected]));
    assert_eq!(wave["queued"][0]["reason"], "requests");
    assert!(live.usage_budget.is_none());
    respond(remaining, 15);
    let paused = settled(rt, &second.id).await;
    assert_ne!(paused.status, "completed");
    assert_eq!(
        paused
            .agents
            .iter()
            .filter(|w| w.status == "completed")
            .count(),
        1
    );
    let waiting = paused.agents.iter().find(|w| w.id != selected).unwrap();
    assert_eq!(waiting.status, "pending");
    assert!(waiting.task_id.is_none());
    assert!(rt.teams.start_all(rt.clone(), &second.id).is_err());
    assert!(rx.is_empty());
    respond(east, 10);
    assert_eq!(settled(rt, &first.id).await.status, "completed");
    let raised = rt
        .set_project_budget(
            configured.revision.as_deref(),
            Some(limit(3)),
            Cycle::Manual,
        )
        .unwrap();
    assert_eq!(raised.requests, 2);
    rt.teams.start_all(rt.clone(), &second.id).unwrap();
    let last = request(&mut rx).await;
    assert_eq!(worker_packet(&last)["agent_id"], waiting.id);
    respond(last, 15);
    let done = settled(rt, &second.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    assert!(done.usage_budget.is_none() && rx.is_empty());
    let spent = rt.project_budget().unwrap();
    assert_eq!((spent.requests, spent.in_flight, spent.tokens), (3, 0, 55));
    server.abort();
}

#[tokio::test]
async fn project_receipts_change_live_concurrency_and_clearing_them_removes_the_estimate() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    let spec = || TeamSpec {
        name: "Three sources".into(),
        goal: "Study these sources independently.".into(),
        agents: vec![worker("a", &[]), worker("b", &[]), worker("c", &[])],
        files: vec![],
    };
    let train = rt.teams.create(rt, spec()).unwrap();
    rt.teams.start_all(rt.clone(), &train.id).unwrap();
    for _ in 0..3 {
        respond(request(&mut rx).await, 20);
    }
    let terminal = settled(rt, &train.id).await;
    assert_eq!(terminal.status, "completed");
    request(&mut rx)
        .await
        .reply
        .send(json!({"summary":"Reviewed","findings":[],"proposal":null}).to_string())
        .unwrap();
    crate::workflow_reviewer::wait_for_team(rt, &terminal)
        .await
        .unwrap();
    let t = rt
        .teams
        .create_with_budget(
            rt,
            spec(),
            Some(Limits {
                max_tokens: Some(60),
                ..Default::default()
            }),
        )
        .unwrap();
    let mut f = Forecast::load(rt, &t).await;
    assert_eq!(f.lanes["a"].tokens, Some(25));
    assert_eq!(ids(&planned(&t, &[], &f)), ["a", "b"]);
    rt.teams.start_all(rt.clone(), &t.id).unwrap();
    let first = request(&mut rx).await;
    let second = request(&mut rx).await;
    let live = rt.teams.get(&t.id).unwrap();
    let latest = live
        .events
        .iter()
        .rev()
        .find(|e| e.kind == "dispatch_wave")
        .unwrap();
    assert_eq!(
        reviewer_policy::dispatch_summary(&latest.message).0,
        "review_budget_limited"
    );
    let before: Value = serde_json::from_str(&latest.message).unwrap();
    assert_eq!(before["starting"], json!(["a", "b"]));
    assert_eq!(
        before["queued"],
        json!([{"agent_id":"c","reason":"tokens"}])
    );
    assert_eq!(before["remaining_tokens"], 60);
    respond(first, 10);
    respond(second, 10);
    let last = request(&mut rx).await;
    assert_eq!(worker_packet(&last)["agent_id"], "c");
    respond(last, 10);
    let done = settled(rt, &t.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    let records = done
        .events
        .iter()
        .filter(|e| e.kind == "dispatch_wave")
        .collect::<Vec<_>>();
    assert_eq!(records.len(), 2);
    let after: Value = serde_json::from_str(&records[1].message).unwrap();
    assert_eq!(after["starting"], json!(["c"]));
    assert_eq!(after["remaining_tokens"], 30);
    assert_eq!(done.usage_budget.as_ref().unwrap().tokens, 45);
    request(&mut rx)
        .await
        .reply
        .send(json!({"summary":"Reviewed","findings":[],"proposal":null}).to_string())
        .unwrap();
    crate::workflow_reviewer::wait_for_team(rt, &done)
        .await
        .unwrap();
    crate::workflow_reviewer::clear_memory(rt).unwrap();
    f.refresh_access(rt);
    assert_eq!(f.lanes["a"].tokens, None);
    assert_eq!(ids(&planned(&t, &[], &f)), ["a"]);
    server.abort();
}
