//! Native subagent lifecycle tests use only a controlled loopback model.
use super::*;
use aris_protocol::RunState;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::oneshot,
};

#[path = "harness_tests/work_sharing.rs"]
mod work_sharing;
#[path = "harness_tests/recovery.rs"]
mod worker_recovery;

pub(crate) struct Request {
    pub(crate) body: Value,
    pub(crate) reply: oneshot::Sender<String>,
}

pub(crate) fn worker_packet(request: &Request) -> Value {
    request.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .filter(|message| message["role"] == "user")
        .filter_map(|message| message["content"].as_str()?.lines().last())
        .filter_map(|text| serde_json::from_str::<Value>(text).ok())
        .find(|packet| packet["type"] == "aris.brief")
        .expect("worker receives a structured commission")
}

pub(crate) async fn fixture() -> (
    crate::tests::RuntimeFixture,
    mpsc::Receiver<Request>,
    tokio::task::JoinHandle<()>,
) {
    fixture_with_learning(false).await
}

pub(crate) async fn fixture_with_learning(
    learn: bool,
) -> (
    crate::tests::RuntimeFixture,
    mpsc::Receiver<Request>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (requests, rx) = mpsc::channel(16);
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let requests = requests.clone();
            tokio::spawn(async move {
                let mut bytes = Vec::new();
                let mut buffer = [0; 4096];
                let (offset, length) = loop {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    bytes.extend_from_slice(&buffer[..count]);
                    if let Some(offset) = bytes.windows(4).position(|value| value == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&bytes[..offset]);
                        let length: usize = headers
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|value| value.trim().parse().unwrap())
                            })
                            .unwrap();
                        break (offset + 4, length);
                    }
                };
                while bytes.len() < offset + length {
                    let count = socket.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    bytes.extend_from_slice(&buffer[..count]);
                }
                let body = serde_json::from_slice(&bytes[offset..offset + length]).unwrap();
                let (reply, receive) = oneshot::channel();
                requests.send(Request { body, reply }).await.unwrap();
                if let Ok(text) = receive.await {
                    if text == "LOCAL_KEI_THROTTLED" {
                        let _ = socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                        return;
                    }
                    let payload = text.strip_prefix("LOCAL_TOOL_FIXTURE:").map(str::to_owned).unwrap_or_else(||
                        json!({"choices":[{"message":{"role":"assistant","content":text},"finish_reason":"stop"}]}).to_string());
                    let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", payload.len(), payload).as_bytes()).await;
                }
            });
        }
    });
    let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), learn);
    let runtime = &fixture.runtime;
    fs::write(
        runtime.outer_home.join("credentials.env"),
        // A credential equal to the model name is deliberately redacted
        // from transport receipts, making per-model attribution impossible.
        "KEI_API_KEY=loopback-only-credential\n",
    )
    .unwrap();
    let mut kei = crate::kei::load_kei_config(&runtime.outer_home, &runtime.config.kei).unwrap();
    let mut profile =
        crate::ModelProfileConfig::new(crate::ModelFamily::Gpt, "local-subagent-fixture");
    profile.protocol = Some(aris_llm::LlmProtocol::ChatCompletions);
    profile.id = "native".into();
    profile.base_url = Some(format!("http://{address}/v1"));
    kei.profiles.push(profile.clone());
    crate::kei::save_kei_config(&runtime.outer_home, &kei).unwrap();
    runtime.llm.replace_config(
        profile
            .resolve(&kei, &runtime.llm.config(), &runtime.outer_home)
            .unwrap(),
    );
    (fixture, rx, server)
}

pub(crate) fn worker(id: &str, deps: &[&str]) -> TeamAgent {
    serde_json::from_value(json!({"id":id,"name":id,"role":"analyst","profile_id":"native","prompt":format!("Answer as {id}"),"depends_on":deps})).unwrap()
}

pub(crate) fn start_short_admin_dispatch(runtime: &Arc<Runtime>, workers: Vec<TeamAgent>) -> Team {
    admin_dispatch_with_limits(runtime, workers, 12, 32)
}

fn admin_dispatch_with_limits(
    runtime: &Arc<Runtime>,
    workers: Vec<TeamAgent>,
    steps: usize,
    tools: usize,
) -> Team {
    let team = runtime
        .teams
        .create(
            runtime,
            TeamSpec {
                name: "Admin window test".into(),
                goal: "Review the evidence".into(),
                agents: workers,
                files: vec![],
            },
        )
        .unwrap();
    let (team, lease) = runtime
        .teams
        .reserve_admin(
            &team.id,
            super::tests::admin("controller"),
            runtime.teams.run_lock(&team.id).unwrap(),
        )
        .unwrap();
    let assignments = team
        .agents
        .iter()
        .map(|a| AdminAssignment {
            agent_id: a.id.clone(),
            instruction: a.prompt.clone(),
        })
        .collect();
    let team = runtime
        .teams
        .finish_admin(
            runtime,
            &team.id,
            "capacity-request",
            "Review and deliver",
            vec![],
            assignments,
        )
        .unwrap();
    assert_eq!(
        team.execution_budget.as_ref().unwrap().max_runtime_secs,
        900
    );
    runtime
        .teams
        .mutate(&team.id, |t| {
            let budget = t.execution_budget.as_mut().unwrap();
            budget.max_runtime_secs = 1;
            budget.max_steps_per_agent = steps;
            budget.max_tool_calls_per_agent = tools;
            Ok(())
        })
        .unwrap();
    runtime
        .teams
        .start_reserved(runtime.clone(), &team.id, lease)
        .unwrap()
}

pub(crate) fn file_tools(runtime: &Runtime) {
    let guard = aris_fs::PathGuard::new(aris_fs::PathGuardConfig {
        workspace_root: runtime.workspace_root.clone(),
        workspace_outer: runtime.workspace_outer.clone(),
        outer_home: runtime.outer_home.clone(),
        deny_core_writes: true,
        deny_patterns: vec![],
    })
    .unwrap();
    crate::register_builtin_tools(&runtime.tools, Arc::new(aris_fs::FsService::new(guard)));
}

#[tokio::test]
async fn kei_failover_continues_one_worker_after_a_write_without_repeating_the_tool() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    let mut config = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    let mut backup = config.profile("native").unwrap();
    backup.id = "standby".into();
    backup.model = "standby-writer".into();
    backup.max_tokens = Some(1_500_000);
    backup.instructions = "Should never replace the original role".into();
    config.profiles.push(backup);
    config
        .profiles
        .iter_mut()
        .find(|p| p.id == "native")
        .unwrap()
        .fallback_profile_ids = vec!["standby".into()];
    crate::save_kei_config(&rt.outer_home, &config).unwrap();
    let team = start_short_admin_dispatch(rt, vec![worker("research", &[])]);
    let first = request(&mut rx).await;
    assert_eq!(first.body["model"], "local-subagent-fixture");
    worker_tool_reply(
        first,
        "write-once",
        "write_file",
        json!({"path":"result.md","content":"Written exactly once"}),
    );
    let primary = request(&mut rx).await;
    assert_eq!(primary.body["model"], "local-subagent-fixture");
    assert!(primary.body["messages"].to_string().contains("write-once"));
    primary.reply.send("LOCAL_KEI_THROTTLED".into()).unwrap();
    let fallback = request(&mut rx).await;
    assert_eq!(fallback.body["model"], "standby-writer");
    assert_eq!(fallback.body["messages"], primary.body["messages"]);
    assert_eq!(fallback.body["tools"], primary.body["tools"]);
    assert!(
        fallback.body["max_tokens"].as_u64().unwrap()
            <= u64::from(team.execution_budget.as_ref().unwrap().max_tokens_per_step)
    );
    fallback
        .reply
        .send("Report saved in result.md.".into())
        .unwrap();
    let end = settled(rt, &team.id).await;
    assert_eq!(end.status, "completed");
    assert_eq!(end.agents[0].profile_id, "native");
    assert_eq!(
        end.events
            .iter()
            .filter(|e| e.kind == "agent_started")
            .count(),
        1
    );
    assert_eq!(
        end.events
            .iter()
            .filter(|e| e.kind == "tool_finished")
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(rt.workspace_root.join("result.md")).unwrap(),
        "Written exactly once"
    );
    let session = rt.sessions.get_or_load(&end.agents[0].session_id).unwrap();
    let session = session.read();
    let receipts: Vec<_> = session
        .events
        .iter()
        .filter_map(|e| match e {
            crate::SessionEvent::ModelReceipt {
                receipt, turn_id, ..
            } if receipt.stage == "worker" => Some((turn_id, receipt)),
            _ => None,
        })
        .collect();
    assert_eq!(receipts.len(), 3);
    assert_eq!(receipts[0].0, receipts[2].0);
    assert_eq!(receipts[1].1.transport.http_status, Some(429));
    assert_eq!(
        receipts[1].1.transport.call_id,
        receipts[2].1.transport.call_id
    );
    assert_eq!(
        receipts[2].1.transport.route,
        aris_llm::AttemptRoute::Fallback
    );
    assert_eq!(
        receipts[2].1.transport.assigned_model.as_deref(),
        Some("local-subagent-fixture")
    );
    assert_eq!(
        receipts[2].1.usage.requested_model.as_deref(),
        Some("standby-writer")
    );
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn productive_admin_role_continues_step_or_tool_quota_in_the_same_native_turn() {
    for (steps, tools, renewals) in [(2, 8, 1), (8, 1, 2)] {
        let (fixture, mut rx, server) = fixture().await;
        let runtime = &fixture.runtime;
        runtime.settings.write().approval = crate::ApprovalPolicy::Never;
        file_tools(runtime);
        fs::write(
            runtime.workspace_root.join("source.md"),
            "Original research",
        )
        .unwrap();
        let team = admin_dispatch_with_limits(runtime, vec![worker("a", &[])], steps, tools);
        let r = request(&mut rx).await;
        let first = runtime.teams.get(&team.id).unwrap().agents[0].clone();
        worker_tool_reply(r, "read", "read_file", json!({"path":"source.md"}));
        let r = request(&mut rx).await;
        worker_tool_reply(
            r,
            "write",
            "write_file",
            json!({"path":"result.md","content":"Verified once"}),
        );
        let r = request(&mut rx).await;
        worker_tool_reply(r, "check", "read_file", json!({"path":"result.md"}));
        let r = request(&mut rx).await;
        assert!(r.body["messages"].to_string().contains("Verified once"));
        r.reply.send("Verified and delivered.".into()).unwrap();
        let end = settled(runtime, &team.id).await;
        assert_eq!(end.status, "completed");
        assert_eq!(
            end.events
                .iter()
                .filter(|e| e.kind == "worker_continued")
                .count(),
            renewals
        );
        assert_eq!(
            end.events
                .iter()
                .filter(|e| e.kind == "agent_started")
                .count(),
            1
        );
        assert_eq!(
            end.events
                .iter()
                .filter(|e| e.kind == "tool_finished" && e.message == "write_file: completed")
                .count(),
            1
        );
        assert_eq!(end.agents[0].task_id, first.task_id);
        assert_eq!(end.agents[0].run_id, first.run_id);
        let s = runtime.sessions.get_or_load(&first.session_id).unwrap();
        assert_eq!(
            s.read()
                .events
                .iter()
                .filter(|e| matches!(e, crate::SessionEvent::TurnStart { .. }))
                .count(),
            1
        );
        assert!(rx.try_recv().is_err());
        server.abort();
    }
}

#[tokio::test]
async fn repeated_or_failing_tools_cannot_replenish_admin_quota() {
    for (file, expected_steps, grants) in [("source.md", 4, 1), ("absent.md", 2, 0)] {
        let (fixture, mut rx, server) = fixture().await;
        let runtime = &fixture.runtime;
        runtime.settings.write().approval = crate::ApprovalPolicy::Never;
        file_tools(runtime);
        fs::write(runtime.workspace_root.join("source.md"), "Constant").unwrap();
        let team = admin_dispatch_with_limits(runtime, vec![worker("a", &[])], 2, 20);
        for i in 0..expected_steps {
            let req = request(&mut rx).await;
            worker_tool_reply(
                req,
                &format!("repeat-{i}"),
                "read_file",
                json!({"path":file}),
            );
        }
        let end = settled(runtime, &team.id).await;
        assert_eq!(end.status, "failed");
        assert_eq!(
            end.events
                .iter()
                .filter(|e| e.kind == "worker_continued")
                .count(),
            grants
        );
        assert!(rx.try_recv().is_err());
        server.abort();
    }
}

#[tokio::test]
async fn admin_window_renews_in_flight_without_replaying_tunnel_or_model_request() {
    let (fixture, mut rx, server) = fixture().await;
    let runtime = &fixture.runtime;
    let start = start_short_admin_dispatch(runtime, vec![worker("a", &[]), worker("b", &["a"])]);
    let a = request(&mut rx).await;
    tool_reply(
        a,
        "handoff-once",
        json!({
            "action":"send", "to":"b", "topic":"evidence", "text":"Check row 37.", "expects_reply":false
        }),
    );
    let pending = request(&mut rx).await;
    let before = runtime.teams.get(&start.id).unwrap();
    assert_eq!(before.tunnels[0].messages.len(), 1);
    let original = &before.agents[0];
    assert!(original.run_id.is_some());
    let after = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let t = runtime.teams.get(&start.id).unwrap();
            if t.events
                .iter()
                .filter(|e| e.kind == "admin_continued")
                .count()
                >= 2
            {
                break t;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let current = &after.agents[0];
    assert_eq!(current.status, "running");
    assert_eq!(current.session_id, original.session_id);
    assert_eq!(current.task_id, original.task_id);
    assert_eq!(current.run_id, original.run_id);
    assert_eq!(after.tunnels[0].id, before.tunnels[0].id);
    assert_eq!(after.tunnels[0].status, "open");
    assert_eq!(after.tunnels[0].messages.len(), 1);
    assert!(rx.try_recv().is_err());
    pending.reply.send("Evidence supplied.".into()).unwrap();
    let b = request(&mut rx).await;
    assert_eq!(worker_packet(&b)["agent_id"], "b");
    b.reply.send("Row 37 verified.".into()).unwrap();
    let end = settled(runtime, &start.id).await;
    assert_eq!(end.status, "completed");
    assert!(end
        .messages
        .iter()
        .all(|m| m.source.as_deref() != Some("user")));
    assert_eq!(end.tunnels[0].messages.len(), 1);
    assert_eq!(
        end.events
            .iter()
            .filter(|e| e.kind == "agent_started")
            .count(),
        2
    );
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn admin_window_preserves_pending_approval_and_explicit_cancel() {
    let (fixture, mut rx, server) = fixture().await;
    let runtime = &fixture.runtime;
    runtime.settings.write().approval = crate::ApprovalPolicy::OnRequest;
    let guard = aris_fs::PathGuard::new(aris_fs::PathGuardConfig {
        workspace_root: runtime.workspace_root.clone(),
        workspace_outer: runtime.workspace_outer.clone(),
        outer_home: runtime.outer_home.clone(),
        deny_core_writes: true,
        deny_patterns: vec![],
    })
    .unwrap();
    crate::register_builtin_tools(&runtime.tools, Arc::new(aris_fs::FsService::new(guard)));
    let team = start_short_admin_dispatch(runtime, vec![worker("a", &[])]);
    let held = request(&mut rx).await;
    worker_tool_reply(
        held,
        "write-once",
        "write_file",
        json!({"path":"approved.txt","content":"one"}),
    );
    let approval = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(p) = runtime.approvals.pending().pop() {
                break p;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert!(rx.try_recv().is_err());
    assert!(!runtime.workspace_root.join("approved.txt").exists());
    assert_eq!(
        runtime.approvals.pending()[0].request_id,
        approval.request_id
    );
    assert!(runtime.approvals.resolve(&approval.request_id, true));
    let pending = request(&mut rx).await;
    assert_eq!(
        fs::read_to_string(runtime.workspace_root.join("approved.txt")).unwrap(),
        "one"
    );
    runtime.teams.cancel(&team.id).unwrap();
    let end = settled(runtime, &team.id).await;
    assert_eq!(end.status, "cancelled");
    assert_eq!(end.agents[0].status, "cancelled");
    assert!(rx.try_recv().is_err());
    drop(pending);
    server.abort();
}

pub(crate) async fn request(rx: &mut mpsc::Receiver<Request>) -> Request {
    tokio::time::timeout(std::time::Duration::from_secs(10), rx.recv())
        .await
        .unwrap()
        .unwrap()
}

pub(crate) async fn settled(runtime: &Runtime, id: &str) -> Team {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let team = runtime.teams.get(id).unwrap();
            if !matches!(team.status.as_str(), "running" | "cancelling" | "planning")
                && runtime.teams.run_lock(id).is_ok()
            {
                return team;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|error| panic!("{error}: {:?}", runtime.teams.get(id)))
}

#[tokio::test]
async fn changing_turn_guidance_preserves_the_previous_question_in_the_wire_prefix() {
    let (fixture, mut rx, server) = fixture().await;
    let runtime = &fixture.runtime;
    let agent = crate::AgentLoop::new(runtime.clone());
    let session = runtime.sessions.create();
    let mut requests = Vec::new();
    for (question, routing) in [
        ("Describe the receipts.", "receipt-index"),
        ("Which one was first?", "date-index"),
    ] {
        runtime.prompt.write().set_section("skills", routing);
        let (tx, mut events) = mpsc::channel(256);
        let _handle = agent
            .run_turn(session.clone(), question.into(), tx)
            .await
            .unwrap();
        let data = request(&mut rx).await;
        requests.push(data.body.clone());
        data.reply
            .send("The records are available.".into())
            .unwrap();
        while let Some(event) = events.recv().await {
            if matches!(event, crate::AgentEvent::Done) {
                break;
            }
        }
    }
    let first = requests[0]["messages"].as_array().unwrap();
    let second = requests[1]["messages"].as_array().unwrap();
    assert_eq!(first[0], second[0]);
    assert_eq!(first[1], second[1]);
    assert_eq!(first[1]["content"], "Describe the receipts.");
    assert!(first[2]["content"]
        .as_str()
        .unwrap()
        .contains("receipt-index"));
    assert!(second.last().unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("date-index"));
    assert!(!second.iter().any(|m| m["content"]
        .as_str()
        .is_some_and(|s| s.contains("receipt-index"))));
    assert!(second
        .iter()
        .any(|m| m["role"] == "assistant" && m["content"] == "The records are available."));
    assert_eq!(requests[0]["tools"], requests[1]["tools"]);
    server.abort();
}

#[tokio::test]
async fn workflow_review_changes_the_next_native_teams_first_wave() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let runtime = &fixture.runtime;
    for revision in [0, 1] {
        let team = runtime
            .teams
            .create(
                runtime,
                TeamSpec {
                    name: format!("policy test {revision}"),
                    goal: "Collect inputs and synthesize".into(),
                    agents: vec![
                        worker("a", &[]),
                        worker("b", &[]),
                        worker("c", &[]),
                        worker("d", &["c"]),
                    ],
                    files: vec![],
                },
            )
            .unwrap();
        runtime
            .teams
            .mutate(&team.id, |t| {
                t.execution_budget = Some(TeamExecutionBudget {
                    agent_ids: t.agents.iter().map(|a| a.id.clone()).collect(),
                    max_agent_runs: 4,
                    max_steps_per_agent: 4,
                    max_tool_calls_per_agent: 4,
                    max_tokens_per_step: 4096,
                    max_parallel: 2,
                    max_runtime_secs: 300,
                    finalization_window_secs: 0,
                    peer_closeout_secs: 0,
                });
                Ok(())
            })
            .unwrap();
        let started = std::time::Instant::now();
        runtime.teams.start(runtime.clone(), &team.id).unwrap();
        let first = request(&mut rx).await;
        let second = request(&mut rx).await;
        let starting = runtime.teams.get(&team.id).unwrap();
        let admitted: Vec<_> = starting
            .agents
            .iter()
            .filter(|a| a.status == "running")
            .map(|a| a.id.as_str())
            .collect();
        let policy_event = starting
            .events
            .iter()
            .find(|e| e.kind == "scheduler_policy");
        if revision == 0 {
            assert_eq!(admitted, ["a", "b"]);
            assert!(policy_event.is_none());
            tokio::time::sleep(Duration::from_millis(30)).await;
        } else {
            assert_eq!(admitted, ["a", "c"]);
            let active: crate::reviewer_policy::ActivePolicy =
                serde_json::from_str(&policy_event.unwrap().message).unwrap();
            assert_eq!(active.revision, 1);
            assert_eq!(
                active.policy,
                crate::reviewer_policy::SchedulingPolicy::LongestDependencyChain
            );
        }
        first.reply.send("Independent result".into()).unwrap();
        second.reply.send("Independent result".into()).unwrap();
        for index in 0..2 {
            let call = request(&mut rx).await;
            if revision == 0 && index == 0 {
                // Keep C longer than both independent lanes, even on slow disks.
                // Delaying D alone can leave the two replay policies tied.
                assert_eq!(worker_packet(&call)["agent_id"], "c");
                tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let current = runtime.teams.get(&team.id).unwrap();
                        if current.agents[..2].iter().all(|a| a.status == "completed") {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("both independent lanes finish before C replies");
                tokio::time::sleep(started.elapsed() + Duration::from_millis(30)).await;
            }
            call.reply.send("Result".into()).unwrap();
        }
        let terminal = settled(runtime, &team.id).await;
        assert_eq!(terminal.status, "completed");
        let reviewer = request(&mut rx).await;
        assert!(reviewer.body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("ARIS post-task workflow reviewer"));
        reviewer
            .reply
            .send(
                json!({
                    "summary":"Compare dependency-aware dispatch", "findings":[],
                    "scheduling_candidate":"longest_dependency_chain","proposal":null,
                })
                .to_string(),
            )
            .unwrap();
        crate::workflow_reviewer::wait_for_team(runtime, &terminal)
            .await
            .unwrap();
        let records = crate::workflow_reviewer::get(runtime, Some("team"), Some(&team.id)).unwrap();
        assert_eq!(records["history"].as_array().unwrap().len(), 1);
        if revision == 0 {
            assert_eq!(
                records["review"]["policy_evaluation"]["outcome"], "activated",
                "{records}"
            );
        }
    }
    assert_eq!(
        crate::workflow_reviewer::get(runtime, None, None).unwrap()["history"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    server.abort();
}

#[tokio::test]
async fn native_workers_parallel_dependencies_direct_continuation_and_child_cancel() {
    let (fixture, mut rx, server) = fixture().await;
    let runtime = fixture.runtime.clone();
    let team = runtime
        .teams
        .create(
            &runtime,
            TeamSpec {
                name: "native lifecycle".into(),
                goal: "Two independent analyses then a synthesis".into(),
                agents: vec![
                    worker("a", &[]),
                    worker("b", &[]),
                    worker("c", &["a", "b"]),
                    worker("unselected", &[]),
                ],
                files: vec![],
            },
        )
        .unwrap();
    runtime
        .teams
        .mutate(&team.id, |team| {
            team.dispatch_agent_ids = Some(vec!["a".into(), "b".into(), "c".into()]);
            Ok(())
        })
        .unwrap();
    runtime.teams.start(runtime.clone(), &team.id).unwrap();
    let first = request(&mut rx).await;
    let second = request(&mut rx).await;
    assert_eq!(first.body["model"], "local-subagent-fixture");
    assert_eq!(second.body["model"], first.body["model"]);
    let running = runtime.teams.get(&team.id).unwrap();
    assert!(
        running.agents[2].task_id.is_none(),
        "dependent role must not be spawned early"
    );
    assert!(running.agents[3].task_id.is_none());
    for agent in &running.agents[..2] {
        let task = runtime
            .tasks
            .task(agent.task_id.as_deref().unwrap())
            .unwrap();
        assert_eq!(task.session_id.as_deref(), Some(agent.session_id.as_str()));
        assert_eq!(
            task.owner.as_ref().unwrap().subagent_id,
            *agent.subagent_id.as_ref().unwrap()
        );
        assert_eq!(task.owner.as_ref().unwrap().team_id, team.id);
        assert!(runtime.active_agents.lock().contains_key(&task.id));
        assert!(runtime.tasks.latest_run_for_task(&task.id).is_some());
    }
    first.reply.send("analysis first".into()).unwrap();
    second.reply.send("analysis second".into()).unwrap();
    let third = request(&mut rx).await;
    assert!(third.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(
            |message| message["content"].as_str().is_some_and(|input| input
                .contains("analysis first")
                && input.contains("analysis second"))
        ));
    third.reply.send("synthesis".into()).unwrap();
    let completed = settled(&runtime, &team.id).await;
    assert_eq!(completed.status, "completed");
    assert_eq!(completed.agents[3].status, "pending");
    let ids: HashSet<_> = completed.agents[..3]
        .iter()
        .map(|agent| agent.subagent_id.clone().unwrap())
        .collect();
    assert_eq!(ids.len(), 3);
    let before = completed.agents[0].clone();
    let old_dependency = completed.agents[2].task_id.clone();
    runtime
        .teams
        .chat_message(&team.id, Some("a"), "Explain just your analysis")
        .unwrap();
    runtime.teams.start(runtime.clone(), &team.id).unwrap();
    let continuation = request(&mut rx).await;
    assert!(continuation
        .body
        .to_string()
        .contains("Explain just your analysis"));
    continuation
        .reply
        .send("continued original conversation".into())
        .unwrap();
    let continued = settled(&runtime, &team.id).await;
    let after = &continued.agents[0];
    assert_eq!(after.subagent_id, before.subagent_id);
    assert_eq!(after.session_id, before.session_id);
    assert_ne!(after.task_id, before.task_id);
    assert_ne!(after.run_id, before.run_id);
    assert_eq!(continued.agents[2].task_id, old_dependency);
    assert_eq!(continued.agents[3].status, "pending");
    assert!(continued.agents[3].task_id.is_none());
    assert_eq!(
        runtime
            .tasks
            .task(before.task_id.as_deref().unwrap())
            .unwrap()
            .state,
        TaskState::Completed
    );
    assert!(
        rx.try_recv().is_err(),
        "direct continuation must not resurrect unselected roles"
    );

    runtime
        .teams
        .chat_message(&team.id, Some("a"), "Wait for a cancellation")
        .unwrap();
    runtime.teams.start(runtime.clone(), &team.id).unwrap();
    let cancellation = request(&mut rx).await;
    let active = runtime.teams.get(&team.id).unwrap();
    let task_id = active.agents[0].task_id.as_deref().unwrap();
    assert!(runtime.cancel_active_task(task_id));
    let cancelled = settled(&runtime, &team.id).await;
    drop(cancellation.reply);
    assert_eq!(cancelled.agents[0].status, "cancelled");
    assert_eq!(
        runtime.tasks.task(task_id).unwrap().state,
        TaskState::Cancelled
    );
    assert_eq!(cancelled.agents[2].task_id, old_dependency);
    assert_eq!(cancelled.agents[3].status, "pending");
    assert!(runtime.active_agents.lock().is_empty());
    server.abort();
}

#[tokio::test]
async fn legacy_registry_migration_is_idempotent_and_scheduler_cannot_steal_retries() {
    let (fixture, mut requests, server) = fixture().await;
    let runtime = fixture.runtime.clone();
    let team = runtime
        .teams
        .create(
            &runtime,
            TeamSpec {
                name: "legacy".into(),
                goal: "resume".into(),
                agents: vec![worker("admin", &[]), worker("b", &[])],
                files: vec![],
            },
        )
        .unwrap();
    let mut legacy = team.clone();
    for agent in &mut legacy.agents {
        agent.subagent_id = None;
    }
    runtime.teams.save(&legacy).unwrap();
    let mut tasks = Vec::new();
    for agent in &legacy.agents {
        let mut task = TaskRecord::new_with_retry_policy(
            GoalSpec::new("legacy work"),
            RetryPolicy {
                max_attempts: 3,
                backoff_secs: 0,
                max_backoff_secs: 0,
            },
        )
        .unwrap();
        task.session_id = Some(agent.session_id.clone());
        let task = runtime.tasks.create_task(task).unwrap();
        runtime
            .tasks
            .transition_task(&task.id, TaskState::Running)
            .unwrap();
        let run = runtime.tasks.create_run(&task.id, 1).unwrap();
        runtime
            .tasks
            .transition_run(&run.id, RunState::Failed)
            .unwrap();
        runtime
            .tasks
            .transition_task(&task.id, TaskState::Failed)
            .unwrap();
        tasks.push(task.id);
    }
    runtime.teams.reconcile_tasks(&runtime.tasks).unwrap();
    let migrated = runtime.teams.get(&team.id).unwrap();
    assert_eq!(migrated.agents[0].session_id, legacy.agents[0].session_id);
    assert!(
        migrated.agents[0].subagent_id.is_some(),
        "a user role named admin remains a worker"
    );
    assert_eq!(migrated.agents[0].task_id.as_ref(), Some(&tasks[0]));
    let path = runtime.teams.directory(&team.id).unwrap().join("team.json");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    runtime.teams.reconcile_tasks(&runtime.tasks).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    let reopened = Runtime::bootstrap(
        runtime.config.clone(),
        runtime.workspace_root.clone(),
        crate::DeepSeekClient::new(runtime.llm.config()).unwrap(),
        runtime.tools.clone(),
    )
    .unwrap();
    assert_eq!(
        reopened.teams.get(&team.id).unwrap().agents[0].subagent_id,
        migrated.agents[0].subagent_id
    );
    reopened.scheduler.tick_once().await;
    for id in &tasks {
        assert_eq!(reopened.tasks.task(id).unwrap().state, TaskState::Failed);
        assert_eq!(reopened.tasks.latest_run_for_task(id).unwrap().attempt, 1);
    }
    reopened
        .tasks
        .transition_task(&tasks[0], TaskState::Queued)
        .unwrap();
    reopened.scheduler.tick_once().await;
    assert_eq!(
        reopened.tasks.task(&tasks[0]).unwrap().state,
        TaskState::Queued
    );
    assert_eq!(
        reopened
            .tasks
            .latest_run_for_task(&tasks[0])
            .unwrap()
            .attempt,
        1
    );
    assert!(requests.try_recv().is_err());
    let session = reopened
        .sessions
        .get_or_load(&migrated.agents[0].session_id)
        .unwrap();
    let runner = AgentLoop::new(reopened.clone());
    let (tx, _) = mpsc::channel(8);
    assert!(runner
        .run_task(
            tasks[0].clone(),
            session.clone(),
            "bypass".into(),
            tx.clone()
        )
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("coordinator"));
    assert!(runner
        .run_turn(session, "bypass".into(), tx)
        .await
        .err()
        .unwrap()
        .to_string()
        .contains("teams/message"));
    let corrupt = reopened.teams.root.join(new_id());
    fs::create_dir_all(&corrupt).unwrap();
    fs::write(corrupt.join("team.json"), b"broken").unwrap();
    assert!(!reopened.teams.owns_session("ordinary-chat").unwrap());
    server.abort();
}

#[tokio::test]
async fn coordinator_restart_keeps_waiting_mcp_lane_bound_to_its_task() {
    let (fixture, _, server) = fixture().await;
    let runtime = &fixture.runtime;
    let team = runtime
        .teams
        .create(
            runtime,
            TeamSpec {
                name: "Recovery".into(),
                goal: "Find and pin the issue".into(),
                agents: vec![worker("lookup", &[]), worker("report", &["lookup"])],
                files: vec![],
            },
        )
        .unwrap();
    let lane = &team.agents[0];
    let task = runtime
        .teams
        .prepare_task(runtime, &team, lane, "Locate the issue")
        .unwrap();
    let session = runtime.sessions.get_or_load(&lane.session_id).unwrap();
    session.write().pending_mcp = Some(crate::mcp_continuation::Continuation {
        task_id: task.id.clone(),
        question: "Which repository?".into(),
        pending: vec![crate::mcp_continuation::PendingOperation {
            tool: "mcp.projects.find".into(),
            arguments: Default::default(),
            missing: vec!["repo".into()],
        }],
        completed: vec![],
        in_flight: None,
        created_at: Utc::now(),
    });
    runtime.sessions.persist_now_result(&session).unwrap();
    runtime
        .tasks
        .transition_task(&task.id, TaskState::Running)
        .unwrap();
    runtime
        .tasks
        .transition_task(&task.id, TaskState::WaitingEvent)
        .unwrap();
    runtime
        .teams
        .mutate(&team.id, |t| {
            t.status = "running".into();
            t.agents[0].status = "running".into();
            Ok(())
        })
        .unwrap();
    let restored = runtime.teams.get(&team.id).unwrap();
    assert_eq!(restored.status, "waiting_input");
    assert_eq!(restored.agents[0].status, "waiting_input");
    assert_eq!(restored.agents[1].status, "pending");
    assert_eq!(
        runtime.tasks.task(&task.id).unwrap().state,
        TaskState::WaitingEvent
    );
    assert!(ready_wave(&restored, &HashSet::new()).is_empty());
    let stale_lane = TeamAgent {
        task_id: None,
        ..restored.agents[0].clone()
    };
    let resumed = runtime
        .teams
        .prepare_task(runtime, &restored, &stale_lane, "Use example/product")
        .unwrap();
    assert_eq!(resumed.id, task.id);
    server.abort();
}

#[tokio::test]
async fn team_execution_lock_protects_live_native_runs_and_released_lock_recovers_retry() {
    let (fixture, mut requests, server) = fixture().await;
    let runtime = fixture.runtime.clone();
    let team = runtime
        .teams
        .create(
            &runtime,
            TeamSpec {
                name: "recovery".into(),
                goal: "retry the same worker".into(),
                agents: vec![worker("a", &[])],
                files: vec![],
            },
        )
        .unwrap();
    let prompt = brief::worker_prompt(&team, &team.agents[0]);
    let task = runtime
        .teams
        .prepare_task(&runtime, &team, &team.agents[0], &prompt)
        .unwrap();
    runtime
        .tasks
        .transition_task(&task.id, TaskState::Running)
        .unwrap();
    let run = runtime.tasks.create_run(&task.id, 1).unwrap();
    runtime
        .tasks
        .claim_run(&run.id, "other-live-process", Utc::now())
        .unwrap();
    runtime
        .teams
        .mutate(&team.id, |team| {
            team.status = "running".into();
            team.agents[0].status = "running".into();
            team.agents[0].run_id = Some(run.id.clone());
            Ok(())
        })
        .unwrap();
    let lease = runtime.teams.run_lock(&team.id).unwrap();
    let reopened = Runtime::bootstrap(
        runtime.config.clone(),
        runtime.workspace_root.clone(),
        crate::DeepSeekClient::new(runtime.llm.config()).unwrap(),
        runtime.tools.clone(),
    )
    .unwrap();
    assert_eq!(reopened.teams.get(&team.id).unwrap().status, "running");
    assert_eq!(
        reopened.tasks.task(&task.id).unwrap().state,
        TaskState::Running
    );
    assert_eq!(
        reopened.tasks.run(&run.id).unwrap().state,
        RunState::Running
    );
    reopened.scheduler.tick_once().await;
    assert_eq!(
        reopened.tasks.run(&run.id).unwrap().state,
        RunState::Running
    );
    assert!(requests.try_recv().is_err());
    drop(lease);
    let interrupted = reopened.teams.get(&team.id).unwrap();
    assert_eq!(interrupted.status, "failed");
    assert_eq!(interrupted.agents[0].status, "failed");
    assert_eq!(
        reopened.tasks.task(&task.id).unwrap().state,
        TaskState::Failed
    );
    assert_eq!(reopened.tasks.run(&run.id).unwrap().state, RunState::Failed);
    reopened.teams.start(reopened.clone(), &team.id).unwrap();
    request(&mut requests)
        .await
        .reply
        .send("retried same native worker".into())
        .unwrap();
    let completed = settled(&reopened, &team.id).await;
    assert_eq!(completed.status, "completed");
    assert_eq!(completed.agents[0].subagent_id, team.agents[0].subagent_id);
    assert_eq!(completed.agents[0].session_id, team.agents[0].session_id);
    assert_eq!(
        completed.agents[0].task_id.as_deref(),
        Some(task.id.as_str())
    );
    assert_ne!(completed.agents[0].run_id.as_deref(), Some(run.id.as_str()));
    assert_eq!(
        reopened
            .tasks
            .latest_run_for_task(&task.id)
            .unwrap()
            .attempt,
        2
    );
    server.abort();
}

pub(crate) fn tool_reply(request: Request, call_id: &str, args: Value) {
    worker_tool_reply(request, call_id, "agent_tunnel", args);
}

pub(crate) fn worker_tool_reply(request: Request, call_id: &str, name: &str, args: Value) {
    let body = json!({"choices":[{"message":{"role":"assistant","content":"", "tool_calls":[{
        "id":call_id,"type":"function","function":{"name":name,"arguments":args.to_string()}
    }]},"finish_reason":"tool_calls"}]});
    request
        .reply
        .send(format!("LOCAL_TOOL_FIXTURE:{body}"))
        .unwrap();
}

async fn real_tunnel_roundtrip(dependent: bool, late_peer: bool) {
    let (fixture, mut rx, server) = fixture().await;
    let runtime = fixture.runtime.clone();
    let mut final_agent = worker("c", &["a", "b"]);
    final_agent.delivery = Some(crate::synthesis::DeliveryKind::Final);
    let team = runtime
        .teams
        .create(
            &runtime,
            TeamSpec {
                name: "real peer tools".into(),
                goal: "Consult the peer then deliver".into(),
                agents: vec![
                    worker("a", &[]),
                    worker("b", if dependent { &["a"] } else { &[] }),
                    final_agent,
                ],
                files: vec![],
            },
        )
        .unwrap();
    let a_session = team.agents[0].session_id.clone();
    if late_peer {
        runtime
            .teams
            .mutate(&team.id, |t| {
                t.execution_budget = Some(TeamExecutionBudget {
                    agent_ids: t.agents.iter().map(|a| a.id.clone()).collect(),
                    max_agent_runs: 6,
                    max_steps_per_agent: 6,
                    max_tool_calls_per_agent: 6,
                    max_tokens_per_step: 4096,
                    max_parallel: 2,
                    max_runtime_secs: 4,
                    finalization_window_secs: 0,
                    peer_closeout_secs: 6,
                });
                Ok(())
            })
            .unwrap();
    }
    let started = tokio::time::Instant::now();
    runtime.teams.start(runtime.clone(), &team.id).unwrap();
    let first = request(&mut rx).await;
    let (a, held_b) = if dependent {
        (first, None)
    } else {
        let second = request(&mut rx).await;
        if worker_packet(&first)["agent_id"] == "a" {
            (first, Some(second))
        } else {
            (second, Some(first))
        }
    };
    assert!(a.body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["function"]["name"] == "agent_tunnel"));
    tool_reply(
        a,
        "open-peer",
        json!({"action":"ask","to":"b","topic":"Verify the conclusion","text":"Please verify the denominator before I finalize.","resume_on_reply":true}),
    );
    let first = request(&mut rx).await;
    let (a_after_open, early_b) = if dependent {
        // Keep A's HTTP request open until B is working on the question.
        // B's main assignment still depends on A.
        let second = request(&mut rx).await;
        let (a, b) = if worker_packet(&first)["agent_id"] == "a" {
            (first, second)
        } else {
            (second, first)
        };
        assert_eq!(worker_packet(&b)["agent_id"], "b");
        let question = &runtime.teams.get(&team.id).unwrap().tunnels[0].messages[0];
        assert_eq!(worker_packet(&b)["invitations"], json!([question.id]));
        (a, Some(b))
    } else {
        (first, None)
    };
    assert_eq!(worker_packet(&a_after_open)["agent_id"], "a");
    assert!(a_after_open
        .body
        .to_string()
        .contains("Please verify the denominator"));
    a_after_open
        .reply
        .send("Initial analysis; peer consultation requested.".into())
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while runtime.teams.get(&team.id).unwrap().agents[0].status != "completed" {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let initial_a_task = runtime.teams.get(&team.id).unwrap().agents[0]
        .task_id
        .clone();
    let b = if let Some(b) = early_b {
        b
    } else {
        held_b
            .unwrap()
            .reply
            .send("Draft before the pending peer message was delivered.".into())
            .unwrap();
        request(&mut rx).await
    };
    assert!(b.body.to_string().contains("Please verify the denominator"));
    let open = runtime.teams.get(&team.id).unwrap().tunnels[0].clone();
    tool_reply(
        b,
        "reply-peer",
        json!({"action":"send","tunnel_id":open.id,"reply_to":open.messages[0].id,
        "text":"Confirmed: the denominator is 25 trial applications, not 8 activations.","expects_reply":false}),
    );
    // The subscribed result can reach A while B is still finishing its turn.
    let first = request(&mut rx).await;
    let second = request(&mut rx).await;
    let (resumed_a, b_after_answer) = if worker_packet(&first)["agent_id"] == "a" {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(worker_packet(&b_after_answer)["agent_id"], "b");
    b_after_answer
        .reply
        .send("Peer verification complete.".into())
        .unwrap();
    assert!(resumed_a
        .body
        .to_string()
        .contains("Confirmed: the denominator is 25"));
    assert!(worker_packet(&resumed_a)["agent_id"] == "a");
    if late_peer {
        // The acknowledged reply is already with A. Finish past the shared
        // ordinary cutoff and verify both A and its final writer can publish.
        tokio::time::sleep_until(started + Duration::from_millis(4400)).await;
    }
    resumed_a
        .reply
        .send("Final analysis corrected using the peer's denominator.".into())
        .unwrap();
    if dependent {
        let primary_b = request(&mut rx).await;
        let brief = worker_packet(&primary_b);
        assert_eq!(brief["agent_id"], "b");
        assert_eq!(brief["assignment"], "Answer as b");
        assert!(brief.to_string().contains("Final analysis corrected"));
        primary_b
            .reply
            .send("Source B verified the corrected primary analysis.".into())
            .unwrap();
    }
    let final_request = request(&mut rx).await;
    assert_eq!(worker_packet(&final_request)["agent_id"], "c");
    if dependent {
        assert!(worker_packet(&final_request)
            .to_string()
            .contains("Source B verified the corrected primary analysis"));
    }
    assert!(final_request
        .body
        .to_string()
        .contains("Final analysis corrected"));
    final_request
        .reply
        .send("Merged final deliverable with the verified denominator.".into())
        .unwrap();
    let completed = settled(&runtime, &team.id).await;
    assert_eq!(completed.status, "completed");
    let delivery = crate::synthesis::deliverable(&runtime, &completed)
        .unwrap()
        .unwrap();
    assert!(delivery.text.contains("Merged final deliverable"));
    assert!(
        !delivery.stale,
        "Final evidence must include the completed peer exchange"
    );
    assert_eq!(completed.tunnels.len(), 1);
    let tunnel = &completed.tunnels[0];
    assert_eq!(tunnel.status, "closed");
    assert!(
        tunnel.decision.is_none(),
        "a question and answer is not mutual acceptance"
    );
    assert_eq!(tunnel.messages.len(), 2);
    assert_eq!(tunnel.messages[0].from, "a");
    assert_eq!(tunnel.messages[1].from, "b");
    assert!(tunnel
        .messages
        .iter()
        .all(|message| message.delivered_at.is_some()));
    assert_eq!(completed.tunnel_turns.get("a"), Some(&1));
    assert_eq!(completed.agents[0].session_id, a_session);
    assert_ne!(completed.agents[0].task_id, initial_a_task);
    for agent in &completed.agents[..2] {
        let session = runtime.sessions.get_or_load(&agent.session_id).unwrap();
        let session = session.read();
        assert!(session.events.iter().any(
            |event| matches!(event,crate::SessionEvent::ToolCall{name,..} if name == "agent_tunnel")
        ));
        assert!(session.events.iter().any(|event|matches!(event,crate::SessionEvent::ToolResult{name,ok:true,..} if name == "agent_tunnel")));
        assert!(session.events.iter().any(|event|matches!(event,crate::SessionEvent::SystemNote{text,..} if text.starts_with("Peer coordination"))));
    }
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn native_tunnel_parallel_peer_and_late_reply_resume_original_worker_once() {
    real_tunnel_roundtrip(false, false).await;
}

#[tokio::test]
async fn native_tunnel_delivers_to_a_dependency_that_has_not_started() {
    real_tunnel_roundtrip(true, false).await;
}

#[tokio::test]
async fn late_peer_and_final_writer_finish_within_one_closeout_reserve() {
    real_tunnel_roundtrip(true, true).await;
}

#[tokio::test]
async fn cowork_runs_in_the_invited_lane_and_adoption_finishes_without_an_acknowledgment() {
    invited_lane(false).await;
}

#[tokio::test]
async fn admin_followup_counts_only_actual_work_and_links_the_cowork_invitation() {
    invited_lane(true).await;
}

async fn invited_lane(followup: bool) {
    let original = include_str!(
        "../../../outer/bundled-skills/scientific-workflow/references/科研工作流提示词模板.md"
    );
    let workflow_copies = |request: &Request| -> usize {
        request.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|message| message["content"].as_str())
            .map(|content| content.matches(original).count())
            .sum()
    };
    let (fixture, mut requests, server) = fixture().await;
    let runtime = fixture.runtime.clone();
    runtime
        .tools
        .register(Arc::new(crate::report_calculate::ReportCalculate));
    let mut writer = worker("writer", &["finance", "review"]);
    writer.delivery = Some(crate::synthesis::DeliveryKind::Final);
    let team = runtime
        .teams
        .create(
            &runtime,
            TeamSpec {
                name: "Release review".into(),
                goal: "Review the budget and publish the decision".into(),
                agents: vec![
                    worker("finance", &[]),
                    worker("review", &["finance"]),
                    writer,
                ],
                files: vec![],
            },
        )
        .unwrap();
    runtime.teams.start(runtime.clone(), &team.id).unwrap();
    if followup {
        // Give every worker a genuine prior publication and model receipt.
        for text in [
            "Base budget ready.",
            "Prior review ready.",
            "Budget approved.",
        ] {
            request(&mut requests)
                .await
                .reply
                .send(text.into())
                .unwrap();
        }
        assert_eq!(settled(&runtime, &team.id).await.status, "completed");
        let controller = runtime.sessions.create();
        controller.write().cwd = Some(runtime.workspace_root.to_string_lossy().into_owned());
        runtime.sessions.persist_now_result(&controller).unwrap();
        let admin = super::tests::admin(&controller.read().id);
        let (reserved, lease) = runtime
            .teams
            .reserve_admin(
                &team.id,
                admin,
                runtime.teams.admin_lease(&team.id).unwrap(),
            )
            .unwrap();
        let prior = continuation::inspect(&runtime, &reserved).unwrap();
        let assignments = admin_workers(&reserved)
            .map(|agent| AdminAssignment {
                agent_id: agent.id.clone(),
                instruction: agent.prompt.clone(),
            })
            .collect();
        runtime
            .teams
            .finish_admin_checked(
                &runtime,
                &team.id,
                "capacity-request",
                "Recheck and publish.",
                vec![],
                assignments,
                Some((&prior, "review-turn")),
            )
            .unwrap();
        runtime
            .teams
            .start_admin_reserved(runtime.clone(), &team.id, lease.into(), Some(&prior))
            .unwrap();
    }
    let initial = request(&mut requests).await;
    assert_eq!(workflow_copies(&initial), 0);
    initial.reply.send("Base budget checked.".into()).unwrap();
    let requester = request(&mut requests).await;
    assert_eq!(workflow_copies(&requester), 0);
    tool_reply(
        requester,
        "invite",
        json!({
            "action":"invite","to":"finance","topic":"科研实验经费","text":"Calculate the reserve for six seats at 299 each."
        }),
    );
    // Keep the inviter's actual HTTP request open. With the old wave barrier
    // the second request would never arrive until the first one finished.
    let first = request(&mut requests).await;
    let second = request(&mut requests).await;
    let (helper, held_inviter) = if worker_packet(&first)["agent_id"] == "finance" {
        (first, second)
    } else {
        (second, first)
    };
    // Both models get the original document as soon as this ordinary team's
    // exchange turns to scientific work, including the sender's next step.
    assert_eq!(workflow_copies(&helper), 1);
    assert_eq!(workflow_copies(&held_inviter), 1);
    let saved = runtime.teams.get(&team.id).unwrap();
    let tunnel = &saved.tunnels[0];
    let invite = &tunnel.messages[0].id;
    assert_eq!(
        tunnel.messages[0].recipient_status_at_send.as_deref(),
        Some("completed")
    );
    let started = tunnel.messages[0].started_at.as_ref().unwrap();
    assert!(saved.events.iter().any(|e| e.kind == "agent_started"
        && e.agent_id.as_deref() == Some("finance")
        && &e.at == started));
    assert!(
        saved
            .agents
            .iter()
            .filter(|a| a.status == "running")
            .count()
            == 2
    );
    assert!(helper.body["messages"]
        .to_string()
        .contains("Calculate the reserve"));
    tool_reply(
        helper,
        "take-work",
        json!({"action":"accept_work","tunnel_id":tunnel.id,"reply_to":invite}),
    );
    worker_tool_reply(
        request(&mut requests).await,
        "calculate",
        "report_calculate",
        json!({
            "checks":[{"label":"Refund reserve","terms":[[6,299]]}]
        }),
    );
    let calculated = request(&mut requests).await;
    assert!(calculated.body["messages"].to_string().contains("1794"));
    assert_eq!(workflow_copies(&calculated), 1);
    tool_reply(
        calculated,
        "return-work",
        json!({
            "action":"complete_work","tunnel_id":tunnel.id,"reply_to":invite,"text":"Six seats require a reserve of 1794."
        }),
    );
    request(&mut requests)
        .await
        .reply
        .send("Base budget checked. Refund reserve verified at 1794.".into())
        .unwrap();
    held_inviter
        .reply
        .send("Reviewed the launch conditions. Finance verified the reserve.".into())
        .unwrap();
    let publication = request(&mut requests).await;
    assert!(publication.body["messages"]
        .to_string()
        .contains("Six seats require a reserve of 1794."));
    tool_reply(
        publication,
        "adopted",
        json!({
            "action":"open","to":"finance","topic":"Final amount","text":"已采纳，报告已使用核验金额。"
        }),
    );
    request(&mut requests)
        .await
        .reply
        .send("Approve a refund reserve of 1794.".into())
        .unwrap();

    let finished = settled(&runtime, &team.id).await;
    assert_eq!(finished.status, "completed");
    assert!(finished
        .agents
        .iter()
        .all(|agent| agent.status == "completed"));
    assert_eq!(finished.tunnel_turns.len(), 1);
    assert_eq!(finished.tunnel_turns["finance"], 1);
    let messages = &finished.tunnels[0].messages;
    assert_eq!(
        messages
            .iter()
            .map(|msg| msg.kind.as_str())
            .collect::<Vec<_>>(),
        ["cowork_invite", "cowork_accept", "cowork_result"]
    );
    for receipt in &messages[1..] {
        assert_eq!(receipt.reply_to.as_ref(), Some(invite));
        assert_eq!(receipt.session_id, team.agents[0].session_id);
    }
    let notice_tunnel = &finished.tunnels[1];
    assert!(
        notice_tunnel.participants.contains(&"finance".into())
            && notice_tunnel.participants.contains(&"writer".into())
    );
    assert_eq!(notice_tunnel.messages[0].kind, "notice");
    assert!(notice_tunnel.messages[0].resumed_at.is_none());
    let delivery = crate::synthesis::deliverable(&runtime, &finished)
        .unwrap()
        .unwrap();
    assert_eq!(delivery.text, "Approve a refund reserve of 1794.");
    assert!(!delivery.stale);
    if followup {
        use crate::synthesis::impact::estimate::conversation::{usage, Target};
        let report = usage(runtime.clone(), Target::Team(team.id.clone()), false, false)
            .await
            .unwrap();
        assert_eq!(report.followups.len(), 1);
        let batch = &report.followups[0];
        assert_eq!(batch.selected.calls, 3);
        // Finance has its assignment plus four co-work requests, and both
        // the reviewer and the writer take two requests each.
        assert_eq!(
            (
                batch.workers.turns,
                batch.workers.calls,
                batch.workers.attempts
            ),
            (4, 9, 9)
        );
        let finance = batch
            .roles
            .iter()
            .find(|r| r.agent_id == "finance")
            .unwrap();
        assert_eq!(finance.activity.turns.len(), 2);
        let primary = &finance.activity.turns[0];
        assert_eq!((primary.kind, primary.actual.calls), ("work", 1));
        assert!(primary.links.is_empty());
        let work = &finance.activity.turns[1];
        assert_eq!((work.kind, work.actual.calls), ("cowork", 4));
        assert_eq!(work.links.len(), 1);
        assert_eq!(work.links[0].tunnel_id, finished.tunnels[0].id);
        assert_eq!(work.links[0].message_id, messages[0].id);
        assert_eq!(work.id, messages[1].turn_id);
        assert!(batch
            .roles
            .iter()
            .flat_map(|r| &r.activity.turns)
            .flat_map(|turn| &turn.links)
            .all(|link| link.message_id != notice_tunnel.messages[0].id));
    }
    assert!(requests.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn publication_rechecks_a_source_revised_during_the_writers_own_cowork() {
    let (fixture, mut rx, server) = fixture().await;
    let runtime = fixture.runtime.clone();
    let mut writer = worker("writer", &["research"]);
    writer.delivery = Some(crate::synthesis::DeliveryKind::Final);
    let team = runtime
        .teams
        .create(
            &runtime,
            TeamSpec {
                name: "Publication freshness".into(),
                goal: "Verify the headline and publish".into(),
                agents: vec![worker("research", &[]), writer],
                files: vec![],
            },
        )
        .unwrap();
    runtime.teams.start(runtime.clone(), &team.id).unwrap();
    request(&mut rx)
        .await
        .reply
        .send("Original source conclusion".into())
        .unwrap();
    tool_reply(
        request(&mut rx).await,
        "verify-claim",
        json!({
            "action":"invite","to":"research","topic":"Headline verification","text":"Verify the source for the latest headline."
        }),
    );
    let a = request(&mut rx).await;
    let b = request(&mut rx).await;
    let (research, held_writer) = if worker_packet(&a)["agent_id"] == "research" {
        (a, b)
    } else {
        (b, a)
    };
    let t = runtime.teams.get(&team.id).unwrap();
    let tunnel = &t.tunnels[0];
    let invitation = &tunnel.messages[0].id;
    tool_reply(
        research,
        "accept",
        json!({"action":"accept_work","tunnel_id":tunnel.id,"reply_to":invitation}),
    );
    tool_reply(
        request(&mut rx).await,
        "return",
        json!({
            "action":"complete_work","tunnel_id":tunnel.id,"reply_to":invitation,"text":"Headline verified against the original."
        }),
    );
    request(&mut rx)
        .await
        .reply
        .send("New source conclusion from independent verification.".into())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime.teams.get(&team.id).unwrap().agents[0].status != "completed" {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    held_writer
        .reply
        .send("Written during peer verification.".into())
        .unwrap();
    loop {
        let writer = request(&mut rx).await;
        let messages = writer.body["messages"].to_string();
        if messages.contains("Final publication review:") {
            assert!(messages.contains("New source conclusion from independent verification."));
            writer
                .reply
                .send("Published with the latest verified source.".into())
                .unwrap();
            break;
        }
        writer.reply.send("The claim is verified.".into()).unwrap();
    }
    let finished = settled(&runtime, &team.id).await;
    assert_eq!(finished.status, "completed");
    assert_eq!(
        finished
            .events
            .iter()
            .filter(|e| e.kind == "final_review")
            .count(),
        1
    );
    assert_eq!(
        finished
            .events
            .iter()
            .filter(|e| e.kind == "agent_started" && e.agent_id.as_deref() == Some("research"))
            .count(),
        2
    );
    assert_eq!(
        finished
            .events
            .iter()
            .filter(|e| e.kind == "agent_started" && e.agent_id.as_deref() == Some("writer"))
            .count(),
        2
    );
    let delivery = crate::synthesis::deliverable(&runtime, &finished)
        .unwrap()
        .unwrap();
    assert_eq!(delivery.text, "Published with the latest verified source.");
    assert!(!delivery.stale);
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn first_free_slot_serves_cowork_before_primary_dependencies_finish() {
    let (fixture, mut rx, server) = fixture().await;
    let runtime = fixture.runtime.clone();
    let mut writer = worker("editor", &["audit", "growth", "research"]);
    writer.delivery = Some(crate::synthesis::DeliveryKind::Final);
    let team = runtime
        .teams
        .create(
            &runtime,
            TeamSpec {
                name: "First available lane".into(),
                goal: "Verify and publish".into(),
                agents: vec![
                    worker("budget", &[]),
                    worker("growth", &[]),
                    worker("research", &[]),
                    worker("audit", &["budget"]),
                    writer,
                ],
                files: vec![],
            },
        )
        .unwrap();
    runtime.teams.mutate(&team.id, |team|{
        team.execution_budget = Some(serde_json::from_value(json!({
            "agent_ids":["budget","research","growth","audit","editor"],"max_agent_runs":10,"max_steps_per_agent":18,
            "max_tool_calls_per_agent":32,"max_context_chars":64000,"max_tokens_per_step":4096,"max_parallel":3,"max_runtime_secs":120
        }))?);
        Ok(())
    }).unwrap();
    runtime.teams.start(runtime.clone(), &team.id).unwrap();
    let mut held = HashMap::new();
    for _ in 0..3 {
        let req = request(&mut rx).await;
        let packet = worker_packet(&req);
        let role = ["budget", "growth", "research"]
            .into_iter()
            .find(|r| packet["agent_id"].as_str() == Some(*r))
            .unwrap();
        held.insert(role, req);
    }
    tool_reply(
        held.remove("budget").unwrap(),
        "invite-audit",
        json!({
            "action":"invite","to":"audit","topic":"Compute margin","text":"What is the contribution of 10 teams at 90 each?"
        }),
    );
    let waiting_budget = request(&mut rx).await;
    let state = runtime.teams.get(&team.id).unwrap();
    let tunnel = &state.tunnels[0];
    let invite = &tunnel.messages[0];
    assert_eq!(invite.recipient_status_at_send.as_deref(), Some("pending"));
    assert!(invite.started_at.is_none());
    assert_eq!(
        state
            .agents
            .iter()
            .filter(|a| a.status == "running")
            .count(),
        3
    );
    held.remove("growth")
        .unwrap()
        .reply
        .send("Channel experiment ready".into())
        .unwrap();
    let peer = request(&mut rx).await;
    assert!(!worker_packet(&peer)["invitations"]
        .as_array()
        .unwrap()
        .is_empty());
    let active = runtime.teams.get(&team.id).unwrap();
    assert_eq!(
        active
            .agents
            .iter()
            .filter(|a| a.status == "running")
            .count(),
        3
    );
    assert_eq!(
        active.tunnels[0].messages[0].started_as.as_deref(),
        Some("co_work")
    );
    tool_reply(
        peer,
        "accept",
        json!({"action":"accept_work","tunnel_id":tunnel.id,"reply_to":invite.id}),
    );
    tool_reply(
        request(&mut rx).await,
        "result",
        json!({"action":"complete_work","tunnel_id":tunnel.id,"reply_to":invite.id,"text":"10 × 90 = 900."}),
    );
    request(&mut rx)
        .await
        .reply
        .send("Contribution verified.".into())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while runtime.teams.get(&team.id).unwrap().agents[3].status != "pending" {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let pending = runtime.teams.get(&team.id).unwrap();
    assert_eq!(pending.agents[3].output, "");
    assert!(pending.agents[3].error.is_none());
    let first_task = pending.agents[3].task_id.clone();
    assert!(rx.try_recv().is_err());
    waiting_budget
        .reply
        .send("Budget assignment now finished.".into())
        .unwrap();
    let audit = request(&mut rx).await;
    assert_eq!(worker_packet(&audit)["agent_id"], "audit");
    audit
        .reply
        .send("Independent audit of the completed budget.".into())
        .unwrap();
    held.remove("research")
        .unwrap()
        .reply
        .send("Sources ready.".into())
        .unwrap();
    let editor = request(&mut rx).await;
    assert!(editor.body["messages"]
        .to_string()
        .contains("Independent audit of the completed budget."));
    editor.reply.send("Final verified report.".into()).unwrap();
    let end = settled(&runtime, &team.id).await;
    assert_eq!(end.status, "completed");
    assert_eq!(end.tunnel_turns["audit"], 1);
    assert_ne!(end.agents[3].task_id, first_task);
    assert_eq!(end.agents[3].session_id, team.agents[3].session_id);
    assert_eq!(
        end.events
            .iter()
            .filter(|e| e.kind == "cowork_turn_started")
            .count(),
        1
    );
    assert_eq!(
        end.events
            .iter()
            .filter(|e| e.kind == "agent_started" && e.agent_id.as_deref() == Some("audit"))
            .count(),
        2
    );
    assert!(
        !crate::synthesis::deliverable(&runtime, &end)
            .unwrap()
            .unwrap()
            .stale
    );
    server.abort();
}

#[tokio::test]
async fn worker_missing_an_assigned_document_gets_one_same_session_correction() {
    let (fixture, mut rx, server) = fixture().await;
    let runtime = fixture.runtime.clone();
    let mut researcher = worker("researcher", &[]);
    researcher.delivery = Some(crate::synthesis::DeliveryKind::Supporting);
    researcher.files = vec!["research.md".into()];
    let team = runtime
        .teams
        .create(
            &runtime,
            TeamSpec {
                name: "missing assigned report".into(),
                goal: "Write a sourced research report".into(),
                agents: vec![researcher],
                files: vec!["research.md".into()],
            },
        )
        .unwrap();
    runtime.teams.start(runtime.clone(), &team.id).unwrap();
    request(&mut rx)
        .await
        .reply
        .send("Which report would you like?".into())
        .unwrap();
    let correction = request(&mut rx).await;
    let last = correction.body["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap();
    let reminder: Value = serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        reminder["worker_state"]["write_files"],
        json!(["research.md"])
    );
    correction
        .reply
        .send("No document delivered".into())
        .unwrap();
    let end = settled(&runtime, &team.id).await;
    assert_eq!(end.status, "failed");
    assert!(end.agents[0]
        .error
        .as_deref()
        .unwrap()
        .contains("research.md"));
    assert!(
        rx.try_recv().is_err(),
        "Do not repeat an unsuccessful recovery"
    );
    server.abort();
}

/// Ground comparison expectations in what the receiving worker actually read.
struct ProjectRead {
    session_id: String,
    turn_id: String,
    at: chrono::DateTime<chrono::Utc>,
    payload: Value,
}

impl ProjectRead {
    fn received(rt: &Runtime, team: &Team, agent: &str, call: &str) -> Self {
        use crate::SessionEvent::{ToolResult, TurnStart};

        let session_id = &team
            .agents
            .iter()
            .find(|a| a.id == agent)
            .unwrap()
            .session_id;
        let session = rt.sessions.get_or_load(session_id).unwrap();
        let mut turn = None;
        for event in &session.read().events {
            match event {
                TurnStart { id, .. } => turn = Some(id),
                ToolResult {
                    call_id,
                    name,
                    ok: true,
                    content,
                    at,
                    ..
                } if call_id == call && name == crate::project_results::NAME => {
                    let payload: Value = serde_json::from_str(content).unwrap();
                    assert_eq!(payload["action"], "read");
                    return Self {
                        session_id: session_id.clone(),
                        turn_id: turn.unwrap().clone(),
                        at: *at,
                        payload,
                    };
                }
                _ => {}
            }
        }
        panic!("missing project_results receipt for {agent}/{call}");
    }

    fn result_id(&self) -> &str {
        self.payload["result"]["result_id"].as_str().unwrap()
    }

    fn compare(&self, rt: &Runtime, status: &str) -> Value {
        let comparison =
            crate::project_results::compare(rt, &self.session_id, &self.turn_id, self.result_id())
                .unwrap();
        assert_eq!(comparison["status"], status, "{comparison}");
        assert_eq!(comparison["session_id"], self.session_id);
        assert_eq!(comparison["turn_id"], self.turn_id);
        assert_eq!(comparison["result_id"], self.result_id());
        assert_eq!(comparison["before"], self.payload);
        if status != "changed" {
            assert_eq!(comparison.get("current"), Some(&Value::Null));
            assert_eq!(comparison.get("reread"), Some(&Value::Null));
        }
        comparison
    }
}

mod memory_delivery_refresh {
    use super::*;
    use crate::project_memory::{Actor, Entry, SEARCH};
    use crate::synthesis::impact::{queue, review_inbox};
    use crate::synthesis::{impact::memory_impact, DeliveryKind};

    const TITLE: &str = "计费口径";
    const ORIGINAL: &str = "内部规则甲按签收日结算";
    const EDIT: &str = "内部规则乙按出库日结算";
    const LATEST: &str = "内部规则丙按送达日结算";

    fn setup(rt: &Runtime) -> Entry {
        // The loopback server receives only worker requests, never a reviewer turn.
        rt.update_settings(crate::SettingsPatch {
            memory_generate: Some(false),
            ..Default::default()
        })
        .unwrap();
        rt.project_memory.save(TITLE, ORIGINAL, None).unwrap()
    }

    fn edit(rt: &Runtime, previous: &Entry, content: &str) -> Entry {
        rt.project_memory
            .save(
                TITLE,
                content,
                Some((&previous.id, &previous.updated_at.to_rfc3339())),
            )
            .unwrap()
    }

    fn role(id: &str, parents: &[&str], kind: DeliveryKind) -> TeamAgent {
        let mut a = worker(id, parents);
        a.delivery = Some(kind);
        a
    }

    fn start(rt: &Arc<Runtime>, agents: Vec<TeamAgent>) -> String {
        let team = rt
            .teams
            .create(
                rt,
                TeamSpec {
                    name: "April freight".into(),
                    goal: "Review Aurora quarterly shipments.".into(),
                    agents,
                    files: vec![],
                },
            )
            .unwrap();
        rt.teams.start(rt.clone(), &team.id).unwrap();
        team.id
    }

    async fn published(rt: &Arc<Runtime>, rx: &mut mpsc::Receiver<Request>) -> Team {
        let id = start(
            rt,
            vec![
                role("a", &[], DeliveryKind::Supporting),
                role("b", &["a"], DeliveryKind::Final),
                role("d", &[], DeliveryKind::Independent),
            ],
        );
        let mut expected = HashSet::from(["a", "b", "d"]);
        while !expected.is_empty() {
            let req = request(rx).await;
            let packet = worker_packet(&req);
            let worker = packet["agent_id"].as_str().unwrap();
            assert!(expected.remove(worker));
            assert!(req.body["messages"].to_string().contains(ORIGINAL));
            let answer = match worker {
                "a" => "运费已复核。【记忆：计费口径】",
                "b" => "本季运费核算已完成。",
                "d" => "仓库地址未变。",
                _ => unreachable!(),
            };
            req.reply.send(answer.into()).unwrap();
        }
        let done = settled(rt, &id).await;
        assert_eq!(done.status, "completed", "{:?}", done.events);
        done
    }

    fn result_response(req: &Request, call: &str) -> Value {
        let message = req.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["tool_call_id"] == call)
            .unwrap();
        serde_json::from_str(message["content"].as_str().unwrap()).unwrap()
    }

    async fn published_result_chain(
        rt: &Arc<Runtime>,
        rx: &mut mpsc::Receiver<Request>,
    ) -> (Entry, Team, [Team; 2]) {
        const TOOL: &str = crate::project_results::NAME;
        let note = setup(rt);
        let passive = rt
            .project_memory
            .save("备用仓库", "备选东仓", None)
            .unwrap();
        // Only the origin's supporting analyst cites the note. Its publisher
        // and its independent worker both see it as a plain prompt entry.
        let origin = published(rt, rx).await;
        for index in 0..14 {
            rt.project_memory
                .save(
                    &format!("Aurora quarterly shipments analyst role {index}"),
                    "Archive record",
                    None,
                )
                .unwrap();
        }
        let mut upstream = origin.id.clone();
        let mut consumers = vec![];
        for (author, reader, summary) in [
            ("b", "analyst", "本季运费核算已完成。"),
            ("editor", "reviewer", "Quarterly report published."),
        ] {
            let roles = if reader == "analyst" {
                vec![
                    role(reader, &[], DeliveryKind::Supporting),
                    role("editor", &[reader], DeliveryKind::Final),
                ]
            } else {
                vec![role(reader, &[], DeliveryKind::Independent)]
            };
            let id = start(rt, roles);
            let first = request(rx).await;
            assert_eq!(worker_packet(&first)["agent_id"], reader);
            assert!(!first.body["messages"].to_string().contains(ORIGINAL));
            worker_tool_reply(
                first,
                "find",
                TOOL,
                json!({"action":"search","query":"Aurora"}),
            );
            let next = request(rx).await;
            let found = result_response(&next, "find");
            let source = found["results"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["team_id"] == upstream && s["agent_id"] == author)
                .expect("expected the exact upstream publication");
            assert!(rt.project_memory.active_turns(&note.id).is_empty());
            worker_tool_reply(
                next,
                "load",
                TOOL,
                json!({"action":"read","result_id":source["result_id"]}),
            );
            let last = request(rx).await;
            let read = result_response(&last, "load");
            assert_eq!(read["text"], summary);
            assert_eq!(read["result"], *source);
            let messages = last.body["messages"].to_string();
            for private in [note.id.as_str(), ORIGINAL, "via_results"] {
                assert!(!messages.contains(private));
            }
            let live = rt.project_memory.active_turns(&note.id);
            assert_eq!(live.len(), 1);
            assert!(rt.project_memory.active_turns(&passive.id).is_empty());
            let reference = &live[0].references[0];
            assert_eq!(reference.updated_at, note.updated_at);
            assert!(!reference.cited && !reference.searched && !reference.provided);
            assert_eq!(reference.via_results.len(), 1);
            let via = &reference.via_results[0];
            assert_eq!(via.team_id, upstream);
            assert_eq!(via.agent_id, author);
            assert_eq!(via.session_id, source["session_id"]);
            assert_eq!(via.turn_id, source["turn_id"]);
            assert_eq!(via.result_id, source["result_id"]);
            assert_eq!(
                via.relation,
                if reader == "analyst" {
                    "cited"
                } else {
                    "result"
                }
            );
            last.reply
                .send("I checked the published quarterly figures.".into())
                .unwrap();
            if reader == "analyst" {
                let editor = request(rx).await;
                assert_eq!(worker_packet(&editor)["agent_id"], "editor");
                editor
                    .reply
                    .send("Quarterly report published.".into())
                    .unwrap();
            }
            let team = settled(rt, &id).await;
            assert_eq!(team.status, "completed", "{:?}", team.events);
            let history = rt
                .project_memory
                .impact(&note.id, &rt.sessions, &rt.workspace_outer)
                .unwrap();
            let rows = history
                .rows
                .iter()
                .filter(|r| r.source.id == id)
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 1);
            let row = rows[0];
            assert_eq!(row.source.session_id, live[0].session_id);
            assert_eq!(row.turn_id, live[0].turn_id);
            assert_eq!(row.version, 1);
            assert!(!row.cited && !row.searched && !row.provided && !row.active);
            assert_eq!(json!(row.via_results), json!(reference.via_results));
            upstream = id;
            consumers.push(team);
        }
        (note, origin, consumers.try_into().unwrap())
    }

    #[tokio::test]
    async fn project_result_reads_trace_a_cited_ancestor_across_teams_and_restore_on_rollback() {
        use crate::synthesis::impact::estimate::{run, Revision, Target};
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let (note, _, consumers) = published_result_chain(rt, &mut rx).await;
        let changed = edit(rt, &note, EDIT);
        let report = memory_impact(rt, &note.id).unwrap();
        assert_eq!(report.teams.len(), 3);
        let inbox = review_inbox(rt).unwrap();
        let mut revisions = vec![];
        for team in &consumers {
            let affected = report.teams.iter().find(|t| t.team_id == team.id).unwrap();
            assert_eq!(affected.lanes.len(), team.agents.len());
            for lane in &affected.lanes {
                assert_eq!(lane.status, "affected");
                assert_eq!(
                    lane.relation,
                    if lane.agent_id == "editor" {
                        "downstream"
                    } else {
                        "result"
                    }
                );
            }
            let preview = inbox.teams.iter().find(|t| t.team_id == team.id).unwrap();
            assert_eq!(preview.plan.len(), team.agents.len());
            revisions.push(Revision {
                team_id: team.id.clone(),
                revision: preview.revision.clone(),
            });
            let publisher = team.agents.last().unwrap();
            assert!(crate::synthesis::reusable_result(rt, team, publisher)
                .unwrap()
                .is_none());
        }
        let quote = run(rt.clone(), Target::Inbox { revisions }, false)
            .await
            .unwrap();
        assert_eq!(quote.totals.roles, 3);
        assert!(quote.teams.iter().all(|t| t.memories.len() == 1
            && t.memories[0].id == note.id
            && t.memories[0].updated_at == changed.updated_at));
        rt.project_memory
            .rollback(
                &note.id,
                1,
                &changed.updated_at.to_rfc3339(),
                Actor::user("panel"),
            )
            .unwrap();
        assert!(memory_impact(rt, &note.id).unwrap().teams.is_empty());
        for team in &consumers {
            assert!(
                crate::synthesis::reusable_result(rt, team, team.agents.last().unwrap())
                    .unwrap()
                    .is_some()
            );
        }
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn a_citation_refreshes_the_dependency_chain_with_the_exact_current_note() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let note = setup(rt);
        let team = published(rt, &mut rx).await;
        let id = &team.id;
        let changed = edit(rt, &note, EDIT);
        let first = rt.teams.delivery_impact(rt, id).unwrap();
        assert_eq!(first.waves, vec![vec!["a"], vec!["b"]]);
        let citing = first.lanes.iter().find(|a| a.agent_id == "a").unwrap();
        assert!(citing.reasons.iter().any(|r| r.kind == "memory_updated"
            && r.memory_id.as_deref() == Some(note.id.as_str())
            && r.relation.as_deref() == Some("cited")
            && r.version == Some(1)
            && r.current_version == Some(2)));
        let independent = first.lanes.iter().find(|a| a.agent_id == "d").unwrap();
        assert_eq!(independent.status, "current");
        assert!(independent
            .reasons
            .iter()
            .any(|r| r.kind == "memory_provided" && r.relation.as_deref() == Some("provided")));
        let report = memory_impact(rt, &note.id).unwrap();
        let affected = report.teams.iter().find(|t| t.team_id == *id).unwrap();
        for (worker, relation, status) in [
            ("a", "cited", "affected"),
            ("b", "downstream", "affected"),
            ("d", "provided", "review"),
        ] {
            let lane = affected
                .lanes
                .iter()
                .find(|a| a.agent_id == worker)
                .unwrap();
            assert_eq!(lane.relation, relation);
            assert_eq!(lane.status, status);
        }
        let latest = edit(rt, &changed, LATEST);
        let updated = rt.teams.delivery_impact(rt, id).unwrap();
        assert_ne!(updated.revision, first.revision);
        assert!(rt
            .teams
            .refresh_affected(rt.clone(), id, &first.revision)
            .is_err());
        assert_eq!(json!(rt.teams.read(id).unwrap()), json!(team));
        assert!(rx.try_recv().is_err());

        // Push this note outside the normal top twelve and check the actual
        // outgoing request, not just the dependency preflight.
        for index in 0..14 {
            rt.project_memory
                .save(
                    &format!("Aurora quarterly shipments analyst role {index}"),
                    "Archive record",
                    None,
                )
                .unwrap();
        }
        assert!(!rt.project_context(&team.goal).to_string().contains(LATEST));
        let preview = rt.teams.delivery_impact(rt, id).unwrap();
        assert_eq!(preview.waves, vec![vec!["a"], vec!["b"]]);
        rt.teams
            .refresh_affected(rt.clone(), id, &preview.revision)
            .unwrap();
        let a = request(&mut rx).await;
        assert_eq!(worker_packet(&a)["agent_id"], "a");
        let messages = a.body["messages"].to_string();
        assert!(messages.contains(&latest.content));
        assert!(!messages.contains(ORIGINAL) && !messages.contains(EDIT));
        a.reply
            .send("运费已重新核算。【记忆：计费口径】".into())
            .unwrap();
        let b = request(&mut rx).await;
        let packet = worker_packet(&b);
        assert_eq!(packet["agent_id"], "b");
        assert_eq!(
            packet["source_deliveries"][0]["text"],
            "运费已重新核算。【记忆：计费口径】"
        );
        b.reply.send("本季运费已更新。".into()).unwrap();
        let done = settled(rt, id).await;
        assert_eq!(done.status, "completed", "{:?}", done.events);
        let log = json!([first, report, preview, done.events]).to_string();
        for body in [ORIGINAL, EDIT, LATEST] {
            assert!(!log.contains(body));
        }
        let session = rt
            .sessions
            .durable_snapshot(&citing.session_id)
            .unwrap()
            .unwrap();
        let latest_refs = session
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                crate::SessionEvent::MemoryTrace { references, .. } => Some(references),
                _ => None,
            })
            .unwrap();
        assert!(latest_refs.iter().any(|r| r.id == note.id
            && r.updated_at == latest.updated_at
            && r.provided
            && r.cited));
        assert!(rt.teams.delivery_impact(rt, id).unwrap().waves.is_empty());
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn estimates_follow_the_note_and_all_confirmed_teams_without_dispatch() {
        use crate::synthesis::impact::estimate::{run, Revision, Target};
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let note = setup(rt);
        let archived = published(rt, &mut rx).await;
        rt.teams
            .edit_conversation(
                rt,
                &archived.id,
                crate::projects::ConversationEdit::Archive(true),
            )
            .unwrap();
        let current = published(rt, &mut rx).await;
        let other = published(rt, &mut rx).await;
        let edited = edit(rt, &note, EDIT);
        let target = |revisions| Target::Memory {
            id: note.id.clone(),
            latest_updated_at: Some(
                edited
                    .updated_at
                    .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
            ),
            revisions,
        };
        let report = run(rt.clone(), target(None), false).await.unwrap();
        assert_eq!(report.memory_id, Some(note.id.clone()));
        assert_eq!(report.teams.len(), 2);
        assert_eq!(report.skipped_teams, 1);
        assert_eq!(report.totals.roles, 4);
        assert!(!report.incomplete);
        for t in &report.teams {
            assert!(t.team_id == current.id || t.team_id == other.id);
            assert_eq!(
                t.lanes
                    .iter()
                    .map(|l| l.agent_id.as_str())
                    .collect::<Vec<_>>(),
                ["a", "b"]
            );
            assert_eq!(
                t.revision,
                rt.teams.delivery_impact(rt, &t.team_id).unwrap().revision
            );
        }
        let revisions = || {
            report
                .teams
                .iter()
                .map(|t| Revision {
                    team_id: t.team_id.clone(),
                    revision: t.revision.clone(),
                })
                .collect::<Vec<_>>()
        };
        assert!(run(rt.clone(), target(Some(revisions())), true)
            .await
            .is_ok());
        let mut changed = revisions();
        changed[0].revision.push('1');
        assert!(run(rt.clone(), target(Some(changed)), true).await.is_err());
        let mut duplicate = revisions();
        duplicate[0].team_id = duplicate[1].team_id.clone();
        assert!(run(rt.clone(), target(Some(duplicate)), true)
            .await
            .is_err());
        assert!(run(rt.clone(), target(Some(vec![])), true).await.is_err());
        edit(rt, &edited, LATEST);
        assert!(run(rt.clone(), target(None), false).await.is_err());
        let wire = json!(report).to_string();
        for private in [
            ORIGINAL,
            EDIT,
            "request_ids",
            "credentials",
            "api_key",
            "private",
        ] {
            assert!(!wire.contains(private));
        }
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    async fn queue_pair(rt: &Arc<Runtime>, rx: &mut mpsc::Receiver<Request>) -> (Entry, [Team; 2]) {
        let note = setup(rt);
        let mut teams = [published(rt, rx).await, published(rt, rx).await];
        // Both teams have the same name. Request the reverse of the scan order.
        teams.sort_by(|a, b| b.id.cmp(&a.id));
        (note, teams)
    }

    fn queue_request(
        rt: &Runtime,
        note: &Entry,
        teams: &[&Team],
        concurrency: usize,
    ) -> queue::Request {
        queue::Request {
            memory_id: note.id.clone(),
            latest_updated_at: note
                .updated_at
                .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
            revisions: teams
                .iter()
                .map(|t| crate::synthesis::impact::estimate::Revision {
                    team_id: t.id.clone(),
                    revision: rt.teams.delivery_impact(rt, &t.id).unwrap().revision,
                })
                .collect(),
            concurrency,
            budget_usd: None,
        }
    }

    fn assert_queue(q: &queue::Queue, status: &str, items: [(&Team, &str); 2]) {
        assert_eq!(q.status, status);
        assert_eq!(q.items.len(), items.len());
        for (item, (team, expected)) in q.items.iter().zip(items) {
            assert_eq!(item.team_id, team.id);
            assert_eq!(item.status, expected, "team {}", team.id);
        }
    }

    async fn queue_done(rt: &Runtime, id: &str) -> queue::Queue {
        tokio::time::timeout(std::time::Duration::from_secs(10), queue::wait(rt, id))
            .await
            .expect("queue did not settle")
            .unwrap()
    }

    const REVISED: &str = "重新核算了运费。【记忆：计费口径】";

    async fn queue_worker(rx: &mut mpsc::Receiver<Request>, expected: &str) -> Request {
        let req = request(rx).await;
        let packet = worker_packet(&req);
        assert_eq!(packet["agent_id"], expected);
        if expected == "a" {
            assert!(req.body["messages"].to_string().contains(EDIT));
        } else {
            assert_eq!(packet["source_deliveries"][0]["text"], REVISED);
        }
        req
    }

    async fn queue_chain(rx: &mut mpsc::Receiver<Request>, final_reply: &str) {
        let source = queue_worker(rx, "a").await;
        source.reply.send(REVISED.into()).unwrap();
        let writer = queue_worker(rx, "b").await;
        writer.reply.send(final_reply.into()).unwrap();
    }

    fn resume_request(plan: &queue::ResumePlan, team: &Team) -> queue::ResumeRequest {
        let item = plan.items.iter().find(|i| i.team_id == team.id).unwrap();
        queue::ResumeRequest {
            id: plan.id.clone(),
            revisions: vec![crate::synthesis::impact::estimate::Revision {
                team_id: item.team_id.clone(),
                revision: item.revision.clone().unwrap(),
            }],
            concurrency: 1,
            budget_usd: None,
        }
    }

    #[tokio::test]
    async fn queue_dispatches_only_selected_teams_concurrently_and_excludes_a_second_queue() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let (note, [a, b]) = queue_pair(rt, &mut rx).await;
        let other = published(rt, &mut rx).await;
        let edited = edit(rt, &note, EDIT);
        let selected = queue_request(rt, &edited, &[&a, &b], 2);
        let separate = queue_request(rt, &edited, &[&other], 1);
        let q = queue::start(rt.clone(), selected).await.unwrap();
        // Hold both first-wave responses. A serial executor cannot reach this point.
        let first = queue_worker(&mut rx, "a").await;
        let second = queue_worker(&mut rx, "a").await;
        assert!(queue::start(rt.clone(), separate).await.is_err());
        let active = queue::status(rt).unwrap().unwrap();
        assert_eq!(active.id, q.id);
        assert_queue(&active, "running", [(&a, "running"), (&b, "running")]);
        for team in [&a, &b] {
            assert_eq!(rt.teams.read(&team.id).unwrap().status, "running");
        }
        for req in [first, second] {
            req.reply.send(REVISED.into()).unwrap();
        }
        for _ in 0..2 {
            let req = queue_worker(&mut rx, "b").await;
            req.reply.send("本季运费已更新。".into()).unwrap();
        }
        let done = queue_done(rt, &q.id).await;
        assert_queue(&done, "completed", [(&a, "completed"), (&b, "completed")]);
        for team in [&a, &b] {
            assert!(rt
                .teams
                .delivery_impact(rt, &team.id)
                .unwrap()
                .waves
                .is_empty());
        }
        assert_eq!(json!(other), json!(rt.teams.read(&other.id).unwrap()));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn queue_stop_finishes_the_active_chain_then_resumes_only_the_pending_team() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let (note, [first, next]) = queue_pair(rt, &mut rx).await;
        let edited = edit(rt, &note, EDIT);
        let req = queue_request(rt, &edited, &[&first, &next], 1);
        let q = queue::start(rt.clone(), req).await.unwrap();
        let held = queue_worker(&mut rx, "a").await;
        let active = queue::status(rt).unwrap().unwrap();
        assert_queue(
            &active,
            "running",
            [(&first, "running"), (&next, "pending")],
        );
        let stopping = queue::stop(rt, &q.id).unwrap();
        assert_queue(
            &stopping,
            "stopping",
            [(&first, "running"), (&next, "cancelled")],
        );
        held.reply.send(REVISED.into()).unwrap();
        let final_req = queue_worker(&mut rx, "b").await;
        final_req.reply.send("本季运费已更新。".into()).unwrap();
        let done = queue_done(rt, &q.id).await;
        assert_queue(
            &done,
            "stopped",
            [(&first, "completed"), (&next, "cancelled")],
        );
        assert!(rt
            .teams
            .delivery_impact(rt, &first.id)
            .unwrap()
            .waves
            .is_empty());
        assert_eq!(json!(next), json!(rt.teams.read(&next.id).unwrap()));
        assert!(rx.try_recv().is_err());

        let completed = rt.teams.read(&first.id).unwrap();
        let plan = queue::preview_resume(rt.clone(), done.id.clone())
            .await
            .unwrap();
        assert_eq!(plan.id, done.id);
        let pending = plan.items.iter().find(|i| i.team_id == next.id).unwrap();
        assert_eq!(pending.mode, "pending");
        let mut remaining = pending.remaining.clone();
        remaining.sort();
        assert_eq!(remaining, ["a", "b"]);
        let resumed = queue::resume(rt.clone(), resume_request(&plan, &next))
            .await
            .unwrap();
        assert_ne!(resumed.id, done.id);
        assert_eq!(resumed.resumed_from.as_deref(), Some(done.id.as_str()));
        queue_chain(&mut rx, "第二组运费已更新。").await;
        let finished = queue_done(rt, &resumed.id).await;
        assert_queue(
            &finished,
            "completed",
            [(&first, "completed"), (&next, "completed")],
        );
        assert!(!finished.items[0].selected && finished.items[1].selected);
        assert_eq!(json!(completed), json!(rt.teams.read(&first.id).unwrap()));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn queue_resume_retries_only_the_failed_writer_with_the_original_source_delivery() {
        use crate::synthesis::{current_worker_delivery, deliverable};
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let (note, [first, next]) = queue_pair(rt, &mut rx).await;
        let edited = edit(rt, &note, EDIT);
        let req = queue_request(rt, &edited, &[&first, &next], 1);
        let q = queue::start(rt.clone(), req).await.unwrap();
        queue_chain(&mut rx, "第一组运费已更新。").await;
        // The loopback model returns malformed JSON for only the second writer.
        queue_chain(&mut rx, "LOCAL_TOOL_FIXTURE:{invalid").await;
        let partial = queue_done(rt, &q.id).await;
        assert_queue(
            &partial,
            "partial",
            [(&first, "completed"), (&next, "failed")],
        );
        let completed = rt.teams.read(&first.id).unwrap();
        let published = deliverable(rt, &completed).unwrap().unwrap();
        let failed = rt.teams.read(&next.id).unwrap();
        let source = failed.agents.iter().find(|a| a.id == "a").unwrap();
        let original = current_worker_delivery(rt, &failed, source)
            .unwrap()
            .unwrap();
        assert_eq!(original.text, REVISED);
        let writer = failed.agents.iter().find(|a| a.id == "b").unwrap();
        assert_eq!(writer.status, "failed");

        let plan = queue::preview_resume(rt.clone(), partial.id.clone())
            .await
            .unwrap();
        let kept = plan.items.iter().find(|i| i.team_id == first.id).unwrap();
        assert_eq!(kept.mode, "completed");
        assert!(kept.revision.is_none());
        let retry = plan.items.iter().find(|i| i.team_id == next.id).unwrap();
        assert_eq!(retry.mode, "retry");
        assert_eq!(retry.remaining, ["b"]);
        assert!(retry.retained.iter().any(|name| name == "a"));
        assert!(rx.try_recv().is_err());
        let resumed = queue::resume(rt.clone(), resume_request(&plan, &next))
            .await
            .unwrap();
        assert_ne!(resumed.id, partial.id);
        assert_eq!(resumed.resumed_from.as_deref(), Some(partial.id.as_str()));
        let only = queue_worker(&mut rx, "b").await;
        only.reply.send("第二组运费复核完成。".into()).unwrap();
        let finished = queue_done(rt, &resumed.id).await;
        assert_queue(
            &finished,
            "completed",
            [(&first, "completed"), (&next, "completed")],
        );
        assert!(!finished.items[0].selected && finished.items[1].selected);
        assert!(rx.try_recv().is_err());

        let untouched = rt.teams.read(&first.id).unwrap();
        assert_eq!(json!(untouched), json!(completed));
        assert_eq!(
            json!(deliverable(rt, &untouched).unwrap().unwrap()),
            json!(published)
        );
        let retried = rt.teams.read(&next.id).unwrap();
        let retained = retried.agents.iter().find(|a| a.id == "a").unwrap();
        assert_eq!(
            current_worker_delivery(rt, &retried, retained)
                .unwrap()
                .unwrap(),
            original
        );
        let updated = retried.agents.iter().find(|a| a.id == "b").unwrap();
        assert_eq!(updated.session_id, writer.session_id);
        assert_ne!(updated.run_id, writer.run_id);
        let delivery = deliverable(rt, &retried).unwrap().unwrap();
        assert!(!delivery.stale);
        assert_eq!(delivery.text, "第二组运费复核完成。");
        assert!(delivery.sources.contains(&original));
        server.abort();
    }

    #[tokio::test]
    async fn queue_resume_rechecks_failed_model_and_only_recovers_an_unowned_controller() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let note = setup(rt);
        let team = published(rt, &mut rx).await;
        let updated = edit(rt, &note, EDIT);
        let q = queue::start(rt.clone(), queue_request(rt, &updated, &[&team], 1))
            .await
            .unwrap();
        let req = queue_worker(&mut rx, "a").await;
        req.reply
            .send("LOCAL_TOOL_FIXTURE:{invalid".into())
            .unwrap();
        let partial = queue_done(rt, &q.id).await;
        assert_eq!(partial.status, "partial");
        let initial = queue::preview_resume(rt.clone(), q.id.clone())
            .await
            .unwrap();
        assert_eq!(initial.items[0].mode, "retry");
        assert_eq!(initial.items[0].remaining, ["a", "b"]);
        let mut config = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
        let mut replacement = config.profile("native").unwrap();
        replacement.id = "alternate".into();
        replacement.model = "new-local-profile".into();
        config.profiles.push(replacement);
        crate::save_kei_config(&rt.outer_home, &config).unwrap();
        rt.teams.set_model(rt, &team.id, "a", "alternate").unwrap();
        assert!(queue::resume(rt.clone(), resume_request(&initial, &team))
            .await
            .is_err());
        assert!(rx.try_recv().is_err());

        // Recreate an interrupted controller: no terminal write, with the
        // previous attempt's task IDs. A real lease always takes precedence.
        let lease = rt.teams.run_lock(&team.id).unwrap();
        let before = rt
            .teams
            .mutate(&team.id, |t| {
                t.status = "running".into();
                t.agents.iter_mut().find(|a| a.id == "a").unwrap().status = "running".into();
                t.agents.iter_mut().find(|a| a.id == "b").unwrap().status = "pending".into();
                Ok(())
            })
            .unwrap();
        let active = queue::preview_resume(rt.clone(), q.id.clone())
            .await
            .unwrap();
        assert_eq!(active.items[0].mode, "blocked");
        assert!(active.items[0].revision.is_none());
        drop(lease);
        let retry = queue::preview_resume(rt.clone(), q.id).await.unwrap();
        assert_eq!(retry.items[0].mode, "retry");
        assert_eq!(json!(rt.teams.read(&team.id).unwrap()), json!(&before));
        let lane = retry.items[0]
            .models
            .iter()
            .find(|m| m.name == "a")
            .unwrap();
        assert_eq!(lane.model.as_deref(), Some("new-local-profile"));
        assert_eq!(
            lane.previous_model.as_deref(),
            Some("local-subagent-fixture")
        );
        let mut capped = resume_request(&retry, &team);
        capped.budget_usd = Some(100.);
        assert!(queue::resume(rt.clone(), capped).await.is_err());
        assert!(rx.try_recv().is_err());
        let resumed = queue::resume(rt.clone(), resume_request(&retry, &team))
            .await
            .unwrap();
        let first = queue_worker(&mut rx, "a").await;
        assert_eq!(first.body["model"], "new-local-profile");
        first.reply.send(REVISED.into()).unwrap();
        let last = queue_worker(&mut rx, "b").await;
        last.reply.send("已按最新规则更新".into()).unwrap();
        assert_eq!(queue_done(rt, &resumed.id).await.status, "completed");
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn queue_resume_rejects_replaced_plans_and_memory_edits_after_preview() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let (note, [first, next]) = queue_pair(rt, &mut rx).await;
        let edited = edit(rt, &note, EDIT);
        // A separate queue replaces the first plan without changing its team.
        let mut plans = Vec::new();
        for team in [&first, &next] {
            let req = queue_request(rt, &edited, &[team], 1);
            let q = queue::start(rt.clone(), req).await.unwrap();
            queue_chain(&mut rx, "LOCAL_TOOL_FIXTURE:{invalid").await;
            let done = queue_done(rt, &q.id).await;
            assert_eq!(done.items[0].status, "failed");
            plans.push(queue::preview_resume(rt.clone(), done.id).await.unwrap());
        }
        let before = [
            rt.teams.read(&first.id).unwrap(),
            rt.teams.read(&next.id).unwrap(),
        ];
        assert!(queue::resume(rt.clone(), resume_request(&plans[0], &first))
            .await
            .is_err());
        edit(rt, &edited, LATEST);
        assert!(queue::resume(rt.clone(), resume_request(&plans[1], &next))
            .await
            .is_err());
        assert_eq!(queue::status(rt).unwrap().unwrap().id, plans[1].id);
        for team in before {
            assert_eq!(json!(team), json!(rt.teams.read(&team.id).unwrap()));
        }
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn queue_skips_a_pending_team_after_the_memory_changes_mid_run() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let (note, [first, next]) = queue_pair(rt, &mut rx).await;
        let edited = edit(rt, &note, EDIT);
        let req = queue_request(rt, &edited, &[&first, &next], 1);
        let q = queue::start(rt.clone(), req).await.unwrap();
        let source = queue_worker(&mut rx, "a").await;
        source.reply.send(REVISED.into()).unwrap();
        let final_req = queue_worker(&mut rx, "b").await;
        edit(rt, &edited, LATEST);
        final_req.reply.send("本季运费已更新。".into()).unwrap();
        let done = queue_done(rt, &q.id).await;
        assert_queue(
            &done,
            "partial",
            [(&first, "completed"), (&next, "skipped")],
        );
        assert_eq!(json!(next), json!(rt.teams.read(&next.id).unwrap()));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn queue_preflight_rejects_stale_versions_and_unpriced_budgets_before_any_dispatch() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let (note, [first, next]) = queue_pair(rt, &mut rx).await;
        let edited = edit(rt, &note, EDIT);
        let request = || queue_request(rt, &edited, &[&first, &next], 1);
        let mut outdated = request();
        outdated.latest_updated_at = note
            .updated_at
            .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
        let mut stale_team = request();
        stale_team.revisions[1].revision = stale_team.revisions[0].revision.clone();
        let mut unpriced = request();
        unpriced.budget_usd = Some(10.0);
        for invalid in [outdated, stale_team, unpriced] {
            assert!(queue::start(rt.clone(), invalid).await.is_err());
            assert!(queue::status(rt).unwrap().is_none());
            assert!(rx.try_recv().is_err());
        }
        for team in [&first, &next] {
            assert_eq!(json!(team), json!(rt.teams.read(&team.id).unwrap()));
        }
        server.abort();
    }

    mod inbox_queue {
        use super::*;
        use crate::synthesis::impact::estimate::{run, Revision, Target};

        const CALENDAR: &str = "仓库安排";
        const FREIGHT_REPLY: &str = "本月运费已核算。【记忆：计费口径】";
        const CALENDAR_REPLY: &str = "发货时间已确认。【记忆：仓库安排】";

        fn update(rt: &Runtime, previous: &Entry, body: &str) -> Entry {
            rt.project_memory
                .save(
                    &previous.title,
                    body,
                    Some((&previous.id, &previous.updated_at.to_rfc3339())),
                )
                .unwrap()
        }

        async fn publish(
            rt: &Arc<Runtime>,
            rx: &mut mpsc::Receiver<Request>,
            name: &str,
            reply: &str,
            search_calendar: bool,
        ) -> Team {
            let id = start(rt, vec![role(name, &[], DeliveryKind::Final)]);
            let mut req = request(rx).await;
            assert_eq!(worker_packet(&req)["agent_id"], name);
            if search_calendar {
                worker_tool_reply(req, "calendar", SEARCH, json!({"query": CALENDAR}));
                req = request(rx).await;
                assert!(req.body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|m| m["tool_call_id"] == "calendar"
                        && m["content"].to_string().contains(CALENDAR)));
            }
            req.reply.send(reply.into()).unwrap();
            let team = settled(rt, &id).await;
            assert_eq!(team.status, "completed", "{:?}", team.events);
            team
        }

        fn selection(rt: &Runtime, teams: &[&Team]) -> Vec<Revision> {
            let inbox = review_inbox(rt).unwrap();
            assert!(!inbox.incomplete, "{:?}", inbox.warnings);
            teams
                .iter()
                .map(|team| {
                    let row = inbox.teams.iter().find(|t| t.team_id == team.id).unwrap();
                    Revision {
                        team_id: team.id.clone(),
                        revision: row.revision.clone(),
                    }
                })
                .collect()
        }

        fn batch(revisions: Vec<Revision>, concurrency: usize) -> queue::InboxRequest {
            queue::InboxRequest {
                revisions,
                concurrency,
                budget_usd: None,
            }
        }

        async fn batch_usage(rt: &Arc<Runtime>, q: &queue::Queue) -> queue::UsageReport {
            let report = queue::usage(rt.clone(), Some(q.id.clone()), false)
                .await
                .unwrap();
            assert_eq!(report.id, q.id);
            assert_eq!(report.resumed_from, q.resumed_from);
            assert_eq!(report.status, q.status);
            assert!(
                !report.with_billing && !report.incomplete,
                "{}",
                json!(report)
            );
            let selected: Vec<_> = q.items.iter().filter(|item| item.selected).collect();
            assert_eq!(report.teams.len(), selected.len());
            for item in selected {
                let row = report
                    .teams
                    .iter()
                    .find(|t| t.team_id == item.team_id)
                    .unwrap();
                assert_eq!(row.status, item.status);
                assert_eq!(row.totals.verified_roles, row.totals.roles);
            }
            let wire = json!(report).to_string();
            for private in [
                ORIGINAL,
                EDIT,
                REVISED,
                "loopback-only-credential",
                "turn_id",
                "session_id",
                "request_id",
            ] {
                assert!(!wire.contains(private));
            }
            report
        }

        fn keys(notes: &[&Entry]) -> Vec<queue::NoteVersion> {
            let mut keys: Vec<_> = notes
                .iter()
                .map(|n| queue::NoteVersion {
                    id: n.id.clone(),
                    updated_at: n.updated_at,
                })
                .collect();
            keys.sort_by(|a, b| a.id.cmp(&b.id));
            keys
        }

        fn check_context(req: &Request, notes: &[&Entry]) {
            // Check the actual current-turn envelope. A title appearing in
            // another message or an incidental recall is not a bound input.
            let context: Value = req.body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .filter_map(|m| m["content"].as_str())
                .find_map(|text| text.split_once("## project_memory\n")?.1.lines().next())
                .map(|line| serde_json::from_str(line).unwrap())
                .expect("the worker received project memory");
            let mut bound: Vec<queue::NoteVersion> =
                serde_json::from_value(context["recheck_versions"].clone()).unwrap();
            bound.sort_by(|a, b| a.id.cmp(&b.id));
            assert_eq!(bound, keys(notes));
            for note in notes {
                assert!(context["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["id"] == note.id
                        && item["updated_at"] == json!(note.updated_at)
                        && item["content"] == note.content));
            }
        }

        #[tokio::test]
        async fn reverse_selected_result_chain_waits_for_each_new_publication() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let (note, a, [b, c]) = published_result_chain(rt, &mut rx).await;
            let previous = [
                ProjectRead::received(rt, &b, "analyst", "load"),
                ProjectRead::received(rt, &c, "reviewer", "load"),
            ];
            for read in &previous {
                read.compare(rt, "same");
            }
            let current = edit(rt, &note, EDIT);
            for read in &previous {
                read.compare(rt, "unavailable");
            }
            // Three slots and no common files. Only the read receipts require A → B → C.
            let revisions = selection(rt, &[&c, &b, &a]);
            let q = queue::start_inbox(rt.clone(), batch(revisions, 3))
                .await
                .unwrap();
            let teams = [&a, &b, &c];
            let check_order = |expected: [&str; 3]| {
                let saved = queue::status(rt).unwrap().unwrap();
                assert_eq!(saved.id, q.id);
                assert_eq!(saved.items.len(), 3);
                for (index, team) in teams.iter().enumerate() {
                    let item = saved.items.iter().find(|i| i.team_id == team.id).unwrap();
                    assert_eq!(item.status, expected[index], "{:?}", saved.items);
                    if index == 0 {
                        assert!(item.after_teams.is_empty());
                    } else {
                        assert!(item.after_teams.contains(&teams[index - 1].id));
                    }
                }
            };
            let author = queue_worker(&mut rx, "a").await;
            check_order(["running", "pending", "pending"]);
            check_context(&author, &[&current]);
            author.reply.send(REVISED.into()).unwrap();
            let publisher = queue_worker(&mut rx, "b").await;
            check_order(["running", "pending", "pending"]);
            publisher.reply.send("Revised April audit.".into()).unwrap();

            for (old, (reader, source, author, revised, expected)) in previous.iter().zip([
                (
                    "analyst",
                    &a,
                    "b",
                    "Revised April audit.",
                    ["completed", "running", "pending"],
                ),
                (
                    "reviewer",
                    &b,
                    "editor",
                    "Revised quarterly report.",
                    ["completed", "completed", "running"],
                ),
            ]) {
                let req = request(&mut rx).await;
                check_order(expected);
                let packet = worker_packet(&req);
                assert_eq!(packet["agent_id"], reader);
                assert!(packet["dependency_refresh"]
                    .as_str()
                    .unwrap()
                    .contains("project_results"));
                check_context(&req, &[&current]);
                // Search again in the original reader's session. The new upstream
                // publication must already be reusable when the reader starts.
                let session = &source
                    .agents
                    .iter()
                    .find(|a| a.id == author)
                    .unwrap()
                    .session_id;
                let lookup = json!({"action":"search","publisher":{
                    "team_id":source.id, "agent_id":author, "session_id":session
                }});
                assert!(packet["dependency_refresh"]
                    .as_str()
                    .unwrap()
                    .contains(&lookup.to_string()));
                worker_tool_reply(req, "find-new", crate::project_results::NAME, lookup);
                let next = request(&mut rx).await;
                let found = result_response(&next, "find-new");
                assert_eq!(found["matches"], 1);
                let pick = found["results"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["team_id"] == source.id && s["agent_id"] == author)
                    .expect("the new upstream publication should already be available");
                // Searching for a replacement does not count as reading it.
                let changed = old.compare(rt, "changed");
                assert_eq!(changed["current"]["result"], *pick);
                assert_eq!(changed["current"]["text"], revised);
                assert_eq!(changed.get("reread"), Some(&Value::Null));
                worker_tool_reply(
                    next,
                    "load-new",
                    crate::project_results::NAME,
                    json!({"action":"read","result_id":pick["result_id"]}),
                );
                let response = request(&mut rx).await;
                assert_eq!(result_response(&response, "load-new"), changed["current"]);
                response
                    .reply
                    .send("Checked the updated publication.".into())
                    .unwrap();
                if reader == "analyst" {
                    let editor = request(&mut rx).await;
                    check_order(expected);
                    assert_eq!(worker_packet(&editor)["agent_id"], "editor");
                    editor
                        .reply
                        .send("Revised quarterly report.".into())
                        .unwrap();
                }
            }
            let done = queue_done(rt, &q.id).await;
            assert_eq!(done.status, "completed", "{:?}", done.items);
            check_order(["completed"; 3]);
            for (old, (team, reader)) in previous.iter().zip([(&b, "analyst"), (&c, "reviewer")]) {
                let new = ProjectRead::received(rt, team, reader, "load-new");
                assert_eq!(new.session_id, old.session_id);
                assert_ne!(new.turn_id, old.turn_id);
                assert_ne!(new.result_id(), old.result_id());
                let changed = old.compare(rt, "changed");
                assert_eq!(changed["current"], new.payload);
                assert_eq!(
                    changed["reread"],
                    json!({"turn_id":new.turn_id,"at":new.at})
                );
                new.compare(rt, "same");
                // Both locators exist, but each belongs to exactly one receiving turn.
                assert!(crate::project_results::compare(
                    rt,
                    &old.session_id,
                    &old.turn_id,
                    new.result_id()
                )
                .is_err());
                assert!(crate::project_results::compare(
                    rt,
                    &new.session_id,
                    &new.turn_id,
                    old.result_id()
                )
                .is_err());
            }
            assert!(memory_impact(rt, &note.id)
                .unwrap()
                .teams
                .iter()
                .flat_map(|team| &team.lanes)
                .all(|lane| lane.relation == "provided"));
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn resume_preview_only_waits_for_publishers_still_needing_work() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let (note, a, [b, c]) = published_result_chain(rt, &mut rx).await;
            edit(rt, &note, EDIT);
            let revisions = selection(rt, &[&c, &b, &a]);
            let q = queue::start_inbox(rt.clone(), batch(revisions, 3))
                .await
                .unwrap();
            let held = queue_worker(&mut rx, "a").await;
            queue::stop(rt, &q.id).unwrap();
            held.reply.send(REVISED.into()).unwrap();
            queue_worker(&mut rx, "b")
                .await
                .reply
                .send("Revised April audit.".into())
                .unwrap();
            let stopped = queue_done(rt, &q.id).await;
            assert_eq!(stopped.status, "stopped");
            let prior = stopped.items.iter().find(|i| i.team_id == b.id).unwrap();
            assert_eq!(prior.status, "cancelled");
            assert_eq!(prior.after_teams, [a.id.as_str()]);

            // B no longer waits for A, while C still waits for B. Exercise
            // the serialized preview so an omitted empty array cannot pass.
            let preview = queue::preview_resume(rt.clone(), q.id).await.unwrap();
            let row =
                |team: &Team| json!(preview.items.iter().find(|i| i.team_id == team.id).unwrap());
            assert_eq!(row(&a)["mode"], "completed");
            assert!(row(&a).get("after_teams").is_none());
            assert_eq!(row(&b)["mode"], "pending");
            assert_eq!(row(&b)["after_teams"], json!([]));
            assert_eq!(row(&c)["mode"], "pending");
            assert_eq!(row(&c)["after_teams"], json!([b.id]));
            let mut legacy = row(&c);
            legacy.as_object_mut().unwrap().remove("after_teams");
            let old: queue::ResumeItem = serde_json::from_value(legacy).unwrap();
            assert!(old.after_teams.is_none());
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn selected_teams_get_one_quote_and_one_dispatch_with_their_own_bound_versions() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let freight = setup(rt);
            let calendar = rt.project_memory.save(CALENDAR, "周一发货", None).unwrap();
            let passive = rt.project_memory.save("备用地址", "一号仓", None).unwrap();
            let both = publish(rt, &mut rx, "both", FREIGHT_REPLY, true).await;
            let single = publish(rt, &mut rx, "single", CALENDAR_REPLY, false).await;
            let omitted = publish(rt, &mut rx, "omitted", FREIGHT_REPLY, false).await;
            let freight = edit(rt, &freight, EDIT);
            let calendar = update(rt, &calendar, "周三发货");
            update(rt, &passive, "二号仓");
            let revisions = selection(rt, &[&both, &single]);
            let report = run(
                rt.clone(),
                Target::Inbox {
                    revisions: revisions.clone(),
                },
                false,
            )
            .await
            .unwrap();
            assert!(
                report.inbox && report.memory_id.is_none() && report.latest_updated_at.is_none()
            );
            assert_eq!(report.teams.len(), 2);
            assert_eq!(report.totals.roles, 2);
            // One worker searched then answered. The other only answered.
            assert_eq!((report.totals.calls, report.totals.attempts), (3, 3));
            for (row, (team, expected)) in report.teams.iter().zip([
                (&both, keys(&[&calendar, &freight])),
                (&single, keys(&[&calendar])),
            ]) {
                assert_eq!(row.team_id, team.id);
                assert_eq!(row.memories, expected);
                assert_eq!(row.lanes.len(), 1);
                assert_eq!(row.lanes[0].session_id, team.agents[0].session_id);
            }
            assert!(queue::status(rt).unwrap().is_none());
            assert!(rx.try_recv().is_err());

            let q = queue::start_inbox(rt.clone(), batch(revisions, 2))
                .await
                .unwrap();
            assert!(q.inbox && q.memory_id.is_empty() && q.latest_updated_at.is_empty());
            // Neither worker can finish before both requests have arrived.
            let first = request(&mut rx).await;
            let second = request(&mut rx).await;
            assert!(queue::usage(rt.clone(), Some(q.id.clone()), false)
                .await
                .is_err());
            let active = queue::status(rt).unwrap().unwrap();
            assert_queue(
                &active,
                "running",
                [(&both, "running"), (&single, "running")],
            );
            let mut seen = HashSet::new();
            for req in [first, second] {
                let name = worker_packet(&req)["agent_id"].as_str().unwrap().to_owned();
                assert!(seen.insert(name.clone()));
                match name.as_str() {
                    "both" => check_context(&req, &[&freight, &calendar]),
                    "single" => check_context(&req, &[&calendar]),
                    _ => panic!("unselected worker {name}"),
                }
                req.reply.send(format!("LOCAL_TOOL_FIXTURE:{}",json!({
                    "choices":[{"message":{"role":"assistant","content":"已核对当前规则。"},"finish_reason":"stop"}],
                    "usage":{"prompt_tokens":250,"completion_tokens":15,
                        "prompt_tokens_details":{"cached_tokens":32}}
                }))).unwrap();
            }
            let done = queue_done(rt, &q.id).await;
            assert_queue(
                &done,
                "completed",
                [(&both, "completed"), (&single, "completed")],
            );
            for (item, row) in done.items.iter().zip(&report.teams) {
                assert_eq!(item.memories, row.memories);
                assert_eq!(item.roles, 1);
            }
            let usage = batch_usage(rt, &done).await;
            assert_eq!(usage.totals.planned.calls, 3);
            assert_eq!(usage.totals.actual.calls, 2);
            assert_eq!(usage.totals.actual.attempts, 2);
            assert_eq!(usage.totals.actual.input_tokens, Some(500));
            assert_eq!(usage.totals.actual.output_tokens, Some(30));
            assert_eq!(usage.totals.actual.cache_read_tokens, Some(64));
            assert_eq!(usage.totals.started_roles, 2);
            for team in &usage.teams {
                assert_eq!(team.lanes.len(), 1);
                assert_eq!(team.lanes[0].turns, 1);
                assert_eq!(team.lanes[0].actual.calls, 1);
                assert_eq!(team.lanes[0].status, "recorded");
                assert_eq!(team.lanes[0].billing, "not_requested");
            }
            let wire = json!([report, done]).to_string();
            for private in [EDIT, "周三发货", "二号仓", "loopback-only-credential"] {
                assert!(!wire.contains(private));
            }
            assert_eq!(json!(omitted), json!(rt.teams.read(&omitted.id).unwrap()));
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn an_edit_to_one_pending_teams_note_does_not_stop_the_next_independent_team() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let freight = setup(rt);
            let first = publish(rt, &mut rx, "first", FREIGHT_REPLY, false).await;
            // The final team's receipt predates this calendar entirely, so
            // not even a provided-only reference can change its revision.
            let last = publish(rt, &mut rx, "last", FREIGHT_REPLY, false).await;
            let calendar = rt.project_memory.save(CALENDAR, "周一发货", None).unwrap();
            let middle = publish(rt, &mut rx, "middle", CALENDAR_REPLY, false).await;
            let freight = edit(rt, &freight, EDIT);
            let calendar = update(rt, &calendar, "周三发货");
            let revisions = selection(rt, &[&first, &middle, &last]);
            let q = queue::start_inbox(rt.clone(), batch(revisions.clone(), 1))
                .await
                .unwrap();
            let held = request(&mut rx).await;
            assert_eq!(worker_packet(&held)["agent_id"], "first");
            check_context(&held, &[&freight]);
            update(rt, &calendar, "周六发货");
            assert_eq!(
                rt.teams.delivery_impact(rt, &last.id).unwrap().revision,
                revisions[2].revision
            );
            held.reply.send(REVISED.into()).unwrap();
            let tail = request(&mut rx).await;
            assert_eq!(worker_packet(&tail)["agent_id"], "last");
            check_context(&tail, &[&freight]);
            tail.reply.send(REVISED.into()).unwrap();
            let done = queue_done(rt, &q.id).await;
            assert_eq!(done.status, "partial");
            assert_eq!(done.items.len(), 3);
            for (item, (team, status)) in done.items.iter().zip([
                (&first, "completed"),
                (&middle, "skipped"),
                (&last, "completed"),
            ]) {
                assert_eq!(item.team_id, team.id);
                assert_eq!(item.status, status);
            }
            assert_eq!(done.items[1].memories, keys(&[&calendar]));
            assert_eq!(json!(middle), json!(rt.teams.read(&middle.id).unwrap()));
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn invalid_selection_never_starts_even_the_first_valid_team() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let freight = setup(rt);
            let first = publish(rt, &mut rx, "first", FREIGHT_REPLY, false).await;
            let passive = publish(rt, &mut rx, "passive", "仓库已复核。", false).await;
            let calendar = rt.project_memory.save(CALENDAR, "周一发货", None).unwrap();
            let last = publish(rt, &mut rx, "last", CALENDAR_REPLY, false).await;
            edit(rt, &freight, EDIT);
            let calendar = update(rt, &calendar, "周三发货");
            let stale = selection(rt, &[&first, &last]);
            update(rt, &calendar, "周五发货");
            let current = selection(rt, &[&first, &last]);
            assert_eq!(current[0].revision, stale[0].revision);
            assert_ne!(current[1].revision, stale[1].revision);
            for revisions in [
                vec![],
                vec![current[0].clone(), current[0].clone()],
                selection(rt, &[&first, &passive]),
                stale,
            ] {
                assert!(run(
                    rt.clone(),
                    Target::Inbox {
                        revisions: revisions.clone()
                    },
                    false
                )
                .await
                .is_err());
                assert!(queue::start_inbox(rt.clone(), batch(revisions, 1))
                    .await
                    .is_err());
            }
            let mut capped = batch(current, 1);
            capped.budget_usd = Some(10.);
            assert!(queue::start_inbox(rt.clone(), capped).await.is_err());
            assert!(queue::status(rt).unwrap().is_none());
            for team in [&first, &last, &passive] {
                assert_eq!(json!(team), json!(rt.teams.read(&team.id).unwrap()));
            }
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        fn accept_deliveries(
            rt: &Runtime,
            freight: &Entry,
            ids: &[&str],
        ) -> (Entry, crate::memory_sync::ReviewPlan) {
            use crate::memory_sync::{self, tests, DecisionRequest, DecisionStatus, DecisionVia};
            // Seed a local model receipt. Restore the loopback-only provider
            // before any price lookup, queue execution or worker request.
            let native = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
            rt.update_settings(crate::SettingsPatch {
                memory_generate: Some(true),
                ..Default::default()
            })
            .unwrap();
            tests::enable_checks(rt, &freight.id);
            let mut both = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
            both.profiles.extend(native.profiles.clone());
            crate::save_kei_config(&rt.outer_home, &both).unwrap();
            let current = edit(rt, freight, EDIT);
            let checks = tests::settle_checks(rt, &current, ids);
            crate::save_kei_config(&rt.outer_home, &native).unwrap();
            rt.update_settings(crate::SettingsPatch {
                memory_generate: Some(false),
                ..Default::default()
            })
            .unwrap();
            for pointer in checks {
                memory_sync::decide_review(
                    rt,
                    DecisionRequest {
                        pointer,
                        expected_sequence: 0,
                        status: DecisionStatus::Accepted,
                        note: Some("项目私密跟进备注".into()),
                    },
                    DecisionVia::Panel,
                )
                .unwrap();
            }
            (current, memory_sync::accepted_plan(rt).unwrap())
        }

        #[tokio::test]
        async fn accepted_review_preserves_both_file_revisions_after_workspace_changes() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let freight = setup(rt);
            rt.settings.write().approval = crate::ApprovalPolicy::Never;
            file_tools(rt);
            let mut writer = role("author", &[], DeliveryKind::Final);
            writer.files = vec!["freight.md".into()];
            let id = start(rt, vec![writer]);
            worker_tool_reply(
                request(&mut rx).await,
                "lookup",
                SEARCH,
                json!({"query":TITLE}),
            );
            let original = "四月账单\n\n签收日汇总 14 笔。";
            let revised = "四月账单\n\n出库日汇总 16 笔。";
            worker_tool_reply(
                request(&mut rx).await,
                "first-file",
                "write_file",
                json!({"path":"freight.md", "content":original}),
            );
            request(&mut rx)
                .await
                .reply
                .send("四月账单已提交。".into())
                .unwrap();
            let team = settled(rt, &id).await;
            assert_eq!(team.status, "completed");
            let (_, plan) = accept_deliveries(rt, &freight, &["D1"]);
            let pin = plan.items[0].request.clone();
            let q = queue::start_accepted(
                rt.clone(),
                batch(selection(rt, &[&team]), 1),
                vec![pin.clone()],
            )
            .await
            .unwrap();
            worker_tool_reply(
                request(&mut rx).await,
                "new-file",
                "write_file",
                json!({"path":"freight.md","content":revised}),
            );
            request(&mut rx)
                .await
                .reply
                .send("四月账单已修订。".into())
                .unwrap();
            assert_eq!(queue_done(rt, &q.id).await.status, "completed");
            let live_file = rt.workspace_root.join("freight.md");
            assert_eq!(std::fs::read_to_string(&live_file).unwrap(), revised);
            std::fs::write(&live_file, "用户未发布的临时草稿").unwrap();
            let receipt = queue::review_delivery(rt, &pin.pointer, &q.id).unwrap();
            for (snapshot, body) in [(receipt.before, original), (receipt.after, revised)] {
                let snap = snapshot.unwrap();
                assert_eq!(snap.files, ["freight.md"]);
                assert_eq!(snap.artifacts.len(), 1);
                assert_eq!(snap.artifacts[0].text, body);
                assert_eq!(snap.artifacts[0].size_bytes, body.len());
            }
            assert_eq!(
                std::fs::read_to_string(live_file).unwrap(),
                "用户未发布的临时草稿"
            );
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        fn usage_query(
            rt: &Runtime,
            pointer: &crate::memory_sync::CheckRequest,
        ) -> queue::ReviewUsageRequest {
            queue::ReviewUsageRequest {
                workspace: Some(rt.workspace_root.to_string_lossy().into_owned()),
                id: pointer.id.clone(),
                version: pointer.version,
                updated_at: Some(pointer.updated_at),
                with_billing: false,
                snapshot: None,
            }
        }

        #[tokio::test]
        async fn review_usage_includes_downstream_retry_when_only_author_was_selected() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let freight = setup(rt);
            let chain = published(rt, &mut rx).await;
            let (_, plan) = accept_deliveries(rt, &freight, &["D1", "D2"]);
            let pin = plan
                .items
                .iter()
                .find(|i| i.check.agent_id.as_deref() == Some("a"))
                .unwrap()
                .request
                .clone();
            let query = usage_query(rt, &pin.pointer);
            let empty = queue::review_usage(rt.clone(), query.clone())
                .await
                .unwrap();
            assert!(empty.batches.is_empty() && empty.totals.is_none());
            assert_eq!(empty.accepted, ["D1", "D2"]);
            let initial = queue::start_accepted(
                rt.clone(),
                batch(selection(rt, &[&chain]), 1),
                vec![pin.clone()],
            )
            .await
            .unwrap();
            queue_chain(&mut rx, "LOCAL_TOOL_FIXTURE:{invalid").await;
            let failed = queue_done(rt, &initial.id).await;
            let before = queue::review_usage(rt.clone(), query.clone())
                .await
                .unwrap();
            assert_eq!((before.completed_teams, before.total_teams), (0, 1));
            let first = &before.batches[0].teams[0];
            assert_eq!(first.checks, [pin.pointer.check_id.clone()]);
            assert_eq!(first.published, first.checks);
            let preview = queue::preview_resume(rt.clone(), failed.id.clone())
                .await
                .unwrap();
            let retry = queue::resume(rt.clone(), resume_request(&preview, &chain))
                .await
                .unwrap();
            queue_worker(&mut rx, "b")
                .await
                .reply
                .send("续办完成。".into())
                .unwrap();
            assert_eq!(queue_done(rt, &retry.id).await.status, "completed");
            assert_eq!(
                queue::review_batches(rt, &pin.pointer)
                    .unwrap()
                    .batches
                    .len(),
                1
            );
            let report = queue::review_usage(rt.clone(), query.clone())
                .await
                .unwrap();
            assert_eq!(report.batches.len(), 2);
            assert_eq!(report.timed_batches, 2);
            assert_eq!(report.batches[0].id, retry.id);
            assert_eq!(report.batches[0].teams[0].checks, first.checks);
            assert!(report.batches[0].teams[0].published.is_empty());
            assert_eq!((report.completed_teams, report.total_teams), (1, 1));
            let totals = report.totals.as_ref().unwrap();
            assert_eq!(totals.roles, 3);
            assert_eq!(totals.actual.calls, before.totals.unwrap().actual.calls + 1);
            let mut bill = query.clone();
            bill.with_billing = true;
            assert!(queue::review_usage(rt.clone(), bill.clone()).await.is_err());
            bill.snapshot = Some(before.snapshot);
            assert!(queue::review_usage(rt.clone(), bill.clone()).await.is_err());
            bill.snapshot = Some(report.snapshot.clone());
            // The fixture uses a loopback worker, so there is no KEI route.
            assert_eq!(totals.billing_attempts, 0);
            let billed = queue::review_usage(rt.clone(), bill).await.unwrap();
            assert_eq!(billed.snapshot, report.snapshot);
            assert!(billed.with_billing && billed.totals.unwrap().billed_usd.is_none());
            let path = rt
                .workspace_outer
                .join("refresh-queue")
                .join(format!("receipt-{}.json", initial.id));
            std::fs::write(path, b"{}").unwrap();
            let partial = queue::review_usage(rt.clone(), query).await.unwrap();
            assert!(partial.incomplete && partial.batches.is_empty() && partial.totals.is_none());
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn accepted_review_retry_attributes_only_new_work_to_the_resumed_batch() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let freight = setup(rt);
            let chain = published(rt, &mut rx).await;
            let (_, plan) = accept_deliveries(rt, &freight, &["D1", "D2"]);
            let pointer = |agent: &str| {
                &plan
                    .items
                    .iter()
                    .find(|item| item.check.agent_id.as_deref() == Some(agent))
                    .unwrap()
                    .request
                    .pointer
            };
            let requests = plan.items.iter().map(|i| i.request.clone()).collect();
            let initial =
                queue::start_accepted(rt.clone(), batch(selection(rt, &[&chain]), 1), requests)
                    .await
                    .unwrap();
            queue_chain(&mut rx, "LOCAL_TOOL_FIXTURE:{invalid").await;
            let failed = queue_done(rt, &initial.id).await;
            assert_eq!(failed.status, "partial");
            let author = queue::review_delivery(rt, pointer("a"), &initial.id).unwrap();
            assert_eq!(author.after.unwrap().text, REVISED);
            let editor = queue::review_delivery(rt, pointer("b"), &initial.id).unwrap();
            assert!(editor.after.is_none());
            let preview = queue::preview_resume(rt.clone(), failed.id.clone())
                .await
                .unwrap();
            let retry = queue::resume(rt.clone(), resume_request(&preview, &chain))
                .await
                .unwrap();
            let final_text = "全部环节均已重新核算。";
            queue_worker(&mut rx, "b")
                .await
                .reply
                .send(final_text.into())
                .unwrap();
            let done = queue_done(rt, &retry.id).await;
            assert_eq!(done.status, "completed");
            let a = queue::review_batches(rt, pointer("a")).unwrap();
            assert_eq!(a.batches.len(), 1);
            assert_eq!(a.batches[0].id, initial.id);
            assert!(queue::review_delivery(rt, pointer("a"), &retry.id).is_err());
            let b = queue::review_batches(rt, pointer("b")).unwrap();
            assert_eq!(b.batches.len(), 2);
            assert_eq!(b.batches[0].id, retry.id);
            assert_eq!(b.batches[0].resumed_from.as_ref(), Some(&initial.id));
            assert_eq!(b.batches[0].roles, 1);
            let resumed = queue::review_delivery(rt, pointer("b"), &retry.id).unwrap();
            assert_eq!(json!(resumed.before), json!(editor.before));
            assert_eq!(resumed.after.unwrap().text, final_text);
            let usage = batch_usage(rt, &done).await;
            assert_eq!(usage.totals.actual.calls, 1);
            assert_eq!(usage.teams[0].lanes[0].agent_id, "b");
            let report = queue::review_usage(rt.clone(), usage_query(rt, pointer("a")))
                .await
                .unwrap();
            assert_eq!(report.batches.len(), 2);
            for row in &report.batches {
                assert_eq!(row.teams.len(), 1);
                assert_eq!(row.teams[0].checks, ["D1", "D2"]);
            }
            assert_eq!(
                report.batches[0].teams[0].published,
                [pointer("b").check_id.clone()]
            );
            assert_eq!(
                report.batches[1].teams[0].published,
                [pointer("a").check_id.clone()]
            );
            let combined = report.totals.unwrap();
            let original = queue::usage(rt.clone(), Some(initial.id.clone()), false)
                .await
                .unwrap();
            assert_eq!(combined.roles, 3);
            assert_eq!(
                combined.actual.attempts,
                original.totals.actual.attempts + usage.totals.actual.attempts
            );
            assert_eq!((report.completed_teams, report.total_teams), (1, 1));
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn accepted_review_updates_only_the_confirmed_team_without_replaying_notes() {
            use crate::memory_sync::{self, DecisionRequest, DecisionStatus, DecisionVia};
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let freight = setup(rt);
            let first = publish(rt, &mut rx, "first", FREIGHT_REPLY, false).await;
            let second = publish(rt, &mut rx, "second", FREIGHT_REPLY, false).await;
            let (current, plan) = accept_deliveries(rt, &freight, &["D1", "D2"]);
            assert_eq!(plan.teams.len(), 2);
            let chosen = plan
                .items
                .iter()
                .find(|item| item.team_id.as_ref() == Some(&first.id))
                .unwrap();
            let pins = vec![chosen.request.clone()];
            let revisions = selection(rt, &[&first]);
            let quote =
                memory_sync::estimate_accepted(rt.clone(), pins.clone(), revisions.clone(), false)
                    .await
                    .unwrap();
            assert_eq!(quote.teams.len(), 1);
            assert_eq!(quote.teams[0].team_id, first.id);
            assert!(rx.try_recv().is_err());
            let q = queue::start_accepted(rt.clone(), batch(revisions, 1), pins)
                .await
                .unwrap();
            let req = request(&mut rx).await;
            check_context(&req, &[&current]);
            assert_eq!(worker_packet(&req)["agent_id"], "first");
            for private in ["项目私密跟进备注", "核对文中统计依据。"] {
                assert!(!req.body.to_string().contains(private));
                assert!(!json!(q).to_string().contains(private));
            }
            let pointer = &chosen.request.pointer;
            let other = &plan
                .items
                .iter()
                .find(|i| i.team_id.as_ref() == Some(&second.id))
                .unwrap()
                .request
                .pointer;
            let active = queue::review_batches(rt, pointer).unwrap();
            assert_eq!(active.batches.len(), 1);
            assert_eq!(active.batches[0].status, "running");
            assert!(!active.batches[0].after_available);
            let query = usage_query(rt, pointer);
            let live = queue::review_usage(rt.clone(), query.clone())
                .await
                .unwrap();
            assert_eq!(live.batches.len(), 1);
            assert_eq!(live.batches[0].status, "running");
            assert!(live.duration_ms.is_none() && live.totals.is_none());
            assert!(live.batches[0].teams[0].totals.is_none());
            assert!(queue::review_batches(rt, other).unwrap().batches.is_empty());
            assert!(queue::review_delivery(rt, other, &q.id).is_err());
            let updated = "已经按出库日核算本月运费。【记忆：计费口径】";
            req.reply.send(updated.into()).unwrap();
            assert_eq!(queue_done(rt, &q.id).await.status, "completed");
            assert!(rx.try_recv().is_err());
            let remaining = memory_sync::accepted_plan(rt).unwrap();
            assert_eq!(remaining.teams.len(), 1);
            assert_eq!(remaining.teams[0].team_id, second.id);
            let pinned = queue::review_delivery(rt, pointer, &q.id).unwrap();
            assert_eq!(pinned.before.as_ref().unwrap().text, FREIGHT_REPLY);
            assert_eq!(pinned.after.as_ref().unwrap().text, updated);
            assert_eq!(pinned.batch.team_id, first.id);
            assert_eq!(pinned.batch.team_status, "completed");
            assert_eq!(pinned.batch.sequence, 1);
            let root = rt.workspace_outer.join("refresh-queue");
            let raw = std::fs::read_to_string(root.join("current.json")).unwrap();
            for private in [
                "项目私密跟进备注",
                "核对文中统计依据。",
                updated,
                FREIGHT_REPLY,
            ] {
                assert!(!raw.contains(private));
                assert!(!json!(queue::review_batches(rt, pointer).unwrap())
                    .to_string()
                    .contains(private));
            }
            assert!(!json!(queue::status(rt).unwrap())
                .to_string()
                .contains("reviews"));

            // A later decision, a fresh edit and even a new publication on the
            // same lane must not change the two versions behind this receipt.
            memory_sync::decide_review(
                rt,
                DecisionRequest {
                    pointer: pointer.clone(),
                    expected_sequence: 1,
                    status: DecisionStatus::Completed,
                    note: None,
                },
                DecisionVia::Cli,
            )
            .unwrap();
            let latest = edit(rt, &current, LATEST);
            let rerun = queue::start_inbox(rt.clone(), batch(selection(rt, &[&first]), 1))
                .await
                .unwrap();
            let req = request(&mut rx).await;
            check_context(&req, &[&latest]);
            req.reply
                .send("之后的另一份月报。【记忆：计费口径】".into())
                .unwrap();
            assert_eq!(queue_done(rt, &rerun.id).await.status, "completed");
            let history = queue::review_batches(rt, pointer).unwrap();
            assert_eq!(history.batches.len(), 1);
            assert!(!history.incomplete);
            assert_eq!(history.batches[0].id, q.id);
            let report = queue::review_usage(rt.clone(), query.clone())
                .await
                .unwrap();
            assert_eq!(report.batches.len(), 1);
            assert_eq!(report.batches[0].id, q.id);
            assert_eq!(report.accepted.len(), 2);
            assert_eq!(
                report.batches[0].teams[0].checks,
                [pointer.check_id.clone()]
            );
            assert_eq!(report.totals.as_ref().unwrap().actual.calls, 1);
            for text in [
                "项目私密跟进备注",
                "核对文中统计依据。",
                updated,
                FREIGHT_REPLY,
                &second.id,
            ] {
                assert!(!json!(report).to_string().contains(text));
            }
            for bad in [
                queue::ReviewUsageRequest {
                    workspace: Some("another".into()),
                    ..query.clone()
                },
                queue::ReviewUsageRequest {
                    version: pointer.version + 1,
                    ..query.clone()
                },
                queue::ReviewUsageRequest {
                    updated_at: Some(pointer.updated_at + chrono::Duration::nanoseconds(1)),
                    ..query.clone()
                },
            ] {
                assert!(queue::review_usage(rt.clone(), bad).await.is_err());
            }
            assert!(queue::review_delivery(rt, pointer, &rerun.id).is_err());
            let later = queue::review_delivery(rt, pointer, &q.id).unwrap();
            assert_eq!(json!(pinned), json!(later));
            let reopened =
                crate::Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone())
                    .unwrap();
            assert_eq!(
                json!(pinned),
                json!(queue::review_delivery(&reopened, pointer, &q.id).unwrap())
            );
            let mut fake = pointer.clone();
            fake.reviewed_at += chrono::Duration::nanoseconds(1);
            assert!(queue::review_batches(rt, &fake).is_err());
            // Losing one publication can never substitute today's draft.
            let files = rt
                .workspace_outer
                .join("teams")
                .join(&first.id)
                .join("deliveries");
            let saved = std::fs::read_dir(files)
                .unwrap()
                .flatten()
                .find(|f| {
                    f.file_name().to_string_lossy().starts_with("run-")
                        && std::fs::read_to_string(f.path()).unwrap().contains(updated)
                })
                .unwrap();
            std::fs::write(saved.path(), b"{}").unwrap();
            let partial = queue::review_delivery(rt, pointer, &q.id).unwrap();
            assert!(partial.after.is_none() && partial.before.is_some());
            std::fs::write(root.join("receipt-invalid.json"), b"{}").unwrap();
            assert!(queue::review_batches(rt, pointer).unwrap().incomplete);
            let state = memory_sync::snapshot(rt).unwrap();
            memory_sync::configure(
                rt,
                memory_sync::Selection {
                    revision: state.revision,
                    paused: false,
                    profile_id: None,
                    model: None,
                    budget_usd: None,
                    note_ids: vec![],
                },
            )
            .unwrap();
            assert!(queue::review_delivery(rt, pointer, &q.id).is_err());
            assert!(queue::review_usage(rt.clone(), query).await.is_err());
            server.abort();
        }

        #[tokio::test]
        async fn merged_aliases_point_to_one_current_official_target() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let official = setup(rt);
            for alias in ["计费口径：", "计费口径:"] {
                rt.project_memory
                    .save_as(alias, ORIGINAL, None, Actor::agent())
                    .unwrap();
            }
            let team = publish(
                rt,
                &mut rx,
                "author",
                "两项规则已复核。【记忆：计费口径：】【记忆：计费口径:】",
                false,
            )
            .await;
            rt.project_memory.organize("alias-review", vec![]).unwrap();
            let revisions = selection(rt, &[&team]);
            let impact = rt.teams.delivery_impact(rt, &team.id).unwrap();
            assert_eq!(
                impact.lanes[0]
                    .reasons
                    .iter()
                    .filter(|r| r.kind == "memory_merged")
                    .count(),
                2
            );
            let q = queue::start_inbox(rt.clone(), batch(revisions, 1))
                .await
                .unwrap();
            assert_eq!(q.items[0].memories, keys(&[&official]));
            let req = request(&mut rx).await;
            check_context(&req, &[&official]);
            req.reply.send(FREIGHT_REPLY.into()).unwrap();
            assert_eq!(queue_done(rt, &q.id).await.status, "completed");
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn fallback_is_one_call_with_two_attempts_and_later_chat_is_out_of_scope() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let note = setup(rt);
            let mut config = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
            let mut backup = config.profile("native").unwrap();
            backup.id = "standby".into();
            backup.model = "standby-writer".into();
            config.profiles.push(backup);
            config
                .profiles
                .iter_mut()
                .find(|p| p.id == "native")
                .unwrap()
                .fallback_profile_ids = vec!["standby".into()];
            crate::save_kei_config(&rt.outer_home, &config).unwrap();
            let team = publish(rt, &mut rx, "author", FREIGHT_REPLY, false).await;
            edit(rt, &note, EDIT);
            let q = queue::start_inbox(rt.clone(), batch(selection(rt, &[&team]), 1))
                .await
                .unwrap();
            let first = request(&mut rx).await;
            assert_eq!(first.body["model"], "local-subagent-fixture");
            first.reply.send("LOCAL_KEI_THROTTLED".into()).unwrap();
            let second = request(&mut rx).await;
            assert_eq!(second.body["model"], "standby-writer");
            second.reply.send(REVISED.into()).unwrap();
            let done = queue_done(rt, &q.id).await;
            assert_eq!(done.status, "completed");
            let usage = batch_usage(rt, &done).await;
            let lane = &usage.teams[0].lanes[0];
            assert_eq!(
                (lane.turns, lane.actual.calls, lane.actual.attempts),
                (1, 1, 2)
            );
            assert_eq!(lane.model.as_deref(), Some("local-subagent-fixture"));
            for model in ["local-subagent-fixture", "standby-writer"] {
                assert!(lane.models.iter().any(|m| m == model));
            }

            rt.teams
                .chat_message(&team.id, Some("author"), "继续核对下一季度。")
                .unwrap();
            rt.teams.start(rt.clone(), &team.id).unwrap();
            request(&mut rx)
                .await
                .reply
                .send("下一季度已核对。".into())
                .unwrap();
            let follow = settled(rt, &team.id).await;
            assert_eq!(follow.status, "completed");
            assert_eq!(follow.agents[0].session_id, team.agents[0].session_id);
            assert_eq!(json!(batch_usage(rt, &done).await), json!(usage));
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn cowork_and_the_same_lanes_later_assignment_are_both_in_batch_usage() {
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let note = setup(rt);
            let team = published(rt, &mut rx).await;
            edit(rt, &note, EDIT);
            let q = queue::start_inbox(rt.clone(), batch(selection(rt, &[&team]), 1))
                .await
                .unwrap();
            tool_reply(
                queue_worker(&mut rx, "a").await,
                "invite",
                json!({"action":"invite","to":"b","topic":"结算日期","text":"请先核对出库日期。"}),
            );
            // B can help now, but its primary assignment still depends on A.
            let first = request(&mut rx).await;
            let second = request(&mut rx).await;
            let (held, helper) = if worker_packet(&first)["agent_id"] == "a" {
                (first, second)
            } else {
                (second, first)
            };
            assert_eq!(worker_packet(&helper)["agent_id"], "b");
            let active = rt.teams.read(&team.id).unwrap();
            let tunnel = &active.tunnels[0];
            let invite = &tunnel.messages[0];
            assert_eq!(invite.started_as.as_deref(), Some("co_work"));
            tool_reply(
                helper,
                "take",
                json!({"action":"accept_work","tunnel_id":tunnel.id,"reply_to":invite.id}),
            );
            tool_reply(
                request(&mut rx).await,
                "return",
                json!({"action":"complete_work","tunnel_id":tunnel.id,"reply_to":invite.id,"text":"周二出库。"}),
            );
            request(&mut rx)
                .await
                .reply
                .send("日期已确认。".into())
                .unwrap();
            tokio::time::timeout(Duration::from_secs(5), async {
                while rt.teams.read(&team.id).unwrap().agents[1].status != "pending" {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            held.reply.send(REVISED.into()).unwrap();
            queue_worker(&mut rx, "b")
                .await
                .reply
                .send("运费已核对。".into())
                .unwrap();
            let done = queue_done(rt, &q.id).await;
            assert_eq!(done.status, "completed");
            let usage = batch_usage(rt, &done).await;
            assert_eq!((usage.totals.roles, usage.totals.started_roles), (2, 2));
            assert_eq!(
                (usage.totals.planned.calls, usage.totals.actual.calls),
                (2, 6)
            );
            for (id, turns, calls) in [("a", 1, 2), ("b", 2, 4)] {
                let lane = usage.teams[0]
                    .lanes
                    .iter()
                    .find(|l| l.agent_id == id)
                    .unwrap();
                assert_eq!(
                    (lane.turns, lane.actual.calls, lane.actual.attempts),
                    (turns, calls, calls)
                );
                assert_eq!(lane.status, "recorded");
            }
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn waiting_item_tracks_only_its_own_checkpoint_and_never_replays_the_worker() {
            use aris_tools::{ToolContext, ToolDefinition, ToolError, ToolHandler, ToolMetadata};

            const LOOKUP: &str = "mcp.freight.shipments";
            struct Shipments;
            #[async_trait::async_trait]
            impl ToolHandler for Shipments {
                fn definition(&self) -> ToolDefinition {
                    ToolDefinition::builtin(LOOKUP, "Review Aurora shipments at a warehouse",
                        json!({"type":"object","properties":{"warehouse":{"type":"string"}},"required":["warehouse"]}))
                        .with_metadata(ToolMetadata::read_only())
                }

                async fn call(&self, args: Value, _: &ToolContext) -> Result<String, ToolError> {
                    assert_eq!(args["warehouse"], "west-dock");
                    Ok(json!({"structuredContent":{"shipments":20}}).to_string())
                }
            }

            async fn check(rt: &Arc<Runtime>, id: &str, mode: &str, message: &str) {
                let plan = queue::preview_resume(rt.clone(), id.to_owned())
                    .await
                    .unwrap();
                let row = &plan.items[0];
                assert_eq!(row.mode, mode, "{row:?}");
                assert!(row.message.contains(message), "{row:?}");
                assert!(row.revision.is_none() && row.high_usd.is_none());
                assert!(row.remaining.is_empty() && row.models.is_empty());
            }

            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let freight = setup(rt);
            let team = publish(rt, &mut rx, "author", FREIGHT_REPLY, false).await;
            rt.tools.register(Arc::new(Shipments));
            let freight = edit(rt, &freight, EDIT);
            let revisions = selection(rt, &[&team]);
            let q = queue::start_inbox(rt.clone(), batch(revisions.clone(), 1))
                .await
                .unwrap();
            let req = request(&mut rx).await;
            check_context(&req, &[&freight]);
            let active = rt.teams.read(&team.id).unwrap();
            let task_id = active.agents[0].task_id.as_deref().unwrap();
            let instruction = rt.tasks.task(task_id).unwrap().goal.outcome;
            worker_tool_reply(
                req,
                "need-warehouse",
                crate::mcp_continuation::REQUEST,
                json!({
                    "question":"Which warehouse should I review?",
                    "pending":[{"tool":LOOKUP,"arguments":{},"missing":["warehouse"],
                        "basis":{"instruction":instruction,"target":"Aurora","evidence":team.goal,
                            "rule":null,"check":null}}],
                    "completed_tools":[]
                }),
            );
            let waiting = queue_done(rt, &q.id).await;
            assert_eq!(waiting.status, "partial");
            assert_eq!(waiting.items[0].status, "waiting_input");
            assert_eq!(
                rt.tasks.task(task_id).unwrap().state,
                TaskState::WaitingEvent
            );
            let before = batch_usage(rt, &waiting).await;
            assert_eq!(before.totals.actual.calls, 1);
            assert_eq!(before.teams[0].lanes[0].turns, 1);
            let path = rt
                .workspace_outer
                .join("refresh-queue")
                .join("current.json");
            let ledger = fs::read(&path).unwrap();

            // A terminal queue receipt may predate a same-controller write.
            // Vary only the observed state, then restore the real waiting team.
            let set_state = |status: &str| {
                rt.teams
                    .mutate(&team.id, |t| {
                        t.status = status.into();
                        t.agents[0].status = status.into();
                        Ok(())
                    })
                    .unwrap();
            };
            let lease = rt.teams.run_lock(&team.id).unwrap();
            set_state("completed");
            check(rt, &q.id, "completed", "已经完成").await;
            set_state("running");
            check(rt, &q.id, "blocked", "正在继续处理").await;
            set_state("waiting_input");
            drop(lease);
            check(rt, &q.id, "waiting_input", "补充信息").await;

            rt.teams
                .chat_message(&team.id, Some("author"), "Use warehouse west-dock")
                .unwrap();
            check(rt, &q.id, "blocked", "已收到消息").await;
            assert!(queue::resume(
                rt.clone(),
                queue::ResumeRequest {
                    id: q.id.clone(),
                    revisions,
                    concurrency: 1,
                    budget_usd: None,
                }
            )
            .await
            .is_err());
            assert!(rx.try_recv().is_err());

            // A user continuation owns its own run. Even its successful
            // result must not be counted as a completion of the old queue.
            rt.teams.start(rt.clone(), &team.id).unwrap();
            let follow = request(&mut rx).await;
            check(rt, &q.id, "blocked", "另行处理").await;
            let alias = aris_llm::provider_tool_alias(LOOKUP).unwrap();
            worker_tool_reply(
                follow,
                "find-shipments",
                &alias,
                json!({"warehouse":"west-dock"}),
            );
            let answer = request(&mut rx).await;
            assert!(answer.body["messages"].to_string().contains("shipments"));
            answer.reply.send("运费已复核。".into()).unwrap();
            let done = settled(rt, &team.id).await;
            assert_eq!(done.status, "completed");
            assert_eq!(done.agents[0].task_id.as_deref(), Some(task_id));
            assert!(done.refresh_checkpoint.is_none());
            check(rt, &q.id, "blocked", "另行处理").await;
            assert_eq!(json!(batch_usage(rt, &waiting).await), json!(before));
            assert_eq!(fs::read(path).unwrap(), ledger);
            assert!(rx.try_recv().is_err());
            server.abort();
        }

        #[tokio::test]
        async fn stopped_batch_preserves_each_scope_and_retries_only_the_failed_writer() {
            use crate::synthesis::current_worker_delivery;
            let (fixture, mut rx, server) = fixture_with_learning(true).await;
            let rt = &fixture.runtime;
            let freight = setup(rt);
            let chain = published(rt, &mut rx).await;
            let calendar = rt.project_memory.save(CALENDAR, "周一发货", None).unwrap();
            let first = publish(rt, &mut rx, "calendar", CALENDAR_REPLY, false).await;
            let freight = edit(rt, &freight, EDIT);
            let calendar = update(rt, &calendar, "周三发货");
            let revisions = selection(rt, &[&first, &chain]);
            let q = queue::start_inbox(rt.clone(), batch(revisions, 1))
                .await
                .unwrap();
            let held = request(&mut rx).await;
            check_context(&held, &[&calendar]);
            let stopping = queue::stop(rt, &q.id).unwrap();
            assert_queue(
                &stopping,
                "stopping",
                [(&first, "running"), (&chain, "cancelled")],
            );
            held.reply.send(CALENDAR_REPLY.into()).unwrap();
            let stopped = queue_done(rt, &q.id).await;
            assert_queue(
                &stopped,
                "stopped",
                [(&first, "completed"), (&chain, "cancelled")],
            );
            let initial_usage = batch_usage(rt, &stopped).await;
            assert_eq!(initial_usage.totals.started_roles, 1);
            assert_eq!(initial_usage.totals.actual.calls, 1);
            let deferred = initial_usage
                .teams
                .iter()
                .find(|t| t.team_id == chain.id)
                .unwrap();
            assert_eq!(deferred.lanes.len(), 2);
            assert!(deferred
                .lanes
                .iter()
                .all(|l| l.status == "not_started" && l.turns == 0 && l.actual.attempts == 0));
            let completed = rt.teams.read(&first.id).unwrap();
            assert_eq!(json!(chain), json!(rt.teams.read(&chain.id).unwrap()));

            // A later change to the completed team's note must not invalidate
            // the still-pending chain, which never received that note.
            update(rt, &calendar, "周五发货");
            let check_plan = |plan: &queue::ResumePlan| {
                assert!(
                    plan.inbox && plan.memory_id.is_empty() && plan.latest_updated_at.is_empty()
                );
                assert_eq!(plan.items[0].mode, "completed");
                assert!(plan.items[0].revision.is_none());
                assert_eq!(plan.items[0].memories, keys(&[&calendar]));
                assert_eq!(plan.items[1].memories, keys(&[&freight]));
            };
            let pending = queue::preview_resume(rt.clone(), stopped.id.clone())
                .await
                .unwrap();
            check_plan(&pending);
            assert_eq!(pending.items[1].mode, "pending");
            let resumed = queue::resume(rt.clone(), resume_request(&pending, &chain))
                .await
                .unwrap();
            assert!(resumed.inbox && !resumed.items[0].selected && resumed.items[1].selected);
            assert_eq!(resumed.resumed_from.as_deref(), Some(stopped.id.as_str()));
            let source = queue_worker(&mut rx, "a").await;
            check_context(&source, &[&freight]);
            source.reply.send(REVISED.into()).unwrap();
            queue_worker(&mut rx, "b")
                .await
                .reply
                .send("LOCAL_TOOL_FIXTURE:{invalid".into())
                .unwrap();
            let partial = queue_done(rt, &resumed.id).await;
            assert_queue(
                &partial,
                "partial",
                [(&first, "completed"), (&chain, "failed")],
            );
            let failed_usage = batch_usage(rt, &partial).await;
            assert_eq!(failed_usage.teams.len(), 1);
            assert_eq!(failed_usage.totals.started_roles, 2);
            assert_eq!(failed_usage.totals.actual.calls, 2);
            assert!(failed_usage.teams[0]
                .lanes
                .iter()
                .all(|l| l.status == "recorded" && l.turns == 1 && l.actual.attempts == 1));
            let failed = rt.teams.read(&chain.id).unwrap();
            let author = failed.agents.iter().find(|a| a.id == "a").unwrap();
            let retained = current_worker_delivery(rt, &failed, author)
                .unwrap()
                .unwrap();

            let retry = queue::preview_resume(rt.clone(), partial.id.clone())
                .await
                .unwrap();
            check_plan(&retry);
            assert_eq!(retry.items[1].mode, "retry");
            assert_eq!(retry.items[1].remaining, ["b"]);
            assert!(retry.items[1].retained.iter().any(|id| id == "a"));
            let last = queue::resume(rt.clone(), resume_request(&retry, &chain))
                .await
                .unwrap();
            assert!(last.inbox && !last.items[0].selected && last.items[1].selected);
            assert_eq!(last.items[1].roles, 1);
            queue_worker(&mut rx, "b")
                .await
                .reply
                .send("本季度已更新。".into())
                .unwrap();
            let finished = queue_done(rt, &last.id).await;
            assert_queue(
                &finished,
                "completed",
                [(&first, "completed"), (&chain, "completed")],
            );
            assert_eq!(finished.items[1].memories, keys(&[&freight]));
            let retried = batch_usage(rt, &finished).await;
            assert_eq!(retried.teams.len(), 1);
            assert_eq!((retried.totals.roles, retried.totals.actual.calls), (1, 1));
            assert_eq!(retried.teams[0].lanes[0].agent_id, "b");
            assert_eq!(retried.teams[0].lanes[0].turns, 1);
            // The old window still sees the original attempts, including the
            // failed turn. The same team and worker sessions have since run again.
            assert_eq!(
                json!(queue::usage(rt.clone(), None, false).await.unwrap()),
                json!(retried)
            );
            assert_eq!(json!(batch_usage(rt, &partial).await), json!(failed_usage));
            assert_eq!(json!(batch_usage(rt, &stopped).await), json!(initial_usage));
            assert!(queue::usage(rt.clone(), Some(new_id()), false)
                .await
                .is_err());
            let done = rt.teams.read(&chain.id).unwrap();
            let original = done.agents.iter().find(|a| a.id == "a").unwrap();
            assert_eq!(
                current_worker_delivery(rt, &done, original)
                    .unwrap()
                    .unwrap(),
                retained
            );
            assert_eq!(json!(completed), json!(rt.teams.read(&first.id).unwrap()));
            assert!(rx.try_recv().is_err());
            server.abort();
        }
    }

    #[tokio::test]
    async fn inbox_coalesces_changed_memories_and_matches_the_durable_team_plan() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let note = setup(rt);
        let other = rt
            .project_memory
            .save("仓库安排", "Aurora quarterly shipments 周一发货", None)
            .unwrap();
        let team = published(rt, &mut rx).await;
        let file = rt
            .workspace_outer
            .join("teams")
            .join(&team.id)
            .join("team.json");
        let committed = fs::read(&file).unwrap();
        assert!(review_inbox(rt).unwrap().teams.is_empty());
        rt.project_memory
            .save(
                "仓库安排",
                "周三发货",
                Some((&other.id, &other.updated_at.to_rfc3339())),
            )
            .unwrap();
        let review = review_inbox(rt).unwrap();
        assert_eq!(review.teams.len(), 1);
        assert!(review.teams[0].plan.is_empty());
        assert!(review.teams[0].lanes.iter().all(|l| l.status == "review"));
        edit(rt, &note, EDIT);
        let report = review_inbox(rt).unwrap();
        assert!(!report.incomplete, "{:?}", report.warnings);
        assert_eq!(report.notes.len(), 2);
        assert_eq!(report.teams.len(), 1);
        let row = &report.teams[0];
        let impact = rt.teams.delivery_impact(rt, &team.id).unwrap();
        assert_eq!(row.team_id, team.id);
        assert_eq!(row.revision, impact.revision);
        assert_eq!(
            row.plan
                .iter()
                .map(|r| r.agent_id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(row.lanes.len(), 3);
        for (id, relation, status) in [
            ("a", "cited", "affected"),
            ("b", "downstream", "affected"),
            ("d", "provided", "review"),
        ] {
            let lane = row.lanes.iter().find(|l| l.agent_id == id).unwrap();
            assert_eq!(lane.status, status);
            assert_eq!(lane.memories.len(), 2);
            let link = lane.memories.iter().find(|m| m.id == note.id).unwrap();
            assert_eq!(link.relation, relation);
            assert_eq!(link.version, (id != "b").then_some(1));
            let passive = lane.memories.iter().find(|m| m.id == other.id).unwrap();
            assert_eq!(passive.change, "memory_provided");
        }
        let serialized = json!(report).to_string();
        for private in [ORIGINAL, EDIT, "周三发货", "运费已复核"] {
            assert!(!serialized.contains(private));
        }
        let local =
            Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
        let disk = review_inbox(&local).unwrap();
        assert_eq!(json!(disk.teams), json!(report.teams));
        assert_eq!(fs::read(file).unwrap(), committed);
        // Damage the first publication. Agent d has a separate, valid
        // receipt, so both the single-note and inbox scans must keep it.
        use sha2::{Digest, Sha256};
        let dir = rt
            .workspace_outer
            .join("teams")
            .join(&team.id)
            .join("deliveries");
        let slot = |id: &str| dir.join(format!("latest-{:x}.json", Sha256::digest(id.as_bytes())));
        assert_eq!(team.agents[0].id, "a");
        fs::write(slot("a"), b"bad receipt").unwrap();
        let partial = review_inbox(rt).unwrap();
        assert!(partial.incomplete);
        assert_eq!(partial.teams.len(), 1);
        assert!(partial.teams[0].plan.is_empty());
        assert!(partial.teams[0]
            .lanes
            .iter()
            .any(|l| l.agent_id == "d" && l.status == "review"));
        let single = memory_impact(rt, &note.id).unwrap();
        assert!(single.incomplete && single.teams[0].lanes.iter().any(|l| l.agent_id == "d"));
        for agent in &team.agents {
            fs::remove_file(slot(&agent.id)).unwrap();
        }
        let lost = review_inbox(rt).unwrap();
        assert!(lost.incomplete && lost.teams.is_empty());
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn memory_scan_separates_same_named_teams_and_leaves_archived_ledgers_untouched() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let note = setup(rt);
        let archived = published(rt, &mut rx).await;
        rt.teams
            .edit_conversation(
                rt,
                &archived.id,
                crate::projects::ConversationEdit::Archive(true),
            )
            .unwrap();
        let current = published(rt, &mut rx).await;
        edit(rt, &note, EDIT);
        let archive_before = rt.teams.read(&archived.id).unwrap();
        let inbox = review_inbox(rt).unwrap();
        assert!(!inbox.incomplete);
        assert_eq!(inbox.teams.len(), 2);
        assert_eq!(inbox.teams[0].team_id, current.id);
        assert_eq!(inbox.teams[1].team_id, archived.id);
        assert!(inbox.teams[1].archived && inbox.teams[1].plan.is_empty());
        let report = memory_impact(rt, &note.id).unwrap();
        assert_eq!(report.teams.len(), 2);
        assert!(!report.incomplete);
        assert_eq!(report.teams[0].team_id, current.id);
        assert_eq!(report.teams[1].team_id, archived.id);
        assert!(report.teams[1].archived && report.teams[1].blocked.is_some());
        assert_ne!(
            report.teams[0].lanes[0].session_id,
            report.teams[1].lanes[0].session_id
        );
        let preview = rt.teams.delivery_impact(rt, &archived.id).unwrap();
        assert!(rt
            .teams
            .refresh_affected(rt.clone(), &archived.id, &preview.revision)
            .is_err());
        assert_eq!(
            json!(archive_before),
            json!(rt.teams.read(&archived.id).unwrap())
        );
        let broken = rt.workspace_outer.join("teams").join(new_id());
        fs::create_dir(&broken).unwrap();
        fs::write(broken.join("team.json"), b"invalid").unwrap();
        let partial = memory_impact(rt, &note.id).unwrap();
        assert!(partial.incomplete);
        let partial_inbox = review_inbox(rt).unwrap();
        assert!(partial_inbox.incomplete && !partial_inbox.warnings.is_empty());
        assert_eq!(json!(partial_inbox.teams), json!(inbox.teams));
        assert_eq!(json!(partial.teams), json!(report.teams));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn rollback_to_the_original_content_clears_work_and_deletion_never_wakes_a_worker() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let note = setup(rt);
        let team = published(rt, &mut rx).await;
        let changed = edit(rt, &note, EDIT);
        let before = rt.teams.delivery_impact(rt, &team.id).unwrap();
        assert!(!before.waves.is_empty());
        rt.update_settings(crate::SettingsPatch {
            memory_inject: Some(false),
            ..Default::default()
        })
        .unwrap();
        let disabled = rt.teams.delivery_impact(rt, &team.id).unwrap();
        assert!(disabled.waves.is_empty());
        assert!(review_inbox(rt).unwrap().teams[0].plan.is_empty());
        assert!(rt
            .teams
            .refresh_affected(rt.clone(), &team.id, &before.revision)
            .is_err());
        rt.update_settings(crate::SettingsPatch {
            memory_inject: Some(true),
            ..Default::default()
        })
        .unwrap();
        let restored = rt
            .project_memory
            .rollback(
                &note.id,
                1,
                &changed.updated_at.to_rfc3339(),
                Actor::user("panel"),
            )
            .unwrap();
        assert_ne!(restored.updated_at, note.updated_at);
        assert_eq!(restored.content, ORIGINAL);
        assert!(memory_impact(rt, &note.id).unwrap().teams.is_empty());
        assert!(review_inbox(rt).unwrap().teams.is_empty());
        let writer = team.agents.iter().find(|a| a.id == "b").unwrap();
        assert!(crate::synthesis::reusable_result(rt, &team, writer)
            .unwrap()
            .is_some());
        assert!(rt
            .teams
            .delivery_impact(rt, &team.id)
            .unwrap()
            .waves
            .is_empty());
        assert!(rt
            .teams
            .refresh_affected(rt.clone(), &team.id, &before.revision)
            .is_err());
        rt.project_memory
            .delete(&note.id, &restored.updated_at.to_rfc3339())
            .unwrap();
        let deleted = rt.teams.delivery_impact(rt, &team.id).unwrap();
        assert!(deleted.lanes.iter().any(|a| a.agent_id == "a"
            && a.status == "unverified"
            && a.reasons
                .iter()
                .any(|r| r.kind == "memory_deleted"
                    && r.memory_id.as_deref() == Some(note.id.as_str()))));
        assert!(deleted.waves.is_empty());
        let removed = review_inbox(rt).unwrap();
        assert!(removed.notes[0].deleted && removed.teams[0].plan.is_empty());
        assert!(!json!(removed).to_string().contains(ORIGINAL));
        assert!(rt
            .teams
            .refresh_affected(rt.clone(), &team.id, &deleted.revision)
            .is_err());
        assert!(!json!(deleted).to_string().contains(ORIGINAL));
        assert_eq!(json!(rt.teams.read(&team.id).unwrap()), json!(team));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn file_backed_delivery_tracks_search_separately_from_public_citations() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let note = setup(rt);
        rt.settings.write().approval = crate::ApprovalPolicy::Never;
        file_tools(rt);
        let mut writer = role("writer", &[], DeliveryKind::Final);
        writer.files = vec!["freight.md".into()];
        let id = start(rt, vec![writer]);
        worker_tool_reply(
            request(&mut rx).await,
            "lookup",
            SEARCH,
            json!({"query":TITLE}),
        );
        let write = request(&mut rx).await;
        assert!(write.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["tool_call_id"] == "lookup" && m["content"].to_string().contains(ORIGINAL)));
        worker_tool_reply(
            write,
            "publish",
            "write_file",
            json!({"path":"freight.md","content":"本季共完成 14 次配送。"}),
        );
        request(&mut rx)
            .await
            .reply
            .send("已提交本季报告。".into())
            .unwrap();
        let team = settled(rt, &id).await;
        assert_eq!(team.status, "completed", "{:?}", team.events);
        let delivery = crate::synthesis::deliverable(rt, &team).unwrap().unwrap();
        assert_eq!(delivery.artifacts[0].path, "freight.md");
        assert!(delivery.memory_references.is_empty());
        edit(rt, &note, EDIT);
        let preview = rt.teams.delivery_impact(rt, &id).unwrap();
        assert_eq!(preview.waves, vec![vec!["writer"]]);
        let lane = &preview.lanes[0];
        assert!(lane
            .reasons
            .iter()
            .any(|r| r.kind == "memory_updated" && r.relation.as_deref() == Some("searched")));
        let report = memory_impact(rt, &note.id).unwrap();
        assert!(report.teams.iter().any(|t| t.team_id == id
            && t.lanes.iter().any(|a| a.agent_id == "writer"
                && a.relation == "searched"
                && a.version == Some(1))));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn an_already_synced_search_does_not_keep_an_old_version_in_the_refresh_plan() {
        let (fixture, mut rx, server) = fixture_with_learning(true).await;
        let rt = &fixture.runtime;
        let note = setup(rt);
        let id = start(rt, vec![role("a", &[], DeliveryKind::Independent)]);
        worker_tool_reply(
            request(&mut rx).await,
            "before",
            SEARCH,
            json!({"query":TITLE}),
        );
        let pending = request(&mut rx).await;
        assert!(pending.body["messages"].to_string().contains(ORIGINAL));
        edit(rt, &note, EDIT);
        worker_tool_reply(pending, "after", SEARCH, json!({"query":TITLE}));
        let latest = request(&mut rx).await;
        let body = latest.body["messages"].to_string();
        assert!(body.contains(EDIT) && !body.contains(ORIGINAL));
        latest
            .reply
            .send("按更新后的规则完成核算。".into())
            .unwrap();
        let done = settled(rt, &id).await;
        assert_eq!(done.status, "completed", "{:?}", done.events);
        assert!(rt.teams.delivery_impact(rt, &id).unwrap().waves.is_empty());
        assert!(rx.try_recv().is_err());
        server.abort();
    }
}

mod delivery_refresh {
    use super::*;
    use crate::synthesis::DeliveryKind::{self, Final, Independent, Supporting};

    const ORIGINAL: &str = "The April shipment count was 1405.";
    const REVISED: &str = "The April shipment count was 1508.";

    fn writer(id: &str, deps: &[&str], kind: DeliveryKind) -> TeamAgent {
        let mut agent = worker(id, deps);
        agent.delivery = Some(kind);
        agent
    }

    fn member<'a>(team: &'a Team, id: &str) -> &'a TeamAgent {
        team.agents.iter().find(|agent| agent.id == id).unwrap()
    }

    async fn publish(rt: &Arc<Runtime>, rx: &mut mpsc::Receiver<Request>, file: bool) -> Team {
        let mut a = writer("a", &[], Supporting);
        if file {
            rt.settings.write().approval = crate::ApprovalPolicy::Never;
            file_tools(rt);
            a.files.push("shipments.md".into());
        }
        let team = rt
            .teams
            .create(
                rt,
                TeamSpec {
                    name: "Freight review".into(),
                    goal: "Audit the April shipments and publish the quarterly total.".into(),
                    agents: vec![
                        a,
                        writer("b", &["a"], Supporting),
                        writer("c", &["b"], Final),
                        writer("d", &[], Independent),
                    ],
                    files: vec![],
                },
            )
            .unwrap();
        rt.teams.start(rt.clone(), &team.id).unwrap();
        let mut written = false;
        let mut remaining = HashSet::from(["a", "b", "c", "d"]);
        while !remaining.is_empty() {
            let req = request(rx).await;
            let packet = worker_packet(&req);
            let id = packet["agent_id"].as_str().unwrap();
            if file && id == "a" && !written {
                worker_tool_reply(
                    req,
                    "save-shipments",
                    "write_file",
                    json!({"path":"shipments.md","content":ORIGINAL}),
                );
                written = true;
                continue;
            }
            assert!(remaining.remove(id), "unexpected repeat by {id}");
            let text = match id {
                "a" => ORIGINAL,
                "b" => "The quarter total was 4405.",
                "c" => "April accounted for 1405 of 4405 shipments.",
                "d" => "The warehouse address is unchanged.",
                _ => unreachable!(),
            };
            let usage = json!({"prompt_tokens":if id == "b" {200} else {400},
                "prompt_tokens_details":{"cached_tokens":64},"completion_tokens":15});
            req.reply.send(format!("LOCAL_TOOL_FIXTURE:{}",json!({
                "choices":[{"message":{"role":"assistant","content":text},"finish_reason":"stop"}],
                "usage":usage,
            }))).unwrap();
        }
        let done = settled(rt, &team.id).await;
        assert_eq!(done.status, "completed", "{:?}", done.events);
        done
    }

    async fn republish_a(
        rt: &Arc<Runtime>,
        rx: &mut mpsc::Receiver<Request>,
        before: &Team,
        text: &str,
    ) -> Team {
        rt.teams
            .chat_message(&before.id, Some("a"), "Verify the April count again.")
            .unwrap();
        rt.teams.start(rt.clone(), &before.id).unwrap();
        let req = request(rx).await;
        assert_eq!(worker_packet(&req)["agent_id"], "a");
        req.reply.send(text.into()).unwrap();
        let after = settled(rt, &before.id).await;
        assert_eq!(after.status, "completed", "{:?}", after.events);
        assert_ne!(member(&after, "a").run_id, member(before, "a").run_id);
        for id in ["b", "c", "d"] {
            assert_eq!(json!(member(&after, id)), json!(member(before, id)));
        }
        after
    }

    #[tokio::test]
    async fn estimate_only_counts_the_publishers_in_the_selected_refresh_waves() {
        use crate::synthesis::impact::estimate::{run, Target};
        let (fixture, mut rx, server) = fixture().await;
        let rt = &fixture.runtime;
        let first = publish(rt, &mut rx, false).await;
        let target = |revision| Target::Team {
            id: first.id.clone(),
            revision: Some(revision),
        };
        let initial = rt.teams.delivery_impact(rt, &first.id).unwrap();
        let empty = run(rt.clone(), target(initial.revision.clone()), false)
            .await
            .unwrap();
        assert_eq!(empty.totals.roles, 0);
        assert_eq!(empty.totals.input_tokens, None);
        let updated = republish_a(rt, &mut rx, &first, REVISED).await;
        let before = rt.teams.read(&updated.id).unwrap();
        assert!(run(rt.clone(), target(initial.revision), true)
            .await
            .is_err());
        let current = rt.teams.delivery_impact(rt, &updated.id).unwrap();
        let report = run(rt.clone(), target(current.revision), false)
            .await
            .unwrap();
        let totals = &report.totals;
        assert_eq!(report.pricing, "not_needed");
        assert_eq!(
            (totals.roles, totals.usage_roles, totals.priced_roles),
            (2, 2, 0)
        );
        assert_eq!((totals.calls, totals.attempts), (2, 2));
        assert_eq!(
            (
                totals.input_tokens,
                totals.output_tokens,
                totals.cache_read_tokens
            ),
            (Some(600), Some(30), Some(128))
        );
        assert_eq!(
            (totals.low_usd, totals.high_usd, totals.billed_usd),
            (None, None, None)
        );
        for (lane, id) in report.teams[0].lanes.iter().zip(["b", "c"]) {
            assert_eq!(lane.agent_id, id);
            assert_eq!(lane.session_id, member(&first, id).session_id);
            assert!(!lane.turn_id.is_empty());
            assert!(!lane.model_changed);
            assert_eq!(lane.pricing, "not_kei");
            assert_eq!(lane.billing, "not_requested");
        }
        let mut config = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
        config
            .profiles
            .iter_mut()
            .find(|p| p.id == "native")
            .unwrap()
            .model = "another-model".into();
        crate::save_kei_config(&rt.outer_home, &config).unwrap();
        assert!(
            run(rt.clone(), target(report.teams[0].revision.clone()), false)
                .await
                .is_err()
        );
        let changed = run(
            rt.clone(),
            Target::Team {
                id: first.id.clone(),
                revision: None,
            },
            true,
        )
        .await
        .unwrap();
        assert!(changed.teams[0]
            .lanes
            .iter()
            .all(|l| l.model_changed && l.billing == "unavailable"));
        assert_eq!(json!(before), json!(rt.teams.read(&updated.id).unwrap()));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn refresh_only_the_affected_chain_in_order_from_the_latest_preview() {
        let (fixture, mut rx, server) = fixture().await;
        let rt = &fixture.runtime;
        let first = publish(rt, &mut rx, false).await;
        let initial = rt.teams.delivery_impact(rt, &first.id).unwrap();
        assert!(initial.waves.is_empty());
        let revised = republish_a(rt, &mut rx, &first, REVISED).await;
        let id = &revised.id;
        let impact = rt.teams.delivery_impact(rt, id).unwrap();
        assert_eq!(impact.team_id, revised.id);
        assert_ne!(initial.revision, impact.revision);
        assert_eq!(impact.blocked, None);
        assert_eq!(impact.waves, vec![vec!["b"], vec!["c"]]);
        assert_eq!(impact.lanes.len(), 4);
        for lane in &impact.lanes {
            assert_eq!(lane.session_id, member(&revised, &lane.agent_id).session_id);
            let (reason, source) = match lane.agent_id.as_str() {
                "b" => ("source_updated", "a"),
                "c" => ("upstream_affected", "b"),
                _ => {
                    assert_eq!(lane.status, "current");
                    continue;
                }
            };
            assert_eq!(lane.status, "affected");
            assert!(lane
                .reasons
                .iter()
                .any(|r| r.kind == reason && r.source_id.as_deref() == Some(source)));
        }
        assert!(
            crate::synthesis::deliverable(rt, &revised)
                .unwrap()
                .unwrap()
                .stale
        );

        // The original preview is valid for this team but predates the edit.
        let before = rt.teams.read(id).unwrap();
        assert!(rt
            .teams
            .refresh_affected(rt.clone(), id, &initial.revision)
            .is_err());
        assert_eq!(json!(rt.teams.read(id).unwrap()), json!(before));
        assert!(rx.try_recv().is_err());

        rt.teams
            .refresh_affected(rt.clone(), id, &impact.revision)
            .unwrap();
        let total = "The revised quarter total is 4508.";
        let report = "April accounted for 1508 of 4508 shipments.";
        for (expected, dependency, source, answer) in
            [("b", "a", REVISED, total), ("c", "b", total, report)]
        {
            let req = request(&mut rx).await;
            let packet = worker_packet(&req);
            assert_eq!(packet["agent_id"], expected);
            assert!(!packet["dependency_refresh"].is_null());
            assert!(packet["source_deliveries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["agent_id"] == dependency && s["text"] == source));
            req.reply.send(answer.into()).unwrap();
        }
        let done = settled(rt, id).await;
        assert_eq!(done.status, "completed", "{:?}", done.events);
        assert_eq!(json!(done.messages), json!(before.messages));
        for unchanged in ["a", "d"] {
            assert_eq!(
                json!(member(&done, unchanged)),
                json!(member(&before, unchanged))
            );
        }
        for updated in ["b", "c"] {
            assert_eq!(
                member(&done, updated).session_id,
                member(&before, updated).session_id
            );
            assert_ne!(
                member(&done, updated).run_id,
                member(&before, updated).run_id
            );
        }
        let final_copy = crate::synthesis::deliverable(rt, &done).unwrap().unwrap();
        assert_eq!(final_copy.text, report);
        assert!(!final_copy.stale);
        let current = rt.teams.delivery_impact(rt, id).unwrap();
        assert!(current.waves.is_empty());
        assert!(current.lanes.iter().all(|lane| lane.status == "current"));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn identical_republication_is_a_new_version_without_refresh_work() {
        let (fixture, mut rx, server) = fixture().await;
        let rt = &fixture.runtime;
        let first = publish(rt, &mut rx, false).await;
        let done = republish_a(rt, &mut rx, &first, ORIGINAL).await;
        let impact = rt.teams.delivery_impact(rt, &done.id).unwrap();
        assert!(impact.waves.is_empty());
        assert!(impact.lanes.iter().all(|lane| lane.status == "current"));
        assert!(impact.lanes.iter().any(|lane| lane.agent_id == "b"
            && lane
                .reasons
                .iter()
                .any(|r| r.kind == "new_version" && r.source_id.as_deref() == Some("a"))));
        assert!(
            !crate::synthesis::deliverable(rt, &done)
                .unwrap()
                .unwrap()
                .stale
        );
        assert!(rt
            .teams
            .refresh_affected(rt.clone(), &done.id, &impact.revision)
            .is_err());
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn manual_source_edit_blocks_refresh_without_overwriting_the_working_copy() {
        let (fixture, mut rx, server) = fixture().await;
        let rt = &fixture.runtime;
        let team = publish(rt, &mut rx, true).await;
        let path = rt.workspace_root.join("shipments.md");
        let original = rt.teams.delivery_impact(rt, &team.id).unwrap();
        let local = "Manual reconciliation in progress.";
        fs::write(&path, local).unwrap();
        let impact = rt.teams.delivery_impact(rt, &team.id).unwrap();
        assert_ne!(impact.revision, original.revision);
        assert!(impact.blocked.as_deref().unwrap().contains("shipments.md"));
        assert!(impact.lanes.iter().any(|lane| lane.agent_id == "a"
            && lane
                .reasons
                .iter()
                .any(|r| r.kind == "file_changed" && r.path.as_deref() == Some("shipments.md"))));
        let before = rt.teams.read(&team.id).unwrap();
        assert!(rt
            .teams
            .refresh_affected(rt.clone(), &team.id, &impact.revision)
            .is_err());
        assert_eq!(json!(rt.teams.read(&team.id).unwrap()), json!(before));
        assert_eq!(fs::read_to_string(&path).unwrap(), local);
        fs::remove_file(&path).unwrap();
        let missing = rt.teams.delivery_impact(rt, &team.id).unwrap();
        assert!(missing.blocked.is_some());
        assert!(missing
            .lanes
            .iter()
            .any(|lane| lane.agent_id == "a"
                && lane.reasons.iter().any(|r| r.kind == "file_missing")));
        assert_ne!(missing.revision, impact.revision);
        fs::write(&path, ORIGINAL).unwrap();
        assert_eq!(
            rt.teams.delivery_impact(rt, &team.id).unwrap().revision,
            original.revision
        );
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn republishing_the_writer_alone_does_not_validate_stale_intermediate_inputs() {
        let (fixture, mut rx, server) = fixture().await;
        let rt = &fixture.runtime;
        let team = publish(rt, &mut rx, false).await;
        let id = &team.id;
        assert!(
            crate::synthesis::reusable_result(rt, &team, member(&team, "c"))
                .unwrap()
                .is_some()
        );
        republish_a(rt, &mut rx, &team, REVISED).await;
        rt.teams
            .chat_message(id, Some("c"), "Check the report again.")
            .unwrap();
        rt.teams.start(rt.clone(), id).unwrap();
        let req = request(&mut rx).await;
        let packet = worker_packet(&req);
        assert_eq!(packet["agent_id"], "c");
        assert_eq!(packet["source_deliveries"][0]["text"], REVISED);
        req.reply
            .send("A new draft still citing the old quarter total.".into())
            .unwrap();
        let done = settled(rt, id).await;
        let preview = rt.teams.delivery_impact(rt, id).unwrap();
        assert_eq!(preview.waves, vec![vec!["b"], vec!["c"]]);
        let writer = preview
            .lanes
            .iter()
            .find(|lane| lane.agent_id == "c")
            .unwrap();
        assert_eq!(writer.reasons.len(), 1);
        assert_eq!(writer.reasons[0].kind, "upstream_affected");
        assert_eq!(writer.reasons[0].source_id.as_deref(), Some("b"));
        assert!(
            crate::synthesis::reusable_result(rt, &done, member(&done, "c"))
                .unwrap()
                .is_none()
        );
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn a_changed_kei_model_invalidates_preview_before_checkpoint_or_dispatch() {
        let (fixture, mut rx, server) = fixture().await;
        let rt = &fixture.runtime;
        let team = publish(rt, &mut rx, false).await;
        republish_a(rt, &mut rx, &team, REVISED).await;
        let before = rt.teams.read(&team.id).unwrap();
        let preview = rt.teams.delivery_impact(rt, &team.id).unwrap();
        let mut config = crate::kei::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
        config
            .profiles
            .iter_mut()
            .find(|p| p.id == "native")
            .unwrap()
            .model = "second-fixture".into();
        crate::kei::save_kei_config(&rt.outer_home, &config).unwrap();
        let latest = rt.teams.delivery_impact(rt, &team.id).unwrap();
        assert_eq!(preview.waves, latest.waves);
        assert_ne!(preview.revision, latest.revision);
        assert!(rt
            .teams
            .refresh_affected(rt.clone(), &team.id, &preview.revision)
            .is_err());
        assert_eq!(json!(rt.teams.read(&team.id).unwrap()), json!(before));
        assert!(rx.try_recv().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn manual_roles_record_direct_replies_and_refresh_sibling_lanes_in_parallel() {
        let (fixture, mut rx, server) = fixture().await;
        let rt = &fixture.runtime;
        let team = rt
            .teams
            .create(
                rt,
                TeamSpec {
                    name: "Parallel review".into(),
                    goal: "Compare April shipments.".into(),
                    files: vec![],
                    agents: vec![
                        worker("a", &[]),
                        worker("b", &["a"]),
                        worker("c", &["a"]),
                        worker("d", &["b", "c"]),
                    ],
                },
            )
            .unwrap();
        rt.teams.start(rt.clone(), &team.id).unwrap();
        for _ in 0..4 {
            let req = request(&mut rx).await;
            let packet = worker_packet(&req);
            req.reply
                .send(
                    if packet["agent_id"] == "a" {
                        ORIGINAL
                    } else {
                        "Verified."
                    }
                    .into(),
                )
                .unwrap();
        }
        let first = settled(rt, &team.id).await;
        let second = republish_a(rt, &mut rx, &first, REVISED).await;
        let preview = rt.teams.delivery_impact(rt, &second.id).unwrap();
        assert_eq!(preview.waves, vec![vec!["b", "c"], vec!["d"]]);
        rt.teams
            .refresh_affected(rt.clone(), &team.id, &preview.revision)
            .unwrap();
        let left = request(&mut rx).await;
        let right = request(&mut rx).await;
        let mut ids = HashSet::new();
        for req in [left, right] {
            let packet = worker_packet(&req);
            ids.insert(packet["agent_id"].as_str().unwrap().to_owned());
            assert_eq!(packet["source_deliveries"][0]["text"], REVISED);
            req.reply.send("New figures confirmed.".into()).unwrap();
        }
        assert_eq!(ids, HashSet::from(["b".to_owned(), "c".to_owned()]));
        let last = request(&mut rx).await;
        assert_eq!(worker_packet(&last)["agent_id"], "d");
        last.reply.send("Both reviewers agreed.".into()).unwrap();
        let done = settled(rt, &team.id).await;
        assert!(rt
            .teams
            .delivery_impact(rt, &done.id)
            .unwrap()
            .lanes
            .iter()
            .all(|lane| lane.status == "current"));
        assert!(rx.try_recv().is_err());
        server.abort();
    }
}

#[tokio::test]
async fn project_results_supply_metadata_then_one_verified_publication_to_a_different_team() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    file_tools(rt);
    let create = |name: &str, role: &str| {
        let mut agent = worker(role, &[]);
        agent.delivery = Some(crate::synthesis::DeliveryKind::Independent);
        if role == "auditor" {
            agent.files = vec!["freight.md".into()];
        }
        rt.teams
            .create(
                rt,
                TeamSpec {
                    name: name.into(),
                    goal: "Compare Aurora freight data".into(),
                    agents: vec![agent],
                    files: vec![],
                },
            )
            .unwrap()
    };
    let origin = create("Aurora freight", "auditor");
    rt.teams.start(rt.clone(), &origin.id).unwrap();
    let published = "Audited shipment total was 1405 in April.";
    let original_file = "April shipments: 1405";
    let assert_redacted = |text: String| {
        // A date, UUID or digest can contain the digits of the shipment count.
        assert!(!text.contains(published) && !text.contains(original_file));
    };
    worker_tool_reply(
        request(&mut rx).await,
        "save-original",
        "write_file",
        json!({"path":"freight.md","content":original_file}),
    );
    request(&mut rx).await.reply.send(published.into()).unwrap();
    let first = settled(rt, &origin.id).await;
    assert_eq!(first.status, "completed", "{:?}", first.events);
    let mut messages = vec![aris_llm::ChatMessage::user(
        r#"{"message":"Compare Aurora"}"#,
    )];
    rt.attach_project_results(&mut messages, "Compare Aurora", None)
        .await
        .unwrap();
    let body: Value = serde_json::from_str(&messages[0].text()).unwrap();
    let pick = &body["project_results"]["results"][0];
    assert_eq!(pick["team_id"], origin.id, "{body}");
    assert_eq!(pick["agent_id"], "auditor");
    assert_redacted(body.to_string());
    let id = pick["result_id"].as_str().unwrap();
    let second = create("New comparison", "editor");
    rt.teams.start(rt.clone(), &second.id).unwrap();
    let incoming = request(&mut rx).await;
    assert!(incoming.body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["function"]["name"] == "project_results"));
    worker_tool_reply(
        incoming,
        "find",
        "project_results",
        json!({"action":"search","query":"Aurora"}),
    );
    let next = request(&mut rx).await;
    let result = next.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["tool_call_id"] == "find")
        .unwrap();
    let matches: Value = serde_json::from_str(result["content"].as_str().unwrap()).unwrap();
    assert_eq!(matches["results"][0]["result_id"], id);
    assert_redacted(matches.to_string());
    worker_tool_reply(
        next,
        "load",
        "project_results",
        json!({"action":"read","result_id":id}),
    );
    let last = request(&mut rx).await;
    let read = last.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["tool_call_id"] == "load")
        .unwrap();
    let result: Value = serde_json::from_str(read["content"].as_str().unwrap()).unwrap();
    assert_eq!(result["text"], published);
    assert_eq!(result["result"], *pick);
    assert_eq!(result["files"][0]["text"], original_file);
    last.reply
        .send("Reviewed the April source for the comparison.".into())
        .unwrap();
    let done = settled(rt, &second.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    let session = rt.sessions.get_or_load(&done.agents[0].session_id).unwrap();
    let replay = session.read().derive_messages("later");
    assert_redacted(serde_json::to_string(&replay).unwrap());
    let old = ProjectRead::received(rt, &done, "editor", "load");
    assert_eq!(old.payload, result);
    old.compare(rt, "same");
    let readers = |publisher: &Team| {
        let author = &publisher.agents[0];
        crate::project_results::readers(
            rt,
            &publisher.id,
            &author.id,
            &author.session_id,
            author.run_id.as_deref().unwrap(),
        )
    };
    let link =
        |current| crate::project_results::link(rt, &old.session_id, &old.turn_id, id, current);
    let list = readers(&first).unwrap();
    assert_eq!(list["readers"].as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list["incomplete"], false);
    let row = &list["readers"][0];
    assert_eq!(row["id"], done.id);
    assert_eq!(row["agent_id"], "editor");
    assert_eq!(row["session_id"], old.session_id);
    assert_eq!(row["turn_id"], old.turn_id);
    assert_eq!(row["result_id"], id);
    assert_eq!(row["current"], true);
    assert_eq!(row["reads"], 1);
    let location = link(id).unwrap();
    assert_eq!(location["publisher"], list["publisher"]);
    assert_eq!(location["run_id"], list["run_id"]);
    assert_redacted(location.to_string());
    assert_redacted(list.to_string());
    let compare = |runtime: &Runtime, recipient: &str| {
        crate::project_results::compare(runtime, recipient, &old.turn_id, id)
    };
    assert!(compare(rt, &first.agents[0].session_id).is_err());
    let copied = rt
        .sessions
        .insert(session.read().fork_clone())
        .read()
        .id
        .clone();
    assert_eq!(compare(rt, &copied).unwrap()["native_read"], false);
    assert!(crate::project_results::link(rt, &copied, &old.turn_id, id, id).is_err());
    assert_eq!(readers(&first).unwrap(), list);

    let ctx = |runtime: &crate::Runtime| aris_tools::ToolContext {
        agent_id: runtime.sessions.create().read().id.clone(),
        cwd: runtime.workspace_root.clone(),
        workspace_outer: runtime.workspace_outer.clone(),
        outer_home: runtime.outer_home.clone(),
        cancel: tokio::sync::watch::channel(false).1,
    };
    let caller = ctx(rt);
    assert!(compare(rt, &caller.agent_id).is_err());
    let tool = rt.tools.get("project_results").unwrap();
    let args = json!({"action":"read","result_id":id});
    assert!(tool
        .call(args.clone(), &caller)
        .await
        .unwrap()
        .contains(published));
    for bad in ["../other", "1234", &format!("{}.{:064}", origin.id, 0)] {
        assert!(tool
            .call(json!({"action":"read","result_id":bad}), &caller)
            .await
            .is_err());
    }
    let sibling = crate::Runtime::bootstrap_project(
        rt.config.clone(),
        rt.workspace_root.join("copy").join("workspace"),
        crate::DeepSeekClient::new(rt.llm.config()).unwrap(),
        Arc::new(aris_tools::ToolRegistry::new()),
        rt,
    )
    .unwrap();
    let elsewhere = ctx(&sibling);
    assert!(compare(&sibling, &old.session_id).is_err());
    assert!(tool.call(args.clone(), &elsewhere).await.is_err());
    let other_tool = sibling.tools.get("project_results").unwrap();
    assert!(other_tool.call(args.clone(), &elsewhere).await.is_err());
    let query = json!({"action":"search","query":"Aurora"});
    let other_hits = other_tool.call(query.clone(), &elsewhere).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&other_hits).unwrap()["matches"],
        0
    );
    for enabled in [false, true] {
        rt.update_settings(crate::SettingsPatch {
            memory_inject: Some(enabled),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(tool.call(args.clone(), &caller).await.is_ok(), enabled);
        assert_eq!(tool.call(query.clone(), &caller).await.is_ok(), enabled);
        assert_eq!(compare(rt, &old.session_id).is_ok(), enabled);
        assert_eq!(readers(&first).is_ok(), enabled);
        assert_eq!(link(id).is_ok(), enabled);
    }
    // A sidebar rename changes the catalog ID but never rewrites the name
    // at read time. The same publishing turn should still compare cleanly.
    crate::projects::edit_conversation(
        rt,
        &rt.workspace_root,
        &rt.workspace_outer,
        "team",
        &first.id,
        crate::projects::ConversationEdit::Rename("Aurora freight April".into()),
    )
    .unwrap();
    let renamed = old.compare(rt, "changed");
    assert_eq!(renamed["before"]["result"]["team_name"], "Aurora freight");
    assert_eq!(
        renamed["current"]["result"]["team_name"],
        "Aurora freight April"
    );
    assert_eq!(
        renamed["before"]["result"]["turn_id"],
        renamed["current"]["result"]["turn_id"]
    );
    assert_eq!(renamed["before"]["files"], renamed["current"]["files"]);
    let after_rename = readers(&first).unwrap();
    assert_eq!(after_rename["readers"][0], *row);
    assert!(link(id).is_err());
    assert_eq!(
        link(after_rename["publisher"]["result_id"].as_str().unwrap()).unwrap()["current"],
        true
    );
    // A new publication overwrites the same path. The recipient must still
    // be able to compare the exact original bytes it saw with the new ones.
    rt.teams
        .chat_message(
            &first.id,
            Some("auditor"),
            "Correct the April shipment count.",
        )
        .unwrap();
    rt.teams.start(rt.clone(), &first.id).unwrap();
    worker_tool_reply(
        request(&mut rx).await,
        "save-correction",
        "write_file",
        json!({"path":"freight.md","content":"April shipments: 1410"}),
    );
    let revised = "April shipment total corrected to 1410.";
    request(&mut rx).await.reply.send(revised.into()).unwrap();
    let updated = settled(rt, &first.id).await;
    assert_eq!(updated.status, "completed", "{:?}", updated.events);
    assert!(tool.call(args, &caller).await.is_err());
    let changed = old.compare(rt, "changed");
    assert_eq!(changed.get("reread"), Some(&Value::Null));
    let current = &changed["current"];
    assert_eq!(current["text"], revised);
    assert_eq!(current["files"][0]["path"], "freight.md");
    assert_eq!(current["files"][0]["text"], "April shipments: 1410");
    assert_ne!(current["files"][0]["sha256"], result["files"][0]["sha256"]);
    let latest = json!({"action":"read","result_id":current["result"]["result_id"]});
    let verified = tool.call(latest.clone(), &caller).await.unwrap();
    assert_eq!(serde_json::from_str::<Value>(&verified).unwrap(), *current);
    // Calling a handler directly leaves no native receipt. A real second
    // worker read advances the existing row rather than adding another one.
    assert!(readers(&first).is_err());
    let stale = readers(&updated).unwrap();
    assert_eq!(stale["readers"].as_array().unwrap().len(), 1);
    assert_eq!(stale["readers"][0]["current"], false);
    assert_eq!(stale["readers"][0]["result_id"], id);
    let current_id = current["result"]["result_id"].as_str().unwrap();
    assert_eq!(link(current_id).unwrap()["reread"], false);
    rt.teams
        .chat_message(&done.id, Some("editor"), "Recheck April.")
        .unwrap();
    rt.teams.start(rt.clone(), &done.id).unwrap();
    worker_tool_reply(
        request(&mut rx).await,
        "recheck",
        "project_results",
        latest.clone(),
    );
    request(&mut rx)
        .await
        .reply
        .send("Checked the corrected report.".into())
        .unwrap();
    assert_eq!(settled(rt, &done.id).await.status, "completed");
    let fresh = readers(&updated).unwrap();
    assert_eq!(fresh["readers"].as_array().unwrap().len(), 1);
    assert_eq!(fresh["readers"][0]["reads"], 2);
    assert_eq!(fresh["readers"][0]["current"], true);
    assert_eq!(fresh["readers"][0]["result_id"], current_id);
    assert_eq!(link(current_id).unwrap()["reread"], true);
    crate::projects::edit_conversation(
        rt,
        &rt.workspace_root,
        &rt.workspace_outer,
        "team",
        &origin.id,
        crate::projects::ConversationEdit::Rename("Freight corrected".into()),
    )
    .unwrap();
    let renamed = old.compare(rt, "changed");
    assert_eq!(renamed["native_read"], true);
    assert_eq!(renamed["reread"]["result"], current["result"]);
    let after = readers(&updated).unwrap();
    assert_eq!(after["readers"], fresh["readers"]);
    assert_eq!(
        link(after["publisher"]["result_id"].as_str().unwrap()).unwrap()["reread"],
        true
    );
    crate::projects::edit_conversation(
        rt,
        &rt.workspace_root,
        &rt.workspace_outer,
        "team",
        &origin.id,
        crate::projects::ConversationEdit::Archive(true),
    )
    .unwrap();
    assert!(tool.call(latest, &caller).await.is_err());
    assert!(readers(&updated).is_err());
    assert!(link(current_id).is_err());
    old.compare(rt, "unavailable");
    crate::projects::edit_conversation(
        rt,
        &rt.workspace_root,
        &rt.workspace_outer,
        "team",
        &done.id,
        crate::projects::ConversationEdit::Archive(true),
    )
    .unwrap();
    assert!(compare(rt, &old.session_id).is_err());
    assert!(!tool
        .call(query, &caller)
        .await
        .unwrap()
        .contains(&origin.id));
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn model_evidence_uses_completed_worker_requests_in_this_project() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    let team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Routing evidence".into(),
                goal: "Analyze the provided observations".into(),
                agents: vec![worker("observer", &[])],
                files: vec![],
            },
        )
        .unwrap();
    rt.teams.start(rt.clone(), &team.id).unwrap();
    let work = request(&mut rx).await;
    let model = work.body["model"].as_str().unwrap().to_owned();
    assert_eq!(worker_packet(&work)["role"], "analyst");
    assert!(crate::model_evidence::collect(rt).is_empty());
    work.reply.send("Observations summarized.".into()).unwrap();
    let terminal = settled(rt, &team.id).await;
    assert_eq!(terminal.status, "completed");
    let reviewer = request(&mut rx).await;
    reviewer
        .reply
        .send(json!({"summary":"Review completed", "findings":[], "proposal":null}).to_string())
        .unwrap();
    crate::workflow_reviewer::wait_for_team(rt, &terminal)
        .await
        .unwrap();
    let evidence = crate::model_evidence::collect(rt);
    assert_eq!(evidence.len(), 1);
    let counts = &evidence[&(model, "analysis".to_owned())];
    assert_eq!((counts.turns, counts.completed, counts.verified), (1, 1, 0));
    assert!(counts.median_ms.is_some());
    crate::workflow_reviewer::clear_memory(rt).unwrap();
    assert!(crate::model_evidence::enabled(rt));
    assert!(crate::model_evidence::collect(rt).is_empty());
    rt.update_settings(crate::SettingsPatch {
        memory_inject: Some(false),
        ..Default::default()
    })
    .unwrap();
    assert!(!crate::model_evidence::enabled(rt));
    assert!(crate::model_evidence::collect(rt).is_empty());
    server.abort();
}

#[tokio::test]
async fn model_receipt_survives_a_failed_first_worker_call_with_learning_off() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    let team = start_short_admin_dispatch(rt, vec![worker("check", &[])]);
    let failed = request(&mut rx).await;
    failed
        .reply
        .send("LOCAL_TOOL_FIXTURE:{invalid".into())
        .unwrap();
    let end = settled(rt, &team.id).await;
    assert_eq!(end.status, "failed");
    let sid = &end.agents[0].session_id;
    let saved = rt.sessions.durable_snapshot(sid).unwrap().unwrap();
    let rows =
        crate::model_usage::attempts(&rt.outer_home, &rt.workspace_root, Some(sid), None).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(saved.events.iter().any(|event| matches!(event,
        crate::SessionEvent::ModelReceipt { id, turn_id, receipt, .. }
            if Some(id) == rows[0].event_id.as_ref() && Some(turn_id) == rows[0].turn_id.as_ref()
                && receipt.stage == "worker" && receipt.transport.status == aris_llm::AttemptStatus::Failed
    )));
    server.abort();
}

#[tokio::test]
async fn memory_updates_refresh_an_active_lane_and_leave_a_finished_reply_and_its_trace_alone() {
    use crate::{project_memory::UpdateStage, SessionEvent};
    let (fixture, mut requests, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    let old = rt
        .project_memory
        .save("定价依据", "旧版快照-4417", None)
        .unwrap();
    let team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "运价复盘".into(),
                goal: "平行核对运价".into(),
                agents: ["reviewer", "editor"]
                    .into_iter()
                    .map(|name| {
                        let mut agent = worker(name, &[]);
                        agent.delivery = Some(crate::synthesis::DeliveryKind::Independent);
                        agent
                    })
                    .collect(),
                files: vec![],
            },
        )
        .unwrap();
    rt.teams.start(rt.clone(), &team.id).unwrap();
    let a = request(&mut requests).await;
    let b = request(&mut requests).await;
    let (active, terminal) = if worker_packet(&a)["agent_id"] == "editor" {
        (a, b)
    } else {
        (b, a)
    };
    for req in [&active, &terminal] {
        assert!(req.body["messages"].to_string().contains("旧版快照-4417"));
    }
    worker_tool_reply(
        active,
        "old-search",
        crate::project_memory::SEARCH,
        json!({"query":"定价依据"}),
    );
    let before = request(&mut requests).await;
    assert_eq!(worker_packet(&before)["agent_id"], "editor");
    assert!(before.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["tool_call_id"] == "old-search"
            && m["content"].to_string().contains("旧版快照-4417")));
    let other =
        crate::project_memory::ProjectMemory::open(&rt.outer_home, &rt.workspace_root).unwrap();
    let new = other
        .save(
            "新定价依据",
            "新版快照-8032",
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap();
    terminal.reply.send("第一轮检查完成。".into()).unwrap();
    worker_tool_reply(
        before,
        "second-search",
        crate::project_memory::SEARCH,
        json!({"query":"定价依据"}),
    );
    let refreshed = request(&mut requests).await;
    assert_eq!(worker_packet(&refreshed)["agent_id"], "editor");
    let messages = refreshed.body["messages"].to_string();
    assert!(messages.contains("新版快照-8032") && !messages.contains("旧版快照-4417"));
    assert!(messages.contains("Project memory changed during this task"));
    assert!(messages.contains("edit_focus") && messages.contains("title_changed"));
    worker_tool_reply(
        refreshed,
        "new-search",
        crate::project_memory::SEARCH,
        json!({"query":"定价依据"}),
    );
    let again = request(&mut requests).await;
    assert!(again.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["tool_call_id"] == "new-search"
            && m["content"].to_string().contains("新版快照-8032")));
    assert!(!again.body["messages"].to_string().contains("旧版快照-4417"));
    again.reply.send("第二轮检查完成。".into()).unwrap();
    let done = settled(rt, &team.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    assert!(requests.try_recv().is_err());
    assert!(rt.project_memory.active_turns(&old.id).is_empty());
    for member in &done.agents {
        let chat = rt
            .sessions
            .durable_snapshot(&member.session_id)
            .unwrap()
            .unwrap();
        let active = member.id == "editor";
        let notes: Vec<_> = chat
            .events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::MemoryUpdate {
                    stage,
                    changes,
                    model_call_id,
                    ..
                } => Some((stage, changes, model_call_id)),
                _ => None,
            })
            .collect();
        assert_eq!(notes.len(), 1);
        assert_eq!(
            *notes[0].0,
            if active {
                UpdateStage::Refreshed
            } else {
                UpdateStage::Late
            }
        );
        assert_eq!(
            notes[0].1[0].current.as_ref().unwrap().updated_at,
            new.updated_at
        );
        let calls: Vec<_> = chat
            .events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::ModelReceipt { receipt, .. } if receipt.stage == "worker" => {
                    Some(&receipt.transport.call_id)
                }
                _ => None,
            })
            .collect();
        // It is the third of four calls, not the one producing the final answer.
        assert_eq!(calls.len(), if active { 4 } else { 1 });
        assert_eq!(notes[0].2.as_ref(), calls.get(2).copied());
        let refs = chat
            .events
            .iter()
            .rev()
            .find_map(|event| match event {
                SessionEvent::MemoryTrace { references, .. } => Some(references),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            refs.iter()
                .any(|r| r.updated_at == new.updated_at && r.provided),
            active
        );
        assert!(refs
            .iter()
            .any(|r| r.updated_at == old.updated_at && r.provided));
        assert_eq!(
            chat.events
                .iter()
                .filter(|e| matches!(e, SessionEvent::TurnStart { .. }))
                .count(),
            1
        );
    }
    server.abort();
}

#[tokio::test]
async fn memory_updates_disabling_reads_mid_chat_rebuilds_tools_and_removes_the_old_prompt() {
    use crate::{project_memory::UpdateStage, SessionEvent};
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    rt.project_memory
        .save("服务范围", "仅内区-4419", None)
        .unwrap();
    let session = rt.sessions.create();
    let (tx, mut events) = mpsc::channel(256);
    let _handle = crate::AgentLoop::new(rt.clone())
        .run_turn(session.clone(), "核对服务范围".into(), tx)
        .await
        .unwrap();
    let first = request(&mut rx).await;
    worker_tool_reply(
        first,
        "lookup",
        crate::project_memory::SEARCH,
        json!({"query":"服务范围"}),
    );
    let second = request(&mut rx).await;
    let has_tool = |req: &Request, name: &str| {
        req.body["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["function"]["name"] == name))
    };
    assert!(has_tool(&second, crate::project_memory::SEARCH));
    assert!(has_tool(&second, crate::project_results::NAME));
    assert!(second.body["messages"].to_string().contains("仅内区-4419"));
    rt.update_settings(crate::SettingsPatch {
        memory_inject: Some(false),
        ..Default::default()
    })
    .unwrap();
    worker_tool_reply(
        second,
        "lookup-again",
        crate::project_memory::SEARCH,
        json!({"query":"服务范围"}),
    );
    let hidden = request(&mut rx).await;
    assert!(!has_tool(&hidden, crate::project_memory::SEARCH));
    assert!(!has_tool(&hidden, crate::project_results::NAME));
    assert!(!hidden.body["messages"].to_string().contains("仅内区-4419"));
    hidden.reply.send("请补充本次服务范围。".into()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while let Some(event) = events.recv().await {
            if matches!(event, crate::AgentEvent::Done) {
                return;
            }
        }
        panic!("missing turn completion");
    })
    .await
    .unwrap();
    let chat = session.read();
    assert!(chat
        .events
        .iter()
        .any(|e| matches!(e,SessionEvent::MemoryUpdate{
        stage: UpdateStage::Refreshed, changes, ..
    } if changes.len() == 1 && changes[0].kind == crate::project_memory::ChangeKind::Disabled)));
    assert!(!chat
        .fork_clone()
        .events
        .iter()
        .any(|e| matches!(e, SessionEvent::MemoryUpdate { .. })));
    assert!(!chat.transcript_lines().join("\n").contains("仅内区-4419"));
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn memory_updates_discard_an_unexecuted_write_then_run_the_corrected_action_once() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let runtime = &fixture.runtime;
    runtime.settings.write().approval = crate::ApprovalPolicy::Never;
    let original = runtime
        .project_memory
        .save("校验口径", "按月统计-19", None)
        .unwrap();
    let session = runtime.sessions.create();
    let (tx, _events) = mpsc::channel(256);
    let _handle = crate::AgentLoop::new(runtime.clone())
        .run_turn(session.clone(), "请根据口径更新提示语".into(), tx)
        .await
        .unwrap();
    let first = request(&mut rx).await;
    assert!(first.body["messages"].to_string().contains("按月统计-19"));
    runtime
        .project_memory
        .save(
            "校验口径",
            "按周统计-60",
            Some((&original.id, &original.updated_at.to_rfc3339())),
        )
        .unwrap();
    worker_tool_reply(
        first,
        "stale",
        crate::project_memory::SAVE,
        json!({"title":"过时的写入", "content":"不应执行"}),
    );
    let corrected = request(&mut rx).await;
    let messages = corrected.body["messages"].to_string();
    assert!(messages.contains("按周统计-60") && !messages.contains("按月统计-19"));
    assert!(messages.contains("discarded that unexecuted batch"));
    assert_eq!(runtime.project_memory.list().unwrap().len(), 1);
    worker_tool_reply(
        corrected,
        "accepted",
        crate::project_memory::SAVE,
        json!({"title":"提示语", "content":"每周确认一次"}),
    );
    let final_request = request(&mut rx).await;
    assert!(final_request.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["tool_call_id"] == "accepted" && m["content"].to_string().contains("saved")));
    let all = runtime.project_memory.list().unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|entry| entry.content == "每周确认一次"));
    final_request.reply.send("提示语已更新。".into()).unwrap();
    let review = request(&mut rx).await;
    assert!(review.body["messages"]
        .to_string()
        .contains("memory_updates"));
    review
        .reply
        .send(json!({"summary":"完成","memory_checks":[]}).to_string())
        .unwrap();
    let (id, turn) = {
        let chat = session.read();
        assert!(!serde_json::to_string(&chat.events)
            .unwrap()
            .contains("过时的写入"));
        assert_eq!(
            chat.events
                .iter()
                .filter(|e| matches!(e, crate::SessionEvent::ToolCall { .. }))
                .count(),
            1
        );
        let turn = chat
            .events
            .iter()
            .find_map(|e| match e {
                crate::SessionEvent::TurnStart { id, .. } => Some(id.clone()),
                _ => None,
            })
            .unwrap();
        (chat.id.clone(), turn)
    };
    crate::workflow_reviewer::wait_for_revision(runtime, "chat", &id, &turn)
        .await
        .unwrap();
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_memory_proposals_link_worker_turns_and_require_explicit_team_lookup() {
    use crate::project_memory::{PROPOSE, SEARCH};

    fn result(req: &Request, id: &str) -> Value {
        let reply = req.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["role"] == "tool" && m["tool_call_id"] == id)
            .unwrap();
        serde_json::from_str(reply["content"].as_str().unwrap())
            .unwrap_or_else(|e| panic!("{id}: {e}: {reply}"))
    }

    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.settings.write().approval = crate::ApprovalPolicy::Never;
    let note = rt.project_memory.save("主色", "天青色", None).unwrap();
    let create = |name: &str| {
        rt.teams
            .create(
                rt,
                TeamSpec {
                    name: name.into(),
                    goal: "分别提出主色方案，保留正式记忆".into(),
                    agents: ["web", "mobile"]
                        .into_iter()
                        .map(|id| {
                            let mut agent = worker(id, &[]);
                            agent.delivery = Some(crate::synthesis::DeliveryKind::Independent);
                            agent
                        })
                        .collect(),
                    files: vec![],
                },
            )
            .unwrap()
    };
    let team = create("品牌设计");
    rt.teams.start(rt.clone(), &team.id).unwrap();
    // Neither worker can advance until both are in flight. Both fetch the
    // exact same official version before either is allowed to propose.
    let first = [request(&mut rx).await, request(&mut rx).await];
    assert_ne!(
        worker_packet(&first[0])["agent_id"],
        worker_packet(&first[1])["agent_id"]
    );
    for req in first {
        assert!(req.body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["function"]["name"] == PROPOSE));
        worker_tool_reply(req, "baseline", SEARCH, json!({"query":""}));
    }
    for req in [request(&mut rx).await, request(&mut rx).await] {
        let baseline = result(&req, "baseline");
        let base = &baseline["entries"][0];
        assert_eq!(base, &json!(note));
        let packet = worker_packet(&req);
        let id = packet["agent_id"].as_str().unwrap();
        worker_tool_reply(
            req,
            "draft",
            PROPOSE,
            json!({
                "id":base["id"],"updated_at":base["updated_at"],"name":id,
                "title":base["title"],"content":format!("备选色-{id}")
            }),
        );
    }
    let a = request(&mut rx).await;
    let b = request(&mut rx).await;
    let (web, mobile) = if worker_packet(&a)["agent_id"] == "web" {
        (a, b)
    } else {
        (b, a)
    };
    let view = rt.project_memory.proposals(&note.id).unwrap();
    assert_eq!(view.current, note);
    assert_eq!(view.current_version, 1);
    assert_eq!(view.proposals.len(), 2);
    let mut turns = std::collections::HashSet::new();
    for (id, req) in [("web", &web), ("mobile", &mobile)] {
        let receipt = result(req, "draft");
        assert_eq!(receipt["status"], "pending_user_review");
        assert_eq!(receipt["official_changed"], false);
        let draft = view.proposals.iter().find(|p| p.name == id).unwrap();
        assert_eq!(receipt["proposal_id"], draft.id);
        assert_eq!(draft.base_version, 1);
        assert_eq!(draft.versions.len(), 1);
        assert_eq!(draft.versions[0].content, format!("备选色-{id}"));
        let actor = &draft.versions[0].actor;
        let agent = team.agents.iter().find(|a| a.id == id).unwrap();
        assert_eq!(actor.kind, "agent");
        assert_eq!(actor.team_id.as_deref(), Some(team.id.as_str()));
        assert_eq!(actor.agent_id.as_deref(), Some(id));
        assert_eq!(actor.session_id.as_deref(), Some(agent.session_id.as_str()));
        assert_eq!(
            actor.model.as_deref(),
            Some(req.body["model"].as_str().unwrap())
        );
        let turn = actor.turn_id.as_deref().unwrap();
        assert!(turns.insert(turn));
        let rows = crate::model_usage::attempts(
            &rt.outer_home,
            &rt.workspace_root,
            Some(&agent.session_id),
            Some(turn),
        )
        .unwrap();
        assert_eq!(rows.len(), 2); // lookup and proposal, before the next response
        assert!(rows
            .iter()
            .all(|r| r.payload.stage.as_deref() == Some("worker")
                && r.payload.usage.requested_model.as_deref() == req.body["model"].as_str()
                && r.payload.transport.as_ref().unwrap().status
                    == aris_llm::AttemptStatus::Success));
    }

    let peer = result(&mobile, "draft");
    let lookup = json!({"query":"", "id":note.id, "proposal_id":peer["proposal_id"]});
    assert!(!web.body["messages"].to_string().contains("备选色-mobile"));
    worker_tool_reply(web, "ordinary", SEARCH, json!({"query":""}));
    let web = request(&mut rx).await;
    let ordinary = result(&web, "ordinary");
    assert_eq!(ordinary["entries"], json!([note]));
    assert!(!ordinary.to_string().contains("备选色"));
    worker_tool_reply(web, "peer", SEARCH, lookup.clone());
    let web = request(&mut rx).await;
    let read = result(&web, "peer");
    assert_eq!(read["proposal"]["proposal_id"], peer["proposal_id"]);
    assert_eq!(read["proposal"]["status"], "pending_user_review");
    assert_eq!(read["proposal"]["content"], "备选色-mobile");

    // Same project and same agent name, but another team. An exact ID alone
    // does not grant access even though the official note is visible.
    let other = create("其他团队");
    assert_ne!(team.id, other.id);
    let ctx = aris_tools::ToolContext {
        agent_id: other.agents[0].session_id.clone(),
        cwd: rt.workspace_root.clone(),
        workspace_outer: rt.workspace_outer.clone(),
        outer_home: rt.outer_home.clone(),
        cancel: tokio::sync::watch::channel(false).1,
    };
    let search = rt.tools.get(SEARCH).unwrap();
    let visible = search.call(json!({"query":""}), &ctx).await.unwrap();
    assert!(visible.contains("天青色") && !visible.contains("备选色"));
    assert!(search.call(lookup, &ctx).await.is_err());
    web.reply
        .send("交叉审阅完成，等待用户选择。".into())
        .unwrap();
    mobile.reply.send("方案已提交。".into()).unwrap();
    let done = settled(rt, &team.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    request(&mut rx)
        .await
        .reply
        .send(json!({"summary":"保留用户当前选择","findings":[],"memory_checks":[]}).to_string())
        .unwrap();
    crate::workflow_reviewer::wait_for_team(rt, &done)
        .await
        .unwrap();
    assert_eq!(
        rt.project_memory
            .proposals(&note.id)
            .unwrap()
            .proposals
            .len(),
        2
    );
    assert_eq!(rt.project_memory.history(Some(&note.id)).unwrap().len(), 1);
    assert_eq!(rt.project_memory.list().unwrap(), vec![note]);
    server.abort();
}

#[tokio::test]
async fn returning_chat_sees_an_edit_to_a_cited_note_once_on_the_next_relevant_request() {
    use crate::{project_memory::UpdateStage, AgentEvent, SessionEvent};
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    assert_eq!(rt.memory_access(), (true, true));
    let _reviews = rt.reviewer_drain.lock().await;
    let session = rt.sessions.create();
    session.write().cwd = Some(rt.workspace_root.to_string_lossy().into_owned());
    assert!(rt.session_in_project(&session.read()));
    let sid = session.read().id.clone();
    let agent = crate::AgentLoop::new(rt.clone());
    let mut note = rt
        .project_memory
        .save("投放预算", "预算：10\n渠道：甲", None)
        .unwrap();
    let original = note.updated_at;
    let mut turns = Vec::new();
    let replies = ["已核对。【记忆：投放预算】", "已核对。", "已核对。"];
    for (i, reply) in replies.into_iter().enumerate() {
        if i == 1 {
            let other =
                crate::project_memory::ProjectMemory::open(&rt.outer_home, &rt.workspace_root)
                    .unwrap();
            note = other
                .save(
                    "投放预算",
                    "预算：20\n渠道：甲",
                    Some((&note.id, &original.to_rfc3339())),
                )
                .unwrap();
            assert!(tokio::time::timeout(Duration::from_millis(50), rx.recv())
                .await
                .is_err());
        }
        let (tx, mut events) = mpsc::channel(256);
        agent
            .run_turn(session.clone(), "核对投放预算".into(), tx)
            .await
            .unwrap();
        let req = request(&mut rx).await;
        let messages = &req.body["messages"];
        let memory: Value = messages
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|m| m["content"].as_str()?.split_once("## project_memory\n"))
            .find_map(|(_, tail)| serde_json::from_str(tail.lines().next()?).ok())
            .unwrap();
        let entry = &memory["entries"][0];
        assert_eq!(entry["id"], note.id);
        if i > 0 {
            assert!(!messages.to_string().contains("预算：10"));
        }
        if i == 1 {
            assert!(entry["edit_focus"].is_object() && entry.get("content").is_none());
            assert_eq!(
                entry["content_parts"],
                json!([{"new":"预算：20"}, "\n渠道：甲"])
            );
        } else {
            assert!(memory.get("edit_guide").is_none() && entry.get("edit_focus").is_none());
            assert_eq!(entry["content"], note.content);
        }
        req.reply.send(reply.into()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match events.recv().await.unwrap() {
                    AgentEvent::TurnStarted(id) => turns.push(id),
                    AgentEvent::Done => break,
                    AgentEvent::Error(error) => panic!("{error}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(session.read().id, sid);
    }
    assert!(rx.try_recv().is_err());
    let chat = session.read();
    let mut updates = chat.events.iter().filter_map(|e| match e {
        SessionEvent::MemoryUpdate {
            turn_id,
            model_call_id,
            stage,
            changes,
            ..
        } => Some((turn_id, stage, changes, model_call_id)),
        _ => None,
    });
    let (turn, stage, changes, call) = updates.next().unwrap();
    assert!(updates.next().is_none());
    assert_eq!(turn, &turns[1]);
    assert!(chat.events.iter().any(|event| matches!(event,
        SessionEvent::ModelReceipt { turn_id, receipt, .. }
            if turn_id == turn && receipt.stage == "chat"
                && call.as_ref() == Some(&receipt.transport.call_id))));
    assert_eq!(*stage, UpdateStage::Refreshed);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].previous.id, note.id);
    assert_eq!(changes[0].previous.updated_at, original);
    let current = changes[0].current.as_ref().unwrap();
    assert_eq!(current.id, note.id);
    assert_eq!(current.updated_at, note.updated_at);
    server.abort();
}

#[tokio::test]
async fn project_memory_search_and_injection_trace_the_same_answer_without_an_extra_round() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let runtime = &fixture.runtime;
    runtime.settings.write().approval = crate::ApprovalPolicy::Never;
    let brand = runtime
        .project_memory
        .save("配色约定", "按钮采用天青色", None)
        .unwrap();
    let size = runtime
        .project_memory
        .save("版式尺寸", "横向", None)
        .unwrap();
    let session = runtime.sessions.create();
    let (tx, _events) = mpsc::channel(256);
    crate::AgentLoop::new(runtime.clone())
        .run_turn(session.clone(), "核对项目记忆里的配色约定".into(), tx)
        .await
        .unwrap();
    let first = request(&mut rx).await;
    assert!(first.body["messages"]
        .to_string()
        .contains("按钮采用天青色"));
    let live = runtime.project_memory.active_turns(&brand.id);
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].session_id, session.read().id);
    assert!(live[0].references[0].provided && !live[0].references[0].searched);
    let impact = || {
        runtime
            .project_memory
            .impact(&brand.id, &runtime.sessions, &runtime.workspace_outer)
            .unwrap()
            .rows
    };
    let initial = impact();
    assert_eq!(initial.len(), 1);
    assert!(initial[0].active && initial[0].provided && !initial[0].searched);
    assert_eq!(initial[0].turn_id, live[0].turn_id);
    assert!(initial[0].assistant_id.is_none());
    worker_tool_reply(
        first,
        "colour-search",
        crate::project_memory::SEARCH,
        json!({"query":"配色约定"}),
    );
    let answer = request(&mut rx).await;
    let result = answer.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["role"] == "tool")
        .unwrap();
    assert!(result["content"]
        .as_str()
        .unwrap()
        .contains("按钮采用天青色"));
    let searched = runtime.project_memory.active_turns(&brand.id);
    assert_eq!(searched.len(), 1);
    assert_eq!(searched[0].turn_id, live[0].turn_id);
    assert!(searched[0].references[0].searched && !searched[0].references[0].cited);
    let pending = impact();
    assert_eq!(pending.len(), 1);
    assert!(pending[0].active && pending[0].searched && !pending[0].cited);
    answer
        .reply
        .send("按钮采用天青色。【记忆：配色约定】".into())
        .unwrap();
    let review = request(&mut rx).await;
    assert!(runtime.project_memory.active_turns(&brand.id).is_empty());
    let finished = impact();
    assert_eq!(finished.len(), 1);
    assert!(!finished[0].active && finished[0].searched && finished[0].cited);
    assert!(review.body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("memory_checks"));
    review
        .reply
        .send(json!({"summary":"核对完成","memory_checks":[]}).to_string())
        .unwrap();
    let (sid, turn) = {
        let chat = session.read();
        let traces: Vec<_> = chat
            .events
            .iter()
            .filter_map(|e| match e {
                crate::SessionEvent::MemoryTrace {
                    assistant_id,
                    turn_id,
                    references,
                    ..
                } => Some((assistant_id, turn_id, references)),
                _ => None,
            })
            .collect();
        assert_eq!(traces.len(), 1);
        let (answer_id, turn_id, refs) = traces[0];
        assert_eq!(turn_id, &live[0].turn_id);
        assert_eq!(Some(answer_id), finished[0].assistant_id.as_ref());
        assert!(chat.events.iter().any(
            |e| matches!(e,crate::SessionEvent::AssistantMessage{id,text,..}
            if id==answer_id && text.contains("【记忆：配色约定】"))
        ));
        assert_eq!(refs.len(), 2);
        let colour = refs.iter().find(|r| r.id == brand.id).unwrap();
        assert!(colour.provided && colour.searched && colour.cited);
        let format = refs.iter().find(|r| r.id == size.id).unwrap();
        assert!(format.provided && !format.searched && !format.cited);
        (chat.id.clone(), turn_id.clone())
    };
    crate::workflow_reviewer::wait_for_revision(runtime, "chat", &sid, &turn)
        .await
        .unwrap();
    // The two model calls around a memory search belong to this answer.
    // The review shares the session, but is not part of the user's turn.
    let rows = crate::model_usage::attempts(
        &runtime.outer_home,
        &runtime.workspace_root,
        Some(&sid),
        Some(&turn),
    )
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|r| r.payload.stage.as_deref() == Some("chat")));
    assert_ne!(
        rows[0].payload.transport.as_ref().unwrap().call_id,
        rows[1].payload.transport.as_ref().unwrap().call_id
    );
    assert_eq!(
        session
            .read()
            .events
            .iter()
            .filter(|e| matches!(e, crate::SessionEvent::ModelReceipt { .. }))
            .count(),
        2
    );
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn project_memory_is_reviewed_in_the_existing_single_chat_review_request() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.project_memory
        .save("品牌色", "视觉主色采用天青色", None)
        .unwrap();
    rt.project_memory
        .save("视觉规范", "天青色是项目主色", None)
        .unwrap();
    let before = rt.project_memory.list().unwrap();
    let session = rt.sessions.create();
    let (tx, _events) = mpsc::channel(256);
    crate::AgentLoop::new(rt.clone())
        .run_turn(session.clone(), "说明今天的工作".into(), tx)
        .await
        .unwrap();
    request(&mut rx).await.reply.send("已完成".into()).unwrap();
    let review = request(&mut rx).await;
    let messages = &review.body["messages"];
    assert!(messages[0]["content"]
        .as_str()
        .unwrap()
        .contains("memory_checks"));
    let body: Value = serde_json::from_str(messages[1]["content"].as_str().unwrap()).unwrap();
    let records = &body["project_memory"]["records"];
    assert_eq!(records.as_array().unwrap().len(), 2);
    review.reply.send(json!({"summary":"本轮已完成","memory_checks":[
        {"kind":"equivalent","a":0,"b":1,"quote_a":records[0]["content"],"quote_b":records[1]["content"],"reason":"两条记忆给出了相同的主色"},
        {"kind":"delete","a":10},42
    ]}).to_string()).unwrap();
    let (sid, turn) = {
        let s = session.read();
        (
            s.id.clone(),
            s.events
                .iter()
                .find_map(|e| match e {
                    crate::SessionEvent::TurnStart { id, .. } => Some(id.clone()),
                    _ => None,
                })
                .unwrap(),
        )
    };
    crate::workflow_reviewer::wait_for_revision(rt, "chat", &sid, &turn)
        .await
        .unwrap();
    let report = crate::workflow_reviewer::get(rt, Some("session"), Some(&sid)).unwrap();
    assert_eq!(report["review"]["memory_review"]["duplicate"], 1);
    assert_eq!(report["review"]["memory_review"]["merged"], 0);
    assert_eq!(rt.project_memory.list().unwrap(), before);
    assert_eq!(rt.project_context("")["total"], 2);
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn clearing_memory_while_reviewer_waits_keeps_report_without_relearning() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let runtime = &fixture.runtime;
    runtime.project_memory.save("主色", "天青色", None).unwrap();
    runtime
        .project_memory
        .save("主色：", "天青色", None)
        .unwrap();
    let mut team = runtime
        .teams
        .create(
            runtime,
            TeamSpec {
                name: "clear during review".into(),
                goal: "rank dependencies of a scientific workflow".into(),
                agents: vec![
                    worker("a", &[]),
                    worker("b", &[]),
                    worker("c", &[]),
                    worker("d", &["c"]),
                ],
                files: vec![],
            },
        )
        .unwrap();
    let origin = Utc::now() - chrono::Duration::minutes(1);
    let stamp = |ms| (origin + chrono::Duration::milliseconds(ms)).to_rfc3339();
    let event = |ms, kind: &str, lane: Option<&str>| TeamEvent {
        at: stamp(ms),
        edition_names: None,
        kind: kind.into(),
        agent_id: lane.map(str::to_owned),
        message: lane.map_or_else(String::new, |id| format!("{id}: completed")),
    };
    team.created_at = stamp(0);
    team.status = "completed".into();
    team.events = vec![
        event(1, "started", None),
        event(2, "agent_started", Some("a")),
        event(2, "agent_started", Some("b")),
        event(102, "agent_finished", Some("a")),
        event(102, "agent_finished", Some("b")),
        event(103, "agent_started", Some("c")),
        event(203, "agent_finished", Some("c")),
        event(204, "agent_started", Some("d")),
        event(504, "agent_finished", Some("d")),
        event(505, "finished", None),
    ];
    for lane in &mut team.agents {
        lane.status = "completed".into();
    }
    team.execution_budget=Some(serde_json::from_value(json!({"agent_ids":["a","b","c","d"],"max_parallel":2,"max_agent_runs":4,"max_steps_per_agent":6,"max_tool_calls_per_agent":5,"max_tokens_per_step":1000,"max_runtime_secs":100})).unwrap());
    let seeded = crate::reviewer_policy::assess(runtime, "previous", &team, None).unwrap();
    assert_eq!(seeded.revision, 1);
    let uid = crate::workflow_reviewer::enqueue_team(runtime, &team).unwrap();
    let reviewer = {
        let rt = runtime.clone();
        let t = team.clone();
        tokio::spawn(async move {
            crate::workflow_reviewer::wait_for_team(&rt, &t)
                .await
                .unwrap();
        })
    };
    let pending = request(&mut rx).await;
    assert!(pending.body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("ARIS post-task workflow reviewer"));
    assert_eq!(
        pending.body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .matches(aris_skill::scientific_workflow::BODY)
            .count(),
        1
    );
    let separate = Runtime::bootstrap(
        runtime.config.clone(),
        runtime.workspace_root.clone(),
        crate::DeepSeekClient::new(runtime.llm.config()).unwrap(),
        runtime.tools.clone(),
    )
    .unwrap();
    crate::workflow_reviewer::clear_memory(&separate).unwrap();
    pending.reply.send(json!({"summary":"Review of the old workflow","findings":[],"scheduling_candidate":"longest_dependency_chain","proposal":null}).to_string()).unwrap();
    reviewer.await.unwrap();
    let report = crate::workflow_reviewer::get(runtime, Some("team"), Some(&team.id)).unwrap()
        ["review"]
        .clone();
    assert_eq!(report["id"], uid);
    assert_eq!(report["summary"], "Review of the old workflow");
    assert_eq!(report["status"], "completed");
    assert!(report["excluded_by_memory_clear"].is_string());
    assert!(report["memory_review"].is_null());
    assert!(runtime
        .project_memory
        .review_snapshot()
        .unwrap()
        .1
        .reviewed_at
        .is_none());
    assert!(report["policy_evaluation"].is_null());
    assert_eq!(
        crate::reviewer_policy::active(&separate).unwrap().revision,
        0
    );
    assert!(separate
        .learn
        .recall_experiments("workflow.team")
        .is_empty());
    server.abort();
}

#[tokio::test]
async fn reviewer_learns_edit_recovery_from_independent_chats_and_guides_a_real_tool_retry() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let runtime = &fixture.runtime;
    runtime.settings.write().approval = crate::ApprovalPolicy::Never;
    let guard = aris_fs::PathGuard::new(aris_fs::PathGuardConfig {
        workspace_root: runtime.workspace_root.clone(),
        workspace_outer: runtime.workspace_outer.clone(),
        outer_home: runtime.outer_home.clone(),
        deny_core_writes: true,
        deny_patterns: vec![],
    })
    .unwrap();
    crate::register_builtin_tools(&runtime.tools, Arc::new(aris_fs::FsService::new(guard)));
    let agent = crate::AgentLoop::new(runtime.clone());
    for (i, read_first, worked, expected) in [
        (0, true, true, "proposed"),
        (1, true, true, "proposed"),
        (2, false, false, "applied"),
        (3, true, false, "retired"),
    ] {
        let file = format!("brief-{i}.md");
        fs::write(runtime.workspace_root.join(&file), "existing draft").unwrap();
        let session = runtime.sessions.create();
        let (tx, _events) = mpsc::channel(256);
        agent
            .run_turn(
                session.clone(),
                "Edit the draft with edit_file and read_file".into(),
                tx,
            )
            .await
            .unwrap();
        let ask = request(&mut rx).await;
        assert!(ask.body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "edit_file"));
        assert!(!ask.body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("edit_file mismatch just observed"));
        let edit =
            |anchor: &str| json!({"path":file,"old_string":anchor,"new_string":"revised draft"});
        worker_tool_reply(ask, "initial", "edit_file", edit("outdated text"));
        let next = request(&mut rx).await;
        assert_eq!(
            next.body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["role"] == "user"
                    && m["content"]
                        .as_str()
                        .is_some_and(|v| v.contains("edit_file mismatch just observed"))),
            i == 3
        );
        assert!(next.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool"
                && m["content"]
                    .as_str()
                    .is_some_and(|s| s.contains("old_string not found in"))));
        let retry = if read_first {
            worker_tool_reply(next, "read", "read_file", json!({"path":file}));
            request(&mut rx).await
        } else {
            next
        };
        worker_tool_reply(
            retry,
            "retry",
            "edit_file",
            edit(if worked {
                "existing draft"
            } else {
                "incorrect new guess"
            }),
        );
        request(&mut rx)
            .await
            .reply
            .send("Finished the edit attempt".into())
            .unwrap();
        let review = request(&mut rx).await;
        assert!(review.body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("ARIS post-task workflow reviewer"));
        review.reply.send(json!({"summary":"Review file edit outcomes","findings":[],"scheduling_candidate":null,"proposal":null}).to_string()).unwrap();
        let (sid, turn) = {
            let s = session.read();
            (
                s.id.clone(),
                s.events
                    .iter()
                    .find_map(|e| match e {
                        crate::SessionEvent::TurnStart { id, .. } => Some(id.clone()),
                        _ => None,
                    })
                    .unwrap(),
            )
        };
        crate::workflow_reviewer::wait_for_revision(runtime, "chat", &sid, &turn)
            .await
            .unwrap();
        let report = crate::workflow_reviewer::get(runtime, Some("chat"), Some(&sid)).unwrap();
        assert_eq!(
            report["review"]["rule_evaluations"][0]["status"], expected,
            "{report}"
        );
        assert_eq!(
            fs::read_to_string(runtime.workspace_root.join(file)).unwrap(),
            if worked {
                "revised draft"
            } else {
                "existing draft"
            }
        );
    }
    server.abort();
}

#[tokio::test]
async fn local_coding_acceptance_repairs_from_real_shell_receipts() {
    let (fixture, mut requests, server) = fixture().await;
    let runtime = &fixture.runtime;
    runtime.settings.write().approval = crate::ApprovalPolicy::Never;
    let guard = aris_fs::PathGuard::new(aris_fs::PathGuardConfig {
        workspace_root: runtime.workspace_root.clone(),
        workspace_outer: runtime.workspace_outer.clone(),
        outer_home: runtime.outer_home.clone(),
        deny_core_writes: true,
        deny_patterns: vec![],
    })
    .unwrap();
    crate::register_builtin_tools(&runtime.tools, Arc::new(aris_fs::FsService::new(guard)));
    let session = runtime.sessions.create();
    let agent = crate::AgentLoop::new(runtime.clone());
    #[cfg(windows)]
    let command = "if (Test-Path -LiteralPath fixed.txt) { exit 0 } else { exit 7 }";
    #[cfg(not(windows))]
    let command = "test -f fixed.txt || exit 7";
    let mut goal = crate::GoalSpec::new("Repair the workspace and verify it");
    goal.verification = vec![format!("command_passed:{command}")];
    let mut task = crate::TaskRecord::new(goal).unwrap();
    task.session_id = Some(session.read().id.clone());
    let id = task.id.clone();
    runtime.tasks.create_task(task).unwrap();
    let (tx, mut events) = mpsc::channel(256);
    agent
        .run_task(&id, session.clone(), "Repair the workspace".into(), tx)
        .await
        .unwrap();
    request(&mut requests)
        .await
        .reply
        .send("Tests passed.".into())
        .unwrap();
    let repair = request(&mut requests).await;
    assert!(repair.body["messages"]
        .to_string()
        .contains("Local acceptance is still open"));
    worker_tool_reply(repair, "red", "shell", json!({"command":command}));
    let failed = request(&mut requests).await;
    assert!(failed.body["messages"].to_string().contains("[exit 7]"));
    worker_tool_reply(
        failed,
        "edit",
        "write_file",
        json!({"path":"fixed.txt","content":"fixed\n"}),
    );
    worker_tool_reply(
        request(&mut requests).await,
        "green",
        "shell",
        json!({"command":command}),
    );
    let finished = request(&mut requests).await;
    assert!(finished.body["messages"].to_string().contains("[exit 0]"));
    finished
        .reply
        .send("The requested check passed after the edit.".into())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(event) = events.recv().await {
            if matches!(event, crate::AgentEvent::Done) {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        runtime.tasks.task(&id).unwrap().state,
        crate::TaskState::Completed
    );
    let session = session.read();
    assert!(session.events.iter().any(
        |e| matches!(e,crate::SessionEvent::ToolResult{call_id,ok:false,..} if call_id=="red")
    ));
    assert!(session.events.iter().any(
        |e| matches!(e,crate::SessionEvent::ToolResult{call_id,ok:true,..} if call_id=="green")
    ));
    server.abort();
}

#[tokio::test]
async fn local_coding_acceptance_rejects_repeated_text_only_success() {
    let (fixture, mut requests, server) = fixture().await;
    let runtime = &fixture.runtime;
    let session = runtime.sessions.create();
    let mut task = crate::TaskRecord::new(crate::GoalSpec::new("Repair the workspace")).unwrap();
    task.session_id = Some(session.read().id.clone());
    let id = task.id.clone();
    runtime.tasks.create_task(task).unwrap();
    let (tx, mut events) = mpsc::channel(128);
    crate::AgentLoop::new(runtime.clone())
        .run_task(
            &id,
            session.clone(),
            "Fix the parser and run `cargo test`.".into(),
            tx,
        )
        .await
        .unwrap();
    for _ in 0..2 {
        request(&mut requests)
            .await
            .reply
            .send("All tests passed.".into())
            .unwrap();
    }
    let error = tokio::time::timeout(Duration::from_secs(10), async {
        let mut error = None;
        while let Some(event) = events.recv().await {
            match event {
                crate::AgentEvent::Error(reason) => error = Some(reason),
                crate::AgentEvent::Done => break,
                _ => {}
            }
        }
        error
    })
    .await
    .unwrap()
    .expect("missing acceptance error");
    assert!(error.contains("cargo test"), "{error}");
    assert!(error.contains("No matching command"), "{error}");
    assert_eq!(
        runtime.tasks.task(&id).unwrap().state,
        crate::TaskState::Failed
    );
    assert!(!session
        .read()
        .events
        .iter()
        .any(|e| matches!(e, crate::SessionEvent::ToolCall { .. })));
    server.abort();
}
