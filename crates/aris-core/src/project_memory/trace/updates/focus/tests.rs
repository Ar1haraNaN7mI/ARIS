use super::*;
use crate::{
    project_memory::{Actor, Entry, ProjectMemory, ResultSource},
    tests::RuntimeFixture,
    Session, SessionEvent,
};

fn key(entry: &Entry) -> ReferenceKey {
    ReferenceKey {
        id: entry.id.clone(),
        updated_at: entry.updated_at,
    }
}
fn revise(store: &ProjectMemory, entry: &Entry, title: &str, body: &str) -> Entry {
    store
        .save(
            title,
            body,
            Some((&entry.id, &entry.updated_at.to_rfc3339())),
        )
        .unwrap()
}

#[test]
fn opening_highlights_only_recalled_direct_uses_without_exposing_old_data_or_repeating_bodies() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let store = &rt.project_memory;
    let first = store
        .save(
            "原始标题",
            "预算：10\n渠道：甲\n已撤掉的内容\n时间：明天",
            None,
        )
        .unwrap();
    let old = store.save("另一条", "内部说明", None).unwrap();
    let other = revise(store, &old, "另一条", "新说明");
    let new = revise(store, &first, "新标题", "预算：20\n渠道：甲\n时间：明天");
    let mut session = Session::new();
    session.remember_memory_use(&[key(&old), key(&first)]);
    let context = json!({"entries":[new],"total":2});
    let (_, untracked) = MemoryTrace::begin(rt, context.clone(), vec![]);
    assert_eq!(untracked.context, context);
    assert!(untracked.into_receipt().is_none());

    let (trace, update) = MemoryTrace::begin(rt, context.clone(), session.memory_basis());
    assert_eq!(trace.items.len(), 1);
    assert_eq!(trace.items[0].1.updated_at, new.updated_at);
    assert_eq!(update.changes.len(), 1);
    let row = &update.context["entries"][0];
    assert!(row.get("content").is_none());
    assert_eq!(
        row["edit_focus"],
        json!({"from":1,"to":2,"title_changed":true,"body":"partial"})
    );
    let parts = row["content_parts"].as_array().unwrap();
    let text: String = parts
        .iter()
        .map(|part| part.as_str().or_else(|| part["new"].as_str()).unwrap())
        .collect();
    assert_eq!(text, new.content);
    assert!(parts.iter().any(|p| p["new"] == ""));
    let prompt = update.context.to_string();
    assert_eq!(prompt.matches("预算：20").count(), 1);
    for absent in [
        "内部说明",
        "原始标题",
        "预算：10",
        "已撤掉的内容",
        &other.content,
    ] {
        assert!(!prompt.contains(absent));
    }
    let guide = update.page_guide().unwrap();
    assert!(guide.contains("edit_focus") && !guide.contains("预算"));
    // Dropped requests have no effect until a response acknowledges receipt.
    assert_eq!(session.memory_basis().len(), 2);
    update.into_receipt().unwrap().record(&mut session, "next");
    assert!(matches!(
        session.events.last(),
        Some(SessionEvent::MemoryUpdate {
            stage: UpdateStage::Refreshed,
            ..
        })
    ));
    assert!(!serde_json::to_string(&session).unwrap().contains("预算"));
    assert_eq!(session.memory_basis(), vec![key(&old)]);
    let (_, again) = MemoryTrace::begin(rt, context, session.memory_basis());
    assert!(again.into_receipt().is_none());
}

#[test]
fn never_diff_missing_disputed_foreign_or_superseded_heads_and_ignore_identical_restores() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let store = &rt.project_memory;
    let old = store.save("口径", "订单", None).unwrap();
    let new = revise(store, &old, "口径", "到账");
    let skip = |context: Value| {
        let (_, opening) = MemoryTrace::begin(rt, context.clone(), vec![key(&old)]);
        assert_eq!(opening.context, context);
        assert!(opening.into_receipt().is_none());
    };
    let mut flagged = json!(new);
    flagged["needs_confirmation"] = json!(["expired"]);
    skip(json!({"entries":[flagged]}));
    let other = RuntimeFixture::new(Default::default(), true);
    let (_, foreign) =
        MemoryTrace::begin(&other.runtime, json!({"entries":[new]}), vec![key(&old)]);
    assert!(foreign.into_receipt().is_none());
    let same = store
        .rollback(
            &old.id,
            1,
            &new.updated_at.to_rfc3339(),
            Actor::user("panel"),
        )
        .unwrap();
    skip(json!({"entries":[new]}));
    skip(json!({"entries":[same]}));
    store
        .delete(&old.id, &same.updated_at.to_rfc3339())
        .unwrap();
    skip(json!({"entries":[same]}));
}

#[test]
fn live_refresh_does_not_promote_unrelated_result_pointers_or_rearm_obsolete_searches() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let store = &rt.project_memory;
    let indirect = store.save("其他团队", "仅间接见过", None).unwrap();
    let old = store.save("口径", "第一行\n原口径", None).unwrap();
    let mut trace = MemoryTrace::default();
    trace.record_result(
        ResultSource::default(),
        vec![(key(&indirect), "searched".into())],
    );
    trace.record_search(&json!({"entries":[old]}).to_string());
    let new = revise(store, &old, "新口径", "第一行\n更新后的口径");
    let late = trace.late_update(rt).unwrap();
    let mut session = Session::new();
    session.remember_memory_use(&[key(&old)]);
    late.record(&mut session, "turn");
    assert_eq!(session.memory_basis(), vec![key(&old)]);
    let update = trace.refresh_for_request(rt).unwrap();
    assert_eq!(update.context["total"], 1);
    assert_eq!(
        update.context["entries"][0]["edit_focus"]["body"],
        "partial"
    );
    assert!(!update.context.to_string().contains("仅间接见过"));
    assert!(!trace.items[0].1.provided);
    let mut uses = vec![key(&old)];
    trace.retain_current_uses(&mut uses);
    assert!(uses.is_empty());
    update.record(&mut session, "turn");
    assert!(session.memory_basis().is_empty());
    assert!(trace.refresh_for_request(rt).is_none());

    let renamed = revise(store, &new, "重命名", &new.content);
    let updated = trace.refresh_for_request(rt).unwrap();
    let row = &updated.context["entries"][0];
    assert_eq!(row["edit_focus"]["body"], "unchanged");
    assert_eq!(row["edit_focus"]["title_changed"], true);
    assert_eq!(row["content"], new.content);
    assert_eq!(row["title"], renamed.title);
    let new_other = revise(store, &indirect, "其他团队", "新依据");
    let updated = trace.refresh_for_request(rt).unwrap();
    assert_eq!(updated.context["total"], 2);
    assert!(updated.context.to_string().contains(&new_other.content));
}
