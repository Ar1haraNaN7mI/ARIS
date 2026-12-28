use super::*;
use crate::{
    harness::{
        budget::Limits,
        native_tests::{
            file_tools, fixture_with_learning, request, settled, worker, worker_packet,
            worker_tool_reply,
        },
        TeamSpec,
    },
    synthesis::DeliveryKind,
};
use serde_json::json;

fn prepare(rt: &Runtime, team: &Team) -> EditionRevision {
    let author = &team.agents[0];
    let run = author.run_id.as_deref().unwrap();
    let receipt =
        project_results::readers(rt, &team.id, &author.id, &author.session_id, run).unwrap();
    EditionRevision {
        agent_id: author.id.clone(),
        session_id: author.session_id.clone(),
        run_id: run.into(),
        profile_id: author.profile_id.clone(),
        current_id: receipt["publisher"]["result_id"].as_str().unwrap().into(),
        current_turn: receipt["publisher"]["turn_id"].as_str().unwrap().into(),
        message: "Revise this publication to include returns.".into(),
        request_id: Uuid::new_v4().to_string(),
    }
}

fn reject(rt: &Arc<Runtime>, id: &str, request: &EditionRevision) {
    let before = rt.teams.read(id).unwrap();
    assert!(rt
        .teams
        .start_edition_revision(rt.clone(), id, request)
        .is_err());
    assert_eq!(json!(rt.teams.read(id).unwrap()), json!(before));
}

fn record(team: &mut Team, id: &str, to: &str, source: &str) {
    team.messages.push(TeamMessage {
        id: id.into(),
        source: Some(source.into()),
        agent_id: Some(to.into()),
        text: format!("【按采纳意见修订】\n{id}"),
        at: now(),
        queued: false,
        cascade: false,
        workflow_task: None,
        scientific_workflow: false,
    });
    if source == "user" {
        TeamStore::event(team, Some(to), "user_message", id);
    }
}

fn brief_ids(team: &Team) -> Vec<String> {
    let packet = crate::harness::brief::assignment(team, &team.agents[0]);
    packet["instructions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| item["id"].as_str().unwrap().to_owned())
        .collect()
}

fn assigned() -> Team {
    use crate::harness::tests::{agent, team};
    let mut t = team(vec![agent("author", &[], &[]), agent("peer", &[], &[])]);
    // Typing the prefix of a revision does not turn an ordinary requirement
    // into an instruction that ARIS may silently drop.
    record(&mut t, "ordinary", "author", "user");
    record(&mut t, "revision", "author", "user");
    TeamStore::event(&mut t, Some("author"), "edition_revision", "revision");
    TeamStore::event(&mut t, None, "started", "");
    TeamStore::event(&mut t, Some("author"), "agent_started", "author");
    t
}

#[test]
fn a_branch_checklist_is_scoped_to_its_own_primary_turn() {
    let mut t = assigned();
    record(&mut t, "branch", "author", "admin");
    TeamStore::event(&mut t, Some("author"), "branch_schedule", "branch");
    assert_eq!(active_branch(&t, "author"), Some("branch"));
    assert_eq!(active_branch(&t, "peer"), None);
    assert_eq!(brief_ids(&t), ["ordinary", "branch"]);
    TeamStore::event(&mut t, Some("author"), "agent_finished", "author: failed");
    assert_eq!(active_branch(&t, "author"), Some("branch"));
    let mut other = t.clone();
    record(&mut other, "next", "author", "admin");
    assert_eq!(active_branch(&other, "author"), None);
    assert_eq!(brief_ids(&other), ["ordinary", "next"]);
    TeamStore::event(&mut t, Some("author"), "agent_started", "author");
    TeamStore::event(&mut t, Some("author"), "agent_finished", "author: completed");
    assert_eq!(active_branch(&t, "author"), None);
    assert_eq!(brief_ids(&t), ["ordinary"]);
    assert_eq!(t.messages.len(), 3);
}

#[test]
fn failed_revision_survives_recovery_and_parameter_collection_until_the_author_finishes() {
    let mut t = assigned();
    for (owner, kind, text) in [
        (Some("author"), "agent_finished", "author: failed"),
        (None, "finished", "Stopped because a stage failed"),
        (Some("author"), "model_changed", "other"),
        (None, "started", ""),
        (Some("peer"), "agent_finished", "peer: completed"),
        (Some("author"), "agent_started", "author"),
        (Some("author"), "agent_finished", "author: waiting_input"),
        (None, "waiting_input", "A role needs more data"),
    ] {
        TeamStore::event(&mut t, owner, kind, text);
        assert_eq!(brief_ids(&t), ["ordinary", "revision"]);
    }
    record(&mut t, "parameters", "author", "user");
    TeamStore::event(&mut t, None, "started", "");
    TeamStore::event(&mut t, Some("author"), "agent_started", "author");
    assert_eq!(brief_ids(&t), ["ordinary", "revision", "parameters"]);
    TeamStore::event(
        &mut t,
        Some("author"),
        "agent_finished",
        "author: completed",
    );
    assert_eq!(brief_ids(&t), ["ordinary", "parameters"]);
    assert_eq!(t.messages.len(), 3);
    record(&mut t, "new", "author", "user");
    TeamStore::event(&mut t, Some("author"), "edition_revision", "new");
    assert_eq!(brief_ids(&t), ["ordinary", "parameters", "new"]);
}

#[test]
fn a_different_assignment_replaces_only_the_addressed_revision() {
    let mut failed = assigned();
    TeamStore::event(&mut failed, Some("author"), "agent_error", "offline");
    record(&mut failed, "unrelated", "peer", "admin");
    record(&mut failed, "other question", "peer", "user");
    TeamStore::event(&mut failed, None, "admin_delegated", "unrelated");
    assert_eq!(brief_ids(&failed), ["ordinary", "revision"]);
    for source in ["admin", "user"] {
        let mut changed = failed.clone();
        record(&mut changed, "new", "author", source);
        assert_eq!(brief_ids(&changed), ["ordinary", "new"]);
    }
    TeamStore::event(&mut failed, Some("author"), "dependency_refresh", "refresh");
    assert_eq!(brief_ids(&failed), ["ordinary"]);
}

#[tokio::test]
async fn only_the_author_receives_the_revision_once_and_explicit_followup_keeps_the_usage_budget() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    let mut workers = vec![worker("author", &[]), worker("peer", &[])];
    for role in &mut workers {
        role.delivery = Some(DeliveryKind::Independent);
    }
    let team = rt
        .teams
        .create_with_budget(
            rt,
            TeamSpec {
                name: "April report".into(),
                goal: "Compare freight volumes.".into(),
                agents: workers,
                files: vec![],
            },
            Some(Limits {
                max_requests: Some(8),
                ..Default::default()
            }),
        )
        .unwrap();
    let id = &team.id;
    rt.teams.start(rt.clone(), id).unwrap();
    for _ in 0..2 {
        let req = request(&mut rx).await;
        let role = worker_packet(&req);
        req.reply
            .send(format!(
                "April report by {}: 1405 shipments.",
                role["agent_id"]
            ))
            .unwrap();
    }
    let done = settled(rt, id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    let revision = prepare(rt, &done);
    for variant in 0..8 {
        let mut bad = revision.clone();
        match variant {
            0 => bad.current_id.push('a'),
            1 => bad.current_turn.push('a'),
            2 => bad.session_id = done.agents[1].session_id.clone(),
            3 => bad.run_id.push('a'),
            4 => bad.profile_id.push('a'),
            5 => bad.request_id = "reused".into(),
            6 => bad.message = " 【仅协商，保留原交付】\r\n只读讨论。 ".into(),
            _ => bad.agent_id = done.agents[1].id.clone(),
        }
        reject(rt, id, &bad);
    }
    let held = rt.teams.run_lock(id).unwrap();
    reject(rt, id, &revision);
    drop(held);
    assert!(rx.is_empty());
    let running = rt
        .teams
        .start_edition_revision(rt.clone(), id, &revision)
        .unwrap();
    assert_eq!(running.status, "running");
    assert_eq!(
        running.dispatch_agent_ids,
        Some(vec![revision.agent_id.clone()])
    );
    let instructions = &running.messages;
    assert_eq!(instructions.len(), 1);
    let message = &instructions[0];
    assert_eq!(message.id, revision.request_id);
    assert_eq!(message.source.as_deref(), Some("user"));
    assert!(!message.queued && !message.cascade);
    let matches = running.events.iter().filter(|e| {
        e.kind == "edition_revision"
            && e.agent_id.as_ref() == Some(&revision.agent_id)
            && e.message == revision.request_id
    });
    let events: Vec<_> = matches.collect();
    assert_eq!(events.len(), 1);
    let names = events[0].edition_names.as_ref().unwrap();
    assert_eq!(names.team_name, done.name);
    assert_eq!(names.agent_name, done.agents[0].name);
    let req = request(&mut rx).await;
    let packet = worker_packet(&req);
    assert_eq!(packet["agent_id"], revision.agent_id);
    assert_eq!(packet["instructions"][0]["id"], revision.request_id);
    assert_eq!(packet["instructions"][0]["text"], revision.message);
    assert!(packet["instructions"][0].get("edition_names").is_none());
    req.reply
        .send("April: 1405 shipments and 13 returns.".into())
        .unwrap();
    let revised = settled(rt, id).await;
    assert_eq!(revised.status, "completed", "{:?}", revised.events);
    assert!(brief_ids(&revised).is_empty());
    assert_eq!(revised.usage_budget.as_ref().unwrap().requests, 3);
    assert_eq!(revised.agents[0].session_id, revision.session_id);
    assert_ne!(revised.agents[0].run_id, done.agents[0].run_id);
    assert_eq!(json!(revised.agents[1]), json!(done.agents[1]));
    let mut fresh = prepare(rt, &revised);
    assert_ne!(fresh.current_id, revision.current_id);
    fresh.request_id = revision.request_id;
    reject(rt, id, &fresh);
    assert!(rx.is_empty());
    server.abort();
}

#[tokio::test]
async fn changed_files_rename_queue_and_exhausted_budget_cannot_replace_the_publication() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    let mut author = worker("editor", &[]);
    author.delivery = Some(DeliveryKind::Independent);
    author.files = vec!["sales.md".into()];
    let team = rt
        .teams
        .create_with_budget(
            rt,
            TeamSpec {
                name: "May report".into(),
                goal: "Prepare a monthly sales report".into(),
                agents: vec![author],
                files: vec![],
            },
            Some(Limits {
                max_requests: Some(6),
                ..Default::default()
            }),
        )
        .unwrap();
    let id = &team.id;
    rt.teams.start(rt.clone(), id).unwrap();
    worker_tool_reply(
        request(&mut rx).await,
        "file",
        "write_file",
        json!({"path":"sales.md","content":"12 new customers"}),
    );
    request(&mut rx)
        .await
        .reply
        .send("12 new customers in May.".into())
        .unwrap();
    let finished = settled(rt, id).await;
    let revision = prepare(rt, &finished);
    let held = rt.teams.artifact_leases(&finished).unwrap();
    reject(rt, id, &revision);
    drop(held);
    let file = rt.workspace_root.join("sales.md");
    std::fs::write(&file, "manually edited").unwrap();
    reject(rt, id, &revision);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "manually edited");
    std::fs::write(&file, "12 new customers").unwrap();
    assert_eq!(prepare(rt, &finished).current_id, revision.current_id);
    for variant in 0..6 {
        let mut changed = finished.clone();
        match variant {
            0 => changed.name.push_str(" v2"),
            1 => changed.archived = true,
            2 => changed.usage_budget.as_mut().unwrap().limits.max_requests = Some(2),
            3 => changed.messages.push(TeamMessage {
                id: Uuid::new_v4().to_string(),
                agent_id: Some(revision.agent_id.clone()),
                text: "other task".into(),
                source: Some("user".into()),
                workflow_task: None,
                scientific_workflow: false,
                at: now(),
                queued: true,
                cascade: false,
            }),
            4 => changed.agents.push(finished.agents[0].clone()),
            _ => changed.status = "waiting_input".into(),
        }
        rt.teams.save(&changed).unwrap();
        reject(rt, id, &revision);
    }
    rt.teams.save(&finished).unwrap();
    let mut config = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    config.profiles.retain(|p| p.id != revision.profile_id);
    crate::kei::save_kei_config(&rt.outer_home, &config).unwrap();
    reject(rt, id, &revision);
    assert!(rx.is_empty());
    server.abort();
}
