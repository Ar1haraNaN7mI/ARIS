use super::*;
use aris_core::kei_balance::{Preflight, Status};

fn routes() -> Vec<(CatalogProfile, LlmConfig)> {
    catalog()
        .into_iter()
        .map(|p| {
            let mut config = test_config("https://kei-code.com/v1".into(), LlmProtocol::Responses);
            config.api_key = format!("private-fixture-{}", p.id);
            config.model.clone_from(&p.model);
            (p, config)
        })
        .collect()
}

#[test]
fn automatic_selection_skips_exhausted_astra_but_explicit_or_resumed_admin_stays_pinned() {
    let mut profiles = routes();
    profiles[0].0.id = "gpt".into();
    profiles[0].0.model = "gpt-6.2-astra".into();
    profiles[0].1.model = "gpt-6.2-astra".into();
    let current = profiles[0].1.clone();
    let checks = Preflight::for_test(&current, Status::Exhausted);
    for pinned in ["codex", "gpt"] {
        let error = availability::filter(&mut profiles, &checks, Some(pinned)).unwrap_err();
        assert!(error.to_string().contains("已用完"));
        assert!(!error.to_string().contains(&current.api_key));
        assert_eq!(profiles.len(), 2);
    }
    availability::filter(&mut profiles, &checks, None).unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(
        admin_selection(&profiles, None, &current).unwrap().0.id,
        "reviewer"
    );
    assert!(admin_selection(&profiles, Some("codex"), &current).is_err());
}

#[test]
fn scope_is_the_resolved_key_and_inconclusive_checks_never_block() {
    let mut profiles = routes();
    let original = profiles[0].1.clone();
    profiles[1].1.api_key.clone_from(&original.api_key);
    for status in [
        Status::Active,
        Status::Unchecked,
        Status::Unavailable,
        Status::RateLimited,
    ] {
        availability::filter(
            &mut profiles,
            &Preflight::for_test(&original, status),
            Some("writer"),
        )
        .unwrap();
        assert_eq!(profiles.len(), 2);
    }
    let denied = Preflight::for_test(&original, Status::Expired);
    assert!(availability::filter(&mut profiles.clone(), &denied, None).is_err());
    profiles[1].1.api_key = "rotated-fixture".into();
    profiles[1].1.model.clone_from(&original.model);
    availability::filter(&mut profiles, &denied, None).unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].0.id, "reviewer");
}

#[test]
fn plan_reuses_the_returned_draft_when_an_automatic_candidate_expires() {
    let root = TestRoot::new();
    let routes = routes();
    let profiles = catalog();
    let checks = Preflight::for_test(&routes[0].1, Status::Invalid);
    let mut draft = draft();
    for agent in draft["agents"].as_array_mut().unwrap() {
        agent["profile_id"] = json!("writer");
    }
    let fixed = parse(draft.clone(), Some("writer"), &root).unwrap();
    assert!(availability::revised_catalog(
        &routes,
        &checks,
        &profiles,
        &fixed.agents,
        std::iter::empty()
    )
    .is_err());
    for agent in draft["agents"].as_array_mut().unwrap() {
        agent["profile_id"] = json!("@auto");
    }
    let automatic = parse(draft.clone(), None, &root).unwrap();
    let revised = availability::revised_catalog(
        &routes,
        &checks,
        &profiles,
        &automatic.agents,
        std::iter::empty(),
    )
    .unwrap()
    .unwrap();
    let plan = parse_plan(&draft.to_string(), GOAL, &revised, None, &root.0, None).unwrap();
    assert!(plan
        .agents
        .iter()
        .all(|agent| agent.profile_id == "reviewer"));
}

#[tokio::test]
async fn changed_preflight_reranks_new_auto_roles_only_and_preserves_existing_work() {
    let root = TestRoot::new();
    let mut team = admin_context(&root);
    let routes = routes();
    let profiles = catalog();
    let mut choice = one_worker();
    choice["new_agents"][0]["profile_id"] = json!("@auto");
    let parse = |c: &[CatalogProfile]| parse_admin(&choice.to_string(), &team, c, true, &root.0);
    let (_, workers, _) = parse(&profiles).unwrap();
    let picked = &workers[0].profile_id;
    let original = &routes.iter().find(|(p, _)| &p.id == picked).unwrap().1;
    let checks = Preflight::for_test(original, Status::Disabled);
    let available =
        availability::revised_catalog(&routes, &checks, &profiles, &workers, std::iter::empty())
            .unwrap()
            .unwrap();
    assert_eq!(available.len(), 1);
    assert_ne!(&parse(&available).unwrap().1[0].profile_id, picked);
    let mut explicit = workers.clone();
    explicit[0].model_choice.as_mut().unwrap().mode = aris_core::harness::SelectionMode::Admin;
    assert!(availability::revised_catalog(
        &routes,
        &checks,
        &profiles,
        &explicit,
        std::iter::empty()
    )
    .is_err());
    assert!(
        availability::revised_catalog(&routes, &checks, &profiles, &[], workers.iter()).is_err()
    );

    let mut previous = workers[0].clone();
    previous.output = "已完成的调研".into();
    previous.session_id = "prior-session".into();
    team.agents.push(previous);
    let tools = admin_tools(&team, &available, true);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].function.name, "create_sub_agents");
    let mut ready = workers[0].clone();
    ready.id = "ready".into();
    ready.session_id = "ready-session".into();
    ready.profile_id.clone_from(&available[0].id);
    team.agents.push(ready);
    let tools = admin_tools(&team, &available, true);
    assert_eq!(tools.len(), 2);
    for tool in &tools {
        let agent = &tool.function.parameters["properties"]["assignments"]["items"]["properties"]
            ["agent_id"];
        assert_eq!(agent["enum"], json!(["ready"]));
    }
    let runtime = test_runtime(&root, "http://127.0.0.1:1/v1".into());
    let session = runtime.sessions.create();
    let messages = admin_messages(
        &team,
        "继续",
        &available,
        true,
        &session.read(),
        "fixture",
        None,
    )
    .unwrap();
    let text = messages.last().unwrap().text();
    let request: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(request["existing_roles"][0]["output"], "已完成的调研");
    assert!(request["existing_roles"][0]["dispatch"]
        .as_str()
        .unwrap()
        .contains("Unavailable"));
    assert!(!text.contains("private-fixture-"));
    assert!(!text.contains("已停用"));
}
