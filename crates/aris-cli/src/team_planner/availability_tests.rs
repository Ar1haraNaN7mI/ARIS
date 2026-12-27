use super::*;
use aris_core::kei_balance::{Preflight, Status};

#[tokio::test]
async fn a_withdrawal_during_planning_reaches_the_final_choice_without_balance_checks() {
    use aris_core::harness::SelectionReason;
    use aris_core::model_evidence::{feedback, Quality};
    let root = TestRoot::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rt = test_runtime(
        &root,
        format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    assert_eq!(rt.outer_home, root.0.join("outer"));
    let mut gateway = rt.config.kei.clone();
    let mut alternative = gateway.profile("writer").unwrap();
    alternative.id = "reviewer".into();
    alternative.model = "exact-reviewer-model".into();
    gateway.profiles.push(alternative);
    aris_core::kei::save_kei_config(&rt.outer_home, &gateway).unwrap();
    assert!(rt.kei_preflight().await.is_empty());

    // Seed two equally eligible models in the isolated project's local
    // feedback index. The reviewer has three adoptions and the writer one.
    let home = rt.project_memory.home();
    let records: Vec<_> = (0..6)
        .map(|i| {
            let model = if i < 3 {
                "exact-writer-model"
            } else {
                "exact-reviewer-model"
            };
            let rating = if i < 2 { "revise" } else { "adopted" };
            json!({
                "token": format!("private-vote-{i}"), "rated_at":chrono::Utc::now(),
                "rating":rating, "team_id":"some-team", "team_name":"private-team",
                "agent_id":"author", "agent_name":"private-role", "session_id":"private-session",
                "run_id":format!("run-{i}"), "turn_id":format!("turn-{i}"),
                "model":model, "category":"writing", "revision":format!("content-{i}")
            })
        })
        .collect();
    let index = json!({
        "project": home.file_name().unwrap().to_str().unwrap(),
        "cleared_at":null, "records":records
    });
    std::fs::write(
        home.join("learn/delivery-feedback.json"),
        serde_json::to_vec(&index).unwrap(),
    )
    .unwrap();
    let planner = rt.clone();
    let job = tokio::spawn(async move { plan(&planner, &json!({"goal": GOAL})).await.unwrap() });
    let (mut controller, request) = pending_admin_request(&listener).await;
    let input = request["messages"][1]["content"].as_str().unwrap();
    let body: Value = serde_json::from_str(input).unwrap();
    let suggested = body["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "reviewer")
        .unwrap();
    assert_eq!(suggested["recommended_for"], json!(["writing"]));
    assert_eq!(
        suggested["quality"]["writing"],
        json!({"adopted":3,"revise":0})
    );
    assert!(!input.contains("private-"));
    feedback::forget(&rt, "private-vote-5").unwrap();
    let mut proposal = draft();
    proposal["agents"][0]["profile_id"] = json!("@auto");
    proposal["agents"][1]["role"] = json!("copywriter");
    reply_fixture(&mut controller, chat_body(&proposal.to_string(), "stop")).await;
    let team = tokio::time::timeout(Duration::from_secs(10), job)
        .await
        .unwrap()
        .unwrap();
    let writer = team.agents[0].model_choice.as_ref().unwrap();
    assert_eq!(writer.profile_id, "writer");
    assert_ne!(writer.reason, Some(SelectionReason::Quality));
    let peer = team.agents[1].model_choice.as_ref().unwrap();
    assert_eq!(peer.profile_id, "reviewer");
    assert_eq!(
        peer.quality,
        Some(Quality {
            adopted: 2,
            revise: 0
        })
    );
}

#[tokio::test]
async fn direct_inputs_override_aggregate_ratings_locally_until_a_vote_is_withdrawn() {
    use aris_core::{harness::SelectionReason, model_evidence::feedback};
    let root = TestRoot::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rt = test_runtime(
        &root,
        format!("http://{}/v1", listener.local_addr().unwrap()),
    );
    let mut gateway = rt.config.kei.clone();
    let mut alternative = gateway.profile("writer").unwrap();
    alternative.id = "reviewer".into();
    alternative.model = "exact-reviewer-model".into();
    gateway.profiles.push(alternative);
    aris_core::kei::save_kei_config(&rt.outer_home, &gateway).unwrap();
    let inputs = json!([
        {"category":"review","model":"exact-reviewer-model"},
        {"category":"writing","model":"exact-writer-model"}
    ]);
    let mut records = Vec::new();
    // The writer leads 5:3 overall but trails 0:3 with the two planned inputs.
    for (m, model) in ["exact-writer-model", "exact-reviewer-model"]
        .iter()
        .enumerate()
    {
        for i in 0..8 {
            let rating = if (m == 1) == (i < 3) {
                "adopted"
            } else {
                "revise"
            };
            records.push(json!({
                "token":format!("private-{m}-{i}"), "rated_at":chrono::Utc::now(),
                "rating":rating, "team_id":"some-team", "team_name":"private-team",
                "agent_id":"author", "agent_name":"private-role", "session_id":"private-session",
                "run_id":format!("run-{m}-{i}"), "turn_id":format!("turn-{m}-{i}"),
                "model":model, "category":"writing", "revision":format!("content-{m}-{i}"),
                "inputs":if i < 3 { inputs.clone() } else {
                    json!([{"category":"research","model":"private-upstream"}])
                }
            }));
        }
    }
    let home = rt.project_memory.home();
    let index = json!({"project":home.file_name().unwrap().to_str().unwrap(),
                        "cleared_at":null, "records":records});
    std::fs::write(
        home.join("learn/delivery-feedback.json"),
        serde_json::to_vec(&index).unwrap(),
    )
    .unwrap();
    for withdraw in [false, true] {
        let planner = rt.clone();
        let job =
            tokio::spawn(async move { plan(&planner, &json!({"goal": GOAL})).await.unwrap() });
        let (mut controller, request) = pending_admin_request(&listener).await;
        let input = request["messages"][1]["content"].as_str().unwrap();
        assert!(!input.contains("private-") && !input.contains("collaborations"));
        if withdraw {
            feedback::forget(&rt, "private-1-0").unwrap();
        }
        let mut proposal = draft();
        proposal["agents"][2]["prompt"] = json!("撰写推广稿，给出完整中文定稿。");
        proposal["agents"][2]["profile_id"] = json!("@auto");
        reply_fixture(&mut controller, chat_body(&proposal.to_string(), "stop")).await;
        let team = tokio::time::timeout(Duration::from_secs(10), job)
            .await
            .unwrap()
            .unwrap();
        let choice = team.agents[2].model_choice.as_ref().unwrap();
        if withdraw {
            assert_eq!(choice.profile_id, "writer");
            assert_eq!(choice.reason, Some(SelectionReason::Quality));
        } else {
            assert_eq!(choice.profile_id, "reviewer");
            assert_eq!(choice.reason, Some(SelectionReason::Collaboration));
            let proof = choice.collaboration.as_ref().unwrap();
            assert_eq!(serde_json::to_value(&proof.inputs).unwrap(), inputs);
            assert_eq!((proof.adopted, proof.revise), (3, 0));
        }
    }
}

#[tokio::test]
async fn cached_kei_prices_revalue_exact_handoffs_after_planning_without_exposing_counters() {
    use aris_core::harness::SelectionReason;
    use sha2::{Digest, Sha256};
    let root = TestRoot::new();
    let rt = test_runtime(&root, "http://127.0.0.1:1/v1".into());
    let mut profiles = catalog();
    let mut records = Vec::new();
    for (i, profile) in profiles.iter_mut().enumerate() {
        profile.signals.official = true;
        let requests = [4, 1][i];
        let elapsed = [1000, 1200][i];
        for j in 0..3 {
            records.push(json!({
                "token":format!("private-{i}-{j}"), "rated_at":chrono::Utc::now(),
                "rating":"adopted", "team_id":"prior", "team_name":"prior",
                "agent_id":"writer", "agent_name":"writer", "session_id":"prior-session",
                "run_id":format!("r-{i}-{j}"),"turn_id":format!("t-{i}-{j}"),
                "model":profile.model,"category":"writing","revision":format!("rev-{i}-{j}"),
                "inputs":[{"category":"review","model":"exact-reviewer-model"},
                          {"category":"writing","model":"exact-writer-model"}],
                "effort":{"elapsed_ms":elapsed,"requests":requests,"tokens":1200*requests,
                    "kei":vec![json!({"input":1000,"output":200,"read":400,"write":0});requests]}
            }));
        }
    }
    let home = rt.project_memory.home();
    std::fs::write(home.join("learn/delivery-feedback.json"), json!({
        "project":home.file_name().unwrap().to_str().unwrap(),"cleared_at":null,"records":records
    }).to_string()).unwrap();
    let quote = |a: f64, b: f64| {
        let mut usd = json!({});
        let mut rates = json!({});
        for (model, price) in [("exact-writer-model", a), ("exact-reviewer-model", b)] {
            let key = format!("{:x}", Sha256::digest(model.as_bytes()));
            usd[&key] = json!(price);
            rates[&key] = json!({"groups":[1.0,1.0],"unit":{"request":price}});
        }
        std::fs::write(
            rt.outer_home.join("kei-public-prices-v1.json"),
            json!({"requested_at":chrono::Utc::now(),"usd":usd,"rates":rates}).to_string(),
        )
        .unwrap();
    };
    let mut proposal = draft();
    proposal["agents"][2]["prompt"] = json!("撰写完整推广稿。");
    proposal["agents"][2]["profile_id"] = json!("@auto");
    let plan = |profiles: &[CatalogProfile]| {
        parse_plan(&proposal.to_string(), GOAL, profiles, None, &root.0, None)
            .unwrap()
            .agents[2]
            .model_choice
            .clone()
            .unwrap()
    };
    quote(0.03, 0.06);
    let mut profiles = routing::enrich(&rt, profiles).await.unwrap();
    let public = serde_json::to_string(&profiles).unwrap();
    assert!(
        !public.contains("efficiency")
            && !public.contains("private-")
            && !public.contains("elapsed_ms")
    );
    let first = plan(&profiles);
    assert_eq!(first.reason, Some(SelectionReason::PartnerCost));
    assert_eq!(first.profile_id, "reviewer");
    // Four cheap calls now beat one expensive call. The earlier receipt keeps
    // its original quote; only the next dispatch gets the refreshed rates.
    quote(0.01, 0.06);
    routing::refresh_history(&rt, chrono::Utc::now(), &mut profiles);
    routing::apply_prices(&rt, &mut profiles);
    let revised = plan(&profiles);
    assert_eq!(revised.profile_id, "writer");
    assert_eq!(revised.reason, Some(SelectionReason::PartnerCost));
    assert_eq!(
        revised
            .collaboration
            .unwrap()
            .efficiency
            .unwrap()
            .median_cost_microusd,
        Some(40000)
    );
    assert_eq!(
        first
            .collaboration
            .unwrap()
            .efficiency
            .unwrap()
            .median_cost_microusd,
        Some(60000)
    );
}

#[tokio::test]
async fn post_planning_quota_uses_the_latest_key_and_current_local_prices_only() {
    use aris_core::{
        harness::{KeyFitStatus, SelectionReason},
        kei_balance::Allowance,
    };
    use sha2::{Digest, Sha256};
    let root = TestRoot::new();
    let team = admin_context(&root);
    let rt = test_runtime(&root, "http://127.0.0.1:1/v1".into());
    let mut routes = routes();
    for (p, _) in &mut routes {
        p.signals.official = true;
    }
    let profiles = routes.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>();
    let mut proposal = one_worker();
    proposal["new_agents"][0]["profile_id"] = json!("@auto");
    let parse = |c: &[CatalogProfile]| {
        parse_admin(&proposal.to_string(), &team, c, true, &root.0)
            .unwrap()
            .1
    };
    let before = parse(&profiles);
    assert_eq!(before[0].profile_id, "writer");
    assert!(before[0].model_choice.as_ref().unwrap().key_fit.is_none());
    let cap = |i, left| Allowance {
        bucket: i,
        remaining_usd: Some(left),
    };
    let checks = Preflight::default()
        .with_allowance_for_test(&routes[0].1, cap(0, 0.0123456))
        .with_allowance_for_test(&routes[1].1, cap(1, 1.));
    let copy = |current: &Preflight| {
        availability::revised_catalog(&routes, current, &profiles, &before, std::iter::empty())
            .unwrap()
    };
    assert!(copy(&Preflight::default()).is_none());
    let local = copy(&checks).unwrap();
    assert_eq!(
        serde_json::to_value(&local).unwrap(),
        serde_json::to_value(&profiles).unwrap()
    );
    let price = |at: chrono::DateTime<chrono::Utc>| {
        let mut rates = json!({});
        for p in &local {
            rates[format!("{:x}", Sha256::digest(p.model.as_bytes()))] = json!(0.05);
        }
        std::fs::write(
            rt.outer_home.join("kei-public-prices-v1.json"),
            json!({"requested_at":at,"usd":rates}).to_string(),
        )
        .unwrap();
    };
    price(chrono::Utc::now());
    let mut live = local.clone();
    routing::apply_prices(&rt, &mut live);
    let after = parse(&live);
    let picked = after[0].model_choice.as_ref().unwrap();
    assert_eq!(picked.profile_id, "reviewer");
    assert_eq!(picked.reason, Some(SelectionReason::KeyQuota));
    assert_eq!(picked.key_fit.unwrap().status, KeyFitStatus::Fits);
    let team_wire = serde_json::to_string(&after).unwrap();
    assert!(!team_wire.contains("0.0123456") && !team_wire.contains("private-fixture"));
    price(chrono::Utc::now() - chrono::TimeDelta::hours(25));
    routing::apply_prices(&rt, &mut live);
    let unknown = parse(&live);
    assert_eq!(unknown[0].profile_id, "writer");
    assert_eq!(
        unknown[0]
            .model_choice
            .as_ref()
            .unwrap()
            .key_fit
            .unwrap()
            .status,
        KeyFitStatus::UnknownCost
    );
    // Changing credentials without changing the upstream model must use
    // the new grouping, including when the two profiles now share one Key.
    let mut rotated = routes.clone();
    rotated[1].1.api_key = rotated[0].1.api_key.clone();
    let revised =
        availability::revised_catalog(&rotated, &checks, &profiles, &before, std::iter::empty())
            .unwrap()
            .unwrap();
    assert!(revised
        .iter()
        .all(|p| p.signals.allowance == Some(cap(0, 0.0123456))));
}

#[tokio::test]
async fn changed_model_or_vision_is_excluded_instead_of_reusing_its_old_evidence() {
    let root = TestRoot::new();
    let team = admin_context(&root);
    let routes = routes();
    let profiles = catalog();
    let checks = Preflight::for_test(&routes[0].1, Status::Active);
    let mut choice = one_worker();
    let explicit = parse_admin(&choice.to_string(), &team, &profiles, true, &root.0)
        .unwrap()
        .1;
    choice["new_agents"][0]["profile_id"] = json!("@auto");
    let auto = parse_admin(&choice.to_string(), &team, &profiles, true, &root.0)
        .unwrap()
        .1;
    for change in 0..4 {
        let mut changed = routes.clone();
        match change {
            0 => changed[0].0.model = "different-model".into(),
            1 => changed[0].0.signals.vision = true,
            2 => changed[0].0.signals.official = true,
            _ => {
                changed.remove(0);
            }
        }
        let check = |agents: &[TeamAgent]| {
            availability::revised_catalog(&changed, &checks, &profiles, agents, std::iter::empty())
        };
        assert!(check(&explicit).is_err());
        let fresh = check(&auto).unwrap().unwrap();
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0].id, "reviewer");
    }
}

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

#[tokio::test]
async fn final_load_snapshot_refreshes_the_default_and_cooldown_without_a_balance_query() {
    use aris_core::harness::SelectionReason;
    use aris_core::project_budget::RouteLoad;
    let root = TestRoot::new();
    let team = admin_context(&root);
    let mut profiles = catalog();
    profiles[0].signals.preferred = true;
    let mut proposal = one_worker();
    proposal["new_agents"][0]["profile_id"] = json!("@auto");
    let parse = |c: &[CatalogProfile]| {
        parse_admin(&proposal.to_string(), &team, c, true, &root.0)
            .unwrap()
            .1
    };
    let before = parse(&profiles);
    assert_eq!(before[0].profile_id, "writer");
    let mut routes = routes();
    for (index, (profile, _)) in routes.iter_mut().enumerate() {
        profile.signals.route = Some(RouteLoad {
            key_group: index,
            active_key: 0,
            active_model: 0,
        });
    }
    routes[1].0.signals.preferred = true;
    let latest = |current: &[(CatalogProfile, LlmConfig)]| {
        let revised = availability::revised_catalog(
            current,
            &Preflight::default(),
            &profiles,
            &before,
            std::iter::empty(),
        )
        .unwrap()
        .unwrap();
        parse(&revised)[0].model_choice.clone().unwrap()
    };
    let fresh = latest(&routes);
    assert_eq!(fresh.profile_id, "reviewer");
    assert_eq!(fresh.reason, Some(SelectionReason::Default));
    routes[1].0.signals.availability = Some(aris_llm::KeiHealthState::Cooldown);
    routes[0].0.signals.route.as_mut().unwrap().active_key = 3;
    let healthy = latest(&routes);
    assert_eq!(healthy.profile_id, "writer");
    assert_eq!(healthy.reason, Some(SelectionReason::Health));
    assert_eq!(healthy.route_load.unwrap().active_key, 3);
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
