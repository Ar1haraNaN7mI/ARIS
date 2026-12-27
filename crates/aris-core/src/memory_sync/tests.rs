use super::*;
mod decisions;
mod plan;
use serde_json::json;
pub(super) fn search(entry: &Entry) -> MemoryTrace {
    let mut trace = MemoryTrace::default();
    trace.record_search(&json!({"entries":[entry]}).to_string());
    trace
}

pub(super) fn reply(rt: &Runtime, sid: &str, turn: &str, text: &str, trace: MemoryTrace) {
    let chat = rt.sessions.get(sid).unwrap();
    let mut session = chat.write();
    session.append(SessionEvent::TurnStart {
        id: turn.into(),
        at: Utc::now(),
        profile_id: None,
        model_id: None,
        family: None,
    });
    session.append(SessionEvent::UserMessage {
        id: format!("q-{turn}"),
        text: "private user prompt".into(),
        at: Utc::now(),
    });
    let aid = format!("a-{turn}");
    session.append(SessionEvent::AssistantMessage {
        id: aid.clone(),
        text: text.into(),
        at: Utc::now(),
        reasoning: Some("private reasoning".into()),
        provider_items: None,
        replay_route: None,
    });
    trace.append_to(&mut session, turn, &aid, text);
    session.append(SessionEvent::TurnEnd {
        id: turn.into(),
        at: Utc::now(),
    });
    drop(session);
    rt.sessions.persist_now_result(&chat).unwrap();
}

pub(super) fn revise(rt: &Runtime, prior: &Entry, body: &str) -> Entry {
    rt.project_memory
        .save(
            &prior.title,
            body,
            Some((&prior.id, &prior.updated_at.to_rfc3339())),
        )
        .unwrap()
}
use crate::{
    project_memory::{Actor, Entry, MemoryTrace},
    tests::RuntimeFixture,
    SessionEvent,
};

fn selection(rt: &Runtime, ids: &[&str]) -> Selection {
    Selection {
        revision: snapshot(rt).unwrap().revision,
        paused: false,
        profile_id: Some("memory-test".into()),
        model: Some("memory-model".into()),
        budget_usd: Some(5.0),
        note_ids: ids.iter().map(|id| id.to_string()).collect(),
    }
}

#[test]
fn settings_are_local_default_off_and_stale_edits_are_rejected() {
    let a = RuntimeFixture::new(Default::default(), true);
    let b = RuntimeFixture::new(Default::default(), true);
    let rt = &a.runtime;
    let note = rt.project_memory.save("结算日", "按签收日", None).unwrap();
    let first = snapshot(rt).unwrap();
    assert_eq!(first.notes[0].status, Status::Notify);
    assert!(first.can_review);
    assert!(!rt.project_memory.home().join(FILE).exists());
    let ids = &[note.id.as_str()];
    assert!(configure(rt, selection(rt, ids)).is_err());
    model::tests::configure(rt);
    let stale = selection(rt, ids);
    assert!(configure(&b.runtime, selection(rt, ids)).is_err());
    assert!(configure(rt, selection(rt, &[ids[0], ids[0]])).is_err());
    let mut bad = selection(rt, ids);
    bad.model = Some("other-model".into());
    assert!(configure(rt, bad).is_err());
    let result = configure(rt, selection(rt, ids)).unwrap();
    assert!(configure(rt, stale).is_err());
    assert_eq!(result.notes[0].status, Status::Watching);
    assert!(!serde_json::to_string(&result)
        .unwrap()
        .contains("memory-local-test-credential"));
    assert!(worker::plan(rt).unwrap().is_none());
    assert!(snapshot(&b.runtime).unwrap().notes.is_empty());
}

fn watched(rt: &Runtime) -> Entry {
    model::tests::configure(rt);
    let note = rt.project_memory.save("月报", "按签收日", None).unwrap();
    let sid = rt.sessions.create().read().id.clone();
    reply(rt, &sid, "published", "四月按签收日确认。", search(&note));
    configure(rt, selection(rt, &[&note.id])).unwrap();
    note
}

fn outcome() -> model::Outcome {
    model::Outcome {
        report: Some(model::Report {
            text: "请核对月报口径".into(),
            summary: "请核对月报口径".into(),
            checks: vec![model::Check {
                id: "A1".into(),
                reason: "月报原来按签收日统计。".into(),
                action: "请核对交付中的统计日期。".into(),
            }],
        }),
        returned_model: Some("alias".into()),
        input_tokens: Some(400),
        output_tokens: Some(125),
        estimated_usd: Some(0.001),
        ..Default::default()
    }
}

#[test]
fn coalesces_edits_and_excludes_other_hosts_until_exact_receipt_is_settled() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    assert!(worker::plan(rt).unwrap().is_none());
    let b = revise(rt, &a, "按出库日");
    let c = revise(rt, &b, "按入库日");
    let other = Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    assert_eq!(snapshot(&other).unwrap().notes[0].status, Status::Pending);
    let job = worker::plan(rt).unwrap().unwrap();
    let pending = snapshot(&other).unwrap();
    assert_eq!(pending.notes[0].status, Status::Reviewing);
    assert!((pending.spent_usd - job.prepared.reserve_usd).abs() < 1e-12);
    assert!(pending.spent_usd > 0.);
    assert!(worker::plan(&other).unwrap().is_none());
    worker::settle(rt, job.claim, outcome()).unwrap();
    let done = snapshot(&other).unwrap();
    let result = done.notes[0].result.as_ref().unwrap();
    assert_eq!(done.notes[0].status, Status::Complete);
    assert_eq!(result.version, 3);
    assert_eq!(result.returned_model.as_deref(), Some("alias"));
    assert_eq!(result.report, outcome().report.map(|r| r.text));
    assert!(!result.reserved);
    assert!((done.spent_usd - 0.001).abs() < 1e-12);
    assert!(worker::plan(rt).unwrap().is_none());
    assert_eq!(rt.project_memory.list().unwrap(), [c]);
    assert_eq!(rt.project_memory.history(Some(&a.id)).unwrap().len(), 3);
}

#[test]
fn budget_blocks_before_dispatch_and_an_interrupted_request_is_not_replayed() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    let tiny = Selection {
        budget_usd: Some(0.0000001),
        ..selection(rt, &[&a.id])
    };
    configure(rt, tiny).unwrap();
    let b = revise(rt, &a, "按出库日");
    assert!(worker::plan(rt).unwrap().is_none());
    let blocked = snapshot(rt).unwrap();
    assert_eq!(blocked.notes[0].status, Status::Blocked);
    assert!(blocked.notes[0].reason.as_ref().unwrap().contains("需预留"));
    assert_eq!(blocked.spent_usd, 0.);
    configure(rt, selection(rt, &[&a.id])).unwrap();
    let job = worker::plan(rt).unwrap().unwrap();
    let reserve = job.prepared.reserve_usd;
    drop(job);
    assert!(worker::plan(rt).unwrap().is_none());
    let failed = snapshot(rt).unwrap();
    assert_eq!(failed.notes[0].status, Status::Failed);
    assert!(failed.notes[0].result.as_ref().unwrap().reserved);
    let off = configure(rt, selection(rt, &[])).unwrap();
    assert!((off.spent_usd - reserve).abs() < 1e-12);
    configure(rt, selection(rt, &[&a.id])).unwrap();
    assert!(worker::plan(rt).unwrap().is_none());
    let _c = revise(rt, &b, "按入库日");
    let job = worker::plan(rt).unwrap().unwrap();
    let total = reserve + job.prepared.reserve_usd;
    worker::settle(
        rt,
        job.claim,
        model::Outcome {
            error: Some("超时".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!((snapshot(rt).unwrap().spent_usd - total).abs() < 1e-12);
    assert!(worker::plan(rt).unwrap().is_none());
}

#[test]
fn edits_in_flight_hide_superseded_advice_and_delete_then_restore_revokes_consent() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    let b = revise(rt, &a, "按入库日");
    let job = worker::plan(rt).unwrap().unwrap();
    let c = revise(rt, &b, "按出库日");
    worker::settle(rt, job.claim, outcome()).unwrap();
    let pending = snapshot(rt).unwrap();
    assert_eq!(pending.notes[0].status, Status::Pending);
    assert!(pending.notes[0].result.is_none());
    let job = worker::plan(rt).unwrap().unwrap();
    let memory = &rt.project_memory;
    memory.delete(&a.id, &c.updated_at.to_rfc3339()).unwrap();
    let removed = snapshot(rt).unwrap();
    assert!(removed.notes.is_empty() && removed.profile_id.is_none());
    let deletion = memory.history(Some(&a.id)).unwrap().remove(0);
    let restored = memory
        .rollback(
            &a.id,
            1,
            &deletion.entry.updated_at.to_rfc3339(),
            Actor::user("panel"),
        )
        .unwrap();
    worker::settle(rt, job.claim, outcome()).unwrap();
    let current = snapshot(rt).unwrap();
    assert_eq!(current.notes[0].status, Status::Notify);
    assert!(current.notes[0].result.is_none());
    assert_eq!(restored.content, a.content);
    assert_eq!(current.spent_usd, removed.spent_usd);
    assert!(worker::plan(rt).unwrap().is_none());
}

#[test]
fn paused_changes_wait_and_restoring_original_evidence_costs_nothing() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    configure(
        rt,
        Selection {
            paused: true,
            ..selection(rt, &[&a.id])
        },
    )
    .unwrap();
    let b = revise(rt, &a, "按发出日");
    assert!(worker::plan(rt).unwrap().is_none());
    let stale = selection(rt, &[&a.id]);
    assert_eq!(snapshot(rt).unwrap().notes[0].status, Status::Paused);
    let original = rt
        .project_memory
        .rollback(&a.id, 1, &b.updated_at.to_rfc3339(), Actor::user("cli"))
        .unwrap();
    assert!(configure(rt, stale).is_err());
    configure(rt, selection(rt, &[&a.id])).unwrap();
    assert!(worker::plan(rt).unwrap().is_none());
    let status = snapshot(rt).unwrap();
    assert_eq!(status.notes[0].status, Status::Skipped);
    assert_eq!(status.spent_usd, 0.);
    revise(rt, &original, "按入库日");
    assert!(worker::plan(rt).unwrap().is_some());
}

#[test]
fn degraded_project_still_allows_withdrawal_and_policies_cannot_be_copied() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    let b = rt.project_memory.save("乙", "第二条", None).unwrap();
    configure(rt, selection(rt, &[&a.id, &b.id])).unwrap();
    rt.learn.set_enabled(false, false);
    assert!(!snapshot(rt).unwrap().can_review);
    let one = configure(rt, selection(rt, &[&a.id])).unwrap();
    assert_eq!(one.notes.iter().filter(|n| n.enabled).count(), 1);
    assert!(configure(rt, selection(rt, &[&a.id, &b.id])).is_err());
    let other = RuntimeFixture::new(Default::default(), true);
    let source = rt.project_memory.home().join(FILE);
    let target = other.runtime.project_memory.home().join(FILE);
    fs::copy(source, target).unwrap();
    assert!(snapshot(&other.runtime).is_err());
    assert!(worker::plan(&other.runtime).is_err());
    configure(rt, selection(rt, &[])).unwrap();
}

#[test]
fn crossing_utc_midnight_never_refunds_a_new_days_spending() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    revise(rt, &a, "按出库日");
    let job = worker::plan(rt).unwrap().unwrap();
    let memory = &rt.project_memory;
    {
        let _lock = memory.lock_notes().unwrap();
        let mut state = State::read(memory).unwrap();
        state.day = state.day.succ_opt().unwrap();
        state.spent_usd = 0.1;
        state.write(memory).unwrap();
    }
    worker::settle(rt, job.claim, outcome()).unwrap();
    let status = snapshot(rt).unwrap();
    assert_eq!(status.spent_usd, 0.1);
    assert_eq!(status.notes[0].status, Status::Complete);
}

#[test]
fn a_cancelled_scan_and_late_pause_revoke_before_the_transport_reserves() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    let b = revise(rt, &a, "按入库日");
    let prepare = || worker::prepare_next(rt).unwrap().unwrap();
    // The blocking part can finish after the enclosing async task is gone.
    drop(prepare());
    let local = snapshot(rt).unwrap();
    assert_eq!(local.spent_usd, 0.);
    assert_eq!(local.notes[0].status, Status::Pending);
    let job = prepare();
    configure(
        rt,
        Selection {
            paused: true,
            ..selection(rt, &[&a.id])
        },
    )
    .unwrap();
    assert!(!job.claim.admit(rt));
    worker::settle(rt, job.claim, outcome()).unwrap();
    let paused = snapshot(rt).unwrap();
    assert_eq!(paused.spent_usd, 0.);
    assert_eq!(paused.notes[0].status, Status::Paused);
    configure(rt, selection(rt, &[&a.id])).unwrap();
    let job = prepare();
    let c = revise(rt, &b, "按出库日");
    assert!(!job.claim.admit(rt));
    drop(job);
    let job = prepare();
    configure(
        rt,
        Selection {
            budget_usd: Some(0.0000001),
            ..selection(rt, &[&a.id])
        },
    )
    .unwrap();
    assert!(!job.claim.admit(rt));
    drop(job);
    configure(rt, selection(rt, &[&a.id])).unwrap();
    let job = prepare();
    configure(rt, selection(rt, &[])).unwrap();
    assert!(!job.claim.admit(rt));
    drop(job);
    configure(rt, selection(rt, &[&c.id])).unwrap();
    let d = revise(rt, &c, "按到账日");
    let job = prepare();
    rt.project_memory
        .delete(&d.id, &d.updated_at.to_rfc3339())
        .unwrap();
    assert!(!job.claim.admit(rt));
    assert_eq!(snapshot(rt).unwrap().spent_usd, 0.);
}

#[test]
fn a_local_preflight_failure_does_not_count_as_a_paid_attempt() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    revise(rt, &a, "按入库日");
    let job = worker::prepare_next(rt).unwrap().unwrap();
    worker::settle(
        rt,
        job.claim,
        model::Outcome {
            error: Some("价格变更".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let state = snapshot(rt).unwrap();
    assert_eq!(state.spent_usd, 0.);
    assert_eq!(state.notes[0].status, Status::Blocked);
    assert_eq!(state.notes[0].reason.as_deref(), Some("价格变更"));
    assert!(state.notes[0].result.is_none());
    assert!(worker::prepare_next(rt).unwrap().is_none());
}

#[test]
fn broken_optional_policy_stays_disabled_without_preventing_note_deletion_and_recovery() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let a = watched(rt);
    let store = &rt.project_memory;
    fs::write(store.home().join(FILE), b"invalid").unwrap();
    assert!(worker::prepare_next(rt).is_err());
    store.delete(&a.id, &a.updated_at.to_rfc3339()).unwrap();
    let deletion = store.history(Some(&a.id)).unwrap().remove(0);
    store
        .rollback(
            &a.id,
            1,
            &deletion.entry.updated_at.to_rfc3339(),
            Actor::user("panel"),
        )
        .unwrap();
    let restored = snapshot(rt).unwrap();
    assert_eq!(restored.notes[0].status, Status::Notify);
    assert!(worker::prepare_next(rt).unwrap().is_none());
    let saved = fs::read_dir(store.home())
        .unwrap()
        .flatten()
        .find(|f| f.path().extension().is_some_and(|ext| ext == "invalid"))
        .unwrap();
    assert_eq!(fs::read(saved.path()).unwrap(), b"invalid");
}

#[test]
fn explicit_local_transport_rejection_releases_the_reservation_for_a_later_check() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let note = watched(rt);
    revise(rt, &note, "按到账日");
    let job = worker::plan(rt).unwrap().unwrap();
    assert!(snapshot(rt).unwrap().spent_usd > 0.);
    worker::settle(
        rt,
        job.claim,
        model::Outcome {
            not_dispatched: true,
            ..Default::default()
        },
    )
    .unwrap();
    let result = snapshot(rt).unwrap();
    assert_eq!(result.spent_usd, 0.);
    assert_eq!(result.notes[0].status, Status::Blocked);
    assert!(result.notes[0].result.is_none());
    assert!(worker::prepare_next(rt).unwrap().is_none());
    configure(rt, selection(rt, &[&note.id])).unwrap();
    assert!(worker::prepare_next(rt).unwrap().is_some());
}

pub(crate) fn enable_checks(rt: &Runtime, id: &str) {
    model::tests::configure(rt);
    configure(rt, selection(rt, &[id])).unwrap();
}

pub(crate) fn settle_checks(rt: &Runtime, head: &Entry, ids: &[&str]) -> Vec<CheckRequest> {
    let job = worker::plan(rt).unwrap().unwrap();
    let updates = crate::synthesis::impact::memory_updates(rt).unwrap();
    let version = updates
        .notes
        .iter()
        .find(|n| n.id == head.id)
        .unwrap()
        .version;
    let evidence::Evidence::Ready(packet) =
        evidence::collect(rt, &updates, &head.id, version).unwrap()
    else {
        panic!("missing evidence")
    };
    let items = ids
        .iter()
        .map(|id| {
            json!({
                "id": id, "reason": "原稿沿用旧口径。", "action": "核对文中统计依据。"
            })
        })
        .collect::<Vec<_>>();
    let response = json!({"summary":"请核对两版差异。","checks":items});
    let report = model::report(&response.to_string(), &packet.body, "test-secret").unwrap();
    worker::settle(
        rt,
        job.claim,
        model::Outcome {
            report: Some(report),
            ..outcome()
        },
    )
    .unwrap();
    let state = snapshot(rt).unwrap();
    let review = state
        .notes
        .iter()
        .find(|n| n.note.id == head.id)
        .unwrap()
        .result
        .as_ref()
        .unwrap();
    assert_eq!(review.checks.len(), ids.len());
    assert_eq!(review.summary.as_deref(), Some("请核对两版差异。"));
    review
        .checks
        .iter()
        .map(|c| CheckRequest {
            id: head.id.clone(),
            version: review.version,
            updated_at: head.updated_at,
            reviewed_at: review.at,
            check_id: c.id.clone(),
        })
        .collect()
}

#[test]
fn checked_links_follow_the_exact_reply_across_reopening_and_renumbering() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let first = rt.project_memory.save("月报", "按签收日", None).unwrap();
    let mut sessions: [_; 2] = std::array::from_fn(|_| rt.sessions.create().read().id.clone());
    sessions.sort();
    for sid in &sessions {
        reply(rt, sid, "published", "同名回答的正文。", search(&first));
    }
    enable_checks(rt, &first.id);
    let head = revise(rt, &first, "按入库日");
    let req = settle_checks(rt, &head, &["A2"]).pop().unwrap();
    let persisted = fs::read_to_string(rt.project_memory.home().join(FILE)).unwrap();
    for secret in [
        "同名回答的正文",
        "private",
        "入库日",
        "签收日",
        "a-published",
        sessions[1].as_str(),
    ] {
        assert!(!persisted.contains(secret));
    }
    assert!(persisted.contains("bindings"));
    assert!(!serde_json::to_string(&snapshot(rt).unwrap())
        .unwrap()
        .contains("bindings"));
    let other = RuntimeFixture::new(Default::default(), true);
    assert!(resolve_check(&other.runtime, req.clone()).is_err());
    let reopened =
        Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let found = resolve_check(&reopened, req.clone()).unwrap();
    assert_eq!(found.check.versions, [1]);
    assert_eq!(found.check.relation, "searched");
    assert_eq!(found.answer.unwrap().source.session_id, sessions[1]);
    assert!(found.delivery.is_none());
    for forged in [
        CheckRequest {
            check_id: "A1".into(),
            ..req.clone()
        },
        CheckRequest {
            version: 1,
            ..req.clone()
        },
        CheckRequest {
            updated_at: first.updated_at,
            ..req.clone()
        },
        CheckRequest {
            reviewed_at: req.reviewed_at + chrono::Duration::microseconds(1),
            ..req.clone()
        },
    ] {
        assert!(resolve_check(rt, forged).is_err());
    }
    rt.sessions.set_archived(&sessions[0], true).unwrap();
    let found = resolve_check(rt, req.clone()).unwrap();
    assert_eq!(found.answer.unwrap().source.session_id, sessions[1]);
    rt.sessions.set_archived(&sessions[1], true).unwrap();
    rt.sessions.set_archived(&sessions[0], false).unwrap();
    assert!(resolve_check(rt, req.clone()).is_err());
    rt.sessions.set_archived(&sessions[1], false).unwrap();
    reply(rt, &sessions[1], "done", "已更新。", search(&head));
    assert!(resolve_check(rt, req).is_err());
    assert_eq!(
        fs::read_to_string(rt.project_memory.home().join(FILE)).unwrap(),
        persisted
    );
    assert!(worker::plan(rt).unwrap().is_none());
}

#[test]
fn checked_links_reject_withdrawal_rollback_and_edited_receipts() {
    for case in ["withdraw", "rollback", "edit", "old"] {
        let f = RuntimeFixture::new(Default::default(), true);
        let rt = &f.runtime;
        let first = watched(rt);
        let head = revise(rt, &first, "按入库日");
        let req = settle_checks(rt, &head, &["A1"]).pop().unwrap();
        configure(
            rt,
            Selection {
                paused: true,
                ..selection(rt, &[&head.id])
            },
        )
        .unwrap();
        let answer = resolve_check(rt, req.clone()).unwrap().answer.unwrap();
        match case {
            "withdraw" => {
                configure(rt, selection(rt, &[])).unwrap();
                assert!(!fs::read_to_string(rt.project_memory.home().join(FILE))
                    .unwrap()
                    .contains("原稿"));
            }
            "rollback" => {
                rt.project_memory
                    .rollback(
                        &first.id,
                        1,
                        &head.updated_at.to_rfc3339(),
                        Actor::user("panel"),
                    )
                    .unwrap();
                assert!(snapshot(rt).unwrap().notes[0].result.is_none());
            }
            "edit" => {
                let chat = rt.sessions.get(&answer.source.session_id).unwrap();
                for event in &mut chat.write().events {
                    if let SessionEvent::AssistantMessage { text, .. } = event {
                        *text = "原文已被替换。".into();
                    }
                }
                rt.sessions.persist_now_result(&chat).unwrap();
            }
            _ => {
                let path = rt.project_memory.home().join(FILE);
                let mut legacy: serde_json::Value =
                    serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                let record = &mut legacy["watched"][&head.id]["record"];
                record.as_object_mut().unwrap().remove("bindings");
                record["result"].as_object_mut().unwrap().remove("checks");
                record["result"].as_object_mut().unwrap().remove("summary");
                fs::write(path, serde_json::to_vec(&legacy).unwrap()).unwrap();
                let info = snapshot(rt).unwrap().notes.remove(0).result.unwrap();
                assert!(info.checks.is_empty() && info.report.unwrap().contains("两版差异"));
            }
        }
        assert!(resolve_check(rt, req).is_err(), "{case}");
    }
}
