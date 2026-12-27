use super::*;
use crate::{
    project_memory::{Entry, MergeInput, ProposalInput, ReferenceKey},
    tests::RuntimeFixture,
};
use std::{fs, io::Write, path::PathBuf};

fn draft(note: &Entry, name: &str, body: &str) -> ProposalInput {
    ProposalInput {
        id: note.id.clone(),
        updated_at: note.updated_at.to_rfc3339(),
        name: name.into(),
        title: note.title.clone(),
        content: body.into(),
        proposal_id: None,
        version: None,
    }
}

fn file(store: &ProjectMemory, key: &str) -> PathBuf {
    let digest = Sha256::digest(key.as_bytes());
    store
        .home()
        .join("proposals")
        .join(format!("{digest:x}.jsonl"))
}

fn snapshot(store: &ProjectMemory) -> InboxSnapshot {
    let snapshot = store.inbox_snapshot().unwrap();
    assert_eq!(snapshot.revision, store.inbox_revision().unwrap());
    snapshot
}

#[test]
fn concurrent_drafts_use_real_previews_and_track_both_authors_without_bodies() {
    let f = RuntimeFixture::new(Default::default(), true);
    let store = &f.runtime.project_memory;
    let initial = snapshot(store);
    let note = store.save("色板", "原始正文\n浅底", None).unwrap();
    let before = snapshot(store);
    assert_ne!(initial.revision, before.revision);
    let mut actor = Actor::agent();
    actor.session_id = Some("worker".into());
    let mut input = draft(&note, "改色", "首稿正文\n浅底");
    input.title = "配色".into();
    let first = store.propose(input.clone(), actor.clone()).unwrap();
    let key = &first.proposals[0].id;
    let submitted = snapshot(store);
    assert_ne!(submitted.revision, before.revision);
    input.proposal_id = Some(key.clone());
    input.version = Some(1);
    input.content = "修订正文\n浅底".into();
    store.propose(input, Actor::user("panel")).unwrap();
    let next = snapshot(store);
    assert_ne!(next.revision, submitted.revision);
    let proposal = &next.proposals[0];
    assert_eq!(proposal.creator, actor);
    assert_eq!(proposal.author, Actor::user("panel"));
    assert_eq!((proposal.base_version, proposal.version), (1, 2));
    store
        .propose(draft(&note, "改底", "原始正文\n深底"), actor)
        .unwrap();
    store
        .save(
            "规范",
            "正式正文\n浅底",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    let changed = snapshot(store);
    assert_eq!(changed.notes[0].version, 2);
    assert_eq!(changed.proposals.len(), 2);
    let view = store.proposals(&note.id).unwrap();
    for p in &changed.proposals {
        let row = view.proposals.iter().find(|v| v.id == p.id).unwrap();
        assert_eq!(p.entry_id, note.id);
        assert_eq!(p.updated_at, row.versions[0].updated_at);
        assert_eq!(p.conflicts, row.preview.conflicts);
        assert_eq!(p.conflicts.is_empty(), p.name == "改底");
    }
    let encoded = serde_json::to_string(&changed).unwrap();
    assert!(!encoded.contains("正文"));
    let _: Vec<InboxProposal> =
        serde_json::from_value(serde_json::to_value(&changed.proposals).unwrap()).unwrap();
    store
        .discard_proposal(&note.id, key, 2, Actor::user("panel"))
        .unwrap();
    let closed = snapshot(store);
    assert_ne!(closed.revision, changed.revision);
    assert_eq!(closed.proposals.len(), 1);
}

#[test]
fn legacy_live_and_deleted_notes_are_distinguished_without_reading_unrelated_history() {
    let f = RuntimeFixture::new(Default::default(), true);
    let store = &f.runtime.project_memory;
    let legacy = Entry {
        id: "legacy".into(),
        title: "历史导入".into(),
        content: "私有内容".into(),
        source: "agent".into(),
        updated_at: Utc::now(),
    };
    let path = store.home().join("notes.json");
    let original = serde_json::to_vec(&[&legacy]).unwrap();
    fs::write(&path, &original).unwrap();
    assert_eq!(snapshot(store).notes[0].version, 1);
    assert_eq!(fs::read(&path).unwrap(), original);
    let unrelated = store.save("独立记录", "独立内容", None).unwrap();
    fs::write(store.log_path(&unrelated.id), b"broken").unwrap();
    store
        .propose(draft(&legacy, "备选", "改动"), Actor::user("panel"))
        .unwrap();
    store
        .delete(&legacy.id, &legacy.updated_at.to_rfc3339())
        .unwrap();
    let deleted = snapshot(store);
    assert!(deleted.warnings.is_empty());
    assert!(deleted.proposals.is_empty());
    assert_eq!(deleted.notes.len(), 2);
    let item = deleted.notes.iter().find(|n| n.deleted).unwrap();
    assert_eq!(item.id, legacy.id);
    assert_eq!(item.title, legacy.title);
    assert_eq!(item.version, 2);
    let restored = store
        .rollback(
            &item.id,
            1,
            &item.updated_at.to_rfc3339(),
            Actor::user("panel"),
        )
        .unwrap();
    let live = snapshot(store);
    assert!(live.notes.iter().all(|n| !n.deleted));
    assert_eq!(live.proposals.len(), 1);
    store
        .delete(&item.id, &restored.updated_at.to_rfc3339())
        .unwrap();
    let latest = snapshot(store)
        .notes
        .into_iter()
        .find(|n| n.deleted)
        .unwrap();
    store
        .purge(&item.id, &latest.updated_at.to_rfc3339())
        .unwrap();
    let purged = snapshot(store);
    assert_eq!(purged.notes.len(), 1);
    assert_eq!(purged.notes[0].id, unrelated.id);
}

#[test]
fn only_current_unresolved_review_findings_are_counted_once() {
    let f = RuntimeFixture::new(Default::default(), true);
    let store = &f.runtime.project_memory;
    let a = store.save("规格", "公开版", None).unwrap();
    let b = store.save("发布", "私测版", None).unwrap();
    let alias = store
        .save_as("别名", "公开版", None, Actor::agent())
        .unwrap();
    let conflict = Issue::new(Kind::Conflict, &a, Some(&b), "版本不一致".into());
    let merged = Issue::new(Kind::Merged, &alias, Some(&a), "相同".into());
    let initial = snapshot(store);
    let review = store
        .organize("first", vec![conflict.clone(), merged])
        .unwrap()
        .unwrap();
    let finding = snapshot(store);
    assert_ne!(finding.revision, initial.revision);
    assert_eq!(finding.issues.len(), 1);
    assert_eq!(finding.issues[0].id, conflict.id);
    let path = store.home().join("organization.json");
    let saved = fs::read(&path).unwrap();
    let mut ledger: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    ledger["review"]["issues"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!(conflict));
    fs::write(&path, serde_json::to_vec(&ledger).unwrap()).unwrap();
    assert_eq!(snapshot(store).issues.len(), 1);
    fs::write(&path, &saved).unwrap();
    store.dismiss(&conflict.id).unwrap();
    let dismissed = snapshot(store);
    assert!(dismissed.issues.is_empty());
    assert_ne!(dismissed.revision, finding.revision);
    assert!(review.issues.iter().any(|i| i.kind == Kind::Merged));
    fs::write(&path, saved).unwrap();
    store
        .save("规格", "新版本", Some((&a.id, &a.updated_at.to_rfc3339())))
        .unwrap();
    assert!(snapshot(store).issues.is_empty());
}

#[test]
fn partial_corruption_is_local_and_snapshots_do_not_recover_or_publish() {
    let f = RuntimeFixture::new(Default::default(), true);
    let store = &f.runtime.project_memory;
    let note = store.save("正式", "不可外传", None).unwrap();
    let a = store
        .propose(draft(&note, "一", "不可外传甲"), Actor::user("panel"))
        .unwrap();
    let b = store
        .propose(draft(&note, "二", "不可外传乙"), Actor::user("panel"))
        .unwrap();
    let broken = &a.proposals[0].id;
    let healthy = &b.proposals.iter().find(|p| p.id != *broken).unwrap().id;
    let removed = store.save("已删除", "不可外传丙", None).unwrap();
    store
        .delete(&removed.id, &removed.updated_at.to_rfc3339())
        .unwrap();
    let original = snapshot(store);
    fs::OpenOptions::new()
        .append(true)
        .open(file(store, healthy))
        .unwrap()
        .write_all(b"uncommitted")
        .unwrap();
    assert_eq!(snapshot(store).revision, original.revision);
    fs::write(file(store, broken), b"{broken").unwrap();
    fs::write(store.log_path(&removed.id), b"{broken").unwrap();
    assert_eq!(store.inbox_revision().unwrap(), original.revision);
    fs::write(
        store.home().join("organization.json"),
        b"api_key=PRIVATE_TEST_VALUE",
    )
    .unwrap();
    assert_ne!(store.inbox_revision().unwrap(), original.revision);
    let mut state = store.catalog().unwrap();
    state.retired_drafts.push("retired".into());
    state.pending_purge = Some("purge".into());
    let retired = file(store, "retired");
    let pending = store.log_path("purge");
    fs::write(&retired, b"retired").unwrap();
    fs::write(&pending, b"pending").unwrap();
    store.publish(&state).unwrap();
    let path = store.home().join("notes.json");
    let before = fs::read(&path).unwrap();
    let result = snapshot(store);
    assert_eq!(result.proposals.len(), 1);
    assert_eq!(&result.proposals[0].id, healthy);
    let scoped = store.proposal_by_id(&note.id, healthy).unwrap();
    assert_eq!(scoped.proposals.len(), 1);
    assert_eq!(&scoped.proposals[0].id, healthy);
    assert_eq!(result.notes.len(), 1);
    assert_eq!(result.warnings.len(), 3);
    let encoded = serde_json::to_string(&result).unwrap();
    for hidden in [
        "不可外传",
        "PRIVATE_TEST_VALUE",
        "broken",
        "jsonl",
        "project-memory",
    ] {
        assert!(!encoded.contains(hidden));
    }
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(retired.is_file() && pending.is_file());
}

#[test]
fn opening_one_draft_rechecks_identity_and_versions_and_ignores_a_broken_sibling() {
    let f = RuntimeFixture::new(Default::default(), true);
    let store = &f.runtime.project_memory;
    let note = store.save("流程", "开始\n校对", None).unwrap();
    let other = store.save("无关", "其他", None).unwrap();
    let user = Actor::user("panel");
    let good = store
        .propose(draft(&note, "复查", "开始\n审阅"), user.clone())
        .unwrap();
    let key = &good.proposals[0].id;
    let both = store
        .propose(draft(&note, "补充", "另一个版本"), user.clone())
        .unwrap();
    let sibling = &both.proposals.iter().find(|p| &p.id != key).unwrap().id;
    let scoped = store.proposal_by_id(&note.id, key).unwrap();
    assert_eq!(scoped.proposals.len(), 1);
    assert!(store.proposal_by_id(&other.id, key).is_err());
    assert!(store.proposal_by_id(&note.id, "missing").is_err());
    let mut amended = draft(&note, "复查", "开始\n联合审阅");
    amended.proposal_id = Some(key.clone());
    amended.version = Some(1);
    store.propose(amended, user.clone()).unwrap();
    let live = store
        .save(
            "流程",
            "准备\n校对",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    fs::write(file(store, sibling), b"api_key=PRIVATE_TEST_VALUE").unwrap();
    assert!(store.proposals(&note.id).is_err());
    let error = store.proposal_by_id(&note.id, sibling).unwrap_err();
    assert!(error.to_string().contains("无法读取"));
    assert!(!format!("{error:#}").contains("PRIVATE_TEST_VALUE"));
    let reopened = store.proposal_by_id(&note.id, key).unwrap();
    assert_eq!(reopened.current, live);
    assert_eq!(reopened.current_version, 2);
    let row = &reopened.proposals[0];
    assert_eq!(&row.id, key);
    assert_eq!(row.base_version, 1);
    assert_eq!(row.versions[0].version, 2);
    assert_eq!(row.preview.content, "准备\n联合审阅");
    store
        .merge_proposal(
            MergeInput {
                id: live.id.clone(),
                updated_at: live.updated_at.to_rfc3339(),
                proposal_id: key.clone(),
                version: row.versions[0].version,
                title: row.preview.title.clone(),
                content: row.preview.content.clone(),
            },
            user,
        )
        .unwrap();
    assert!(store.proposal_by_id(&note.id, key).is_err());
    assert!(file(store, sibling).is_file());
    let committed = store.history(Some(&note.id)).unwrap();
    assert_eq!(committed.len(), 3);
    assert_eq!(committed[0].entry.content, row.preview.content);
    assert_eq!(&committed[0].proposal.as_ref().unwrap().id, key);
}

#[test]
fn current_base_preview_survives_log_damage_but_writes_require_an_intact_history() {
    let f = RuntimeFixture::new(Default::default(), true);
    let store = &f.runtime.project_memory;
    let user = Actor::user("panel");
    let old = store.save("主题", "旧版", None).unwrap();
    let prior = store
        .propose(draft(&old, "旧草案", "蓝色"), user.clone())
        .unwrap();
    let current = store
        .save(
            "主题",
            "新版",
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap();
    let mut input = draft(&current, "新草案", "青色");
    let both = store.propose(input.clone(), user.clone()).unwrap();
    let row = both.proposals.iter().find(|p| p.base_version == 2).unwrap();
    let path = store.log_path(&current.id);
    let mut damaged = fs::read(&path).unwrap();
    damaged[0] = b'!';
    fs::write(&path, &damaged).unwrap();
    let before = snapshot(store);
    assert_eq!(before.proposals.len(), 1);
    assert_eq!(before.proposals[0].id, row.id);
    assert_eq!(before.warnings.len(), 1);
    assert!(store
        .proposal_by_id(&current.id, &prior.proposals[0].id)
        .is_err());
    let scoped = store.proposal_by_id(&current.id, &row.id).unwrap();
    assert_eq!(scoped.proposals[0].base.content, current.content);
    assert_eq!(scoped.proposals[0].preview.content, row.preview.content);
    let draft_path = file(store, &row.id);
    let original = fs::read(&draft_path).unwrap();
    input.proposal_id = Some(row.id.clone());
    input.version = Some(1);
    input.content = "绿色".into();
    assert!(store.propose(input, user.clone()).is_err());
    assert!(store
        .merge_proposal(
            MergeInput {
                id: current.id.clone(),
                updated_at: current.updated_at.to_rfc3339(),
                proposal_id: row.id.clone(),
                version: 1,
                title: row.preview.title.clone(),
                content: row.preview.content.clone(),
            },
            user,
        )
        .is_err());
    assert_eq!(store.inbox_revision().unwrap(), before.revision);
    assert_eq!(store.list().unwrap(), [current]);
    assert_eq!(fs::read(draft_path).unwrap(), original);
    assert_eq!(fs::read(path).unwrap(), damaged);
}

#[test]
fn delivery_scan_compares_official_revisions_without_finishing_pending_cleanup() {
    let f = RuntimeFixture::new(Default::default(), true);
    let store = &f.runtime.project_memory;
    let first = store.save("流程", "起稿", None).unwrap();
    store
        .propose(draft(&first, "待核对", "提案"), Actor::user("panel"))
        .unwrap();
    let second = store
        .save(
            "流程",
            "定稿",
            Some((&first.id, &first.updated_at.to_rfc3339())),
        )
        .unwrap();
    let mut state = store.catalog().unwrap();
    state.pending_purge = Some("removed".into());
    state.retired_drafts.push("closed".into());
    let pending = store.log_path("removed");
    let closed = file(store, "closed");
    fs::write(&pending, b"pending").unwrap();
    fs::write(&closed, b"closed").unwrap();
    store.publish(&state).unwrap();
    let prior = snapshot(store);
    let keys = [first, second].map(|entry| ReferenceKey {
        id: entry.id,
        updated_at: entry.updated_at,
    });
    let versions = store.delivery_versions(&keys).unwrap();
    let changed = &versions[&keys[0]];
    assert_eq!(changed.version, Some(1));
    assert_eq!(changed.current_version, Some(2));
    assert_eq!(changed.change, Some("memory_updated"));
    assert_eq!(changed.target.as_ref(), Some(&keys[1]));
    assert_eq!(versions[&keys[1]].change, None);
    assert_eq!(store.inbox_revision().unwrap(), prior.revision);
    assert!(pending.is_file() && closed.is_file());
}
