use super::*;
use crate::{
    project_memory::{RecallChange, RecallMode},
    tests::RuntimeFixture,
};
use std::fs;

fn note(store: &ProjectMemory) -> (Entry, Entry, PartialPreview) {
    let mut author = Actor::agent();
    author.session_id = Some("original-session".into());
    let older = store
        .save_as("旧标题", "预算 10\r\n范围不变\r\n渠道甲", None, author)
        .unwrap();
    let current = store
        .save_as(
            "新标题",
            "预算 20\r\n范围不变\r\n渠道乙",
            Some((&older.id, &older.updated_at.to_rfc3339())),
            Actor::agent(),
        )
        .unwrap();
    let preview = store
        .preview_partial(&current.id, 1, &current.updated_at.to_rfc3339())
        .unwrap();
    (older, current, preview)
}

fn apply(store: &ProjectMemory, p: &PartialPreview, title: bool, parts: &[usize]) -> Result<Entry> {
    store.restore_partial(
        &p.id,
        p.version,
        &p.updated_at.to_rfc3339(),
        &p.digest,
        title,
        parts,
        Actor::user("panel"),
    )
}

#[test]
fn restore_one_change_keeps_later_edits_and_original_credits_across_restart() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let store = &rt.project_memory;
    let (older, current, p) = note(store);
    let raw = || {
        (
            fs::read(store.home().join("notes.json")).unwrap(),
            fs::read(store.log_path(&p.id)).unwrap(),
        )
    };
    let before = raw();
    assert_eq!(
        p,
        store
            .preview_partial(&p.id, 1, &p.updated_at.to_rfc3339())
            .unwrap()
    );
    assert_eq!(before, raw());
    assert_eq!(
        p.segments.iter().filter_map(|s| s.part).collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!((p.base_version, p.version), (2, 1));
    assert_eq!(p.digest.len(), 64);
    let next = apply(store, &p, false, &[1]).unwrap();
    assert_eq!(next.content, "预算 10\r\n范围不变\r\n渠道乙");
    assert_eq!(next.title, current.title);
    assert_eq!(next.source, "user");
    assert!(store
        .save_as(
            "新标题",
            "擅改",
            Some((&p.id, &next.updated_at.to_rfc3339())),
            Actor::agent()
        )
        .is_err());

    let reopened = ProjectMemory::open(&rt.outer_home, &rt.workspace_root).unwrap();
    let history = reopened.history(Some(&p.id)).unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(
        history[0].partial_restore,
        Some(PartialRestore {
            from_version: 1,
            base_version: 2,
            title: false,
            parts: vec![1],
        })
    );
    assert_eq!(history[0].actor, Actor::user("panel"));
    assert_eq!(history[0].restored_from, None);
    assert_eq!(history[0].action, "edited");
    assert_eq!(history[1].entry, current);
    assert_eq!(history[2].entry, older);
    assert_eq!(
        history[2].actor.session_id.as_deref(),
        Some("original-session")
    );
    assert!(history[1..].iter().all(|v| v.partial_restore.is_none()));
    let undo = reopened
        .rollback(&p.id, 2, &next.updated_at.to_rfc3339(), Actor::user("cli"))
        .unwrap();
    assert_eq!(undo.content, current.content);
    let rows = reopened.timeline().unwrap().0;
    assert_eq!(rows[0].restored_from, Some(2));
    assert!(rows[0].partial_restore.is_none());
    assert_eq!(rows[1..], history);
}

#[test]
fn reject_wrong_target_stale_preview_foreign_workspace_and_non_user_writes() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let store = &rt.project_memory;
    let (_, current, p) = note(store);
    let stamp = current.updated_at.to_rfc3339();
    assert!(store.preview_partial(&p.id, 0, &stamp).is_err());
    assert!(store.preview_partial(&p.id, 2, &stamp).is_err());
    assert!(store
        .restore_partial(&p.id, 1, &stamp, &p.digest, false, &[1], Actor::agent())
        .is_err());
    for parts in [vec![], vec![0], vec![2, 2], vec![1, 3], vec![usize::MAX]] {
        assert!(apply(store, &p, false, &parts).is_err());
    }
    let mut forged = p.clone();
    forged.digest = "0".repeat(64);
    assert!(apply(store, &forged, true, &[]).is_err());

    // Even a byte-for-byte copy of the catalog and log has a different project binding.
    let path = rt.workspace_root.join("other");
    fs::create_dir_all(&path).unwrap();
    let other = ProjectMemory::open(&rt.outer_home, &path).unwrap();
    fs::create_dir_all(other.home().join("versions")).unwrap();
    fs::copy(
        store.home().join("notes.json"),
        other.home().join("notes.json"),
    )
    .unwrap();
    fs::copy(store.log_path(&p.id), other.log_path(&p.id)).unwrap();
    let foreign = other.preview_partial(&p.id, 1, &stamp).unwrap();
    assert_ne!(foreign.digest, p.digest);
    assert!(apply(&other, &p, false, &[1]).is_err());
    assert_eq!(store.history(None).unwrap().len(), 2);

    let changed = store
        .save("新标题", "其他会话的新内容", Some((&p.id, &stamp)))
        .unwrap();
    assert!(apply(store, &p, false, &[1]).is_err());
    assert!(store
        .restore_partial(
            &p.id,
            1,
            &changed.updated_at.to_rfc3339(),
            &p.digest,
            false,
            &[1],
            Actor::user("cli")
        )
        .is_err());
    let mut now = store
        .preview_partial(&p.id, 1, &changed.updated_at.to_rfc3339())
        .unwrap();
    now.version = 2;
    assert!(apply(store, &now, true, &[]).is_err());
    assert_eq!(store.list().unwrap(), [changed]);
}

#[test]
fn title_selection_respects_collisions_deleted_rows_and_user_preferences() {
    for mode in [RecallMode::Pinned, RecallMode::SearchOnly] {
        let f = RuntimeFixture::new(Default::default(), true);
        let store = &f.runtime.project_memory;
        let (old, current, p) = note(store);
        let policy = store.policy_snapshot().unwrap().2;
        store
            .set_recall_policy(
                &policy.revision,
                RecallChange::Mode {
                    id: p.id.clone(),
                    updated_at: p.updated_at,
                    mode,
                },
            )
            .unwrap();
        let occupied = store.save(&old.title, "同名记录", None).unwrap();
        assert!(apply(store, &p, true, &[]).is_err());
        store
            .delete(&occupied.id, &occupied.updated_at.to_rfc3339())
            .unwrap();
        let restored = apply(store, &p, true, &[]).unwrap();
        assert_eq!(restored.title, old.title);
        assert_eq!(restored.content, current.content);
        let policy = store.policy_snapshot().unwrap().2;
        assert_eq!(
            policy.items[0].mode,
            if mode == RecallMode::Pinned {
                RecallMode::Auto
            } else {
                mode
            }
        );
        let stamp = restored.updated_at.to_rfc3339();
        let next = store.preview_partial(&p.id, 1, &stamp).unwrap();
        assert!(apply(store, &next, true, &[1]).is_err());
        store.delete(&p.id, &stamp).unwrap();
        assert!(apply(store, &next, false, &[1]).is_err());
        let deleted = store.history(Some(&p.id)).unwrap()[0]
            .entry
            .updated_at
            .to_rfc3339();
        assert!(store.preview_partial(&p.id, 1, &deleted).is_err());
        let live = store
            .rollback(&p.id, 2, &deleted, Actor::user("panel"))
            .unwrap();
        assert!(store
            .preview_partial(&p.id, 4, &live.updated_at.to_rfc3339())
            .is_err());
        let complete = store
            .preview_partial(&p.id, 1, &live.updated_at.to_rfc3339())
            .unwrap();
        let entry = apply(store, &complete, true, &[2, 1]).unwrap();
        assert_eq!(entry.content, old.content);
        assert_eq!(
            store.history(Some(&p.id)).unwrap()[0]
                .partial_restore
                .as_ref()
                .unwrap()
                .parts,
            [1, 2]
        );
    }
}
