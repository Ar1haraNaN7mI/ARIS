use super::*;
use crate::memory_sync::tests::{reply, revise, search};
use crate::{
    project_memory::{Actor, MemoryTrace, ResultSource},
    synthesis::impact::memory_updates,
    tests::RuntimeFixture,
};
use chrono::Utc;

fn ready(rt: &Runtime, id: &str, version: u64) -> Packet {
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
    let packet = ready(rt, &v1.id, 3).body;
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
    assert_eq!(packet, ready(rt, &v1.id, 3).body);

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
fn local_sources_survive_renumbering_and_bind_exact_answers_and_versions() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let note = rt.project_memory.save("截止日", "周一", None).unwrap();
    let mut sessions: [_; 2] = std::array::from_fn(|_| rt.sessions.create().read().id.clone());
    sessions.sort();
    for sid in &sessions {
        reply(rt, sid, "same-turn", "相同的回答。", search(&note));
    }
    let current = revise(rt, &note, "周二");
    let packet = ready(rt, &note.id, 2);
    let source = &packet.sources["A2"];
    assert_ne!(&packet.sources["A1"], source);
    assert_eq!(source.kind(), "answer");
    assert_eq!(source.agent_id(), None);
    let local = serde_json::to_string(source).unwrap();
    assert_eq!(&serde_json::from_str::<Source>(&local).unwrap(), source);
    for private in ["相同的回答", &current.content, &note.content, "private"] {
        assert!(!local.contains(private));
    }
    let body = packet.body.to_string();
    for private in [
        sessions[0].as_str(),
        sessions[1].as_str(),
        note.id.as_str(),
        "same-turn",
        "receipt",
        "target",
    ] {
        assert!(!body.contains(private));
    }
    rt.sessions.set_archived(&sessions[0], true).unwrap();
    let updates = memory_updates(rt).unwrap();
    assert_eq!(
        source.answer(&updates, &note.id).unwrap().source.session_id,
        sessions[1]
    );
    assert!(source.answer(&updates, "other").is_none());
    assert!(source.delivery(&updates).is_none());
    assert!(packet.sources["A1"].answer(&updates, &note.id).is_none());
    assert_eq!(&ready(rt, &note.id, 2).sources["A1"], source);

    let history = rt.project_memory.sync_history(&note.id).unwrap();
    for index in [0, 1] {
        let mut altered = history.clone();
        altered[index].entry.content.push('！');
        let Evidence::Ready(changed) = records(
            rt,
            &updates,
            &altered[1],
            &BTreeMap::from([(1, &altered[0])]),
        )
        .unwrap() else {
            panic!()
        };
        assert_ne!(&changed.sources["A1"], source);
    }
    let session = rt.sessions.get(&sessions[1]).unwrap();
    for event in &mut session.write().events {
        if let SessionEvent::AssistantMessage { text, .. } = event {
            text.push('！');
        }
    }
    assert_ne!(&ready(rt, &note.id, 2).sources["A1"], source);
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
    let Evidence::Ready(Packet { body: data, .. }) = collect(rt, &updates, &note.id, 2).unwrap()
    else {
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
    crate::memory_sync::tests::enable_checks(rt, &note.id);
    let spec = serde_json::from_value(json!({
        "name":"论文审阅","goal":"private team goal",
        "agents":[
            {"id":"writer","name":"撰稿","profile_id":"memory-test","files":["study.md"]},
            {"id":"editor","name":"编辑","profile_id":"memory-test","depends_on":["writer"]}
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
    let Packet {
        body: packet,
        sources,
    } = ready(rt, &note.id, 2);
    assert!(!packet.to_string().contains("private"));
    assert_eq!(packet["scientific"], true);
    let rows = packet["evidence"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["relation"], "direct");
    assert_eq!(rows[0]["files"], json!(["study.md"]));
    assert_eq!(rows[1]["role"], "编辑");
    assert_eq!(rows[1]["relation"], "downstream");
    assert_eq!(rows[1]["versions"], json!([1]));

    let requests = crate::memory_sync::tests::settle_checks(rt, &current, &["D2", "D1"]);
    for (req, role) in requests.iter().zip(["editor", "writer"]) {
        let link = crate::memory_sync::resolve_check(rt, req.clone()).unwrap();
        assert!(link.answer.is_none());
        let delivery = link.delivery.unwrap();
        assert_eq!(delivery.team_id, team.id);
        assert!(delivery.plan.is_empty());
        assert_eq!(delivery.lanes.len(), 1);
        assert_eq!(delivery.lanes[0].agent_id, role);
        assert!(delivery.lanes[0].memories.iter().all(|m| m.id == note.id));
    }
    let snapshot = memory_updates(rt).unwrap();
    for (key, role) in [("D1", "writer"), ("D2", "editor")] {
        let source = &sources[key];
        assert_eq!(source.kind(), "delivery");
        assert_eq!(source.agent_id(), Some(role));
        assert_eq!(source.delivery(&snapshot).unwrap().team_id, team.id);
        assert!(source.answer(&snapshot, &note.id).is_none());
        assert!(!packet.to_string().contains(&team.id));
        assert!(!packet.to_string().contains(&snapshot.teams[0].revision));
        assert!(!packet.to_string().contains("publish"));
    }
    revise(rt, &other, "private April");
    let Evidence::Ready(again) = collect(rt, &snapshot, &note.id, 2).unwrap() else {
        panic!("a concurrent update to a different note should leave this review unchanged")
    };
    // The model still sees exactly the selected evidence. A changed team
    // preview needs fresh review before opening an actionable dependency view.
    assert_eq!(again.body, packet);
    let fresh = memory_updates(rt).unwrap();
    assert_ne!(again.sources["D2"], sources["D2"]);
    assert!(sources["D2"].delivery(&fresh).is_none());
    assert!(again.sources["D2"].delivery(&fresh).is_some());
    assert!(crate::memory_sync::resolve_check(rt, requests[0].clone()).is_err());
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
