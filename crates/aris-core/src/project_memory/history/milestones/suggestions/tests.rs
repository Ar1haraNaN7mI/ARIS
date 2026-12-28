use super::*;
use crate::{project_memory::CollaborationEvidence, tests::RuntimeFixture, SessionSettings};

fn fixture() -> RuntimeFixture {
    RuntimeFixture::new(SessionSettings::default(), true)
}

fn evidence() -> MilestoneEvidence {
    MilestoneEvidence {
        session_id: "session".into(),
        turn_id: "turn".into(),
        delivery: true,
        references: vec![],
        writes: vec![],
    }
}

fn cite(e: &Entry) -> MemoryReference {
    MemoryReference {
        id: e.id.clone(),
        updated_at: e.updated_at,
        provided: true,
        searched: false,
        cited: true,
        needs_confirmation: false,
        via_results: vec![],
    }
}

fn receipt(e: &Entry) -> ReferenceKey {
    ReferenceKey {
        id: e.id.clone(),
        updated_at: e.updated_at,
    }
}

fn actor() -> Actor {
    let mut actor = Actor::agent();
    actor.session_id = Some("session".into());
    actor.turn_id = Some("turn".into());
    actor
}

fn suggest(store: &ProjectMemory, turn: &MilestoneEvidence) -> Option<MilestoneSuggestion> {
    store
        .suggest_milestone(&key("review"), std::slice::from_ref(turn))
        .unwrap()
}

fn modify(store: &ProjectMemory, old: &Entry, text: &str, author: Actor) -> Entry {
    store
        .save_as(
            &old.title,
            text,
            Some((&old.id, &old.updated_at.to_rfc3339())),
            author,
        )
        .unwrap()
}

#[test]
fn late_review_preserves_historical_citation_and_never_changes_live_notes() {
    let f = fixture();
    let store = &f.runtime.project_memory;
    let note = store.save("保密标题", "保密原文", None).unwrap();
    let mut turn = evidence();
    turn.references.push(cite(&note));
    let other = modify(store, &note, "其他会话", Actor::user("panel"));
    let row = suggest(store, &turn).unwrap();
    assert_eq!(row.kind, "delivery");
    assert_eq!(suggest(store, &turn).unwrap(), row);
    let raw = fs::read_to_string(store.home.join(FILE)).unwrap();
    for field in [&note.id, &note.title, &note.content, &other.content] {
        assert!(!raw.contains(field.as_str()));
    }
    let preview = store.preview_suggestion(&row.id).unwrap();
    assert!(!preview.restorable);
    assert_eq!(preview.items[0].target.as_ref(), Some(&note));
    assert_eq!(preview.items[0].current.as_ref(), Some(&other));
    assert!(store.milestones().unwrap().is_empty());
    let live = modify(store, &other, "再次改写", Actor::user("panel"));
    assert!(store
        .accept_suggestion(&row.id, &preview.guard, "原稿")
        .is_err());
    let updated = store.preview_suggestion(&row.id).unwrap();
    let saved = store
        .accept_suggestion(&row.id, &updated.guard, "原稿")
        .unwrap();
    assert_eq!(saved.id, row.id);
    assert!(store
        .accept_suggestion(&row.id, &updated.guard, "复制")
        .is_err());
    assert!(store
        .restore_milestone(&row.id, &updated.guard, Actor::user("cli"))
        .is_err());
    assert_eq!(
        store.preview_milestone(&row.id).unwrap().items[0]
            .target
            .as_ref(),
        Some(&note)
    );
    assert_eq!(store.list().unwrap(), [live]);
    assert_eq!(store.history(None).unwrap().len(), 3);
    assert!(store.milestone_suggestions().unwrap().is_empty());
    store.remove_milestone(&saved.id).unwrap();
    assert!(suggest(store, &turn).is_none());
}

#[test]
fn pre_edit_group_keeps_each_predecessor_even_if_rewritten_again() {
    let f = fixture();
    let store = &f.runtime.project_memory;
    let a = store.save_as("甲", "甲一", None, Actor::agent()).unwrap();
    let b = store.save_as("乙", "乙一", None, Actor::agent()).unwrap();
    let a2 = modify(store, &a, "甲二", actor());
    let a3 = modify(store, &a2, "甲三", actor());
    let b2 = modify(store, &b, "乙二", actor());
    let c = store.save_as("丙", "本轮新增", None, actor()).unwrap();
    let mut turn = evidence();
    turn.delivery = false;
    turn.writes = [&b2, &a3, &a2, &c].map(receipt).into();
    let row = suggest(store, &turn).unwrap();
    assert_eq!(row.kind, "before_batch");
    assert_eq!(row.count, 2);
    let preview = store.preview_suggestion(&row.id).unwrap();
    assert!(preview
        .items
        .iter()
        .all(|i| i.version == 1 && i.status == "changed"));
    assert!(preview.items.iter().any(|i| i.target.as_ref() == Some(&a)));
    assert!(preview.items.iter().any(|i| i.target.as_ref() == Some(&b)));
    store.dismiss_suggestion(&row.id).unwrap();
    assert!(store
        .suggest_milestone(&key("next"), &[turn])
        .unwrap()
        .is_none());
    assert!(store.milestones().unwrap().is_empty());
}

#[test]
fn decision_requires_the_actual_receipt_author_and_turn() {
    let f = fixture();
    let store = &f.runtime.project_memory;
    let mut author = actor();
    author.evidence = Some(CollaborationEvidence {
        kind: "cowork_result".into(),
        tunnel_id: "tube".into(),
        message_id: "reply".into(),
        related_id: "call".into(),
        topic: "新协议".into(),
        from_name: "甲".into(),
        to_name: "乙".into(),
        at: Utc::now().to_rfc3339(),
    });
    let note = store.save_as("约定", "按月结算", None, author).unwrap();
    let mut turn = evidence();
    turn.delivery = false;
    turn.writes.push(receipt(&note));
    turn.turn_id = "later".into();
    assert!(suggest(store, &turn).is_none());
    turn.turn_id = "turn".into();
    turn.session_id = "other".into();
    assert!(suggest(store, &turn).is_none());
    turn.session_id = "session".into();
    let row = suggest(store, &turn).unwrap();
    assert_eq!(row.kind, "decision");
    let guard = store.preview_suggestion(&row.id).unwrap().guard;
    store
        .accept_suggestion(&row.id, &guard, "约定版本")
        .unwrap();
    store.clear_milestone_suggestions().unwrap();
    assert_eq!(store.milestones().unwrap().len(), 1);
    assert!(suggest(store, &turn).is_none());
    assert_eq!(store.list().unwrap(), [note]);
}

#[test]
fn ignore_passive_context_ambiguous_mentions_and_unconfirmed_results() {
    let f = fixture();
    let store = &f.runtime.project_memory;
    let a = store.save("命名", "内部代号", None).unwrap();
    let b = modify(store, &a, "公开名称", Actor::user("cli"));
    let mut turn = evidence();
    turn.references = vec![cite(&a), cite(&b)];
    assert!(suggest(store, &turn).is_none());
    turn.references.pop();
    turn.references[0].needs_confirmation = true;
    assert!(suggest(store, &turn).is_none());
    turn.references[0].needs_confirmation = false;
    turn.references[0].cited = false;
    assert!(suggest(store, &turn).is_none());
    turn.references[0].searched = true;
    let row = suggest(store, &turn).unwrap();
    assert_eq!(row.kind, "search");
    store.dismiss_suggestion(&row.id).unwrap();
    assert!(suggest(store, &turn).is_none());
    turn.references = vec![cite(&b)];
    assert!(suggest(store, &turn).is_some());
}

#[test]
fn purged_notes_are_not_replaced_by_title_or_saved_as_a_partial_group() {
    let f = fixture();
    let store = &f.runtime.project_memory;
    let a = store.save("主标题", "蓝色", None).unwrap();
    let b = store.save("副标题", "白色", None).unwrap();
    let mut turn = evidence();
    turn.delivery = false;
    turn.references = vec![cite(&a), cite(&b)];
    let row = suggest(store, &turn).unwrap();
    assert_eq!(row.kind, "citation");
    store.delete(&a.id, &a.updated_at.to_rfc3339()).unwrap();
    let preview = store.preview_suggestion(&row.id).unwrap();
    assert!(preview.items.iter().any(|i| i.status == "deleted"));
    let tombstone = store.history(Some(&a.id)).unwrap().remove(0);
    store
        .purge(&a.id, &tombstone.entry.updated_at.to_rfc3339())
        .unwrap();
    store.save("主标题", "紫色", None).unwrap();
    let missing = store.preview_suggestion(&row.id).unwrap();
    assert!(missing.items.iter().any(|i| i.status == "unavailable"));
    assert!(store
        .accept_suggestion(&row.id, &missing.guard, "残缺")
        .is_err());
    assert!(store.milestones().unwrap().is_empty());
    store.dismiss_suggestion(&row.id).unwrap();
}

#[test]
fn copied_or_unreadable_suggestions_cannot_block_manual_snapshots() {
    let f = fixture();
    let store = &f.runtime.project_memory;
    let mut turn = evidence();
    turn.writes = ["文件格式", "文件名"]
        .map(|title| receipt(&store.save_as(title, "约定内容", None, actor()).unwrap()))
        .into();
    let row = suggest(store, &turn).unwrap();
    assert_eq!(row.kind, "batch");
    let next = fixture();
    let other = &next.runtime.project_memory;
    fs::copy(store.home.join(FILE), other.home.join(FILE)).unwrap();
    assert!(other.preview_suggestion(&row.id).is_err());
    fs::write(other.home.join(FILE), b"{").unwrap();
    assert!(other.milestone_suggestions().is_err());
    let note = other.save("本项目", "本地设置", None).unwrap();
    let mark = other
        .create_milestone(
            "独立",
            &[MilestonePick {
                id: note.id,
                updated_at: note.updated_at,
            }],
        )
        .unwrap();
    other.clear_milestone_suggestions().unwrap();
    assert_eq!(other.milestones().unwrap(), [mark]);
    assert_eq!(store.milestone_suggestions().unwrap(), [row]);
}
