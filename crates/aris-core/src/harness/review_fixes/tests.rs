use super::*;
use crate::{
    harness::{
        brief,
        budget::Limits,
        native_tests::{
            file_tools, fixture_with_learning, request, settled, worker, worker_packet,
            worker_tool_reply,
        },
        tests::{agent, team},
        TeamSpec,
    },
    synthesis::DeliveryKind,
};
use serde_json::json;

fn batch(t: &Team, ids: &[&str]) -> ReviewFixBatch {
    ReviewFixBatch {
        expected: review_fix_version(t).unwrap(),
        lanes: ids
            .iter()
            .map(|id| ReviewFixLane {
                agent_id: (*id).into(),
                request_id: Uuid::new_v4().to_string(),
                message: format!("Please recheck the figures for {id}."),
            })
            .collect(),
    }
}

fn reject(rt: &Arc<Runtime>, id: &str, batch: &ReviewFixBatch) {
    let original = rt.teams.read(id).unwrap();
    assert!(rt.teams.start_review_fixes(rt.clone(), id, batch).is_err());
    assert_eq!(json!(rt.teams.read(id).unwrap()), json!(original));
}

#[test]
fn version_ignores_map_order_but_binds_transcript_budget_and_assignment() {
    let mut original = team(vec![agent("owner", &[], &[])]);
    original.tunnel_turns = [("a".into(), 1), ("b".into(), 2)].into();
    TeamStore::event(&mut original, Some("owner"), "agent_started", "first");
    TeamStore::event(&mut original, Some("owner"), "agent_finished", "last");
    let version = review_fix_version(&original).unwrap();
    let mut reordered: Team = serde_json::from_value(json!(original)).unwrap();
    reordered.tunnel_turns = [("b".into(), 2), ("a".into(), 1)].into();
    assert_eq!(version, review_fix_version(&reordered).unwrap());
    for variant in 0..6 {
        let mut modified = original.clone();
        match variant {
            0 => modified.events[0].message.push('!'),
            1 => modified.agents[0].profile_id.push('!'),
            2 => modified.agents[0].task_id = Some("new".into()),
            3 => modified.files.clear(),
            4 => modified.agents[0].output.push('!'),
            _ => {
                modified.usage_budget = Some(
                    crate::harness::budget::TeamBudget::new(Limits {
                        max_requests: Some(8),
                        ..Default::default()
                    })
                    .unwrap(),
                )
            }
        }
        assert_ne!(version, review_fix_version(&modified).unwrap());
    }
}

#[tokio::test]
async fn one_dispatch_resumes_only_selected_original_authors_and_retires_each_instruction() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    let mut roles = vec![
        worker("a", &[]),
        worker("b", &[]),
        worker("downstream", &["a"]),
    ];
    roles[0].delivery = Some(DeliveryKind::Supporting);
    roles[1].delivery = Some(DeliveryKind::Independent);
    roles[2].delivery = Some(DeliveryKind::Independent);
    let created = rt
        .teams
        .create_with_budget(
            rt,
            TeamSpec {
                name: "Freight".into(),
                goal: "Summarize monthly deliveries.".into(),
                agents: roles,
                files: vec![],
            },
            Some(Limits {
                max_requests: Some(12),
                ..Default::default()
            }),
        )
        .unwrap();
    let id = &created.id;
    rt.teams.start(rt.clone(), id).unwrap();
    for _ in 0..3 {
        let req = request(&mut rx).await;
        let packet = worker_packet(&req);
        req.reply
            .send(format!("{} reports 13 deliveries.", packet["agent_id"]))
            .unwrap();
    }
    let original = settled(rt, id).await;
    assert_eq!(original.status, "completed", "{:?}", original.events);
    let fixes = batch(&original, &["a", "b"]);
    for variant in 0..8 {
        let mut bad = fixes.clone();
        match variant {
            0 => bad.expected.clear(),
            1 => bad.lanes.clear(),
            2 => bad.lanes[1].agent_id = "a".into(),
            3 => bad.lanes[1].request_id = fixes.lanes[0].request_id.clone(),
            4 => bad.lanes[1].request_id = "not-a-request".into(),
            5 => bad.lanes[1].agent_id = "unknown".into(),
            6 => bad.lanes[1].message = " ".into(),
            _ => bad.lanes[1].message = "【仅协商，保留原交付】\n核对".into(),
        }
        reject(rt, id, &bad);
    }
    let lease = rt.teams.run_lock(id).unwrap();
    reject(rt, id, &fixes);
    drop(lease);
    // A missing profile on the last lane cannot launch the first one.
    let changed = rt
        .teams
        .mutate(id, |t| {
            t.agents[1].profile_id = "missing-profile".into();
            Ok(())
        })
        .unwrap();
    reject(rt, id, &fixes);
    reject(rt, id, &batch(&changed, &["a", "b"]));
    rt.teams
        .mutate(id, |t| {
            t.agents[1]
                .profile_id
                .clone_from(&original.agents[1].profile_id);
            Ok(())
        })
        .unwrap();
    assert!(rx.is_empty());
    let running = rt.teams.start_review_fixes(rt.clone(), id, &fixes).unwrap();
    assert_eq!(
        running.dispatch_agent_ids,
        Some(vec!["a".into(), "b".into()])
    );
    assert_eq!(running.messages.len(), 2);
    for (lane, message) in fixes.lanes.iter().zip(&running.messages) {
        assert!(!message.queued && !message.cascade);
        assert_eq!(message.id, lane.request_id);
        assert_eq!(message.source.as_deref(), Some("user"));
        assert_eq!(message.agent_id.as_ref(), Some(&lane.agent_id));
        assert!(running.events.iter().any(|e| e.kind == "review_followup"
            && e.agent_id == message.agent_id
            && e.message == message.id));
    }
    let mut interrupted = running.clone();
    TeamStore::event(&mut interrupted, Some("a"), "agent_finished", "a: failed");
    TeamStore::event(
        &mut interrupted,
        Some("b"),
        "agent_finished",
        "b: completed",
    );
    assert_eq!(
        brief::assignment(&interrupted, &interrupted.agents[0])["instructions"][0]["id"],
        fixes.lanes[0].request_id
    );
    assert!(brief::assignment(&interrupted, &interrupted.agents[1])
        .get("instructions")
        .is_none());
    let mut received = HashSet::new();
    for _ in 0..2 {
        let req = request(&mut rx).await;
        let packet = worker_packet(&req);
        let author = packet["agent_id"].as_str().unwrap();
        assert!(received.insert(author.to_owned()));
        let lane = fixes.lanes.iter().find(|a| a.agent_id == author).unwrap();
        assert_eq!(packet["instructions"].as_array().unwrap().len(), 1);
        assert_eq!(packet["instructions"][0]["text"], lane.message);
        req.reply.send("Confirmed 13 deliveries.".into()).unwrap();
    }
    let done = settled(rt, id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    assert_eq!(done.usage_budget.as_ref().unwrap().requests, 5);
    assert_eq!(json!(done.agents[2]), json!(original.agents[2]));
    for (after, before) in done.agents.iter().zip(&original.agents).take(2) {
        assert_eq!(after.profile_id, before.profile_id);
        assert_eq!(after.session_id, before.session_id);
        assert_ne!(after.run_id, before.run_id);
        assert!(brief::assignment(&done, after)
            .get("instructions")
            .is_none());
    }
    let mut replay = fixes;
    replay.expected = review_fix_version(&done).unwrap();
    reject(rt, id, &replay);
    assert!(rx.is_empty());
    server.abort();
}

#[tokio::test]
async fn managed_file_content_and_file_leases_are_checked_before_dispatch() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    let mut author = worker("author", &[]);
    author.delivery = Some(DeliveryKind::Independent);
    author.files = vec!["figures.md".into()];
    let created = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Figures".into(),
                goal: "Produce a monthly report.".into(),
                agents: vec![author],
                files: vec![],
            },
        )
        .unwrap();
    let id = &created.id;
    rt.teams.start(rt.clone(), id).unwrap();
    worker_tool_reply(
        request(&mut rx).await,
        "save",
        "write_file",
        json!({"path":"figures.md","content":"13 deliveries"}),
    );
    request(&mut rx)
        .await
        .reply
        .send("13 deliveries.".into())
        .unwrap();
    let original = settled(rt, id).await;
    let fixes = batch(&original, &["author"]);
    assert!(synthesis::review_fix_turn(rt, &original, &original.agents[0]).is_ok());
    let lease = rt.teams.artifact_leases(&original).unwrap();
    reject(rt, id, &fixes);
    drop(lease);
    let file = rt.workspace_root.join("figures.md");
    std::fs::write(&file, "14 deliveries").unwrap();
    reject(rt, id, &fixes);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "14 deliveries");
    assert!(rx.is_empty());
    server.abort();
}
