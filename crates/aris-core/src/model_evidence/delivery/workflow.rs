//! A workflow describes the complete publication that was rated. Bind every
//! edge to a frozen assignment and its verified inputs, then drop all names,
//! prompts and model identities before handing the graph to the planner.
use super::{
    author, dispatch, matches_delivery, matches_value, worker, Author, DeliverySource, Runtime,
    Team, TeamAgent,
};
use crate::{
    model_evidence::{Workflow, WorkflowNode, WorkflowRun, WorkflowTask},
    synthesis,
};
use serde_json::{json, Value};
use std::collections::HashMap;

pub(super) fn capture(
    rt: &Runtime,
    team: &Team,
    owner: &TeamAgent,
    origin: &Author,
    direct: &HashMap<String, Author>,
    sources: &[DeliverySource],
) -> Option<(Workflow, Option<WorkflowRun>)> {
    if direct.len() != owner.depends_on.len() {
        return None;
    }
    let terminal: Value = serde_json::from_str(origin.brief.lines().last()?).ok()?;
    let goal = &terminal["goal"];
    let text = match goal.as_str() {
        Some(text) => text,
        None if matches_value(goal, &json!(team.goal))? => &team.goal,
        _ => return None,
    };
    if text.trim().is_empty() {
        return None;
    }
    let mut verified = HashMap::new();
    let mut nodes = Vec::with_capacity(sources.len() + 1);
    let mut dispatch = dispatch::Capture::begin(team, sources.len() + 1);
    for source in sources {
        let lane = worker(team, &source.agent_id)?;
        // Reuse the direct partner proof. Older stages still need their own
        // completed worker turn, even if a final packet included their text.
        let indirect;
        let proof = if let Some(peer) = direct.get(&source.agent_id) {
            peer
        } else {
            indirect = author(rt, lane, source).ok()??;
            &indirect
        };
        let packet: Value = serde_json::from_str(proof.brief.lines().last()?).ok()?;
        let node = checked_node(team, lane, proof, goal, &packet, &verified)?;
        dispatch = dispatch.and_then(|d| d.include(rt, lane, proof));
        if verified
            .insert(source.agent_id.as_str(), (nodes.len(), source))
            .is_some()
        {
            return None;
        }
        nodes.push(node);
    }
    nodes.push(checked_node(
        team, owner, origin, goal, &terminal, &verified,
    )?);
    // On follow-ups the shared goal still describes the opening request.
    // Bind this vote to the final worker's actual frozen instruction.
    let graph = if let Some(items) = terminal.get("instructions") {
        let row = items.as_array()?.last()?;
        let task = instruction_task(team, owner, &terminal, row)?;
        Workflow::for_task(task, nodes)?
    } else {
        Workflow::from_graph(text, nodes)?
    };
    let run = dispatch
        .and_then(|d| d.include(rt, owner, origin))
        .and_then(|d| d.finish());
    Some((graph, run))
}

fn instruction_task(
    team: &Team,
    owner: &TeamAgent,
    packet: &Value,
    row: &Value,
) -> Option<WorkflowTask> {
    let id = row["id"].as_str()?;
    let mut messages = team.messages.iter().filter(|m| m.id == id);
    let message = messages.next()?;
    if messages.next().is_some()
        || message.queued
        || message.agent_id.as_ref().is_some_and(|v| v != &owner.id)
    {
        return None;
    }
    let source = message
        .source
        .as_deref()
        .or_else(|| team.admin.is_none().then_some("user"))?;
    // The brief may store a reference or a digest instead of copying a
    // long instruction. Check the exact row without opening a model path.
    let mut expected = json!({"id":id,"source":source,"at":message.at});
    if let Some(target) = &message.agent_id {
        expected["to"] = json!(target);
    }
    let body = json!(message.text);
    if matches_value(&packet["goal"], &body)? {
        expected["text_ref"] = json!("goal");
    } else if matches_value(&packet["assignment"], &body)? {
        expected["text_ref"] = json!("assignment");
    } else {
        expected["text"] = body;
    }
    if !matches_value(row, &expected)? {
        return None;
    }
    match source {
        "admin" => message.workflow_task.clone(),
        "user" => Some(WorkflowTask::new(&message.text)),
        _ => None,
    }
}

fn checked_node(
    team: &Team,
    lane: &TeamAgent,
    proof: &Author,
    goal: &Value,
    packet: &Value,
    verified: &HashMap<&str, (usize, &DeliverySource)>,
) -> Option<WorkflowNode> {
    // Retaining the same transitive closure does not prove which steps
    // actually handed off to this role. Leaves omit both fields.
    if &packet["goal"] != goal
        || packet["agent_id"] != lane.id
        || match packet.get("depends_on") {
            Some(ids) => ids != &serde_json::to_value(&lane.depends_on).ok()?,
            None => !lane.depends_on.is_empty(),
        }
    {
        return None;
    }
    let depends_on = lane
        .depends_on
        .iter()
        .map(|id| verified.get(id.as_str()).map(|(index, _)| *index))
        .collect::<Option<Vec<_>>>()?;
    let manual = lane.delivery.is_none();
    let mut expected = HashMap::new();
    for peer in synthesis::ancestors(team, lane).ok()? {
        if !manual || lane.depends_on.contains(&peer.id) {
            expected.insert(peer.id.as_str(), verified.get(peer.id.as_str())?.1);
        }
    }
    if let Some(rows) = packet.get("source_deliveries") {
        for row in rows.as_array()? {
            let source = expected.remove(row["agent_id"].as_str()?)?;
            if manual {
                if source.text.trim().is_empty() || row["text"] != source.text {
                    return None;
                }
            } else if !matches_delivery(row, source)? {
                return None;
            }
        }
    }
    expected.is_empty().then(|| WorkflowNode {
        category: proof.partner.category.clone(),
        depends_on,
    })
}
