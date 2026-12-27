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
            median_ms: Some(150)
        }
    );
    assert_eq!(
        result[&key("primary")],
        Evidence {
            turns: 1,
            completed: 0,
            verified: 0,
            median_ms: Some(5000)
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
            median_ms: Some(100)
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
