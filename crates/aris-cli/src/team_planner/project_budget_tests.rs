use super::*;
use aris_core::project_budget::{Cycle, Limits};

fn requests(cap: u64) -> Limits {
    Limits {
        max_requests: Some(cap),
        ..Default::default()
    }
}

fn packet(call: &Value) -> Value {
    let input = call["messages"].as_array().unwrap().last().unwrap();
    serde_json::from_str(input["content"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn last_project_request_allows_a_direct_answer_without_leaving_a_team_limit() {
    let root = TestRoot::new();
    let (url, server) = sequence_server(vec![chat_body(
        r#"{"mode":"answer","response":"已记录。"}"#,
        "stop",
    )])
    .await;
    let runtime = test_runtime(&root, url);
    runtime
        .set_project_budget(None, Some(requests(1)), Cycle::Manual)
        .unwrap();
    let queued = admin(runtime.clone(), &json!({"message":"你好"}))
        .await
        .unwrap();
    let done = settled(&runtime, &queued.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    assert!(done.usage_budget.is_none());
    let calls = server.await.unwrap();
    let payload = packet(&calls[0]);
    assert_eq!(
        payload["team_budget"]["remaining_requests_including_this"],
        1
    );
    assert_eq!(payload["worker_limit"], 0);
    assert!(calls[0]["tools"].as_array().is_none_or(Vec::is_empty));
    assert_eq!(runtime.project_budget().unwrap().requests, 1);
    assert!(admin(runtime.clone(), &json!({"message":"另一个新任务"}))
        .await
        .unwrap_err()
        .to_string()
        .contains("项目"));
    assert_eq!(runtime.teams.list().unwrap().len(), 1);
}

#[tokio::test]
async fn combined_limits_apply_to_replanning_and_model_selection_without_persisting_the_projection()
{
    let root = TestRoot::new();
    let mut decision = one_worker();
    decision["new_agents"][0]["profile_id"] = json!("@auto");
    let (url, server) = sequence_server(vec![
        admin_tool_body("create_sub_agents", eight_worker_decision()),
        admin_tool_body("create_sub_agents", decision),
        chat_body("已完成核对。", "stop"),
    ])
    .await;
    let runtime = test_runtime(&root, url);
    runtime
        .set_project_budget(None, Some(requests(3)), Cycle::Manual)
        .unwrap();
    let queued = admin(
        runtime.clone(),
        &json!({
            "message":"核对现有材料","budget":{"max_requests":9}
        }),
    )
    .await
    .unwrap();
    let done = settled(&runtime, &queued.id).await;
    assert_eq!(done.status, "completed", "{:?}", done.events);
    assert_eq!(done.agents.len(), 2);
    let fit = done.agents[1]
        .model_choice
        .as_ref()
        .unwrap()
        .budget_fit
        .unwrap();
    assert_eq!((fit.requests, fit.assignments), (Some(1), 1));
    let actual = done.usage_budget.unwrap();
    assert_eq!(actual.requests, 3);
    assert_eq!(actual.limits.max_requests, Some(9));
    assert!(actual.blocked.is_none());
    assert!(runtime.project_budget().unwrap().blocked.is_some());
    let calls = server.await.unwrap();
    for (i, call) in calls.iter().take(2).enumerate() {
        let body = packet(call);
        assert_eq!(
            body["team_budget"]["remaining_requests_including_this"],
            3 - i
        );
        assert_eq!(body["team_budget"]["correction"].is_string(), i == 1);
        assert_eq!(body["worker_limit"], 2 - i);
    }
}

#[tokio::test]
async fn standalone_plan_prices_the_whole_roster_and_preserves_fixed_models() {
    let root = TestRoot::new();
    let mut value = draft();
    for agent in value["agents"].as_array_mut().unwrap() {
        agent["profile_id"] = json!("writer");
    }
    let (url, server) = sequence_server(vec![chat_body(&value.to_string(), "stop")]).await;
    let runtime = test_runtime(&root, url);
    runtime
        .set_project_budget(None, Some(requests(6)), Cycle::Manual)
        .unwrap();
    let idle = plan(&runtime, &json!({"goal":GOAL,"profile_id":"writer"}))
        .await
        .unwrap();
    assert_eq!(idle.status, "idle");
    assert!(idle.usage_budget.is_none());
    for role in &idle.agents {
        assert_eq!(role.profile_id, "writer");
        let fit = role.model_choice.as_ref().unwrap().budget_fit.unwrap();
        assert_eq!((fit.requests, fit.assignments), (Some(5), 3));
    }
    let calls = server.await.unwrap();
    assert_eq!(
        packet(&calls[0])["project_budget"]["remaining_requests_including_this"],
        6
    );
    assert_eq!(runtime.project_budget().unwrap().requests, 1);
}

#[tokio::test]
async fn dollar_projection_refuses_an_unpriced_pin_before_planning_or_creating_a_session() {
    let root = TestRoot::new();
    let runtime = test_runtime(&root, "http://127.0.0.1:1/v1".into());
    runtime
        .set_project_budget(
            None,
            Some(Limits {
                max_usd: Some(1.0),
                ..Default::default()
            }),
            Cycle::Manual,
        )
        .unwrap();
    let err = admin(
        runtime.clone(),
        &json!({"message":"核对材料","profile_id":"writer"}),
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("公开价"));
    let err = plan(&runtime, &json!({"goal":GOAL,"profile_id":"writer"}))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("公开价"));
    assert!(runtime.teams.list().unwrap().is_empty());
    assert_eq!(runtime.project_budget().unwrap().requests, 0);
}
