use super::*;
use crate::{harness::TeamStore, tests::RuntimeFixture};

fn published(rt: &Runtime) -> Team {
    let session = rt.sessions.create().read().id.clone();
    serde_json::from_value(json!({
        "id":Uuid::new_v4().to_string(),"name":"Design","goal":"private original goal",
        "created_at":Utc::now(),"status":"completed","files":[],"checkpoints":[],"handoffs":[],
        "agents":[{"id":"writer","name":"Writer","profile_id":"model","status":"completed",
            "session_id":session,"subagent_id":"worker","task_id":"original","run_id":"publication",
            "output":"private original delivery","prompt":"private previous assignment"}],
        "events":[{"at":Utc::now(),"kind":"finished","message":"previous delivery"}]
    }))
    .unwrap()
}

fn attempt(rt: &Runtime, team: &mut Team, id: &str, outcome: &str, terminal: &str) {
    let session = team.agents[0].session_id.clone();
    let previous = team.messages.last().map(|m| m.id.clone());
    let prior = json!({"team_id":team.id,"session_id":session,"subagent_id":"worker",
        "task_id":"original","run_id":"publication","message_count":team.messages.len()});
    let mark = |t: &mut Team, kind: &str, body: Value| {
        TeamStore::event(t, Some("writer"), kind, &body.to_string())
    };
    mark(team, "proposal_retention_started", prior);
    let at = Utc::now().to_rfc3339();
    team.messages.push(
        serde_json::from_value(json!({"id":id,"at":at,"source":"user",
        "agent_id":"writer","cascade":false,"text":"handle review"}))
        .unwrap(),
    );
    if let Some(parent) = &previous {
        mark(
            team,
            "proposal_followup_retry",
            json!({"message_id":id,"retry_of":parent}),
        );
    }
    TeamStore::event(team, Some("writer"), "proposal_followup", id);
    TeamStore::event(team, None, "started", "side task");
    let mut receipt = json!({"team_id":team.id,"session_id":session,"subagent_id":"worker",
        "message_id":id,"status":outcome,"retained_task_id":"original","retained_run_id":"publication",
        "error":"private failure detail","turn_id":null,"task_id":null,"run_id":null});
    if outcome != "interrupted" {
        let task = format!("task-{id}");
        let run = format!("run-{id}");
        let turn = format!("turn-{id}");
        TeamStore::event(team, Some("writer"), "consultation_started", &task);
        let identity = json!({"message_id":id,"session_id":session,"task_id":task,"run_id":run,"turn_id":turn});
        mark(team, "proposal_followup_turn", identity);
        let brief = json!({"type":"aris.brief","agent_id":"writer","retry_of":previous,
            "instructions":[{"id":id,"at":at,"source":"user","to":"writer","text":"handle review"}]});
        let chat = rt.sessions.get(&session).unwrap();
        for event in [
            json!({"type":"turn_start","at":at,"id":turn}),
            json!({"type":"user_message","at":at,"id":"user","text":brief.to_string()}),
            json!({"type":"assistant_message","at":at,"id":"intro","text":"private preliminary prose"}),
            json!({"type":"tool_result","at":at,"id":"r","name":"agent_tunnel","call_id":id,"ok":true,"content":"private notice"}),
            json!({"type":"turn_end","at":at,"id":turn}),
        ] {
            chat.write().append(serde_json::from_value(event).unwrap());
        }
        receipt["task_id"] = json!(task);
        receipt["run_id"] = json!(run);
        receipt["task_state"] = json!(outcome);
        receipt["run_state"] = json!(outcome);
        if outcome == "completed" {
            receipt["turn_id"] = json!(turn);
            mark(team, "consultation_preserved", receipt.clone());
        }
    }
    TeamStore::event(team, None, terminal, "terminal");
    mark(team, RETAINED, receipt);
    TeamStore::event(team, None, "checkpoint", "After run");
}

#[test]
fn consultation_reviews_follow_attempts_without_replaying_the_publication() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let mut team = published(rt);
    let mut jobs = std::collections::HashSet::new();
    for (id, outcome, terminal) in [
        ("one", "failed", "finished"),
        ("two", "cancelled", "cancelled"),
        ("three", "interrupted", "interrupted"),
        ("four", "failed", "error"),
        ("five", "completed", "finished"),
    ] {
        let previous = team.messages.last().map(|m| m.id.clone());
        attempt(rt, &mut team, id, outcome, terminal);
        let uid = enqueue_team(rt, &team).unwrap();
        assert!(!uid.is_empty() && jobs.insert(uid.clone()));
        assert_eq!(enqueue_team(rt, &team).unwrap(), uid);
        let dir = root(rt).join(uid);
        let subject: Subject = read(&dir.join("subject.json")).unwrap();
        let evidence: Evidence = read(&dir.join("input.json")).unwrap();
        assert_eq!(subject.outcome, outcome);
        assert_eq!(subject.session_id, team.agents[0].session_id);
        assert!(native_summary(&subject, &evidence).contains("原作者"));
        assert!(evidence.team.is_none() && evidence.audit.is_none());
        assert!(!serde_json::to_string(&evidence)
            .unwrap()
            .contains("private"));
        let facts = json!(evidence.facts);
        assert_eq!(facts["proposal_followup"]["message_id"], id);
        assert_eq!(facts["proposal_followup"]["retry_of"], json!(previous));
        assert_eq!(facts["delivery"]["scope"], "retained_prior");
        assert_eq!(facts["workflow"]["outcome"], outcome);
        let lane = &facts["lane/writer"];
        assert_eq!(lane["state"], outcome);
        assert_eq!(lane["completed_in_run"], outcome == "completed");
        if outcome == "interrupted" {
            assert_eq!(lane["trace"]["available"], false);
        } else {
            assert_eq!(lane["trace"]["tool_results"].as_array().unwrap().len(), 1);
            assert_eq!(lane["trace"]["tool_results"][0]["call"], id);
        }
    }
    TeamStore::event(&mut team, None, "started", "next run");
    TeamStore::event(&mut team, None, "finished", "normal terminal");
    let uid = enqueue_team(rt, &team).unwrap();
    let evidence: Evidence = read(&root(rt).join(uid).join("input.json")).unwrap();
    assert!(evidence.team.is_some());
    assert!(!evidence.facts.contains_key("proposal_followup"));
    assert_eq!(evidence.facts["timeline"][0]["kind"], "started");
    assert_eq!(job_dirs(rt).unwrap().len(), 6);
}

#[test]
fn missing_or_crossed_receipts_cannot_borrow_a_completed_delivery() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let mut team = published(rt);
    attempt(rt, &mut team, "first", "cancelled", "cancelled");
    attempt(rt, &mut team, "next", "failed", "finished");
    team.events.pop();
    let close = team.events.pop().unwrap();
    assert!(enqueue_team(rt, &team).unwrap().is_empty());
    for key in [
        "session_id",
        "message_id",
        "team_id",
        "subagent_id",
        "retained_task_id",
        "retained_run_id",
        "run_id",
    ] {
        let mut wrong = close.clone();
        let mut data: Value = serde_json::from_str(&wrong.message).unwrap();
        data[key] = json!("other");
        wrong.message = data.to_string();
        team.events.push(wrong);
        assert!(enqueue_team(rt, &team).unwrap().is_empty());
        team.events.pop();
    }
    assert!(job_dirs(rt).unwrap().is_empty());
}
