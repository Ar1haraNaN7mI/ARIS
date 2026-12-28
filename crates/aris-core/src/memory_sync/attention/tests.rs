use super::*;
use crate::{
    memory_sync::tests::{reply, revise, search},
    project_memory::MemoryTrace,
    tests::RuntimeFixture,
    SessionSettings,
};
use serde_json::json;

#[test]
fn kei_decisions_change_open_counts_without_invalidating_the_memory_index() {
    use crate::memory_sync::{
        decide_review,
        tests::{enable_checks, settle_checks},
        DecisionRequest,
        DecisionStatus::*,
        DecisionVia,
    };
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let note = rt.project_memory.save("月报", "按下单日", None).unwrap();
    let sid = rt.sessions.create().read().id.clone();
    reply(rt, &sid, "before", "月报采用下单日期。", search(&note));
    enable_checks(rt, &note.id);
    let head = revise(rt, &note, "按签收日期");
    let first = attention(rt, false).unwrap();
    assert_eq!((first.reviewing, first.suggestions), (1, 0));
    let pointer = settle_checks(rt, &head, &["A1"]).remove(0);
    let mut sequence = 0;
    for (decision, open, accepted) in [
        (None, 1, 0),
        (Some(Deferred), 1, 0),
        (Some(Accepted), 1, 1),
        (Some(Completed), 0, 0),
        (Some(Reopened), 1, 0),
        (Some(Dismissed), 0, 0),
    ] {
        if let Some(status) = decision {
            let req = DecisionRequest {
                pointer: pointer.clone(),
                expected_sequence: sequence,
                status,
                note: Some("内部记录".into()),
            };
            decide_review(rt, req, DecisionVia::Cli).unwrap();
            sequence += 1;
        }
        let state = attention(rt, false).unwrap();
        assert_eq!(state.revision, first.revision);
        assert_eq!(
            (state.suggestions, state.accepted, state.reviewing),
            (open, accepted, 0)
        );
        let serialized = serde_json::to_string(&state).unwrap();
        assert!(!serialized.contains("内部记录") && !serialized.contains("核对两版差异"));
    }
}

#[test]
fn workbench_on_an_untouched_project_keeps_it_untouched() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let lock = rt.project_memory.home().join("notes.lock");
    let before = lock.exists();
    let summary = attention(rt, false).unwrap();
    assert!(!summary.incomplete && !summary.has_history);
    assert!(summary.conversations.is_none());
    assert_eq!(summary.proposals + summary.issues + summary.suggestions, 0);
    assert_eq!(lock.exists(), before);
    assert!(!rt.project_memory.home().join(super::super::FILE).exists());
}

#[test]
fn stale_chat_and_delivery_join_by_role_session_and_note_without_exposing_text() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let note = rt
        .project_memory
        .save("私有标题", "私有正文", None)
        .unwrap();
    let sid = rt.sessions.create().read().id.clone();
    let passive = rt.sessions.create().read().id.clone();
    reply(rt, &sid, "first", "私有回答", search(&note));
    reply(
        rt,
        &passive,
        "passive",
        "只收到提示",
        MemoryTrace::from_context(&json!({"entries":[note]})),
    );
    revise(rt, &note, "修订正文");
    let mut view = attention(rt, true).unwrap();
    assert!(view.has_history && !view.incomplete);
    let encoded = serde_json::to_value(&view).unwrap();
    assert_eq!(
        encoded["conversations"],
        json!([{"kind":"chat","id":sid,"pending":1,"delivery":0}])
    );
    assert!(!encoded.to_string().contains("私有"));

    let mut updates = memory_updates(rt).unwrap();
    let actor = updates
        .readers
        .iter_mut()
        .find(|r| r.latest.source.id == sid)
        .unwrap();
    for row in [Some(&mut actor.latest), actor.previous.as_mut()]
        .into_iter()
        .flatten()
    {
        row.source.kind = "team";
        row.source.id = "same".into();
        row.source.agent_id = Some("writer".into());
    }
    let link =
        |relation| json!({"id":note.id,"version":1,"relation":relation,"change":"memory_updated"});
    updates.teams.push(serde_json::from_value(json!({
        "team_id":"same","name":"私有名称","archived":false,"plan":[],"revision":"r1","lanes":[
            {"agent_id":"writer","session_id":sid,"name":"写作","files":[],"status":"affected",
                "memories":[link("cited"), link("searched")]},
            {"agent_id":"final","session_id":"other","name":"整理","files":[],"status":"affected",
                "memories":[link("downstream")]},
            {"agent_id":"idle","session_id":"third","name":"仅接收","files":[],"status":"review",
                "memories":[link("provided")]}
        ]
    })).unwrap());
    aggregate(&mut view, &updates);
    assert_eq!(
        serde_json::to_value(&view).unwrap()["conversations"],
        json!([{"kind":"team","id":"same","pending":2,"delivery":2}])
    );
    updates.teams[0].archived = true;
    aggregate(&mut view, &updates);
    assert!(view.incomplete && !view.warnings.is_empty());
    assert!(view.conversations.unwrap().is_empty());
}
