use super::*;
use crate::{
    harness::{
        native_tests::{fixture, worker},
        tests::admin,
        TeamSpec,
    },
    synthesis::impact::estimate::store_fixture_prices,
    tests::RuntimeFixture,
};
use chrono::{TimeDelta, Utc};
use serde_json::json;

fn receipt() -> AttemptReceipt {
    serde_json::from_value(json!({
        "usage": {"protocol":"responses","model":"alias","requested_model":"text",
            "input_tokens":1000,"output_tokens":200,"cache_read_tokens":600,"cache_write_tokens":100},
        "elapsed_ms":12,"status":"success","route":"primary","attempt":1,
        "http_status":200,"metered":true,"kei_gateway":true
    })).unwrap()
}

fn idle_fixture(team_cap: Option<u64>, project_cap: Option<u64>) -> (RuntimeFixture, Team) {
    use crate::harness::tests::agent;
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut agents = vec![
        agent("admin", &[], &[]),
        agent("source", &[], &[]),
        agent("editor", &["source"], &[]),
        agent("unselected", &[], &[]),
    ];
    for lane in &mut agents {
        lane.profile_id = "gpt".into();
    }
    agents[2].delivery = Some(crate::synthesis::DeliveryKind::Final);
    let spec = TeamSpec {
        name: "Reserve".into(),
        goal: "Review totals".into(),
        agents,
        files: vec![],
    };
    let limit = |n| Limits {
        max_requests: Some(n),
        ..Default::default()
    };
    let team = rt
        .teams
        .create_with_budget(rt, spec, team_cap.map(limit))
        .unwrap();
    let team = rt
        .teams
        .mutate(&team.id, |t| {
            t.status = "running".into();
            t.admin = Some(admin(&t.agents[0].session_id));
            t.agents[1].status = "running".into();
            t.agents[2].status = "running".into(); // Idle helper still owes its final delivery.
            t.dispatch_agent_ids = Some(vec!["admin".into(), "source".into(), "editor".into()]);
            Ok(())
        })
        .unwrap();
    if let Some(n) = project_cap {
        rt.set_project_budget(None, Some(limit(n)), crate::project_budget::Cycle::Manual)
            .unwrap();
    }
    (fixture, team)
}

fn helper(rt: &Runtime, t: &Team) -> (CapacityReserve, Arc<dyn AttemptGate>) {
    let reserve = CapacityReserve::new(rt, &t.id);
    let team = rt.team_attempt_gate_with_reserve(t, Some(reserve.clone()));
    let gate = rt
        .project_attempt_gate_with_reserve(team, Some(reserve.clone()), None)
        .unwrap();
    (reserve, gate)
}

#[test]
fn idle_protocol_retry_leaves_primary_slots_and_refunds_outer_reservation() {
    let (fixture, team) = idle_fixture(Some(3), Some(8));
    let rt = &fixture.runtime;
    let (reserve, gate) = helper(rt, &team);
    gate.acquire("text", false)
        .unwrap()
        .protocol_rejected(&receipt());
    assert!(gate.acquire("chat", false).is_err());
    assert_eq!(reserve.denied(), Some(("team", 2)));
    let team_balance = rt.teams.budget(&team.id).unwrap().unwrap();
    let project = rt.project_budget().unwrap();
    assert_eq!((team_balance.requests, team_balance.in_flight), (1, 0));
    assert_eq!((project.requests, project.in_flight), (1, 0));
    assert!(team_balance.blocked.is_none());
    assert!(project.blocked.is_none());

    // Explicit co-work and primary turns retain the ordinary gate.
    let ordinary = rt
        .project_attempt_gate(rt.team_attempt_gate(&team))
        .unwrap();
    for _ in 0..2 {
        ordinary.acquire("text", false).unwrap().finish(&receipt());
    }
    assert_eq!(rt.project_budget().unwrap().requests, 3);
    let (fresh, gate) = helper(rt, &team);
    assert!(gate.acquire("text", false).is_err());
    assert_eq!(fresh.denied(), None, "ordinary exhaustion is not a reserve");
    assert_eq!(rt.project_budget().unwrap().requests, 3);
}

#[test]
fn project_only_idle_guard_tracks_other_sessions_and_live_primary_completions() {
    let (fixture, team) = idle_fixture(None, Some(4));
    let rt = &fixture.runtime;
    let (reserve, gate) = helper(rt, &team);
    let mut other = rt
        .project_attempt_gate(None)
        .unwrap()
        .acquire("text", false)
        .unwrap();
    let mut first = gate.acquire("text", false).unwrap();
    assert!(gate.acquire("fallback", false).is_err());
    assert_eq!(reserve.denied(), Some(("project", 2)));
    let status = rt.project_budget().unwrap();
    assert_eq!((status.requests, status.in_flight), (2, 2));
    first.finish(&receipt());
    other.finish(&receipt());

    // The next gate was created while both primaries were still unfinished.
    let (next, gate) = helper(rt, &team);
    rt.teams
        .mutate(&team.id, |t| {
            t.agents[1].status = "completed".into();
            t.agents[2].status = "pending".into();
            Ok(())
        })
        .unwrap();
    gate.acquire("text", false).unwrap().finish(&receipt());
    assert!(gate.acquire("fallback", false).is_err());
    assert_eq!(next.denied(), Some(("project", 1)));
    assert_eq!(rt.project_budget().unwrap().requests, 3);
    rt.project_attempt_gate(None)
        .unwrap()
        .acquire("editor", false)
        .unwrap()
        .finish(&receipt());
    let (fresh, gate) = helper(rt, &team);
    assert!(gate.acquire("text", false).is_err());
    assert_eq!(fresh.denied(), None);
}

fn prices(rt: &Runtime, age_hours: i64, ratio: f64) {
    store_fixture_prices(
        &rt.outer_home,
        Utc::now() - TimeDelta::hours(age_hours),
        json!({
            "success":true,"group_ratio":{"basic":0.5,"fast":1.5},
            "data":[{"model_name":"text","quota_type":0,"model_ratio":ratio,
                "completion_ratio":4,"cache_ratio":0,"create_cache_ratio":3,"enable_groups":["basic","fast"]}]
        }),
    );
}

async fn planning(limits: Limits) -> (RuntimeFixture, Team, std::fs::File) {
    let (fixture, _, server) = fixture().await;
    server.abort(); // All receipts in these tests are supplied directly.
    let rt = &fixture.runtime;
    let spec = TeamSpec {
        name: "Budget".into(),
        goal: "Plan".into(),
        agents: vec![worker("planner", &[])],
        files: vec![],
    };
    let team = rt.teams.create_with_budget(rt, spec, Some(limits)).unwrap();
    let lease = rt.teams.admin_lease(&team.id).unwrap();
    let (team, lease) = rt
        .teams
        .reserve_admin(&team.id, admin(&team.agents[0].session_id), lease)
        .unwrap();
    (fixture, team, lease)
}

#[test]
fn limits_require_positive_safe_counts_or_a_finite_positive_price() {
    assert!(Limits::default().validate().is_err());
    assert!(serde_json::from_value::<Limits>(json!({"max_request":1})).is_err());
    let mut limits = Limits {
        max_requests: Some(1),
        max_tokens: Some(9_007_199_254_740_991),
        max_usd: Some(0.001),
    };
    limits.validate().unwrap();
    for invalid in [0., -1., f64::NAN, f64::INFINITY] {
        limits.max_usd = Some(invalid);
        assert!(limits.validate().is_err());
    }
    for count in [0_u64, 9_007_199_254_740_992] {
        for key in ["max_requests", "max_tokens"] {
            let bad: Limits = serde_json::from_value(json!({(key):count})).unwrap();
            assert!(bad.validate().is_err());
        }
    }
}

#[test]
fn token_threshold_blocks_new_calls_but_still_counts_the_other_inflight_result() {
    let mut budget = TeamBudget::new(Limits {
        max_tokens: Some(1200),
        ..Default::default()
    })
    .unwrap();
    budget.admit(false, false, None).unwrap();
    budget.admit(false, false, None).unwrap();
    budget.settle(Some(&receipt()), None).unwrap();
    assert_eq!((budget.tokens, budget.in_flight), (1200, 1));
    assert!(budget.admit(false, false, None).is_err());
    budget.settle(Some(&receipt()), None).unwrap();
    assert_eq!(
        (budget.tokens, budget.requests, budget.in_flight),
        (2400, 2, 0)
    );
    assert_eq!((budget.unknown_tokens, budget.unpriced), (0, 2));
}

#[tokio::test]
async fn protocol_negotiation_uses_a_request_slot_but_keeps_project_and_team_eligible_for_chat() {
    let limits = Limits {
        max_requests: Some(2),
        max_tokens: Some(2_000),
        max_usd: Some(0.2),
    };
    let (fixture, team, _lease) = planning(limits.clone()).await;
    let rt = &fixture.runtime;
    prices(rt, 0, 1.25);
    rt.set_project_budget(None, Some(limits), crate::project_budget::Cycle::Month)
        .unwrap();
    let gate = rt
        .project_attempt_gate(rt.team_attempt_gate(&team))
        .unwrap();
    let mut rejected = receipt();
    rejected.status = aris_llm::AttemptStatus::Failed;
    rejected.http_status = Some(404);
    rejected.metered = false;
    rejected.usage.input_tokens = None;
    rejected.usage.output_tokens = None;
    gate.acquire("text", true)
        .unwrap()
        .protocol_rejected(&rejected);
    let project = rt.project_budget().unwrap();
    assert_eq!(
        (
            project.requests,
            project.in_flight,
            project.unknown_tokens,
            project.unpriced
        ),
        (1, 0, 0, 0)
    );
    assert!(project.blocked.is_none());
    let mut retry = receipt();
    retry.attempt = 2;
    retry.route = aris_llm::AttemptRoute::ProtocolRetry;
    gate.acquire("text", true).unwrap().finish(&retry);
    let actual = rt.teams.budget(&team.id).unwrap().unwrap();
    let project = rt.project_budget().unwrap();
    assert_eq!(
        (
            actual.requests,
            actual.in_flight,
            actual.tokens,
            actual.unpriced
        ),
        (2, 0, 1200, 0)
    );
    assert_eq!(
        (
            project.requests,
            project.in_flight,
            project.tokens,
            project.unpriced
        ),
        (2, 0, 1200, 0)
    );
    assert_eq!(project.usd_high, actual.usd_high);
    assert!((actual.usd_high - 0.00525).abs() < 1e-12);
    assert!(gate.acquire("text", true).is_err());
}

#[tokio::test]
async fn usd_gate_requires_a_live_official_price_and_freezes_it_until_settlement() {
    let (fixture, team, _lease) = planning(Limits {
        max_usd: Some(0.00525),
        ..Default::default()
    })
    .await;
    let rt = &fixture.runtime;
    let gate = rt.team_attempt_gate(&team).unwrap();
    let read = || rt.teams.budget(&team.id).unwrap().unwrap();
    assert!(gate.acquire("text", true).is_err());
    prices(rt, 24, 1.25);
    assert!(gate.acquire("text", true).is_err());
    prices(rt, 1, 1.25);
    assert!(gate.acquire("unknown", true).is_err());
    assert!(gate.acquire("text", false).is_err());
    assert_eq!(read().requests, 0);
    let mut permit = gate.acquire("text", true).unwrap();
    prices(rt, 0, 10.);
    permit.finish(&receipt());
    let spent = read();
    // (300 uncached + 600 * 0 read + 100 * 3 write + 200 * 4 output)
    // at $2.50/M tokens and the highest eligible group multiplier, 1.5.
    assert!((spent.usd_high - 0.00525).abs() < 1e-12);
    assert_eq!((spent.requests, spent.unpriced, spent.in_flight), (1, 0, 0));
    assert!(spent.blocked.is_some());
    assert!(gate.acquire("text", true).is_err());
}

#[tokio::test]
async fn only_an_unsent_attempt_returns_its_slot_and_missing_usage_blocks_metered_limits() {
    let (fixture, team, _lease) = planning(Limits {
        max_requests: Some(1),
        ..Default::default()
    })
    .await;
    let rt = &fixture.runtime;
    let gate = rt.team_attempt_gate(&team).unwrap();
    let mut unsent = gate.acquire("text", false).unwrap();
    assert!(gate.acquire("text", false).is_err());
    unsent.not_dispatched();
    let refunded = rt.teams.budget(&team.id).unwrap().unwrap();
    assert_eq!((refunded.requests, refunded.in_flight), (0, 0));
    assert_eq!((refunded.unknown_tokens, refunded.unpriced), (0, 0));
    assert!(refunded.blocked.is_none());
    let mut failed = receipt();
    failed.status = aris_llm::AttemptStatus::Failed;
    failed.metered = false;
    prices(rt, 0, 1.);
    gate.acquire("text", true).unwrap().finish(&failed);
    let spent = rt.teams.budget(&team.id).unwrap().unwrap();
    assert_eq!((spent.requests, spent.tokens, spent.usd_high), (1, 0, 0.));
    assert_eq!((spent.unknown_tokens, spent.unpriced), (1, 1));
    assert!(gate.acquire("text", false).is_err());

    let mut partial = receipt();
    partial.usage.output_tokens = None;
    let rate = BudgetRate::get(&rt.outer_home, "text").unwrap();
    for limits in [
        Limits {
            max_tokens: Some(5000),
            ..Default::default()
        },
        Limits {
            max_usd: Some(1.),
            ..Default::default()
        },
    ] {
        let mut budget = TeamBudget::new(limits).unwrap();
        budget.admit(true, true, None).unwrap();
        budget.settle(Some(&partial), Some(&rate)).unwrap();
        assert_eq!((budget.unknown_tokens, budget.unpriced), (1, 1));
        assert!(budget.admit(true, true, None).is_err());
    }
}

#[tokio::test]
async fn restart_conserves_reservations_and_late_receipts_cannot_debit_a_new_period() {
    let limits = Limits {
        max_tokens: Some(5000),
        ..Default::default()
    };
    let (fixture, team, lease) = planning(limits.clone()).await;
    let rt = &fixture.runtime;
    let id = &team.id;
    let old = rt.team_attempt_gate(&team).unwrap();
    let mut late = old.acquire("text", false).unwrap();
    let stale = rt.teams.budget(id).unwrap().unwrap();
    drop(lease);
    let reopened = TeamStore::open(rt.teams.root.clone(), rt.workspace_root.clone()).unwrap();
    let stopped = reopened.get(id).unwrap();
    assert!(before_run(&stopped).is_err());
    let spent = stopped.usage_budget.unwrap();
    assert_eq!((spent.requests, spent.in_flight), (1, 0));
    assert_eq!((spent.unknown_tokens, spent.unpriced), (1, 1));
    assert_eq!(
        reopened.get(id).unwrap().usage_budget.unwrap().revision,
        spent.revision
    );
    assert!(reopened
        .set_budget(id, Some(&stale.revision), None)
        .is_err());
    let off = reopened
        .set_budget(id, Some(&spent.revision), None)
        .unwrap();
    assert!(rt.team_attempt_gate(&off).is_none());
    assert!(reopened.budget(id).unwrap().is_none());
    reopened.set_budget(id, None, Some(limits)).unwrap();
    let (fresh, _lease) = reopened
        .reserve_admin(
            id,
            admin(&team.agents[0].session_id),
            reopened.admin_lease(id).unwrap(),
        )
        .unwrap();
    let gate = rt.team_attempt_gate(&fresh).unwrap();
    assert!(old.acquire("text", false).is_err());
    let mut active = gate.acquire("text", false).unwrap();
    late.finish(&receipt());
    let current = reopened.budget(id).unwrap().unwrap();
    assert_eq!((current.requests, current.in_flight), (1, 1));
    assert_eq!((current.tokens, current.unknown_tokens), (0, 0));
    active.finish(&receipt());
    let settled = reopened.budget(id).unwrap().unwrap();
    assert_eq!(
        (settled.requests, settled.in_flight, settled.tokens),
        (1, 0, 1200)
    );
}
