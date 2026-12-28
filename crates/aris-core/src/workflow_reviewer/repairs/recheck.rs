//! Re-check an item against the two publications bound to its dispatch.
//! A delivery receipt alone is never a verdict. Capture a small record at
//! close; quoted passages are reconstructed only for a local, authorized view.
use super::*;
use crate::{harness::TeamEvent, synthesis::DeliverySource};
#[cfg(test)]
mod tests;

pub(super) struct Checks {
    pub rows: Vec<Value>,
    pub changed: bool,
}

pub(super) fn heading(batch: &str, author: &str) -> String {
    format!(
        "## 修订说明 · {}",
        &hash(&json!([batch, author]).to_string())[..12]
    )
}

fn documents(source: &DeliverySource) -> Vec<(&str, &str)> {
    let mut docs = if source.artifacts.is_empty() {
        vec![("正文", project_results::revision_body(&source.text).0)]
    } else {
        source
            .artifacts
            .iter()
            .map(|file| (file.path.as_str(), file.text.as_str()))
            .collect()
    };
    docs.retain(|(path, text)| {
        !text.trim().is_empty()
            && project_results::shareable(path)
            && project_results::shareable(text)
    });
    docs
}

fn edition(source: &DeliverySource) -> Value {
    json!({"text":source.text,"files":source.artifacts.iter().map(|file|
        json!({"path":file.path,"text":file.text})).collect::<Vec<_>>()})
}

fn verdict(
    item: &Work,
    entry: &Value,
    figure: Option<(bool, String)>,
    cited: bool,
    reused: bool,
) -> (&'static str, String) {
    let state = entry["state"].as_str().unwrap_or_default();
    let pending = |reason: &str| ("pending", reason.to_owned());
    let partial = |reason: &str| ("partial", reason.to_owned());
    if item.kind == "figure" {
        return match figure {
            Some((false, reason)) => ("pending", reason),
            Some((true, reason)) if state == "pending" => {
                partial(&format!("{reason}作者仍有待确认事项。"))
            }
            Some((true, reason)) => ("resolved", reason),
            None if cited => {
                partial("找到修订引文，原数字的引用次数、路径或口径已变化，需要核对来源。")
            }
            None => pending("未能逐处对齐原引用，请核对数字、单位和统计范围。"),
        };
    }
    if cited {
        if item.kind == "discussion" {
            return if state == "located" && entry["side"] == "after" {
                partial("新稿中已定位答复或协作成果，请与原提问核对。")
            } else {
                pending("现有引文未显示新增答复或协作成果。")
            };
        }
        if item.kind == "revision" {
            if reused {
                return partial("多条修订共用同一处引文，请分别核对各条意见。");
            }
            let target = entry["path"].as_str().unwrap_or("正文");
            if item.evidence["original_target"] != target {
                return partial("找到引文，但无法对应原稿的核对位置。请检查原文件。");
            }
            if item.evidence["original_state"] == "pending" {
                return partial("已定位相关原文，原先待确认的问题仍需核实。");
            }
            let reason = match (state, entry["side"].as_str()) {
                ("retained", _) => "两稿均有这段原文，作者已补齐保留依据。",
                (_, Some("before")) => "删除说明与旧稿原文对应，新稿同一位置已无这段文字。",
                _ => "修订说明已对应到新稿中的唯一引文，旧稿同一文件中没有这段文字。",
            };
            return ("resolved", reason.into());
        }
    }
    pending(match state {
        "pending" => "作者仍有待确认事项，请查看本轮答复。",
        "unchanged" => "作者报告已改动，但两稿仍含同一引文。",
        "missing" => "指定稿件中找不到与说明对应的原文。",
        "multiple" => "引文匹配多处，无法确定修改位置。",
        "path" => "未找到修订说明指定的文件。",
        "located" | "retained" => "引用资料无法展示，请在原会话核对。",
        _ => "没有可逐项核对的修订说明。",
    })
}

fn assess(
    packet: &Packet,
    request: &str,
    before: &DeliverySource,
    after: &DeliverySource,
) -> Option<Checks> {
    let expected = heading(&packet.batch_id, &packet.agent_id);
    if packet.review_heading.as_deref() != Some(&expected)
        || before.turn_id == after.turn_id
        || packet.items.is_empty()
        || before.agent_id != after.agent_id
        || before.session_id != after.session_id
        || packet.agent_id != after.agent_id
        || packet.session_id != after.session_id
    {
        return None;
    }
    let plan = json!({"items":vec![();packet.items.len()],"review_heading":expected});
    let notes = project_results::revision_index(
        &json!({"before":edition(before),"after":edition(after),"plan":plan}),
    )
    .ok()?;
    let figures = if packet.items.iter().any(|item| item.kind == "figure")
        && before.artifacts.is_empty() == after.artifacts.is_empty()
    {
        delivery_audit::figures::rechecks(&documents(before), &documents(after))
    } else {
        Default::default()
    };
    let mut rows = vec![];
    let mut counts = std::collections::HashMap::new();
    for entry in notes["entries"].as_array()? {
        if matches!(entry["state"].as_str(), Some("located" | "retained")) {
            *counts
                .entry((&entry["path"], &entry["quote"]))
                .or_insert(0usize) += 1;
        }
    }
    for (i, item) in packet.items.iter().enumerate() {
        let entry = &notes["entries"][i];
        let path = entry["path"].as_str();
        let source = if entry["side"] == "before" {
            before
        } else {
            after
        };
        let cited = matches!(entry["state"].as_str(), Some("located" | "retained"))
            && entry["quote"]
                .as_str()
                .is_some_and(project_results::shareable)
            && match path {
                Some(p) => {
                    project_results::shareable(p)
                        && source
                            .artifacts
                            .iter()
                            .any(|a| a.path == p && project_results::shareable(&a.text))
                }
                None => project_results::shareable(&source.text),
            };
        let figure = figures.get(&item.evidence).cloned().flatten();
        let reused = counts
            .get(&(&entry["path"], &entry["quote"]))
            .is_some_and(|n| *n > 1);
        let (state, reason) = verdict(item, entry, figure, cited, reused);
        let location = if cited { entry } else { &Value::Null };
        rows.push(
            json!({"state":state,"reason":reason,"turn_id":after.turn_id,"request_id":request,
            "batch_id":packet.batch_id,"path":location["path"],"line":location["line"],
            "quote":location["quote"],"side":location["side"]}),
        );
    }
    let changed = !synthesis::impact::same_content(before, after);
    Some(Checks { rows, changed })
}

pub(super) fn compare(
    rt: &Runtime,
    prior: &Team,
    author: &TeamAgent,
    packet: &Packet,
    request: &str,
    after: &DeliverySource,
) -> Option<Checks> {
    if !project_results::enabled(rt) || !rt.session_id_in_project(&author.session_id) {
        return None;
    }
    let owner = agent(prior, &author.id)?;
    if owner.session_id != author.session_id
        || owner.subagent_id != author.subagent_id
        || !synthesis::verified_files(owner, after)
    {
        return None;
    }
    let before = packet
        .original
        .as_ref()?
        .publication(rt, prior, owner)
        .ok()?;
    assess(packet, request, &before, after)
}

// A resumed author may have received the request in an earlier review span.
// Only their verified publication from this terminal window may close it.
pub(in crate::workflow_reviewer) fn capture(
    rt: &Runtime,
    team: &Team,
    span: &[TeamEvent],
    in_round: &impl Fn(&str) -> bool,
) -> Vec<Value> {
    let mut rows = vec![];
    if !project_results::enabled(rt) || !team.events.iter().any(|e| e.kind == "review_followup") {
        return rows;
    }
    let mut inputs: BTreeMap<String, Evidence> = BTreeMap::new();
    for author in admin_workers(team).filter(|a| a.status == "completed") {
        let owns = |e: &&TeamEvent| e.agent_id.as_deref() == Some(&author.id);
        if !span
            .iter()
            .filter(owns)
            .any(|e| e.kind == "agent_finished" && e.message.ends_with(": completed"))
        {
            continue;
        }
        let Some(dispatch) = team
            .events
            .iter()
            .rev()
            .filter(owns)
            .skip_while(|e| e.kind != "agent_finished" || !e.message.ends_with(": completed"))
            .skip(1)
            .find(|e| {
                e.kind == "review_followup"
                    || (e.kind == "agent_finished" && e.message.ends_with(": completed"))
            })
            .filter(|e| e.kind == "review_followup")
        else {
            continue;
        };
        let request = &dispatch.message;
        let Some(message) = team.messages.iter().find(|m| &m.id == request) else {
            continue;
        };
        let mut lines = message.text.lines();
        if lines.next() != Some(HEADING) {
            continue;
        }
        let Ok(packet) = serde_json::from_str::<Packet>(lines.next().unwrap_or_default()) else {
            continue;
        };
        if !digest(&packet.review_id) || packet.original.is_none() {
            continue;
        }
        let Ok(Some(current)) = synthesis::review_turn(rt, team, author) else {
            continue;
        };
        if !in_round(&current.at) {
            continue;
        }
        let ("delivered", Some(source)) = progress::status(rt, team, author, request) else {
            continue;
        };
        if source.turn_id != current.id
            || source.run_id != author.run_id
            || source.task_id != author.task_id
        {
            continue;
        }
        if !inputs.contains_key(&packet.review_id) {
            let dir = root(rt).join(&packet.review_id);
            let Ok(sub) = read::<Subject>(&dir.join("subject.json")) else {
                continue;
            };
            if sub.id != packet.review_id || sub.subject_id != team.id || sub.subject_kind != "team"
            {
                continue;
            }
            let Ok(input) = read::<Evidence>(&dir.join("input.json")) else {
                continue;
            };
            inputs.insert(packet.review_id.clone(), input);
        }
        let Some(prior) = inputs[&packet.review_id]
            .team
            .as_ref()
            .filter(|t| t.id == team.id)
        else {
            continue;
        };
        if let Some(checks) = compare(rt, prior, author, &packet, request, &source) {
            for (item, row) in packet.items.iter().zip(checks.rows) {
                rows.push(json!({"review_id":packet.review_id,"batch_id":packet.batch_id,"request_id":request,
                    "agent_id":author.id,"turn_id":source.turn_id,"item_id":item.id,"kind":item.kind,"state":row["state"]}));
            }
        }
    }
    rows
}
