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
