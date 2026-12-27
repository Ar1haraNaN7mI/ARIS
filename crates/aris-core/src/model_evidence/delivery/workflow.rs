//! A workflow describes the complete publication that was rated. Bind every
//! edge to a frozen assignment and its verified inputs, then drop all names,
//! prompts and model identities before handing the graph to the planner.
use super::{
    author, dispatch, matches_delivery, worker, Author, DeliverySource, Runtime, Team, TeamAgent,
};
use crate::{
    model_evidence::{Workflow, WorkflowNode, WorkflowRun},
    synthesis,
};
use serde_json::Value;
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
    let goal = terminal["goal"].as_str().filter(|s| !s.trim().is_empty())?;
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
    let graph = Workflow::from_graph(goal, nodes)?;
    let run = dispatch
        .and_then(|d| d.include(rt, owner, origin))
        .and_then(|d| d.finish());
    Some((graph, run))
}

fn checked_node(
    team: &Team,
    lane: &TeamAgent,
    proof: &Author,
    goal: &str,
    packet: &Value,
    verified: &HashMap<&str, (usize, &DeliverySource)>,
) -> Option<WorkflowNode> {
    // Retaining the same transitive closure does not prove which steps
    // actually handed off to this role. Leaves omit both fields.
    if packet["goal"] != goal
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
