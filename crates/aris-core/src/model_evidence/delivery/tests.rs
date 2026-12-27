use super::*;
use crate::tests::RuntimeFixture;
use aris_llm::{AttemptReceipt, AttemptRoute};
use aris_protocol::{GoalSpec, RunState, TaskRecord, TaskState, TeamTaskOwner};
use chrono::Utc;
use serde_json::json;

fn request(attempt: u32, status: AttemptStatus, model: &str) -> AttemptReceipt {
    AttemptReceipt {
        attempt,
        status,
        route: if attempt == 1 {
            AttemptRoute::Primary
        } else {
            AttemptRoute::Fallback
        },
        elapsed_ms: 4,
        http_status: Some(if status == AttemptStatus::Success {
            200
        } else {
            429
        }),
        usage: serde_json::from_value(json!({
            "protocol": "responses", "model": "provider-model",
            "reported_model": "provider-model", "requested_model": model
        }))
        .unwrap(),
        metered: false,
        kei_gateway: true,
        kei_request_id: None,
        skipped_routes: vec![],
    }
}

/// Publish a real supporting document with a failed primary and a successful
/// fallback. No network or simulated publication files are required.
pub(in crate::model_evidence) fn publish(rt: &Runtime) -> Team {
    let team = rt
        .teams
        .create(
            rt,
            serde_json::from_value(json!({
                "name":"研究报告","goal":"整理调研结论",
                "agents":[{"id":"author","name":"编辑","role":"writer","prompt":"写出摘要",
                    "profile_id":"gpt","files":["summary.md"],"delivery":"supporting"}]
            }))
            .unwrap(),
        )
        .unwrap();
    let agent = &team.agents[0];
    let prepared = synthesis::prepare(rt, &team, agent, String::new()).unwrap();
    let mut task = TaskRecord::new(GoalSpec::new(prepared.prompt.clone())).unwrap();
    task.session_id = Some(agent.session_id.clone());
    task.owner = Some(TeamTaskOwner {
        team_id: team.id.clone(),
        agent_id: agent.id.clone(),
        subagent_id: "author-subagent".into(),
        parent_session_id: None,
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
    });
    let task = rt.tasks.create_task(task).unwrap();
    rt.tasks
        .transition_task(&task.id, TaskState::Running)
        .unwrap();
    let run = rt.tasks.create_run(&task.id, 1).unwrap();
    let chat = rt.sessions.get(&agent.session_id).unwrap();
    chat.write().append(SessionEvent::TurnStart {
        id: "publish".into(),
        profile_id: Some("gpt".into()),
        model_id: Some("primary".into()),
        family: Some("gpt".into()),
        at: Utc::now(),
    });
    let record = rt.model_call(
        "worker",
        Some("primary"),
        Some(&agent.session_id),
        Some("publish"),
    );
    record(request(1, AttemptStatus::Failed, "primary"));
    record(request(2, AttemptStatus::Success, "writer-model"));
    std::fs::write(rt.workspace_root.join("summary.md"), "original").unwrap();
    {
        let mut chat = chat.write();
        chat.append(SessionEvent::ToolCall {
            id: "write".into(),
            name: "write_file".into(),
            call_id: "save".into(),
            arguments: json!({"path":"summary.md", "content":"original"}),
            at: Utc::now(),
        });
        chat.append(SessionEvent::ToolResult {
            id: "written".into(),
            call_id: "save".into(),
            name: "write_file".into(),
            ok: true,
            content: "saved".into(),
            at: Utc::now(),
        });
        chat.append(SessionEvent::AssistantMessage {
            id: "answer".into(),
            text: "摘要已保存。".into(),
            reasoning: None,
            provider_items: None,
            replay_route: None,
            at: Utc::now(),
        });
        chat.append(SessionEvent::TurnEnd {
            id: "publish".into(),
            at: Utc::now(),
        });
    }
    rt.sessions.persist_now_result(&chat).unwrap();
    rt.tasks
        .transition_run(&run.id, RunState::Completed)
        .unwrap();
    rt.tasks
        .transition_task(&task.id, TaskState::Completed)
        .unwrap();
    synthesis::capture(rt, &team, agent, &task.id, Some(&run.id), &prepared).unwrap();
    rt.teams
        .mutate(&team.id, |team| {
            team.status = "completed".into();
            let author = &mut team.agents[0];
            author.subagent_id = Some("author-subagent".into());
            author.task_id = Some(task.id);
            author.run_id = Some(run.id);
            author.status = "completed".into();
            author.output = "摘要已保存。".into();
            Ok(())
        })
        .unwrap()
}

#[test]
fn supporting_file_credits_only_the_actual_request_and_frozen_brief() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = publish(rt);
    let read = || resolve(rt, &team, "author").unwrap();
    let initial = read().unwrap();
    assert_eq!(initial.session_id, team.agents[0].session_id);
    assert_eq!(Some(&initial.run_id), team.agents[0].run_id.as_ref());
    assert_eq!(initial.turn_id, "publish");
    assert_eq!(initial.model, "writer-model");
    assert_eq!(initial.category, "writing");
    assert_eq!(initial.revision.len(), 64);
    // The command-line inspector has only the cold session, team receipts
    // and task journal. A lookup must not promote that session into a chat.
    let cold = Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let ledger = cold.teams.inspection(&cold, &team.id).unwrap();
    assert_eq!(resolve(&cold, &ledger, "author").unwrap().unwrap(), initial);
    assert!(cold.sessions.get(&initial.session_id).is_none());
    let changed = rt
        .teams
        .mutate(&team.id, |team| {
            team.agents[0].role = "engineer".into();
            team.agents[0].profile_id = "another".into();
            Ok(())
        })
        .unwrap();
    assert_eq!(resolve(rt, &changed, "author").unwrap().unwrap(), initial);
    std::fs::write(rt.workspace_root.join("summary.md"), "other").unwrap();
    assert!(read().is_none());
    std::fs::write(rt.workspace_root.join("summary.md"), "original").unwrap();
    assert_eq!(read().unwrap(), initial);
    rt.teams
        .mutate(&team.id, |team| {
            team.archived = true;
            Ok(())
        })
        .unwrap();
    assert!(read().is_none());
}

#[test]
fn ratings_require_a_single_author_and_exact_completed_turn() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = publish(rt);
    let chat = rt.sessions.get(&team.agents[0].session_id).unwrap();
    let original = chat.read().clone();
    let reject = |edit: fn(&mut Session)| {
        let mut changed = original.clone();
        edit(&mut changed);
        *chat.write() = changed;
        assert!(resolve(rt, &team, "author").unwrap().is_none());
    };
    reject(|s| s.archived = true);
    reject(|s| {
        s.events
            .retain(|e| !matches!(e, SessionEvent::TurnEnd { .. }))
    });
    reject(|s| {
        s.events
            .retain(|e| !matches!(e, SessionEvent::ToolResult { .. }))
    });
    reject(|s| {
        s.events.retain(|e| {
            !matches!(e, SessionEvent::ModelReceipt { receipt, .. } if receipt.transport.attempt == 1)
        })
    });
    reject(|s| {
        for event in &mut s.events {
            if let SessionEvent::AssistantMessage { text, .. } = event {
                text.push_str("changed");
            }
        }
    });
    reject(|s| {
        for event in &mut s.events {
            if let SessionEvent::ModelReceipt { receipt, .. } = event {
                receipt.transport.status = AttemptStatus::Success;
            }
        }
    });
    reject(|s| {
        for event in &mut s.events {
            if let SessionEvent::ModelReceipt { receipt, .. } = event {
                receipt.usage.requested_model = None;
            }
        }
    });
}
