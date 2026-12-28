use super::*;
use serde_json::json;

const PROJECT: &str = "test-project";

fn example(number: usize, state: &str) -> Vec<Value> {
    let task = format!("task-{number}");
    let run = format!("run-{number}");
    let turn = format!("turn-{number}");
    let brief = json!({
        "type":"aris.brief", "agent_id":"a", "role":"研究员",
        "assignment_ref":"goal", "goal":"private text to omit"
    });
    let mut events = vec![
        json!({"event_type":"turn.started", "payload":{"session_id":"s"}}),
        json!({"event_type":"model.usage", "source":"model", "payload":{
            "workspace":PROJECT, "session_id":"s", "stage":"worker",
            "transport":{"call_id":turn,"attempt":1,"assigned_model":"assigned","status":"success","elapsed_ms":100},
            "usage":{"model":"reported","requested_model":"sent","reported_model":"reported"}
        }}),
        json!({"event_type":"verification.passed", "payload":{
            "passed":true,"checks":[{"passed":true,"criterion":"actual check"}]
        }}),
        json!({"event_type":"run.finished", "payload":{
            "task":{"id":task,"session_id":"s","state":state,"goal":{"outcome":format!("instructions\n{brief}")},
                "owner":{"team_id":"team","agent_id":"a","subagent_id":"sub","workspace":PROJECT}},
            "run":{"task_id":task,"id":run,"state":state}
        }}),
        json!({"event_type":"turn.ended", "payload":{"session_id":"s"}}),
    ];
    for (index, row) in events.iter_mut().enumerate() {
        row["event_id"] = json!(format!("{number}:{index}"));
        if index != 1 {
            row["source"] = json!("core");
            row["run_id"] = json!(run);
            row["task_id"] = json!(task);
        }
        if index != 3 {
            row["turn_id"] = json!(turn);
        }
    }
    events
}

fn bytes(events: &[Value]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in events {
        serde_json::to_writer(&mut out, e).unwrap();
        out.push(b'\n');
    }
    out
}

fn stats(events: &[Value]) -> BTreeMap<(String, String), Evidence> {
    summarize(&bytes(events), Path::new(PROJECT), None)
}

#[test]
fn clear_excludes_in_flight_or_undated_turns_and_keeps_subsequent_work() {
    let limit = Utc::now();
    let mut rows = example(1, "completed");
    rows[0]["occurred_at"] = json!(limit);
    rows.extend(example(2, "completed"));
    let mut later = example(3, "completed");
    later[0]["occurred_at"] = json!(limit + chrono::Duration::seconds(1));
    rows.extend(later);
    assert_eq!(
        summarize(&bytes(&rows), Path::new(PROJECT), Some(limit))[&key("sent")].turns,
        1
    );
}

fn key(model: &str) -> (String, String) {
    (model.into(), "research".into())
}

fn measured(number: usize, input: u64, output: u64) -> Vec<Value> {
    let mut rows = example(number, "completed");
    let p = &mut rows[1]["payload"];
    p["transport"]["metered"] = json!(true);
    p["usage"]["input_tokens"] = json!(input);
    p["usage"]["output_tokens"] = json!(output);
    rows
}

#[test]
fn medians_use_whole_completed_turns_and_preserve_failed_primary_outcomes() {
    let mut events = Vec::new();
    for number in 1..=3 {
        let mut rows = measured(number, 100 * number as u64, 10);
        let mut failed = rows[1].clone();
        failed["event_id"] = json!(format!("failed-{number}"));
        failed["payload"]["transport"]["status"] = json!("truncated");
        failed["payload"]["usage"]["requested_model"] = json!("primary");
        let mut next = rows[1].clone();
        next["event_id"] = json!(format!("next-{number}"));
        next["payload"]["transport"]["call_id"] = next["event_id"].clone();
        rows[1]["payload"]["transport"]["attempt"] = json!(2);
        rows[1]["payload"]["transport"]["route"] = json!("fallback");
        let mut duplicate = rows[1].clone();
        duplicate["event_id"] = json!(format!("copy-{number}"));
        rows.insert(1, failed);
        rows.insert(3, duplicate);
        rows.insert(4, next);
        events.extend(rows);
    }
    let result = stats(&events);
    let winner = &result[&key("sent")];
    assert_eq!(winner.completed, 3);
    assert_eq!(winner.median_requests, Some(3));
    assert_eq!(winner.median_tokens, Some(630)); // median of 330, 630, 930
    let primary = &result[&key("primary")];
    assert_eq!((primary.turns, primary.completed), (3, 0));
    assert_eq!(
        (primary.median_requests, primary.median_tokens),
        (None, None)
    );
}

#[test]
fn each_measurement_needs_three_reliable_comparable_completions() {
    let mut rows = measured(1, 100, 1);
    rows.extend(measured(2, 200, 1));
    let mut other = measured(3, 900, 1);
    other[1]["payload"]["usage"]["requested_model"] = json!("different");
    rows.extend(other);
    let mut writer = measured(4, 900, 1);
    let brief = json!({
        "type":"aris.brief", "agent_id":"a", "role":"writer", "assignment":"Write the brief"
    });
    writer[3]["payload"]["task"]["goal"]["outcome"] = Value::String(brief.to_string());
    rows.extend(writer);
    rows.extend(example(5, "failed"));
    let mut gap = measured(6, 1, 1);
    gap[1]["payload"]["transport"]["attempt"] = json!(2);
    rows.extend(gap);
    let result = stats(&rows);
    let sent = &result[&key("sent")];
    assert_eq!((sent.median_requests, sent.median_tokens), (None, None));
    let wire = serde_json::to_value(sent).unwrap();
    assert!(wire.get("median_requests").is_none() && wire.get("median_tokens").is_none());
    assert_eq!(serde_json::from_value::<Evidence>(wire).unwrap(), *sent);

    rows.extend(measured(7, 300, 1));
    let result = stats(&rows);
    let sent = &result[&key("sent")];
    assert_eq!(
        (sent.median_requests, sent.median_tokens),
        (Some(1), Some(201))
    );
    // Missing counts must not let three known turns stand in for six.
    rows.extend(example(8, "completed"));
    rows.extend(example(9, "completed"));
    let result = stats(&rows);
    let sent = &result[&key("sent")];
    assert_eq!((sent.median_requests, sent.median_tokens), (Some(1), None));
}

#[test]
fn unmetered_or_overflowing_attempts_are_requests_but_never_partial_token_totals() {
    for fault in 1..=5 {
        let mut events = Vec::new();
        for number in 1..=3 {
            let mut rows = measured(number, 100, 10);
            let mut prior = rows[1].clone();
            prior["event_id"] = json!(format!("prior-{number}"));
            prior["payload"]["transport"]["status"] = json!("truncated");
            match fault {
                1 => {
                    prior["event_type"] = json!("model.attempt");
                    prior["payload"]["transport"]["metered"] = json!(false);
                }
                2 => prior["payload"]["usage"]["output_tokens"] = Value::Null,
                3 => prior["payload"]["usage"]["input_tokens"] = json!(u64::MAX),
                4 => prior["payload"]["usage"]["input_tokens"] = json!(u64::MAX - 10),
                _ => prior["payload"]["transport"]["metered"] = Value::Null,
            }
            rows[1]["payload"]["transport"]["attempt"] = json!(2);
            rows.insert(1, prior);
            events.extend(rows);
        }
        let result = stats(&events);
        let sent = &result[&key("sent")];
        assert_eq!(sent.completed, 3);
        assert_eq!(
            (sent.median_requests, sent.median_tokens),
            (Some(2), None),
            "fault {fault}"
        );
    }
    assert_eq!(typical(&mut [1, 2, 1, 2], 4), Some(2));
    assert_eq!(typical(&mut [u64::MAX; 4], 4), Some(u64::MAX));
}

#[test]
fn fallback_credits_only_the_successful_request_and_deduplicates_attempts() {
    let mut rows = example(1, "completed");
    let mut primary = rows[1].clone();
    primary["event_id"] = json!("failed-primary");
    primary["event_type"] = json!("model.attempt");
    primary["payload"]["usage"]["requested_model"] = json!("primary");
    primary["payload"]["transport"]["status"] = json!("timeout");
    primary["payload"]["transport"]["elapsed_ms"] = json!(5000);
    rows[1]["payload"]["transport"]["attempt"] = json!(2);
    rows[1]["payload"]["transport"]["route"] = json!("fallback");
    rows[1]["payload"]["transport"]["skipped_routes"] = json!([{"model":"skipped"}]);
    let mut copy = rows[1].clone();
    copy["event_id"] = json!("duplicate");
    let mut again = rows[1].clone();
    again["event_id"] = json!("next");
    again["payload"]["transport"]["call_id"] = json!("next");
    again["payload"]["transport"]["attempt"] = json!(1);
    again["payload"]["transport"]["elapsed_ms"] = json!(200);
    rows.insert(1, primary);
    rows.insert(3, copy);
    rows.insert(4, again);
    rows.extend(rows.clone());
    let result = stats(&rows);
    assert_eq!(result.len(), 2);
    assert_eq!(
        result[&key("sent")],
        Evidence {
            turns: 1,
            completed: 1,
            verified: 1,
            median_ms: Some(150),
            ..Default::default()
        }
    );
    assert_eq!(
        result[&key("primary")],
        Evidence {
            turns: 1,
            completed: 0,
            verified: 0,
            median_ms: Some(5000),
            ..Default::default()
        }
    );
}

#[test]
fn failed_runs_count_without_turn_end_and_skipped_checks_do_not_count_as_verified() {
    let mut rows = example(1, "failed");
    rows.pop();
    rows[1]["payload"]["transport"]["status"] = json!("failed");
    rows[1]["payload"]["transport"]["elapsed_ms"] = Value::Null;
    let failed = stats(&rows);
    assert_eq!(
        failed[&key("sent")],
        Evidence {
            turns: 1,
            ..Default::default()
        }
    );

    let mut skipped = example(2, "completed");
    skipped[2]["event_type"] = json!("verification.skipped");
    skipped[1]["payload"]["transport"]["elapsed_ms"] = json!(0);
    let mut unrelated = example(3, "completed");
    unrelated[2]["turn_id"] = json!("turn-2");
    let mut empty = example(4, "completed");
    empty[2]["payload"]["checks"] = json!([]);
    rows.extend(skipped);
    rows.extend(unrelated);
    rows.extend(empty);
    assert_eq!(
        stats(&rows)[&key("sent")],
        Evidence {
            turns: 4,
            completed: 3,
            verified: 0,
            median_ms: Some(100),
            median_requests: Some(1),
            ..Default::default()
        }
    );
}

#[test]
fn reject_untrusted_cancelled_cross_project_and_ambiguous_records() {
    for state in ["cancelled", "paused", "waiting_event", "running"] {
        assert!(stats(&example(1, state)).is_empty());
    }
    for (index, pointer, value) in [
        (0, "/source", json!("user")),
        (1, "/payload/workspace", json!("elsewhere")),
        (1, "/payload/session_id", json!("other")),
        (1, "/payload/stage", json!("reviewer")),
        (1, "/payload/transport/status", json!("cancelled")),
        (1, "/payload/usage/requested_model", Value::Null),
        (
            1,
            "/payload/usage/requested_model",
            json!("https://private/path"),
        ),
        (1, "/source", json!("tool")),
        (3, "/payload/task/owner/workspace", json!("elsewhere")),
        (3, "/payload/task/owner/agent_id", json!("b")),
        (3, "/payload/task/owner/subagent_id", Value::Null),
        (3, "/payload/task/goal/outcome", json!("plain user content")),
        (3, "/payload/run/state", json!("failed")),
        (3, "/payload/run/task_id", json!("wrong-task")),
        (4, "/payload/session_id", json!("other")),
    ] {
        let mut rows = example(1, "completed");
        *rows[index].pointer_mut(pointer).unwrap() = value;
        assert!(stats(&rows).is_empty(), "{pointer}");
    }
    let mut mixed = example(1, "completed");
    let mut other = mixed[1].clone();
    other["event_id"] = json!("second");
    other["payload"]["usage"]["requested_model"] = json!("other");
    other["payload"]["transport"]["call_id"] = json!("second");
    mixed.insert(2, other);
    assert!(stats(&mixed).is_empty());
}

#[test]
fn sample_is_recent_and_drops_partial_lines_and_incomplete_turns() {
    let mut rows = example(0, "completed");
    rows[1]["payload"]["usage"]["requested_model"] = json!("oldest");
    for number in 1..=MAX_TURNS {
        rows.extend(example(number, "completed"));
    }
    let result = stats(&rows);
    assert_eq!(result.len(), 1);
    assert_eq!(result[&key("sent")].turns, MAX_TURNS);
    let one = example(1, "completed");
    let mut data = bytes(&one);
    let mut longer = bytes(&example(0, "failed"));
    longer.extend_from_slice(&data);
    let window = data.len() as u64;
    for size in [window, window + 4] {
        assert_eq!(tail(std::io::Cursor::new(&longer), size).unwrap(), data);
    }
    let partial = tail(std::io::Cursor::new(&longer), window - 1).unwrap();
    assert!(summarize(&partial, Path::new(PROJECT), None).is_empty());
    data.pop();
    assert!(summarize(&data, Path::new(PROJECT), None).is_empty());
    assert!(stats(&one[1..]).is_empty());
}

#[test]
fn targeted_instructions_can_change_the_job_without_rewriting_the_role() {
    for (instruction, expected) in [
        (None, "research"),
        (Some("  撰写说明  "), "research"),
        (Some("继续"), "research"),
        (Some("请修复代码并补测试，交给审核员复核"), "coding"),
        (Some("不要撰写说明，分析原始数据"), "analysis"),
        (Some("Review the implementation"), "review"),
        (Some("Do not review, implement the parser"), "coding"),
        (Some("剪辑演示视频"), "media"),
        (Some("撰写报告"), "writing"),
    ] {
        assert_eq!(
            assignment_category("研究员", "撰写说明", instruction),
            expected,
            "{instruction:?}"
        );
    }
}

#[test]
fn dispatched_categories_survive_goal_references_and_keep_old_ratings_stable() {
    let rows = example(1, "completed");
    let mut brief = json!({
        "type":"aris.brief", "agent_id":"a", "role":"研究员",
        "assignment":"调研工具", "goal":"修复代码",
        "instructions":[{"source":"admin", "to":"a", "text_ref":"goal"}],
        "source_deliveries":[{"text":"校对文案"}]
    });
    let result = |packet: &Value| {
        let mut events = rows.clone();
        events[3]["payload"]["task"]["goal"]["outcome"] = json!(format!("worker\n{packet}"));
        stats(&events)
    };
    assert_eq!(result(&brief)[&key("sent")].turns, 1);
    brief["assignment_category"] = json!("coding");
    let updated = result(&brief);
    assert_eq!(updated.len(), 1);
    assert_eq!(updated[&("sent".into(), "coding".into())].verified, 1);
    for (path, bad) in [
        ("/assignment_category", json!("unexpected")),
        ("/instructions/0/to", json!("peer")),
        ("/instructions/0/source", json!("tool")),
    ] {
        let mut packet = brief.clone();
        *packet.pointer_mut(path).unwrap() = bad;
        assert!(result(&packet).is_empty(), "{path}");
    }
}

#[test]
fn large_directives_keep_their_category_when_synthesis_pages_the_brief() {
    let index = crate::synthesis::context_reference("never-open.jsonl", &"x".repeat(3000), 2);
    let mut directive = index.clone();
    directive["id"] = json!("message");
    let mut brief = json!({
        "type":"aris.brief","agent_id":"a","role":"研究员",
        "assignment_ref":"goal","goal":index,"assignment_category":"coding",
        "instructions":[directive]
    });
    assert_eq!(brief_category(&brief.to_string(), "a"), Some("coding"));
    brief["instructions"][0]["source"] = json!("tool");
    assert_eq!(brief_category(&brief.to_string(), "a"), None);
    brief["instructions"] = index;
    assert_eq!(brief_category(&brief.to_string(), "a"), Some("coding"));
    brief["instructions"]["part_count"] = json!(0);
    assert_eq!(brief_category(&brief.to_string(), "a"), None);
}

#[test]
fn explicit_role_comes_before_assignment_content() {
    for (role, prompt, expected) in [
        ("QA", "Implement a parser", "review"),
        ("代码审查员", "修改代码", "review"),
        ("前端工程师", "设计海报", "coding"),
        ("主笔", "调研竞品", "writing"),
        ("Video Editor", "", "media"),
        ("研究报告作者", "分析结果", "writing"),
        ("helper", "write code for a parser", "coding"),
        ("analyst", "review data", "analysis"),
        ("", "调研开源工具", "research"),
        ("helper", "preview the plan", "general"),
    ] {
        assert_eq!(category(role, prompt), expected);
    }
}
