use super::*;
use aris_core::model_evidence::feedback;

fn seed(rt: &Runtime) {
    let home = rt.project_memory.home();
    let records = (0..3)
        .map(|i| {
            let key = format!("sensitive-history-{i}");
            json!({
                "token": key, "rated_at": chrono::Utc::now(),
                "rating": if i == 0 { "revise" } else { "adopted" },
                "team_id": key, "team_name": key, "agent_id": key, "agent_name": key,
                "session_id": key, "run_id": key, "turn_id": key, "revision": key,
                "model": "sensitive-history-final", "category": "writing",
                "inputs": [
                    {"category":"analysis","model":"sensitive-history-analyst"},
                    {"category":"review","model":"sensitive-history-reviewer"}
                ],
                "workflow": {
                    "scope":"extended",
                    "intents":["analysis","writing"],
                    "nodes": [
                        {"category":"analysis","depends_on":[]},
                        {"category":"review","depends_on":[]},
                        {"category":"writing","depends_on":[0,1]}
                    ]
                }
            })
        })
        .collect::<Vec<_>>();
    let dir = home.join("learn");
    std::fs::create_dir_all(&dir).unwrap();
    let cutoff = std::fs::read(dir.join("workflow-cleared-at.json"))
        .ok()
        .map(|bytes| serde_json::from_slice::<Value>(&bytes).unwrap());
    let index = json!({
        "project":home.file_name().unwrap().to_str().unwrap(),
        "cleared_at":cutoff, "records":records
    });
    std::fs::write(dir.join("delivery-feedback.json"), index.to_string()).unwrap();
}

fn assert_patterns(request: &Value) -> Value {
    let wire = request["messages"].as_array().unwrap().last().unwrap();
    let body: Value = serde_json::from_str(wire["content"].as_str().unwrap()).unwrap();
    assert!(!request.to_string().contains("sensitive-history-"));
    let hints = &body["project_workflows"];
    assert_eq!(body["request_scope"]["kind"], "extended");
    assert_eq!(
        hints["patterns"],
        json!([{
            "scope":"extended",
            "intents":["analysis","writing"],"adopted":2,"revise":1,
            "nodes":[
                {"category":"analysis","depends_on":[]},
                {"category":"review","depends_on":[]},
                {"category":"writing","depends_on":[0,1]}
            ]
        }])
    );
    assert!(hints["guidance"].as_str().unwrap().contains("zero-based"));
    assert!(!hints["guidance"].as_str().unwrap().contains("micro-USD"));
    body
}

#[tokio::test]
async fn preview_matches_the_admin_without_creating_a_team_or_exposing_other_scopes() {
    let root = TestRoot::new();
    let rt = test_runtime(&root, "http://127.0.0.1:1/v1".into());
    seed(&rt);
    let workspace = &rt.workspace_root;
    for (goal, scope, count) in [
        (GOAL, "extended", 1),
        ("比较方案后写 200 字文案", "focused", 0),
        ("比较三个平台后写 200 字文案", "condensed", 0),
    ] {
        let report = crate::team_service::dispatch(rt.clone(), "teams/workflowPreview", &json!({"workspace":workspace,"goal":goal}))
            .await.unwrap().unwrap();
        assert_eq!(report["task"], json!({"intents":["analysis","writing"],"scope":scope}));
        assert_eq!(report["workflows"].as_array().unwrap().len(), count);
        assert!(!report.to_string().contains(goal));
        let mut hints = workflows::Hints::new(goal, None, chrono::Utc::now());
        let mut current = ChatMessage::user(json!({"message":goal}).to_string());
        hints.refresh(&rt, &mut current, true).unwrap();
        let wire: Value = serde_json::from_str(&current.text()).unwrap();
        assert_eq!(wire["request_scope"]["kind"],scope);
        if count == 0 {
            assert!(wire.get("project_workflows").is_none());
        } else {
            assert_eq!(report["workflows"], wire["project_workflows"]["patterns"]);
        }
        hints.refresh(&rt, &mut current, false).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&current.text()).unwrap(), json!({"message":goal}));
    }
    for wrong in [
        json!({"workspace":"other","goal":GOAL}),
        json!({"workspace":workspace,"goal":GOAL,"scope":"focused"}),
        json!({"workspace":workspace,"goal":GOAL,"id":"unknown-team"}),
        json!({"workspace":workspace,"goal":"   "}),
    ] {
        assert!(crate::team_service::dispatch(rt.clone(), "teams/workflowPreview", &wrong).await.unwrap().is_err());
    }
    assert!(rt.teams.list_with_archived(true).unwrap().is_empty());
}

fn seed_measured(rt: &Runtime) {
    seed(rt);
    let path = rt
        .project_memory
        .home()
        .join("learn/delivery-feedback.json");
    let mut index: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let records = index["records"].as_array_mut().unwrap();
    for i in 0..3 {
        let key = format!("sensitive-history-solo-{i}");
        let mut solo = records[i].clone();
        for field in [
            "token",
            "team_id",
            "session_id",
            "run_id",
            "turn_id",
            "revision",
        ] {
            solo[field] = json!(key);
        }
        solo["inputs"] = json!([]);
        solo["workflow"]["nodes"] = json!([{"category":"writing","depends_on":[]}]);
        solo["workflow_run"] = json!({"parallel":false, "elapsed_ms":300, "lanes":[
            ["sensitive-history-final",{"elapsed_ms":250,"requests":1,"tokens":20}]
        ]});
        records.push(solo);
        // Greater adoption despite a longer elapsed time.
        records[i]["rating"] = json!("adopted");
        records[i]["workflow_run"] = json!({"parallel":true, "elapsed_ms":990+i*10, "lanes":[
            ["sensitive-history-analyst",{"elapsed_ms":630,"requests":2,"tokens":50}],
            ["sensitive-history-reviewer",{"elapsed_ms":540,"requests":1,"tokens":10}],
            ["sensitive-history-final",{"elapsed_ms":210,"requests":3,"tokens":40}]
        ]});
    }
    std::fs::write(path, index.to_string()).unwrap();
}

#[tokio::test]
async fn dispatch_comparison_exposes_only_aggregates_and_rechecks_support_before_retry() {
    let root = TestRoot::new();
    let rt = test_runtime(&root, "http://127.0.0.1:1/v1".into());
    seed_measured(&rt);
    let mut hints = workflows::Hints::new(GOAL, None, chrono::Utc::now());
    let mut current = ChatMessage::user(json!({"message":GOAL}).to_string());
    hints.refresh(&rt, &mut current, true).unwrap();
    let wire = current.text();
    assert!(!wire.contains("sensitive-history-") && !wire.contains("lanes"));
    let body: Value = serde_json::from_str(&wire).unwrap();
    let advice = &body["project_workflows"];
    let guide = advice["guidance"].as_str().unwrap();
    assert!(guide.contains("micro-USD") && guide.contains("excluding Admin and Reviewer"));
    assert_eq!(
        advice["patterns"][0]["modes"],
        json!([{
            "mode":"parallel","adopted":3,"revise":0,"preferred":true,
            "median_ms":1000,"median_requests":6,"median_tokens":100
        }])
    );
    assert_eq!(
        advice["patterns"][1]["modes"],
        json!([{
            "mode":"solo","adopted":2,"revise":1,
            "median_ms":300,"median_requests":1,"median_tokens":20
        }])
    );
    feedback::forget(&rt, "sensitive-history-0").unwrap();
    assert!(hints.refresh(&rt, &mut current, true).unwrap());
    let remaining: Value = serde_json::from_str(&current.text()).unwrap();
    let patterns = remaining["project_workflows"]["patterns"]
        .as_array()
        .unwrap();
    assert_eq!(patterns.len(), 1);
    assert_eq!(patterns[0]["modes"][0]["mode"], "solo");
    assert!(patterns[0]["modes"][0].get("preferred").is_none());
    hints.refresh(&rt, &mut current, false).unwrap();
    assert!(!current.text().contains("project_workflows"));
}

#[tokio::test]
async fn planner_gets_anonymous_parallel_structures_and_preserves_user_pins() {
    let root = TestRoot::new();
    let mut proposal = draft();
    for agent in proposal["agents"].as_array_mut().unwrap() {
        agent["profile_id"] = json!("writer");
    }
    let (url, server) = sequence_server(vec![chat_body(&proposal.to_string(), "stop")]).await;
    let runtime = test_runtime(&root, url);
    seed(&runtime);
    let response = crate::team_service::dispatch(
        runtime,
        "teams/plan",
        &json!({"goal":GOAL,"profile_id":"writer"}),
    )
    .await
    .unwrap()
    .unwrap();
    let wire = server.await.unwrap();
    assert_eq!(wire.len(), 1);
    let body = assert_patterns(&wire[0]);
    assert_eq!(body["fixed_profile_id"], "writer");
    assert_eq!(response["team"]["status"], "idle");
    assert!(response["team"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["profile_id"] == "writer" && row["model_choice"]["mode"] == "fixed"));
}

#[tokio::test]
async fn admin_matches_the_current_request_without_leaking_advice_into_later_turns() {
    let root = TestRoot::new();
    let reply = chat_body(
        r#"{"mode":"answer","response":"可以同时比较两份初稿。"}"#,
        "stop",
    );
    let (url, server) = sequence_server(vec![reply; 4]).await;
    let rt = test_runtime(&root, url);
    seed(&rt);
    let first = crate::team_service::dispatch(rt.clone(), "teams/admin", &json!({"message":GOAL}))
        .await
        .unwrap()
        .unwrap();
    let team = settled(&rt, first["team"]["id"].as_str().unwrap()).await;
    let session = rt
        .sessions
        .get_or_load(&team.admin.unwrap().session_id)
        .unwrap();
    let events = serde_json::to_value(&session.read().events).unwrap();
    assert!(!events.to_string().contains("project_workflows"));
    for params in [
        json!({"id":team.id,"message":"如何修复这个程序？"}),
        json!({"message":GOAL,"allow_new_roles":false}),
        json!({"message":GOAL,"budget":{"max_requests":1}}),
    ] {
        let queued = admin(rt.clone(), &params).await.unwrap();
        let answer = settled(&rt, &queued.id).await;
        assert_eq!(answer.status, "completed");
        assert_eq!(admin_workers(&answer).count(), 0);
    }
    let wire = server.await.unwrap();
    assert_eq!(wire.len(), 4);
    let body = assert_patterns(&wire[0]);
    assert_eq!(body["message"], GOAL);
    for request in &wire[1..] {
        assert!(!request.to_string().contains("project_workflows"));
    }
}

#[tokio::test]
async fn a_retracted_team_vote_is_dropped_before_answer_rewrite_or_roster_recovery() {
    for rewrite in [true, false] {
        let root = TestRoot::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rt = test_runtime(
            &root,
            format!("http://{}/v1", listener.local_addr().unwrap()),
        );
        seed(&rt);
        let queued = admin(rt.clone(), &json!({"message":GOAL})).await.unwrap();
        let (mut first, input) = pending_admin_request(&listener).await;
        assert_patterns(&input);
        feedback::forget(&rt, "sensitive-history-0").unwrap();
        let partial = admin_tool_body("create_sub_agents", one_worker()).replace(
            r#""finish_reason":"tool_calls""#,
            r#""finish_reason":"length""#,
        );
        let response = if rewrite {
            let draft = json!({"draft":"withdrawn-votes"}).to_string();
            chat_body(
                &json!({"mode":"answer","response":draft}).to_string(),
                "stop",
            )
        } else {
            partial
        };
        reply_fixture(&mut first, response).await;
        let (mut second, input) = pending_admin_request(&listener).await;
        let text = input["messages"].to_string();
        assert!(text.contains(GOAL));
        assert!(!text.contains("withdrawn-votes") && !text.contains("project_workflows"));
        assert!(text.contains(if rewrite {
            "Keep mode=answer"
        } else {
            "complete replacement"
        }));
        if rewrite {
            reply_fixture(
                &mut second,
                chat_body(
                    r#"{"mode":"answer","response":"合并两份初稿即可。"}"#,
                    "stop",
                ),
            )
            .await;
        } else {
            let replacement = admin_tool_body("create_sub_agents", one_worker());
            reply_fixture(&mut second, replacement).await;
            let (mut worker, input) = pending_admin_request(&listener).await;
            assert!(!input.to_string().contains("project_workflows"));
            reply_fixture(&mut worker, chat_body("Verified both drafts.", "stop")).await;
        }
        drop(listener);
        let team = settled(&rt, &queued.id).await;
        assert_eq!(team.status, "completed", "{:?}", team.admin);
        assert_eq!(admin_workers(&team).count(), usize::from(!rewrite));
    }
}

#[tokio::test]
async fn omit_current_team_and_never_restore_project_experience_across_a_clear() {
    let root = TestRoot::new();
    let rt = test_runtime(&root, "http://127.0.0.1:1/v1".into());
    seed(&rt);
    let sampled = chrono::Utc::now();
    let mut request = ChatMessage::user(json!({"message":GOAL}).to_string());
    let mut same = workflows::Hints::new(GOAL, Some("sensitive-history-0"), sampled);
    same.refresh(&rt, &mut request, true).unwrap();
    assert!(!request.text().contains("project_workflows"));

    let mut active = workflows::Hints::new(GOAL, Some("this-session"), sampled);
    active.refresh(&rt, &mut request, true).unwrap();
    assert!(request.text().contains("project_workflows"));
    for enabled in [false, true] {
        rt.update_settings(aris_core::SettingsPatch {
            memory_generate: Some(enabled),
            ..Default::default()
        })
        .unwrap();
        active.refresh(&rt, &mut request, true).unwrap();
        assert_eq!(request.text().contains("project_workflows"), enabled);
    }
    aris_core::workflow_reviewer::clear_memory(&rt).unwrap();
    seed(&rt);
    assert!(!feedback::workflow_hints(&rt, GOAL, None).is_empty());
    assert!(active.refresh(&rt, &mut request, true).unwrap());
    assert!(!request.text().contains("project_workflows"));
}
