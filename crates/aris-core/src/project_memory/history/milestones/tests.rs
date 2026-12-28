use super::*;

use crate::{tests::RuntimeFixture, SessionSettings};

fn reopen(f: &RuntimeFixture) -> ProjectMemory {
    ProjectMemory::open(&f.runtime.outer_home, &f.runtime.workspace_root).unwrap()
}

fn project() -> (RuntimeFixture, ProjectMemory) {
    let f = RuntimeFixture::new(SessionSettings::default(), true);
    let store = reopen(&f);
    (f, store)
}

fn pick(note: &Entry) -> MilestonePick {
    MilestonePick {
        id: note.id.clone(),
        updated_at: note.updated_at,
    }
}

fn edit(store: &ProjectMemory, note: &Entry, title: &str, body: &str) -> Entry {
    store
        .save(title, body, Some((&note.id, &note.updated_at.to_rfc3339())))
        .unwrap()
}

fn pair(store: &ProjectMemory) -> (String, Entry, Entry) {
    let a = store.save_as("财年", "一月", None, Actor::agent()).unwrap();
    let b = store.save("截止日期", "周五", None).unwrap();
    let meta = store
        .create_milestone("启动前", &[pick(&a), pick(&b)])
        .unwrap();
    let a = edit(store, &a, &a.title, "四月");
    let b = edit(store, &b, &b.title, "周六");
    (meta.id, a, b)
}

#[test]
fn a_mid_batch_write_failure_leaves_every_reader_on_the_previous_catalog() {
    let (_root, store) = project();
    let (id, a, b) = pair(&store);
    let before = store.history(None).unwrap();
    let live = store.list().unwrap();
    let guard = store.preview_milestone(&id).unwrap().guard;
    {
        let (_lock, mut state) = store.locked_catalog().unwrap();
        let preview = store.preview_milestone_locked(&state, &id).unwrap();
        // Simulate an impossible write offset for the second append only.
        state.heads.get_mut(&b.id).unwrap().bytes += 1024;
        assert!(store
            .stage_milestone(&mut state, preview, Actor::user("cli"))
            .is_err());
        assert_eq!(state.heads[&a.id].version, 3);
        assert_eq!(store.list().unwrap(), live);
    }
    assert_eq!(store.history(None).unwrap(), before);
    let entries = store
        .restore_milestone(&id, &guard, Actor::user("panel"))
        .unwrap();
    assert_eq!(entries.len(), 2);
    for e in entries {
        let rows = store.history(Some(&e.id)).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].actor.via, "panel");
        assert_eq!(rows[0].entry.source, "user");
        assert_eq!(rows[0].restored_from, Some(1));
    }
    assert!(!store.preview_milestone(&id).unwrap().restorable);
    assert!(store
        .restore_milestone(&id, &guard, Actor::user("cli"))
        .is_err());
}

#[test]
fn changing_ownership_or_replacing_a_selected_head_invalidates_a_preview_but_labels_do_not() {
    let (_root, store) = project();
    let original = store
        .save_as("项目名", "依云", None, Actor::agent())
        .unwrap();
    let other = store.save("页面", "首页", None).unwrap();
    let id = store
        .create_milestone("会签", &[pick(&original), pick(&other)])
        .unwrap()
        .id;
    let changed = edit(&store, &other, "页面", "详情页");
    let preview = store.preview_milestone(&id).unwrap();
    assert!(store
        .restore_milestone(&id, &preview.guard, Actor::agent())
        .is_err());
    let confirmed = store.save("项目名", "依云", None).unwrap();
    assert!(store
        .restore_milestone(&id, &preview.guard, Actor::user("cli"))
        .is_err());
    let next = store.preview_milestone(&id).unwrap();
    assert_eq!(next.items[0].status, "unchanged");
    store
        .set_version_labels(
            &other.id,
            2,
            &changed.updated_at.to_rfc3339(),
            &[],
            &["排版".to_owned()],
        )
        .unwrap();
    let added = store.save("会议日期", "本周", None).unwrap();
    let applied = store
        .restore_milestone(&id, &next.guard, Actor::user("cli"))
        .unwrap();
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].id, other.id);
    assert_eq!(
        store.history(Some(&original.id)).unwrap()[0].entry,
        confirmed
    );
    assert!(store.list().unwrap().contains(&added));
    let labels = store
        .version_labels(&store.history(Some(&other.id)).unwrap())
        .unwrap();
    assert_eq!(labels.labels[0].version, 2);
}

#[test]
fn final_title_validation_supports_swaps_and_prevents_external_collisions() {
    let (_root, store) = project();
    let (id, a, b) = pair(&store);
    let temp = edit(&store, &a, "中间名", "十二月");
    let collision = store.save("财年", "冲突", None).unwrap();
    let blocked = store.preview_milestone(&id).unwrap();
    assert_eq!(blocked.items[0].status, "conflict");
    assert!(!blocked.restorable);
    let before = store.history(None).unwrap();
    assert!(store
        .restore_milestone(&id, &blocked.guard, Actor::user("cli"))
        .is_err());
    assert_eq!(before, store.history(None).unwrap());
    store
        .delete(&collision.id, &collision.updated_at.to_rfc3339())
        .unwrap();
    edit(&store, &b, &a.title, "周末");
    edit(&store, &temp, &b.title, "周一");
    let preview = store.preview_milestone(&id).unwrap();
    assert!(preview.restorable);
    let result = store
        .restore_milestone(&id, &preview.guard, Actor::user("cli"))
        .unwrap();
    assert_eq!(result[0].title, a.title);
    assert_eq!(result[1].title, b.title);
    assert_eq!(result[0].content, "一月");
}

#[test]
fn permanent_removal_blocks_the_group_and_cannot_be_undone_by_recreating_a_title() {
    let (_root, store) = project();
    let (id, a, b) = pair(&store);
    let raw = fs::read_to_string(store.home.join("milestones.json")).unwrap();
    for value in [&a.id, &a.title, &a.content, &b.id, &b.title, &b.content] {
        assert!(!raw.contains(value.as_str()));
    }
    assert!(!raw.contains("周五") && !raw.contains("一月"));
    store.delete(&a.id, &a.updated_at.to_rfc3339()).unwrap();
    let deleted = store.preview_milestone(&id).unwrap();
    assert_eq!(deleted.items[0].status, "deleted");
    let last = store.history(Some(&a.id)).unwrap().remove(0);
    store
        .purge(&a.id, &last.entry.updated_at.to_rfc3339())
        .unwrap();
    let replacement = store.save(&a.title, "另一项目", None).unwrap();
    let blocked = store.preview_milestone(&id).unwrap();
    assert!(!blocked.restorable);
    assert!(blocked.items[0].target.is_none());
    assert!(blocked.items[0].current.is_none());
    assert_eq!(blocked.items[0].status, "unavailable");
    assert!(store
        .restore_milestone(&id, &deleted.guard, Actor::user("cli"))
        .is_err());
    assert!(store
        .restore_milestone(&id, &blocked.guard, Actor::user("cli"))
        .is_err());
    assert!(store.list().unwrap().contains(&replacement));
    assert_eq!(store.history(Some(&b.id)).unwrap().len(), 2);
    store.remove_milestone(&id).unwrap();
    assert!(store.milestones().unwrap().is_empty());
}

#[test]
fn corrupt_or_rewritten_history_cannot_substitute_different_text_for_a_pinned_revision() {
    let (_root, store) = project();
    let (id, a, b) = pair(&store);
    let path = store.log_path(&a.id);
    let bytes = fs::read_to_string(&path).unwrap();
    fs::write(&path, bytes.replace("一月", "九月")).unwrap();
    assert_eq!(store.history(Some(&a.id)).unwrap()[1].entry.content, "九月");
    let preview = store.preview_milestone(&id).unwrap();
    assert_eq!(preview.items[0].status, "unavailable");
    assert!(preview.items[0].target.is_none() && !preview.restorable);
    fs::write(&path, b"[]").unwrap();
    let broken = store.preview_milestone(&id).unwrap();
    assert_eq!(broken.items[0].status, "unavailable");
    assert_eq!(broken.items[1].status, "changed");
    assert!(store
        .create_milestone("损坏", &[pick(&b), pick(&a)])
        .is_err());
    assert_eq!(store.milestones().unwrap().len(), 1);
    assert_eq!(store.history(Some(&b.id)).unwrap()[0].entry, b);
}

#[test]
fn legacy_capture_is_lazy_and_indices_are_project_scoped_and_fail_closed() {
    let (root, store) = project();
    let original = Entry {
        id: "old".into(),
        title: "历史".into(),
        content: "旧版".into(),
        updated_at: Utc::now(),
        source: "agent".into(),
    };
    let path = store.home.join("notes.json");
    let bytes = serde_json::to_vec(&[&original]).unwrap();
    fs::write(&path, &bytes).unwrap();
    let meta = store
        .create_milestone("  Before  ", &[pick(&original)])
        .unwrap();
    for name in ["BEFORE", "含\n换行", "密码=不存储"] {
        assert!(store.create_milestone(name, &[pick(&original)]).is_err());
    }
    assert!(store
        .create_milestone("重复", &[pick(&original), pick(&original)])
        .is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert!(!store.log_path(&original.id).exists());
    edit(&store, &original, "修订", "新版");
    let reopened = reopen(&root);
    let preview = reopened.preview_milestone(&meta.id).unwrap();
    assert!(preview.restorable && preview.items[0].version == 1);
    let (_other, second) = project();
    let foreign = second.home.join("milestones.json");
    fs::copy(store.home.join("milestones.json"), &foreign).unwrap();
    assert!(second.milestones().is_err());
    assert!(second.preview_milestone(&meta.id).is_err());
    fs::write(&foreign, b"{").unwrap();
    let own = second.save("属于本项目", "可继续写入", None).unwrap();
    assert!(second.create_milestone("保护", &[pick(&own)]).is_err());
    assert_eq!(fs::read(&foreign).unwrap(), b"{");
    assert_eq!(second.history(Some(&own.id)).unwrap().len(), 1);
}

#[test]
fn concurrent_restores_using_one_preview_commit_exactly_once() {
    let (root, store) = project();
    let (id, a, b) = pair(&store);
    let guard = store.preview_milestone(&id).unwrap().guard;
    let other = reopen(&root);
    let barrier = std::sync::Barrier::new(2);
    let apply = |memory: &ProjectMemory| {
        barrier.wait();
        memory
            .restore_milestone(&id, &guard, Actor::user("panel"))
            .is_ok()
    };
    let (x, y) = std::thread::scope(|s| {
        let thread = s.spawn(|| apply(&store));
        let right = apply(&other);
        (thread.join().unwrap(), right)
    });
    assert_ne!(x, y);
    for item in [a, b] {
        assert_eq!(store.history(Some(&item.id)).unwrap().len(), 3);
    }
}
