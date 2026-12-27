//! Compare observed executions of the same kind of publication. Planning
//! concurrency is not evidence that workers actually ran together.
use super::{median, Quality, Rating, ReceiptPrices, Record, Workflow};
use crate::model_evidence::{WorkflowGroup, WorkflowMode};
use std::collections::BTreeMap;

pub(super) const MIN_TEAMS: usize = 3;

pub(super) struct Measurement {
    mode: &'static str,
    ms: u64,
    requests: u64,
    tokens: Option<u64>,
    price: Option<u64>,
}

/// One observation per complete, independently rated dispatch. Check the
/// saved counters against the publication, including repeated direct models.
pub(super) fn measure(
    record: &Record,
    graph: &Workflow,
    prices: Option<&ReceiptPrices>,
) -> Option<Measurement> {
    let run = record.workflow_run.as_ref()?;
    let (publisher, upstream) = run.lanes.split_last()?;
    if run.elapsed_ms == 0 || run.lanes.len() != graph.nodes.len() || publisher.0 != record.model {
        return None;
    }
    let mut inputs: Vec<_> = upstream.iter().map(|(name, _)| name).collect();
    for partner in &record.inputs {
        inputs.swap_remove(inputs.iter().position(|m| **m == partner.model)?);
    }
    let mut requests = 0_u64;
    let mut tokens = Some(0_u64);
    let mut serial_sum = 0_u64;
    let mut complete_prices = true;
    for (model, lane) in &run.lanes {
        if lane.elapsed_ms == 0
            || lane.requests == 0
            || lane.elapsed_ms > run.elapsed_ms
            || model.is_empty()
            || model.chars().any(|c| c.is_control() || c.is_whitespace())
            || model.contains("://")
            || crate::project_memory::sensitive(model)
        {
            return None;
        }
        requests = requests.checked_add(lane.requests)?;
        if !run.parallel {
            serial_sum = serial_sum.checked_add(lane.elapsed_ms)?;
        }
        tokens = tokens.and_then(|n| n.checked_add(lane.tokens?));
        if lane.kei.is_empty() {
            complete_prices = false;
        } else if lane.kei.len() as u64 != lane.requests {
            return None;
        } else {
            let measured = lane.kei.iter().try_fold(0_u64, |n, r| {
                let input = r.input?;
                let cached = r.read.unwrap_or(0).checked_add(r.write.unwrap_or(0))?;
                if cached > input {
                    return None;
                }
                n.checked_add(input)?.checked_add(r.output?)
            });
            if lane.tokens.is_some() && lane.tokens != measured {
                return None;
            }
        }
    }
    if serial_sum > run.elapsed_ms {
        return None;
    }
    let mode = if run.parallel {
        // A total ordering cannot contain two overlapping workers. In a
        // topological list every adjacent pair must then have a direct edge.
        if graph
            .nodes
            .iter()
            .enumerate()
            .skip(1)
            .all(|(i, n)| n.depends_on.contains(&(i - 1)))
        {
            return None;
        }
        "parallel"
    } else if upstream.is_empty() {
        "solo"
    } else {
        "serial"
    };
    let price = prices.filter(|_| complete_prices).and_then(|rates| {
        rates.combined_high_microusd(
            run.lanes
                .iter()
                .map(|(m, l)| (m.as_str(), l.kei.as_slice())),
        )
    });
    Some(Measurement {
        mode,
        ms: run.elapsed_ms,
        requests,
        tokens,
        price,
    })
}

#[derive(Default)]
struct Samples {
    votes: Quality,
    times: Vec<u64>,
    requests: Vec<u64>,
    tokens: Vec<u64>,
    costs: Vec<u64>,
}

pub(super) fn aggregate(
    observations: impl Iterator<Item = (Rating, Measurement)>,
) -> Vec<WorkflowMode> {
    let mut modes = BTreeMap::<_, Samples>::new();
    for (vote, item) in observations {
        let samples = modes.entry(item.mode).or_default();
        samples.votes.count(vote);
        samples.times.push(item.ms);
        samples.requests.push(item.requests);
        samples.tokens.extend(item.tokens);
        samples.costs.extend(item.price);
    }
    modes
        .into_iter()
        .filter_map(|(mode, mut batch)| {
            let n = batch.times.len();
            let complete = |values: &mut [u64]| {
                if values.len() == n {
                    median(values)
                } else {
                    None
                }
            };
            Some(WorkflowMode {
                mode: mode.into(),
                adopted: batch.votes.adopted,
                revise: batch.votes.revise,
                median_ms: median(&mut batch.times)?,
                median_requests: median(&mut batch.requests)?,
                median_tokens: complete(&mut batch.tokens),
                median_cost_microusd: complete(&mut batch.costs),
                preferred: false,
            })
        })
        .collect()
}

pub(super) fn eligible(m: &WorkflowMode) -> bool {
    m.adopted + m.revise >= MIN_TEAMS
}

/// Missing prices are never a free bid. Compare cost only if every
/// remaining contender has a complete quote. A true tie stays unmarked.
pub(super) fn prefer(groups: &mut [WorkflowGroup]) {
    for rows in groups.chunk_by_mut(|a, b| {
        a.workflow.intents == b.workflow.intents && a.workflow.scope == b.workflow.scope
    }) {
        if rows[0].workflow.intents.iter().any(|k| k == "general") {
            continue;
        }
        let mut choices = Vec::new();
        for (graph, r) in rows.iter().enumerate() {
            for (index, m) in r.modes.iter().enumerate().filter(|(_, m)| eligible(m)) {
                choices.push((graph, index, m));
            }
        }
        let rate = |m: &WorkflowMode| (m.adopted as u128, (m.adopted + m.revise) as u128);
        let Some(best) = choices
            .iter()
            .map(|(_, _, m)| rate(m))
            .max_by(|(a, n), (b, k)| (a * k).cmp(&(b * n)))
        else {
            continue;
        };
        if best.0 * 2 <= best.1 {
            continue;
        }
        choices.retain(|(_, _, m)| {
            let (a, n) = rate(m);
            a * best.1 == n * best.0
        });
        let fastest = choices.iter().map(|(_, _, m)| m.median_ms).min();
        choices.retain(|(_, _, m)| Some(m.median_ms) == fastest);
        if choices
            .iter()
            .all(|(_, _, m)| m.median_cost_microusd.is_some())
        {
            let cost = choices
                .iter()
                .filter_map(|(_, _, m)| m.median_cost_microusd)
                .min();
            choices.retain(|(_, _, m)| m.median_cost_microusd == cost);
        }
        let requests = choices.iter().map(|(_, _, m)| m.median_requests).min();
        choices.retain(|(_, _, m)| Some(m.median_requests) == requests);
        let &[(graph, index, winner)] = choices.as_slice() else {
            continue;
        };
        let category = rows[graph].workflow.nodes.last().map(|n| &n.category);
        if rows.iter().any(|r| {
            r.workflow.nodes.last().map(|n| &n.category) == category
                && r.modes
                    .iter()
                    .any(|other| eligible(other) && other.mode != winner.mode)
        }) {
            rows[graph].modes[index].preferred = true;
        }
    }
}
