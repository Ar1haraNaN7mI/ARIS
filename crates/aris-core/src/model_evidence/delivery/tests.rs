use super::*;
use crate::model_evidence::{Workflow, WorkflowNode};
use crate::tests::RuntimeFixture;
use aris_llm::{AttemptReceipt, AttemptRoute};
use aris_protocol::{GoalSpec, RunState, TaskRecord, TaskState, TeamTaskOwner};
use chrono::TimeDelta;
use serde_json::json;

/// Run the same graph with different real concurrency limits. The controlled
/// transport waits for both independent requests before answering in parallel.
async fn observed_dispatch(workers: usize, limit: usize) -> (RuntimeFixture, Team) {
    use crate::harness::{
        native_tests::{fixture, request, settled, worker},
        TeamExecutionBudget, TeamSpec,
    };
    let (f, mut rx, server) = fixture().await;
    let rt = &f.runtime;
    let mut gateway = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    let mut writer = gateway.profile("native").unwrap();
    writer.id = "writer".into();
    writer.model = "final-model".into();
    gateway.profiles.push(writer);
    crate::save_kei_config(&rt.outer_home, &gateway).unwrap();
    let deps: &[&str] = if workers == 1 { &[] } else { &["a", "b"] };
    let mut agents = deps.iter().map(|id| worker(id, &[])).collect::<Vec<_>>();
    let mut end = worker("last", deps);
    end.profile_id = "writer".into();
    agents.push(end);
    let t = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Measure handoff".into(),
                goal: "Research and write an article".into(),
                agents,
                files: vec![],
            },
        )
        .unwrap();
    rt.teams
        .mutate(&t.id, |t| {
            t.execution_budget = Some(TeamExecutionBudget {
                agent_ids: t.agents.iter().map(|a| a.id.clone()).collect(),
                max_agent_runs: workers,
                max_steps_per_agent: 4,
                max_tool_calls_per_agent: 4,
                max_tokens_per_step: 4096,
                max_parallel: limit,
                max_runtime_secs: 300,
                finalization_window_secs: 0,
                peer_closeout_secs: 0,
            });
            Ok(())
        })
        .unwrap();
    rt.teams.start(rt.clone(), &t.id).unwrap();
    for batch in t.agents.chunks(limit) {
        let mut waiting = vec![];
        for _ in batch {
            waiting.push(request(&mut rx).await);
        }
        tokio::time::sleep(std::time::Duration::from_millis(8)).await;
        for req in waiting {
            req.reply.send("A verified response.".into()).unwrap();
        }
    }
    let done = settled(rt, &t.id).await;
    assert_eq!(done.status, "completed");
    server.abort();
    (f, done)
}

#[tokio::test]
async fn dispatch_wall_time_counts_real_overlap_and_includes_the_final_publisher_once() {
    let mut expected = None;
    for (n, limit) in [(1, 1), (3, 1), (3, 2)] {
        let (f, t) = observed_dispatch(n, limit).await;
        let proof = resolve(&f.runtime, &t, "last").unwrap().unwrap();
        let graph = proof.workflow.unwrap();
        if n == 3 {
            if let Some(first) = expected.replace(graph.clone()) {
                assert_eq!(first, graph);
            }
        }
        let run = proof.workflow_run.expect("complete dispatch receipts");
        assert_eq!(run.lanes.len(), n);
        assert_eq!(run.parallel, limit > 1);
        let stamp = |kind: &str| {
            t.events
                .iter()
                .find(|e| e.kind == kind)
                .unwrap()
                .at
                .parse::<DateTime<Utc>>()
                .unwrap()
        };
        assert_eq!(
            run.elapsed_ms,
            (stamp("finished") - stamp("started")).num_milliseconds() as u64
        );
        for (index, (model, effort)) in run.lanes.iter().enumerate() {
            assert_eq!(
                model,
                if index + 1 == n {
                    "final-model"
                } else {
                    "local-subagent-fixture"
                }
            );
            assert_eq!(effort.requests, 1);
            assert!(effort.elapsed_ms > 0 && effort.elapsed_ms <= run.elapsed_ms);
            assert!(effort.kei.is_empty());
        }
    }
}

#[tokio::test]
async fn dispatch_with_missing_or_extra_work_retains_the_publication_and_loses_only_the_measurement(
) {
    let (f, t) = observed_dispatch(3, 2).await;
    let rt = &f.runtime;
    let read = |team: &Team| resolve(rt, team, "last").unwrap().unwrap();
    let mut expected = read(&t);
    assert!(expected.workflow_run.take().is_some());
    for kind in [
        "started",
        "agent_started",
        "delivery_reused",
        "recovery_started",
        "final_review",
        "cowork_turn_started",
    ] {
        let mut changed = t.clone();
        let i = changed
            .events
            .iter()
            .position(|e| e.kind == "agent_started")
            .unwrap();
        let mut extra = changed.events[i].clone();
        extra.kind = kind.into();
        changed.events.insert(i, extra);
        assert_eq!(read(&changed), expected, "{kind}");
    }
    for kind in ["started", "agent_started", "agent_finished", "finished"] {
        let mut changed = t.clone();
        let index = changed.events.iter().position(|e| e.kind == kind).unwrap();
        changed.events.remove(index);
        assert_eq!(read(&changed), expected, "{kind}");
    }
    let chat = rt.sessions.get(&t.agents[0].session_id).unwrap();
    let first = chat.read().clone();
    let mut bad = first.clone();
    bad.events
        .retain(|e| !matches!(e, SessionEvent::StepEnd { .. }));
    *chat.write() = bad;
    assert_eq!(read(&t), expected);
    *chat.write() = first;
    let stamp = t
        .events
        .iter()
        .find(|e| e.kind == "agent_started")
        .unwrap()
        .at
        .parse::<DateTime<Utc>>()
        .unwrap();
    chat.write().append(SessionEvent::TurnStart {
        id: "omitted-side-job".into(),
        at: stamp,
        model_id: None,
        profile_id: None,
        family: None,
    });
    assert_eq!(read(&t), expected);
}

fn stage(category: &str, depends_on: &[usize]) -> WorkflowNode {
    WorkflowNode {
        category: category.into(),
        depends_on: depends_on.to_vec(),
    }
}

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
    publish_step(rt, &team, "author", "writer-model", "摘要已保存。")
}

fn publish_step(rt: &Runtime, team: &Team, id: &str, model: &str, text: &str) -> Team {
    let agent = team.agents.iter().find(|a| a.id == id).unwrap();
    let turn = if id == "author" {
        "publish".to_owned()
    } else {
        format!("publish-{id}")
    };
    let subagent_id = format!("{id}-subagent");
    let fallback = crate::harness::brief::worker_prompt(team, agent);
    let prepared = synthesis::prepare(rt, team, agent, fallback).unwrap();
    let mut task = TaskRecord::new(GoalSpec::new(prepared.prompt.clone())).unwrap();
    task.session_id = Some(agent.session_id.clone());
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
    let chat = rt.sessions.get(&agent.session_id).unwrap();
    chat.write().append(SessionEvent::TurnStart {
        id: turn.clone(),
        profile_id: Some("gpt".into()),
        model_id: Some("primary".into()),
        family: Some("gpt".into()),
        at: Utc::now(),
    });
    let record = rt.model_call(
        "worker",
        Some("primary"),
        Some(&agent.session_id),
        Some(&turn),
    );
    record(request(1, AttemptStatus::Failed, "primary"));
    record(request(2, AttemptStatus::Success, model));
    if !agent.files.is_empty() {
        std::fs::write(rt.workspace_root.join("summary.md"), "original").unwrap();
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
    }
    {
        let mut chat = chat.write();
        chat.append(SessionEvent::AssistantMessage {
            id: "answer".into(),
            text: text.into(),
            reasoning: None,
            provider_items: None,
            replay_route: None,
            at: Utc::now(),
        });
        chat.append(SessionEvent::TurnEnd {
            id: turn,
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
    synthesis::capture(rt, team, agent, &task.id, Some(&run.id), &prepared).unwrap();
    rt.teams
        .mutate(&team.id, |team| {
            team.status = "completed".into();
            let author = team.agents.iter_mut().find(|a| a.id == id).unwrap();
            author.subagent_id = Some(subagent_id);
            author.task_id = Some(task.id);
            author.run_id = Some(run.id);
            author.status = "completed".into();
            author.output = text.into();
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
    assert!(initial.inputs.is_empty());
    assert!(initial.workflow.is_none()); // supporting work is not the team's outcome
    assert!(initial.effort.is_none());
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
fn credits_exact_direct_publishers_from_the_same_verified_graph() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = rt.teams.create(rt, serde_json::from_value(json!({
        "name":"研究报告", "goal":"审核调研报告",
        "agents":[
            {"id":"source","name":"研究员","role":"researcher","prompt":"查找资料",
             "profile_id":"gpt","delivery":"supporting"},
            {"id":"draft","name":"初稿","role":"writer","prompt":"写草稿",
             "profile_id":"gpt","delivery":"supporting","depends_on":["source"],"files":["summary.md"]},
            {"id":"edit","name":"修订","role":"writer","prompt":"补充案例",
             "profile_id":"gpt","delivery":"supporting","depends_on":["source"]},
            {"id":"data","name":"统计","role":"analyst","prompt":"计算占比",
             "profile_id":"gpt","delivery":"supporting"},
            {"id":"review","name":"审稿","role":"reviewer","prompt":"审核结果",
             "profile_id":"gpt","delivery":"final","depends_on":["draft","edit","data"]}
        ]
    })).unwrap()).unwrap();
    let team = publish_step(rt, &team, "source", "research-model", "原始资料");
    let team = publish_step(rt, &team, "draft", "writer-model", &"长篇初稿".repeat(800));
    let team = publish_step(rt, &team, "edit", "writer-model", "案例");
    let team = publish_step(rt, &team, "data", "analyst-model", "统计结果");
    let team = publish_step(rt, &team, "review", "review-model", "审核完成");
    let team = rt
        .teams
        .mutate(&team.id, |t| {
            t.agents[1].role = "engineer".into();
            t.agents[1].profile_id = "subsequent-profile".into();
            Ok(())
        })
        .unwrap();
    let initial = resolve(rt, &team, "review").unwrap().unwrap();
    assert_eq!(initial.model, "review-model");
    let graph = initial.workflow.as_ref().unwrap();
    assert_eq!(graph.intents, ["research", "review"]);
    assert_eq!(
        graph.nodes,
        [
            stage("analysis", &[]),
            stage("research", &[]),
            stage("writing", &[1]),
            stage("writing", &[1]),
            stage("review", &[0, 2, 3]),
        ]
    );
    let raw = serde_json::to_string(graph).unwrap();
    assert!(!raw.contains("原始资料") && !raw.contains("writer-model") && !raw.contains("draft"));
    assert_eq!(
        initial.inputs,
        [
            Partner {
                model: "analyst-model".into(),
                category: "analysis".into()
            },
            Partner {
                model: "writer-model".into(),
                category: "writing".into()
            },
            Partner {
                model: "writer-model".into(),
                category: "writing".into()
            },
        ]
    );
    let reviewer = &team.agents[4];
    let (_, _, evidence) = synthesis::rating_result(rt, &team, reviewer)
        .unwrap()
        .unwrap();
    let brief = rt
        .tasks
        .task(reviewer.task_id.as_ref().unwrap())
        .unwrap()
        .goal
        .outcome;
    let mut packet: Value = serde_json::from_str(brief.lines().last().unwrap()).unwrap();
    let draft = packet["source_deliveries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["agent_id"] == "draft")
        .unwrap();
    assert_eq!(draft["encoding"], "jsonl-utf8-parts");
    draft["sha256"] = json!("changed");
    assert!(direct_inputs(rt, &team, reviewer, &packet.to_string(), &evidence.direct).is_none());

    // An unverifiable indirect producer invalidates the graph, not the
    // original rating or the credit of the three direct collaborators.
    let source = rt.sessions.get(&team.agents[0].session_id).unwrap();
    source.write().archived = true;
    let partial = resolve(rt, &team, "review").unwrap().unwrap();
    assert!(partial.workflow.is_none());
    assert_eq!(partial.inputs, initial.inputs);
    assert_eq!(partial.revision, initial.revision);
    source.write().archived = false;

    // Reclassifying an existing ancestor leaves the transitive set unchanged.
    // Only the frozen brief proves that it was never a direct collaborator.
    let edited = rt
        .teams
        .mutate(&team.id, |t| {
            t.agents[4].depends_on.push("source".into());
            Ok(())
        })
        .unwrap();
    let uncredited = resolve(rt, &edited, "review").unwrap().unwrap();
    assert_eq!(uncredited.revision, initial.revision);
    assert!(uncredited.inputs.is_empty());
    assert!(uncredited.workflow.is_none());
}

#[test]
fn a_rewired_intermediate_step_invalidates_only_the_graph() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = rt.teams.create(rt, serde_json::from_value(json!({
        "name":"研究报告", "goal":"完成调研后撰写文案",
        "agents":[
            {"id":"a","name":"A","role":"researcher","prompt":"调研","profile_id":"gpt","delivery":"supporting"},
            {"id":"b","name":"B","role":"analyst","prompt":"分析","profile_id":"gpt","delivery":"supporting","depends_on":["a"]},
            {"id":"c","name":"C","role":"reviewer","prompt":"审查","profile_id":"gpt","delivery":"supporting","depends_on":["b"]},
            {"id":"d","name":"D","role":"writer","prompt":"撰写","profile_id":"gpt","delivery":"final","depends_on":["c"]}
        ]
    })).unwrap()).unwrap();
    let team = ["a", "b", "c", "d"]
        .into_iter()
        .fold(team, |t, id| publish_step(rt, &t, id, "model", id));
    let initial = resolve(rt, &team, "d").unwrap().unwrap();
    assert_eq!(initial.workflow.as_ref().unwrap().nodes.len(), 4);
    let edited = rt
        .teams
        .mutate(&team.id, |t| {
            t.agents[2].depends_on.push("a".into());
            Ok(())
        })
        .unwrap();
    assert_eq!(
        resolve(rt, &edited, "d").unwrap().unwrap(),
        Resolved {
            workflow: None,
            ..initial
        }
    );
}

#[test]
fn manual_steps_use_the_original_goal_and_only_complete_terminal_paths() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = rt.teams.create(rt, serde_json::from_value(json!({
        "name":"整理记录", "goal":"调研后撰稿",
        "agents":[
            {"id":"a","name":"A","role":"researcher","prompt":"查资料","profile_id":"gpt"},
            {"id":"b","name":"B","role":"analyst","prompt":"分析","profile_id":"gpt","depends_on":["a"]},
            {"id":"c","name":"C","role":"writer","prompt":"写作","profile_id":"gpt","depends_on":["b"]},
            {"id":"idle","name":"备用","role":"designer","prompt":"做图","profile_id":"gpt"}
        ]
    })).unwrap()).unwrap();
    let team = publish_step(rt, &team, "a", "m1", "facts");
    let team = publish_step(rt, &team, "b", "m2", "numbers");
    assert!(resolve(rt, &team, "b").unwrap().unwrap().workflow.is_none());
    let team = publish_step(rt, &team, "c", "m3", "text");
    let initial = resolve(rt, &team, "c").unwrap().unwrap();
    assert_eq!(
        initial.workflow.as_ref().unwrap(),
        &Workflow {
            intents: vec!["research".into(), "writing".into()],
            scope: None,
            nodes: vec![
                stage("research", &[]),
                stage("analysis", &[0]),
                stage("writing", &[1])
            ]
        }
    );
    let team = rt
        .teams
        .mutate(&team.id, |t| {
            t.goal = "修复代码".into();
            Ok(())
        })
        .unwrap();
    assert_eq!(resolve(rt, &team, "c").unwrap().unwrap(), initial);
    let team = publish_step(rt, &team, "idle", "m4", "separate work");
    assert_eq!(
        resolve(rt, &team, "c").unwrap().unwrap(),
        Resolved {
            workflow: None,
            ..initial
        }
    );
}

#[test]
fn a_single_independent_worker_needs_a_nonempty_frozen_goal() {
    for (goal, eligible) in [("编写代码", true), ("  ", false)] {
        let fixture = RuntimeFixture::new(Default::default(), true);
        let rt = &fixture.runtime;
        let mut team = rt.teams.create(rt, serde_json::from_value(json!({
            "name":"开发", "goal":"编写代码",
            "agents":[{"id":"a","name":"A","role":"engineer","prompt":"修复代码","profile_id":"gpt","delivery":"independent"}]
        })).unwrap()).unwrap();
        team.goal = goal.into();
        let team = publish_step(rt, &team, "a", "m1", "done");
        let row = resolve(rt, &team, "a").unwrap().unwrap();
        assert_eq!(
            row.workflow,
            eligible.then(|| Workflow {
                intents: vec!["coding".into()],
                scope: None,
                nodes: vec![stage("coding", &[])],
            })
        );
    }
}

#[test]
fn publication_uses_the_frozen_request_instead_of_the_opening_goal_or_the_admin_instruction() {
    use crate::model_evidence::{WorkflowScope, WorkflowTask};
    for (source, instruction, request, expected) in [
        (
            "admin",
            "写一份长报告".to_owned(),
            Some("调研五家企业，写 200 字文案"),
            Some(WorkflowScope::Condensed),
        ),
        (
            "admin",
            "写 200 字文案".repeat(7000),
            Some("调研后撰写一篇长报告"),
            Some(WorkflowScope::Extended),
        ),
        ("admin", "写 200 字文案".into(), None, None),
        (
            "user",
            "调研后写 200 字文案".into(),
            None,
            Some(WorkflowScope::Focused),
        ),
    ] {
        let f = RuntimeFixture::new(Default::default(), true);
        let rt = &f.runtime;
        let team = rt.teams.create(rt, serde_json::from_value(json!({
            "name":"Monthly","goal":"开发一个项目",
            "agents":[{"id":"writer","name":"editor","role":"writer","prompt":"写一份长报告","profile_id":"gpt","delivery":"independent"}]
        })).unwrap()).unwrap();
        let team = rt
            .teams
            .mutate(&team.id, |t| {
                t.messages.push(serde_json::from_value(json!({
                    "id":"assignment", "agent_id":"writer","source":source,"text":instruction,
                    "at":Utc::now(), "workflow_task":request.map(WorkflowTask::new)
                }))?);
                Ok(())
            })
            .unwrap();
        if let Some(request) = request {
            let prior = WorkflowTask::new(request);
            assert_eq!(WorkflowTask::for_message("继续", &team), prior);
            let abbreviated = WorkflowTask::for_message("改成 200 字", &team);
            assert_eq!(abbreviated.intents, prior.intents);
            assert_eq!(abbreviated.scope, Some(WorkflowScope::Focused));
            assert_eq!(
                WorkflowTask::for_message("修复代码", &team),
                WorkflowTask::new("修复代码")
            );
        }
        let mut team = publish_step(rt, &team, "writer", "writer-model", "done");
        let read = |t: &Team| resolve(rt, t, "writer").unwrap().unwrap().workflow;
        let original = read(&team);
        assert_eq!(original.as_ref().and_then(|w| w.scope), expected);
        if expected.is_some() {
            assert_eq!(original.as_ref().unwrap().intents, ["research", "writing"]);
        } else {
            assert!(original.is_none());
        }
        // A later assignment must neither reclassify nor override a past delivery.
        let mut next = team.messages[0].clone();
        next.id = "later".into();
        next.workflow_task = Some(WorkflowTask::new("批量处理文件"));
        team.messages.push(next);
        assert_eq!(read(&team), original);
        team.messages[0].text = "replaced".into();
        assert!(read(&team).is_none());
    }
}

fn handoff(rt: &Runtime) -> Team {
    let team = rt.teams.create(rt, serde_json::from_value(json!({
        "name":"问答", "goal":"整理调研发现",
        "agents":[
            {"id":"source","name":"资料员","role":"researcher","prompt":"查找资料","profile_id":"gpt"},
            {"id":"editor","name":"编辑","role":"writer","prompt":"撰写总结",
             "profile_id":"gpt","depends_on":["source"]}
        ]
    })).unwrap()).unwrap();
    let team = publish_step(rt, &team, "source", "research-model", "研究发现");
    publish_step(rt, &team, "editor", "writer-model", "整理完成")
}

#[test]
fn counts_only_the_downstream_turn_and_keeps_ambiguous_cost_out_of_ratings() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = handoff(rt);
    let read = || resolve(rt, &team, "editor").unwrap().unwrap();
    let chat = rt.sessions.get(&team.agents[1].session_id).unwrap();
    let end = Utc::now();
    let apply = |edit: fn(&mut ModelReceipt)| {
        for event in &mut chat.write().events {
            match event {
                SessionEvent::TurnStart { at, .. } => *at = end - TimeDelta::seconds(12),
                SessionEvent::TurnEnd { at, .. } => *at = end,
                SessionEvent::ModelReceipt { at, receipt, .. } => {
                    *at = end - TimeDelta::seconds(1);
                    edit(receipt);
                }
                _ => {}
            }
        }
    };
    apply(|_| {});
    let initial = read();
    assert_eq!(initial.inputs.len(), 1);
    assert!(initial.effort.is_none()); // failed primary used a different model
    apply(|r| {
        if r.transport.attempt == 1 {
            r.usage.requested_model = None;
        }
    });
    assert_eq!(read(), initial);
    apply(|r| {
        r.usage.requested_model = Some("writer-model".into());
    });
    let retry = read();
    assert_eq!(retry.revision, initial.revision);
    let effort = retry.effort.unwrap();
    assert_eq!((effort.elapsed_ms, effort.requests), (12_000, 2));
    assert_eq!(effort.tokens, None);
    assert!(effort.kei.is_empty());
    apply(|r| {
        r.transport.call_id = format!("private-call-{}", r.transport.attempt);
        r.transport.attempt = 1;
        r.transport.status = AttemptStatus::Success;
        r.transport.http_status = Some(200);
        r.transport.metered = true;
        r.usage.input_tokens = Some(22);
        r.usage.cache_read_tokens = Some(6);
        r.usage.output_tokens = Some(5);
        r.usage.request_id = Some("private-request".into());
    });
    let good = chat.read().clone();
    let row = read().effort.unwrap();
    assert_eq!(row.requests, 2);
    assert_eq!(row.tokens, Some(54));
    assert_eq!(row.kei.len(), 2);
    let raw = serde_json::to_string(&row).unwrap();
    assert!(!raw.contains("private") && !raw.contains("writer-model"));
    assert_eq!(row.kei[0].read, Some(6));
    assert!(row.kei[0].write.is_none());
    apply(|r| {
        if r.transport.call_id.ends_with('2') {
            r.transport.kei_gateway = false;
        }
    });
    let mixed = read().effort.unwrap();
    assert_eq!(mixed.tokens, Some(54));
    assert!(mixed.kei.is_empty());
    *chat.write() = good.clone();
    apply(|r| r.usage.cache_read_tokens = Some(23));
    let bad_usage = read().effort.unwrap();
    assert!(bad_usage.tokens.is_none() && bad_usage.kei.is_empty());
    *chat.write() = good.clone();
    apply(|r| r.usage.output_tokens = Some(u64::MAX));
    assert!(read().effort.unwrap().tokens.is_none());
    *chat.write() = good.clone();
    apply(|r| r.transport.elapsed_ms = 13_000);
    assert_eq!(read(), initial);
    *chat.write() = good;
    for event in &mut chat.write().events {
        if let SessionEvent::TurnEnd { at, .. } = event {
            *at = end - TimeDelta::seconds(12);
        }
    }
    assert_eq!(read(), initial);
}

#[test]
fn manual_reply_needs_an_unambiguous_successful_upstream_model() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = handoff(rt);
    let read = || resolve(rt, &team, "editor").unwrap().unwrap();
    let initial = read();
    assert_eq!(
        initial.inputs,
        [Partner {
            model: "research-model".into(),
            category: "research".into()
        }]
    );
    let chat = rt.sessions.get(&team.agents[0].session_id).unwrap();
    for event in &mut chat.write().events {
        if let SessionEvent::ModelReceipt { receipt, .. } = event {
            receipt.transport.status = AttemptStatus::Success;
        }
    }
    assert_eq!(
        read(),
        Resolved {
            inputs: vec![],
            workflow: None,
            ..initial
        }
    );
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
