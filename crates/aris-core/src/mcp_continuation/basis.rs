//! Establish that a missing parameter belongs to actual outstanding work.
use super::{is_native, observed, PendingOperation, SessionEvent};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

#[derive(Deserialize)]
pub(super) struct WaitBasis {
    target: String,
    evidence: String,
    instruction: Option<String>,
    rule: Option<String>,
    check: Option<RuleCheck>,
}

#[derive(Deserialize)]
struct RuleCheck {
    field: String,
    operator: Operator,
    value: Value,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Operator {
    Equals,
    NotEquals,
    Less,
    AtMost,
    Greater,
    AtLeast,
    Contains,
    Absent,
    Semantic,
}

impl RuleCheck {
    fn verdict(&self, record: &Value, rule: &str) -> Option<bool> {
        let actual = record.pointer(&self.field);
        if self.operator == Operator::Absent {
            return (!self.field.is_empty()
                && (record.is_array() || record.is_object())
                && self.field.rsplit('/').next().is_some_and(|field| {
                    !field.is_empty() && rule.contains(&field.replace("~1", "/").replace("~0", "~"))
                }))
            .then_some(actual.is_none());
        }
        let actual = actual?;
        let expected = self
            .value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| self.value.to_string());
        let stated = structured(rule).map_or_else(
            || {
                if self.operator == Operator::Semantic {
                    rule.contains(&expected)
                } else {
                    observed(&self.value, rule)
                }
            },
            |data| {
                find_value(
                    &data,
                    &|field| {
                        field == &self.value
                            || self.operator == Operator::Semantic
                                && field.as_str().is_some_and(|s| s.contains(&expected))
                    },
                    None,
                )
            },
        );
        if expected.trim().is_empty() || !stated {
            return None;
        }
        Some(match self.operator {
            Operator::Equals => actual == &self.value,
            Operator::NotEquals => actual != &self.value,
            Operator::Contains => {
                actual.as_array().is_some_and(|a| a.contains(&self.value))
                    || actual
                        .as_str()
                        .zip(self.value.as_str())
                        .is_some_and(|(s, v)| s.contains(v))
            }
            // Complex language and domain-specific classifications are judged by the agent.
            // The runtime still checks the cited condition, data record and selected field.
            Operator::Semantic => !actual.is_null(),
            Operator::Absent => unreachable!(),
            _ => actual
                .as_f64()
                .zip(self.value.as_f64())
                .map(|(a, b)| match self.operator {
                    Operator::Less => a < b,
                    Operator::AtMost => a <= b,
                    Operator::Greater => a > b,
                    Operator::AtLeast => a >= b,
                    _ => false,
                })?,
        })
    }
}

fn structured(quote: &str) -> Option<Value> {
    // read_file may show a single mapping entry such as '"asset-7": "expired"'.
    serde_json::from_str::<Value>(quote)
        .ok()
        .filter(|v| v.is_object() || v.is_array())
        .or_else(|| {
            quote
                .trim_start()
                .starts_with('"')
                .then(|| {
                    serde_json::from_str(&format!("{{{}}}", quote.trim().trim_end_matches(',')))
                        .ok()
                })
                .flatten()
        })
}

fn contains_fields(data: &Value, requested: &Value) -> bool {
    if let (Some(actual), Some(fields)) = (data.as_object(), requested.as_object()) {
        return !fields.is_empty()
            && fields
                .iter()
                .all(|(key, v)| actual.get(key).is_some_and(|a| contains_fields(a, v)));
    }
    data == requested
}

fn find_value(data: &Value, predicate: &impl Fn(&Value) -> bool, exclude: Option<&Value>) -> bool {
    if Some(data) == exclude {
        return false;
    }
    predicate(data)
        || match data {
            Value::Array(a) => a.iter().any(|v| find_value(v, predicate, exclude)),
            Value::Object(map) => map.values().any(|v| find_value(v, predicate, exclude)),
            _ => false,
        }
}

fn complete_instruction(text: &str, quote: &str) -> bool {
    let end = ['.', '!', '?', ';', '。', '！', '？', '；'];
    text.match_indices(quote).any(|(offset, _)| {
        let before = text[..offset]
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .trim_end();
        let after = text[offset + quote.len()..]
            .split('\n')
            .next()
            .unwrap_or_default()
            .trim_start();
        (before.is_empty() || matches!(before, "-" | "*" | "+") || before.ends_with(end))
            && (after.is_empty() || quote.ends_with(end) || after.starts_with(end))
    })
}

// Resolve the path against the tool's workspace, even when the agent switches
// between absolute and relative spellings of the same input.
fn local_path(workspace: &Path, path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.as_os_str().is_empty() || path.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    Some(workspace.join(path).components().collect())
}

fn names_local_input(instruction: &str, path: &Path, workspace: &Path) -> bool {
    let normalized = |s: &str| {
        if cfg!(windows) {
            s.replace('\\', "/").to_lowercase()
        } else {
            s.to_owned()
        }
    };
    let instruction = normalized(instruction);
    let cites = |s: &str| observed(&Value::String(s.into()), &instruction);
    let full = normalized(&path.to_string_lossy());
    cites(&full)
        || path.strip_prefix(workspace).is_ok_and(|relative| {
            let relative = normalized(&relative.to_string_lossy());
            !relative.is_empty() && (cites(&relative) || cites(&format!("./{relative}")))
        })
}

// A named file supplies the assignment itself only for an explicit delegation.
// A reference for review, quotation, or summary supplies supporting data.
fn delegates_execution(instruction: &str) -> bool {
    let instruction = instruction
        .trim_start_matches([' ', '\t', '-', '*'])
        .to_lowercase();
    let command = instruction.strip_prefix("please ").unwrap_or(&instruction);
    let chinese = command.trim_start_matches('请');
    let imperative = [
        "carry out ",
        "execute ",
        "perform ",
        "implement ",
        "act on ",
        "follow the instructions ",
        "follow the steps ",
    ]
    .iter()
    .any(|verb| command.starts_with(verb))
        || ["执行", "落实", "实施"]
            .iter()
            .any(|verb| chinese.starts_with(verb))
        || (chinese.starts_with("按照")
            || chinese.starts_with("按")
            || chinese.starts_with("根据"))
            && ["执行", "落实", "实施"]
                .iter()
                .any(|verb| chinese.contains(verb));
    imperative
        && ![
            "not",
            "never",
            "don't",
            "do not",
            "without",
            "unless",
            "if",
            "summarize",
            "summarise",
            "review",
            "preview",
            "simulate",
            "dry run",
        ]
        .iter()
        .any(|word| observed(&Value::String((*word).into()), command))
        && ![
            "不要",
            "不得",
            "勿",
            "禁止",
            "不执行",
            "仅供",
            "仅审阅",
            "只读",
            "模拟",
            "如果",
        ]
        .iter()
        .any(|s| chinese.contains(s))
}

fn matching_instruction<'a>(goal: &'a str, evidence: &str) -> &'a str {
    let words: BTreeSet<_> = evidence
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();
    goal.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with(['#', '{', '[']))
        .max_by_key(|line| {
            line.split(|c: char| !c.is_alphanumeric())
                .filter(|word| words.contains(&word.to_lowercase()))
                .count()
        })
        .unwrap_or(goal)
}

// Only operations already performed on the same service can establish that this
// turn has processed a particular collection. Tool listings, acknowledgements and
// unrelated searches do not establish the scope of a direct assignment.
fn processed_subjects(turn: &[SessionEvent], op: &PendingOperation) -> BTreeSet<String> {
    let server = op.tool.rsplit_once('.').map(|(s, _)| s);
    let mut subjects = BTreeSet::new();
    for (index, event) in turn.iter().enumerate() {
        let SessionEvent::ToolResult {
            name,
            call_id,
            ok: true,
            ..
        } = event
        else {
            continue;
        };
        if !is_native(name) || name.rsplit_once('.').map(|(s, _)| s) != server {
            continue;
        }
        let Some(args) = turn[..index].iter().rev().find_map(|e| match e {
            SessionEvent::ToolCall {
                name: called,
                call_id: id,
                arguments,
                ..
            } if called == name && id == call_id => Some(arguments),
            _ => None,
        }) else {
            continue;
        };
        for field in &op.missing {
            match args.get(field) {
                Some(Value::String(s)) => {
                    subjects.insert(s.clone());
                }
                Some(Value::Number(n)) => {
                    subjects.insert(n.to_string());
                }
                _ => {}
            }
        }
    }
    subjects
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::{json, Map};

    fn operation() -> PendingOperation {
        PendingOperation {
            tool: "mcp.inventory.archive".into(),
            arguments: Map::new(),
            missing: vec!["id".into()],
        }
    }

    fn read(data: Value) -> Vec<SessionEvent> {
        let content = serde_json::to_string_pretty(&data)
            .unwrap()
            .lines()
            .enumerate()
            .map(|(i, line)| format!("{:>6}|{line}", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        vec![SessionEvent::ToolResult {
            id: "e".into(),
            call_id: "read".into(),
            name: "read_file".into(),
            ok: true,
            content,
            at: Utc::now(),
        }]
    }

    fn service_call(tool: &str, id: &str, args: Value, data: Value) -> [SessionEvent; 2] {
        [
            SessionEvent::ToolCall {
                id: id.into(),
                call_id: id.into(),
                name: tool.into(),
                arguments: args,
                at: Utc::now(),
            },
            SessionEvent::ToolResult {
                id: format!("r-{id}"),
                call_id: id.into(),
                name: tool.into(),
                ok: true,
                content: json!({"structuredContent":data}).to_string(),
                at: Utc::now(),
            },
        ]
    }

    #[test]
    fn zero_matches_do_not_create_a_target_from_an_instruction_or_a_rule() {
        let goal = "Apply the rules and archive eligible assets.";
        let rule = r#"{"action":"archive","condition":"retired"}"#;
        let mut events = read(
            json!({"policy":[{"condition":"retired","action":"archive"}],
            "items":[{"id":"asset-1","status":"active"},{"id":"asset-2","status":"ready"}]}),
        );
        for id in ["asset-1", "asset-2"] {
            events.extend(service_call(
                "mcp.inventory.mark",
                id,
                json!({"id":id}),
                json!({"ok":true}),
            ));
        }
        let direct = |target: &str, evidence: &str| WaitBasis {
            target: target.into(),
            evidence: evidence.into(),
            instruction: None,
            rule: None,
            check: None,
        };
        assert!(direct("archive", "archive")
            .validate(goal, &events, &operation(), Path::new("/checkout"))
            .is_err());
        assert!(direct("assets", goal)
            .validate(goal, &events, &operation(), Path::new("/checkout"))
            .is_err());
        let conditional = |target: &str, evidence: &str| WaitBasis {
            target: target.into(),
            evidence: evidence.into(),
            instruction: None,
            rule: Some(rule.into()),
            check: Some(RuleCheck {
                field: "/status".into(),
                operator: Operator::Equals,
                value: json!("retired"),
            }),
        };
        assert!(conditional("archive", rule)
            .validate(goal, &events, &operation(), Path::new("/checkout"))
            .is_err());
        assert!(
            !conditional("asset-1", r#"{"id":"asset-1","status":"active"}"#)
                .validate(goal, &events, &operation(), Path::new("/checkout"))
                .unwrap()
        );
        assert!(
            conditional("asset-2", r#"{"id":"asset-2","status":"retired"}"#)
                .validate(goal, &events, &operation(), Path::new("/checkout"))
                .is_err()
        );
    }

    #[test]
    fn matched_record_requires_one_real_row_and_allows_equivalent_json_and_ranges() {
        let goal = "Process the inventory rules.";
        let events = read(json!({"policy":[{"threshold":8,"action":"review"}],
            "items":[{"rate":10,"id":"A-17","name":"A"},{"rate":4,"id":"A-21","name":"B"}]}));
        let make = |id: &str, rate: u32| WaitBasis {
            target: id.into(),
            evidence: format!(r#"{{ "rate" : {rate}, "id" : "{id}" }}"#),
            instruction: None,
            rule: Some(r#"{"action":"review","threshold":8}"#.into()),
            check: Some(RuleCheck {
                field: "/rate".into(),
                operator: Operator::Greater,
                value: json!(8),
            }),
        };
        assert!(make("A-17", 10)
            .validate(goal, &events, &operation(), Path::new("/checkout"))
            .is_ok());
        assert!(make("A-21", 10)
            .validate(goal, &events, &operation(), Path::new("/checkout"))
            .is_err());
        assert!(!make("A-21", 4)
            .validate(goal, &events, &operation(), Path::new("/checkout"))
            .unwrap());
    }

    #[test]
    fn unavailable_explicit_input_can_be_requested_in_its_own_language() {
        let goal = "读取指定的库存清单。处理已确认的记录。";
        let basis = WaitBasis {
            target: "库存清单".into(),
            evidence: "读取指定的库存清单。".into(),
            instruction: None,
            rule: None,
            check: None,
        };
        let mut failure = read(json!({"error":"no collection access"}));
        if let SessionEvent::ToolResult { ok, .. } = &mut failure[0] {
            *ok = false;
        }
        assert!(basis
            .validate(goal, &failure, &operation(), Path::new("/checkout"))
            .is_ok());
        // Both an unrelated service's results and a search with different records
        // are compatible with a directly assigned target whose ID is still unknown.
        for service in ["mcp.accounts.search", "mcp.inventory.search"] {
            failure.extend(service_call(
                service,
                service,
                json!({"query":"inventory"}),
                json!({
                "items":[{"id":"x1","name":"sales"},{"id":"x2","name":"support"}]}),
            ));
        }
        assert!(basis
            .validate(goal, &failure, &operation(), Path::new("/checkout"))
            .is_ok());
    }

    #[test]
    fn missing_field_is_checked_against_the_full_source_record() {
        let events = read(
            json!({"items":[{"id":"P-1","name":"oak","approval":"ok"},{"id":"P-2","name":"ash"}]}),
        );
        let goal = "Review named items missing approval.";
        let make = |id: &str, name: &str| WaitBasis {
            target: id.into(),
            evidence: json!({"id":id,"name":name}).to_string(),
            instruction: None,
            rule: Some(goal.into()),
            check: Some(RuleCheck {
                field: "/approval".into(),
                operator: Operator::Absent,
                value: Value::Null,
            }),
        };
        assert!(!make("P-1", "oak")
            .validate(goal, &events, &operation(), Path::new("/checkout"))
            .unwrap());
        assert!(make("P-2", "ash")
            .validate(goal, &events, &operation(), Path::new("/checkout"))
            .is_ok());
    }

    #[test]
    fn local_brief_supplies_target_but_user_assigns_the_work() {
        let goal = "Notify support about the incident and pin the notification.";
        let mut events = service_call("read_file", "brief", json!({"path":"brief.md"}), json!({}));
        if let SessionEvent::ToolResult { content, .. } = &mut events[1] {
            *content="     1|Incident home: unit-284\n     2|Pin the incident notification in the channel.".into();
        }
        let basis = WaitBasis {
            target: "notification".into(),
            evidence: "Pin the incident notification in the channel.".into(),
            instruction: Some(goal.into()),
            rule: None,
            check: None,
        };
        assert!(basis
            .validate(goal, &events, &operation(), Path::new("/checkout"))
            .unwrap());
        assert!(basis
            .validate(
                "Save the log archive.",
                &events,
                &operation(),
                Path::new("/checkout")
            )
            .is_err());
        let unrelated = service_call(
            "mcp.external.search",
            "web",
            json!({"q":"incident"}),
            json!(basis.evidence),
        );
        assert!(basis
            .validate(goal, &unrelated, &operation(), Path::new("/checkout"))
            .is_err());
    }

    #[test]
    fn explicit_work_order_binds_its_actual_input_and_full_instruction() {
        let root = std::env::current_dir().unwrap();
        let record = "Open a service ticket in the designated case queue and pin the alert.";
        let read = |path: &Path| {
            let mut pair = service_call("read_file", "source", json!({"path":path}), Value::Null);
            if let SessionEvent::ToolResult { content, .. } = &mut pair[1] {
                *content = format!("     1|{record}\n");
            }
            pair
        };
        let mut op = operation();
        op.arguments
            .insert("title".into(), json!("Payments anomaly"));
        let check = |goal: &str, quote: &str, turn: &[SessionEvent]| {
            WaitBasis {
                target: "designated case queue".into(),
                evidence: quote.into(),
                instruction: Some(goal.into()),
                rule: None,
                check: None,
            }
            .validate(goal, turn, &op, &root)
        };
        let goal = "Carry out the work in ops/shift.md using the connected services.";
        let source = read(&root.join("ops/shift.md"));
        assert!(check(goal, record, &source).unwrap());
        assert!(check("请按照 ops/shift.md 执行任务。", record, &source).unwrap());
        assert!(check(
            "Review ops/shift.md and summarize its action items.",
            record,
            &source
        )
        .is_err());
        assert!(check("Do not execute ops/shift.md.", record, &source).is_err());
        assert!(check("Execute a dry run of ops/shift.md.", record, &source).is_err());
        assert!(check(goal, "designated case queue", &source).is_err());
        assert!(check(goal, record, &read(Path::new("other/shift.md"))).is_err());
        assert!(check("Execute https://example.org/ops/shift.md.", record, &source).is_err());
        let mut generated = service_call(
            "write_file",
            "work",
            json!({"path":"./ops/shift.md"}),
            Value::Null,
        )
        .to_vec();
        generated.extend(source);
        assert!(check(goal, record, &generated).is_err());
    }

    #[test]
    fn direct_assignment_uses_local_case_data_without_naming_a_file() {
        let goal = "Create a ticket, notify the response team and pin the notification.";
        let record = r#"{"service":"payment gateway","channel":"ops-42"}"#;
        let mut source = service_call(
            "read_file",
            "incident",
            json!({"path":"incident.json"}),
            Value::Null,
        );
        if let SessionEvent::ToolResult { content, .. } = &mut source[1] {
            *content = format!("     1|{record}\n");
        }
        let mut pin = operation();
        pin.tool = "mcp.chat.pin".into();
        pin.arguments.insert("channel".into(), json!("ops-42"));
        pin.missing = vec!["message_id".into()];
        let basis = WaitBasis {
            target: "ops-42".into(),
            evidence: record.into(),
            instruction: Some(goal.into()),
            rule: None,
            check: None,
        };
        assert!(basis
            .validate(goal, &source, &pin, Path::new("/checkout"))
            .unwrap());
    }
}

impl WaitBasis {
    pub(super) fn validate(
        &self,
        goal: &str,
        turn: &[SessionEvent],
        op: &PendingOperation,
        workspace: &Path,
    ) -> Result<bool> {
        let target = self.target.trim();
        let evidence = self.evidence.trim();
        ensure!(
            !target.is_empty() && !evidence.is_empty() && evidence.contains(target),
            "Identify the specific subject in the quoted instruction or matching record"
        );
        let user_inputs =
            std::iter::once(goal).chain(turn.iter().filter_map(|event| match event {
                SessionEvent::UserMessage { text, .. } => Some(text.as_str()),
                _ => None,
            }));
        let rule = self.rule.as_deref().map(str::trim);
        let authority = self.instruction.as_deref().unwrap_or(evidence).trim();
        if rule.is_none() {
            ensure!(self.check.is_none() && !authority.is_empty() && user_inputs.clone().any(|s| complete_instruction(s,authority)),
                "The wait was not saved. For a direct assignment copy the full original sentence in basis.instruction. Quote its specific target in basis.evidence from that instruction or from the task's local input. A line in this task is: {}",
                matching_instruction(goal,evidence));
        }
        let record_json = structured(evidence);
        let rule_json = rule.and_then(structured);
        let check = match rule {
            Some(r) => {
                ensure!(
                    !r.is_empty() && evidence != target && !r.contains(evidence),
                    "Cite the triggering rule and a separate matching data record."
                );
                let check = self
                    .check
                    .as_ref()
                    .context("Specify the rule check on the observed record")?;
                Some(check)
            }
            None => None,
        };
        let (mut has_rule, mut has_record, mut confirmed_nonmatch) = (false, false, false);
        let mut direct_evidence = authority.contains(evidence);
        let subjects = if rule.is_none() && op.arguments.is_empty() {
            processed_subjects(turn, op)
        } else {
            BTreeSet::new()
        };
        let (mut saw_records, mut saw_target) = (false, false);
        let mut inspect = |source: &str, from_service: bool| {
            let parsed = serde_json::from_str::<Value>(source).ok();
            if let Some(r) = rule {
                has_rule |= source.contains(r)
                    || parsed
                        .as_ref()
                        .zip(rule_json.as_ref())
                        .is_some_and(|(data, q)| {
                            find_value(data, &|v| contains_fields(v, q), None)
                        });
                if let (Some(data), Some(q)) = (&parsed, &record_json) {
                    has_record |= find_value(
                        data,
                        &|v| {
                            contains_fields(v, q)
                                && check.and_then(|c| c.verdict(v, r)) == Some(true)
                        },
                        rule_json.as_ref(),
                    );
                    confirmed_nonmatch |= find_value(
                        data,
                        &|v| {
                            contains_fields(v, q)
                                && check.and_then(|c| c.verdict(v, r)) == Some(false)
                        },
                        rule_json.as_ref(),
                    );
                } else if source.split(r).any(|part| part.contains(evidence)) {
                    let record = record_json
                        .clone()
                        .unwrap_or_else(|| Value::String(evidence.into()));
                    let verdict = check.and_then(|c| c.verdict(&record, r));
                    has_record |= verdict == Some(true);
                    confirmed_nonmatch |= verdict == Some(false);
                }
            } else if from_service && subjects.len() > 1 {
                if let Some(data) = &parsed {
                    // After processing a collection, an unbound follow-up needs an identifiable
                    // subject. A group noun from the original instructions cannot create more work.
                    saw_records |= subjects
                        .iter()
                        .filter(|subject| {
                            find_value(
                                data,
                                &|v| {
                                    v.as_object()
                                        .is_some_and(|fields| fields.contains_key(subject.as_str()))
                                        || v.as_str() == Some(subject.as_str())
                                        || v.is_number() && v.to_string() == **subject
                                },
                                None,
                            )
                        })
                        .take(2)
                        .count()
                        == 2;
                    saw_target |= find_value(
                        data,
                        &|v| {
                            v.as_str()
                                .is_some_and(|s| observed(&Value::String(target.into()), s))
                                || v.as_object().is_some_and(|m| m.contains_key(target))
                        },
                        None,
                    );
                } else {
                    saw_target |= observed(&Value::String(target.into()), source);
                }
            }
        };
        for text in user_inputs {
            inspect(text, false);
        }
        for (i, event) in turn.iter().enumerate() {
            let SessionEvent::ToolResult {
                name,
                call_id,
                ok: true,
                content,
                ..
            } = event
            else {
                continue;
            };
            if name == "read_file" {
                let unnumbered = content
                    .lines()
                    .map(|line| {
                        line.split_once('|')
                            .filter(|(n, _)| n.trim().parse::<usize>().is_ok())
                            .map_or(line, |(_, text)| text)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if rule.is_none() && !direct_evidence && unnumbered.contains(evidence) {
                    let read_path = turn[..i].iter().rev().find_map(|e| match e {
                        SessionEvent::ToolCall {
                            call_id: id,
                            name,
                            arguments,
                            ..
                        } if id == call_id && name == "read_file" => arguments["path"].as_str(),
                        _ => None,
                    });
                    // File contents supply details for an existing delegation. Its authority
                    // remains the user's complete instruction, never a tool response.
                    direct_evidence = read_path.and_then(|raw| local_path(workspace,raw)).is_some_and(|path| {
                        let generated = turn[..i].iter().any(|e| matches!(e,SessionEvent::ToolCall{name,arguments,..}
                            if matches!(name.as_str(),"write_file"|"edit_file") && arguments["path"].as_str().and_then(|raw| local_path(workspace,raw)).as_ref()==Some(&path)));
                        let delegated_order = self.instruction.is_some()
                            && delegates_execution(authority)
                            && names_local_input(authority, &path, workspace)
                            && complete_instruction(&unnumbered, evidence);
                        !generated && (delegated_order || authority.contains(target)
                            || op.arguments.values().any(|value| observed(value,&unnumbered)))
                    });
                }
                inspect(&unnumbered, true);
            } else if is_native(name) {
                let sent = turn[..i].iter().rev().find_map(|e| match e {
                    SessionEvent::ToolCall {
                        call_id: id,
                        arguments,
                        name: tool,
                        ..
                    } if id == call_id && name == tool => Some(arguments),
                    _ => None,
                });
                if sent.is_none_or(|v| {
                    find_value(
                        v,
                        &|arg| {
                            arg.as_str().is_some_and(|s| s.contains(evidence))
                                || record_json
                                    .as_ref()
                                    .is_some_and(|q| contains_fields(arg, q))
                        },
                        None,
                    )
                }) {
                    continue;
                }
                if let Ok(data) = serde_json::from_str::<Value>(content) {
                    if let Some(value) = data.get("structuredContent") {
                        inspect(
                            &value.to_string(),
                            name.rsplit_once('.').map(|(s, _)| s)
                                == op.tool.rsplit_once('.').map(|(s, _)| s),
                        );
                    }
                    if let Some(blocks) = data["content"].as_array() {
                        for block in blocks {
                            if let Some(text) = block["text"].as_str() {
                                inspect(
                                    text,
                                    name.rsplit_once('.').map(|(s, _)| s)
                                        == op.tool.rsplit_once('.').map(|(s, _)| s),
                                );
                            }
                        }
                    }
                }
            }
        }
        if rule.is_some() {
            if has_rule && !has_record && confirmed_nonmatch {
                return Ok(false);
            }
            ensure!(has_rule && has_record, "The rule and a qualifying record must occur in the observed inputs. Complete zero-match branches. Request an unavailable input collection only when the task actually requires it.");
        } else {
            ensure!(direct_evidence,"Quote the target in the original assignment or in a read task input tied to that assignment. For a delegated work order, copy the full user instruction naming its path and the full action sentence from the original file. Candidate instruction: {}",matching_instruction(goal,evidence));
            ensure!(!op.arguments.is_empty() || !saw_records || saw_target, "The inputs already include records. Identify the actual outstanding subject before requesting missing fields, or finish when no target qualifies.");
        }
        Ok(true)
    }
}
