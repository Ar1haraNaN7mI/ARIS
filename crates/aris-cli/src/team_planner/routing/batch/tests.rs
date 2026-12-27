use super::super::{
    tests::{assign, candidates, measure},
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
