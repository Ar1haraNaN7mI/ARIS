use super::*;
use crate::{tests::RuntimeFixture, SessionSettings};

fn worker(team: &str) -> Actor {
    let mut actor = Actor::agent();
    actor.via = "team".into();
    actor.team_id = Some(team.into());
    actor.agent_id = Some("editor".into());
    actor.session_id = Some(format!("session-{team}"));
    actor
}
fn plan(notes: &[&Entry]) -> Plan {
    Plan {
        branch: "国内版".into(),
        peer: true,
        notes: notes
            .iter()
            .map(|n| Target {
                id: n.id.clone(),
                title: n.title.clone(),
                updated_at: n.updated_at.to_rfc3339(),
            })
            .collect(),
    }
}
fn input(note: &Entry, name: &str) -> ProposalInput {
    ProposalInput {
        id: note.id.clone(),
        updated_at: note.updated_at.to_rfc3339(),
        name: name.into(),
        title: note.title.clone(),
        content: format!("{name}改稿"),
        proposal_id: None,
        version: None,
    }
}
fn submit(s: &ProjectMemory, entry: &Entry, team: &str, name: &str) -> String {
    s.propose_in_branch(input(entry, name), worker(team), Some("国内版"))
        .unwrap()
        .proposals
        .into_iter()
        .find(|p| p.name == name)
        .unwrap()
        .id
}

#[test]
fn pending_and_merged_history_belong_to_the_original_team_only() {
    let f = RuntimeFixture::new(SessionSettings::default(), true);
    let s = &f.runtime.project_memory;
    let a = s.save("发布时间", "保密正文", None).unwrap();
    let b = s.save("币种", "美元", None).unwrap();
    let c = s.save("其他", "第三条", None).unwrap();
    let scope = plan(&[&a, &b]);
    let progress = || s.team_branch_progress("one", &scope).unwrap();
    submit(s, &a, "two", "同名分支另一个团队");
    submit(s, &c, "one", "范围之外");
    let id = submit(s, &a, "one", "排期");
    let view = progress();
    assert_eq!(view.other_drafts, 2);
    assert!(view.notes[1].drafts.is_empty());
    assert_eq!(view.notes[0].drafts.len(), 1);
    assert_eq!(view.notes[0].drafts[0].id, id);
    let mut edit = input(&a, "排期");
    edit.proposal_id = Some(id.clone());
    edit.version = Some(1);
    edit.content = "用户修订稿".into();
    s.propose(edit, Actor::user("panel")).unwrap();
    let view = progress();
    let versions = &view.notes[0].drafts[0].versions;
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].actor.kind, "user");
    assert_eq!(versions[1].actor.team_id.as_deref(), Some("one"));
    let preview = s.preview_branch("国内版").unwrap();
    let entries = preview
        .items
        .iter()
        .map(|p| super::super::branches::BranchResolution {
            id: p.current.id.clone(),
            title: p.current.title.clone(),
            content: "发布终稿".into(),
        })
        .collect();
    let result = s
        .merge_branch("国内版", &preview.guard, entries, Actor::user("panel"))
        .unwrap();
    let history = progress();
    assert_eq!(history.notes[0].drafts[0].merged_version, Some(2));
    assert_eq!(
        history.notes[0].drafts[0].branch_batch.as_ref(),
        Some(&result.batch)
    );
    assert_eq!(history.other_drafts, 0);
    let response = serde_json::to_string(&history).unwrap();
    for private in [
        "保密正文",
        "用户修订稿",
        "发布终稿",
        "另一个团队",
        "范围之外",
        "session-two",
    ] {
        assert!(!response.contains(private));
    }
    assert!(s.team_branch_progress("third", &scope).unwrap().notes[0]
        .drafts
        .is_empty());
}

#[test]
fn explicit_withdrawals_survive_reopening_other_teams_and_unrelated_edits() {
    let f = RuntimeFixture::new(SessionSettings::default(), true);
    let s = &f.runtime.project_memory;
    let a = s.save("支付", "正式原文", None).unwrap();
    let b = s.save("结算", "汇率", None).unwrap();
    let scope = plan(&[&a, &b]);
    let first = submit(s, &a, "one", "主动撤回");
    let second = submit(s, &b, "one", "调整范围");
    s.discard_proposal(&a.id, &first, 1, Actor::user("panel"))
        .unwrap();
    let mut moved = input(&b, "调整范围");
    moved.proposal_id = Some(second);
    moved.version = Some(1);
    s.propose_in_branch(moved, Actor::user("panel"), Some("其他版"))
        .unwrap();
    let reopened = ProjectMemory::open(&f.runtime.outer_home, &f.runtime.workspace_root).unwrap();
    let view = reopened.team_branch_progress("one", &scope).unwrap();
    assert!(view
        .notes
        .iter()
        .all(|n| n.state == "withdrawn" && n.drafts.is_empty()));
    let other = s.team_branch_progress("two", &scope).unwrap();
    assert!(other
        .notes
        .iter()
        .all(|n| n.state == "current" && n.drafts.is_empty()));
    assert!(!std::fs::read_to_string(s.home.join("notes.json"))
        .unwrap()
        .contains("主动撤回"));
    submit(s, &b, "one", "新投稿");
    let updated = s.team_branch_progress("one", &scope).unwrap();
    assert_eq!(updated.notes[1].drafts.len(), 1);
    assert_eq!(updated.notes[1].state, "current");
    s.delete(&a.id, &a.updated_at.to_rfc3339()).unwrap();
    assert_eq!(
        s.team_branch_progress("one", &scope).unwrap().notes[0].state,
        "deleted"
    );
    let when = s.history(Some(&a.id)).unwrap()[0]
        .entry
        .updated_at
        .to_rfc3339();
    s.purge(&a.id, &when).unwrap();
    assert!(!s.catalog().unwrap().withdrawals.contains_key(&a.id));
    assert_eq!(
        s.team_branch_progress("one", &scope).unwrap().notes[0].state,
        "unavailable"
    );
}

#[test]
fn damaged_or_changed_records_cannot_be_mistaken_for_missing_submissions() {
    let f = RuntimeFixture::new(SessionSettings::default(), true);
    let s = &f.runtime.project_memory;
    let a = s.save("口径", "版本一", None).unwrap();
    let b = s.save("单位", "单位一", None).unwrap();
    let c = s.save("待交", "未改", None).unwrap();
    let scope = plan(&[&b, &c, &a]);
    let key = submit(s, &a, "one", "一稿");
    std::fs::write(s.draft_path(&key), b"truncated").unwrap();
    s.save("单位", "单位二", Some((&b.id, &b.updated_at.to_rfc3339())))
        .unwrap();
    let read = s.team_branch_progress("one", &scope).unwrap();
    assert_eq!(
        read.notes.iter().map(|n| n.state).collect::<Vec<_>>(),
        ["changed", "current", "unavailable"]
    );
    assert!(read.notes[1].drafts.is_empty());
}
