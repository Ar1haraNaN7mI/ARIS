use super::*;
use crate::project_command::show_history;
use aris_core::project_memory::{Entry, RecallChange};
use serde_json::Value;

fn edit(store: &ProjectMemory, old: &Entry, text: &str) -> Entry {
    store
        .save(
            &old.title,
            text,
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap()
}

fn set(store: &ProjectMemory, note: &Entry, mode: RecallMode) {
    let (_, _, policy) = store.policy_snapshot().unwrap();
    store
        .set_recall_policy(
            &policy.revision,
            RecallChange::Mode {
                id: note.id.clone(),
                updated_at: note.updated_at,
                mode,
            },
        )
        .unwrap();
}

fn history(store: &ProjectMemory, id: &str, json: bool) -> (String, String) {
    let (mut out, mut warnings) = (Vec::new(), Vec::new());
    show_history(
        store,
        Some(id),
        Default::default(),
        json,
        &mut out,
        &mut warnings,
    )
    .unwrap();
    (
        String::from_utf8(out).unwrap(),
        String::from_utf8(warnings).unwrap(),
    )
}

#[test]
fn do_not_attach_a_newer_policy_to_a_stale_or_deleted_history() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&dir.path().join("home"), dir.path()).unwrap();
    let first = store.save("主题", "第一版", None).unwrap();
    let stale = store.history(Some(&first.id)).unwrap();
    let current = edit(&store, &first, "第二版");
    set(&store, &current, RecallMode::Pinned);
    assert!(for_versions(&store, &stale).unwrap().items.is_empty());
    let mut rows = store.history(Some(&first.id)).unwrap();
    rows.reverse();
    assert_eq!(
        for_versions(&store, &rows).unwrap().items[0].updated_at,
        current.updated_at
    );
    let mut deleted = rows[1].clone();
    deleted.version += 1;
    deleted.action = "deleted".into();
    rows.insert(1, deleted);
    assert!(for_versions(&store, &rows).unwrap().items.is_empty());
}

#[test]
fn annotate_only_the_live_head_and_report_the_effect_of_rollback_without_editing_json() {
    for mode in [RecallMode::Pinned, RecallMode::SearchOnly] {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectMemory::open(&dir.path().join("home"), dir.path()).unwrap();
        let first = store.save("主题", "第一版", None).unwrap();
        let current = edit(&store, &first, "第二版");
        let before = history(&store, &first.id, true).0;
        set(&store, &current, mode);
        let (text, warnings) = history(&store, &first.id, false);
        assert!(warnings.is_empty());
        assert_eq!(text.matches("当前用法").count(), 1);
        assert!(text.find("当前用法").unwrap() < text.find("v1  创建").unwrap());
        let unchanged = history(&store, &first.id, true).0;
        assert_eq!(unchanged, before);
        assert!(serde_json::from_str::<Value>(&unchanged)
            .unwrap()
            .is_array());
        let mut out = Vec::new();
        rollback(
            &store,
            &first.id,
            1,
            &current.updated_at.to_rfc3339(),
            &mut out,
        )
        .unwrap();
        let message = String::from_utf8(out).unwrap();
        assert!(message.contains("回滚至 v1"));
        let (_, _, after) = store.policy_snapshot().unwrap();
        if mode == RecallMode::Pinned {
            assert!(text.contains("回滚后需重新设置常驻"));
            assert_eq!(after.items[0].mode, RecallMode::Auto);
            assert!(message.contains(&format!("aris memory policy {} --mode pinned", first.id)));
            assert!(message.contains(&after.items[0].updated_at.to_rfc3339()));
            assert!(message.contains(&after.revision));
        } else {
            assert!(text.contains("仅检索，回滚后保留"));
            assert_eq!(after.items[0].mode, RecallMode::SearchOnly);
            assert!(message.contains("仅检索，已保留"));
            assert!(!message.contains("--mode pinned"));
        }
    }
}

#[test]
fn damaged_policy_never_hides_revisions_or_recommends_repeating_a_completed_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&dir.path().join("home"), dir.path()).unwrap();
    let first = store.save("主题", "第一版", None).unwrap();
    let current = edit(&store, &first, "第二版");
    let before = history(&store, &first.id, true);
    std::fs::write(store.home().join("recall-policy.json"), b"{").unwrap();
    let (text, warnings) = history(&store, &first.id, false);
    assert!(text.contains("第二版") && warnings.contains("暂时无法读取"));
    assert_eq!(history(&store, &first.id, true), before);
    let mut out = Vec::new();
    rollback(
        &store,
        &first.id,
        1,
        &current.updated_at.to_rfc3339(),
        &mut out,
    )
    .unwrap();
    let message = String::from_utf8(out).unwrap();
    assert!(message.contains("回滚至 v1") && message.contains("暂时无法核对"));
    assert_eq!(store.list().unwrap()[0].content, "第一版");
}
