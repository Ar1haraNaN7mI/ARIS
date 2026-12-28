use super::*;
use aris_core::harness::{SelectionMode, SelectionReason};

// Different credential references can still resolve to one actual account.
// Use only loopback endpoints; leave account balance preflight disabled.
async fn setup(root: &TestRoot) -> (TcpListener, Arc<Runtime>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rt = test_runtime(
        root,
        format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    let mut gateway = rt.config.kei.clone();
    for (id, key, model) in [
        ("alias", "local-test-key", "exact-writer-model"),
        ("spare", "other-local-test-key", "spare-model"),
    ] {
        let mut p = gateway.profile("writer").unwrap();
        let name = format!("ARIS_KEY_{}", uuid::Uuid::new_v4().simple());
        save_named_api_key(&rt.outer_home, &name, key).unwrap();
        p.id = id.into();
        p.api_key_env = Some(name);
        p.model = model.into();
        gateway.profiles.push(p);
    }
    aris_core::kei::save_kei_config(&rt.outer_home, &gateway).unwrap();
    assert!(rt.kei_preflight().await.is_empty());
    (listener, rt)
}

#[tokio::test]
async fn proposal_admission_reports_an_explicit_rejection_for_stale_projects_and_routes() {
    let root = TestRoot::new();
    let (_listener, rt) = setup(&root).await;
    let config = crate::team_service::kei_status(&rt).unwrap();
    let original = json!({
        "workspace":rt.workspace_root, "team_id":"team", "agent_id":"author",
        "session_id":"session", "profile_id":"alias", "subagent_id":"worker",
        "task_id":"published", "run_id":"original", "message":"pending review",
        "review_text":"check the date", "review_read_at":"2026-12-01T00:00:00Z",
        "model":"exact-writer-model", "revision":config["revision"]
    });
    for (field, reason) in [
        ("workspace", "当前项目已变化"),
        ("revision", "KEI 模型或配置已变化"),
        ("model", "KEI 模型或配置已变化"),
        ("profile_id", "KEI 模型或配置已变化"),
    ] {
        let mut params = original.clone();
        params[field] = json!("no-longer-current");
        let result = crate::team_service::dispatch(rt.clone(), "teams/answerProposal", &params)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result["accepted"], false);
        assert_eq!(result["rejected"], true);
        assert!(result["reason"].as_str().unwrap().contains(reason));
        assert!(result.get("team").is_none());
    }
}

// The socket is the barrier. The concurrent request already crossed the
// project gate and stays in flight until we answer it, without timing sleeps.
struct OtherChat(tokio::net::TcpStream, JoinHandle<()>);

impl OtherChat {
    async fn open(rt: Arc<Runtime>, listener: &TcpListener) -> Self {
        let job = tokio::spawn(async move {
            let id = rt.sessions.create().read().id.clone();
            let (_, config) = configured_catalog(&rt)
                .unwrap()
                .into_iter()
                .find(|(p, _)| p.id == "alias")
                .unwrap();
            let receipt = rt.model_call("chat", Some(&config.model), Some(&id), Some("chat-turn"));
            generate_scoped(
                &rt,
                config,
                &[ChatMessage::user("parallel-chat-probe")],
                &[],
                Duration::from_secs(25),
                None,
                receipt,
            )
            .await
            .unwrap();
        });
        let (socket, request) = pending_admin_request(listener).await;
        assert_eq!(request["model"], "exact-writer-model");
        assert!(request["messages"]
            .to_string()
            .contains("parallel-chat-probe"));
        Self(socket, job)
    }

    async fn finish(mut self) {
        reply_fixture(&mut self.0, chat_body("finished", "stop")).await;
        self.1.await.unwrap();
    }
}

#[tokio::test]
async fn admin_rechecks_live_requests_after_planning_without_reasking_the_controller() {
    let root = TestRoot::new();
    let (listener, rt) = setup(&root).await;
    let started = admin(
        rt.clone(),
        &json!({"message":"Review evidence with one role."}),
    )
    .await
    .unwrap();
    let (mut controller, prompt) = pending_admin_request(&listener).await;
    assert_eq!(prompt["model"], "exact-writer-model");
    assert!(prompt["tools"].to_string().contains("@auto"));
    let chat = OtherChat::open(rt.clone(), &listener).await;
    let mut decision = one_worker();
    decision["new_agents"][0]["profile_id"] = json!("@auto");
    reply_fixture(
        &mut controller,
        admin_tool_body("create_sub_agents", decision),
    )
    .await;
    let (mut worker, next) = pending_admin_request(&listener).await;
    assert_eq!(next["model"], "spare-model");
    reply_fixture(&mut worker, chat_body("Evidence checked.", "stop")).await;
    chat.finish().await;
    let team = settled(&rt, &started.id).await;
    assert_eq!(team.status, "completed", "{:?}", team.events);
    let roles = admin_workers(&team).collect::<Vec<_>>();
    assert_eq!(roles.len(), 1);
    let chosen = roles[0].model_choice.as_ref().unwrap();
    assert_eq!(chosen.profile_id, "spare");
    assert_eq!(chosen.reason, Some(SelectionReason::RouteLoad));
    assert_eq!(chosen.mode, SelectionMode::Auto);
    let inspect = |workspace: &std::path::Path| {
        let params = json!({"id":team.id, "workspace":workspace});
        let rt = rt.clone();
        async move {
            crate::team_service::dispatch(rt, "teams/inspect", &params)
                .await
                .unwrap()
        }
    };
    assert!(inspect(&rt.workspace_root.join("another")).await.is_err());
    let saved = inspect(&rt.workspace_root).await.unwrap();
    let author = saved["team"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == roles[0].id)
        .unwrap();
    assert_eq!(author["model_choice"], json!(chosen));
    assert_eq!(author["model_choice"]["route_load"]["active_key"], 0);
    for wire in [
        prompt.to_string(),
        next.to_string(),
        serde_json::to_string(&team).unwrap(),
    ] {
        assert!(!wire.contains("local-test-key") && !wire.contains("key_group"));
        assert!(!wire.contains("parallel-chat-probe"));
    }
}

#[tokio::test]
async fn standalone_plan_drops_finished_pressure_and_excludes_its_own_planning_request() {
    let root = TestRoot::new();
    let (listener, rt) = setup(&root).await;
    let chat = OtherChat::open(rt.clone(), &listener).await;
    let planner = rt.clone();
    let job = tokio::spawn(async move { plan(&planner, &json!({"goal": GOAL})).await.unwrap() });
    let (mut controller, prompt) = pending_admin_request(&listener).await;
    assert!(!prompt.to_string().contains("parallel-chat-probe"));
    chat.finish().await;
    let mut proposal = draft();
    proposal["agents"][0]["profile_id"] = json!("@auto");
    proposal["agents"][1]["profile_id"] = json!("spare");
    proposal["agents"][2]["profile_id"] = json!("@auto");
    reply_fixture(&mut controller, chat_body(&proposal.to_string(), "stop")).await;
    let team = job.await.unwrap();
    assert_eq!(team.status, "idle");
    // The synthesis role is in a later cohort. It can reuse the preferred
    // writer once the other chat releases its slot.
    let last = team.agents[2].model_choice.as_ref().unwrap();
    assert_eq!(last.profile_id, "writer");
    assert_ne!(last.reason, Some(SelectionReason::RouteLoad));
    let load = last.route_load.as_ref().unwrap();
    assert_eq!(
        (
            load.active_key,
            load.active_model,
            load.parallel_key,
            load.parallel_model
        ),
        (0, 0, 0, 0)
    );
}

#[tokio::test]
async fn a_rotated_key_can_accept_the_same_model_while_the_original_aliases_remain_busy() {
    let root = TestRoot::new();
    let (listener, rt) = setup(&root).await;
    let mut gateway = load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    let primary = gateway.profile("writer").unwrap();
    let spare = gateway
        .profiles
        .iter_mut()
        .find(|p| p.id == "spare")
        .unwrap();
    spare.model.clone_from(&primary.model);
    let independent = std::mem::replace(&mut spare.api_key_env, primary.api_key_env);
    aris_core::kei::save_kei_config(&rt.outer_home, &gateway).unwrap();

    let chat = OtherChat::open(rt.clone(), &listener).await;
    let planner = rt.clone();
    let job = tokio::spawn(async move { plan(&planner, &json!({"goal": GOAL})).await.unwrap() });
    let (mut controller, _) = pending_admin_request(&listener).await;
    // The planner saw three names for the same key and model. Only the
    // submission-time view can see the newly independent spare.
    gateway
        .profiles
        .iter_mut()
        .find(|p| p.id == "spare")
        .unwrap()
        .api_key_env = independent;
    aris_core::kei::save_kei_config(&rt.outer_home, &gateway).unwrap();
    let mut proposal = draft();
    proposal["agents"].as_array_mut().unwrap().remove(1);
    proposal["agents"][1]["depends_on"] = json!(["a"]);
    for a in proposal["agents"].as_array_mut().unwrap() {
        a["profile_id"] = json!("@auto");
    }
    reply_fixture(&mut controller, chat_body(&proposal.to_string(), "stop")).await;
    let team = job.await.unwrap();
    chat.finish().await;
    assert_eq!(team.agents.len(), 2);
    for role in team.agents {
        let choice = role.model_choice.unwrap();
        assert_eq!(choice.profile_id, "spare");
        assert_eq!(choice.model, "exact-writer-model");
        assert_eq!(choice.reason, Some(SelectionReason::RouteLoad));
    }
}

#[tokio::test]
async fn pinned_plan_keeps_busy_binding_and_separates_live_work_from_dependency_peers() {
    let root = TestRoot::new();
    let (listener, rt) = setup(&root).await;
    let planner = rt.clone();
    let job = tokio::spawn(async move {
        plan(&planner, &json!({"goal":GOAL,"profile_id":"writer"}))
            .await
            .unwrap()
    });
    let (mut controller, _) = pending_admin_request(&listener).await;
    let chat = OtherChat::open(rt.clone(), &listener).await;
    let mut proposal = draft();
    for a in proposal["agents"].as_array_mut().unwrap() {
        a["profile_id"] = json!("writer");
    }
    reply_fixture(&mut controller, chat_body(&proposal.to_string(), "stop")).await;
    let team = job.await.unwrap();
    chat.finish().await;
    assert_eq!(team.agents.len(), 3);
    for agent in team.agents {
        let chosen = agent.model_choice.unwrap();
        assert_eq!(chosen.mode, SelectionMode::Fixed);
        assert_eq!(chosen.profile_id, "writer");
        assert_eq!(chosen.reason, None);
        let load = chosen.route_load.unwrap();
        let peers = usize::from(agent.depends_on.is_empty());
        assert_eq!((load.active_key, load.active_model), (1, 1));
        assert_eq!((load.parallel_key, load.parallel_model), (peers, peers));
    }
}
