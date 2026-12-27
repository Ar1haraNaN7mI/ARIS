use super::tests::respond;
use crate::{
    harness::{
        native_tests::{fixture, request, settled, worker, worker_packet},
        TeamSpec,
    },
    project_budget::{Cycle, Limits},
    Runtime,
};
use serde_json::{json, Value};
use std::time::Duration;

fn configure(rt: &Runtime) {
    rt.set_project_budget(
        None,
        Some(Limits {
            max_tokens: Some(26_000),
            ..Default::default()
        }),
        Cycle::Manual,
    )
    .unwrap();
}

fn spec(ids: &[&str]) -> TeamSpec {
    TeamSpec {
        name: "Shared project".into(),
        goal: "Collect independent observations.".into(),
        agents: ids.iter().map(|id| worker(id, &[])).collect(),
        files: vec![],
    }
}

fn waves(rt: &Runtime, id: &str) -> Vec<Value> {
    let team = rt.teams.get(id).unwrap();
    assert!(team.usage_budget.is_none());
    team.events
        .iter()
        .filter(|e| e.kind == "dispatch_wave")
        .map(|e| serde_json::from_str(&e.message).unwrap())
        .collect()
}

#[tokio::test]
async fn a_live_project_reservation_counts_once_when_a_peer_finishes_early() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    configure(rt);
    let team = rt.teams.create(rt, spec(&["a", "b", "c"])).unwrap();
    rt.teams.start_all(rt.clone(), &team.id).unwrap();
    let (mut a, mut b) = (request(&mut rx).await, request(&mut rx).await);
    if worker_packet(&a)["agent_id"] == "b" {
        std::mem::swap(&mut a, &mut b);
    }
    assert_eq!(worker_packet(&a)["agent_id"], "a");
    assert_eq!(worker_packet(&b)["agent_id"], "b");
    let held = rt.project_budget().unwrap();
    assert_eq!((held.in_flight, held.reserved_tokens), (2, 24_000));

    // A's 12,000-token reservation is already absent from the 13,000
    // available after B spends 1,000. Leave A's HTTP response pending.
    respond(b, 995);
    let c = request(&mut rx).await;
    assert_eq!(worker_packet(&c)["agent_id"], "c");
    let history = waves(rt, &team.id);
    assert_eq!(history.len(), 2);
    assert_eq!(history[0]["starting"], json!(["a", "b"]));
    assert_eq!(
        history[0]["queued"],
        json!([{"agent_id":"c","reason":"tokens"}])
    );
    assert_eq!(history[1]["active"], json!(["a"]));
    assert_eq!(history[1]["remaining_tokens"], 13_000);
    assert_eq!(history[1]["starting"], json!(["c"]));
    let live = rt.project_budget().unwrap();
    assert_eq!((live.requests, live.in_flight), (3, 2));
    assert_eq!((live.tokens, live.reserved_tokens), (1_000, 24_000));

    respond(c, 995);
    respond(a, 995);
    let done = settled(rt, &team.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    let spent = rt.project_budget().unwrap();
    assert_eq!((spent.requests, spent.tokens), (3, 3_000));
    assert_eq!((spent.in_flight, spent.reserved_tokens), (0, 0));
    assert!(rx.is_empty());
    server.abort();
}

#[tokio::test]
async fn a_refund_from_another_session_unblocks_work_without_a_local_receipt() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    configure(rt);
    let mut external = rt
        .project_attempt_gate(None)
        .unwrap()
        .acquire("external", false)
        .unwrap();
    let team = rt.teams.create(rt, spec(&["a", "b"])).unwrap();
    rt.teams.start_all(rt.clone(), &team.id).unwrap();
    let a = request(&mut rx).await;
    assert_eq!(worker_packet(&a)["agent_id"], "a");
    // Let any local admission wakeups drain. The other session's 12,000
    // tokens must still be unavailable to both of this team's workers.
    assert!(tokio::time::timeout(Duration::from_millis(200), rx.recv())
        .await
        .is_err());
    let held = rt.project_budget().unwrap();
    assert_eq!((held.in_flight, held.reserved_tokens), (2, 24_000));
    external.not_dispatched();

    // The loopback helper allows ten seconds for a local ledger refresh.
    // A stays in flight, so no local completion can wake the coordinator.
    let b = request(&mut rx).await;
    assert_eq!(worker_packet(&b)["agent_id"], "b");
    let history = waves(rt, &team.id);
    assert_eq!(history.len(), 2);
    assert_eq!(history[0]["starting"], json!(["a"]));
    assert_eq!(
        history[0]["queued"],
        json!([{"agent_id":"b","reason":"tokens"}])
    );
    assert_eq!(history[1]["active"], json!(["a"]));
    assert_eq!(history[1]["remaining_tokens"], 14_000);
    assert_eq!(history[1]["starting"], json!(["b"]));
    respond(b, 995);
    respond(a, 995);
    let done = settled(rt, &team.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    let spent = rt.project_budget().unwrap();
    assert_eq!((spent.requests, spent.tokens), (2, 2_000));
    assert_eq!((spent.in_flight, spent.reserved_tokens), (0, 0));
    assert!(rx.is_empty());
    server.abort();
}
