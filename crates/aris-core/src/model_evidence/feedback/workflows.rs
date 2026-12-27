//! Build role graphs from explicit publication votes, never from tool use
//! counts, automatic reviews or peers' "adopted" notifications.
use super::{enabled, read, Quality, Record, Runtime, Workflow};
use crate::model_evidence::{category, still_current, WorkflowGroup};
use std::collections::BTreeMap;

const MIN_TEAMS: usize = 3;
const MAX_HINTS: usize = 3;

pub(super) fn validate(record: &mut Record) {
    let Some(mut workflow) = record.workflow.take() else {
        return;
    };
    if record.cowork.is_some() || record.team_id.trim().is_empty() || !workflow.normalize() {
        return;
    }
    let Some(owner) = workflow.nodes.last() else {
        return;
    };
    if owner.category != record.category || owner.depends_on.len() != record.inputs.len() {
        return;
    }
    let mut expected = owner
        .depends_on
        .iter()
        .map(|&p| &workflow.nodes[p].category)
        .collect::<Vec<_>>();
    let mut received = record
        .inputs
        .iter()
        .map(|p| &p.category)
        .collect::<Vec<_>>();
    expected.sort_unstable();
    received.sort_unstable();
    if expected == received {
        record.workflow = Some(workflow);
    }
}

/// Records are appended under a cross-process lock. The last surviving
/// judgement from each team on this exact graph wins, including when the
/// wall clock moved back. Withdrawing it exposes the previous judgement.
fn groups(rt: &Runtime, intents: Option<&[String]>, omit_team: Option<&str>) -> Vec<WorkflowGroup> {
    let sampled = chrono::Utc::now();
    if !enabled(rt) {
        return Vec::new();
    }
    let Ok(index) = read(rt) else {
        return Vec::new();
    };
    let mut votes = BTreeMap::<Workflow, BTreeMap<String, _>>::new();
    for mut record in index.records {
        if omit_team == Some(record.team_id.as_str())
            || record
                .workflow
                .as_ref()
                .is_none_or(|w| intents.is_some_and(|k| k != w.intents))
        {
            continue;
        }
        validate(&mut record);
        if let Some(workflow) = record.workflow {
            votes
                .entry(workflow)
                .or_default()
                .insert(record.team_id, record.rating);
        }
    }
    let mut result = votes
        .into_iter()
        .map(|(workflow, team_votes)| {
            let mut counts = Quality::default();
            for vote in team_votes.into_values() {
                counts.count(vote);
            }
            WorkflowGroup {
                workflow,
                adopted: counts.adopted,
                revise: counts.revise,
            }
        })
        .collect::<Vec<_>>();
    // Prefer the strongest observed rate within a single intent set. For
    // equal rates put smaller graphs first, then the larger evidence base.
    result.sort_by(|a, b| {
        let n = (a.adopted + a.revise) as u128;
        let m = (b.adopted + b.revise) as u128;
        a.workflow
            .intents
            .cmp(&b.workflow.intents)
            .then_with(|| (b.adopted as u128 * n).cmp(&(a.adopted as u128 * m)))
            .then_with(|| a.workflow.nodes.len().cmp(&b.workflow.nodes.len()))
            .then_with(|| m.cmp(&n))
    });
    if still_current(rt, sampled) {
        result
    } else {
        Vec::new()
    }
}

/// Local views may inspect sparse samples before they are suitable as advice.
pub fn workflows(rt: &Runtime) -> Vec<WorkflowGroup> {
    groups(rt, None, None)
}

/// The controller sees only category labels, local indices and counts.
/// A vague request should not inherit an unrelated team's structure.
pub fn workflow_hints(rt: &Runtime, goal: &str, omit_team: Option<&str>) -> Vec<WorkflowGroup> {
    let intents = category::intents(goal);
    if intents.iter().any(|kind| kind == "general") {
        return Vec::new();
    }
    groups(rt, Some(&intents), omit_team)
        .into_iter()
        .filter(|group| group.adopted + group.revise >= MIN_TEAMS)
        .take(MAX_HINTS)
        .collect()
}
