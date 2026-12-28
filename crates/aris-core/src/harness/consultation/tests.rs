use super::*;
use crate::harness::{
    apply_queued_messages,
    budget::Limits,
    native_tests::{
        file_tools, fixture, request, settled, worker, worker_packet, worker_tool_reply,
    },
    tests::{agent, team},
    TeamSpec, TeamStore,
};

#[test]
fn only_a_fresh_explicit_single_user_request_selects_discussion() {
    let mut author = agent("author", &[], &[]);
    author.status = "completed".into();
    author.task_id = Some("published".into());
    author.run_id = Some("original".into());
    author.delivery = Some(DeliveryKind::Independent);
    author.output = "article".into();
    let mut original = team(vec![author]);
    original.status = "completed".into();
    original.messages.push(TeamMessage {
        id: "request".into(),
        source: Some("user".into()),
        agent_id: Some("author".into()),
        text: format!("{MARKER}\r\n核对统计口径。"),
        queued: true,
        cascade: false,
        at: super::super::now(),
        workflow_task: None,
        scientific_workflow: false,
    });
    let mut candidate = original.clone();
    apply_queued_messages(&mut candidate);
    assert_eq!(pending(&candidate).unwrap().output, "article");
    TeamStore::event(&mut candidate, None, "started", "");
    assert!(starting(&candidate, &candidate.agents[0]));
    TeamStore::event(&mut candidate, Some("author"), "agent_started", "");
    assert!(!starting(&candidate, &candidate.agents[0]));
    TeamStore::event(&mut candidate, None, "started", "");
    assert!(!starting(&candidate, &candidate.agents[0]));
    for variant in 0..8 {
        let mut t = original.clone();
        match variant {
            0 => t.messages[0].text = format!("引用\n{MARKER}"),
            1 => t.messages[0].text = format!("{MARKER} 改稿"),
            2 => t.messages[0].cascade = true,
            3 => t.messages[0].agent_id = None,
            4 => t.messages[0].source = Some("admin".into()),
            5 => t.status = "running".into(),
            6 => t.agents[0].status = "failed".into(),
            _ => {
                let mut earlier = t.messages[0].clone();
                earlier.id = "revision".into();
                earlier.text = "改稿".into();
                t.messages.insert(0, earlier);
            }
        }
        apply_queued_messages(&mut t);
        assert!(pending(&t).is_none());
        assert!(t.agents[0].output.is_empty());
    }
}

#[tokio::test]
async fn consultations_keep_the_file_receipt_across_restart_and_bill_once_then_publish_a_revision()
{
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    let mut author = worker("author", &[]);
    author.delivery = Some(DeliveryKind::Final);
    author.files = vec!["report.md".into()];
    let team = rt
        .teams
        .create_with_budget(
            rt,
            TeamSpec {
                name: "Monthly report".into(),
                goal: "Write the shipping report.".into(),
                files: author.files.clone(),
                agents: vec![author],
            },
            Some(Limits {
                max_requests: Some(10),
                ..Default::default()
            }),
        )
        .unwrap();
    let id = &team.id;
    rt.teams.start(rt.clone(), id).unwrap();
    worker_tool_reply(
        request(&mut rx).await,
        "first-write",
        "write_file",
        json!({"path":"report.md","content":"April freight, 1,405 shipments."}),
    );
    request(&mut rx)
        .await
        .reply
        .send("Report saved in report.md.".into())
        .unwrap();
    let original = settled(rt, id).await;
    assert_eq!(original.status, "completed", "{:?}", original.events);
    let before = crate::synthesis::deliverable(rt, &original)
        .unwrap()
        .unwrap();
    assert!(!before.stale);
    for round in 1..=2 {
        let instruction = format!("{MARKER}\nCheck whether the thread is closed. Round {round}.");
        rt.teams
            .submit_followup(id, Some("author"), &instruction, false)
            .await
            .unwrap();
        rt.teams.start(rt.clone(), id).unwrap();
        let req = request(&mut rx).await;
        let packet = worker_packet(&req);
        assert_eq!(packet["instructions"].as_array().unwrap().len(), 1);
        assert_eq!(packet["instructions"][0]["text"], instruction);
        assert!(packet.get("owned_output_files").is_none());
        let task = rt
            .tasks
            .task_for_session(&original.agents[0].session_id)
            .unwrap();
        assert!(crate::synthesis::delivery_check(rt, &task.id)
            .unwrap()
            .is_none());
        req.reply.send("The thread is closed.".into()).unwrap();
        let done = settled(rt, id).await;
        assert_eq!(done.status, "completed", "{:?}", done.events);
        assert_eq!(done.agents[0].output, original.agents[0].output);
        assert_eq!(done.agents[0].task_id, original.agents[0].task_id);
        let task = rt.tasks.task(&task.id).unwrap();
        assert_ne!(Some(&task.id), before.task_id.as_ref());
        assert!(retained(&rt.tasks, &done.events, &done.agents[0], &task));
        let mut wrong = task.clone();
        wrong.id = "unrelated".into();
        assert!(!retained(&rt.tasks, &done.events, &done.agents[0], &wrong));
        rt.teams.reconcile_tasks(&rt.tasks).unwrap();
        let reloaded = rt.teams.get(id).unwrap();
        let budget = reloaded.usage_budget.as_ref().unwrap();
        assert_eq!((budget.requests, budget.in_flight), (2 + round, 0));
        assert_eq!(reloaded.agents[0].run_id, before.run_id);
        let after = crate::synthesis::deliverable(rt, &reloaded)
            .unwrap()
            .unwrap();
        assert!(!after.stale);
        assert_eq!(after.snapshot_at, before.snapshot_at);
        assert_eq!(after.artifacts, before.artifacts);
    }
    rt.teams
        .submit_followup(
            id,
            Some("author"),
            "Update the report to include returns.",
            false,
        )
        .await
        .unwrap();
    rt.teams.start(rt.clone(), id).unwrap();
    let req = request(&mut rx).await;
    let packet = worker_packet(&req);
    assert_eq!(packet["owned_output_files"], json!(["report.md"]));
    assert_eq!(packet["instructions"].as_array().unwrap().len(), 1);
    assert!(!packet["instructions"].to_string().contains(MARKER));
    worker_tool_reply(
        req,
        "revise",
        "write_file",
        json!({"path":"report.md","content":"April freight, 1,405 shipments and 13 returns."}),
    );
    request(&mut rx)
        .await
        .reply
        .send("Updated report.md.".into())
        .unwrap();
    let revised = settled(rt, id).await;
    assert_eq!(revised.status, "completed", "{:?}", revised.events);
    let result = crate::synthesis::deliverable(rt, &revised)
        .unwrap()
        .unwrap();
    assert!(!result.stale);
    assert_ne!(result.task_id, before.task_id);
    assert_ne!(result.run_id, before.run_id);
    assert!(result.artifacts[0].text.contains("13 returns"));
    assert_eq!(revised.usage_budget.unwrap().requests, 6);
    assert!(rx.is_empty());
    server.abort();
}
