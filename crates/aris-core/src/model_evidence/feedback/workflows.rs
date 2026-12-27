//! Build role graphs from explicit publication votes, never from tool use
//! counts, automatic reviews or peers' "adopted" notifications.
use super::{
    enabled,
    modes::{self, MIN_TEAMS},
    prices, read, Quality, Record, Runtime, Workflow,
};
use crate::model_evidence::{still_current, WorkflowGroup, WorkflowTask};
use std::collections::BTreeMap;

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
fn groups(
    rt: &Runtime,
    task: Option<&WorkflowTask>,
    omit_team: Option<&str>,
) -> Vec<WorkflowGroup> {
    let sampled = chrono::Utc::now();
    if !enabled(rt) {
        return Vec::new();
    }
    let Ok(index) = read(rt) else {
        return Vec::new();
    };
    let prices = prices(rt, &index);
    let mut votes = BTreeMap::<Workflow, BTreeMap<String, _>>::new();
    for mut record in index.records {
        if omit_team == Some(record.team_id.as_str())
            || record
                .workflow
                .as_ref()
                .is_none_or(|w| task.is_some_and(|t| t.intents != w.intents || t.scope != w.scope))
        {
            continue;
        }
        validate(&mut record);
        if let Some(workflow) = record.workflow.as_ref() {
            let measured = modes::measure(&record, workflow, prices.as_ref());
            votes
                .entry(workflow.clone())
                .or_default()
                .insert(record.team_id, (record.rating, measured));
        }
    }
    let mut result = votes
        .into_iter()
        .map(|(workflow, team_votes)| {
            let mut counts = Quality::default();
            for (vote, _) in team_votes.values() {
                counts.count(*vote);
            }
            let modes = modes::aggregate(
                team_votes
                    .into_values()
                    .filter_map(|(vote, sample)| Some((vote, sample?))),
            );
            WorkflowGroup {
                workflow,
                adopted: counts.adopted,
                revise: counts.revise,
                modes,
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
            .then_with(|| a.workflow.scope.cmp(&b.workflow.scope))
            .then_with(|| (b.adopted as u128 * n).cmp(&(a.adopted as u128 * m)))
            .then_with(|| a.workflow.nodes.len().cmp(&b.workflow.nodes.len()))
            .then_with(|| m.cmp(&n))
    });
    modes::prefer(&mut result);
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

/// The controller sees only anonymous graphs and aggregate measurements.
/// A vague request should not inherit an unrelated team's structure.
pub fn workflow_hints(rt: &Runtime, goal: &str, omit_team: Option<&str>) -> Vec<WorkflowGroup> {
    matching_workflows(rt, &WorkflowTask::new(goal), omit_team)
}

/// Shared by the local preview and the live planner. A missing scope never
/// supplies extra votes to a more specific request, even on a cold start.
pub fn matching_workflows(
    rt: &Runtime,
    task: &WorkflowTask,
    omit_team: Option<&str>,
) -> Vec<WorkflowGroup> {
    if task.intents.iter().any(|kind| kind == "general") {
        return Vec::new();
    }
    let mut hints = groups(rt, Some(task), omit_team);
    hints.retain(|g| g.adopted + g.revise >= MIN_TEAMS);
    for group in &mut hints {
        group.modes.retain(modes::eligible);
    }
    // Keep the historical choice and one comparable alternative visible
    // even if several unmeasured graphs have higher raw vote counts.
    if let Some(index) = hints
        .iter()
        .position(|g| g.modes.iter().any(|m| m.preferred))
    {
        hints[..=index].rotate_right(1);
        let first = &hints[0];
        if first.modes.len() == 1 {
            let category = first.workflow.nodes.last().map(|n| &n.category);
            if let Some(other) = hints.iter().position(|g| {
                g.workflow.nodes.last().map(|n| &n.category) == category
                    && g.modes.iter().any(|m| m.mode != first.modes[0].mode)
            }) {
                hints[1..=other].rotate_right(1);
            }
        }
    }
    hints.truncate(MAX_HINTS);
    hints
}
