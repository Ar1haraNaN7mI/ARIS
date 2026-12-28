use super::*;
use crate::{tests::RuntimeFixture, SessionSettings};

fn setup() -> RuntimeFixture {
    RuntimeFixture::new(SessionSettings::default(), true)
}
fn user() -> Actor {
    Actor::user("panel")
}
fn worker(session: &str, team: &str) -> Actor {
    let mut actor = Actor::agent();
    actor.session_id = Some(session.into());
    actor.team_id = Some(team.into());
    actor
}
fn draft(note: &Entry, name: &str, text: &str) -> ProposalInput {
    ProposalInput {
        id: note.id.clone(),
        updated_at: note.updated_at.to_rfc3339(),
        name: name.into(),
        title: note.title.clone(),
        content: text.into(),
        proposal_id: None,
        version: None,
    }
}
fn revise(note: &Entry, proposal: &Proposal, text: &str) -> ProposalInput {
    let mut next = draft(note, &proposal.name, text);
    next.proposal_id = Some(proposal.id.clone());
    next.version = Some(proposal.versions[0].version);
    next
}
fn submit(store: &ProjectMemory, note: &Entry, branch: &str, name: &str, text: &str) {
    store
        .propose_in_branch(draft(note, name, text), worker(name, "team"), Some(branch))
        .unwrap();
}
fn clean(plan: &BranchPreview) -> Vec<BranchResolution> {
    fn auto(parts: &[MergePart]) -> String {
        assert!(parts.iter().all(|part| part.choices.is_empty()));
        parts.iter().map(|p| p.text.as_str()).collect()
    }
    plan.items
        .iter()
        .map(|item| BranchResolution {
            id: item.current.id.clone(),
            title: auto(&item.title),
            content: auto(&item.content),
        })
        .collect()
}
fn pair(store: &ProjectMemory) -> (Entry, Entry) {
    let a = store.save("统计", "签约\n按月\n美元", None).unwrap();
    let b = store.save("披露", "周四", None).unwrap();
    submit(store, &a, "发布", "财务", "到账\n按月\n美元");
    submit(store, &b, "发布", "编辑", "周五");
    (a, b)
}

#[test]
fn overlapping_branches_commit_one_batch_and_retain_the_unselected_versions() {
    let fixture = setup();
    let s = &fixture.runtime.project_memory;
    let (a, b) = pair(s);
    submit(s, &a, "发布", "币种", "签约\n按月\n人民币");
    submit(s, &a, "国外", "本地化", "签约\n按周\n美元");
    s.propose(draft(&b, "发布", "周六"), user()).unwrap();
    let list = s.branches().unwrap();
    assert_eq!(list.len(), 2);
    let branch = list.iter().find(|x| x.name == "发布").unwrap();
    assert_eq!((branch.count, branch.proposals, branch.deleted), (2, 3, 0));
    let plan = s.preview_branch("发布").unwrap();
    assert_eq!(plan.items.len(), 2);
    let mut choices = clean(&plan);
    assert_eq!(
        choices.iter().find(|r| r.id == a.id).unwrap().content,
        "到账\n按月\n人民币"
    );
    choices.reverse();
    let result = s
        .merge_branch("发布", &plan.guard, choices, user())
        .unwrap();
    assert_eq!(result.name, "发布");
    assert_eq!(result.entries.len(), 2);
    assert!(result.entries.iter().all(|e| e.source == "user"));
    for e in &result.entries {
        let rows = s.history(Some(&e.id)).unwrap();
        assert_eq!(rows.len(), 2);
        let origins: Vec<_> = rows[0].proposal.iter().chain(&rows[0].proposals).collect();
        assert_eq!(origins.len(), if e.id == a.id { 2 } else { 1 });
        for origin in origins {
            assert_eq!(origin.branch.as_deref(), Some("发布"));
            assert_eq!(origin.branch_batch.as_ref(), Some(&result.batch));
            assert_eq!(origin.versions.len(), 1);
            assert_eq!(origin.creator.kind, "agent");
        }
    }
    assert_eq!(s.branches().unwrap().len(), 1);
    assert_eq!(s.proposals(&b.id).unwrap().proposals[0].branch, None);
    let left = s.preview_branch("国外").unwrap();
    assert_eq!(clean(&left)[0].content, "到账\n按周\n人民币");
    assert!(s.preview_branch("发布").is_err());
    assert!(s
        .merge_branch("发布", &plan.guard, clean(&plan), user())
        .is_err());
}

#[test]
fn stale_head_draft_or_new_member_stops_the_whole_branch_even_across_processes() {
    let f = setup();
    let store = &f.runtime.project_memory;
    let other = ProjectMemory::open(&f.runtime.outer_home, &f.runtime.workspace_root).unwrap();
    let (a, b) = pair(store);
    let old = store.preview_branch("发布").unwrap();
    let c = other.save("时区", "UTC", None).unwrap();
    assert_eq!(old.guard, other.preview_branch("发布").unwrap().guard);
    submit(&other, &c, "发布", "海外", "UTC+8");
    assert!(store
        .merge_branch("发布", &old.guard, clean(&old), user())
        .is_err());
    let latest = store.preview_branch("发布").unwrap();
    let view = other.proposals(&b.id).unwrap();
    other
        .propose(
            revise(&b, &view.proposals[0], "周日"),
            worker("编辑", "team"),
        )
        .unwrap();
    let next = store.preview_branch("发布").unwrap();
    assert_ne!(latest.guard, next.guard);
    assert!(store
        .merge_branch("发布", &latest.guard, clean(&latest), user())
        .is_err());
    other
        .save(
            "统计",
            "签约\n每日\n美元",
            Some((&a.id, &a.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(store
        .merge_branch("发布", &next.guard, clean(&next), user())
        .is_err());
    assert_eq!(store.branches().unwrap()[0].proposals, 3);
    assert_eq!(store.history(Some(&b.id)).unwrap().len(), 1);
    assert_eq!(store.history(Some(&c.id)).unwrap().len(), 1);
}

#[test]
fn moving_an_existing_draft_preserves_prior_authorship_and_retires_old_approval() {
    let f = setup();
    let store = &f.runtime.project_memory;
    let a = store.save("标准", "初始", None).unwrap();
    let who = worker("alice", "team");
    let proposal = store
        .propose(draft(&a, "本地", "改版"), who.clone())
        .unwrap()
        .proposals
        .remove(0);
    let edit = revise(&a, &proposal, "改版");
    assert!(store
        .propose_in_branch(edit.clone(), who, Some("临时"))
        .is_err());
    let p = store
        .propose_in_branch(edit, user(), Some(" 新版 "))
        .unwrap()
        .proposals
        .remove(0);
    assert_eq!(p.branch.as_deref(), Some("新版"));
    assert_eq!(p.versions[0].version, 2);
    assert_eq!(p.versions[1].branch, None);
    assert_eq!(p.versions[1].actor.kind, "agent");
    let plan = store.preview_branch("新版").unwrap();
    let current = store
        .save("标准", "改版", Some((&a.id, &a.updated_at.to_rfc3339())))
        .unwrap();
    let new = store
        .propose_in_branch(revise(&current, &p, "改版"), user(), Some(""))
        .unwrap();
    assert_eq!(new.proposals[0].versions[0].version, 3);
    assert_eq!(new.proposals[0].versions[1].branch.as_deref(), Some("新版"));
    assert!(store.branches().unwrap().is_empty());
    assert!(store
        .merge_branch("新版", &plan.guard, clean(&plan), user())
        .is_err());
}

#[test]
fn invalid_resolution_duplicates_and_agents_leave_all_drafts_open_but_swaps_are_legal() {
    let f = setup();
    let store = &f.runtime.project_memory;
    let (a, b) = pair(store);
    store.save("锁定", "保留", None).unwrap();
    let plan = store.preview_branch("发布").unwrap();
    let data = clean(&plan);
    let merge = |choice| store.merge_branch("发布", &plan.guard, choice, user());
    assert!(store
        .merge_branch("发布", &plan.guard, data.clone(), worker("a", "team"))
        .is_err());
    assert!(merge(vec![data[0].clone()]).is_err());
    assert!(merge(vec![data[0].clone(), data[0].clone()]).is_err());
    let mut bad = data.clone();
    bad[0].title = "锁定".into();
    assert!(merge(bad).is_err());
    let mut bad = data.clone();
    bad[1].content = " ".into();
    assert!(merge(bad).is_err());
    assert_eq!(plan.guard, store.preview_branch("发布").unwrap().guard);
    let mut swap = data;
    for r in &mut swap {
        r.title = if r.id == a.id {
            b.title.clone()
        } else {
            a.title.clone()
        };
    }
    assert_eq!(merge(swap).unwrap().entries.len(), 2);
    assert_eq!(store.history(Some(&a.id)).unwrap()[0].entry.title, b.title);
}

#[test]
fn failed_append_after_one_item_preserves_the_entire_old_branch_and_can_retry() {
    let f = setup();
    let store = &f.runtime.project_memory;
    pair(store);
    let plan = store.preview_branch("发布").unwrap();
    let choices = clean(&plan);
    let guard = plan.guard.clone();
    let prior = store.list().unwrap();
    {
        let (_lock, mut state) = store.locked_catalog().unwrap();
        let first = plan.items[0].current.id.clone();
        state
            .heads
            .get_mut(&plan.items[1].current.id)
            .unwrap()
            .bytes += 8;
        assert!(store
            .stage_branch(&mut state, plan, choices.clone(), user())
            .is_err());
        assert_eq!(state.heads[&first].version, 2);
        assert_eq!(prior, store.list().unwrap());
    }
    assert_eq!(store.preview_branch("发布").unwrap().guard, guard);
    assert_eq!(
        store
            .merge_branch("发布", &guard, choices, user())
            .unwrap()
            .entries
            .len(),
        2
    );
    assert_eq!(store.history(None).unwrap().len(), 4);
}

#[test]
fn deleted_or_corrupt_members_never_become_partial_approvals() {
    let f = setup();
    let store = &f.runtime.project_memory;
    let (a, b) = pair(store);
    let plan = store.preview_branch("发布").unwrap();
    store.delete(&b.id, &b.updated_at.to_rfc3339()).unwrap();
    assert_eq!(store.branches().unwrap()[0].deleted, 1);
    assert!(store.preview_branch("发布").is_err());
    assert!(store
        .merge_branch("发布", &plan.guard, clean(&plan), user())
        .is_err());
    let tombstone = store.history(Some(&b.id)).unwrap().remove(0);
    store
        .purge(&b.id, &tombstone.entry.updated_at.to_rfc3339())
        .unwrap();
    assert!(store
        .merge_branch("发布", &plan.guard, clean(&plan), user())
        .is_err());
    assert_eq!(store.branches().unwrap()[0].count, 1);
    let path = store.draft_path(&store.proposals(&a.id).unwrap().proposals[0].id);
    std::fs::write(path, b"{}").unwrap();
    assert!(store.preview_branch("发布").is_err());
    assert_eq!(store.list().unwrap(), [a]);
}

#[test]
fn branch_index_exposes_only_teammate_version_pointers_and_skips_user_edits() {
    let f = setup();
    let store = &f.runtime.project_memory;
    let (a, b) = pair(store);
    let peer = worker("peer", "team");
    let branch = || store.branch_receipts(&peer, "发布").unwrap();
    assert_eq!(branch()["drafts"].as_array().unwrap().len(), 2);
    assert!(!branch().to_string().contains("到账"));
    assert_eq!(
        store
            .branch_receipts(&worker("peer", "other"), "发布")
            .unwrap()["drafts"],
        serde_json::json!([])
    );
    let edit = revise(&b, &store.proposals(&b.id).unwrap().proposals[0], "上午");
    store.propose(edit, user()).unwrap();
    assert_eq!(branch()["drafts"].as_array().unwrap().len(), 1);
    assert_eq!(branch()["drafts"][0]["id"], a.id);
    assert!(store
        .propose_in_branch(draft(&a, "密码", "更改"), peer, Some("password:private"))
        .is_err());
}
