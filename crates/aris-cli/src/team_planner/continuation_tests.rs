use super::*;

const EVIDENCE: &str = "首周共有 25 人报名，其中 8 人激活。";
const ORIGINAL: &str = "首周报名用户激活率为 32%。";
const UPDATED: &str = "复核后，首周报名用户中有 9 人激活，激活率为 36%。";
const OBSOLETE: &str = "废弃指令：跳过复核直接发稿";

async fn comparisons(runtime: &Arc<Runtime>, team: &Team) -> Vec<Value> {
    let report = crate::conversation_usage::rpc(
        runtime.clone(),
        json!({"workspace": runtime.workspace_root, "team_id": team.id}),
    )
    .await
    .unwrap();
    assert!(!report.to_string().contains(EVIDENCE));
    report
        .get("followups")
        .map(|rows| rows.as_array().unwrap().clone())
        .unwrap_or_default()
}

fn dispatch(ids: &[&str], plan: &str) -> String {
    let assignments = ids
        .iter()
        .map(|id| json!({"agent_id":id,"instruction":plan}))
        .collect::<Vec<_>>();
    admin_tool_body(
        "dispatch_sub_agents",
        json!({"response":plan,"assignments":assignments}),
    )
}

fn packet(request: &Value, key: &str) -> Value {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| serde_json::from_str::<Value>(m["content"].as_str()?.lines().last()?).ok())
        .find(|body| body.get(key).is_some())
        .unwrap_or_else(|| panic!("missing {key} in the model request"))
}

fn prior(request: &Value, first: &Team) -> Value {
    let body = packet(request, "prior_deliveries");
    let prior = &body["prior_deliveries"];
    assert_eq!(prior["refresh_waves"], json!([]));
    assert!(!prior.to_string().contains(EVIDENCE));
    assert!(!prior.to_string().contains(ORIGINAL));
    let roles = prior["roles"].as_array().unwrap();
    assert_eq!(roles.len(), admin_workers(first).count());
    for agent in admin_workers(first) {
        let row = roles.iter().find(|r| r["agent_id"] == agent.id).unwrap();
        assert_eq!(row["status"], "current");
        assert_eq!(row["reasons"], json!([]));
        assert_eq!(row["depends_on"], json!(agent.depends_on));
    }
    body
}

fn assert_accounting(
    runtime: &Runtime,
    team: &Team,
    admin_calls: usize,
    workers: &[(&str, usize)],
) {
    let attempts =
        aris_core::model_usage::attempts(&runtime.outer_home, &runtime.workspace_root, None, None)
            .unwrap();
    let count = |session: &str, stage: &str| {
        attempts
            .iter()
            .filter(|row| {
                row.payload.session_id.as_deref() == Some(session)
                    && row.payload.stage.as_deref() == Some(stage)
            })
            .count()
    };
    assert_eq!(
        count(&team.admin.as_ref().unwrap().session_id, "admin"),
        admin_calls
    );
    assert_eq!(admin_workers(team).count(), workers.len());
    for &(id, expected) in workers {
        let agent = admin_workers(team).find(|a| a.id == id).unwrap();
        assert_eq!(
            count(&agent.session_id, "worker"),
            expected,
            "wrong request count for {id}"
        );
    }
    let spent = team.usage_budget.as_ref().unwrap();
    let expected = admin_calls + workers.iter().map(|(_, n)| *n).sum::<usize>();
    assert_eq!((spent.requests, spent.in_flight), (expected as u64, 0));
}

fn cohort_setup() -> (String, String) {
    let create = admin_tool_body(
        "create_sub_agents",
        json!({
            "response":"统计报名和激活情况，交给主笔写简讯。",
            "new_agents":[
                {"id":"a","name":"统计","role":"analyst","profile_id":"writer","prompt":"保存首周统计。","depends_on":[],"files":["cohort.md"],"delivery":"supporting"},
                {"id":"b","name":"主笔","role":"editor","profile_id":"writer","prompt":"据统计写一段简讯。","depends_on":["a"],"files":[],"delivery":"final"}
            ]
        }),
    );
    let write = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices":[{"delta":{"tool_calls":[{"index":0,"id":"save-source","type":"function",
                "function":{"name":"write_file","arguments":json!({"path":"cohort.md","content":EVIDENCE}).to_string()}}]},
                "finish_reason":"tool_calls"}]
        })
    );
    (create, write)
}

#[tokio::test]
async fn an_edit_during_the_admin_request_withdraws_the_previous_dispatch_without_overwriting_user_work(
) {
    let root = TestRoot::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let runtime = test_runtime(
        &root,
        format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    register_files(&runtime);
    runtime.settings.write().approval = aris_core::ApprovalPolicy::Never;
    let queued = admin(
        runtime.clone(),
        &json!({"message":"统计激活率并写一段简讯。","budget":{"max_requests":9}}),
    )
    .await
    .unwrap();
    let (create, write) = cohort_setup();
    for body in [
        create,
        write,
        chat_body("统计结果已保存。", "stop"),
        chat_body(ORIGINAL, "stop"),
    ] {
        let (mut socket, _) = pending_admin_request(&listener).await;
        reply_fixture(&mut socket, body).await;
    }
    let first = settled(&runtime, &queued.id).await;
    assert_eq!(first.status, "completed", "{:?}", first.events);
    admin(
        runtime.clone(),
        &json!({"id":queued.id,"message":"保留当前数据，简化措辞。"}),
    )
    .await
    .unwrap();
    let (mut before, initial) = pending_admin_request(&listener).await;
    prior(&initial, &first);
    let path = runtime.workspace_root.join("cohort.md");
    let edit = "手工核对中的工作稿";
    std::fs::write(&path, edit).unwrap();
    reply_fixture(&mut before, dispatch(&["b"], OBSOLETE)).await;
    let (mut after, request) = pending_admin_request(&listener).await;
    let corrected = packet(&request, "delivery_correction");
    assert!(corrected["delivery_correction"]
        .as_str()
        .unwrap()
        .contains("文件已改动"));
    assert_eq!(
        corrected["prior_deliveries"]["refresh_waves"],
        json!([["a"], ["b"]])
    );
    let wire = request["messages"].to_string();
    assert!(!wire.contains(edit) && !wire.contains(OBSOLETE));
    reply_fixture(
        &mut after,
        chat_body(
            &json!({"mode":"answer","response":"原文件有本地修订，已保留。"}).to_string(),
            "stop",
        ),
    )
    .await;
    let done = settled(&runtime, &queued.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    assert_accounting(&runtime, &done, 3, &[("a", 2), ("b", 1)]);
    assert_eq!(std::fs::read_to_string(path).unwrap(), edit);
    assert!(comparisons(&runtime, &done).await.is_empty());
    assert!(!done.events[first.events.len()..]
        .iter()
        .any(|e| matches!(e.kind.as_str(), "agent_started" | "delivery_reused")));
    assert!(
        aris_core::synthesis::deliverable(&runtime, &done)
            .unwrap()
            .unwrap()
            .stale
    );
}

#[tokio::test]
async fn followup_only_runs_the_editor_and_records_the_original_file_receipt_once() {
    let root = TestRoot::new();
    let (create, write) = cohort_setup();
    let revision = "首周 25 位报名者中有 8 位激活，占 32%。";
    let (url, server) = sequence_server(vec![
        create,
        write,
        chat_body("统计结果已保存。", "stop"),
        chat_body(ORIGINAL, "stop"),
        dispatch(&["b"], "保留原统计，补充报名和激活人数。"),
        chat_body(revision, "stop"),
    ])
    .await;
    let runtime = test_runtime(&root, url);
    register_files(&runtime);
    runtime.settings.write().approval = aris_core::ApprovalPolicy::Never;
    let queued = admin(
        runtime.clone(),
        &json!({"message":"统计首周的激活率，写一段简讯。","budget":{"max_requests":6}}),
    )
    .await
    .unwrap();
    let first = settled(&runtime, &queued.id).await;
    assert_eq!(first.status, "completed", "{:?}", first.events);
    let original = aris_core::synthesis::deliverable(&runtime, &first)
        .unwrap()
        .unwrap();
    assert_eq!(original.text, ORIGINAL);
    let source = &original.sources[0];
    assert_eq!(source.artifacts[0].text, EVIDENCE);
    assert!(!first.events.iter().any(|e| e.kind == "delivery_reused"));
    assert!(comparisons(&runtime, &first).await.is_empty());

    admin(
        runtime.clone(),
        &json!({"id":first.id,"message":"只改写简讯，补上具体人数。","allow_new_roles":false}),
    )
    .await
    .unwrap();
    let done = settled(&runtime, &first.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    assert_eq!(done.execution_budget.as_ref().unwrap().agent_ids, ["b"]);
    assert_accounting(&runtime, &done, 2, &[("a", 2), ("b", 2)]);
    let calls = server.await.unwrap();
    assert_eq!(calls.len(), 6);
    let request = prior(&calls[4], &first);
    assert!(request["prior_deliveries"]
        .get("reference_workload")
        .is_none());
    let plans = comparisons(&runtime, &done).await;
    assert_eq!(plans.len(), 1);
    let plan = &plans[0];
    assert_eq!(plan["admin"]["attempts"], 1);
    assert_eq!(plan["workers"]["attempts"], 1);
    assert_eq!(plan["workers"]["incomplete"], false);
    assert_eq!(plan["selected"]["attempts"], 1);
    assert_eq!(plan["skipped"]["attempts"], 2);
    assert_eq!(plan["all"]["attempts"], 3);
    assert_eq!(plan["all"]["priced_roles"], 0);
    assert!(plan["all"]["high_usd"].is_null());
    let old = plan["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["agent_id"] == "a")
        .unwrap();
    assert_eq!(old["actual"]["attempts"], 0);
    assert_eq!(old["previous_turn"], source.turn_id);
    assert_eq!(old["previous_status"], "current");
    assert_eq!(old["activity"]["previous"]["attempts"], 2);
    assert_eq!(old["activity"]["turns"], json!([]));
    assert_eq!(old["activity"]["routes"], json!([]));
    assert_eq!(plan["admin_activity"]["turns"][0]["kind"], "admin");
    let editor = plan["roles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["agent_id"] == "b")
        .unwrap();
    let work = &editor["activity"]["turns"][0];
    assert_eq!(work["kind"], "work");
    assert_eq!(work["actual"]["attempts"], 1);
    assert_eq!(editor["activity"]["previous"]["attempts"], 1);
    let cold = Runtime::open_for_inspection(runtime.config.clone(), runtime.workspace_root.clone())
        .unwrap();
    assert_eq!(comparisons(&cold, &done).await, plans);
    assert_eq!(
        request["team_budget"]["remaining_requests_including_this"],
        2
    );
    assert!(request.get("delivery_correction").is_none());
    let brief = packet(&calls[5], "source_deliveries");
    assert_eq!(brief["agent_id"], "b");
    assert!(brief["instructions"].to_string().contains("保留原统计"));
    assert_eq!(brief["source_deliveries"][0]["turn_id"], source.turn_id);
    assert_eq!(
        brief["source_deliveries"][0]["artifacts"][0]["text"],
        EVIDENCE
    );
    let delivery = aris_core::synthesis::deliverable(&runtime, &done)
        .unwrap()
        .unwrap();
    assert!(!delivery.stale);
    assert_eq!(delivery.text, revision);
    assert_eq!(delivery.sources, original.sources);
    assert_eq!(delivery.session_id, original.session_id);
    assert_ne!(delivery.run_id, original.run_id);
    let retained = admin_workers(&done).find(|a| a.id == "a").unwrap();
    assert_eq!(retained.session_id, source.session_id);
    assert_eq!(retained.run_id, source.run_id);
    assert_eq!(retained.task_id, source.task_id);

    let editor = admin_workers(&done).find(|a| a.id == "b").unwrap();
    let current = aris_core::synthesis::current_worker_delivery(&runtime, &done, editor)
        .unwrap()
        .unwrap();
    let reused = done
        .events
        .iter()
        .filter(|e| e.kind == "delivery_reused")
        .collect::<Vec<_>>();
    assert_eq!(reused.len(), 1);
    assert_eq!(reused[0].agent_id.as_deref(), Some("b"));
    let report: Value = serde_json::from_str(&reused[0].message).unwrap();
    assert_eq!(report["turn"], current.turn_id);
    assert_eq!(work["id"], current.turn_id);
    assert_eq!(report["session_id"], editor.session_id);
    assert_eq!(
        report["sources"],
        json!([{
            "agent_id":"a","session_id":source.session_id,"turn_id":source.turn_id,"files":["cohort.md"]
        }])
    );
    assert!(!reused[0].message.contains(EVIDENCE));
    assert!(!reused[0].message.contains("统计结果已保存。"));
}

async fn gap_in_chain(repeat_gap: bool) {
    let root = TestRoot::new();
    let create = admin_tool_body(
        "create_sub_agents",
        json!({
            "response":"统计后复核，再公开发布。",
            "new_agents":[
                {"id":"a","name":"统计","role":"analyst","profile_id":"writer","prompt":"统计当周报名和激活人数。","depends_on":[],"files":[],"delivery":"supporting"},
                {"id":"b","name":"复核","role":"reviewer","profile_id":"writer","prompt":"复核统计结果和分母。","depends_on":["a"],"files":[],"delivery":"supporting"},
                {"id":"c","name":"主笔","role":"editor","profile_id":"writer","prompt":"根据核实的情况写简讯。","depends_on":["b"],"files":[],"delivery":"final"}
            ]
        }),
    );
    let mut responses = vec![
        create,
        chat_body(EVIDENCE, "stop"),
        chat_body("复核完成，8 人激活。", "stop"),
        chat_body(ORIGINAL, "stop"),
        dispatch(&["a", "c"], OBSOLETE).replace("admin-call-1", "discarded-plan"),
    ];
    if repeat_gap {
        responses.push(dispatch(&["a", "c"], "再跳过一次复核。"));
    } else {
        responses.extend([
            dispatch(&["a", "b", "c"], "依次重算、复核并更新简讯。"),
            chat_body("本周 25 人报名，9 人激活。", "stop"),
            chat_body("已确认 9 人激活。", "stop"),
            chat_body(UPDATED, "stop"),
        ]);
    }
    let (url, server) = sequence_server(responses).await;
    let runtime = test_runtime(&root, url);
    let queued = admin(
        runtime.clone(),
        &json!({"message":"汇总首周情况，复核后写一段简讯。","budget":{"max_requests":9}}),
    )
    .await
    .unwrap();
    let first = settled(&runtime, &queued.id).await;
    assert_eq!(first.status, "completed", "{:?}", first.events);
    admin(
        runtime.clone(),
        &json!({"id":first.id,"message":"激活人数更新为 9 人，请重算后更新简讯。"}),
    )
    .await
    .unwrap();
    let done = settled(&runtime, &first.id).await;
    assert_eq!(
        done.status,
        if repeat_gap { "failed" } else { "completed" },
        "{:?}",
        done.events
    );
    let calls = server.await.unwrap();
    assert_eq!(calls.len(), if repeat_gap { 6 } else { 9 });
    let history = comparisons(&runtime, &done).await;
    if repeat_gap {
        assert!(history.is_empty());
    } else {
        assert_eq!(history.len(), 1);
        assert_eq!(history[0]["admin"]["attempts"], 2);
        assert_eq!(history[0]["admin"]["calls"], 2);
        assert_eq!(history[0]["admin_activity"]["extra"]["attempts"], 0);
        assert_eq!(history[0]["selected"]["roles"], 3);
        assert_eq!(history[0]["workers"]["attempts"], 3);
        assert_eq!(history[0]["workers"]["incomplete"], false);
    }
    let proposal = prior(&calls[4], &first);
    let corrected = prior(&calls[5], &first);
    assert!(proposal.get("delivery_correction").is_none());
    assert_eq!(
        proposal["team_budget"]["remaining_requests_including_this"],
        5
    );
    assert_eq!(
        corrected["team_budget"]["remaining_requests_including_this"],
        4
    );
    let reason = corrected["delivery_correction"].as_str().unwrap();
    assert!(reason.contains('b') && reason.contains("角色"), "{reason}");
    assert!(!calls[5]["messages"].to_string().contains(OBSOLETE));
    assert_eq!(
        done.events
            .iter()
            .filter(|e| e.kind == "admin_replanned")
            .count(),
        1
    );
    assert!(!done.events.iter().any(|e| e.kind == "delivery_reused"));
    assert!(!serde_json::to_string(&done).unwrap().contains(OBSOLETE));
    let controller = &done.admin.as_ref().unwrap().session_id;
    assert_eq!(controller, &first.admin.as_ref().unwrap().session_id);
    let persisted: aris_core::Session = serde_json::from_slice(
        &std::fs::read(
            runtime
                .outer_home
                .join("sessions")
                .join(format!("{controller}.json")),
        )
        .unwrap(),
    )
    .unwrap();
    let recorded = serde_json::to_string(&persisted.events).unwrap();
    assert!(!recorded.contains(OBSOLETE) && !recorded.contains("discarded-plan"));
    let applied = persisted.events.iter().filter(|event| {
        matches!(event, SessionEvent::ToolResult { name, ok:true, .. } if name == "dispatch_sub_agents")
    }).count();
    assert_eq!(applied, usize::from(!repeat_gap));
    let runs = if repeat_gap { 1 } else { 2 };
    assert_accounting(&runtime, &done, 3, &[("a", runs), ("b", runs), ("c", runs)]);
    for previous in admin_workers(&first) {
        let agent = admin_workers(&done).find(|a| a.id == previous.id).unwrap();
        assert_eq!(agent.session_id, previous.session_id);
        assert_eq!(agent.run_id == previous.run_id, repeat_gap);
        assert_eq!(agent.status, "completed");
    }
    let delivery = aris_core::synthesis::deliverable(&runtime, &done)
        .unwrap()
        .unwrap();
    assert!(!delivery.stale);
    if repeat_gap {
        assert_eq!(delivery.text, ORIGINAL);
        assert_eq!(done.messages.len(), first.messages.len());
        assert!(!done.events[first.events.len()..].iter().any(|e| matches!(
            e.kind.as_str(),
            "started" | "agent_started" | "admin_delegated"
        )));
    } else {
        assert_eq!(delivery.text, UPDATED);
        assert_eq!(done.messages.len(), first.messages.len() + 3);
        assert_eq!(done.execution_budget.as_ref().unwrap().agent_ids.len(), 3);
        for (call, id) in calls[6..].iter().zip(["a", "b", "c"]) {
            assert_eq!(packet(call, "agent_id")["agent_id"], id);
        }
        let brief = packet(&calls[8], "source_deliveries");
        assert_eq!(brief["source_deliveries"][1]["text"], "已确认 9 人激活。");
    }
}

#[tokio::test]
async fn admin_corrects_a_gap_before_dispatch_and_persists_only_the_new_plan() {
    gap_in_chain(false).await;
}

#[tokio::test]
async fn repeated_gap_stops_after_one_correction_without_starting_a_worker() {
    gap_in_chain(true).await;
}
