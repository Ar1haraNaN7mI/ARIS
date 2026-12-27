use super::*;
use crate::tests::RuntimeFixture;
use chrono::Duration;

#[tokio::test]
async fn project_experience_changes_the_first_real_request_and_ignoring_it_costs_no_extra_turn() {
    use crate::harness::native_tests::{
        file_tools, fixture_with_learning, request, settled, start_short_admin_dispatch, worker,
        worker_packet, worker_tool_reply,
    };
    let (f, mut rx, server) = fixture_with_learning(true).await;
    let rt = &f.runtime;
    file_tools(rt);
    std::fs::write(rt.workspace_root.join("one.txt"), "Twelve").unwrap();
    let mut example = row(true);
    example.role_category = model_evidence::category("analyst", "").into();
    example.requester_model = Some("local-subagent-fixture".into());
    example.model = example.requester_model.clone();
    for i in 1..=3 {
        let history = json!({"offers":1,"rows":[example]});
        let _ = learn(rt, &subject(&format!("private-{i}"), i), &history).unwrap();
    }
    let mut a = worker("source", &[]);
    a.delivery = Some(crate::synthesis::DeliveryKind::Supporting);
    let mut b = worker("author", &["source"]);
    b.delivery = Some(crate::synthesis::DeliveryKind::Final);
    let team = start_short_admin_dispatch(rt, vec![a, b]);
    let task = request(&mut rx).await;
    assert_eq!(worker_packet(&task)["agent_id"], "source");
    worker_tool_reply(task, "read", "read_file", json!({"path":"one.txt"}));
    let next = request(&mut rx).await;
    let offer = next.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| serde_json::from_str::<Value>(m["content"].as_str()?).ok())
        .find_map(|m| m.get("work_sharing").cloned())
        .expect("one operation is enough with history");
    assert_eq!(offer["early"], true);
    assert_eq!(offer["early_categories"]["author"], json!(["review"]));
    assert!(!offer.to_string().contains("private-"));
    next.reply.send("The total is 12.".into()).unwrap();
    let writer = request(&mut rx).await;
    assert_eq!(worker_packet(&writer)["agent_id"], "author");
    writer
        .reply
        .send("Verified the total of 12.".into())
        .unwrap();
    let done = settled(rt, &team.id).await;
    assert!(done.tunnels.is_empty());
    let review = request(&mut rx).await;
    assert!(review.body.to_string().contains("work_sharing"));
    review
        .reply
        .send(json!({"summary":"Reviewed","findings":[]}).to_string())
        .unwrap();
    crate::workflow_reviewer::wait_for_team(rt, &done)
        .await
        .unwrap();
    let result = crate::workflow_reviewer::get(rt, Some("team"), Some(&team.id)).unwrap();
    assert_eq!(
        result["review"]["evidence"]["work_sharing"],
        json!({"offers":1,"rows":[]})
    );
    assert_eq!(result["review"]["assist_advice"], json!([]));
    assert!(rx.try_recv().is_err());
    server.abort();
}

fn subject(team: &str, seconds_ago: i64) -> Subject {
    Subject {
        id: format!("job-{team}-{seconds_ago}"),
        subject_kind: "team".into(),
        subject_id: team.into(),
        session_id: "private-session".into(),
        completed_at: (Utc::now() - Duration::seconds(seconds_ago)).to_rfc3339(),
        outcome: "completed".into(),
    }
}

fn row(late: bool) -> Row {
    Row {
        from: "private sender".into(),
        to: "private helper".into(),
        idle_only: true,
        early: Some(false),
        status: "delivered".into(),
        verified: true,
        role_category: "research".into(),
        requester_model: Some("model-a".into()),
        model: Some("model-b".into()),
        category: Some("review".into()),
        start_ms: Some(30),
        result_ms: Some(530),
        requests: Some(3),
        overlap_ms: Some(if late { 150 } else { 500 }),
        tail_ms: Some(if late { 350 } else { 0 }),
        ..Default::default()
    }
}

fn record(rt: &Runtime, team: &str, ago: i64, late: bool) -> Value {
    learn(
        rt,
        &subject(team, ago),
        &json!({"offers":1, "rows":[row(late)]}),
    )
    .unwrap()
    .remove(0)
}

#[test]
fn timing_policy_counts_distinct_teams_and_reverts_with_newer_evidence() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    assert_eq!(record(rt, "private-a", 40, false)["samples"], 1);
    assert_eq!(record(rt, "private-a", 33, true)["samples"], 1);
    assert_eq!(record(rt, "private-b", 32, true)["policy"], "observe");
    let third = record(rt, "private-c", 31, false);
    assert_eq!(third["samples"], 3);
    assert_eq!(third["policy"], "earlier");
    assert_eq!(record(rt, "private-a", 46, false)["policy"], "earlier");
    assert_eq!(record(rt, "private-a", 27, false)["policy"], "keep");
    for i in 1..=9 {
        let item = record(rt, &format!("private-next-{i}"), 27 - i, true);
        assert_eq!(item["samples"], (3 + i).min(9));
        if i == 9 {
            assert_eq!(item["policy"], "earlier");
        }
    }
    let saved = std::fs::read_to_string(
        rt.project_memory
            .home()
            .join("learn/assistance-timing-v1.json"),
    )
    .unwrap();
    assert!(!saved.contains("private"));
    let other = RuntimeFixture::new(Default::default(), true);
    assert!(!has_history(&other.runtime));
    assert_eq!(record(&other.runtime, "private-x", 10, true)["samples"], 1);
    assert!(has_history(rt));
    rt.settings.write().memory_inject = false;
    assert!(!has_history(rt));
    rt.settings.write().memory_inject = true;
    super::super::clear_memory(rt).unwrap();
    assert!(!has_history(rt));
    let historical = learn(
        rt,
        &subject("old", 3),
        &json!({"offers":1,"rows":[row(true)]}),
    )
    .unwrap();
    assert!(historical.is_empty() && !has_history(rt));
    assert!(has_history(&other.runtime));
}

#[test]
fn unconfirmed_mixed_and_incomplete_data_never_activate_an_early_offer() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let mut rows = Vec::new();
    let mut invalid = |change: fn(&mut Row)| {
        let mut r = row(true);
        change(&mut r);
        rows.push(r);
    };
    invalid(|r| r.verified = false);
    invalid(|r| r.early = None);
    invalid(|r| r.idle_only = false);
    invalid(|r| r.status = "declined".into());
    invalid(|r| r.requests = None);
    invalid(|r| r.start_ms = None);
    invalid(|r| r.result_ms = Some(5));
    invalid(|r| r.overlap_ms = Some(450));
    invalid(|r| r.tail_ms = None);
    invalid(|r| r.model = None);
    let response = learn(rt, &subject("a", 5), &json!({"offers":1,"rows":rows})).unwrap();
    assert!(response.is_empty() && !has_history(rt));
    rows.push(row(true));
    let response = learn(rt, &subject("a", 5), &json!({"offers":1,"rows":rows})).unwrap();
    assert_eq!(response.len(), 1);
    assert_eq!(response[0]["row_index"], rows.len() - 1);
    assert_eq!(response[0]["samples"], 1);
    let mut another = row(true);
    another.role_category = "coding".into();
    let mut different = row(true);
    different.category = Some("analysis".into());
    let mut new_model = row(true);
    new_model.model = Some("different".into());
    for key in ["b", "c", "d"] {
        let _ = learn(
            rt,
            &subject(key, 4),
            &json!({"offers":3, "rows":[another,different,new_model]}),
        )
        .unwrap();
    }
    assert_eq!(record(rt, "e", 3, true)["policy"], "observe");
}
