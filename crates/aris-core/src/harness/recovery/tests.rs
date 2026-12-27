use super::*;
use crate::{
    harness::tests::{agent, team},
    tests::RuntimeFixture,
    ModelFamily,
};

fn fixture() -> (RuntimeFixture, Team) {
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    let mut t = team(vec![
        agent("ready", &[], &[]),
        agent("reader", &["ready"], &[]),
    ]);
    t.status = "failed".into();
    t.agents[0].status = "completed".into();
    t.agents[1].status = "failed".into();
    for a in &mut t.agents {
        let session = rt.sessions.create();
        session.write().cwd = Some(rt.workspace_root.display().to_string());
        rt.sessions.persist_now_result(&session).unwrap();
        a.session_id = session.read().id.clone();
    }
    TeamStore::event(&mut t, None, "started", "fixture");
    rt.teams.save(&t).unwrap();
    (f, t)
}

#[tokio::test]
async fn retry_cannot_consume_an_unanswered_checkpoint_or_cross_project_boundary() {
    let (f, t) = fixture();
    let rt = &f.runtime;
    let first = rt.teams.recovery_preview(rt, &t.id).unwrap();
    assert!(first.blocked.is_none());
    let session = rt.sessions.get_or_load(&t.agents[1].session_id).unwrap();
    session.write().pending_mcp = Some(crate::mcp_continuation::Continuation {
        task_id: "prior".into(),
        question: "Which repository?".into(),
        pending: vec![crate::mcp_continuation::PendingOperation {
            tool: "mcp.projects.find".into(),
            arguments: Default::default(),
            missing: vec!["repo".into()],
        }],
        completed: vec![],
        in_flight: None,
        created_at: chrono::Utc::now(),
    });
    let blocked = rt.teams.recovery_preview(rt, &t.id).unwrap();
    assert!(blocked.blocked.unwrap().contains("补充参数"));
    assert!(rt
        .teams
        .recover(rt.clone(), &t.id, &first.revision, &[])
        .is_err());
    assert!(session.read().pending_mcp.as_ref().unwrap().waiting());
    let mut config = rt.config.clone();
    let path = rt.workspace_root.join("sibling");
    std::fs::create_dir_all(&path).unwrap();
    config.paths.outer_home = rt.outer_home.display().to_string();
    let other = Runtime::open_for_inspection(config, path).unwrap();
    assert!(other.teams.recovery_preview(&other, &t.id).is_err());
    assert!(other.teams.recovery_history(&other, &t.id).is_err());
    assert!(other.teams.recovery_history(rt, &t.id).is_err());
}

#[test]
fn interrupted_recovery_freezes_worker_turns_without_guessing_downtime() {
    let (f, mut t) = fixture();
    let rt = &f.runtime;
    t.agents[1].error =
        Some("api error: Model endpoint returned 429 Too Many Requests private-body".into());
    let run = Run::snapshot(&t);
    t.status = "running".into();
    t.agents[1].status = "running".into();
    let a = t.agents[1].clone();
    run.begin(&mut t).unwrap();
    admit(&mut t, &a, &crate::harness::now());
    turn(&mut t, &a, "worker-1");
    rt.teams.save(&t).unwrap();

    let inspected = rt.teams.recovery_history(rt, &t.id).unwrap();
    assert_eq!(inspected[0].status, "running");
    assert!(!serde_json::to_string(&inspected)
        .unwrap()
        .contains("private-body"));
    assert_eq!(inspected[0].lanes[0].cause.as_deref(), Some("rate_limit"));
    let stopped = rt.teams.get(&t.id).unwrap();
    assert_eq!(stopped.status, "failed");
    let recorded = rt.teams.recovery_history(rt, &t.id).unwrap();
    assert_eq!(recorded[0].status, "interrupted");
    assert!(recorded[0].ended_at.is_none());
    let lane = &recorded[0].lanes[0];
    assert_eq!(lane.status, "interrupted");
    assert!(lane.ended_at.is_none());
    assert_eq!(lane.turns, ["worker-1"]);
    assert_eq!(rt.teams.get(&t.id).unwrap().recoveries, recorded);
}

#[test]
fn retained_role_only_joins_on_admission_and_repeated_turns_stay_in_one_record() {
    let (_f, mut t) = fixture();
    let run = Run::snapshot(&t);
    t.status = "running".into();
    run.begin(&mut t).unwrap();
    let mut wrong = t.agents[1].clone();
    wrong.session_id = "unrelated".into();
    let a = t.agents[1].clone();
    assert_eq!(t.recoveries[0].retained, ["ready"]);
    let started = crate::harness::now();
    admit(&mut t, &a, &started);
    for id in ["", "first", "first"] {
        turn(&mut t, &a, id);
    }
    turn(&mut t, &wrong, "cross-session");
    t.agents[1].status = "completed".into();
    settle(&mut t, &a);
    assert!(t.recoveries[0].lanes[0].ended_at.is_some());
    let awakened = t.agents[0].clone();
    admit(&mut t, &awakened, &crate::harness::now());
    turn(&mut t, &awakened, "invited");
    settle(&mut t, &awakened);
    assert!(t.recoveries[0].retained.is_empty());
    assert_eq!(t.recoveries[0].lanes[1].previous_status, "completed");
    assert_eq!(t.recoveries[0].lanes[1].turns, ["invited"]);
    admit(&mut t, &a, &crate::harness::now());
    assert!(t.recoveries[0].lanes[0].ended_at.is_none());
    turn(&mut t, &a, "second");
    t.agents[1].status = "waiting_input".into();
    settle(&mut t, &a);
    t.status = "waiting_input".into();
    finish(&mut t, false);
    let finished = t.recoveries.clone();
    let lane = &finished[0].lanes[0];
    assert_eq!(lane.started_at.as_ref(), Some(&started));
    assert_eq!(lane.status, "waiting_input");
    assert_eq!(lane.turns, ["first", "second"]);
    assert_eq!(finished[0].status, "waiting_input");
    assert!(finished[0].ended_at.is_some());
    assert_eq!(
        t.events
            .iter()
            .filter(|e| e.kind == "recovery_started")
            .count(),
        2
    );
    t.status = "completed".into();
    turn(&mut t, &a, "later");
    finish(&mut t, false);
    assert_eq!(t.recoveries, finished);
}

#[tokio::test]
async fn scope_and_status_changes_block_stale_previews_without_reactivating_old_workers() {
    let (f, t) = fixture();
    let rt = &f.runtime;
    let first = rt.teams.recovery_preview(rt, &t.id).unwrap();
    for edit in 0..6 {
        let mut newer = t.clone();
        match edit {
            0 => newer.archived = true,
            1 => newer.status = "cancelled".into(),
            2 => newer.status = "waiting_input".into(),
            3 => newer.dispatch_agent_ids = Some(vec!["ready".into()]),
            4 => TeamStore::event(&mut newer, None, "admin_started", "another request"),
            _ => newer.agents[1].status = "waiting_input".into(),
        }
        rt.teams.save(&newer).unwrap();
        let preview = rt.teams.recovery_preview(rt, &t.id).unwrap();
        assert!(preview.blocked.is_some());
        assert_ne!(first.revision, preview.revision);
        assert!(rt
            .teams
            .recover(rt.clone(), &t.id, &first.revision, &[])
            .is_err());
        assert_eq!(
            revision(&rt.teams.read(&t.id).unwrap()).unwrap(),
            preview.revision
        );
    }
}

#[test]
fn previous_vision_choices_remain_required_across_multiple_rebindings() {
    let mut a = agent("screen", &[], &[]);
    a.model_choice = Some(serde_json::from_value(serde_json::json!({
        "profile_id":"first", "model":"initial","category":"media", "mode":"auto","requires_vision":true
    })).unwrap());
    let mut profile = ModelProfileConfig::new(ModelFamily::Gpt, "text");
    assert!(bind(&mut a, &profile).is_err());
    profile.vision = true;
    bind(&mut a, &profile).unwrap();
    assert!(a.model_choice.is_none() && a.requires_vision);
    profile.vision = false;
    assert!(bind(&mut a, &profile).is_err());
}
