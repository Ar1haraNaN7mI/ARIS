use super::*;
use crate::{
    project_memory::{Actor, Issue, RecallQuery, RecallReason},
    tests::RuntimeFixture,
};
use chrono::Duration;
use serde_json::json;

fn policy(store: &ProjectMemory) -> RecallPolicy {
    store.policy_snapshot().unwrap().2
}

fn state(store: &ProjectMemory, entry: &Entry) -> RecallState {
    policy(store)
        .items
        .into_iter()
        .find(|r| r.id == entry.id)
        .unwrap()
}

fn mode(entry: &Entry, mode: RecallMode) -> RecallChange {
    RecallChange::Mode {
        id: entry.id.clone(),
        updated_at: entry.updated_at,
        mode,
    }
}

fn change(store: &ProjectMemory, edit: RecallChange) {
    let revision = policy(store).revision;
    store.set_recall_policy(&revision, edit).unwrap();
}

fn key(entry: &Entry) -> ReferenceKey {
    ReferenceKey {
        id: entry.id.clone(),
        updated_at: entry.updated_at,
    }
}

fn legacy(store: &ProjectMemory, entries: &[Entry]) {
    fs::write(
        store.home().join("notes.json"),
        serde_json::to_vec(entries).unwrap(),
    )
    .unwrap();
}

fn row(id: &str, source: &str, title: &str, days: i64) -> Entry {
    Entry {
        id: id.into(),
        source: source.into(),
        title: title.into(),
        content: format!("private body {id}"),
        updated_at: Utc::now() - Duration::days(days),
    }
}

#[test]
fn pinned_notes_are_additive_and_bound_to_the_approved_text() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let pinned = store.put("用语", "采用主动语态", None, "agent").unwrap();
    for n in 0..14 {
        store.save(&format!("仓库安排 {n}"), "按时", None).unwrap();
    }
    let file = store.home().join("notes.json");
    let original = fs::read(&file).unwrap();
    let history = store.history(Some(&pinned.id)).unwrap();
    change(store, mode(&pinned, RecallMode::Pinned));
    let request = RecallQuery::plain("仓库安排");
    let preview = rt.preview_recall(&request).unwrap();
    assert_eq!(preview.items.len(), 13);
    assert_eq!(preview.items[0].id, pinned.id);
    assert_eq!(preview.items[0].reasons, [RecallReason::Pinned]);
    let sent = rt.project_context_for(&request);
    assert_eq!(sent["entries"][0], json!(pinned));
    assert_eq!(
        sent["entries"].as_array().unwrap().len(),
        preview.items.len()
    );
    assert!(!sent.to_string().contains("pinned"));
    assert_eq!(store.history(Some(&pinned.id)).unwrap(), history);
    assert_eq!(fs::read(&file).unwrap(), original);
    let updated = store
        .save(
            &pinned.title,
            "采用完整段落",
            Some((&pinned.id, &pinned.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert_eq!(state(store, &updated).mode, RecallMode::Auto);
    assert!(!rt
        .project_context_for(&request)
        .to_string()
        .contains(&pinned.id));
    let original = store
        .rollback(
            &updated.id,
            1,
            &updated.updated_at.to_rfc3339(),
            Actor::user("panel"),
        )
        .unwrap();
    assert_eq!(state(store, &original).mode, RecallMode::Auto);
}

#[test]
fn search_only_blocks_automatic_lookup_and_review_but_not_explicit_lookups_or_bound_refreshes() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let note = store.save("航运报价", "仅在需要时检索", None).unwrap();
    change(store, mode(&note, RecallMode::SearchOnly));
    for text in ["", "航运报价", note.id.as_str(), "unrelated"] {
        let query = RecallQuery::plain(text);
        let preview = rt.preview_recall(&query).unwrap();
        assert!(preview.enabled && preview.total == 0 && preview.items.is_empty());
        assert!(!rt.project_context(text).to_string().contains(&note.title));
        assert!(store.review_batch(text).unwrap().is_empty());
    }
    assert_eq!(
        store.recall("航运", true).unwrap()["entries"],
        json!([note])
    );
    assert_eq!(store.search("航运").unwrap(), [note.clone()]);
    let required = store
        .recall_for_task(&RecallQuery::plain("核对"), &[key(&note)])
        .unwrap();
    assert_eq!(required["entries"], json!([note]));
    assert_eq!(required["recheck_versions"], json!([key(&note)]));
    let edited = store
        .save(
            &note.title,
            "新费用",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert_eq!(state(store, &edited).mode, RecallMode::SearchOnly);
    assert!(store
        .recall_for_task(&RecallQuery::plain("核对"), &[key(&note)])
        .is_err());
    store
        .delete(&edited.id, &edited.updated_at.to_rfc3339())
        .unwrap();
    assert!(policy(store).items.is_empty());
    let tomb = store.history(Some(&edited.id)).unwrap().remove(0);
    let restored = store
        .rollback(
            &note.id,
            1,
            &tomb.entry.updated_at.to_rfc3339(),
            Actor::user("cli"),
        )
        .unwrap();
    assert_eq!(state(store, &restored).mode, RecallMode::SearchOnly);
    store
        .delete(&restored.id, &restored.updated_at.to_rfc3339())
        .unwrap();
    let tomb = store.history(Some(&restored.id)).unwrap().remove(0);
    store
        .purge(&restored.id, &tomb.entry.updated_at.to_rfc3339())
        .unwrap();
    assert!(!fs::read_to_string(store.preferences_path())
        .unwrap()
        .contains(&note.id));
    let again = store.save(&note.title, "另一个版本", None).unwrap();
    assert_eq!(state(store, &again).mode, RecallMode::Auto);
}

#[test]
fn dormancy_only_removes_old_automatic_context_and_direct_matches_can_reactivate_it() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let old = row("rule", "agent", "退款规定", 91);
    let manual = row("human", "user", "版式尺寸", 800);
    let active = row("active", "agent", "工作目标", 3);
    legacy(store, &[active.clone(), old.clone(), manual.clone()]);
    let initial = policy(store);
    assert_eq!(initial.fade_days, 90);
    assert!(state(store, &old).faded);
    assert!(!state(store, &manual).faded && !state(store, &active).faded);
    for q in [
        RecallQuery::plain(""),
        RecallQuery::plain("其他"),
        RecallQuery::admin("继续", "退款规定"),
    ] {
        let preview = rt.preview_recall(&q).unwrap();
        assert!(preview.items.iter().all(|i| i.id != old.id));
        assert!(!rt
            .project_context_for(&q)
            .to_string()
            .contains(&old.content));
    }
    let query = RecallQuery::plain("refund");
    let preview = rt.preview_recall(&query).unwrap();
    assert_eq!(preview.items.len(), 1);
    assert_eq!(preview.items[0].id, old.id);
    assert!(preview.items[0].reasons.contains(&RecallReason::Recalled));
    assert_eq!(rt.project_context_for(&query)["entries"], json!([old]));
    assert!(!store.preferences_path().exists());
    let last = Utc::now() - Duration::days(1);
    store
        .record_recall_use(&[key(&old), key(&old), key(&manual)], last)
        .unwrap();
    store
        .record_recall_use(&[key(&old)], last - Duration::days(1))
        .unwrap();
    assert_eq!(state(store, &old).last_used_at, Some(last));
    assert!(!state(store, &old).faded);
    assert_eq!(state(store, &manual).last_used_at, None);
    assert_eq!(policy(store).revision, initial.revision);
    let raw = fs::read_to_string(store.preferences_path()).unwrap();
    assert!(
        !raw.contains(&old.title) && !raw.contains("private body") && !raw.contains(&manual.id)
    );
    store
        .set_recall_policy(&initial.revision, RecallChange::Fade { fade_days: 1 })
        .unwrap();
    assert!(state(store, &old).faded);
    change(store, RecallChange::Fade { fade_days: 0 });
    assert!(!state(store, &old).faded);
    assert!(rt.project_context("").to_string().contains(&manual.content));
    change(
        store,
        RecallChange::Fade {
            fade_days: u32::MAX,
        },
    );
    assert!(!state(store, &old).faded);
}

#[test]
fn activity_and_preferences_are_isolated_between_projects_and_do_not_follow_an_edit() {
    let a = RuntimeFixture::new(Default::default(), true);
    let b = RuntimeFixture::new(Default::default(), true);
    let first = &a.runtime.project_memory;
    let second = &b.runtime.project_memory;
    let old = row("same", "agent", "发货日期", 100);
    legacy(first, std::slice::from_ref(&old));
    legacy(second, std::slice::from_ref(&old));
    let initial = policy(first).revision;
    assert_ne!(initial, policy(second).revision);
    assert!(second
        .set_recall_policy(&initial, mode(&old, RecallMode::Pinned))
        .is_err());
    let other = ProjectMemory::open(&a.runtime.outer_home, &a.runtime.workspace_root).unwrap();
    change(&other, mode(&old, RecallMode::Pinned));
    assert!(first
        .set_recall_policy(&initial, RecallChange::Fade { fade_days: 1 })
        .is_err());
    let current = policy(first).revision;
    first.record_recall_use(&[key(&old)], Utc::now()).unwrap();
    assert_eq!(policy(&other).revision, current);
    assert!(state(first, &old).last_used_at.is_some());
    assert_eq!(state(second, &old).last_used_at, None);
    assert!(state(second, &old).faded);
    let edit = other
        .put(
            &old.title,
            "前移",
            Some((&old.id, &old.updated_at.to_rfc3339())),
            "agent",
        )
        .unwrap();
    assert!(first
        .set_recall_policy(&current, mode(&old, RecallMode::SearchOnly))
        .is_err());
    first.record_recall_use(&[key(&old)], Utc::now()).unwrap();
    assert_eq!(state(first, &edit).last_used_at, None);
    assert_eq!(state(first, &edit).mode, RecallMode::Auto);
    assert_eq!(policy(first).fade_days, 90);
}

#[test]
fn conflict_suspends_a_pin_and_merged_titles_cannot_bypass_suppression() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let rule = store.put("运费金额", "三元", None, "agent").unwrap();
    let official = store.save("计费标准", "本月四元", None).unwrap();
    change(store, mode(&rule, RecallMode::Pinned));
    let conflict = Issue::new(Kind::Conflict, &rule, Some(&official), "不同".into());
    store.organize("conflict", vec![conflict.clone()]).unwrap();
    assert!(state(store, &rule).blocked && state(store, &official).blocked);
    assert_eq!(state(store, &rule).mode, RecallMode::Pinned);
    assert!(!rt
        .project_context("运费金额")
        .to_string()
        .contains(&rule.id));
    assert!(store
        .set_recall_policy(&policy(store).revision, mode(&official, RecallMode::Pinned))
        .is_err());
    store.record_recall_use(&[key(&rule)], Utc::now()).unwrap();
    assert!(state(store, &rule).last_used_at.is_none());
    store.dismiss(&conflict.id).unwrap();
    assert!(rt
        .preview_recall(&RecallQuery::plain("无关"))
        .unwrap()
        .items
        .iter()
        .any(|i| i.id == rule.id && i.reasons.contains(&RecallReason::Pinned)));
    let alias = store.put("替代名称", "另一个表述", None, "agent").unwrap();
    store
        .organize(
            "merge",
            vec![Issue::new(
                Kind::Merged,
                &alias,
                Some(&official),
                "同义".into(),
            )],
        )
        .unwrap();
    assert!(state(store, &alias).blocked);
    change(store, mode(&official, RecallMode::SearchOnly));
    assert!(!rt
        .project_context("替代名称")
        .to_string()
        .contains(&official.id));
    assert_eq!(
        store.recall("替代名称", true).unwrap()["entries"][0]["id"],
        official.id
    );
}

#[test]
fn invalid_private_settings_do_not_reveal_hidden_text_or_erase_original_notes() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let note = store.save("约定", "应保留原文", None).unwrap();
    let old = policy(store).revision;
    fs::write(store.preferences_path(), b"{").unwrap();
    assert!(rt.preview_recall(&RecallQuery::plain(&note.title)).is_err());
    assert!(rt.project_context(&note.title).get("error").is_some());
    assert!(store
        .set_recall_policy(&old, mode(&note, RecallMode::Pinned))
        .is_err());
    assert_eq!(fs::read(store.preferences_path()).unwrap(), b"{");
    assert_eq!(store.review_snapshot().unwrap().0, [note]);
    assert!(store.save("仍可编辑", "原记录", None).is_ok());
}

#[test]
fn read_only_inspection_leaves_an_untouched_workspace_empty() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let folder = rt.workspace_root.join("untouched");
    fs::create_dir(&folder).unwrap();
    let memory = ProjectMemory::for_inspection(&rt.outer_home, &folder).unwrap();
    assert_eq!(policy(&memory).fade_days, 90);
    assert!(!memory.home().exists());
    change(&memory, RecallChange::Fade { fade_days: 30 });
    assert_eq!(policy(&memory).fade_days, 30);
    assert!(!memory.home().join("notes.json").exists());
}
