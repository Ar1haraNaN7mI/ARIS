//! Link returned review work to the existing refresh preview. The link has
//! no dispatch authority and never narrows the scope of that preview.
use super::*;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

pub(crate) fn review_followups(
    runtime: &Runtime,
    team: &Team,
    delivered: &BTreeMap<String, String>,
) -> Option<Value> {
    if delivered.is_empty() || team.archived || team.status != "completed" {
        return None;
    }
    let report = preview(runtime, team).ok()?;
    linked(team, &report, delivered)
}

fn linked(team: &Team, report: &Impact, delivered: &BTreeMap<String, String>) -> Option<Value> {
    // published_turn is populated only from the verified current receipt.
    // A subsequent run, a missing file or an obsolete input defeats the link.
    let current = report
        .lanes
        .iter()
        .filter(|lane| {
            lane.status == "current"
                && lane
                    .published_turn
                    .as_ref()
                    .is_some_and(|turn| delivered.get(&lane.agent_id) == Some(turn))
        })
        .map(|lane| lane.agent_id.as_str())
        .collect::<HashSet<_>>();
    if current.is_empty() {
        return None;
    }
    let mut affected = HashSet::new();
    let mut rows = vec![];
    let mut additional = 0usize;
    // Waves are topological. Start only at a verified input difference, then
    // follow dependent publications, excluding newly added graph edges.
    for id in report.waves.iter().flatten() {
        let lane = report.lanes.iter().find(|lane| &lane.agent_id == id)?;
        let related = lane.reasons.iter().any(|reason| {
            let Some(source) = reason.source_id.as_deref() else {
                return false;
            };
            match reason.kind.as_str() {
                "source_updated" => current.contains(source),
                "upstream_affected" => {
                    affected.contains(source)
                        && !lane.reasons.iter().any(|r| {
                            r.kind == "graph_changed" && r.source_id.as_deref() == Some(source)
                        })
                }
                _ => false,
            }
        });
        if !related {
            additional += 1;
            continue;
        }
        let agent = admin_workers(team).find(|a| &a.id == id && a.session_id == lane.session_id)?;
        affected.insert(id.as_str());
        rows.push(json!({
            "agent_id": id, "session_id": agent.session_id, "name": agent.name,
            "final_assembly": agent.delivery == Some(DeliveryKind::Final),
        }));
    }
    (!rows.is_empty()).then(|| {
        json!({
            "revision": report.revision, "lanes": rows, "additional": additional,
        })
    })
}
