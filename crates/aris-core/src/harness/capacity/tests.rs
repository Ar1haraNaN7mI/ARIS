use super::*;
use crate::{
    harness::{
        budget::{Limits, TeamBudget},
        tests::agent,
        TeamAdmin, TeamExecutionBudget, TeamSpec, TeamStore,
    },
    project_budget::Cycle,
    tests::RuntimeFixture,
};
use serde_json::json;

/// Reuse the sessions set up by the tunnel fixture. Never use a real Key.
pub(crate) fn test_team(rt: &Runtime, team: &mut Team, actor: &str, peer: &str) {
    let mut config = crate::KeiConfig::default();
    let mut profile = config.profile("gpt").unwrap();
    const KEY: &str = "ARIS_KEY_TEST_CAPACITY";
    profile.model = "stub-a".into();
    profile.api_key_env = Some(KEY.into());
    profile.base_url = Some("http://127.0.0.1:1/v1".into());
    config.profiles = vec![profile];
    if crate::credentials::load_named_api_key(&rt.outer_home, KEY).is_none() {
        crate::credentials::save_named_api_key(&rt.outer_home, KEY, "fixture").unwrap();
    }
    crate::kei::save_kei_config(&rt.outer_home, &config).unwrap();
    config.profiles[0]
        .resolve(&config, &rt.llm.config(), &rt.outer_home)
        .unwrap();
    team.status = "running".into();
    team.admin = Some(TeamAdmin {
        request_id: "dispatch".into(),
        session_id: "controller-session".into(),
        profile_id: "gpt".into(),
        model_id: "fixture".into(),
        family: "gpt".into(),
        phase: "delegated".into(),
        response: String::new(),
        error: None,
        requested_effort: None,
        applied_effort: None,
        scientific_workflow: false,
    });
    team.execution_budget = Some(TeamExecutionBudget::dispatch(
        rt,
        vec![actor.into(), peer.into()],
        true,
    ));
    let active = team.agents.iter_mut().find(|a| a.id == actor).unwrap();
    active.status = "running".into();
    let waiting = team.agents.iter_mut().find(|a| a.id == peer).unwrap();
    waiting.status = "pending".into();
    waiting.depends_on = vec![actor.into()];
}

fn fixture() -> (RuntimeFixture, Team) {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut agents = vec![
        agent("a", &[], &[]),
        agent("b", &["a"], &[]),
        agent("c", &[], &[]),
    ];
    for lane in &mut agents {
        lane.profile_id = "gpt".into();
    }
    agents[1].delivery = Some(crate::synthesis::DeliveryKind::Final);
    let mut team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Availability".into(),
                goal: "Check totals".into(),
                agents,
                files: vec![],
            },
        )
        .unwrap();
    test_team(rt, &mut team, "a", "b");
    (fixture, team)
}

#[test]
fn a_fast_sender_finishing_before_admission_keeps_idle_work_separate() {
    use crate::harness::{capacity_offer::SideTurn, ready_wave};
    let (_fixture, mut t) = fixture();
    t.agents[0].status = "completed".into();
    t.tunnels.push(
        serde_json::from_value(json!({
            "id":"check","topic":"totals","participants":["a","b"],"status":"open",
            "created_at":"now","updated_at":"now",
            "messages":[{"id":"verify","seq":1,"from":"a","to":"b",
                "text":"check the total", "kind":"cowork_invite","idle_only":true,
                "expects_reply":true,"at":"now","session_id":"a","task_id":"task",
                "turn_id":"turn","run_id":"run"}]
        }))
        .unwrap(),
    );
    let runnable = ready_wave(&t, &Default::default());
    assert_eq!(runnable.len(), 1);
    assert_eq!(runnable[0].agent.id, "b");
    assert!(runnable[0].cowork_only);
    let ids = tunnel::begin_side_turn(&mut t, "b");
    let side = SideTurn::scope(&t, "b", &ids);
    assert!(side.idle_only());
    let answer = json!({"action":"decline_work","tunnel_id":"check","reply_to":"verify"});
    assert!(side.allows("agent_tunnel", &answer));
    let mut unrelated = answer;
    unrelated["reply_to"] = json!("some-other-invite");
    assert!(!side.allows("agent_tunnel", &unrelated));
    t.tunnels[0].status = "closed".into();
    let main = ready_wave(&t, &Default::default());
    assert_eq!(main.len(), 1);
    assert!(!main[0].cowork_only);
}

#[test]
fn primary_work_keeps_its_place_and_active_files_remain_claimed() {
    let (_fixture, mut t) = fixture();
    assert_eq!(blocked(&t, "a"), ["b"]);
    assert_eq!(candidates(&t, "a"), ["b"]);
    assert!(candidates(&t, "b").is_empty());
    t.execution_budget
        .as_mut()
        .unwrap()
        .agent_ids
        .push("c".into());
    assert!(candidates(&t, "a").is_empty());
    t.agents[2].status = "running".into();
    assert_eq!(candidates(&t, "a"), ["b"]);
    t.execution_budget.as_mut().unwrap().max_parallel = 2;
    assert!(candidates(&t, "a").is_empty());
    t.agents[2].status = "completed".into();
    assert_eq!(candidates(&t, "a"), ["b"]);
    t.agents[0].files = vec!["report.md".into()];
    t.agents[1].files = vec!["Report.md".into()];
    assert!(candidates(&t, "a").is_empty());
    t.agents[1].files.clear();
    t.execution_budget.as_mut().unwrap().max_agent_runs = 2;
    assert!(candidates(&t, "a").is_empty());
}

#[test]
fn recheck_suppresses_stale_waiting_or_already_reserved_roles() {
    let (_fixture, team) = fixture();
    let skip = |change: fn(&mut Team)| {
        let mut current = team.clone();
        change(&mut current);
        assert!(candidates(&current, "a").is_empty());
    };
    skip(|t| t.admin = None);
    skip(|t| t.status = "cancelling".into());
    skip(|t| t.agents[0].status = "waiting_input".into());
    skip(|t| t.agents[1].task_id = Some("previous".into()));
    skip(|t| t.agents[1].run_id = Some("previous".into()));
    skip(|t| t.agents[1].output = "old".into());
    skip(|t| t.agents[1].depends_on.clear());
    skip(|t| t.agents[1].subagent_id = None);
    skip(|t| t.agents[1].session_id = t.agents[0].session_id.clone());
    skip(|t| t.dispatch_agent_ids = Some(vec!["a".into(), "b".into()]));
    skip(|t| {
        t.tunnel_turns.insert("b".into(), 2);
    });
    skip(|t| {
        t.tunnel_turns.insert("other".into(), 8);
    });
    skip(|t| TeamStore::event(t, Some("a"), "final_review", "finish"));
    let mut t = team;
    t.tunnels.push(
        serde_json::from_value(json!({
            "id":"help", "participants":["a","b"], "topic":"totals","status":"open",
            "created_at":"now","updated_at":"now",
            "messages":[{"id":"info","seq":1,"from":"a","to":"b","text":"ok",
                "kind":"message","expects_reply":false,"at":"now",
                "session_id":"a","turn_id":"turn","run_id":"run","task_id":"task"}]
        }))
        .unwrap(),
    );
    assert_eq!(candidates(&t, "a"), ["b"]);
    t.tunnels[0].messages[0].expects_reply = true;
    assert!(candidates(&t, "a").is_empty());
}

#[test]
fn the_invitation_turn_is_counted_once_and_main_roles_retain_their_request() {
    let (fixture, mut t) = fixture();
    let rt = &fixture.runtime;
    t.usage_budget = Some(
        TeamBudget::new(Limits {
            max_requests: Some(6),
            max_tokens: Some(6 * REFERENCE_TOKENS),
            ..Default::default()
        })
        .unwrap(),
    );
    assert_eq!(offer(rt, &t, "a"), ["b"]);
    t.usage_budget.as_mut().unwrap().requests = 1;
    assert!(offer(rt, &t, "a").is_empty());
    assert_eq!(available(rt, &t, "a"), ["b"]);
    t.usage_budget.as_mut().unwrap().tokens = REFERENCE_TOKENS + 1;
    assert!(available(rt, &t, "a").is_empty());
    t.usage_budget.as_mut().unwrap().tokens = 0;
    let project = rt
        .set_project_budget(
            None,
            Some(Limits {
                max_requests: Some(4),
                ..Default::default()
            }),
            Cycle::Manual,
        )
        .unwrap();
    assert!(available(rt, &t, "a").is_empty());
    assert_eq!(rt.project_budget().unwrap().requests, 0);
    rt.set_project_budget(project.revision.as_deref(), None, Cycle::Manual)
        .unwrap();
    assert_eq!(available(rt, &t, "a"), ["b"]);
    t.usage_budget.as_mut().unwrap().limits.max_usd = Some(1.);
    assert!(available(rt, &t, "a").is_empty());
}

#[test]
fn side_work_requires_a_live_session_and_usable_current_profile() {
    let (fixture, mut t) = fixture();
    let rt = &fixture.runtime;
    assert_eq!(available(rt, &t, "a"), ["b"]);
    let chat = rt.sessions.get_or_load(&t.agents[1].session_id).unwrap();
    chat.write().archived = true;
    assert!(available(rt, &t, "a").is_empty());
    chat.write().archived = false;
    t.agents[1].profile_id = "unconfigured".into();
    assert!(available(rt, &t, "a").is_empty());
    t.agents[2].depends_on = vec!["a".into()];
    t.execution_budget
        .as_mut()
        .unwrap()
        .agent_ids
        .push("c".into());
    assert_eq!(available(rt, &t, "a"), ["c"]);
    let mut gateway = crate::kei::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    gateway.profiles[0].vision = false;
    crate::kei::save_kei_config(&rt.outer_home, &gateway).unwrap();
    t.agents[2].requires_vision = true;
    assert!(available(rt, &t, "a").is_empty());
}
