use super::*;
use crate::{synthesis::impact::estimate::store_fixture_prices, tests::RuntimeFixture};
use aris_llm::{AttemptGate, AttemptPermit, AttemptReceipt};
use serde_json::json;
use std::{
    fs,
    sync::{Arc, Barrier, OnceLock},
};

fn setup() -> RuntimeFixture {
    RuntimeFixture::new(Default::default(), false)
}

fn cap(requests: u64) -> Limits {
    Limits {
        max_requests: Some(requests),
        ..Default::default()
    }
}

#[test]
fn another_process_cannot_reclaim_a_live_slot_and_its_unfinished_call_is_detected_on_exit() {
    const FIXTURE: &str = "ARIS_INTERNAL_BUDGET_FIXTURE_ID";
    if let Ok(id) = std::env::var(FIXTURE) {
        let id = uuid::Uuid::parse_str(&id).unwrap();
        let root = std::env::temp_dir().join(format!("aris-personalization-{id}"));
        let mut config = crate::AppConfig::builtin_default();
        config.paths.outer_home = root.join("outer").display().to_string();
        let rt = Runtime::open_for_inspection(config, root.join("workspace")).unwrap();
        let gate = rt.project_attempt_gate(None).unwrap();
        let pending = gate.acquire("child", false).unwrap();
        let live = rt.project_budget().unwrap();
        assert_eq!(
            (live.requests, live.in_flight, live.unknown_tokens),
            (2, 2, 0)
        );
        assert!(gate.acquire("child", false).is_err());
        // Model a lost process with no opportunity to run the permit's Drop.
        std::mem::forget(pending);
        return;
    }
    let f = setup();
    let rt = &f.runtime;
    let id = rt
        .outer_home
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .strip_prefix("aris-personalization-")
        .unwrap();
    rt.set_project_budget(None, Some(cap(2)), Cycle::Manual)
        .unwrap();
    let gate = rt.project_attempt_gate(None).unwrap();
    let mut live = gate.acquire("parent", false).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{}::another_process_cannot_reclaim_a_live_slot_and_its_unfinished_call_is_detected_on_exit", module_path!().split_once("::").unwrap().1)])
        .env(FIXTURE, id)
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let after = rt.project_budget().unwrap();
    assert_eq!(
        (after.requests, after.in_flight, after.unknown_tokens),
        (2, 1, 1)
    );
    assert!(gate.acquire("parent", false).is_err());
    live.finish(&receipt());
    let done = rt.project_budget().unwrap();
    assert_eq!(
        (
            done.requests,
            done.in_flight,
            done.unknown_tokens,
            done.tokens
        ),
        (2, 0, 1, 1200)
    );
}

fn receipt() -> AttemptReceipt {
    serde_json::from_value(json!({
        "usage":{"protocol":"responses","model":"aliased","requested_model":"text",
            "input_tokens":1000,"output_tokens":200,"cache_read_tokens":600,"cache_write_tokens":100},
        "elapsed_ms":2,"status":"success","route":"primary","attempt":1,
        "http_status":200,"metered":true,"kei_gateway":true
    })).unwrap()
}

fn prices(rt: &Runtime, age: i64, ratio: f64) {
    store_fixture_prices(
        &rt.outer_home,
        Utc::now() - TimeDelta::hours(age),
        json!({
            "success":true,"group_ratio":{"fast":1.5,"basic":0.5},"data":[
                {"model_name":"text","quota_type":0,"model_ratio":ratio,
                 "completion_ratio":4,"cache_ratio":0,"create_cache_ratio":3,"enable_groups":["basic","fast"]},
                {"model_name":"fixed","quota_type":1,"model_price":0.1,"enable_groups":["fast"]}
            ]
        }),
    );
}

#[test]
fn two_hosts_share_atomic_admission_while_neighbouring_projects_are_independent() {
    let f = setup();
    let rt = &f.runtime;
    let reopened =
        Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let sibling = rt.workspace_root.join("other");
    fs::create_dir(&sibling).unwrap();
    let other = Runtime::open_for_inspection(rt.config.clone(), sibling).unwrap();
    let gates = [
        rt.project_attempt_gate(None).unwrap(),
        reopened.project_attempt_gate(None).unwrap(),
    ];
    gates[0].acquire("text", true).unwrap().finish(&receipt());
    assert!(rt.project_budget().unwrap().limits.is_none());
    assert!(!rt.project_memory.home().join("budget").exists());
    let initial = rt
        .set_project_budget(None, Some(cap(4)), Cycle::Month)
        .unwrap();
    let barrier = Arc::new(Barrier::new(12));
    let joins = (0..12)
        .map(|n| {
            let start = barrier.clone();
            let gate = gates[n % 2].clone();
            std::thread::spawn(move || {
                start.wait();
                gate.acquire("text", true).ok()
            })
        })
        .collect::<Vec<_>>();
    let mut permits = joins
        .into_iter()
        .filter_map(|j| j.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(permits.len(), 4);
    let active = reopened.project_budget().unwrap();
    assert_eq!((active.requests, active.in_flight), (4, 4));
    assert!(active.ensure_available().is_err());
    assert_eq!(active.revision, initial.revision);
    assert!(other.project_budget().unwrap().limits.is_none());
    assert!(rt
        .set_project_budget(active.revision.as_deref(), None, Cycle::Month)
        .is_err());
    permits.pop().unwrap().not_dispatched();
    for mut ticket in permits {
        ticket.finish(&receipt());
        ticket.finish(&receipt());
    }
    let settled = reopened.project_budget().unwrap();
    assert_eq!(
        (settled.requests, settled.in_flight, settled.tokens),
        (3, 0, 3600)
    );
    assert_eq!(settled.unpriced, 3);
    assert!(settled.ensure_available().is_ok());
    let changed = reopened
        .set_project_budget(initial.revision.as_deref(), Some(cap(3)), Cycle::Manual)
        .unwrap();
    assert_eq!(changed.requests, 3);
    assert_eq!(changed.started_at, initial.started_at);
    assert!(changed.resets_at.is_none());
    assert!(rt
        .set_project_budget(initial.revision.as_deref(), None, Cycle::Day)
        .is_err());
    assert!(gates[0].acquire("text", true).is_err());
    let stopped = rt
        .set_project_budget(changed.revision.as_deref(), None, Cycle::Manual)
        .unwrap();
    assert!(stopped.limits.is_none());
    assert!(rt
        .set_project_budget(None, Some(cap(1)), Cycle::Month)
        .is_err());
    let fresh = rt
        .set_project_budget(stopped.revision.as_deref(), Some(cap(1)), Cycle::Day)
        .unwrap();
    assert_eq!(fresh.requests, 0);
    assert!(fresh.resets_at.is_some());
}

#[test]
fn budget_holds_are_replaced_by_receipts_and_the_rate_is_frozen_before_sending() {
    let f = setup();
    let rt = &f.runtime;
    let limits = Limits {
        max_tokens: Some(15_000),
        max_usd: Some(0.10),
        ..Default::default()
    };
    rt.set_project_budget(None, Some(limits), Cycle::Month)
        .unwrap();
    let gate = rt.project_attempt_gate(None).unwrap();
    assert!(gate.acquire("text", true).is_err());
    prices(rt, 24, 1.25);
    assert!(gate.acquire("text", true).is_err());
    prices(rt, 0, 1.25);
    assert!(gate.acquire("text", false).is_err());
    assert!(gate.acquire("missing", true).is_err());
    assert!(gate.acquire("fixed", true).is_err());
    assert_eq!(rt.project_budget().unwrap().requests, 0);
    let mut first = gate.acquire("text", true).unwrap();
    let held = rt.project_budget().unwrap();
    assert_eq!(held.reserved_tokens, 12_000);
    assert!((held.reserved_usd - 0.0675).abs() < 1e-9);
    let mut second = gate.acquire("text", true).unwrap();
    let all = rt.project_budget().unwrap();
    assert_eq!(all.reserved_tokens, 15_000);
    assert!((all.reserved_usd - 0.1).abs() < 1e-9);
    assert!(gate.acquire("text", true).is_err());
    second.not_dispatched();
    prices(rt, 0, 20.);
    first.finish(&receipt());
    let final_status = rt.project_budget().unwrap();
    assert_eq!(
        (
            final_status.requests,
            final_status.tokens,
            final_status.in_flight
        ),
        (1, 1200, 0)
    );
    assert!((final_status.usd_high - 0.00525).abs() < 1e-12);
    assert_eq!(final_status.reserved_usd, 0.);
    assert!(final_status.ensure_available().is_ok());
    let mut failed = receipt();
    failed.metered = false;
    gate.acquire("text", true).unwrap().finish(&failed);
    let bad = rt.project_budget().unwrap();
    assert_eq!((bad.requests, bad.unpriced, bad.unknown_tokens), (2, 1, 1));
    assert!(bad.ensure_available().is_err());
}

struct Reject;
impl AttemptGate for Reject {
    fn acquire(&self, _: &str, _: bool) -> Result<Box<dyn AttemptPermit>, String> {
        Err("team stopped".into())
    }
}

#[test]
fn child_rejection_releases_the_project_slot_and_an_abandoned_call_is_never_free() {
    let f = setup();
    let rt = &f.runtime;
    rt.set_project_budget(None, Some(cap(1)), Cycle::Day)
        .unwrap();
    let notice = Arc::new(OnceLock::new());
    let gate = rt
        .project_attempt_gate_with_notice(Some(Arc::new(Reject)), Some(notice.clone()))
        .unwrap();
    assert_eq!(
        gate.acquire("never-store-model", true).err().unwrap(),
        "team stopped"
    );
    assert!(notice.get().is_none());
    assert_eq!(rt.project_budget().unwrap().requests, 0);
    drop(
        rt.project_attempt_gate(None)
            .unwrap()
            .acquire("never-store-model", true)
            .unwrap(),
    );
    let after = rt.project_budget().unwrap();
    assert_eq!(
        (
            after.in_flight,
            after.requests,
            after.unknown_tokens,
            after.unpriced
        ),
        (0, 1, 1, 1)
    );
    assert!(gate.acquire("x", true).is_err());
    assert!(notice.get().unwrap().contains("项目请求数"));
    let file = rt.project_memory.home().join("budget/period.json");
    let data = fs::read_to_string(&file).unwrap();
    assert!(!data.contains("never-store-model"));
    // A damaged counter file must not silently disable the project limits.
    fs::write(file, b"broken").unwrap();
    assert!(rt.project_budget().is_err());
    assert!(rt
        .project_attempt_gate(None)
        .unwrap()
        .acquire("x", true)
        .is_err());
}

#[test]
fn new_utc_period_ignores_old_permits_and_manual_counters_survive_calendar_changes() {
    let f = setup();
    let rt = &f.runtime;
    let gate = rt.project_attempt_gate(None).unwrap();
    let status = rt
        .set_project_budget(None, Some(cap(1)), Cycle::Month)
        .unwrap();
    let mut pending = gate.acquire("x", true).unwrap();
    let file = rt.project_memory.home().join("budget/period.json");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    value["current"]["started_at"] = json!("2024-01-01T00:00:00Z");
    value["current"]["resets_at"] = json!("2024-02-01T00:00:00Z");
    fs::write(&file, serde_json::to_vec(&value).unwrap()).unwrap();
    let next = rt.project_budget().unwrap();
    assert_eq!(next.requests, 0);
    assert_eq!(next.started_at, Some(Cycle::Month.period(Utc::now()).0));
    let mut new = gate.acquire("x", true).unwrap();
    pending.finish(&receipt());
    assert_eq!(rt.project_budget().unwrap().in_flight, 1);
    new.finish(&receipt());
    let manual = rt
        .set_project_budget(status.revision.as_deref(), Some(cap(5)), Cycle::Manual)
        .unwrap();
    assert!(manual.resets_at.is_none());
    assert_eq!(manual.requests, 1);
    let leap = "2024-02-29T21:00:00Z".parse().unwrap();
    let march = "2024-03-01T00:00:00Z".parse().unwrap();
    assert_eq!(Cycle::Day.period(leap).1, Some(march));
    assert_eq!(Cycle::Month.period(leap).1, Some(march));
    assert_eq!(Cycle::Manual.period(leap).1, None);
}

#[test]
fn effective_view_uses_the_tighter_dimension_without_borrowing_other_teams_active_count() {
    let mut team = TeamBudget {
        revision: "team".into(),
        started_at: "start".into(),
        limits: Limits {
            max_requests: Some(5),
            max_tokens: Some(100),
            max_usd: Some(8.),
        },
        requests: 3,
        in_flight: 1,
        tokens: 5,
        unknown_tokens: 0,
        usd_high: 5.,
        unpriced: 0,
        blocked: None,
    };
    let mut project = ProjectBudget {
        revision: Some("proj".into()),
        limits: Some(Limits {
            max_requests: Some(20),
            max_tokens: Some(1000),
            max_usd: Some(10.),
        }),
        requests: 5,
        in_flight: 4,
        tokens: 950,
        reserved_tokens: 20,
        usd_high: 7.,
        reserved_usd: 1.,
        ..Default::default()
    };
    let view = project.effective(Some(&team)).unwrap();
    let fit = view.remaining(3);
    assert_eq!(
        (fit.requests, fit.tokens, fit.usd),
        (Some(2), Some(30), Some(2.))
    );
    assert_eq!((view.in_flight, team.tokens), (1, 5));
    assert_eq!(project.effective(None).unwrap().in_flight, 0);
    project.blocked = Some("project".into());
    assert!(project.effective(Some(&team)).unwrap().blocked.is_some());
    team.blocked = Some("team".into());
    assert_eq!(
        project.effective(Some(&team)).unwrap().blocked.as_deref(),
        Some("team")
    );
}
