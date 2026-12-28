use super::*;

fn opinion(id: &str, verdict: &str) -> BranchOpinion {
    BranchOpinion {
        reviewer_id: id.into(),
        verdict: verdict.into(),
        tunnel_id: "thread".into(),
        message_id: format!("op-{id}"),
        forwarded: false,
    }
}

#[test]
fn approval_never_wakes_a_writer_and_prior_forwarding_takes_precedence() {
    assert_eq!(classify(false, &[]), None);
    assert_eq!(classify(true, &[]), Some(Kind::Review));
    let mut reviews = vec![opinion("r1", "approve")];
    assert_eq!(classify(true, &reviews), None);
    reviews.push(opinion("r2", "question"));
    assert_eq!(classify(true, &reviews), Some(Kind::Dispute));
    assert_eq!(classify(true, &reviews[1..]), Some(Kind::Clarify));
    reviews[1].verdict = "revise".into();
    assert_eq!(classify(false, &reviews[1..]), Some(Kind::Revise));
    assert_eq!(classify(true, &reviews), Some(Kind::Dispute));
    reviews[1].forwarded = true;
    assert_eq!(classify(true, &reviews), None);
}

fn plan() -> Schedule {
    let steps = ["a", "b", "a", ""]
        .into_iter()
        .enumerate()
        .map(|(i, id)| Step {
            work: Work {
                id: format!("note-{i}"),
                kind: Kind::Draft,
                official_updated_at: "now".into(),
                proposal_id: None,
                version: None,
                updated_at: None,
                author_id: None,
                opinions: vec![],
            },
            seat: (!id.is_empty()).then(|| BranchSeat {
                agent_id: id.into(),
                profile_id: "gpt".into(),
                active_key: 0,
                active_model: 0,
            }),
        })
        .collect();
    Schedule {
        steps,
        evidence: "snapshot".into(),
        branch: "发布".into(),
        guard: "fingerprint".into(),
    }
}
fn choice(steps: Vec<usize>) -> Selection {
    Selection {
        steps,
        workspace: "w".into(),
        guard: "fingerprint".into(),
    }
}
fn assignment(id: &str) -> AdminAssignment {
    AdminAssignment {
        agent_id: id.into(),
        instruction: "请核实".into(),
    }
}

#[test]
fn reject_unknown_unavailable_duplicate_or_reordered_steps_and_roster_drift() {
    for steps in [vec![], vec![2, 0], vec![1, 1], vec![3], vec![4]] {
        assert!(select(plan(), &choice(steps)).is_err());
    }
    let mut other = choice(vec![0]);
    other.guard = "older".into();
    assert!(select(plan(), &other).is_err());
    let one = select(plan(), &choice(vec![0, 2])).unwrap();
    assert!(one.bind("team", &mut [assignment("b")]).is_err());
    assert!(one
        .bind("team", &mut [assignment("a"), assignment("b")])
        .is_err());
    assert!(one
        .bind("team", &mut [assignment("a"), assignment("a")])
        .is_err());
    let mut rows = [assignment("a")];
    one.bind("team", &mut rows).unwrap();
    let text = &rows[0].instruction;
    assert!(text.contains("note-0") && text.contains("note-2") && !text.contains("note-1"));
    assert!(!text.contains("active_key"));
}

#[test]
fn only_admin_receipts_from_completed_roles_cover_the_exact_work() {
    let all = select(plan(), &choice(vec![0, 1, 2])).unwrap();
    let mut rows = [assignment("a"), assignment("b")];
    all.bind("team", &mut rows).unwrap();
    assert!(!rows[1].instruction.contains("note-0"));
    let mut team: Team = serde_json::from_value(json!({
        "id":"team","name":"test","goal":"", "status":"completed","created_at":"now",
        "agents":[{"name":"甲","id":"a","session_id":"aa","profile_id":"gpt","status":"completed"}],
        "files":[],"handoffs":[],"checkpoints":[],"events":[
            {"agent_id":"a","kind":"branch_schedule","message":"m","at":"now"},
            {"agent_id":"a","kind":"branch_schedule_completed","message":"m","at":"later"}],
        "messages":[{"id":"m","source":"admin","agent_id":"a","at":"now","cascade":false,"text":rows[0].instruction}]
    })).unwrap();
    let mut changed = json!(&all.by_role["a"][0]);
    let done = handled(&team, "发布");
    assert_eq!(done.len(), 2);
    assert!(done.contains(&changed.to_string()));
    changed["official_updated_at"] = json!("later");
    assert!(!done.contains(&changed.to_string()));
    assert!(handled(&team, "other").is_empty());
    team.agents[0].status = "failed".into();
    assert_eq!(handled(&team, "发布"), done);
    team.agents[0].status = "completed".into();
    team.events.swap(0, 1);
    assert!(handled(&team, "发布").is_empty());
    team.events.swap(0, 1);
    team.events[1].agent_id = Some("other".into());
    assert!(handled(&team, "发布").is_empty());
    team.events[1].agent_id = Some("a".into());
    team.messages[0].source = Some("user".into());
    assert!(handled(&team, "发布").is_empty());
}
