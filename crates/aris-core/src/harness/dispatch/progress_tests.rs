use super::{tests::respond, Forecast};
use crate::{
    harness::{
        budget::Limits,
        native_tests::{
            file_tools, fixture_with_learning, request, settled, worker, worker_packet, Request,
        },
        Team, TeamSpec,
    },
    Runtime,
};
use serde_json::{json, Value};
use tokio::sync::mpsc;

fn read_source(req: Request) {
    let response = json!({
        "choices":[{"message":{"role":"assistant","content":"","tool_calls":[{
            "id":"read-source","type":"function","function":{
                "name":"read_file","arguments":json!({"path":"source.md"}).to_string()
            }
        }]},"finish_reason":"tool_calls"}],
        "usage":{"prompt_tokens":20,"completion_tokens":5}
    });
    req.reply
        .send(format!("LOCAL_TOOL_FIXTURE:{response}"))
        .unwrap();
}

async fn finish(rt: &Runtime, id: &str, rx: &mut mpsc::Receiver<Request>) -> Team {
    let team = settled(rt, id).await;
    assert_eq!(team.status, "completed", "{:?}", team.events);
    request(rx)
        .await
        .reply
        .send(json!({"summary":"Reviewed","findings":[],"proposal":null}).to_string())
        .unwrap();
    crate::workflow_reviewer::wait_for_team(rt, &team)
        .await
        .unwrap();
    team
}

#[tokio::test]
async fn a_settled_tool_request_frees_the_next_lane_while_the_second_request_is_in_flight() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    std::fs::write(rt.workspace_root.join("source.md"), "Observation 37").unwrap();
    let spec = || TeamSpec {
        name: "Independent observations".into(),
        goal: "Compare the source observations independently.".into(),
        agents: vec![worker("a", &[]), worker("b", &[]), worker("c", &[])],
        files: vec![],
    };

    // Supply three complete native turns to the project's history before
    // applying the five-request limit to a fresh team.
    let train = rt.teams.create(rt, spec()).unwrap();
    rt.teams.start_all(rt.clone(), &train.id).unwrap();
    let first = [
        request(&mut rx).await,
        request(&mut rx).await,
        request(&mut rx).await,
    ];
    for req in first {
        read_source(req);
    }
    for _ in 0..3 {
        let next = request(&mut rx).await;
        assert!(next.body["messages"].to_string().contains("Observation 37"));
        respond(next, 20);
    }
    finish(rt, &train.id, &mut rx).await;

    let team = rt
        .teams
        .create_with_budget(
            rt,
            spec(),
            Some(Limits {
                max_requests: Some(5),
                ..Default::default()
            }),
        )
        .unwrap();
    let forecast = Forecast::load(rt, &team).await;
    for id in ["a", "b", "c"] {
        assert_eq!(forecast.lanes[id].calls, Some(2));
    }
    rt.teams.start_all(rt.clone(), &team.id).unwrap();
    let (mut a, mut b) = (request(&mut rx).await, request(&mut rx).await);
    if worker_packet(&a)["agent_id"] == "b" {
        std::mem::swap(&mut a, &mut b);
    }
    assert_eq!(worker_packet(&a)["agent_id"], "a");
    assert_eq!(worker_packet(&b)["agent_id"], "b");
    read_source(a);
    let a_second = request(&mut rx).await;
    assert_eq!(worker_packet(&a_second)["agent_id"], "a");
    assert!(a_second.body["messages"]
        .to_string()
        .contains("Observation 37"));
    let live = rt.teams.budget(&team.id).unwrap().unwrap();
    assert_eq!((live.requests, live.in_flight, live.tokens), (3, 2, 25));

    // Keep A's reply pending. B finishes one call early, leaving exactly
    // the two unreserved requests that C needs for its forecast.
    respond(b, 10);
    let c = request(&mut rx).await;
    assert_eq!(worker_packet(&c)["agent_id"], "c");
    let live = rt.teams.get(&team.id).unwrap();
    let waves: Vec<Value> = live
        .events
        .iter()
        .filter(|e| e.kind == "dispatch_wave")
        .map(|e| serde_json::from_str(&e.message).unwrap())
        .collect();
    assert_eq!(waves.len(), 2);
    assert_eq!(waves[0]["starting"], json!(["a", "b"]));
    assert_eq!(
        waves[0]["queued"],
        json!([{"agent_id":"c","reason":"requests"}])
    );
    assert_eq!(waves[1]["active"], json!(["a"]));
    assert_eq!(waves[1]["starting"], json!(["c"]));
    assert_eq!(waves[1]["remaining_requests"], 2);
    assert_eq!(
        waves[1]["settled"],
        json!([{"agent_id":"a","requests":1,"tokens":25}])
    );
    let budget = live.usage_budget.unwrap();
    assert_eq!(
        (budget.requests, budget.in_flight, budget.tokens),
        (4, 2, 40)
    );

    respond(c, 15);
    respond(a_second, 25);
    let done = finish(rt, &team.id, &mut rx).await;
    let spent = done.usage_budget.unwrap();
    assert_eq!((spent.requests, spent.in_flight, spent.tokens), (4, 0, 90));
    assert!(rx.is_empty());
    server.abort();
}
