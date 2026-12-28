use super::*;
use crate::{synthesis::tests::published_team, tests::RuntimeFixture};

const NOTES: &str = "\n\n## 修订说明 · 12345678abcd\n1. 已符合 · 正文 · 「report」 · 已核对。";

fn prior(report: &mut Snapshot) -> &mut DeliverySource {
    let old = &mut report.sources[0];
    old.turn_id = "old-turn".into();
    old.run_id = Some("old-run".into());
    old
}

#[test]
fn only_the_current_verified_publication_links_to_the_full_preview() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (team, author, mut report) = published_team(rt);
    let returned = BTreeMap::from([("research".into(), author.owner.turn_id)]);
    assert!(review_followups(rt, &team, &returned).is_none());
    prior(&mut report).text = "private previous publication".into();
    save(rt, &team, &report).unwrap();
    let plan = preview(rt, &team).unwrap();
    let summary = review_followups(rt, &team, &returned).unwrap();
    assert_eq!(
        summary,
        json!({
            "revision":plan.revision, "additional":0,
            "lanes":[{"agent_id":"editor","name":"editor",
                "session_id":team.agents[1].session_id,"final_assembly":true}]
        })
    );
    let earlier = BTreeMap::from([("research".into(), "old-turn".into())]);
    assert!(review_followups(rt, &team, &earlier).is_none());
    fs::write(rt.workspace_root.join("evidence.md"), "changed outside").unwrap();
    assert!(review_followups(rt, &team, &returned).is_none());
}

#[test]
fn a_new_checklist_alone_does_not_expire_the_final_or_manual_brief() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (mut team, mut author, mut report) = published_team(rt);
    let returned = BTreeMap::from([("research".into(), author.owner.turn_id.clone())]);
    prior(&mut report);
    save(rt, &team, &report).unwrap();
    author.owner.text.push_str(NOTES);
    save(rt, &team, &author).unwrap();
    assert!(!deliverable(rt, &team).unwrap().unwrap().stale);
    assert!(review_followups(rt, &team, &returned).is_none());
    assert!(preview(rt, &team).unwrap().waves.is_empty());
    team.agents[0].output = author.owner.text.clone();
    team.agents[1].delivery = None;
    let manual = preview(rt, &team).unwrap();
    assert!(manual.waves.is_empty());
    assert_eq!(manual.lanes[1].reasons[0].kind, "new_version");
}

#[test]
fn receipt_integrity_and_real_changes_survive_appendix_filtering() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (team, author, mut report) = published_team(rt);
    report.sources[0].text.push_str(NOTES);
    save(rt, &team, &report).unwrap();
    assert_eq!(preview(rt, &team).unwrap().lanes[1].status, "unverified");
    let old = &mut report.sources[0];
    old.run_id = Some("other-run".into());
    assert!(!same_content(old, &author.owner));
    old.run_id = author.owner.run_id.clone();
    old.turn_id = "other-turn".into();
    assert!(!same_content(old, &author.owner));
    old.run_id = Some("other-run".into());
    assert!(same_content(old, &author.owner));
    let mut different = old.clone();
    different.references.clear();
    assert!(!same_content(&different, &author.owner));
    different = old.clone();
    different.artifacts[0].sha256 = "different".into();
    assert!(!same_content(&different, &author.owner));
    old.text.push_str("\n还有更多正文");
    assert!(!same_content(old, &author.owner));
}

#[test]
fn follow_the_verified_branch_in_wave_order_and_count_other_refreshes() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (mut team, author, mut report) = published_team(rt);
    let returned = BTreeMap::from([("research".into(), author.owner.turn_id)]);
    prior(&mut report).text = "before".into();
    save(rt, &team, &report).unwrap();
    let mut plan = preview(rt, &team).unwrap();
    // Keep the original source difference on the intermediary only. The
    // final already saw the revised research but still uses its old digest.
    let mut digest = team.agents[1].clone();
    digest.id = "digest".into();
    digest.name = "摘要".into();
    digest.session_id = "digest-session".into();
    digest.delivery = Some(DeliveryKind::Supporting);
    let mut branch = plan.lanes[1].clone();
    branch.agent_id = digest.id.clone();
    branch.session_id = digest.session_id.clone();
    plan.lanes[1].depends_on = vec![digest.id.clone()];
    plan.lanes[1].reasons.clear();
    plan.lanes[1].status = "current".into();
    team.agents[1].depends_on = vec![digest.id.clone()];
    team.agents.push(digest);
    plan.lanes.push(branch);
    let mut other = plan.lanes[0].clone();
    other.agent_id = "unrelated".into();
    other.changed(Reason::new("discussion_changed", None));
    plan.lanes.push(other);
    plan.waves = propagate(&mut plan.lanes, PreviewMode::Refresh).unwrap();
    let summary = linked(&team, &plan, &returned).unwrap();
    assert_eq!(summary["additional"], 1);
    assert_eq!(summary["lanes"][0]["agent_id"], "digest");
    assert_eq!(summary["lanes"][0]["final_assembly"], false);
    assert_eq!(summary["lanes"][1]["agent_id"], "editor");
    plan.lanes[1].changed(Reason::new("graph_changed", Some("digest")));
    let summary = linked(&team, &plan, &returned).unwrap();
    assert_eq!(summary["additional"], 2);
    assert_eq!(summary["lanes"].as_array().unwrap().len(), 1);
}
