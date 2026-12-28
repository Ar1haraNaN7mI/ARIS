use super::super::{
    tests::{assign, candidates, measure, timed},
    withdraw_history, Batch, CatalogProfile, KeiHealthState, ModelChoice, PlannedAgent, Reason,
    SelectionMode, AUTO,
};
use aris_core::{
    harness::{AdminAssignment, KeyFit, KeyFitStatus as Status},
    kei_balance::Allowance,
};
use serde_json::json;

fn priced() -> Vec<CatalogProfile> {
    let mut ps = candidates();
    for (idx, p) in ps.iter_mut().enumerate() {
        p.signals.official = true;
        p.signals.reference_usd = Some(0.1);
        p.signals.allowance = Some(Allowance {
            bucket: idx,
            remaining_usd: Some(0.2),
        });
    }
    ps
}

fn role(id: &str, profile: &str) -> PlannedAgent {
    PlannedAgent {
        id: id.into(),
        ..assign(profile)
    }
}

fn allocate(ps: &[CatalogProfile], roles: &[PlannedAgent]) -> Vec<ModelChoice> {
    Batch::new(roles, &[], &[], ps, None)
        .allocate(roles, ps, None)
        .unwrap()
}

fn auto(ps: &[CatalogProfile]) -> ModelChoice {
    allocate(ps, &[assign(AUTO)]).pop().unwrap()
}

#[test]
fn a_high_adoption_rate_cannot_overrule_a_known_key_shortfall() {
    let mut ps = priced();
    for (i, p) in ps.iter_mut().enumerate() {
        p.signals.quality.insert(
            "writing".into(),
            aris_core::model_evidence::Quality {
                adopted: [1, 3][i],
                revise: [2, 0][i],
            },
        );
    }
    assert_eq!(auto(&ps).reason, Some(Reason::Quality));
    ps[1].signals.allowance.as_mut().unwrap().remaining_usd = Some(0.05);
    assert_eq!(auto(&ps).reason, Some(Reason::KeyQuota));
    assert_eq!(auto(&ps).profile_id, "a");
}

#[test]
fn partner_ratings_only_rank_routes_that_survive_key_checks() {
    use aris_core::model_evidence::{Collaboration, Partner};
    let mut ps = priced();
    let inputs = vec![Partner {
        model: ps[0].model.clone(),
        category: "writing".into(),
    }];
    for (i, p) in ps.iter_mut().enumerate() {
        p.signals.collaborations.push(Collaboration {
            category: "writing".into(),
            inputs: inputs.clone(),
            adopted: [0, 3][i],
            revise: [3, 0][i],
            efficiency: None,
        });
    }
    let mut roles = [role("source", "a"), role("editor", AUTO)];
    roles[1].depends_on = vec!["source".into()];
    assert_eq!(allocate(&ps, &roles)[1].reason, Some(Reason::Collaboration));
    ps[1].signals.allowance.as_mut().unwrap().remaining_usd = Some(0.05);
    let choices = allocate(&ps, &roles);
    assert_eq!(choices[1].reason, Some(Reason::KeyQuota));
    assert_eq!(choices[1].profile_id, "a");
}

#[test]
fn handoff_efficiency_does_not_override_a_known_key_shortfall() {
    let mut ps = timed(
        vec![aris_core::model_evidence::Partner {
            model: "model-a".into(),
            category: "writing".into(),
        }],
        [200, 100],
        [Some(50), Some(10)],
    );
    for (i, p) in ps.iter_mut().enumerate() {
        p.signals.allowance = Some(Allowance {
            bucket: i,
            remaining_usd: Some(0.2),
        });
    }
    let mut roles = [role("source", "a"), role("editor", AUTO)];
    roles[1].depends_on = vec!["source".into()];
    assert_eq!(allocate(&ps, &roles)[1].reason, Some(Reason::PartnerTime));
    ps[1].signals.allowance.as_mut().unwrap().remaining_usd = Some(0.);
    let picks = allocate(&ps, &roles);
    assert_eq!(picks[1].profile_id, "a");
    assert_eq!(picks[1].reason, Some(Reason::KeyQuota));
}

#[test]
fn same_model_different_keys_share_neither_quota_nor_estimates() {
    let mut ps = priced();
    ps[0].signals.allowance.as_mut().unwrap().remaining_usd = Some(0.11234567);
    ps[1].model = ps[0].model.clone();
    let mut roles = [role("x", AUTO), role("y", AUTO), role("z", AUTO)];
    roles[1].depends_on = vec!["x".into()];
    roles[2].depends_on = vec!["y".into()];
    let choices = allocate(&ps, &roles);
    assert_eq!(
        choices
            .iter()
            .map(|c| c.profile_id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "b"]
    );
    assert_eq!(choices[1].reason, Some(Reason::KeyQuota));
    assert_eq!(
        choices[0].key_fit,
        Some(KeyFit {
            status: Status::Fits,
            roles: 1,
            requests: 1
        })
    );
    assert_eq!(
        choices[1].key_fit,
        Some(KeyFit {
            status: Status::Fits,
            roles: 2,
            requests: 2
        })
    );
    assert_eq!(choices[1].key_fit, choices[2].key_fit);
    let wire = serde_json::to_string(&choices).unwrap();
    assert!(wire.contains("key_quota"));
    let restored: Vec<ModelChoice> = serde_json::from_str(&wire).unwrap();
    assert_eq!(restored[1].key_fit, choices[1].key_fit);
    let prompt = serde_json::to_string(&ps).unwrap();
    for private in ["allowance", "bucket", "0.11234567", "remaining_usd"] {
        assert!(!wire.contains(private) && !prompt.contains(private));
    }
    assert!(!prompt.contains("key_fit"));
}

#[test]
fn selected_existing_and_later_explicit_roles_claim_their_shared_key_first() {
    let mut ps = priced();
    let mut alias = ps[0].clone();
    alias.id = "gpt".into();
    alias.model = "third-model".into();
    ps.push(alias);
    let existing = ["prior", "idle"].map(|id| {
        serde_json::from_value(json!({
            "id":id, "name":id, "profile_id":"codex"
        }))
        .unwrap()
    });
    let assignments = ["prior", "auto", "manual"].map(|id| AdminAssignment {
        agent_id: id.into(),
        instruction: "work".into(),
    });
    let mut roles = [role("auto", AUTO), role("manual", "a")];
    roles[1].depends_on = vec!["auto".into()];
    let choices = Batch::new(&roles, &existing, &assignments, &ps, None)
        .allocate(&roles, &ps, None)
        .unwrap();
    assert_eq!(choices[0].profile_id, "b");
    assert_eq!(choices[0].reason, Some(Reason::KeyQuota));
    assert_eq!(choices[1].mode, SelectionMode::Admin);
    assert_eq!(
        choices[1].key_fit,
        Some(KeyFit {
            status: Status::Fits,
            roles: 2,
            requests: 2
        })
    );
    assert!(choices[1].suggested_model.is_none());
}

#[test]
fn a_reassigned_worker_reserves_this_turns_requests_on_its_original_key() {
    let mut ps = priced();
    for p in &mut ps {
        p.signals.reference_usd = Some(1.0);
        p.signals.allowance.as_mut().unwrap().remaining_usd = Some(4.0);
    }
    for (kind, requests) in [("research", 1), ("coding", 5)] {
        ps[0].signals.history.insert(
            kind.into(),
            aris_core::model_evidence::Evidence {
                median_requests: Some(requests),
                ..Default::default()
            },
        );
    }
    let previous = [serde_json::from_value(json!({
        "id":"prior", "name":"助手", "role":"通用助手",
        "prompt":"调研竞品", "profile_id":"a"
    }))
    .unwrap()];
    let choose = |instruction: &str, profile: &str, fixed: Option<&str>| {
        let mut writer = role("writer", profile);
        writer.depends_on.push("prior".into());
        let assignments = [
            AdminAssignment {
                agent_id: "prior".into(),
                instruction: instruction.into(),
            },
            AdminAssignment {
                agent_id: "writer".into(),
                instruction: writer.prompt.clone(),
            },
        ];
        let roles = [writer];
        Batch::new(&roles, &previous, &assignments, &ps, None)
            .allocate(&roles, &ps, fixed)
            .unwrap()
            .pop()
            .unwrap()
    };
    let initial = choose("调研竞品", AUTO, None);
    assert_eq!(initial.profile_id, "a");
    assert_eq!(
        initial.key_fit,
        Some(KeyFit {
            status: Status::Fits,
            roles: 2,
            requests: 2
        })
    );
    // At $1/request, 5 coding requests plus 1 writing request exceed $4.
    let coding = "编写代码修复网关";
    let rerouted = choose(coding, AUTO, None);
    assert_eq!(rerouted.profile_id, "b");
    assert_eq!(rerouted.reason, Some(Reason::KeyQuota));
    assert_eq!(rerouted.key_fit.unwrap().requests, 1);
    let pinned = choose(coding, "a", Some("a"));
    assert_eq!(pinned.profile_id, "a");
    assert_eq!(pinned.mode, SelectionMode::Fixed);
    assert_eq!(
        pinned.key_fit,
        Some(KeyFit {
            status: Status::Shortfall,
            roles: 2,
            requests: 6
        })
    );
    assert_eq!(previous[0].prompt, "调研竞品");
    assert_eq!(previous[0].profile_id, "a");
}

#[test]
fn current_assignment_reserves_the_only_reliable_route_before_flexible_roles() {
    let mut ps = priced();
    for (i, p) in ps.iter_mut().enumerate() {
        p.signals.allowance.as_mut().unwrap().remaining_usd = Some(0.1);
        p.signals.history.insert(
            "coding".into(),
            aris_core::model_evidence::Evidence {
                turns: 6,
                completed: [6, 1][i],
                verified: [6, 0][i],
                median_requests: Some(1),
                ..Default::default()
            },
        );
    }
    let roles = [role("writer", AUTO), role("helper", AUTO)];
    let instructions = [
        AdminAssignment {
            agent_id: "writer".into(),
            instruction: roles[0].prompt.clone(),
        },
        AdminAssignment {
            agent_id: "helper".into(),
            instruction: "修复网关代码".into(),
        },
    ];
    let choices = Batch::new(&roles, &[], &instructions, &ps, None)
        .allocate(&roles, &ps, None)
        .unwrap();
    assert_eq!(choices[0].profile_id, "b");
    assert_eq!(choices[0].reason, Some(Reason::KeyQuota));
    assert_eq!(choices[1].profile_id, "a");
    assert_eq!(choices[1].reason, Some(Reason::Outcome));
    assert_eq!(choices[1].history.as_ref().unwrap().completed, 6);
    assert!(choices
        .iter()
        .all(|c| c.key_fit.as_ref().unwrap().roles == 1));
}

#[test]
fn flexible_role_leaves_room_for_a_later_vision_role_without_reordering_the_team() {
    let mut ps = priced();
    ps[0].signals.vision = true;
    ps[0].signals.allowance.as_mut().unwrap().remaining_usd = Some(0.1);
    let mut roles = [role("flexible", AUTO), role("vision", AUTO)];
    roles[1].requires_vision = true;
    roles[1].depends_on = vec!["flexible".into()];
    let choices = allocate(&ps, &roles);
    assert_eq!(choices[0].profile_id, "b");
    assert_eq!(choices[0].reason, Some(Reason::KeyQuota));
    assert_eq!(choices[1].profile_id, "a");
    assert_eq!(choices[1].reason, Some(Reason::Vision));
}

#[test]
fn median_requests_can_favor_a_higher_unit_price_on_the_same_key() {
    let mut ps = priced();
    ps[1].signals.allowance = ps[0].signals.allowance;
    for (idx, p) in ps.iter_mut().enumerate() {
        measure(p, 5, 5, 5, [50, 250][idx]);
        p.signals
            .history
            .get_mut("writing")
            .unwrap()
            .median_requests = Some([5, 2][idx]);
        p.signals.reference_usd = Some([0.05, 0.08][idx]);
    }
    let choice = auto(&ps);
    assert_eq!(choice.profile_id, "b");
    assert_eq!(choice.reason, Some(Reason::KeyQuota));
    assert_eq!(
        choice.key_fit,
        Some(KeyFit {
            status: Status::Fits,
            roles: 1,
            requests: 2
        })
    );
    let fixed = [assign("a")];
    let exact = Batch::new(&fixed, &[], &[], &ps, None)
        .allocate(&fixed, &ps, Some("a"))
        .unwrap();
    assert_eq!(exact[0].mode, SelectionMode::Fixed);
    assert_eq!(exact[0].profile_id, "a");
    assert_eq!(
        exact[0].key_fit,
        Some(KeyFit {
            status: Status::Shortfall,
            roles: 1,
            requests: 5
        })
    );
    assert!(withdraw_history(&mut ps));
    let after = auto(&ps);
    assert_eq!(after.profile_id, "a");
    assert_eq!(after.reason, Some(Reason::Price));
    assert_eq!(after.key_fit.unwrap().requests, 1);
}

#[test]
fn estimates_never_escape_health_reliability_and_the_configured_budget() {
    let mut ps = priced();
    ps[0].signals.allowance.as_mut().unwrap().remaining_usd = Some(0.01);
    ps[1].signals.availability = Some(KeiHealthState::Cooldown);
    assert_eq!(auto(&ps).reason, Some(Reason::Health));
    ps[1].signals.availability = None;
    measure(&mut ps[0], 6, 6, 6, 120);
    measure(&mut ps[1], 6, 1, 0, 30);
    assert_eq!(auto(&ps).reason, Some(Reason::Outcome));
    withdraw_history(&mut ps);
    ps[1].signals.reference_usd = Some(0.2);
    let mut batch = Batch::new(&[assign(AUTO)], &[], &[], &ps, None);
    let budget = aris_core::harness::budget::BudgetFit {
        assignments: 1,
        requests: None,
        tokens: None,
        usd: Some(0.15),
    };
    let p = super::super::select(
        (&assign(AUTO), "writing"),
        &ps,
        None,
        Some(budget),
        &Default::default(),
        &Default::default(),
        &[],
    )
    .unwrap();
    assert_eq!(p.reason, Some(Reason::Budget));
    assert_eq!(p.profile_id, "a");
    assert_eq!(
        batch.choose(&assign(AUTO), &ps, None).unwrap().profile_id,
        "b"
    );
}

#[test]
fn unknown_and_tight_are_not_unlimited_and_never_prohibit_work() {
    let mut ps = priced();
    for p in &mut ps {
        p.signals.allowance.as_mut().unwrap().remaining_usd = Some(0.001);
    }
    let tight = auto(&ps);
    assert_eq!(tight.reason, Some(Reason::Default));
    assert_eq!(tight.key_fit.unwrap().status, Status::Shortfall);
    ps[1].signals.allowance = None;
    assert_eq!(auto(&ps).profile_id, "a");
    ps[1].signals.allowance = Some(Allowance {
        bucket: 1,
        remaining_usd: None,
    });
    assert_eq!(auto(&ps).key_fit.unwrap().status, Status::Unlimited);
    ps[0].signals.reference_usd = None;
    assert_eq!(auto(&ps).key_fit.unwrap().status, Status::UnknownCost);
    for p in &mut ps {
        p.signals.allowance = None;
    }
    let disabled = auto(&ps);
    assert_eq!(disabled.reason, Some(Reason::Default));
    assert!(!serde_json::to_string(&disabled)
        .unwrap()
        .contains("key_fit"));
}

#[test]
fn missing_price_in_any_stage_marks_the_whole_key_unknown_and_free_is_a_real_price() {
    let mut ps = priced();
    ps[1].signals.allowance = ps[0].signals.allowance;
    ps[1].signals.reference_usd = None;
    let roles = [role("manual", "a"), role("other", "b")];
    for c in allocate(&ps, &roles) {
        assert_eq!(
            c.key_fit,
            Some(KeyFit {
                status: Status::UnknownCost,
                roles: 2,
                requests: 2
            })
        );
    }
    ps[1].signals.reference_usd = Some(0.);
    for c in allocate(&ps, &roles) {
        assert_eq!(c.key_fit.unwrap().status, Status::Fits);
    }
}
