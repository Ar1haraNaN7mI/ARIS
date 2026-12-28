use super::*;
use crate::{
    harness::{
        tests::{agent, team},
        TeamMessage,
    },
    synthesis::DeliveryKind,
    tests::RuntimeFixture,
};
use aris_protocol::GoalSpec;

fn native(rt: &Runtime, team: &Team, prompt: &str, state: TaskState) -> (String, Option<String>) {
    let author = &team.agents[0];
    let mut task = TaskRecord::new(GoalSpec::new(prompt)).unwrap();
    task.session_id = Some(author.session_id.clone());
    task.owner = Some(rt.teams.task_owner(team, author).unwrap());
    let id = rt.tasks.create_task(task).unwrap().id;
    if state == TaskState::Queued {
        return (id, None);
    }
    rt.tasks.transition_task(&id, TaskState::Running).unwrap();
    let run = rt.tasks.create_run(&id, 1).unwrap();
    let next = match state {
        TaskState::Completed => RunState::Completed,
        TaskState::Cancelled => RunState::Cancelled,
        TaskState::Running => RunState::Running,
        _ => RunState::Failed,
    };
    rt.tasks.transition_run(&run.id, next).unwrap();
    rt.tasks.transition_task(&id, state).unwrap();
    (id, Some(run.id))
}

fn published(rt: &Runtime, delivery: Option<DeliveryKind>) -> Team {
    let mut author = agent("writer", &[], &[]);
    author.status = "completed".into();
    author.session_id = rt.sessions.create().read().id.clone();
    author.delivery = delivery;
    author.output = "Original result".into();
    let mut original = team(vec![author]);
    TeamStore::register_workers(&mut original);
    original.status = "completed".into();
    let (task, run) = native(rt, &original, "Original", TaskState::Completed);
    original.agents[0].task_id = Some(task);
    original.agents[0].run_id = run;
    original
}

fn start(team: &mut Team) {
    begin(team, "writer").unwrap();
    assert!(is_active(team));
    assert!(begin(team, "writer").is_err());
    team.messages.push(TeamMessage {
        id: "request".into(),
        agent_id: Some("writer".into()),
        text: "review".into(),
        source: Some("user".into()),
        workflow_task: None,
        scientific_workflow: false,
        at: super::super::now(),
        queued: false,
        cascade: false,
    });
    TeamStore::event(team, Some("writer"), "proposal_followup", "request");
    TeamStore::event(team, None, "started", "starting");
    team.status = "running".into();
    team.agents[0].status = "running".into();
    team.dispatch_agent_ids = Some(vec!["writer".into()]);
}

fn prompt() -> String {
    let brief = json!({"type":"aris.brief","agent_id":"writer",
        "instructions":[{"id":"request","source":"user","text":"review","to":"writer"}]});
    format!("Answer only.\n{brief}")
}

#[tokio::test]
async fn retains_publication_and_real_outcome_after_all_side_task_exits() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    for (delivery, state, status) in [
        (Some(DeliveryKind::Final), TaskState::Completed, "completed"),
        (Some(DeliveryKind::Supporting), TaskState::Failed, "failed"),
        (
            Some(DeliveryKind::Independent),
            TaskState::Cancelled,
            "cancelled",
        ),
        (None, TaskState::Running, "interrupted"),
        (None, TaskState::Queued, "interrupted"),
    ] {
        let original = published(rt, delivery);
        let mut t = original.clone();
        start(&mut t);
        let (id, run) = native(rt, &t, &prompt(), state);
        if state != TaskState::Queued {
            TeamStore::event(&mut t, Some("writer"), "consultation_started", &id);
        }
        if state == TaskState::Completed {
            // The normal consultation branch has already restored the primary task.
            let receipt = json!({"message_id":"request","session_id":t.agents[0].session_id,
                "turn_id":"answer", "task_id":id, "run_id":run,
                "retained_task_id":t.agents[0].task_id,"retained_run_id":t.agents[0].run_id});
            TeamStore::event(
                &mut t,
                Some("writer"),
                "consultation_preserved",
                &receipt.to_string(),
            );
        } else {
            t.agents[0].task_id = Some(id.clone());
            t.agents[0].run_id = run.clone();
            t.agents[0].error = Some("side task stopped".into());
        }
        if status == "interrupted" {
            TeamStore::event(&mut t, None, "interrupted", "unexpected exit");
            t.status = "failed".into();
        } else {
            t.status = status.into();
        }
        t.agents[0].status.clone_from(&t.status);
        assert!(finish(rt, &mut t).unwrap());
        assert!(!is_active(&t));
        assert!(!finish(rt, &mut t).unwrap());
        assert_eq!(t.status, "completed");
        assert_eq!(t.dispatch_agent_ids, original.dispatch_agent_ids);
        assert_eq!(json!(t.agents[0]), json!(original.agents[0]));
        let end = t.events.last().unwrap();
        assert_eq!(end.kind, CLOSE);
        let receipt = serde_json::from_str::<Value>(&end.message).unwrap();
        assert_eq!(receipt["status"], status);
        assert_eq!(receipt["task_id"], id);
        assert_eq!(receipt["run_id"], json!(run));
        let task = rt.tasks.task(&id).unwrap();
        assert!(retained(&rt.tasks, &t.events, &t.agents[0], &task));
        let mut wrong = task.clone();
        wrong.goal.outcome = "unrelated request".into();
        assert!(!retained(&rt.tasks, &t.events, &t.agents[0], &wrong));
        let mut unrelated = task;
        unrelated.id = "later".into();
        assert!(!retained(&rt.tasks, &t.events, &t.agents[0], &unrelated));
        rt.teams.save(&t).unwrap();
        rt.teams.reconcile_tasks(&rt.tasks).unwrap();
        let reloaded = rt.teams.read(&t.id).unwrap();
        assert_eq!(reloaded.agents[0].task_id, original.agents[0].task_id);
        assert_eq!(reloaded.agents[0].run_id, original.agents[0].run_id);
    }
}

#[tokio::test]
async fn early_failure_cannot_consume_a_later_dispatch_or_mutate_its_task() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut t = published(rt, None);
    let primary = t.agents[0].task_id.clone().unwrap();
    start(&mut t);
    t.status = "failed".into();
    assert!(finish(rt, &mut t).unwrap());
    assert_eq!(rt.tasks.task(&primary).unwrap().state, TaskState::Completed);
    assert_eq!(t.agents[0].task_id.as_ref(), Some(&primary));
    start(&mut t);
    let (other, run) = native(rt, &t, "Different assignment", TaskState::Running);
    t.agents[0].task_id = Some(other.clone());
    t.agents[0].run_id = run;
    assert!(finish(rt, &mut t).is_err());
    assert_eq!(rt.tasks.task(&other).unwrap().state, TaskState::Running);
    assert_eq!(t.agents[0].task_id, Some(other));
}

#[tokio::test]
async fn interrupted_between_native_creation_and_attachment_restores_the_original_once() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut t = published(rt, None);
    let writer = t.agents[0].clone();
    start(&mut t);
    rt.teams.save(&t).unwrap();
    let (id, _) = native(rt, &t, &prompt(), TaskState::Queued);
    let restored = rt.teams.get(&t.id).unwrap();
    assert_eq!(json!(restored.agents[0]), json!(writer));
    assert_eq!(restored.status, "completed");
    let task = rt.tasks.task(&id).unwrap();
    assert_eq!(task.state, TaskState::Failed);
    assert!(retained(&rt.tasks, &restored.events, &writer, &task));
    rt.teams.reconcile_tasks(&rt.tasks).unwrap();
    let reloaded = rt.teams.get(&t.id).unwrap();
    assert_eq!(json!(reloaded.agents[0]), json!(writer));
    assert_eq!(
        reloaded.events.iter().filter(|e| e.kind == CLOSE).count(),
        1
    );
}
