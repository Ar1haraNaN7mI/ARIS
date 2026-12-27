use super::*;
use crate::memory_sync::tests::{reply, revise, search};
use crate::{
    project_memory::{Actor, MemoryTrace, ResultSource},
    synthesis::impact::memory_updates,
    tests::RuntimeFixture,
};
use chrono::Utc;

fn ready(rt: &Runtime, id: &str, version: u64) -> Value {
    let snapshot = memory_updates(rt).unwrap();
    match collect(rt, &snapshot, id, version).unwrap() {
        Evidence::Ready(value) => value,
        other => panic!("expected review, got {other:?}"),
    }
}

#[test]
fn reads_only_exact_completed_answers_and_their_original_versions() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let v1 = rt.project_memory.save("结算日", "按签收日", None).unwrap();
    let other = rt
        .project_memory
        .save("private note", "private body", None)
        .unwrap();
    let sid = rt.sessions.create().read().id.clone();
    let answer = "按签收日确认。".repeat(3000);
    reply(rt, &sid, "first", &answer, search(&v1));
    reply(
        rt,
        &sid,
        "next",
        "private unrelated message",
        search(&other),
    );
    let v2 = revise(rt, &v1, "按发货日");
    let recipient = rt.sessions.create().read().id.clone();
    let mut trace = MemoryTrace::default();
    trace.record_result(
        ResultSource {
            result_id: "private result".into(),
            ..Default::default()
        },
        vec![(
            ReferenceKey {
                id: v2.id.clone(),
                updated_at: v2.updated_at,
            },
            "searched".into(),
        )],
    );
    reply(rt, &recipient, "received", "沿用报告中的发货日", trace);
    let v3 = revise(rt, &v2, "按出库日");
    reply(
        rt,
        &sid,
        "latest",
        "private prompt only",
        MemoryTrace::from_context(&json!({"entries":[v3]})),
    );
    let _changed_other = revise(rt, &other, "private new body");
    let packet = ready(rt, &v1.id, 3);
    assert_eq!(packet["current"]["content"], v3.content);
    assert_eq!(packet["previous"][0]["content"], v1.content);
    assert_eq!(packet["previous"][1]["content"], v2.content);
    let data = packet["evidence"].as_array().unwrap();
    assert_eq!(data.len(), 2);
    assert!(data
        .iter()
        .any(|e| e["version"] == 1 && e["relation"] == "searched" && e["text"] == answer));
    assert!(data
        .iter()
        .any(|e| e["version"] == 2 && e["relation"] == "result"));
    assert!(!packet.to_string().contains("private"));
    assert_eq!(packet, ready(rt, &v1.id, 3));

    let before_move = memory_updates(rt).unwrap();
    reply(rt, &sid, "confirmed", "已核对", search(&v3));
    rt.sessions.set_archived(&recipient, true).unwrap();
    let updated = memory_updates(rt).unwrap();
    assert!(matches!(
        collect(rt, &updated, &v1.id, 3).unwrap(),
        Evidence::Skipped(_)
    ));
    let other_project = rt.workspace_root.join("another");
    std::fs::create_dir(&other_project).unwrap();
    rt.sessions.get(&sid).unwrap().write().cwd = Some(other_project.to_string_lossy().into_owned());
    assert!(matches!(
        collect(rt, &before_move, &v1.id, 3).unwrap(),
        Evidence::Skipped(_)
    ));
}

#[test]
fn prompt_only_secret_unfinished_and_changed_receipts_never_supply_answer_bodies() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let note = rt.project_memory.save("交付时间", "上午", None).unwrap();
    for (turn, text, trace) in [
        (
            "provided",
            "private context",
            MemoryTrace::from_context(&json!({"entries":[note]})),
        ),
        ("sensitive", "password=private", search(&note)),
        ("unfinished", "private progress", search(&note)),
        ("changed", "private changed", search(&note)),
    ] {
        let sid = rt.sessions.create().read().id.clone();
        reply(rt, &sid, turn, text, trace);
        if turn == "unfinished" {
            rt.sessions.get(&sid).unwrap().write().events.pop();
        }
    }
    let sid = rt.sessions.create().read().id.clone();
    reply(
        rt,
        &sid,
        "cited",
        "【记忆：交付时间】上午交稿",
        MemoryTrace::from_context(&json!({"entries":[note]})),
    );
    let current = revise(rt, &note, "下午");
    let mut updates = memory_updates(rt).unwrap();
    let row = updates
        .readers
        .iter_mut()
        .find(|r| r.latest.turn_id == "changed")
        .unwrap();
    row.previous.as_mut().unwrap().at += chrono::Duration::nanoseconds(1);
    let Evidence::Ready(data) = collect(rt, &updates, &note.id, 2).unwrap() else {
        panic!()
    };
    assert_eq!(data["evidence"].as_array().unwrap().len(), 1);
    assert_eq!(data["evidence"][0]["relation"], "cited");
    assert!(!data.to_string().contains("private"));
    let mut live = search(&current);
    live.track_turn(&rt.project_memory, &sid, "current");
    assert!(matches!(
        collect(rt, &updates, &note.id, 2).unwrap(),
        Evidence::Deferred(_)
    ));
    drop(live);
    rt.project_memory
        .rollback(
            &note.id,
            1,
            &current.updated_at.to_rfc3339(),
            Actor::user("panel"),
        )
        .unwrap();
    assert!(matches!(
        collect(rt, &updates, &note.id, 2).unwrap(),
        Evidence::Deferred(_)
    ));
    let mut latest = memory_updates(rt).unwrap();
    assert!(matches!(
        collect(rt, &latest, &note.id, 3).unwrap(),
        Evidence::Skipped(_)
    ));
    latest.notes.clear();
    latest.incomplete = true;
    assert!(matches!(
        collect(rt, &latest, &note.id, 3).unwrap(),
        Evidence::Deferred(_)
    ));
}

#[test]
fn rechecking_the_author_does_not_supersede_an_old_publication_or_its_dependents() {
    use aris_protocol::{GoalSpec, RunState, TaskRecord, TeamTaskOwner};
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let note = rt
        .project_memory
        .save("研究方案", "论文实验采用双盲", None)
        .unwrap();
    let other = rt
        .project_memory
        .save("private scope", "private March", None)
        .unwrap();
    let spec = serde_json::from_value(json!({
        "name":"论文审阅","goal":"private team goal",
        "agents":[
            {"id":"writer","name":"撰稿","profile_id":"gpt","files":["study.md"]},
            {"id":"editor","name":"编辑","profile_id":"gpt","depends_on":["writer"]}
        ]
    }))
    .unwrap();
    let mut team = rt.teams.create(rt, spec).unwrap();
    let ledger = rt
        .workspace_outer
        .join("teams")
        .join(&team.id)
        .join("team.json");
    for i in 0..team.agents.len() {
        let agent = &mut team.agents[i];
        let mut task = TaskRecord::new(GoalSpec::new("private assignment")).unwrap();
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
        let trace = if i == 0 {
            search(&note)
        } else {
            search(&other)
        };
        reply(
            rt,
            &agent.session_id,
            "publish",
            "private old report",
            trace,
        );
        if i == 0 {
            std::fs::write(rt.workspace_root.join("study.md"), "private draft").unwrap();
            let session = rt.sessions.get(&agent.session_id).unwrap();
            session.write().events.splice(
                2..2,
                [
                    SessionEvent::ToolCall {
                        id: "write".into(),
                        call_id: "file".into(),
                        name: "write_file".into(),
                        arguments: json!({"path":"study.md"}),
                        at: Utc::now(),
                    },
                    SessionEvent::ToolResult {
                        id: "written".into(),
                        call_id: "file".into(),
                        name: "write_file".into(),
                        ok: true,
                        content: "ok".into(),
                        at: Utc::now(),
                    },
                ],
            );
            rt.sessions.persist_now_result(&session).unwrap();
        }
        rt.tasks
            .transition_run(&run.id, RunState::Completed)
            .unwrap();
        rt.tasks
            .transition_task(&task.id, TaskState::Completed)
            .unwrap();
        agent.status = "completed".into();
        agent.output = "private old report".into();
        agent.subagent_id = Some(subagent_id);
        agent.task_id = Some(task.id.clone());
        agent.run_id = Some(run.id.clone());
        let agent = &team.agents[i];
        let prepared = synthesis::prepare(rt, &team, agent, String::new()).unwrap();
        synthesis::capture(rt, &team, agent, &task.id, Some(&run.id), &prepared).unwrap();
    }
    team.status = "completed".into();
    std::fs::write(&ledger, serde_json::to_vec(&team).unwrap()).unwrap();
    let current = revise(rt, &note, "论文实验采用单盲");
    reply(
        rt,
        &team.agents[0].session_id,
        "recheck",
        "private newer answer",
        search(&current),
    );
    let packet = ready(rt, &note.id, 2);
    assert!(!packet.to_string().contains("private"));
    assert_eq!(packet["scientific"], true);
    let rows = packet["evidence"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["relation"], "direct");
    assert_eq!(rows[0]["files"], json!(["study.md"]));
    assert_eq!(rows[1]["role"], "编辑");
    assert_eq!(rows[1]["relation"], "downstream");
    assert_eq!(rows[1]["versions"], json!([1]));

    let snapshot = memory_updates(rt).unwrap();
    revise(rt, &other, "private April");
    let Evidence::Ready(again) = collect(rt, &snapshot, &note.id, 2).unwrap() else {
        panic!("a concurrent update to a different note should leave this review unchanged")
    };
    assert_eq!(again, packet);
    team.status = "waiting_input".into();
    std::fs::write(&ledger, serde_json::to_vec(&team).unwrap()).unwrap();
    assert!(matches!(
        collect(rt, &snapshot, &note.id, 2).unwrap(),
        Evidence::Deferred(_)
    ));
    team.archived = true;
    std::fs::write(&ledger, serde_json::to_vec(&team).unwrap()).unwrap();
    assert!(matches!(
        collect(rt, &snapshot, &note.id, 2).unwrap(),
        Evidence::Skipped(_)
    ));
}
