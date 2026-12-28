use super::*;

const PROFILE: &str = "alternate";
pub(super) const MODEL: &str = "local-vision-replacement";

pub(super) fn require_vision(rt: &Runtime, author: &mut TeamAgent) {
    let mut config = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    let native = config
        .profiles
        .iter_mut()
        .find(|p| p.id == author.profile_id)
        .unwrap();
    native.vision = true;
    crate::save_kei_config(&rt.outer_home, &config).unwrap();
    author.requires_vision = true;
}

// Remove the original route after cancellation. All new profiles inherit
// the loopback URL and protocol, even the one with a missing credential.
pub(super) fn replace_missing_profile(rt: &Arc<Runtime>, retry: &mut ProposalFollowup) -> Vec<u8> {
    let mut config = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    let mut replacement = config.profile(&retry.profile_id).unwrap();
    replacement.id = PROFILE.into();
    replacement.model = MODEL.into();
    replacement.instructions = "OTHER_PRIVATE_ROLE".into();
    replacement.name = "Other research role".into();
    let team = rt.teams.read(&retry.team_id).unwrap();
    let mut choice = retry.clone();
    choice.route_profile_id = Some(PROFILE.into());
    let native = config
        .profiles
        .iter_mut()
        .find(|p| p.id == retry.profile_id)
        .unwrap();
    native.instructions = "ORIGINAL_PRIVATE_ROLE".into();
    native.name = "Original analyst".into();
    config.profiles.push(replacement.clone());
    let selected = Route::prepare(rt, &team, &choice, &config).unwrap();
    assert_eq!(selected.profile.name, "Original analyst");
    assert_eq!(selected.profile.instructions, "ORIGINAL_PRIVATE_ROLE");
    assert_eq!(selected.profile.id, PROFILE);
    assert_eq!(selected.config.model, MODEL);
    let mut text = replacement.clone();
    text.id = "text-only".into();
    text.model = "local-text-only".into();
    text.vision = false;
    let mut missing_key = replacement.clone();
    missing_key.id = "missing-key".into();
    missing_key.api_key_env = Some("ARIS_TEST_FOLLOWUP_UNSET_KEY".into());
    config.profiles = vec![replacement, text, missing_key];
    let orphan = Route::prepare(rt, &team, &choice, &config).unwrap();
    assert!(orphan.profile.instructions.is_empty() && orphan.profile.name.is_empty());
    crate::save_kei_config(&rt.outer_home, &config).unwrap();
    let bytes = std::fs::read(rt.outer_home.join("kei.json")).unwrap();
    let before = rt.teams.read(&retry.team_id).unwrap();
    assert!(before.agents[0].requires_vision);
    for choice in [
        None,
        Some("unknown"),
        Some("missing-key"),
        Some("text-only"),
    ] {
        let mut invalid = retry.clone();
        invalid.route_profile_id = choice.map(str::to_owned);
        assert!(
            rt.teams.answer_proposal(rt.clone(), &invalid).is_err(),
            "invalid route accepted: {choice:?}"
        );
        assert_eq!(json!(rt.teams.read(&retry.team_id).unwrap()), json!(before));
    }
    retry.route_profile_id = Some(PROFILE.into());
    // An explicit route must still match the original author's binding.
    let mut stale = retry.clone();
    stale.profile_id = PROFILE.into();
    assert!(rt.teams.answer_proposal(rt.clone(), &stale).is_err());
    assert_eq!(json!(rt.teams.read(&retry.team_id).unwrap()), json!(before));
    bytes
}

pub(super) fn assert_receipts(
    rt: &Runtime,
    after: &Team,
    attempts: &[TeamMessage],
    retry: &ProposalFollowup,
    bytes: &[u8],
) {
    let routes: Vec<_> = after
        .events
        .iter()
        .filter(|e| e.kind == "proposal_followup_route")
        .collect();
    assert_eq!(routes.len(), attempts.len());
    for (i, (event, attempt)) in routes.iter().zip(attempts).enumerate() {
        let (profile, model) = if i + 1 == attempts.len() {
            (PROFILE, MODEL)
        } else {
            (retry.profile_id.as_str(), "local-subagent-fixture")
        };
        assert_eq!(event.agent_id.as_ref(), Some(&retry.agent_id));
        let receipt: Value = serde_json::from_str(&event.message).unwrap();
        assert_eq!(receipt["message_id"], attempt.id);
        assert_eq!(receipt["session_id"], retry.session_id);
        assert_eq!(receipt["original_profile_id"], retry.profile_id);
        assert_eq!(receipt["profile_id"], profile);
        assert_eq!(receipt["model"], model);
    }
    assert!(after.agents[0].requires_vision);
    assert_eq!(rt.llm.config().model, "local-subagent-fixture");
    assert!(std::fs::read(rt.outer_home.join("kei.json")).unwrap() == bytes);
}
