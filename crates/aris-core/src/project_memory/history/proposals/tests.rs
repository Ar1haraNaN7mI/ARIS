use super::*;
use crate::{tests::RuntimeFixture, SessionSettings};

fn user() -> Actor {
    Actor::user("panel")
}
fn agent(session: &str) -> Actor {
    let mut a = Actor::agent();
    a.session_id = Some(session.into());
    a
}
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
fn apply(view: &ProposalView, p: &Proposal) -> MergeInput {
    MergeInput {
        id: view.current.id.clone(),
        updated_at: view.current.updated_at.to_rfc3339(),
        proposal_id: p.id.clone(),
        version: p.versions[0].version,
        title: p.preview.title.clone(),
        content: p.preview.content.clone(),
    }
}

#[test]
fn parallel_branches_track_original_authors_and_keep_pending_edits_out_of_live_context() {
    let f = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &f.runtime;
    let s = &rt.project_memory;
    let note = s.save("项目规范", "天青色\n正式发布\n白底", None).unwrap();
    let ours = draft(&note, "设计", "青绿色\n正式发布\n白底");
    let other = draft(&note, "排版", "天青色\n正式发布\n深色底");
    let a = s.propose(ours.clone(), agent("a")).unwrap();
    let b = s.propose(other, agent("b")).unwrap();
    assert_eq!(b.proposals.len(), 2);
    let id = &note.id;
    assert_eq!(s.proposal_counts().unwrap()[id], 2);
    assert_eq!(s.history(Some(id)).unwrap().len(), 1);
    assert_eq!(s.list().unwrap(), [note.clone()]);
    assert!(!rt
        .project_context("项目规范")
        .to_string()
        .contains("青绿色"));
    assert!(!std::fs::read_to_string(s.home().join("notes.json"))
        .unwrap()
        .contains("深色底"));
    let p = &a.proposals[0];
    assert_eq!(
        s.propose(ours.clone(), agent("a")).unwrap().proposals.len(),
        2
    );
    assert!(s.propose(ours.clone(), agent("b")).is_err());
    let mut revised = ours;
    revised.proposal_id = Some(p.id.clone());
    revised.version = Some(1);
    revised.content = "湖蓝色\n正式发布\n白底".into();
    assert!(s.propose(revised.clone(), agent("b")).is_err());
    let changed = s.propose(revised.clone(), agent("a")).unwrap();
    let changed_p = changed
        .proposals
        .iter()
        .find(|item| item.id == p.id)
        .unwrap();
    assert!(s.propose(revised.clone(), agent("a")).is_err());
    assert!(s.merge_proposal(apply(&a, p), user()).is_err());
    assert!(s.discard_proposal(id, &p.id, 1, user()).is_err());
    assert!(s
        .merge_proposal(apply(&changed, changed_p), agent("a"))
        .is_err());
    let merged = s
        .merge_proposal(apply(&changed, changed_p), user())
        .unwrap();
    assert_eq!(merged.source, "user");
    assert_eq!(merged.content, "湖蓝色\n正式发布\n白底");
    assert!(s.propose(revised, agent("a")).is_err());
    assert!(!s.draft_path(&p.id).exists());
    let q = b.proposals.iter().find(|item| item.id != p.id).unwrap();
    assert!(s.merge_proposal(apply(&b, q), user()).is_err());
    let reopened = ProjectMemory::open(&rt.outer_home, &rt.workspace_root).unwrap();
    let view = reopened.proposals(id).unwrap();
    assert_eq!(view.current_version, 2);
    assert_eq!(view.proposals.len(), 1);
    let q = &view.proposals[0];
    assert!(q.preview.conflicts.is_empty());
    assert_eq!(q.preview.content, "湖蓝色\n正式发布\n深色底");
    let second = reopened.merge_proposal(apply(&view, q), user()).unwrap();
    assert!(s.proposals(id).unwrap().proposals.is_empty());
    let history = s.history(Some(id)).unwrap();
    assert_eq!(history.len(), 3);
    let origin = history[0].proposal.as_ref().unwrap();
    assert_eq!(origin.author.session_id.as_deref(), Some("b"));
    assert!(origin.adjusted);
    assert_eq!(origin.base_version, 1);
    assert_eq!(history[0].actor, user());
    let first = history[1].proposal.as_ref().unwrap();
    assert!(!first.adjusted);
    assert_eq!(first.creator.session_id.as_deref(), Some("a"));
    assert_eq!(first.versions[1].content, "青绿色\n正式发布\n白底");
    assert_eq!(
        s.rollback(id, 1, &second.updated_at.to_rfc3339(), user())
            .unwrap()
            .content,
        note.content
    );
    assert_eq!(
        s.history(Some(id)).unwrap()[1].proposal.as_ref(),
        Some(origin)
    );
}

#[test]
fn stale_or_conflicting_edits_remain_reviewable_and_user_edits_stay_protected() {
    let f = RuntimeFixture::new(Default::default(), true);
    let s = &f.runtime.project_memory;
    let note = s.save("颜色", "蓝", None).unwrap();
    let mut d = draft(&note, "主题", "绿");
    d.title = "主题色".into();
    let v = s.propose(d.clone(), agent("a")).unwrap();
    let pid = &v.proposals[0].id;
    let id = &note.id;
    let updated = s.save("首选颜色", "红", Some((id, &d.updated_at))).unwrap();
    let v = s.proposals(id).unwrap();
    let p = &v.proposals[0];
    assert_eq!(p.preview.conflicts, ["title", "content"]);
    assert_eq!(p.preview.content, "红");
    assert!(s.merge_proposal(apply(&v, p), user()).is_err());
    d.proposal_id = Some(pid.clone());
    d.version = Some(1);
    d.content = "紫".into();
    assert!(s.propose(d.clone(), user()).is_err());
    d.updated_at = updated.updated_at.to_rfc3339();
    let v = s.propose(d.clone(), user()).unwrap();
    d.version = Some(2);
    d.content = "黑".into();
    assert!(s.propose(d, agent("a")).is_err());
    assert!(s.discard_proposal(id, pid, 2, agent("a")).is_err());
    s.save("占用标题", "其他", None).unwrap();
    let mut input = apply(&v, &v.proposals[0]);
    input.title = "占用标题".into();
    assert!(s.merge_proposal(input, user()).is_err());
    let mut input = apply(&v, &v.proposals[0]);
    input.content = "用户整合".into();
    let final_note = s.merge_proposal(input, user()).unwrap();
    assert_eq!(final_note.content, "用户整合");
    let origin = s.history(Some(id)).unwrap()[0].proposal.clone().unwrap();
    assert_eq!(origin.creator.kind, "agent");
    assert_eq!(origin.author.kind, "user");
    assert!(origin.adjusted);
}

#[test]
fn deleted_notes_hide_drafts_and_purge_cleans_only_their_files() {
    let f = RuntimeFixture::new(Default::default(), true);
    let s = &f.runtime.project_memory;
    let a = s.save("A", "主稿", None).unwrap();
    let b = s.save("B", "主稿", None).unwrap();
    let av = s.propose(draft(&a, "备选", "另一方案"), user()).unwrap();
    let bv = s.propose(draft(&b, "备选", "保留方案"), user()).unwrap();
    let file = s.draft_path(&av.proposals[0].id);
    assert!(s
        .discard_proposal(&b.id, &av.proposals[0].id, 1, user())
        .is_err());
    s.delete(&a.id, &a.updated_at.to_rfc3339()).unwrap();
    assert!(s.proposals(&a.id).is_err());
    assert!(!s.proposal_counts().unwrap().contains_key(&a.id));
    let stamp = s.history(Some(&a.id)).unwrap()[0].entry.updated_at;
    s.purge(&a.id, &stamp.to_rfc3339()).unwrap();
    assert!(!file.exists());
    let q = &bv.proposals[0].id;
    assert!(s.draft_path(q).exists());
    s.discard_proposal(&b.id, q, 1, user()).unwrap();
    assert!(!s.draft_path(q).exists());
    assert_eq!(s.history(Some(&b.id)).unwrap().len(), 1);
}

#[test]
fn private_or_incomplete_drafts_never_advance_the_note() {
    use std::io::Write;
    let f = RuntimeFixture::new(Default::default(), true);
    let s = &f.runtime.project_memory;
    let a = s.save("A", "主稿", None).unwrap();
    assert!(s
        .propose(draft(&a, "不保存", "api_key=redacted"), user())
        .is_err());
    let mut d = draft(&a, "草稿", "第一版");
    let p = s.propose(d.clone(), agent("a")).unwrap();
    let key = &p.proposals[0].id;
    let path = s.draft_path(key);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(b"interrupted").unwrap();
    drop(file);
    d.version = Some(1);
    d.proposal_id = Some(key.clone());
    d.content = "第二版".into();
    let v = s.propose(d, agent("a")).unwrap();
    assert_eq!(v.proposals[0].versions.len(), 2);
    assert!(!std::fs::read_to_string(&path)
        .unwrap()
        .contains("interrupted"));
    std::fs::write(path, b"{").unwrap();
    assert!(s
        .merge_proposal(apply(&v, &v.proposals[0]), user())
        .is_err());
    assert_eq!(s.list().unwrap(), [a]);
}
