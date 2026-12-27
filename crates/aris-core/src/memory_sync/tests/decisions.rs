use super::*;
use DecisionStatus::*;

fn request(
    pointer: &CheckRequest,
    expected_sequence: u64,
    status: DecisionStatus,
    note: &str,
) -> DecisionRequest {
    DecisionRequest {
        pointer: pointer.clone(),
        expected_sequence,
        status,
        note: Some(note.into()),
    }
}

#[test]
fn disposition_is_local_and_per_suggestion_without_changing_content_or_budget() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    let chat = rt.sessions.create().read().id.clone();
    reply(rt, &chat, "other", "上月数据。", search(&a));
    let b = revise(rt, &a, "按到账日确认");
    let pointers = settle_checks(rt, &b, &["A2", "A1"]);
    let info = snapshot(rt).unwrap();
    let versions = rt.project_memory.history(None).unwrap();
    let item = &pointers[0];
    let apply =
        |n, status, note| decide_review(rt, request(item, n, status, note), DecisionVia::Panel);
    assert!(apply(0, Reopened, "").is_err());
    assert!(apply(0, Deferred, "api_key = private-value").is_err());
    assert!(apply(0, Deferred, "隐藏\u{1b}[0m").is_err());
    assert!(decision_history(rt, None).unwrap().is_empty());
    let first = apply(0, Deferred, "  私人备注，等待补齐周报。  ").unwrap();
    assert_eq!(first.events[0].sequence, 1);
    assert_eq!(
        first.events[0].note.as_deref(),
        Some("私人备注，等待补齐周报。")
    );
    assert_eq!(first.events[0].via, DecisionVia::Panel);
    assert_eq!(first.check.id, "A2");
    assert_eq!(first.model, "memory-model");
    assert_eq!(first.returned_model.as_deref(), Some("alias"));
    assert!(apply(0, Completed, "旧窗口").is_err());
    assert!(apply(1, Deferred, "私人备注，等待补齐周报。").is_err());
    assert!(apply(1, Deferred, "").is_err());
    let long = "月度汇总\n".repeat(4000);
    let log = apply(1, Deferred, &long).unwrap();
    assert_eq!(log.events[1].note.as_deref(), Some(long.trim()));
    let other = decide_review(
        rt,
        request(&pointers[1], 0, Dismissed, "备注"),
        DecisionVia::Cli,
    )
    .unwrap();
    assert_eq!(other.events[0].via, DecisionVia::Cli);
    assert_eq!(other.events[0].sequence, 1);
    assert_eq!(apply(2, Accepted, "").unwrap().events[2].note, None);
    assert_eq!(apply(3, Completed, "已手动订正").unwrap().events.len(), 4);
    let latest = apply(4, Reopened, "仍有疑问").unwrap();
    assert_eq!(latest.events[0], first.events[0]);
    assert_eq!(latest.events[4].sequence, 5);
    let again = snapshot(rt).unwrap();
    let review = again.notes[0].result.as_ref().unwrap();
    assert_eq!(review.decisions, [latest.clone(), other]);
    assert_eq!(review.report, info.notes[0].result.as_ref().unwrap().report);
    assert_eq!(again.revision, info.revision);
    assert_eq!(again.spent_usd, info.spent_usd);
    assert_eq!(rt.project_memory.list().unwrap(), [b.clone()]);
    assert_eq!(
        serde_json::to_value(rt.project_memory.history(None).unwrap()).unwrap(),
        serde_json::to_value(&versions).unwrap()
    );
    assert!(
        !serde_json::to_string(&resolve_check(rt, item.clone()).unwrap())
            .unwrap()
            .contains("私人备注")
    );
    assert!(worker::plan(rt).unwrap().is_none());
    let next = revise(rt, &b, "按回款日");
    assert!(apply(5, Completed, "").is_err());
    let updates = crate::synthesis::impact::memory_updates(rt).unwrap();
    let evidence::Evidence::Ready(packet) = evidence::collect(rt, &updates, &next.id, 3).unwrap()
    else {
        panic!()
    };
    assert!(!packet.body.to_string().contains("私人备注"));
    assert!(!packet.body.to_string().contains("已手动订正"));
    assert!(decisions_for_versions(rt, &versions).unwrap().is_empty());
    let new = settle_checks(rt, &next, &["A2"]).pop().unwrap();
    assert!(snapshot(rt).unwrap().notes[0]
        .result
        .as_ref()
        .unwrap()
        .decisions
        .is_empty());
    let newer = decide_review(rt, request(&new, 0, Accepted, "新版"), DecisionVia::Panel).unwrap();
    let history = decision_history(rt, Some(&b.id)).unwrap();
    assert_eq!(history.len(), 3);
    assert!(history.contains(&latest));
    assert!(history.contains(&newer));
    let restored = rt
        .project_memory
        .rollback(
            &b.id,
            2,
            &next.updated_at.to_rfc3339(),
            Actor::user("panel"),
        )
        .unwrap();
    assert_eq!(restored.content, b.content);
    assert!(snapshot(rt).unwrap().notes[0].result.is_none());
    assert_eq!(decision_history(rt, None).unwrap(), history);
    assert!(apply(5, Completed, "").is_err());
}

#[test]
fn competing_windows_cannot_overwrite_a_decision_and_stale_tokens_are_rejected() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    let b = revise(rt, &a, "按到账日");
    let pointer = settle_checks(rt, &b, &["A1"]).pop().unwrap();
    let rt2 = Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let execute =
        |host: &Runtime, status, via| decide_review(host, request(&pointer, 0, status, ""), via);
    let results = std::thread::scope(|scope| {
        let one = scope.spawn(|| execute(rt, Accepted, DecisionVia::Panel));
        let two = scope.spawn(|| execute(&rt2, Deferred, DecisionVia::Cli));
        [one.join().unwrap(), two.join().unwrap()]
    });
    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    let first = decision_history(rt2.as_ref(), Some(&a.id)).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].events.len(), 1);
    let before = fs::read(rt.project_memory.home().join(FILE)).unwrap();
    for forged in [
        CheckRequest {
            version: 3,
            ..pointer.clone()
        },
        CheckRequest {
            check_id: "D1".into(),
            ..pointer.clone()
        },
        CheckRequest {
            id: "other".into(),
            ..pointer.clone()
        },
        CheckRequest {
            updated_at: a.updated_at,
            ..pointer.clone()
        },
        CheckRequest {
            reviewed_at: pointer.reviewed_at + chrono::Duration::nanoseconds(1),
            ..pointer.clone()
        },
    ] {
        assert!(decide_review(rt, request(&forged, 1, Completed, ""), DecisionVia::Cli).is_err());
    }
    assert_eq!(
        fs::read(rt.project_memory.home().join(FILE)).unwrap(),
        before
    );
    let done = decide_review(
        &rt2,
        request(&pointer, 1, Completed, "已自行更新"),
        DecisionVia::Cli,
    )
    .unwrap();
    assert_eq!(done.events[0], first[0].events[0]);
    assert_eq!(done.events.len(), 2);
    assert_eq!(decision_history(rt, None).unwrap(), [done]);
}

#[test]
fn failed_delete_keeps_decisions_and_an_interrupted_cleanup_runs_before_restore() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let memory = &rt.project_memory;
    let a = watched(rt);
    let b = revise(rt, &a, "按到账日");
    let pointer = settle_checks(rt, &b, &["A1"]).pop().unwrap();
    let req = request(&pointer, 0, Accepted, "需保留的备注");
    let decision = decide_review(rt, req, DecisionVia::Cli).unwrap();
    let ledger = memory.home().join(FILE);
    let before = fs::read(&ledger).unwrap();
    let versions = fs::read_dir(memory.home().join("versions"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let bytes = fs::read(&versions).unwrap();
    let delete = || memory.delete(&a.id, &b.updated_at.to_rfc3339());
    // The append refuses a truncated version log. Nothing was committed.
    fs::write(&versions, []).unwrap();
    assert!(delete().is_err());
    assert_eq!(fs::read(&ledger).unwrap(), before);
    fs::write(&versions, bytes).unwrap();
    assert_eq!(decision_history(rt, None).unwrap(), [decision]);

    delete().unwrap();
    let stamp = memory.history(Some(&a.id)).unwrap()[0].entry.updated_at;
    // Recreate the on-disk state immediately after publishing the tombstone,
    // before the optional review ledger can be rewritten.
    let file = memory.home().join("notes.json");
    let mut index: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    index["pending_review_removal"] = serde_json::json!(a.id);
    fs::write(&file, serde_json::to_vec(&index).unwrap()).unwrap();
    fs::write(&ledger, before).unwrap();
    assert!(snapshot(rt).unwrap().notes.is_empty());
    assert!(worker::plan(rt).unwrap().is_none());
    memory
        .rollback(&a.id, 2, &stamp.to_rfc3339(), Actor::user("panel"))
        .unwrap();
    assert!(!snapshot(rt).unwrap().notes[0].enabled);
    assert!(decision_history(rt, None).unwrap().is_empty());
    assert!(!fs::read_to_string(file)
        .unwrap()
        .contains("pending_review_removal"));
    assert!(!fs::read_to_string(ledger).unwrap().contains("需保留的备注"));
}

#[test]
fn withdrawal_deletion_and_project_boundaries_apply_to_past_decisions() {
    for remove in [false, true] {
        let f = RuntimeFixture::new(Default::default(), true);
        let rt = &f.runtime;
        let a = watched(rt);
        let b = revise(rt, &a, "按入库日");
        let pointer = settle_checks(rt, &b, &["A1"]).pop().unwrap();
        let req = request(&pointer, 0, Deferred, "只在本项目保存的说明");
        let other = RuntimeFixture::new(Default::default(), true);
        assert!(decide_review(&other.runtime, req.clone(), DecisionVia::Panel).is_err());
        configure(
            rt,
            Selection {
                paused: true,
                ..selection(rt, &[&a.id])
            },
        )
        .unwrap();
        let log = decide_review(rt, req.clone(), DecisionVia::Panel).unwrap();
        let before = rt.project_memory.history(None).unwrap();
        assert_eq!(decisions_for_versions(rt, &before).unwrap(), [log]);
        assert!(decisions_for_versions(&other.runtime, &before)
            .unwrap()
            .is_empty());
        if remove {
            rt.project_memory
                .delete(&a.id, &b.updated_at.to_rfc3339())
                .unwrap();
            let deletion = rt.project_memory.history(Some(&a.id)).unwrap().remove(0);
            rt.project_memory
                .rollback(
                    &a.id,
                    2,
                    &deletion.entry.updated_at.to_rfc3339(),
                    Actor::user("panel"),
                )
                .unwrap();
        } else {
            configure(rt, selection(rt, &[])).unwrap();
        }
        assert!(!fs::read_to_string(rt.project_memory.home().join(FILE))
            .unwrap()
            .contains("只在本项目保存的说明"));
        assert!(decision_history(rt, None).unwrap().is_empty());
        assert!(decisions_for_versions(rt, &before).unwrap().is_empty());
        configure(rt, selection(rt, &[&a.id])).unwrap();
        assert!(decide_review(rt, req, DecisionVia::Cli).is_err());
        assert!(decision_history(rt, None).unwrap().is_empty());
    }
}
