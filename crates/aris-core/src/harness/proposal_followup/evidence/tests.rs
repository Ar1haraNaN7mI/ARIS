use super::*;
use crate::project_memory::branch_tasks::SubmissionVersion;
use serde_json::from_value;

const FIRST: &str = "2026-12-01T00:00:01.000000001Z";
const SECOND: &str = "2026-12-01T00:00:01.000000002Z";

fn fixture() -> (Team, Submission) {
    let agents = ["writer", "reader", "peer"].map(|id| {
        json!({
            "id":id, "name":"同名", "session_id":format!("session-{id}"),
            "subagent_id":format!("native-{id}"), "profile_id":"model"
        })
    });
    let team = from_value(json!({
        "id":"team","name":"draft","goal":"","status":"completed","agents":agents,
        "files":[],"handoffs":[],"checkpoints":[],"events":[],"created_at":FIRST
    }))
    .unwrap();
    let draft = Submission {
        id: "draft".into(),
        name: "branch".into(),
        base_version: 1,
        versions: vec![SubmissionVersion {
            version: 1,
            updated_at: "2026-12-01T00:00:00.000000001Z".parse().unwrap(),
            actor: from_value(json!({
                "kind":"agent","via":"team","team_id":"team",
                "agent_id":"writer","session_id":"session-writer"
            }))
            .unwrap(),
        }],
        merged_version: None,
        branch_batch: None,
    };
    (team, draft)
}

fn review(team: &mut Team, reviewer: &str, turn: &str, verdict: &str, at: &str) {
    let tunnel = format!("t{}", team.tunnels.len());
    let session = format!("session-{reviewer}");
    let stamp = "2026-12-01T00:00:00.000000001Z";
    let mut row = json!({
        "id":"note","proposal_id":"draft","version":1,"updated_at":stamp,
        "author_id":"writer","author_session_id":"session-writer",
        "session_id":session,"turn_id":turn
    });
    for kind in ["proposal_read", "proposal_review"] {
        if kind == "proposal_review" {
            row["tunnel_id"] = json!(tunnel);
            row["message_id"] = json!("m");
            row["verdict"] = json!(verdict);
        }
        team.events.push(
            from_value(json!({
                "kind":kind, "at":at, "agent_id":reviewer, "message":row.to_string()
            }))
            .unwrap(),
        );
    }
    team.tunnels.push(
        from_value(json!({
            "id":tunnel,"participants":[reviewer,"writer"],"topic":"方案审阅",
            "status":"closed","created_at":at,"updated_at":at,
            "messages":[{
                "id":"m","seq":1,"from":reviewer,"to":"writer","text":"意见正文",
                "kind":"notice","expects_reply":false,"at":at,"session_id":session,
                "task_id":"task","run_id":"run","turn_id":turn,
                "data":{"type":"aris.proposal_review","id":"note","proposal_id":"draft",
                        "version":1,"updated_at":stamp,"verdict":verdict}
            }]
        }))
        .unwrap(),
    );
}

#[test]
fn only_complete_ordered_receipts_for_the_head_count() {
    let (mut team, mut draft) = fixture();
    review(&mut team, "reader", "a", "revise", FIRST);
    review(&mut team, "peer", "b", "approve", SECOND);
    for case in 0..6 {
        let mut forged = team.clone();
        let notice = &mut forged.tunnels[0].messages[0];
        match case {
            0 => forged.events.swap(0, 1),
            1 => forged.events[0].agent_id = Some("peer".into()),
            2 => notice.turn_id.push('x'),
            3 => notice.resume_on_reply = true,
            4 => notice.data.as_mut().unwrap()["updated_at"] = json!(FIRST),
            _ => forged.events[1].message.clear(),
        }
        let rows = branch_opinions(&forged, "note", &draft).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].reviewer_id, "peer");
    }
    assert_eq!(branch_opinions(&team, "other", &draft), Some(vec![]));
    let author = draft.versions[0].actor.clone();
    draft.versions.insert(
        0,
        SubmissionVersion {
            version: 2,
            updated_at: SECOND.parse().unwrap(),
            actor: author,
        },
    );
    assert_eq!(branch_opinions(&team, "note", &draft), Some(vec![]));
    draft.versions[0].actor.kind = "user".into();
    assert_eq!(branch_opinions(&team, "note", &draft), None);
}

#[test]
fn keep_each_reviewers_latest_decision_without_exporting_text() {
    let (mut team, draft) = fixture();
    review(&mut team, "reader", "a", "revise", FIRST);
    review(&mut team, "reader", "b", "approve", SECOND);
    review(&mut team, "peer", "c", "question", FIRST);
    let rows = branch_opinions(&team, "note", &draft).unwrap();
    assert_eq!(
        json!(rows),
        json!([
            {"reviewer_id":"peer","verdict":"question","tunnel_id":"t2","message_id":"m","forwarded":false},
            {"reviewer_id":"reader","verdict":"approve","tunnel_id":"t1","message_id":"m","forwarded":false}
        ])
    );
}

#[test]
fn uncertain_worker_or_competing_receipts_cannot_trigger_a_dispatch() {
    let (mut team, draft) = fixture();
    review(&mut team, "reader", "a", "revise", FIRST);
    for case in 0..5 {
        let mut ambiguous = team.clone();
        match case {
            0 => ambiguous.agents[2].session_id = "session-writer".into(),
            1 => ambiguous.agents[1].subagent_id = Some("native-writer".into()),
            2 => ambiguous.tunnels.push(team.tunnels[0].clone()),
            3 => review(&mut ambiguous, "reader", "b", "approve", FIRST),
            _ => review(&mut ambiguous, "reader", "a", "approve", SECOND),
        }
        assert_eq!(branch_opinions(&ambiguous, "note", &draft), None);
    }
}

#[test]
fn forwarding_is_scoped_to_the_exact_notice_even_without_a_terminal_receipt() {
    let (mut team, draft) = fixture();
    review(&mut team, "reader", "a", "revise", FIRST);
    review(&mut team, "peer", "b", "question", SECOND);
    let plan = Plan {
        kind: KIND.into(),
        team_id: "team".into(),
        author_id: "writer".into(),
        author_session_id: "session-writer".into(),
        id: "note".into(),
        proposal_id: "draft".into(),
        version: 1,
        updated_at: "2026-12-01T00:00:00.000000001Z".into(),
        official_updated_at: FIRST.into(),
        tunnel_id: "t0".into(),
        message_id: "m".into(),
        verdict: "revise".into(),
        review_at: FIRST.into(),
        reviewer_id: "reader".into(),
        reviewer_session_id: "session-reader".into(),
        reviewer_turn_id: "a".into(),
    };
    team.messages.push(
        from_value(json!({
            "id":"dispatch","at":SECOND,"agent_id":"writer","source":"user",
            "text":plan.message().unwrap(),"cascade":true
        }))
        .unwrap(),
    );
    assert!(!branch_opinions(&team, "note", &draft).unwrap()[0].forwarded);
    team.messages[0].cascade = false;
    let rows = branch_opinions(&team, "note", &draft).unwrap();
    assert!(rows[0].forwarded);
    assert!(!rows[1].forwarded);
}
