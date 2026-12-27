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

fn select(view: &ProposalView, names: &[&str]) -> JointSelection {
    JointSelection {
        id: view.current.id.clone(),
        updated_at: view.current.updated_at.to_rfc3339(),
        picks: names
            .iter()
            .map(|name| {
                let p = view.proposals.iter().find(|p| p.name == *name).unwrap();
                ProposalPick {
                    proposal_id: p.id.clone(),
                    version: p.versions[0].version,
                }
            })
            .collect(),
    }
}

fn assembled(parts: &[MergePart]) -> String {
    assert!(parts.iter().all(|p| p.choices.is_empty()));
    parts.iter().map(|p| p.text.as_str()).collect()
}

#[test]
fn one_publication_tracks_all_contributors_and_keeps_the_unselected_draft_and_rollback() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let s = &rt.project_memory;
    let note = s.save("月报", "月末\r\n本币\r\n销售", None).unwrap();
    let mut input = draft(&note, "日期", "签约日\r\n本币\r\n销售");
    let first = s.propose(input.clone(), agent("a")).unwrap();
    input.proposal_id = Some(first.proposals[0].id.clone());
    input.version = Some(1);
    input.content = "到账日\r\n本币\r\n销售".into();
    s.propose(input, agent("a")).unwrap();
    let mut second = draft(&note, "币种", "月末\r\n人民币\r\n销售");
    second.title = "国内月报".into();
    s.propose(second, agent("b")).unwrap();
    let view = s
        .propose(draft(&note, "范围", "月末\r\n本币\r\n退款"), agent("c"))
        .unwrap();
    let selection = select(&view, &["日期", "币种"]);
    let kept = select(&view, &["范围"]).picks.remove(0);
    let path = s.draft_path(&kept.proposal_id);
    let untouched = std::fs::read(&path).unwrap();
    let a = s.preview_proposals(&selection).unwrap();
    let b = s
        .preview_proposals(&select(&view, &["币种", "日期"]))
        .unwrap();
    assert_eq!(a.title, b.title);
    assert_eq!(a.content, b.content);
    assert_eq!(assembled(&a.content), "到账日\r\n人民币\r\n销售");
    assert_eq!(assembled(&a.title), "国内月报");
    assert_eq!(s.list().unwrap(), [note.clone()]);
    assert_eq!(s.history(Some(&note.id)).unwrap().len(), 1);
    assert_eq!(s.proposal_counts().unwrap()[&note.id], 3);
    assert!(s
        .merge_proposals(
            selection.clone(),
            assembled(&a.title),
            assembled(&a.content),
            agent("a")
        )
        .is_err());
    let merged = s
        .merge_proposals(
            selection.clone(),
            assembled(&a.title),
            assembled(&a.content),
            user(),
        )
        .unwrap();
    assert!(s
        .merge_proposals(
            selection,
            assembled(&a.title),
            assembled(&a.content),
            user()
        )
        .is_err());
    assert_eq!(std::fs::read(path).unwrap(), untouched);
    let reopened = ProjectMemory::open(&rt.outer_home, &rt.workspace_root).unwrap();
    let log = reopened.history(Some(&note.id)).unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].entry, merged);
    assert_eq!(log[0].actor, user());
    assert!(log[0].proposal.is_none());
    assert_eq!(log[0].proposals.len(), 2);
    let sources = &log[0].proposals;
    assert_eq!(sources[0].versions[1].content, "签约日\r\n本币\r\n销售");
    assert_eq!(sources[0].creator.session_id.as_deref(), Some("a"));
    assert_eq!(sources[1].author.session_id.as_deref(), Some("b"));
    assert_eq!(
        reopened.proposals(&note.id).unwrap().proposals[0].id,
        kept.proposal_id
    );
    assert_eq!(
        reopened
            .rollback(&note.id, 1, &merged.updated_at.to_rfc3339(), user())
            .unwrap()
            .content,
        note.content
    );
    assert_eq!(
        reopened.history(Some(&note.id)).unwrap()[1].proposals,
        *sources
    );
}

#[test]
fn conflicts_are_local_to_the_changed_span_and_duplicate_candidates_are_grouped() {
    let f = RuntimeFixture::new(Default::default(), true);
    let s = &f.runtime.project_memory;
    let note = s.save("口径", "日期\n币种\n范围\n状态", None).unwrap();
    for (name, date, currency, scope) in [
        ("甲", "到账日", "人民币", "范围"),
        ("乙", "签约日", "币种", "全店"),
        ("丙", "到账日", "币种", "范围"),
    ] {
        let mut d = draft(&note, name, &format!("{date}\n{currency}\n{scope}\n状态"));
        d.title = date.into();
        s.propose(d, agent(name)).unwrap();
    }
    let current = s
        .save(
            "统计口径",
            "日期\n币种\n范围\n已发布",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    let view = s.proposals(&note.id).unwrap();
    let picked = select(&view, &["甲", "乙", "丙"]);
    let preview = s.preview_proposals(&picked).unwrap();
    let reverse = s
        .preview_proposals(&select(&view, &["丙", "乙", "甲"]))
        .unwrap();
    assert_eq!(reverse.content, preview.content);
    assert_eq!(reverse.title, preview.title);
    assert_eq!(preview.title[0].text, current.title);
    assert_eq!(preview.title[0].choices.len(), 2);
    assert_eq!(preview.content.len(), 2);
    assert_eq!(preview.content[0].text, "日期\n");
    let options = &preview.content[0].choices;
    assert_eq!(options.len(), 2);
    assert_eq!(
        options
            .iter()
            .find(|c| c.text == "到账日\n")
            .unwrap()
            .proposal_ids
            .len(),
        2
    );
    assert_eq!(assembled(&preview.content[1..]), "人民币\n全店\n已发布");
    let final_text = "到账日\n人民币\n全店\n已发布";
    let saved = s
        .merge_proposals(picked, current.title, final_text.to_owned(), user())
        .unwrap();
    assert_eq!(saved.content, final_text);
    assert!(s.proposal_counts().unwrap().is_empty());
}

#[test]
fn different_bases_project_independent_edits_onto_the_current_version() {
    let f = RuntimeFixture::new(Default::default(), true);
    let s = &f.runtime.project_memory;
    let a = s.save("规范", "白色\n日\n甲", None).unwrap();
    s.propose(draft(&a, "色彩", "天青\n日\n甲"), agent("a"))
        .unwrap();
    let b = s
        .save(
            "规范",
            "白色\n周\n甲",
            Some((&a.id, &a.updated_at.to_rfc3339())),
        )
        .unwrap();
    let view = s
        .propose(draft(&b, "签名", "白色\n周\n乙"), agent("b"))
        .unwrap();
    let pick = select(&view, &["签名", "色彩"]);
    let preview = s.preview_proposals(&pick).unwrap();
    assert_eq!(assembled(&preview.content), "天青\n周\n乙");
    s.save(
        "规范",
        "绿色\n周\n甲",
        Some((&a.id, &b.updated_at.to_rfc3339())),
    )
    .unwrap();
    assert!(s
        .merge_proposals(pick, "规范".into(), assembled(&preview.content), user())
        .is_err());
    let latest = s.proposals(&a.id).unwrap();
    let fresh = s
        .preview_proposals(&select(&latest, &["色彩", "签名"]))
        .unwrap();
    assert_eq!(fresh.content.len(), 1);
    assert_eq!(fresh.content[0].text, "绿色\n周\n甲");
    assert_eq!(fresh.content[0].choices.len(), 2);
}

#[test]
fn guards_every_pick_and_ignores_unselected_damage_even_during_commit() {
    let f = RuntimeFixture::new(Default::default(), true);
    let s = &f.runtime.project_memory;
    let note = s.save("规范", "a\nb", None).unwrap();
    let mut d = draft(&note, "甲", "A\nb");
    s.propose(d.clone(), agent("author")).unwrap();
    s.propose(draft(&note, "乙", "a\nB"), user()).unwrap();
    let view = s.propose(draft(&note, "丙", "a\nC"), user()).unwrap();
    let stale = select(&view, &["甲", "乙"]);
    d.proposal_id = Some(stale.picks[0].proposal_id.clone());
    d.version = Some(1);
    d.content = "AA\nb".into();
    let changed = s.propose(d, agent("author")).unwrap();
    let valid = select(&changed, &["甲", "乙"]);
    let broken = select(&changed, &["丙", "乙"]);
    let file = s.draft_path(&broken.picks[0].proposal_id);
    std::fs::write(&file, "damaged").unwrap();
    for bad in [
        stale,
        select(&changed, &["甲", "甲"]),
        select(&changed, &["甲"]),
        broken,
    ] {
        assert!(s.preview_proposals(&bad).is_err());
        assert!(s
            .merge_proposals(bad, "规范".into(), "AA\nB".into(), user())
            .is_err());
        assert_eq!(s.proposal_counts().unwrap()[&note.id], 3);
        assert_eq!(s.list().unwrap(), [note.clone()]);
    }
    let preview = s.preview_proposals(&valid).unwrap();
    assert_eq!(assembled(&preview.content), "AA\nB");
    s.merge_proposals(valid, "规范".into(), assembled(&preview.content), user())
        .unwrap();
    assert_eq!(s.proposal_counts().unwrap()[&note.id], 1);
    assert_eq!(std::fs::read(&file).unwrap(), b"damaged");
}
