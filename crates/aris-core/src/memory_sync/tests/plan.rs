use super::*;
use crate::{
    harness::Team,
    synthesis::{self, impact::estimate::Revision},
};
use aris_protocol::{GoalSpec, RunState, TaskRecord, TaskState, TeamTaskOwner};

fn decide(
    rt: &Runtime,
    pointer: &CheckRequest,
    sequence: u64,
    status: DecisionStatus,
) -> AcceptedReview {
    let log = decide_review(
        rt,
        DecisionRequest {
            pointer: pointer.clone(),
            expected_sequence: sequence,
            status,
            note: Some(format!("内部跟进备注 {sequence}")),
        },
        DecisionVia::Cli,
    )
    .unwrap();
    AcceptedReview {
        pointer: pointer.clone(),
        expected_sequence: log.events.last().unwrap().sequence,
    }
}

#[test]
fn only_current_acceptances_enter_the_plan_and_answer_bodies_stay_private() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let first = watched(rt);
    let sid = rt.sessions.create().read().id.clone();
    reply(rt, &sid, "other", "财务内部答复", search(&first));
    let head = revise(rt, &first, "按到账日统计");
    let checks = settle_checks(rt, &head, &["A1", "A2"]);
    assert!(accepted_plan(rt).unwrap().items.is_empty());
    let one = decide(rt, &checks[0], 0, DecisionStatus::Accepted);
    let deferred = decide(rt, &checks[1], 0, DecisionStatus::Deferred);
    assert!(review_plan(rt, &[one.clone(), deferred]).is_err());
    let all = accepted_plan(rt).unwrap();
    assert_eq!(all.items.len(), 1);
    assert_eq!(all.items[0].check.id, "A1");
    assert_eq!(all.items[0].title, head.title);
    assert!(all.items[0].team_id.is_none() && all.items[0].unavailable.is_none());
    assert!(all.teams.is_empty());
    let two = decide(rt, &checks[1], 1, DecisionStatus::Accepted);
    let selected = [two.clone(), one.clone()];
    let ledger = rt.project_memory.home().join(FILE);
    let before = fs::read(&ledger).unwrap();
    let plan = review_plan(rt, &selected).unwrap();
    assert_eq!(plan.items.len(), 2);
    assert_eq!(plan.items[0].request.pointer.check_id, "A2");
    assert_eq!(plan.items[0].request.expected_sequence, 2);
    assert_eq!(plan.items[1].request.pointer.check_id, "A1");
    let text = serde_json::to_string(&plan).unwrap();
    for private in [
        "内部跟进备注",
        "财务内部答复",
        "四月按签收日确认",
        &first.content,
        &head.content,
        "memory-local-test-credential",
        "private user prompt",
        "private reasoning",
    ] {
        assert!(!text.contains(private));
    }
    let other = RuntimeFixture::new(Default::default(), true);
    assert!(review_plan(&other.runtime, &selected).is_err());
    assert!(review_plan(rt, &[one.clone(), one.clone()]).is_err());
    let mut stale = two.clone();
    stale.pointer.reviewed_at += chrono::Duration::nanoseconds(1);
    assert!(review_plan(rt, &[stale]).is_err());
    assert_eq!(fs::read(&ledger).unwrap(), before);

    // The second reply is now numbered A1 in the live evidence packet.
    // The original A1 cannot borrow its identity or suppress the valid A2.
    let source = resolve_check(rt, one.pointer.clone())
        .unwrap()
        .answer
        .unwrap();
    rt.sessions
        .set_archived(&source.source.session_id, true)
        .unwrap();
    let partial = review_plan(rt, &selected).unwrap();
    assert!(partial.items[0].unavailable.is_none());
    assert!(partial.items[1].unavailable.is_some());
    assert!(partial.items.iter().all(|item| item.team_id.is_none()));
    assert!(partial.teams.is_empty());
    assert_eq!(fs::read(&ledger).unwrap(), before);

    let _next = revise(rt, &head, "按确认日统计");
    assert!(review_plan(rt, &selected).is_err());
    assert!(accepted_plan(rt).unwrap().items.is_empty());
}

#[test]
fn identical_check_ids_on_different_notes_are_independent_even_after_withdrawal() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let first = watched(rt);
    let second = rt.project_memory.save("库存", "按在库量", None).unwrap();
    let sid = rt.sessions.create().read().id.clone();
    reply(rt, &sid, "stock", "库存报表。", search(&second));
    configure(rt, selection(rt, &[&first.id, &second.id])).unwrap();
    let mut requests = Vec::new();
    for (entry, text) in [(&first, "按到账日"), (&second, "按可用量")] {
        let head = revise(rt, entry, text);
        let pointer = settle_checks(rt, &head, &["A1"]).pop().unwrap();
        requests.push(decide(rt, &pointer, 0, DecisionStatus::Accepted));
    }
    let plan = review_plan(rt, &requests).unwrap();
    assert_eq!(plan.items.len(), 2);
    assert_eq!(plan.items[0].title, first.title);
    assert_eq!(plan.items[1].title, second.title);
    assert!(plan.items.iter().all(|step| step.unavailable.is_none()));
    configure(rt, selection(rt, &[&second.id])).unwrap();
    assert!(review_plan(rt, &requests).is_err());
    let available = accepted_plan(rt).unwrap();
    assert_eq!(available.items.len(), 1);
    assert_eq!(available.items[0].request.pointer.id, second.id);
    assert_eq!(available.items[0].request.pointer.check_id, "A1");
}

// Populate real completed task, run, session and publication receipts so the
// test goes through the same revision and dependency checks as dispatch.
fn publish(rt: &Runtime, note: &Entry) -> Team {
    let spec = serde_json::from_value(json!({
        "name": "月报组", "goal": "内部计划草稿",
        "agents": [
            {"id":"writer", "name":"主笔", "profile_id":"memory-test"},
            {"id":"editor", "name":"编辑", "profile_id":"memory-test", "depends_on":["writer"]}
        ]
    }))
    .unwrap();
    let mut team = rt.teams.create(rt, spec).unwrap();
    for index in 0..team.agents.len() {
        let agent = &mut team.agents[index];
        let mut task = TaskRecord::new(GoalSpec::new("核实统计口径")).unwrap();
        task.session_id = Some(agent.session_id.clone());
        let subagent_id = uuid::Uuid::new_v4().to_string();
        task.owner = Some(TeamTaskOwner {
            team_id: team.id.clone(),
            agent_id: agent.id.clone(),
            subagent_id: subagent_id.clone(),
            parent_session_id: None,
            workspace: rt.workspace_root.to_string_lossy().into_owned(),
        });
        let task = rt.tasks.create_task(task).unwrap();
        rt.tasks
            .transition_task(&task.id, TaskState::Running)
            .unwrap();
        let run = rt.tasks.create_run(&task.id, 1).unwrap();
        let trace = if index == 0 {
            search(note)
        } else {
            MemoryTrace::default()
        };
        agent.output = "内部交付正文".into();
        reply(rt, &agent.session_id, "publish", &agent.output, trace);
        rt.tasks
            .transition_run(&run.id, RunState::Completed)
            .unwrap();
        rt.tasks
            .transition_task(&task.id, TaskState::Completed)
            .unwrap();
        agent.status = "completed".into();
        agent.subagent_id = Some(subagent_id);
        agent.task_id = Some(task.id.clone());
        agent.run_id = Some(run.id.clone());
        let agent = &team.agents[index];
        let prepared = synthesis::prepare(rt, &team, agent, String::new()).unwrap();
        synthesis::capture(rt, &team, agent, &task.id, Some(&run.id), &prepared).unwrap();
    }
    team.status = "completed".into();
    let path = rt
        .workspace_outer
        .join("teams")
        .join(&team.id)
        .join("team.json");
    fs::write(path, serde_json::to_vec(&team).unwrap()).unwrap();
    team
}

#[tokio::test]
async fn accepted_deliveries_share_one_full_plan_per_team_and_dispatch_rechecks_the_selection() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let first = rt.project_memory.save("月报", "按发货日", None).unwrap();
    enable_checks(rt, &first.id);
    let mut teams = [publish(rt, &first), publish(rt, &first)];
    // The evidence packet orders identically named teams by their ID.
    teams.sort_by(|a, b| a.id.cmp(&b.id));
    let head = revise(rt, &first, "按结算日");
    let checks = settle_checks(rt, &head, &["D2", "D1", "D4", "A1"]);
    let requests = checks
        .iter()
        .map(|check| decide(rt, check, 0, DecisionStatus::Accepted))
        .collect::<Vec<_>>();
    let deliveries = &requests[..3];
    let plan = review_plan(rt, &requests).unwrap();
    assert_eq!(plan.teams.len(), 2);
    assert_eq!(plan.items.len(), 4);
    assert!(plan.items.iter().all(|item| item.unavailable.is_none()));
    assert_eq!(plan.items[0].team_id.as_ref(), Some(&teams[0].id));
    assert_eq!(plan.items[1].team_id.as_ref(), Some(&teams[0].id));
    assert_eq!(plan.items[2].team_id.as_ref(), Some(&teams[1].id));
    assert!(plan.items[3].team_id.is_none());
    let text = serde_json::to_string(&plan).unwrap();
    assert!(!text.contains("内部"));
    let mut revisions = Vec::new();
    for expected in &teams {
        let team = plan
            .teams
            .iter()
            .find(|team| team.team_id == expected.id)
            .unwrap();
        // D4 alone refers to the downstream editor. The writer must still
        // be disclosed, with both roles in the actual dependency order.
        assert_eq!(team.roles.len(), 2);
        for (role, agent) in team.roles.iter().zip(&expected.agents) {
            assert_eq!(role.agent_id, agent.id);
            assert_eq!(role.session_id, agent.session_id);
        }
        revisions.push(Revision {
            team_id: team.team_id.clone(),
            revision: team.revision.clone(),
        });
    }
    let verify =
        |checks: &[AcceptedReview], scope: &[Revision]| verify_review_teams(rt, checks, scope);
    verify(deliveries, &revisions).unwrap();
    verify(&deliveries[2..], &revisions[1..]).unwrap();
    assert!(verify(&requests, &revisions).is_err());
    assert!(verify(&deliveries[2..], &revisions[..1]).is_err());
    assert!(verify(&deliveries[2..], &revisions).is_err());
    assert!(verify(deliveries, &revisions[..1]).is_err());
    assert!(verify(
        &[deliveries[0].clone(), deliveries[0].clone()],
        &revisions[..1]
    )
    .is_err());
    let mut forged = revisions[1].clone();
    forged.revision.push('0');
    assert!(verify(&deliveries[2..], &[forged]).is_err());

    // Another host appends a comment while keeping the status accepted.
    // Confirming the old estimate must fail even before a later dismissal.
    let other = Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let refreshed = decide(&other, &checks[0], 1, DecisionStatus::Accepted);
    assert!(verify(deliveries, &revisions).is_err());
    verify(&deliveries[2..], &revisions[1..]).unwrap();
    verify(std::slice::from_ref(&refreshed), &revisions[..1]).unwrap();
    let dismissed = decide(&other, &checks[0], 2, DecisionStatus::Dismissed);
    assert!(verify(&[refreshed], &revisions[..1]).is_err());
    assert!(verify(&[dismissed], &revisions[..1]).is_err());
    // A confirmation that raced a CLI dismissal must stop before looking up
    // prices, persisting a queue or touching either of the candidate teams.
    let rejected = synthesis::impact::queue::start_accepted(
        rt.clone(),
        synthesis::impact::queue::InboxRequest {
            revisions: revisions[..1].to_vec(),
            concurrency: 1,
            budget_usd: None,
        },
        deliveries[..1].to_vec(),
    )
    .await;
    assert!(rejected.err().unwrap().to_string().contains("采纳记录"));
    assert!(synthesis::impact::queue::status(rt).unwrap().is_none());

    // A changed team ledger invalidates just that team's receipt, even
    // though its accepted event and all the visible names still match.
    teams[1].goal.push_str("，新增一项复核");
    let path = rt
        .workspace_outer
        .join("teams")
        .join(&teams[1].id)
        .join("team.json");
    fs::write(path, serde_json::to_vec(&teams[1]).unwrap()).unwrap();
    let remaining = &deliveries[1..];
    let next = review_plan(rt, remaining).unwrap();
    assert!(next.items[0].unavailable.is_none());
    assert!(next.items[1].unavailable.is_some() && next.items[1].team_id.is_none());
    assert_eq!(next.teams.len(), 1);
    assert_eq!(next.teams[0].team_id, teams[0].id);
    assert!(verify(remaining, &revisions).is_err());
    verify(&remaining[..1], &revisions[..1]).unwrap();
    assert!(synthesis::impact::queue::status(rt).unwrap().is_none());
}
