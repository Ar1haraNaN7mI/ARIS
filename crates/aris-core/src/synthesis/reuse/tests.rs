use super::*;
use crate::{synthesis::tests::published_team, tests::RuntimeFixture};

fn running_team(rt: &Runtime) -> (Team, Snapshot, Snapshot) {
    let (team, prior, report) = published_team(rt);
    let team = rt
        .teams
        .mutate(&team.id, |team| {
            team.status = "running".into();
            team.agents[1].delivery = Some(DeliveryKind::Independent);
            team.agents[0].output = prior.owner.text.clone();
            Ok(())
        })
        .unwrap();
    (team, prior, report)
}

#[test]
fn peers_share_only_the_requested_owners_delivery_while_running() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (team, prior, report) = running_team(rt);
    // A read transaction must not recover the running team or try to lock it again.
    rt.teams
        .mutate(&team.id, |team| {
            let (source, at) = reusable_peer_result(rt, team, &team.agents[0])?.unwrap();
            assert_eq!(at, prior.at);
            assert_eq!(source.artifacts, prior.owner.artifacts);
            assert_eq!(
                source.references,
                vec![json!({
                    "url":"https://example.org/market","event_id":"crawl",
                    "tool":"web_crawl","source_agent_id":"research"
                })]
            );
            let result = reusable_peer_result(rt, team, &team.agents[1])?.unwrap();
            assert_eq!(result, (report.owner, report.at));
            assert!(reusable_result(rt, team, &team.agents[1])?.is_none());
            Ok(())
        })
        .unwrap();
    let read = || reusable_peer_result(rt, &team, &team.agents[0]).unwrap();
    rt.teams
        .mutate(&team.id, |team| {
            team.dispatch_agent_ids = Some(vec![team.agents[1].id.clone()]);
            Ok(())
        })
        .unwrap();
    assert!(read().is_none());
    rt.teams
        .mutate(&team.id, |team| {
            team.dispatch_agent_ids = None;
            team.archived = true;
            Ok(())
        })
        .unwrap();
    assert!(read().is_none());
    let done = rt
        .teams
        .mutate(&team.id, |team| {
            team.archived = false;
            team.status = "completed".into();
            Ok(())
        })
        .unwrap();
    assert!(read().is_none());
    assert!(reusable_result(rt, &done, &done.agents[1])
        .unwrap()
        .is_some());
}

#[test]
fn manual_peer_replies_require_exact_input_and_complete_file_proof() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (team, _, mut report) = running_team(rt);
    let team = rt
        .teams
        .mutate(&team.id, |team| {
            team.agents[0].delivery = None;
            team.agents[1].delivery = None;
            Ok(())
        })
        .unwrap();
    let read = || reusable_peer_result(rt, &team, &team.agents[1]).unwrap();
    report.sources = prepare(rt, &team, &team.agents[1], "brief".into())
        .unwrap()
        .sources;
    assert_eq!(report.sources.len(), 1);
    assert!(report.sources[0].artifacts.is_empty());
    assert!(report.sources[0].references.is_empty());
    save(rt, &team, &report).unwrap();
    assert!(read().is_some());
    let mut stale = report.clone();
    stale.sources[0].turn_id = "different-turn".into();
    save(rt, &team, &stale).unwrap();
    assert!(read().is_none());
    save(rt, &team, &report).unwrap();
    fs::write(rt.workspace_root.join("evidence.md"), "updated").unwrap();
    assert!(read().is_none());
    fs::write(rt.workspace_root.join("evidence.md"), "private draft").unwrap();
    assert!(read().is_some());
    rt.teams
        .mutate(&team.id, |team| {
            team.agents[0].files.push("unverified.bin".into());
            Ok(())
        })
        .unwrap();
    assert!(read().is_none());
}

#[test]
fn peers_reject_secrets_missing_snapshots_and_superseded_tasks() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (team, mut prior, mut report) = running_team(rt);
    let read = |i: usize| reusable_peer_result(rt, &team, &team.agents[i]).unwrap();
    let mut unsafe_report = report.clone();
    unsafe_report.owner.text = "https://example.org/share?token=private".into();
    save(rt, &team, &unsafe_report).unwrap();
    assert!(read(1).is_none());
    let file = &mut prior.owner.artifacts[0];
    file.text = "password=private".into();
    file.sha256 = hash(file.text.as_bytes());
    file.size_bytes = file.text.len();
    fs::write(rt.workspace_root.join(&file.path), &file.text).unwrap();
    save(rt, &team, &prior).unwrap();
    assert!(read(0).is_none());
    // The upstream artifact is private but the owner's report contains no such data.
    report.sources[0] = prior.owner.clone();
    save(rt, &team, &report).unwrap();
    assert_eq!(read(1).unwrap().0, report.owner);
    let dir = directory(&rt.workspace_outer, &team.id).unwrap();
    fs::remove_file(dir.join(latest_name(&prior.owner.agent_id))).unwrap();
    assert!(read(0).is_none());
    assert!(read(1).is_none());
    save(rt, &team, &prior).unwrap();
    assert!(read(1).is_some());
    let mut later = aris_protocol::TaskRecord::new(aris_protocol::GoalSpec::new("redo")).unwrap();
    later.session_id = Some(prior.owner.session_id);
    later.updated_at = chrono::Utc::now() + chrono::Duration::seconds(1);
    rt.tasks.create_task(later).unwrap();
    assert!(read(1).is_none());
}

#[test]
fn peer_rechecks_upstream_memory_versions_on_every_read() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (team, mut prior, _) = running_team(rt);
    let note = rt.project_memory.save("currency", "EUR", None).unwrap();
    prior
        .memory_references
        .push(crate::project_memory::MemoryReference {
            id: note.id.clone(),
            updated_at: note.updated_at,
            cited: true,
            searched: false,
            provided: true,
            needs_confirmation: false,
            via_results: vec![],
        });
    save(rt, &team, &prior).unwrap();
    let read = || reusable_peer_result(rt, &team, &team.agents[1]).unwrap();
    assert!(read().is_some());
    rt.project_memory
        .save(
            "currency",
            "USD",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(read().is_none());
}
