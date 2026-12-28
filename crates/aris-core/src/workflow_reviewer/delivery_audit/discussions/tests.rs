use super::*;

fn team(rows: &[(&str, &str, &str, Option<&str>)]) -> Team {
    let messages: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(index, &(id, from, kind, reply))| {
            let to = if from == "a" { "b" } else { "a" };
            json!({"id":id,"seq":index+1,"from":from,"to":to,"kind":kind,"reply_to":reply,
            "text":"private discussion","data":{"private":true},"at":"now","session_id":from,
            "expects_reply":matches!(kind,"proposal"|"question"|"cowork_invite"),
            "task_id":"task","run_id":"run","turn_id":"turn"})
        })
        .collect();
    serde_json::from_value(json!({
        "id":"team","name":"work","goal":"prepare report","created_at":"then","status":"completed",
        "files":[],"events":[],"handoffs":[],"checkpoints":[],
        "agents":[{"id":"a","name":"Author","profile_id":"one","session_id":"a"},
                  {"id":"b","name":"Reviewer","profile_id":"two","session_id":"b"}],
        "tunnels":[{"id":"peer","status":"open","participants":["a","b"],"topic":"private",
                    "created_at":"then","updated_at":"now","messages":messages}]
    }))
    .unwrap()
}

fn issues(team: &Team) -> Vec<Value> {
    inspect(team, |at| at == "now")
}

#[test]
fn request_scope_and_reply_identity_survive_a_mixed_transcript() {
    let mut t = team(&[
        ("old", "a", "question", None),
        ("q1", "a", "question", None),
        ("q2", "a", "question", None),
        ("reply", "b", "answer", Some("q1")),
        ("seen", "b", "notice", Some("q2")),
        ("ended", "a", "question", None),
        ("legacy", "a", "message", None),
        ("ack", "b", "message", Some("legacy")),
    ]);
    let messages = &mut t.tunnels[0].messages;
    messages[0].at = "then".into();
    messages[0].delivered_at = Some("now".into());
    messages[1].resume_on_reply = true;
    messages[2].resumed_at = Some("now".into());
    messages[2].delivered_at = Some("now".into());
    messages[5].followup_closed_reason = Some("ended".into());
    messages[6].expects_reply = true;
    assert_eq!(
        issues(&t),
        vec![json!({
            "tunnel_id":"peer","message_id":"q2","from":"a","to":"b",
            "kind":"question","sent_at":"now","state":"awaiting_reply"
        })]
    );
}

#[test]
fn decision_is_scoped_to_one_proposal_and_accepting_work_is_not_delivery() {
    let mut t = team(&[
        ("p", "b", "proposal", None),
        ("work", "a", "cowork_invite", None),
        ("started", "b", "cowork_accept", Some("work")),
        ("next", "b", "proposal", None),
    ]);
    t.tunnels[0].decision = Some(
        serde_json::from_value(json!({
            "proposal_id":"p","text":"accepted","accepted_by":["a","b"],"at":"now"
        }))
        .unwrap(),
    );
    let findings = issues(&t);
    assert_eq!(findings.len(), 2);
    assert_eq!(findings[0]["message_id"], "work");
    assert_eq!(findings[0]["state"], "awaiting_work");
    assert_eq!(findings[1]["message_id"], "next");
    for end in ["cowork_decline", "cowork_result"] {
        let resolved = team(&[
            ("work", "a", "cowork_invite", None),
            ("start", "b", "cowork_accept", Some("work")),
            ("end", "b", end, Some("work")),
        ]);
        assert!(issues(&resolved).is_empty());
    }
}

#[test]
fn coordinator_seal_preserves_unanswered_requests_but_manual_close_does_not() {
    let mut t = team(&[("q", "a", "question", None)]);
    crate::tunnel::close_all(&mut t, "closed", "Workflow completed");
    assert_eq!(inspect(&t, |_| true).len(), 1);
    t.events.push(
        serde_json::from_value(json!({
            "kind":"tunnel_closed","agent_id":"b","at":"now","message":"peer: private"
        }))
        .unwrap(),
    );
    assert!(inspect(&t, |_| true).is_empty());
    t.events.clear();
    t.tunnels[0].close_reason = Some("Resolved in the meeting".into());
    assert!(inspect(&t, |_| true).is_empty());
    t.tunnels[0].status = "cancelled".into();
    assert!(inspect(&t, |_| true).is_empty());
}

#[test]
fn ambiguous_addresses_are_skipped() {
    let base = team(&[("q", "a", "question", None)]);
    let mut t = base.clone();
    t.tunnels[0].messages[0].session_id = "someone-else".into();
    assert!(issues(&t).is_empty());
    let mut t = base.clone();
    t.agents.push(t.agents[0].clone());
    assert!(issues(&t).is_empty());
    let mut t = base;
    t.tunnels.push(t.tunnels[0].clone());
    assert!(issues(&t).is_empty());
}
