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
