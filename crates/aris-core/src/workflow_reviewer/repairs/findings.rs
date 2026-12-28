use super::*;

fn rows<'a>(audit: &'a Value, name: &str) -> Result<&'a [Value]> {
    Ok(audit[name].as_array().context(MISSING)?.as_slice())
}

fn work(
    sub: &Subject,
    kind: &str,
    reference: Value,
    title: String,
    detail: String,
    evidence: Value,
) -> Work {
    let id = hash(&json!(["review-fix-v1", sub.id, kind, reference]).to_string());
    Work {
        id,
        kind: kind.into(),
        title,
        detail,
        evidence,
    }
}

fn figures(
    rt: &Runtime,
    sub: &Subject,
    input: &Evidence,
    audit: &Value,
    result: &mut Vec<Candidate>,
) -> Result<()> {
    // If an old review no longer has enough publications to recover author
    // IDs, keep the other independently verified requests available.
    let Some(figures) = delivery_audit::attributed_figures(rt, sub, input, audit) else {
        return Ok(());
    };
    for (i, row) in figures.iter().enumerate() {
        let name = field(row, "label")?;
        let turn = field(row, "turn_id")?;
        let author = field(row, "agent_id")?;
        let mut places = vec![];
        for point in rows(row, "occurrences")? {
            let path = field(point, "path")?;
            let line = point["line"]
                .as_u64()
                .filter(|n| *n != 0)
                .context(MISSING)?;
            let value = field(point, "value")?;
            places.push(format!("{path} 第 {line} 行 · {value}"));
        }
        ensure!(places.len() >= 2, MISSING);
        let owner = agent(input.team.as_ref().context(MISSING)?, author).context(MISSING)?;
        let prefix = input
            .audit
            .as_ref()
            .context(MISSING)?
            .figure_prefix(&owner.name);
        let mut occurrences = row["occurrences"].clone();
        for point in occurrences.as_array_mut().context(MISSING)? {
            point["path"] = json!(field(point, "path")?
                .strip_prefix(&prefix)
                .context(MISSING)?);
        }
        let task = work(
            sub,
            "figure",
            json!([author, turn, i]),
            format!("核对「{name}」的不同数值"),
            format!(
                "逐处核对来源和口径，修正有依据的差异。若口径不同，请注明。\n{}",
                places.join("\n")
            ),
            json!({"label":name,"occurrences":occurrences}),
        );
        result.push(Candidate {
            agent_id: author.into(),
            turn: Some(turn.into()),
            work: task,
            issue: None,
        });
    }
    Ok(())
}

fn discussions(
    sub: &Subject,
    input: &Evidence,
    live: &Team,
    audit: &Value,
    result: &mut Vec<Candidate>,
) -> Result<()> {
    if rows(audit, "discussions")?.is_empty() {
        return Ok(());
    }
    let remaining = delivery_audit::still_unanswered(live);
    for row in rows(audit, "discussions")? {
        let author = field(row, "to")?;
        let from = field(row, "from")?;
        let tunnel = field(row, "tunnel_id")?;
        let message = field(row, "message_id")?;
        let original = input
            .facts
            .iter()
            .filter(|(key, value)| key.starts_with("channel/") && value["id"] == tunnel)
            .flat_map(|(_, value)| value["messages"].as_array().into_iter().flatten())
            .find(|m| {
                m["id"] == message
                    && m["kind"] == row["kind"]
                    && m["from"] == from
                    && m["to"] == author
                    && m["sent_at"] == row["sent_at"]
            })
            .and_then(|m| m["message"].as_str());
        let current = live
            .tunnels
            .iter()
            .find(|t| t.id == tunnel)
            .and_then(|t| t.messages.iter().find(|m| m.id == message));
        let recorded = input.team.as_ref().context(MISSING)?;
        let frozen = recorded
            .tunnels
            .iter()
            .find(|t| t.id == tunnel)
            .and_then(|t| t.messages.iter().find(|m| m.id == message));
        let name = agent(recorded, from).map_or(from, |agent| &agent.name);
        let mut issue = None;
        let detail = match (original, current) {
            (Some(text), Some(m))
                if text == m.text
                    && frozen.is_some_and(|old| {
                        old.session_id == m.session_id
                            && old.turn_id == m.turn_id
                            && old.data == m.data
                    })
                    && (!text.trim().is_empty() || m.data.is_some())
                    && project_results::shareable(text)
                    && m.data
                        .as_ref()
                        .is_none_or(|v| project_results::shareable(&v.to_string()))
                    && remaining.contains(row) =>
            {
                let payload = m
                    .data
                    .as_ref()
                    .map_or_else(String::new, |v| format!("\n原协作参数 · {v}"));
                format!("请根据原始资料交回结果。下列内容是协商记录。\n{text}{payload}")
            }
            _ => {
                issue = Some("协商可能已处理、发生变化或缺少可共享的原文。");
                "请在原协作通道核对消息和处理结果。".to_owned()
            }
        };
        let title = if row["state"] == "awaiting_work" {
            format!("交回与 {name} 的协作成果")
        } else {
            format!("补充对 {name} 的答复")
        };
        result.push(Candidate {
            agent_id: author.into(),
            turn: None,
            issue,
            work: work(
                sub,
                "discussion",
                json!([tunnel, message]),
                title,
                detail,
                json!({"tunnel_id":tunnel,"message_id":message}),
            ),
        });
    }
    Ok(())
}

fn revisions(
    rt: &Runtime,
    sub: &Subject,
    audit: &Value,
    result: &mut Vec<Candidate>,
) -> Result<()> {
    for row in rows(audit, "revisions")? {
        let author = field(row, "agent_id")?;
        let session = field(row, "session_id")?;
        let request = field(row, "request_id")?;
        if row["state"] != "checked" {
            let text = if row["state"] == "undelivered" {
                "请在原会话继续未完成的交付。"
            } else {
                "请在修订派工记录中核对原清单与交付稿。"
            };
            result.push(Candidate {
                agent_id: author.into(),
                turn: None,
                issue: Some(text),
                work: work(
                    sub,
                    "revision",
                    json!(request),
                    "原修订单缺少交付依据".into(),
                    text.into(),
                    Value::Null,
                ),
            });
            continue;
        }
        let turn = field(row, "delivered_turn")?;
        let pair =
            project_results::revision_pair(rt, &sub.subject_id, author, session, request, turn)
                .ok();
        let index = pair
            .as_ref()
            .and_then(|p| project_results::revision_index(p).ok());
        for entry in rows(row, "entries")? {
            let label = match field(entry, "state")? {
                "located" | "retained" => continue,
                "unchanged" => "两稿引文相同",
                "multiple" => "引文重复",
                "path" => "文件路径不符",
                "missing" => "缺少对应引文",
                "pending" => "仍有待确认的问题",
                _ => "缺少明确修订说明",
            };
            let number = entry["number"]
                .as_u64()
                .filter(|n| *n > 0)
                .context(MISSING)?;
            let i = usize::try_from(number - 1)?;
            let mut issue = None;
            let verified = pair.as_ref().filter(|p| {
                p["plan"]["result_id"] == row["result_id"]
                    && p["plan"]["published_turn"] == row["published_turn"]
                    && index
                        .as_ref()
                        .is_some_and(|idx| idx["entries"][i]["state"] == entry["state"])
            });
            let (detail, evidence) = if let Some(p) = verified {
                let item = &p["plan"]["items"][i];
                let original = &index.as_ref().context(MISSING)?["entries"][i];
                let files = p["after"]["files"].as_array().context(MISSING)?;
                let target = match original["path"].as_str() {
                    Some(path) if files.iter().any(|f| f["path"] == path) => Some(path),
                    None if files.is_empty() => Some("正文"),
                    _ => None,
                };
                let mut lines =
                    vec!["核对原协商与已采纳的答复，检查现稿并补充改动依据。".to_owned()];
                if let Some(path) = target {
                    lines.push(format!("原核对位置 · {path}"));
                }
                for (key, v) in [
                    ("原要求", &p["plan"]["instruction"]),
                    ("本条说明", &item["note"]),
                    (
                        "作者原答复",
                        &index.as_ref().context(MISSING)?["entries"][i]["statement"],
                    ),
                ] {
                    if let Some(s) = v.as_str().filter(|s| !s.trim().is_empty()) {
                        lines.push(format!("{key} · {s}"))
                    }
                }
                if !rt.permissions.read().allows_tool("agent_tunnel") {
                    issue = Some("当前权限无法核对原协商。")
                }
                (
                    lines.join("\n"),
                    json!({"tunnel_id":item["tunnel_id"],"question_id":item["question_id"],
                    "reply_id":item["reply_id"],"message_id":item["message_id"],"original_state":entry["state"],
                    "original_target":target}),
                )
            } else {
                issue = Some(MISSING);
                ("请先核对原派工记录。".into(), Value::Null)
            };
            result.push(Candidate {
                agent_id: author.into(),
                turn: Some(turn.into()),
                issue,
                work: work(
                    sub,
                    "revision",
                    json!([request, turn, number]),
                    format!("第 {number} 条修订 · {label}"),
                    detail,
                    evidence,
                ),
            });
        }
    }
    Ok(())
}

pub(super) fn collect(
    rt: &Runtime,
    sub: &Subject,
    input: &Evidence,
    live: &Team,
    audit: &Value,
) -> Result<Vec<Candidate>> {
    let mut result = vec![];
    revisions(rt, sub, audit, &mut result)?;
    figures(rt, sub, input, audit, &mut result)?;
    discussions(sub, input, live, audit, &mut result)?;
    let mut ids = HashSet::new();
    ensure!(result.iter().all(|item| ids.insert(&item.work.id)), MISSING);
    Ok(result)
}
