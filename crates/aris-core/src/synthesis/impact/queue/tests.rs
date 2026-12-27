use super::*;
use crate::tests::RuntimeFixture;

fn row(team: &str, status: &str) -> Item {
    Item {
        after_teams: vec![],
        memories: Vec::new(),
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
        reviews: vec![],
        accounting: Default::default(),
        inbox: false,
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
fn inbox_requests_reject_guessed_inputs_and_aliased_team_ids() {
    use serde_json::json;
    let id = uuid::Uuid::new_v4();
    let single = json!({"team_id":id,"revision":"b".repeat(64)});
    let mut payload = json!({"revisions":[single],"concurrency":1});
    let start: InboxRequest = serde_json::from_value(payload.clone()).unwrap();
    validate_selection(&start.revisions).unwrap();
    payload["revisions"][0]["memories"] = json!([{"id":"untrusted"}]);
    assert!(serde_json::from_value::<InboxRequest>(payload).is_err());
    let mut alias = start.revisions.clone();
    alias.push(estimate::Revision {
        team_id: id.simple().to_string(),
        revision: "b".repeat(64),
    });
    assert!(validate_selection(&alias).is_err());
    assert!(validate_selection(&[]).is_err());
}

#[tokio::test]
async fn previous_single_note_queues_remain_readable_without_inbox_fields() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut old = serde_json::to_value(queue(rt)).unwrap();
    old.as_object_mut().unwrap().remove("inbox");
    assert!(old["items"][0].get("memories").is_none());
    let restored: Queue = serde_json::from_value(old).unwrap();
    assert!(!restored.inbox);
    assert!(restored.items.iter().all(|i| i.memories.is_empty()));
    assert!(matches!(
        restored.ticket(&restored.items[0]).source,
        inbox::Source::Note { id: "note", .. }
    ));
}

#[test]
fn queue_budget_uses_the_full_upper_price_and_preserves_free_rates() {
    for high in [
        0.001000004,
        0.30000000000000004,
        1.0,
        0.00000000017,
        3.4456789,
    ] {
        let displayed = estimate::upper_usd(high);
        let pasted: f64 = displayed.trim_start_matches('$').parse().unwrap();
        assert!(
            check_budget(Some(high), Some(pasted)).is_ok(),
            "{displayed}"
        );
    }
    let failure = check_budget(Some(0.001000004), Some(0.001)).unwrap_err();
    assert!(failure.to_string().contains("$0.00100001"));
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
async fn a_replaced_batch_still_delivers_the_original_result_to_its_waiter() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let ledger = Ledger::new(rt);
    let lease = ledger.acquire().unwrap();
    let mut first = queue(rt);
    first.id = uuid::Uuid::new_v4().to_string();
    first.status = "partial".into();
    first.items[1].status = "failed".into();
    first.items[2].status = "skipped".into();
    ledger.transaction().unwrap().begin(&mut first).unwrap();
    let mut second = queue(rt);
    second.id = uuid::Uuid::new_v4().to_string();
    ledger.transaction().unwrap().begin(&mut second).unwrap();
    // The launching CLI may not run another poll until after replacement.
    let saved = wait(rt, &first.id).await.unwrap();
    assert_eq!(
        serde_json::to_value(&saved).unwrap(),
        serde_json::to_value(&first).unwrap()
    );
    assert!(stop(rt, &first.id).is_err());
    assert!(preview_resume(rt.clone(), first.id.clone()).await.is_err());
    assert!(status_for(rt, "../current").is_err());
    assert!(status_for(rt, &uuid::Uuid::new_v4().to_string())
        .unwrap()
        .is_none());
    assert_eq!(
        status_for(rt, &second.id).unwrap().unwrap().status,
        "running"
    );
    let path = rt
        .workspace_outer
        .join("refresh-queue")
        .join(format!("receipt-{}.json", first.id));
    for field in ["id", "workspace", "status"] {
        let mut invalid = serde_json::to_value(&first).unwrap();
        invalid[field] = serde_json::json!("running");
        std::fs::write(&path, serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert!(status_for(rt, &first.id).unwrap().is_none(), "{field}");
    }
    drop(lease);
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
async fn waiting_consumers_never_claim_publisher_files_or_run_after_failure() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let ledger = Ledger::new(rt);
    let lease = ledger.acquire().unwrap();
    let mut q = queue(rt);
    q.items = ["consumer", "editor", "source", "other"]
        .map(|id| row(id, "pending"))
        .to_vec();
    q.items[0].after_teams.push("editor".into());
    q.items[1].after_teams.push("source".into());
    q.items[2].after_teams.push("consumer".into());
    assert!(SourceOrder::new(&q.items).is_err());
    q.items[2].after_teams.clear();
    let mut driver = Driver {
        rt: rt.clone(),
        ledger,
        _lease: lease,
        sources: SourceOrder::new(&q.items).unwrap(),
        queue: q,
        files: vec![vec!["shared".into()], vec![], vec!["shared".into()], vec![]],
    };
    assert_eq!(driver.next(), Some(2));
    driver.queue.items[2].status = "running".into();
    assert_eq!(driver.next(), Some(3));
    driver.completed(2, "waiting_input".into());
    driver.sources.skip_blocked(&mut driver.queue.items);
    assert_eq!(driver.queue.items[0].status, "skipped");
    assert_eq!(driver.queue.items[1].status, "skipped");
    assert_eq!(driver.next(), Some(3));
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
        sources: SourceOrder::new(&q.items).unwrap(),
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

#[tokio::test]
async fn exhausted_team_is_skipped_at_dispatch_and_blocked_on_resume_without_requoting() {
    use crate::harness::budget::Limits;
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let note = rt
        .project_memory
        .save("计费口径", "按月结算", None)
        .unwrap();
    let spec = serde_json::from_value(serde_json::json!({
        "name":"运营", "goal":"复核计费", "agents":[{"name":"分析员","profile_id":"gpt"}]
    }))
    .unwrap();
    let team = rt
        .teams
        .create_with_budget(
            rt,
            spec,
            Some(Limits {
                max_usd: Some(2.5),
                ..Default::default()
            }),
        )
        .unwrap();
    let mut q = queue(rt);
    q.memory_id = note.id;
    q.latest_updated_at = memory::timestamp(note.updated_at);
    let mut prior = row("retained", "completed");
    prior.selected = false;
    q.items = vec![row(&team.id, "pending"), prior];
    let ledger = Ledger::new(rt);
    let owner = ledger.acquire().unwrap();
    let mut driver = Driver::new(rt.clone(), ledger, owner, q).unwrap();
    driver
        .ledger
        .transaction()
        .unwrap()
        .begin(&mut driver.queue)
        .unwrap();

    // Another task consumed the last units while this team was queued.
    // Recompute from counters even if a cached display reason is absent.
    let spent = rt
        .teams
        .mutate(&team.id, |t| {
            let budget = t.usage_budget.as_mut().unwrap();
            budget.requests = 1;
            budget.usd_high = 2.5;
            Ok(())
        })
        .unwrap();
    let lane = super::super::Lane {
        agent_id: spent.agents[0].id.clone(),
        session_id: spent.agents[0].session_id.clone(),
        run_id: None,
        published_turn: None,
        status: "affected".into(),
        depends_on: vec![],
        files: vec![],
        reasons: vec![],
    };
    let check = |team| super::super::blocked(rt, team, std::slice::from_ref(&lane)).unwrap();
    let reason = check(&spent).unwrap();
    assert!(reason.contains("任务预算"));
    assert!(matches!(driver.step().unwrap(), Step::Skipped));
    let item = &driver.queue.items[0];
    assert_eq!(item.status, "skipped");
    assert!(item.message.contains("任务预算"));
    assert!(!item.message.contains("凭据"));
    let error = inspect(rt, &driver.queue, item).unwrap_err();
    assert_eq!(error.to_string(), reason);
    assert!(matches!(driver.step().unwrap(), Step::Finished));
    let id = driver.queue.id.clone();
    let plan = preview_resume(rt.clone(), id.clone()).await.unwrap();
    assert_eq!(plan.items[0].mode, "blocked");
    assert_eq!(plan.items[0].message, reason);
    assert!(plan.items[0].revision.is_none());
    assert!(plan.items[0].remaining.is_empty());
    assert_eq!(plan.items[1].mode, "completed");
    let current = rt.teams.budget(&team.id).unwrap().unwrap();
    assert_eq!((current.requests, current.in_flight), (1, 0));

    rt.teams
        .mutate(&team.id, |t| {
            t.status = "waiting_input".into();
            Ok(())
        })
        .unwrap();
    let waiting = preview_resume(rt.clone(), id).await.unwrap();
    assert_eq!(waiting.items[0].mode, "waiting_input");
    rt.teams
        .mutate(&team.id, |t| {
            t.status = "idle".into();
            Ok(())
        })
        .unwrap();

    let raised = rt
        .teams
        .set_budget(
            &team.id,
            Some(&current.revision),
            Some(Limits {
                max_usd: Some(5.),
                ..Default::default()
            }),
        )
        .unwrap();
    assert!(check(&raised).is_none());
    assert_eq!(raised.usage_budget.unwrap().usd_high, 2.5);
}
