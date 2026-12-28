use super::*;
use crate::{
    harness::TeamStore,
    project_memory::MemoryTrace,
    synthesis,
    tests::RuntimeFixture,
    workflow_reviewer::{enqueue_chat_outcome, enqueue_task_run, enqueue_team, read, root},
};
use aris_protocol::{GoalSpec, RunRecord, TaskRecord, TaskState, TeamTaskOwner};
use serde_json::json;

fn review(rt: &Runtime, uid: String) -> (Subject, Evidence) {
    let dir = root(rt).join(uid);
    (
        read(&dir.join("subject.json")).unwrap(),
        read(&dir.join("input.json")).unwrap(),
    )
}

fn reply(rt: &Runtime, sid: &str, turn: &str) {
    let chat = rt.sessions.get(sid).unwrap();
    let mut chat = chat.write();
    let at = Utc::now();
    chat.append(SessionEvent::TurnStart {
        id: turn.into(),
        at,
        profile_id: None,
        model_id: None,
        family: None,
    });
    chat.append(SessionEvent::UserMessage {
        id: format!("question-{turn}"),
        at,
        text: "整理记录".into(),
    });
    for (key, tool, ok, saved) in [
        ("one", SAVE, true, true),
        ("two", SAVE, true, true),
        ("wrong", "shell", true, true),
        ("failed", SAVE, false, true),
        ("ignored", SAVE, true, false),
        ("orphan", SAVE, true, true),
    ] {
        if key != "orphan" {
            chat.append(SessionEvent::ToolCall {
                id: format!("call-{turn}-{key}"),
                at,
                name: tool.into(),
                call_id: key.into(),
                arguments: json!({}),
            });
        }
        chat.append(SessionEvent::ToolResult {
            id: format!("result-{turn}-{key}"),
            at,
            name: SAVE.into(),
            call_id: key.into(),
            ok,
            content: json!({"saved":saved,"id":format!("{turn}-{key}"),"updated_at":at})
                .to_string(),
        });
    }
    let aid = format!("answer-{turn}");
    let text = "结论【记忆：政策】";
    chat.append(SessionEvent::AssistantMessage {
        id: aid.clone(),
        text: text.into(),
        at,
        reasoning: None,
        provider_items: None,
        replay_route: None,
    });
    let mut trace = MemoryTrace::from_context(&json!({"entries":[
        {"id":"given","title":"未引用","updated_at":at},
        {"id":format!("{turn}-cited"),"title":"政策","updated_at":at}
    ]}));
    trace.record_search(
        &json!({"entries":[{"id":format!("{turn}-read"),"title":"搜索","updated_at":at}]})
            .to_string(),
    );
    trace.append_to(&mut chat, turn, &aid, text);
    chat.append(SessionEvent::TurnEnd {
        id: turn.into(),
        at: Utc::now(),
    });
}

#[tokio::test]
async fn local_review_suggests_the_exact_reply_versions_and_clear_only_drops_suggestions() {
    use crate::workflow_reviewer::{clear_memory, drain};
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    *rt.permissions.write() = crate::PermissionMode::Auto;
    let first = rt
        .project_memory
        .save("截止时间", "周五上午", None)
        .unwrap();
    let second = rt.project_memory.save("主色", "天青色", None).unwrap();
    let session = rt.sessions.create();
    let sid = session.read().id.clone();
    {
        let mut s = session.write();
        let at = Utc::now();
        s.append(SessionEvent::TurnStart {
            id: "t".into(),
            at,
            profile_id: None,
            model_id: None,
            family: None,
        });
        s.append(SessionEvent::UserMessage {
            id: "u".into(),
            at,
            text: "准备海报".into(),
        });
        let text = "按约定交稿【记忆：截止时间】【记忆：主色】";
        s.append(SessionEvent::AssistantMessage {
            id: "a".into(),
            at,
            text: text.into(),
            reasoning: None,
            provider_items: None,
            replay_route: None,
        });
        MemoryTrace::from_context(&json!({"entries":[first, second]}))
            .append_to(&mut s, "t", "a", text);
        s.append(SessionEvent::TurnEnd {
            id: "t".into(),
            at: Utc::now(),
        });
    }
    let uid = enqueue_chat_outcome(rt, &sid, "t", "chat", Some(TaskState::Completed)).unwrap();
    rt.project_memory
        .save(
            "主色",
            "白色",
            Some((&second.id, &second.updated_at.to_rfc3339())),
        )
        .unwrap();
    drain(rt).await.unwrap();
    let report = read::<Value>(&root(rt).join(&uid).join("result.json")).unwrap();
    let suggestion = &report["milestone_suggestion"];
    assert_eq!(suggestion["review_id"], uid);
    assert_eq!(suggestion["count"], 2);
    let preview = rt
        .project_memory
        .preview_suggestion(suggestion["id"].as_str().unwrap())
        .unwrap();
    assert!(preview
        .items
        .iter()
        .any(|i| i.target.as_ref() == Some(&second) && i.status == "changed"));
    assert!(!suggestion.to_string().contains("天青色"));
    assert!(rt.project_memory.milestones().unwrap().is_empty());
    clear_memory(rt).unwrap();
    assert!(rt
        .project_memory
        .milestone_suggestions()
        .unwrap()
        .is_empty());
    assert_eq!(rt.project_memory.list().unwrap().len(), 2);
}

#[test]
fn chat_keeps_only_the_requested_turn_and_verified_native_saves() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let chat = rt.sessions.create();
    let sid = chat.read().id.clone();
    reply(rt, &sid, "old");
    reply(rt, &sid, "current");
    let (sub, input) = review(
        rt,
        enqueue_chat_outcome(rt, &sid, "current", "chat", Some(TaskState::Completed)).unwrap(),
    );
    reply(rt, &sid, "new");
    let rows = candidates(rt, &sub, &input);
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert!(!row.delivery);
    assert_eq!(row.turn_id, "current");
    assert_eq!(
        row.references
            .iter()
            .map(|r| r.id.as_str())
            .collect::<Vec<_>>(),
        ["current-cited", "current-read"]
    );
    assert_eq!(
        row.writes.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        ["current-one", "current-two"]
    );
    let mut other = input.clone();
    other.facts.get_mut("turn").unwrap()["turns"][0]["id"] = json!("old");
    assert!(candidates(rt, &sub, &other).is_empty());
    chat.write().cwd = Some(rt.workspace_root.join("other").display().to_string());
    assert!(candidates(rt, &sub, &input).is_empty());
    chat.write().cwd = Some(rt.workspace_root.display().to_string());
    chat.write().events.retain(|event| {
        !matches!(event,
        SessionEvent::TurnEnd { id, .. } if id == "current")
    });
    assert!(candidates(rt, &sub, &input).is_empty());
}

#[test]
fn only_a_successful_unambiguous_attempt_has_evidence() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let sid = rt.sessions.create().read().id.clone();
    let mut task = TaskRecord::new(GoalSpec::new("任务")).unwrap();
    task.session_id = Some(sid.clone());
    let task = rt.tasks.create_task(task).unwrap();
    let attempt = |n, turn, state| -> RunRecord {
        let run = rt.tasks.create_run(&task.id, n).unwrap();
        reply(rt, &sid, turn);
        rt.tasks.transition_run(&run.id, state).unwrap()
    };
    let failed = attempt(1, "failed", RunState::Failed);
    let (sub, input) = review(
        rt,
        enqueue_task_run(rt, &task, &failed, &sid, TaskState::Failed).unwrap(),
    );
    assert!(candidates(rt, &sub, &input).is_empty());
    let run = attempt(2, "done", RunState::Completed);
    let (sub, mut input) = review(
        rt,
        enqueue_task_run(rt, &task, &run, &sid, TaskState::Completed).unwrap(),
    );
    let rows = candidates(rt, &sub, &input);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].turn_id, "done");
    assert!(!rows[0].delivery);
    let runs = input.facts.get_mut("attempts").unwrap();
    let turns = runs[1]["trace"]["turns"].as_array_mut().unwrap();
    turns.push(turns[0].clone());
    assert!(candidates(rt, &sub, &input).is_empty());
    input
        .facts
        .get_mut("attempts")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .pop();
    assert!(candidates(rt, &sub, &input).is_empty());
}

#[test]
fn publication_uses_the_frozen_author_and_does_not_recur_in_followup() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let spec = serde_json::from_value(json!({
        "name":"记录","goal":"整理记录",
        "agents":[{"id":"author","name":"编辑","role":"writer","profile_id":"gpt","prompt":"整理记录"}]
    })).unwrap();
    let mut team = rt.teams.create(rt, spec).unwrap();
    TeamStore::event(&mut team, None, "started", "");
    TeamStore::event(&mut team, Some("author"), "agent_started", "编辑");
    let sid = team.agents[0].session_id.clone();
    let mut task = TaskRecord::new(GoalSpec::new("整理记录")).unwrap();
    task.session_id = Some(sid.clone());
    task.owner = Some(TeamTaskOwner {
        team_id: team.id.clone(),
        agent_id: "author".into(),
        subagent_id: "worker".into(),
        parent_session_id: None,
        workspace: rt.workspace_root.display().to_string(),
    });
    let task = rt.tasks.create_task(task).unwrap();
    rt.tasks
        .transition_task(&task.id, TaskState::Running)
        .unwrap();
    let run = rt.tasks.create_run(&task.id, 1).unwrap();
    reply(rt, &sid, "published");
    rt.tasks
        .transition_run(&run.id, RunState::Completed)
        .unwrap();
    rt.tasks
        .transition_task(&task.id, TaskState::Completed)
        .unwrap();
    let agent = &mut team.agents[0];
    agent.subagent_id = Some("worker".into());
    agent.task_id = Some(task.id.clone());
    agent.run_id = Some(run.id.clone());
    agent.status = "completed".into();
    let agent = &team.agents[0];
    let prepared = synthesis::prepare(rt, &team, agent, String::new()).unwrap();
    synthesis::capture(rt, &team, agent, &task.id, Some(&run.id), &prepared).unwrap();
    team.status = "completed".into();
    TeamStore::event(
        &mut team,
        Some("author"),
        "agent_finished",
        "编辑: completed",
    );
    TeamStore::event(&mut team, None, "finished", "");
    let (sub, input) = review(rt, enqueue_team(rt, &team).unwrap());
    reply(rt, &sid, "other");
    let rows = candidates(rt, &sub, &input);
    assert_eq!(rows.len(), 1);
    assert!(rows[0].delivery);
    assert_eq!(rows[0].turn_id, "published");
    let mut no_publication = input.clone();
    no_publication.audit = None;
    assert!(!candidates(rt, &sub, &no_publication)[0].delivery);
    TeamStore::event(&mut team, None, "started", "");
    TeamStore::event(&mut team, None, "finished", "");
    let (sub, input) = review(rt, enqueue_team(rt, &team).unwrap());
    assert!(candidates(rt, &sub, &input).is_empty());
}
