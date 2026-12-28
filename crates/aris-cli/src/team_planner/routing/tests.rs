use super::*;

pub(super) fn candidates() -> Vec<CatalogProfile> {
    ["a", "b"]
        .into_iter()
        .map(|id| CatalogProfile {
            id: id.into(),
            name: id.into(),
            family: "gpt".into(),
            model: format!("model-{id}"),
            signals: Signals {
                preferred: id == "a",
                ..Default::default()
            },
        })
        .collect()
}

pub(super) fn assign(id: &str) -> PlannedAgent {
    PlannedAgent {
        id: "writer".into(),
        role: "writer".into(),
        name: "Author".into(),
        profile_id: id.into(),
        prompt: "Write a plan".into(),
        depends_on: vec![],
        files: vec![],
        delivery: None,
        requires_vision: false,
    }
}

pub(super) fn measure(
    profile: &mut CatalogProfile,
    turns: usize,
    completed: usize,
    verified: usize,
    ms: u64,
) {
    profile.signals.history.insert(
        "writing".into(),
        Evidence {
            turns,
            completed,
            verified,
            median_ms: Some(ms),
            ..Default::default()
        },
    );
}

#[test]
fn partial_data_does_not_reward_unmeasured_speed_or_an_unknown_price() {
    let mut ps = candidates();
    measure(&mut ps[0], 2, 0, 0, 1500);
    measure(&mut ps[1], 2, 2, 2, 10);
    ps[1].signals.reference_usd = Some(0.);
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Default)));
    ps[0].signals.preferred = false;
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Order)));
    ps[0].signals.reference_usd = Some(0.001);
    assert_eq!(recommend(&ps, "writing"), Some((1, Reason::Price)));
    ps[1].signals.reference_usd = None;
    measure(&mut ps[1], 3, 2, 0, 10);
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Order)));
    assert!(recommend(&[], "writing").is_none());
}

#[test]
fn comparable_outcomes_allow_latency_and_then_public_price_to_decide() {
    let mut ps = candidates();
    measure(&mut ps[0], 8, 1, 1, 30);
    measure(&mut ps[1], 8, 8, 8, 100);
    assert_eq!(recommend(&ps, "writing"), Some((1, Reason::Outcome)));
    measure(&mut ps[0], 8, 8, 0, 30);
    assert_eq!(recommend(&ps, "writing"), Some((1, Reason::Outcome)));
    ps[0].signals.reference_usd = Some(0.01);
    ps[1].signals.reference_usd = Some(0.03);
    measure(&mut ps[0], 8, 8, 8, 121);
    assert_eq!(recommend(&ps, "writing"), Some((1, Reason::Time)));
    measure(&mut ps[0], 8, 8, 8, 120);
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Price)));
}

#[test]
fn exact_assignments_are_preserved_and_withdrawing_learning_removes_prior_suggestions() {
    let mut ps = candidates();
    measure(&mut ps[1], 7, 7, 6, 100);
    suggest(&mut ps);
    let selected = choose(&assign(AUTO), &ps, None).unwrap();
    assert_eq!(selected.profile_id, "b");
    assert_eq!(selected.history.unwrap().verified, 6);
    assert_eq!(ps[1].signals.recommended_for, ["writing"]);
    assert_eq!(recommend(&ps, "research"), Some((0, Reason::Default)));
    let admin = choose(&assign("a"), &ps, None).unwrap();
    assert_eq!(admin.profile_id, "a");
    assert_eq!(admin.suggested_model.as_deref(), Some("model-b"));
    let user = choose(&assign("a"), &ps, Some("a")).unwrap();
    assert_eq!(user.mode, SelectionMode::Fixed);
    assert!(user.suggested_model.is_none());
    assert!(choose(&assign(AUTO), &ps, Some("a")).is_err());
    assert!(choose(&assign("unknown"), &ps, None).is_err());
    assert!(withdraw_history(&mut ps));
    assert!(!withdraw_history(&mut ps));
    let wire = serde_json::to_string(&ps).unwrap();
    for private in [
        "history",
        "recommended_for",
        "preferred",
        "official",
        "health",
    ] {
        assert!(!wire.contains(private));
    }
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Default)));
}

#[test]
fn skip_cooling_profiles_but_keep_explicit_bindings_and_allow_recovery() {
    let mut ps = candidates();
    measure(&mut ps[0], 9, 9, 9, 1);
    for state in [KeiHealthState::Cooldown, KeiHealthState::Probing] {
        ps[0].signals.availability = Some(state);
        assert_eq!(recommend(&ps, "writing"), Some((1, Reason::Health)));
        assert_eq!(choose(&assign("a"), &ps, None).unwrap().profile_id, "a");
    }
    ps[0].signals.availability = Some(KeiHealthState::ProbeReady);
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Outcome)));
}

fn ratings(a: (usize, usize), b: (usize, usize)) -> BTreeMap<(String, String), Quality> {
    [("model-a", a), ("model-b", b)]
        .into_iter()
        .map(|(model, (adopted, revise))| {
            (
                (model.into(), "writing".into()),
                Quality { adopted, revise },
            )
        })
        .collect()
}

pub(super) fn timed(
    inputs: Vec<Partner>,
    times: [u64; 2],
    costs: [Option<u64>; 2],
) -> Vec<CatalogProfile> {
    let mut ps = candidates();
    for (i, p) in ps.iter_mut().enumerate() {
        p.signals.official = true;
        p.signals.reference_usd = Some(0.01);
        p.signals.collaborations.push(Collaboration {
            category: "writing".into(),
            inputs: inputs.clone(),
            adopted: 4,
            revise: 0,
            efficiency: Some(model_evidence::PartnerEfficiency {
                samples: 3,
                median_ms: times[i],
                median_requests: 2,
                median_tokens: None,
                median_cost_microusd: costs[i],
            }),
        });
    }
    ps
}

fn paired(ps: &[CatalogProfile], id: &str) -> ModelChoice {
    select(
        (&assign(id), "writing"),
        ps,
        None,
        None,
        &Default::default(),
        &Default::default(),
        &ps[0].signals.collaborations[0].inputs,
    )
    .unwrap()
}

fn research() -> Vec<Partner> {
    vec![Partner {
        model: "private-source".into(),
        category: "research".into(),
    }]
}

#[test]
fn comparable_handoffs_use_elapsed_turns_then_whole_cost_without_reusing_per_call_signals() {
    let mut ps = timed(research(), [121, 100], [Some(1), Some(2)]);
    measure(&mut ps[0], 5, 5, 4, 10);
    measure(&mut ps[1], 5, 5, 4, 900);
    let decision = paired(&ps, AUTO);
    assert_eq!(decision.profile_id, "b");
    assert_eq!(decision.reason, Some(Reason::PartnerTime));
    // Comparing unconditioned roles and manually bound roles stays unchanged.
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Time)));
    assert_eq!(paired(&ps, "a").profile_id, "a");
    assert!(paired(&ps, "a").reason.is_none());
    let wire = serde_json::to_string(&ps).unwrap();
    assert!(!wire.contains("median_cost_microusd") && !wire.contains("private-source"));
    // Exactly 120% still qualifies for a cost comparison. The more expensive
    // single request may be cheaper for an entire delivery.
    let effort = ps[0].signals.collaborations[0].efficiency.as_mut().unwrap();
    effort.median_ms = 120;
    effort.median_cost_microusd = Some(3);
    ps[0].signals.reference_usd = Some(0.001);
    let decision = paired(&ps, AUTO);
    assert_eq!(decision.profile_id, "b");
    assert_eq!(decision.reason, Some(Reason::PartnerCost));
    assert_eq!(
        decision
            .collaboration
            .unwrap()
            .efficiency
            .unwrap()
            .median_cost_microusd,
        Some(2)
    );
    // Lower single-request latency and price must not break a measured tie.
    ps[0].signals.preferred = false;
    ps[1].signals.preferred = true;
    ps[0].signals.collaborations[0]
        .efficiency
        .as_mut()
        .unwrap()
        .median_cost_microusd = Some(2);
    let decision = paired(&ps, AUTO);
    assert_eq!(decision.profile_id, "b");
    assert_eq!(decision.reason, Some(Reason::Default));
}

#[test]
fn incomplete_costs_keep_whole_duration_and_revert_only_to_the_reference_price() {
    let mut ps = timed(research(), [110, 100], [Some(1), Some(2)]);
    measure(&mut ps[0], 5, 5, 4, 10);
    measure(&mut ps[1], 5, 5, 4, 900);
    ps[1].signals.reference_usd = Some(0.001);
    let original = ps[0].signals.clone();
    ps[0].signals.collaborations[0]
        .efficiency
        .as_mut()
        .unwrap()
        .median_cost_microusd = None;
    assert_eq!(paired(&ps, AUTO).reason, Some(Reason::Price));
    for (official, price) in [(false, None), (true, None), (true, Some(f64::NAN))] {
        ps[0].signals = original.clone();
        ps[0].signals.official = official;
        ps[0].signals.reference_usd = price;
        let decision = paired(&ps, AUTO);
        assert_eq!(decision.profile_id, "a");
        assert_eq!(decision.reason, Some(Reason::Default));
        assert_eq!(
            decision
                .collaboration
                .unwrap()
                .efficiency
                .unwrap()
                .median_cost_microusd,
            None
        );
    }
    // Missing estimates on roles filtered by whole duration are irrelevant.
    let mut ps = timed(research(), [110, 100], [Some(2), Some(1)]);
    let mut slow = ps[0].clone();
    slow.id = "slow".into();
    slow.model = "model-slow".into();
    slow.signals.official = false;
    slow.signals.reference_usd = None;
    slow.signals.collaborations[0]
        .efficiency
        .as_mut()
        .unwrap()
        .median_ms = 121;
    ps.push(slow);
    assert_eq!(paired(&ps, AUTO).reason, Some(Reason::PartnerCost));
}

#[test]
fn partial_or_impossible_samples_restore_the_per_request_strategy() {
    let mut ps = timed(research(), [121, 100], [Some(2), Some(1)]);
    measure(&mut ps[0], 5, 5, 4, 10);
    measure(&mut ps[1], 5, 5, 4, 900);
    for (count, ms, requests) in [(2, 100, 1), (5, 100, 1), (3, 0, 1), (3, 100, 0)] {
        let effort = ps[1].signals.collaborations[0].efficiency.as_mut().unwrap();
        effort.samples = count;
        effort.median_ms = ms;
        effort.median_requests = requests;
        assert_eq!(paired(&ps, AUTO).reason, Some(Reason::Time));
    }
    ps[1].signals.collaborations[0].efficiency = None;
    assert_eq!(paired(&ps, AUTO).reason, Some(Reason::Time));
    ps[1].signals.collaborations.clear();
    assert_eq!(paired(&ps, AUTO).reason, Some(Reason::Time));
}

#[test]
fn quality_and_route_availability_still_precede_whole_turn_efficiency() {
    let mut ps = timed(research(), [300, 100], [Some(3), Some(1)]);
    replace_quality(&mut ps, &ratings((5, 0), (4, 8)));
    assert_eq!(paired(&ps, AUTO).reason, Some(Reason::Quality));
    ps[1].signals.collaborations[0].revise = 8;
    assert_eq!(paired(&ps, AUTO).reason, Some(Reason::Collaboration));
    ps[1].signals.availability = Some(KeiHealthState::Cooldown);
    assert_eq!(paired(&ps, AUTO).reason, Some(Reason::Health));
}

#[test]
fn only_the_matching_direct_inputs_can_override_global_adoption_rates() {
    let mut profiles = candidates();
    replace_quality(&mut profiles, &ratings((14, 4), (5, 12)));
    let upstream = Partner {
        model: "peer-private".into(),
        category: "review".into(),
    };
    let inputs = [upstream.clone()];
    for (idx, profile) in profiles.iter_mut().enumerate() {
        profile.signals.collaborations = vec![Collaboration {
            category: "writing".into(),
            inputs: inputs.to_vec(),
            adopted: [0, 4][idx],
            revise: [4, 0][idx],
            efficiency: None,
        }];
    }
    let evaluate = |profiles: &[CatalogProfile], via: &[Partner], id: &str| {
        select(
            (&assign(id), "writing"),
            profiles,
            None,
            None,
            &Default::default(),
            &Default::default(),
            via,
        )
        .unwrap()
    };
    let paired = evaluate(&profiles, &inputs, AUTO);
    assert_eq!(paired.profile_id, "b");
    assert_eq!(paired.reason, Some(Reason::Collaboration));
    assert_eq!(paired.collaboration.unwrap().adopted, 4);
    assert_eq!(paired.quality.unwrap().revise, 12);
    assert_eq!(recommend(&profiles, "writing"), Some((0, Reason::Quality)));
    let visible = serde_json::to_string(&profiles).unwrap();
    assert!(!visible.contains("peer-private") && !visible.contains("collaborations"));
    let fixed = evaluate(&profiles, &inputs, "a");
    assert_eq!(fixed.profile_id, "a");
    assert!(fixed.reason.is_none());
    for via in [
        vec![],
        vec![upstream.clone(), upstream.clone()],
        vec![Partner {
            category: "research".into(),
            ..upstream
        }],
    ] {
        let generic = evaluate(&profiles, &via, AUTO);
        assert_eq!(generic.reason, Some(Reason::Quality));
        assert!(generic.collaboration.is_none());
    }
    profiles[1].signals.availability = Some(KeiHealthState::Cooldown);
    assert_eq!(
        evaluate(&profiles, &inputs, AUTO).reason,
        Some(Reason::Health)
    );
    profiles[1].signals.availability = None;
    profiles[0].signals.collaborations[0].revise = 2;
    assert_eq!(
        evaluate(&profiles, &inputs, AUTO).reason,
        Some(Reason::Quality)
    );
    replace_quality(&mut profiles, &BTreeMap::new());
    assert!(withdraw_history(&mut profiles));
    assert!(evaluate(&profiles, &inputs, AUTO).collaboration.is_none());
}

#[test]
fn helper_reviews_stay_out_of_the_role_planner_and_can_be_withdrawn_alone() {
    let mut ps = candidates();
    let before = serde_json::to_value(&ps).unwrap();
    for (idx, profile) in ps.iter_mut().enumerate() {
        profile.signals.cowork = vec![CoworkGroup {
            requester_model: "local-only-requester".into(),
            category: "writing".into(),
            adopted: [0, 9][idx],
            revise: [9, 0][idx],
            efficiency: Some(model_evidence::PartnerEfficiency {
                samples: 7,
                median_ms: 210,
                median_requests: 3,
                median_tokens: Some(1500),
                median_cost_microusd: Some(52),
            }),
            ..Default::default()
        }];
    }
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Default)));
    assert_eq!(serde_json::to_value(&ps).unwrap(), before);
    clear_assistance_cost(&mut ps[1].signals.cowork);
    let effort = ps[1].signals.cowork[0].efficiency.unwrap();
    assert_eq!(effort.median_cost_microusd, None);
    assert_eq!(effort.median_tokens, Some(1500));
    assert!(withdraw_history(&mut ps));
    assert!(ps.iter().all(|p| p.signals.cowork.is_empty()));
    assert!(!withdraw_history(&mut ps));
}

#[test]
fn quality_needs_two_rated_models_and_keeps_cold_or_close_contenders() {
    let mut ps = candidates();
    for a in [(0, 0), (0, 2), (9, 1), (21, 2)] {
        replace_quality(&mut ps, &ratings(a, (3, 0)));
        assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Default)));
    }
    replace_quality(&mut ps, &ratings((0, 3), (3, 0)));
    assert_eq!(recommend(&ps, "writing"), Some((1, Reason::Quality)));
    assert_eq!(recommend(&ps, "coding"), Some((0, Reason::Default)));
    let mut cold = candidates().remove(0);
    cold.id = "c".into();
    cold.model = "model-c".into();
    ps.push(cold);
    // A loses to B. C has no ratings and can still win on default.
    assert_eq!(recommend(&ps, "writing"), Some((2, Reason::Default)));
}

#[test]
fn explicit_feedback_precedes_speed_and_price_but_preserves_hard_filters_and_pins() {
    let mut ps = candidates();
    measure(&mut ps[0], 4, 4, 4, 10);
    measure(&mut ps[1], 4, 4, 4, 600);
    ps[0].signals.reference_usd = Some(0.01);
    ps[1].signals.reference_usd = Some(0.1);
    replace_quality(&mut ps, &ratings((1, 3), (3, 1)));
    let choice = choose(&assign(AUTO), &ps, None).unwrap();
    assert_eq!(choice.profile_id, "b");
    assert_eq!(choice.reason, Some(Reason::Quality));
    assert_eq!(choice.quality.unwrap().adopted, 3);
    assert!(choose(&assign("a"), &ps, None).unwrap().reason.is_none());
    let fixed = choose(&assign("a"), &ps, Some("a")).unwrap();
    assert_eq!(fixed.profile_id, "a");
    assert_eq!(fixed.mode, SelectionMode::Fixed);
    assert!(fixed.reason.is_none() && fixed.suggested_model.is_none());
    assert_eq!(fixed.quality.unwrap().revise, 3);
    ps[0].signals.vision = true;
    let mut vision = assign(AUTO);
    vision.requires_vision = true;
    assert_eq!(
        choose(&vision, &ps, None).unwrap().reason,
        Some(Reason::Vision)
    );
    ps[1].signals.availability = Some(KeiHealthState::Cooldown);
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Health)));
    ps[1].signals.availability = None;
    measure(&mut ps[1], 4, 1, 1, 1);
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Outcome)));
}

#[test]
fn replacing_or_withdrawing_feedback_rebuilds_aliases_and_removes_old_recommendations() {
    let mut ps = candidates();
    let mut alias = ps[0].clone();
    alias.id = "alias".into();
    ps.push(alias);
    let mut feedback = ratings((1, 2), (4, 0));
    feedback.insert(("unlisted".into(), "writing".into()), Quality::default());
    feedback.insert(("model-a".into(), "unexpected".into()), Quality::default());
    assert!(replace_quality(&mut ps, &feedback));
    assert!(!replace_quality(&mut ps, &feedback));
    assert_eq!(ps[0].signals.quality, ps[2].signals.quality);
    assert_eq!(ps[1].signals.recommended_for, ["writing"]);
    let wire = serde_json::to_value(&ps).unwrap();
    assert_eq!(
        wire[0]["quality"],
        json!({"writing":{"adopted":1,"revise":2}})
    );
    assert!(!wire.to_string().contains("unlisted"));
    assert!(replace_quality(&mut ps, &ratings((1, 2), (2, 0))));
    assert!(ps[1].signals.recommended_for.is_empty());
    assert_eq!(recommend(&ps, "writing"), Some((0, Reason::Default)));
    assert!(replace_quality(&mut ps, &BTreeMap::new()));
    assert!(!serde_json::to_string(&ps).unwrap().contains("quality"));
    replace_quality(&mut ps, &feedback);
    assert!(withdraw_history(&mut ps));
    let wire = serde_json::to_string(&ps).unwrap();
    assert!(!wire.contains("quality") && !wire.contains("recommended_for"));
    assert!(choose(&assign(AUTO), &ps, None).unwrap().quality.is_none());
}
