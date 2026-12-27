use super::*;
use crate::harness::tests::{agent, team};
use crate::tunnel::{begin_side_turn, mark_started};
use chrono::Utc;
use serde_json::json;

fn subject(status: &str, kinds: &[&str]) -> Team {
    let mut t = team(vec![
        agent("sender", &[], &[]),
        agent("helper", &["sender"], &[]),
    ]);
    t.agents[0].status = "running".into();
    t.agents[1].status = status.into();
    for a in &mut t.agents {
        a.session_id = format!("session-{}", a.id);
    }
    let roles = t
        .agents
        .iter()
        .map(|a| {
            json!({
                "agent_id":a.id,"session_id":a.session_id,"name":a.name,"profile_id":a.profile_id,
                "selected":true,"previous_status":"current","turns":[format!("turn-{}",a.id)]
            })
        })
        .collect::<Vec<_>>();
    t.followups.push(serde_json::from_value(json!({
        "id":"dispatch","admin_session":"admin","admin_turn":"admin-turn","at":"now","roles":roles
    })).unwrap());
    let messages = kinds
        .iter()
        .enumerate()
        .map(|(i, kind)| {
            json!({
                "id":format!("m{i}"),"seq":i+1,"from":"sender","to":"helper","kind":kind,
                "expects_reply":true,"text":"private work request","session_id":"session-sender",
                "task_id":"task","run_id":"run","turn_id":"turn-sender","at":Utc::now().to_rfc3339()
            })
        })
        .collect::<Vec<_>>();
    t.tunnels.push(
        serde_json::from_value(json!({
            "id":"channel","participants":["sender","helper"],"status":"open",
            "topic":"private topic","messages":messages,"created_at":"now","updated_at":"now"
        }))
        .unwrap(),
    );
    t
}

#[test]
fn ordinary_admission_can_also_handle_an_invitation_without_changing_its_cause() {
    let mut t = subject("pending", &["cowork_invite"]);
    let mut pending = Scheduled::new(true);
    pending.schedule(&mut t);
    mark_started(&mut t, "helper", Utc::now(), false);
    assert_eq!(
        t.tunnels[0].messages[0].started_as.as_deref(),
        Some("assignment")
    );
    let start = pending.take("helper", false);
    assert_eq!(
        start.action(&t, &t.agents[1], &[], None),
        Action::plain("work")
    );
    assert_eq!(
        start.action(&t, &t.agents[1], &[], Some(true)),
        Action::plain("resume")
    );
    assert_eq!(
        start.action(&t, &t.agents[1], &[], Some(false)),
        Action::plain("unknown")
    );
    let review = pending.take("helper", true);
    assert_eq!(
        review.action(&t, &t.agents[1], &[], None),
        Action::plain("final_review")
    );
}

#[test]
fn exact_wake_survives_queued_waves_and_is_consumed_once() {
    for (requests, kind) in [
        (vec!["cowork_invite"], "cowork"),
        (vec!["question"], "consult"),
        (vec!["cowork_invite", "question"], "peer"),
    ] {
        let mut t = subject("completed", &requests);
        let mut pending = Scheduled::new(true);
        pending.schedule(&mut t);
        assert_eq!(t.agents[1].status, "pending");
        pending.schedule(&mut t);
        let launch = pending.take("helper", false);
        let action = launch.action(&t, &t.agents[1], &[], None);
        assert_eq!(action.kind, kind);
        assert_eq!(action.links.len(), requests.len());
        assert_eq!(
            action.links[0],
            Link {
                tunnel_id: "channel".into(),
                message_id: "m0".into()
            }
        );
        assert!(!serde_json::to_string(&action).unwrap().contains("private"));
        assert_eq!(
            pending
                .take("helper", false)
                .action(&t, &t.agents[1], &[], None),
            Action::plain("work")
        );
        t.tunnels[0].messages[0].turn_id = "previous-dispatch".into();
        assert_eq!(
            launch.action(&t, &t.agents[1], &[], None),
            Action::plain("unknown")
        );
    }
}

#[test]
fn side_turn_excludes_duplicate_requests_and_a_second_wake_does_not_claim_the_same_invite() {
    let mut t = subject("pending", &["cowork_invite", "question"]);
    let mut pending = Scheduled::new(true);
    pending.schedule(&mut t);
    let ids = begin_side_turn(&mut t, "helper");
    assert_eq!(ids, ["m0", "m1"]);
    let start = pending.take("helper", false);
    let mut both_paths = start;
    both_paths.messages = ids.clone();
    let action = both_paths.action(&t, &t.agents[1], &ids, None);
    assert_eq!(action.kind, "peer");
    assert_eq!(action.links.len(), 2);
    t.followups[0].roles[1]
        .actions
        .insert("turn-helper".into(), action);
    let next = pending.take("helper", false);
    assert_eq!(
        next.action(&t, &t.agents[1], &ids, None),
        Action::plain("peer")
    );
    t.tunnels.push(t.tunnels[0].clone());
    assert_eq!(
        next.action(&t, &t.agents[1], &ids, None),
        Action::plain("unknown")
    );
}

#[test]
fn user_reassignment_supersedes_a_waiting_peer_cause() {
    let mut t = subject("completed", &["question"]);
    let mut pending = Scheduled::new(true);
    pending.schedule(&mut t);
    pending.supersede(&HashSet::from(["helper".into()]));
    assert_eq!(
        pending
            .take("helper", false)
            .action(&t, &t.agents[1], &[], None),
        Action::plain("work")
    );
}
