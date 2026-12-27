use super::*;
use crate::tests::RuntimeFixture;

fn row(team: &str, status: &str) -> Item {
    Item {
        selected: true,
        origin: None,
        team_id: team.into(),
        name: team.into(),
        revision: "a".repeat(64),
        roles: 1,
        high_usd: None,
        status: status.into(),
        message: String::new(),
    }
}

fn queue(rt: &Runtime) -> Queue {
    Queue {
        resumed_from: None,
        id: "first".into(),
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
        memory_id: "note".into(),
        latest_updated_at: now(),
        created_at: now(),
        updated_at: now(),
        status: "running".into(),
        concurrency: 2,
        budget_usd: None,
        high_usd: None,
        items: vec![
            row("a", "completed"),
            row("b", "running"),
            row("c", "pending"),
        ],
    }
}

#[test]
fn queue_budget_uses_the_full_upper_price_and_preserves_free_rates() {
    let mut totals = estimate::Totals {
        roles: 2,
        priced_roles: 1,
        high_usd: Some(0.),
        ..Default::default()
    };
    assert!(check_budget(complete_high(&totals), None).is_ok());
    assert!(check_budget(complete_high(&totals), Some(9.)).is_err());
    totals.priced_roles += 1;
    assert_eq!(complete_high(&totals), Some(0.));
    assert!(check_budget(complete_high(&totals), Some(0.000001)).is_ok());
    totals.high_usd = Some(0.1 + 0.2);
    assert!(check_budget(complete_high(&totals), Some(0.3)).is_ok());
    assert!(check_budget(complete_high(&totals), Some(0.29999999)).is_err());
    totals.high_usd = Some(f64::INFINITY);
    assert!(check_budget(complete_high(&totals), Some(1.)).is_err());
}

#[test]
fn queue_validation_rejects_ambiguous_or_invalid_selections() {
    let request = Request {
        memory_id: "note".into(),
        latest_updated_at: now(),
        revisions: vec![estimate::Revision {
            team_id: uuid::Uuid::new_v4().to_string(),
            revision: "e".repeat(64),
        }],
        concurrency: 4,
        budget_usd: None,
    };
    assert!(request.validate().is_ok());
    for amount in [-1., 0., f64::NAN, f64::INFINITY] {
        assert!(Request {
            budget_usd: Some(amount),
            ..request.clone()
        }
        .validate()
        .is_err());
    }
    for count in [0, 5] {
        assert!(Request {
            concurrency: count,
            ..request.clone()
        }
        .validate()
        .is_err());
    }
    let mut invalid = request;
    invalid.revisions.push(invalid.revisions[0].clone());
    assert!(invalid.validate().is_err());
    invalid.revisions.clear();
    assert!(invalid.validate().is_err());
}

#[tokio::test]
async fn queue_status_uses_a_live_lease_and_never_replays_an_interrupted_project() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    assert!(status(rt).unwrap().is_none());
    let ledger = Ledger::new(rt);
    let owner = ledger.acquire().unwrap();
    let mut q = queue(rt);
    ledger.transaction().unwrap().write(&mut q).unwrap();
    assert_eq!(status(rt).unwrap().unwrap().status, "running");
    assert!(stop(rt, "stale-id").is_err());
    assert!(ledger.acquire().is_err());
    drop(owner);
    let finished = wait(rt, &q.id).await.unwrap();
    assert_eq!(finished.status, "interrupted");
    assert_eq!(finished.items[0].status, "completed");
    assert_eq!(finished.items[1].status, "interrupted");
    assert_eq!(finished.items[2].status, "interrupted");
    assert!(rt.teams.list().unwrap().is_empty());
    assert_eq!(status(rt).unwrap().unwrap().updated_at, finished.updated_at);
    // Folder copies cannot expose the first project's names or stop its jobs.
    q.workspace = "different-project".into();
    ledger.transaction().unwrap().write(&mut q).unwrap();
    assert!(status(rt).unwrap().is_none());
    assert!(stop(rt, "first").is_err());
}

#[tokio::test]
async fn queue_intersecting_files_keep_order_without_blocking_unrelated_work() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let ledger = Ledger::new(rt);
    let lease = ledger.acquire().unwrap();
    let mut q = queue(rt);
    q.items = vec![
        row("a", "running"),
        row("b", "pending"),
        row("c", "pending"),
        row("d", "pending"),
    ];
    let mut driver = Driver {
        rt: rt.clone(),
        ledger,
        _lease: lease,
        queue: q,
        files: vec![
            vec!["a".into()],
            vec!["a".into(), "b".into()],
            vec!["b".into()],
            vec!["c".into()],
        ],
    };
    assert_eq!(driver.next(), Some(3));
    driver.queue.items[3].status = "running".into();
    assert_eq!(driver.next(), None);
    driver.completed(0, "waiting_input".into());
    assert_eq!(driver.next(), Some(1));
    driver.queue.items[1].status = "running".into();
    driver.completed(3, "completed".into());
    assert_eq!(driver.next(), None);
    driver.completed(1, "failed".into());
    assert_eq!(driver.next(), Some(2));
    driver.queue.stop_pending();
    assert_eq!(driver.next(), None);
    driver.queue.finish();
    assert_eq!(driver.queue.status, "stopped");
    assert_eq!(driver.queue.items[0].status, "waiting_input");
    assert_eq!(driver.queue.items[2].status, "cancelled");
}
