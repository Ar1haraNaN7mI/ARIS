use super::super::{
    tests::{assign, candidates, measure, timed},
    KeiHealthState, Reason, SelectionMode,
};
use super::*;
use aris_core::harness::budget::Limits;
use serde_json::json;

fn role(id: &str, profile: &str, deps: &[&str]) -> PlannedAgent {
    PlannedAgent {
        id: id.into(),
        depends_on: deps.iter().map(|s| s.to_string()).collect(),
        ..assign(profile)
    }
}

fn assignments(ids: &[&str]) -> Vec<AdminAssignment> {
    ids.iter()
        .map(|id| AdminAssignment {
            agent_id: id.to_string(),
            instruction: "Write a plan".into(),
        })
        .collect()
}

fn route(
    key_group: usize,
    active_key: usize,
    active_model: usize,
) -> Option<aris_core::project_budget::RouteLoad> {
    Some(aris_core::project_budget::RouteLoad {
        key_group,
        active_key,
        active_model,
    })
}

#[test]
fn key_pressure_beats_an_idle_alias_and_receipts_count_other_roles_at_the_same_depth_only() {
    let mut ps = candidates();
    ps[0].signals.route = route(1, 0, 0);
    ps[1].signals.route = route(1, 0, 0);
    let mut independent = ps[0].clone();
    independent.id = "separate".into();
    independent.signals.route = route(2, 0, 0);
    ps.push(independent);
    let roles = [
        role("automatic", AUTO, &[]),
        role("fixed", "a", &[]),
        role("reader", "b", &[]),
        role("later", AUTO, &["automatic"]),
    ];
    let choices = Batch::new(&roles, &[], &[], &ps, None)
        .allocate(&roles, &ps, None)
        .unwrap();
    assert_eq!(choices[0].profile_id, "separate");
    assert_eq!(choices[0].reason, Some(Reason::RouteLoad));
    assert_eq!(choices[0].route_load.unwrap().parallel_key, 0);
    for pinned in &choices[1..3] {
        let fit = pinned.route_load.unwrap();
        assert_eq!((fit.parallel_key, fit.parallel_model), (1, 0));
        assert!(pinned.reason.is_none());
    }
    assert_eq!(choices[3].profile_id, "a");
    assert_eq!(choices[3].route_load.unwrap().parallel_key, 0);
    for snapshot in [
        serde_json::to_string(&ps).unwrap(),
        serde_json::to_string(&choices).unwrap(),
    ] {
        assert!(!snapshot.contains("key_group"));
    }
    assert!(!serde_json::to_string(&ps).unwrap().contains("active_model"));
}

#[test]
fn same_account_balances_per_model_after_price_health_and_vision() {
    let mut ps = candidates();
    ps[0].signals.route = route(0, 4, 4);
    ps[1].signals.route = route(0, 4, 0);
    let mut job = assign(AUTO);
    let pick = |profiles: &[CatalogProfile], agent: &PlannedAgent| {
        Batch::new(std::slice::from_ref(agent), &[], &[], profiles, None)
            .choose(agent, profiles, None)
            .unwrap()
    };
    let choice = pick(&ps, &job);
    assert_eq!(choice.profile_id, "b");
    assert_eq!(choice.reason, Some(Reason::RouteLoad));
    ps[1].signals.availability = Some(KeiHealthState::Cooldown);
    assert_eq!(pick(&ps, &job).reason, Some(Reason::Health));
    ps[1].signals.availability = None;
    ps[0].signals.reference_usd = Some(0.01);
    ps[1].signals.reference_usd = Some(0.02);
    assert_eq!(pick(&ps, &job).reason, Some(Reason::Price));
    ps[0].signals.vision = true;
    job.requires_vision = true;
    assert_eq!(pick(&ps, &job).reason, Some(Reason::Vision));
}

#[test]
fn equivalent_keys_spread_identical_models_and_ignore_unselected_existing_workers() {
    let mut ps = candidates();
    ps[1].model = ps[0].model.clone();
    ps[0].signals.route = route(0, 0, 0);
    ps[1].signals.route = route(1, 0, 0);
    let roles = ["one", "two", "three", "four"].map(|id| role(id, AUTO, &[]));
    let inactive =
        serde_json::from_value(json!({"id":"old","name":"old","profile_id":"a"})).unwrap();
    let choices = Batch::new(&roles, &[inactive], &[], &ps, None)
        .allocate(&roles, &ps, None)
        .unwrap();
    assert_eq!(
        choices
            .iter()
            .map(|c| c.profile_id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "a", "b"]
    );
    assert_eq!(choices[1].reason, Some(Reason::RouteLoad));
    for c in choices {
        let load = c.route_load.unwrap();
        assert_eq!((load.parallel_key, load.parallel_model), (1, 1));
    }
}

#[test]
fn independent_roles_share_load_by_actual_model_even_across_profile_aliases() {
    let mut profiles = candidates();
    let mut alias = profiles[0].clone();
    alias.id = "also-a".into();
    alias.signals.preferred = false;
    profiles.push(alias);
    let roles = ["one", "two", "three", "four"].map(|id| role(id, AUTO, &[]));
    let mut batch = Batch::new(&roles, &[], &[], &profiles, None);
    for (index, agent) in roles.iter().enumerate() {
        let choice = batch.choose(agent, &profiles, None).unwrap();
        let (model, reason) = if index % 2 == 0 {
            ("model-a", Reason::Default)
        } else {
            ("model-b", Reason::Load)
        };
        assert_eq!(choice.model, model);
        assert_eq!(choice.mode, SelectionMode::Auto);
        assert_eq!(choice.reason, Some(reason));
        assert!(choice.suggested_model.is_none());
    }
}

#[test]
fn active_existing_roles_and_later_explicit_roles_take_priority_over_auto() {
    let profiles = candidates();
    let new = [role("auto", AUTO, &[]), role("manual", "a", &[])];
    let mut batch = Batch::new(&new, &[], &[], &profiles, None);
    let auto = batch.choose(&new[0], &profiles, None).unwrap();
    assert_eq!(auto.profile_id, "b");
    assert_eq!(auto.reason, Some(Reason::Load));
    let manual = batch.choose(&new[1], &profiles, None).unwrap();
    assert_eq!(manual.profile_id, "a");
    assert_eq!(manual.mode, SelectionMode::Admin);
    assert!(manual.reason.is_none() && manual.suggested_model.is_none());

    let existing = [("active", "a"), ("idle", "b")].map(|(id, profile)| {
        serde_json::from_value(json!({"id":id,"name":id,"profile_id":profile})).unwrap()
    });
    let mut batch = Batch::new(
        &new[..1],
        &existing,
        &assignments(&["active", "auto"]),
        &profiles,
        None,
    );
    let selected = batch.choose(&new[0], &profiles, None).unwrap();
    assert_eq!(selected.profile_id, "b");
    assert_eq!(selected.reason, Some(Reason::Load));
}

#[test]
fn existing_codex_assignment_reserves_the_canonical_gpt_model() {
    let mut profiles = candidates();
    profiles[0].id = "gpt".into();
    let existing = [serde_json::from_value(json!({
        "id":"legacy", "name":"Legacy role", "profile_id":"codex"
    }))
    .unwrap()];
    let new = [assign(AUTO)];
    let mut batch = Batch::new(
        &new,
        &existing,
        &assignments(&["legacy", "writer"]),
        &profiles,
        None,
    );
    let choice = batch.choose(&new[0], &profiles, None).unwrap();
    assert_eq!(choice.profile_id, "b");
    assert_eq!(choice.reason, Some(Reason::Load));
}

#[test]
fn serial_dependencies_do_not_create_parallel_load_even_in_reverse_order() {
    let profiles = candidates();
    let roles = [
        role("publish", AUTO, &["edit"]),
        role("edit", AUTO, &["draft"]),
        role("draft", "a", &[]),
    ];
    let mut batch = Batch::new(&roles, &[], &[], &profiles, None);
    for agent in &roles[..2] {
        let choice = batch.choose(agent, &profiles, None).unwrap();
        assert_eq!(choice.profile_id, "a");
        assert_eq!(choice.reason, Some(Reason::Default));
    }
}

fn rated(inputs: &[(&str, &str)]) -> Vec<CatalogProfile> {
    let mut profiles = candidates();
    let mut inputs = inputs
        .iter()
        .map(|&(model, kind)| Partner {
            model: model.into(),
            category: kind.into(),
        })
        .collect::<Vec<_>>();
    inputs.sort_unstable();
    for (i, p) in profiles.iter_mut().enumerate() {
        p.signals
            .collaborations
            .push(aris_core::model_evidence::Collaboration {
                category: "writing".into(),
                inputs: inputs.clone(),
                adopted: [0, 4][i],
                revise: [4, 0][i],
                efficiency: None,
            });
    }
    profiles
}

#[test]
fn collaboration_resolves_auto_inputs_in_either_order_and_uses_only_direct_roles() {
    let ps = rated(&[("model-a", "writing")]);
    let mut roles = [
        role("draft", AUTO, &[]),
        role("edit", AUTO, &["draft"]),
        role("publish", AUTO, &["edit"]),
    ];
    for reverse in [false, true] {
        if reverse {
            roles.reverse();
        }
        let choices = Batch::new(&roles, &[], &[], &ps, None)
            .allocate(&roles, &ps, None)
            .unwrap();
        let pick = |id: &str| &choices[roles.iter().position(|r| r.id == id).unwrap()];
        assert_eq!(pick("draft").profile_id, "a");
        assert_eq!(pick("edit").profile_id, "b");
        assert_eq!(pick("edit").reason, Some(Reason::Collaboration));
        assert_eq!(pick("edit").collaboration.as_ref().unwrap().adopted, 4);
        assert_eq!(pick("publish").profile_id, "a");
        assert!(pick("publish").collaboration.is_none());
    }
}

#[test]
fn current_instructions_drive_both_sides_of_an_out_of_order_handoff() {
    let mut ps = rated(&[("model-a", "coding")]);
    for p in &mut ps {
        p.signals.collaborations[0].category = "review".into();
    }
    let roles = [role("edit", AUTO, &["draft"]), role("draft", AUTO, &[])];
    let mut current = assignments(&["draft", "edit"]);
    current[0].instruction = "编写代码修复网关".into();
    current[1].instruction = "复核交付结果".into();
    let choices = Batch::new(&roles, &[], &current, &ps, None)
        .allocate(&roles, &ps, None)
        .unwrap();
    assert_eq!(choices[1].category, "coding");
    assert_eq!(choices[1].profile_id, "a");
    let reviewer = &choices[0];
    assert_eq!(reviewer.category, "review");
    assert_eq!(reviewer.profile_id, "b");
    assert_eq!(reviewer.reason, Some(Reason::Collaboration));
    let handoff = reviewer.collaboration.as_ref().unwrap();
    assert_eq!(handoff.inputs[0].category, "coding");
    assert_eq!((handoff.adopted, handoff.revise), (4, 0));
    assert_eq!(roles[0].role, "writer");
    assert_eq!(roles[1].prompt, "Write a plan");
}

#[test]
fn direct_inputs_preserve_repeated_models_and_resolve_active_legacy_profiles() {
    let mut ps = rated(&[
        ("model-a", "research"),
        ("model-a", "research"),
        ("model-b", "writing"),
    ]);
    ps[0].id = "gpt".into();
    let existing = [serde_json::from_value(json!({
        "id":"old","name":"Old","role":"researcher","profile_id":"codex"
    }))
    .unwrap()];
    let mut roles = [
        role("edit", AUTO, &["draft", "old", "source"]),
        role("draft", AUTO, &[]),
        role("source", "gpt", &[]),
    ];
    roles[2].role = "researcher".into();
    let mut assigned = assignments(&["old", "edit", "draft", "source"]);
    assigned[0].instruction = "Research the sources".into();
    let choices = Batch::new(&roles, &existing, &assigned, &ps, None)
        .allocate(&roles, &ps, None)
        .unwrap();
    assert_eq!(choices[0].reason, Some(Reason::Collaboration));
    assert_eq!(
        choices[0].collaboration,
        Some(ps[1].signals.collaborations[0].clone())
    );
    assert_eq!(choices[1].profile_id, "b");
    assert_eq!(choices[2].profile_id, "gpt");
    assert_eq!(choices[2].mode, SelectionMode::Admin);

    // An old idle role must supply neither stale evidence nor a partial
    // combination that accidentally matches a different, shorter history.
    let shorter = rated(&[("model-a", "research"), ("model-b", "writing")]);
    for (p, other) in ps.iter_mut().zip(shorter) {
        p.signals
            .collaborations
            .extend(other.signals.collaborations);
    }
    roles.swap(0, 1);
    let choices = Batch::new(&roles, &existing, &assigned[1..], &ps, None)
        .allocate(&roles, &ps, None)
        .unwrap();
    assert_eq!(choices[1].profile_id, "gpt");
    assert!(choices[1].collaboration.is_none());
}

#[test]
fn unrelated_history_preserves_controller_order_and_explicit_models_stay_pinned() {
    for ps in [
        candidates(),
        rated(&[("model-a", "research")]),
        rated(&[("removed", "writing")]),
    ] {
        let choices = assert_original_order(&ps);
        assert!(choices.iter().all(|c| c.collaboration.is_none()));
    }
    let ps = rated(&[("model-a", "writing")]);
    let pinned = [role("edit", "a", &["draft"]), role("draft", "a", &[])];
    for fixed in [None, Some("a")] {
        let choices = Batch::new(&pinned, &[], &[], &ps, None)
            .allocate(&pinned, &ps, fixed)
            .unwrap();
        assert_eq!(choices[0].profile_id, "a");
        assert!(choices[0].reason.is_none());
        assert_eq!(choices[0].collaboration.as_ref().unwrap().revise, 4);
    }
}

#[test]
fn pending_input_does_not_jump_ahead_of_an_independent_ready_role() {
    let ps = rated(&[("model-b", "writing")]);
    let roles = [
        role("edit", AUTO, &["draft"]),
        role("independent", AUTO, &[]),
        role("draft", AUTO, &[]),
    ];
    let choices = Batch::new(&roles, &[], &[], &ps, None)
        .allocate(&roles, &ps, None)
        .unwrap();
    assert_eq!(choices[1].profile_id, "a");
    assert_eq!(choices[2].profile_id, "b");
    assert_eq!(choices[0].profile_id, "b");
    assert_eq!(choices[0].reason, Some(Reason::Collaboration));
}

fn assert_original_order(ps: &[CatalogProfile]) -> Vec<ModelChoice> {
    // Same-depth roles compete for the preferred model. If the first
    // waits for draft, the second takes model A before it can be assigned.
    let roles = [
        role("first", AUTO, &["draft"]),
        role("second", AUTO, &["pinned"]),
        role("draft", AUTO, &[]),
        role("pinned", "b", &[]),
    ];
    let choices = Batch::new(&roles, &[], &[], ps, None)
        .allocate(&roles, ps, None)
        .unwrap();
    assert_eq!(choices[0].profile_id, "a");
    assert_eq!(choices[1].profile_id, "b");
    assert!(choices[0].collaboration.is_none());
    choices
}

#[test]
fn a_single_vote_or_one_well_rated_candidate_does_not_delay_dispatch() {
    let mut ps = rated(&[("model-a", "writing")]);
    ps[0].signals.collaborations[0].revise = 1;
    ps[1].signals.collaborations[0].adopted = 1;
    assert_original_order(&ps);
    ps[1].signals.collaborations[0].adopted = 4;
    assert_original_order(&ps);
    ps[1].signals.collaborations.clear();
    assert_original_order(&ps);
}

#[test]
fn aliases_and_different_input_sets_cannot_create_a_comparison() {
    let mut ps = rated(&[("model-a", "writing")]);
    let mut alias = ps[1].clone();
    alias.id = "also-a".into();
    alias.model = ps[0].model.clone();
    ps[1].signals.collaborations[0].inputs[0].model = "model-b".into();
    assert_original_order(&ps);
    // Even inconsistent snapshots of two routes to A must not look like
    // two independently rated downstream models.
    ps.push(alias);
    assert_original_order(&ps);
}

#[test]
fn adoption_rates_within_ten_percentage_points_keep_dispatch_order() {
    for adopted in [9, 8] {
        let mut ps = rated(&[("model-a", "writing")]);
        let row = &mut ps[0].signals.collaborations[0];
        row.adopted = 8;
        row.revise = 2;
        let row = &mut ps[1].signals.collaborations[0];
        row.adopted = adopted;
        row.revise = 10 - adopted;
        assert_original_order(&ps);
    }
}

fn draft_input() -> Vec<Partner> {
    vec![Partner {
        model: "model-a".into(),
        category: "writing".into(),
    }]
}

#[test]
fn reversed_roster_waits_for_a_decisive_comparable_duration_or_cost() {
    for (times, costs, reason) in [
        ([121, 100], [None, None], Reason::PartnerTime),
        ([120, 100], [Some(300), Some(200)], Reason::PartnerCost),
    ] {
        let ps = timed(draft_input(), times, costs);
        let roles = [role("edit", AUTO, &["draft"]), role("draft", AUTO, &[])];
        let choices = Batch::new(&roles, &[], &[], &ps, None)
            .allocate(&roles, &ps, None)
            .unwrap();
        assert_eq!(choices[0].profile_id, "b");
        assert_eq!(choices[0].reason, Some(reason));
        assert_eq!(choices[1].profile_id, "a");
        assert_eq!(
            choices[0].collaboration.as_ref().unwrap().inputs,
            draft_input()
        );
    }
}

#[test]
fn an_equal_turn_quote_suppresses_single_request_price_in_either_role_order() {
    let mut ps = timed(draft_input(), [120, 100], [Some(3), Some(3)]);
    ps[0].signals.preferred = false;
    ps[1].signals.preferred = true;
    ps[1].signals.reference_usd = Some(0.02);
    let mut roles = [role("draft", AUTO, &[]), role("edit", AUTO, &["draft"])];
    for editor in [1, 0] {
        let choices = Batch::new(&roles, &[], &[], &ps, None)
            .allocate(&roles, &ps, None)
            .unwrap();
        assert_eq!(choices[1 - editor].profile_id, "a");
        assert_eq!(choices[editor].profile_id, "b");
        assert_eq!(choices[editor].reason, Some(Reason::Default));
        assert!(choices[editor].collaboration.is_some());
        roles.reverse();
    }
}

#[test]
fn tied_incomplete_or_aliased_turns_must_not_reorder_the_planned_team() {
    for costs in [[None, Some(0)], [Some(3), Some(3)]] {
        assert_original_order(&timed(draft_input(), [120, 100], costs));
    }
    let mut ps = timed(draft_input(), [121, 100], [Some(3), Some(2)]);
    ps[1].signals.collaborations[0]
        .efficiency
        .as_mut()
        .unwrap()
        .samples = 2;
    assert_original_order(&ps);
    ps[1].signals.collaborations[0]
        .efficiency
        .as_mut()
        .unwrap()
        .samples = 3;
    ps[1].signals.collaborations[0].inputs[0].category = "research".into();
    let mut alias = ps[1].clone();
    alias.id = "alias".into();
    alias.model = ps[0].model.clone();
    alias.signals.collaborations[0].inputs = draft_input();
    ps.push(alias);
    assert_original_order(&ps);
    let mut ps = timed(draft_input(), [121, 100], [Some(3), Some(2)]);
    // A third cold model blocks an otherwise measurable time advantage.
    let mut cold = ps[0].clone();
    cold.id = "cold".into();
    cold.model = "cold".into();
    cold.signals.preferred = false;
    cold.signals.collaborations.clear();
    ps.push(cold);
    assert_original_order(&ps);
}

#[test]
fn collaboration_cannot_take_the_only_key_eligible_for_a_dependent_role() {
    let mut ps = rated(&[("model-b", "writing")]);
    for (i, p) in ps.iter_mut().enumerate() {
        p.signals.official = true;
        p.signals.reference_usd = Some(0.1);
        p.signals.allowance = Some(aris_core::kei_balance::Allowance {
            bucket: i,
            remaining_usd: Some(0.1),
        });
    }
    ps[0].signals.vision = true;
    let mut roles = [role("draft", AUTO, &[]), role("image", AUTO, &["draft"])];
    roles[1].requires_vision = true;
    let choices = Batch::new(&roles, &[], &[], &ps, None)
        .allocate(&roles, &ps, None)
        .unwrap();
    assert_eq!(choices[0].profile_id, "b");
    assert_eq!(choices[0].reason, Some(Reason::KeyQuota));
    assert_eq!(choices[1].profile_id, "a");
    assert_eq!(choices[1].reason, Some(Reason::Vision));
    assert!(choices[1].collaboration.is_none());
}

fn measured() -> Vec<CatalogProfile> {
    let mut profiles = candidates();
    for (i, p) in profiles.iter_mut().enumerate() {
        measure(p, 6, 6, 6, 100);
        let history = p.signals.history.get_mut("writing").unwrap();
        history.median_requests = Some([3, 1][i]);
        history.median_tokens = Some([24_000, 8_000][i]);
        p.signals.reference_usd = Some([0.02, 0.03][i]);
        p.signals.official = true;
    }
    profiles
}

fn budget(limits: Limits) -> TeamBudget {
    TeamBudget {
        revision: "version".into(),
        started_at: "2026-01-01T00:00:00Z".into(),
        limits,
        requests: 2,
        tokens: 12_000,
        usd_high: 0.02,
        in_flight: 0,
        unknown_tokens: 0,
        unpriced: 0,
        blocked: None,
    }
}

#[test]
fn the_team_budget_still_precedes_feedback() {
    let mut ps = measured();
    for (i, p) in ps.iter_mut().enumerate() {
        p.signals.quality.insert(
            "writing".into(),
            aris_core::model_evidence::Quality {
                adopted: [4, 1][i],
                revise: [0, 3][i],
            },
        );
    }
    let roles = [assign(AUTO)];
    let cap = budget(Limits {
        max_requests: Some(3),
        ..Default::default()
    });
    let mut batch = Batch::new(&roles, &[], &[], &ps, Some(&cap));
    let pick = batch.choose(&roles[0], &ps, None).unwrap();
    assert_eq!(pick.profile_id, "b");
    assert_eq!(pick.reason, Some(Reason::Budget));
}

#[test]
fn each_remaining_limit_can_change_the_choice_for_two_assignments_but_not_one() {
    let profiles = measured();
    let roles = [role("one", AUTO, &[]), role("two", AUTO, &[])];
    // Model A is cheaper per call. Two typical turns cost 6 requests,
    // 48k tokens and $0.12 on A, versus 2 requests, 16k and $0.06 on B.
    for limits in [
        Limits {
            max_requests: Some(6),
            ..Default::default()
        },
        Limits {
            max_tokens: Some(48_000),
            ..Default::default()
        },
        Limits {
            max_usd: Some(0.12),
            ..Default::default()
        },
    ] {
        let cap = budget(limits);
        for (n, expected, reason) in [(1, "a", Reason::Price), (2, "b", Reason::Budget)] {
            let assigned = assignments(&["one", "two"][..n]);
            let mut batch = Batch::new(&roles[..n], &[], &assigned, &profiles, Some(&cap));
            let choice = batch.choose(&roles[0], &profiles, None).unwrap();
            assert_eq!(choice.profile_id, expected, "{:?}", cap.limits);
            assert_eq!(choice.reason, Some(reason));
            let balance = choice.budget_fit.unwrap();
            assert_eq!(balance.assignments, n);
            assert_eq!(balance.requests, cap.limits.max_requests.map(|_| 4));
            assert_eq!(balance.tokens, cap.limits.max_tokens.map(|_| 36_000));
            if let Some(usd) = balance.usd {
                assert!((usd - 0.10).abs() < 1e-12);
            }
        }
    }
}

#[test]
fn a_tight_budget_can_advise_but_cannot_replace_an_explicit_or_fixed_model() {
    let profiles = measured();
    let cap = budget(Limits {
        max_requests: Some(3),
        ..Default::default()
    });
    let role = assign("a");
    let mut batch = Batch::new(
        std::slice::from_ref(&role),
        &[],
        &assignments(&["writer"]),
        &profiles,
        Some(&cap),
    );
    let explicit = batch.choose(&role, &profiles, None).unwrap();
    assert_eq!(explicit.profile_id, "a");
    assert_eq!(explicit.suggested_model.as_deref(), Some("model-b"));
    assert_eq!(explicit.mode, SelectionMode::Admin);
    assert!(explicit.reason.is_none());
    let fixed = batch.choose(&role, &profiles, Some("a")).unwrap();
    assert_eq!(fixed.profile_id, "a");
    assert_eq!(fixed.mode, SelectionMode::Fixed);
    assert!(fixed.suggested_model.is_none() && fixed.reason.is_none());
}

#[test]
fn missing_measurements_never_make_a_model_look_cheaper() {
    let mut profiles = measured();
    let missing = profiles[1].signals.history.get_mut("writing").unwrap();
    missing.median_tokens = None;
    missing.median_requests = None;
    profiles[1].signals.reference_usd = None;
    let cap = budget(Limits {
        max_requests: Some(3),
        max_tokens: Some(20_000),
        max_usd: Some(0.03),
    });
    let roles = [assign(AUTO)];
    let mut batch = Batch::new(
        &roles,
        &[],
        &assignments(&["writer"]),
        &profiles,
        Some(&cap),
    );
    let choice = batch.choose(&roles[0], &profiles, None).unwrap();
    assert_eq!(choice.profile_id, "a");
    assert_eq!(choice.reason, Some(Reason::Default));
}

#[test]
fn direct_image_reading_is_required_even_for_an_explicit_model() {
    let mut profiles = candidates();
    let mut image = assign(AUTO);
    image.requires_vision = true;
    let mut batch = Batch::new(std::slice::from_ref(&image), &[], &[], &profiles, None);
    assert!(batch.choose(&image, &profiles, None).is_err());
    assert!(batch.choose(&image, &profiles[..1], None).is_err());
    profiles[1].signals.vision = true;
    profiles[1].signals.availability = Some(KeiHealthState::Cooldown);
    let choice = batch.choose(&image, &profiles, None).unwrap();
    assert_eq!(choice.profile_id, "b");
    assert_eq!(choice.reason, Some(Reason::Vision));
    assert!(choice.requires_vision);
    image.profile_id = "a".into();
    assert!(batch.choose(&image, &profiles, None).is_err());
    assert!(batch.choose(&image, &profiles, Some("a")).is_err());
}
