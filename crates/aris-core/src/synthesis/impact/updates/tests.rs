use super::*;
use crate::{
    project_memory::{MemoryTrace, ResultSource},
    tests::RuntimeFixture,
    Session, SessionSettings,
};
use chrono::Duration;
use serde_json::json;

#[test]
fn broken_review_ledger_is_visible_even_when_receipts_are_readable() {
    let f = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &f.runtime;
    let entry = rt.project_memory.save("月报", "按月汇总", None).unwrap();
    let mut chat = Session::with_id("review-reader".into());
    chat.cwd = Some(rt.workspace_root.to_string_lossy().into_owned());
    rt.sessions.insert(chat);
    let mut trace = MemoryTrace::from_context(&json!({"entries":[entry]}));
    trace.track_turn(&rt.project_memory, "review-reader", "round");
    let ledger = rt.project_memory.home().join("organization.json");
    std::fs::write(&ledger, "unreadable").unwrap();
    let report = memory_updates(rt).unwrap();
    assert_eq!(report.readers.len(), 1);
    assert!(report.incomplete);
    assert!(report.warnings.iter().any(|text| text.contains("复盘")));
    assert_eq!(std::fs::read_to_string(&ledger).unwrap(), "unreadable");
}

// Build a real plain-chat receipt, then vary the evidence and chronology.
fn fixture() -> (InboxNote, ImpactRow) {
    let f = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &f.runtime;
    let memory = &rt.project_memory;
    let entry = memory.save("统计方式", "按月", None).unwrap();
    let mut chat = Session::with_id("reader".into());
    chat.cwd = Some(rt.workspace_root.to_string_lossy().into_owned());
    rt.sessions.insert(chat);
    let mut trace = MemoryTrace::from_context(&json!({"entries":[entry]}));
    trace.track_turn(memory, "reader", "initial");
    let mut impact = memory
        .impact(&entry.id, &rt.sessions, &rt.workspace_outer)
        .unwrap();
    let mut first = impact.rows.pop().unwrap();
    first.active = false;
    first.assistant_id = Some("a".into());
    let note = InboxNote {
        id: entry.id,
        title: entry.title,
        version: 3,
        updated_at: entry.updated_at + Duration::milliseconds(1),
        deleted: false,
    };
    (note, first)
}

#[test]
fn receiving_new_context_does_not_displace_prior_search_and_citations() {
    let (mut note, mut first) = fixture();
    let mut latest = first.clone();
    latest.version = 3;
    latest.at += Duration::seconds(2);
    assert_eq!(summarize(&note, &[&first, &latest]).status, "provided");
    first.cited = true;
    let mut middle = first.clone();
    middle.version = 2;
    middle.cited = false;
    middle.at += Duration::seconds(1);
    let row = summarize(&note, &[&middle, &latest, &first]);
    assert_eq!(row.status, "pending");
    assert!(row.previous.unwrap().cited);
    assert_eq!(row.current.unwrap().version, 3);
    assert_eq!(row.latest.at, latest.at);
    latest.searched = true;
    assert_eq!(summarize(&note, &[&latest, &first]).status, "current");
    note.deleted = true;
    note.version = 4;
    let deleted = summarize(&note, &[&latest, &first]);
    assert_eq!(deleted.status, "deleted");
    assert!(deleted.current.is_none());
    assert_eq!(deleted.previous.unwrap().version, 3);
}

#[test]
fn indirect_mixed_and_direct_are_distinct_even_in_one_turn() {
    let (note, mut old) = fixture();
    old.via_results.push(ResultSource {
        result_id: "report".into(),
        ..Default::default()
    });
    old.provided = false;
    let mut head = old.clone();
    head.version = 3;
    assert_eq!(summarize(&note, &[&head, &old]).status, "mixed");
    head.at += Duration::nanoseconds(1);
    assert_eq!(summarize(&note, &[&head, &old]).status, "indirect");
    let mut cited = head.clone();
    cited.cited = true;
    cited.at += Duration::nanoseconds(1);
    assert_eq!(summarize(&note, &[&head, &cited, &old]).status, "current");
    old.at = cited.at + Duration::nanoseconds(1);
    let row = summarize(&note, &[&cited, &old]);
    assert_eq!(row.status, "mixed");
    assert!(row.current.unwrap().cited);
    assert_eq!(row.latest.version, 1);
    head.at = old.at + Duration::nanoseconds(1);
    let recheck = summarize(&note, &[&cited, &old, &head]);
    assert_eq!(recheck.status, "indirect");
    assert_eq!(recheck.current.unwrap().at, head.at);
    head.active = true;
    head.searched = true;
    let live = summarize(&note, &[&head, &old]);
    assert_eq!(live.status, "current");
    assert!(live.latest.active);
}

#[test]
fn repeated_receipts_collapse_per_session_only() {
    let (note, mut older) = fixture();
    older.searched = true;
    let mut replacement = older.clone();
    replacement.version = 3;
    replacement.source.session_id = "other".into();
    let mut empty = older.clone();
    empty.source.session_id = "unknown".into();
    empty.searched = false;
    empty.provided = false;
    let rows = readers(&note, &[older.clone(), older, replacement, empty]);
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|r| r.status == "current" && r.previous.is_none()));
    assert!(rows
        .iter()
        .any(|r| r.status == "pending" && r.current.is_none()));
}
