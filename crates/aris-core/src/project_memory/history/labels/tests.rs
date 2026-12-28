use super::*;
use crate::{
    project_memory::{Actor, Entry},
    tests::RuntimeFixture,
    SessionSettings,
};

fn label(store: &ProjectMemory, row: &Entry, version: u64, tags: &[&str]) -> Result<VersionLabel> {
    store.set_version_labels(
        &row.id,
        version,
        &row.updated_at.to_rfc3339(),
        &[],
        &tags.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
    )
}

#[test]
fn labels_are_private_per_revision_and_survive_restart_without_changing_recall() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let first = store.save("版本", "甲", None).unwrap();
    let second = store
        .save(
            "版本",
            "乙",
            Some((&first.id, &first.updated_at.to_rfc3339())),
        )
        .unwrap();
    let raw = || {
        (
            fs::read(store.home().join("notes.json")).unwrap(),
            fs::read(store.log_path(&first.id)).unwrap(),
        )
    };
    let before = raw();
    let history = store.history(None).unwrap();
    let a = label(store, &first, 1, &[" 上线前 ", "V1", "v1", "上线前"]).unwrap();
    assert_eq!(a.labels, ["上线前", "V1", "v1"]);
    let b = label(store, &second, 2, &["上线前"]).unwrap();
    assert_eq!(before, raw());
    assert_eq!(store.history(None).unwrap(), history);
    assert!(store.search("上线前").unwrap().is_empty());
    assert!(!serde_json::to_string(&store.list().unwrap())
        .unwrap()
        .contains("上线前"));
    let next = ProjectMemory::open(&rt.outer_home, &rt.workspace_root).unwrap();
    assert_eq!(
        next.version_labels(&history).unwrap().labels,
        [a.clone(), b.clone()]
    );
    assert_eq!(
        next.version_labels(&history[..1]).unwrap().labels,
        [b.clone()]
    );
    // A stale write from another process, including a stale removal, must not win.
    assert!(label(&next, &first, 1, &["覆盖"]).is_err());
    assert!(label(&next, &second, 1, &[]).is_err());
    assert!(label(&next, &first, 3, &[]).is_err());
    let restored = store
        .rollback(
            &first.id,
            1,
            &second.updated_at.to_rfc3339(),
            Actor::user("cli"),
        )
        .unwrap();
    assert_eq!(
        next.version_labels(&next.history(None).unwrap())
            .unwrap()
            .labels
            .len(),
        2
    );
    let c = label(store, &restored, 3, &["定稿"]).unwrap();
    next.set_version_labels(&first.id, 1, &first.updated_at.to_rfc3339(), &a.labels, &[])
        .unwrap();
    assert_eq!(
        store
            .version_labels(&store.history(None).unwrap())
            .unwrap()
            .labels,
        [b, c]
    );
    // A different workspace never sees bookmarks, even for identical history rows.
    let other = rt.workspace_root.join("another-project");
    fs::create_dir_all(&other).unwrap();
    let separate = ProjectMemory::open(&rt.outer_home, &other).unwrap();
    assert!(separate.version_labels(&history).unwrap().labels.is_empty());
    assert!(label(&separate, &first, 1, &["越界"]).is_err());
}

#[test]
fn labels_do_not_migrate_legacy_notes_and_never_accept_a_false_anchor() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let store = &fixture.runtime.project_memory;
    let old = Entry {
        id: "legacy".into(),
        title: "调研".into(),
        content: "正文".into(),
        source: "agent".into(),
        updated_at: Utc::now(),
    };
    let original = serde_json::to_vec(&[&old]).unwrap();
    let path = store.home().join("notes.json");
    fs::write(&path, &original).unwrap();
    for bad in [
        "  ",
        "x\ny",
        "x\u{2028}y",
        "api_key=sk-example-test-fixture-1234",
    ] {
        assert!(label(store, &old, 1, &[bad]).is_err());
    }
    let long = "项目".repeat(4096);
    let item = label(store, &old, 1, &[&long]).unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(!store.log_path(&old.id).exists());
    let mut mismatched = store.history(None).unwrap();
    mismatched[0].entry.updated_at += chrono::Duration::seconds(1);
    let report = store.version_labels(&mismatched).unwrap();
    assert!(report.labels.is_empty());
    assert_eq!(report.labels_unavailable, [old.id.clone()]);
    store
        .save_as(
            "调研",
            "更新",
            Some((&old.id, &old.updated_at.to_rfc3339())),
            Actor::agent(),
        )
        .unwrap();
    assert_eq!(
        store
            .version_labels(&store.history(None).unwrap())
            .unwrap()
            .labels,
        [item.clone()]
    );
    store
        .set_version_labels(&old.id, 1, &old.updated_at.to_rfc3339(), &item.labels, &[])
        .unwrap();
    assert!(!store.labels_path(&old.id).exists());
}

#[test]
fn damaged_labels_are_isolated_and_permanent_removal_cleans_even_broken_metadata() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let store = &fixture.runtime.project_memory;
    let first = store.save("价格", "甲", None).unwrap();
    let other = store.save("文案", "乙", None).unwrap();
    label(store, &first, 1, &["初稿"]).unwrap();
    let retained = label(store, &other, 1, &["上线"]).unwrap();
    store
        .delete(&first.id, &first.updated_at.to_rfc3339())
        .unwrap();
    let deleted = store.history(Some(&first.id)).unwrap()[0].entry.clone();
    assert!(label(store, &deleted, 2, &["删除记录"]).is_err());
    assert_eq!(
        store
            .version_labels(&store.timeline().unwrap().0)
            .unwrap()
            .labels
            .len(),
        2
    );
    let path = store.labels_path(&first.id);
    fs::write(&path, b"broken").unwrap();
    let labels = store.version_labels(&store.timeline().unwrap().0).unwrap();
    assert_eq!(labels.labels, [retained.clone()]);
    assert_eq!(labels.labels_unavailable, [first.id.clone()]);
    assert!(label(store, &first, 1, &["覆盖"]).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"broken");
    store
        .purge(&first.id, &deleted.updated_at.to_rfc3339())
        .unwrap();
    assert!(!path.exists());
    assert_eq!(
        store
            .version_labels(&store.history(None).unwrap())
            .unwrap()
            .labels,
        [retained]
    );
}

#[test]
fn racing_two_edits_of_one_version_commits_one_complete_label_set() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let store = &fixture.runtime.project_memory;
    let row = store.save("规格", "原文", None).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let save = |tag: &'static str| {
        barrier.wait();
        label(store, &row, 1, &[tag])
    };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| save("定稿"));
        let second = save("归档");
        assert_ne!(first.join().unwrap().is_ok(), second.is_ok());
    });
    let rows = store.history(None).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        store.version_labels(&rows).unwrap().labels[0].labels.len(),
        1
    );
}
