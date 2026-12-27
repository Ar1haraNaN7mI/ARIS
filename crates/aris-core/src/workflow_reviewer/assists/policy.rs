//! A compact project-local window, separate from user votes. Only the time
//! of an optional hint changes. No model, task, slot or budget is reserved.
use super::{Report, Row, Subject};
use crate::{
    harness::{admin_workers, Team},
    model_evidence, Runtime,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

const TEAMS: usize = 9;
const MIN_TEAMS: usize = 3;

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
struct Pair {
    role_category: String,
    requester_model: String,
    model: String,
    category: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Return {
    During,
    MostlyAfter,
    Mixed,
}

#[derive(Serialize, Deserialize)]
struct Sample {
    team: String,
    ended: DateTime<Utc>,
    pair: Pair,
    outcome: Return,
}

fn sample(row: &Row) -> Option<(Pair, Return)> {
    if !row.idle_only
        || row.early.is_none()
        || !row.verified
        || row.status != "delivered"
        || row.requests? == 0
        || row.role_category.is_empty()
    {
        return None;
    }
    let (start, result, overlap, tail) =
        (row.start_ms?, row.result_ms?, row.overlap_ms?, row.tail_ms?);
    if result <= start
        || overlap > result - start
        || tail > result
        || (overlap > 0 && (result - start).abs_diff(overlap.checked_add(tail)?) > 2)
    {
        return None;
    }
    let pair = Pair {
        requester_model: row.requester_model.clone().filter(|s| !s.is_empty())?,
        model: row.model.clone().filter(|s| !s.is_empty())?,
        category: row.category.clone().filter(|s| !s.is_empty())?,
        role_category: row.role_category.clone(),
    };
    let outcome = if tail == 0 && overlap > 0 {
        Return::During
    } else if tail > 0 && tail >= overlap {
        Return::MostlyAfter
    } else {
        Return::Mixed
    };
    Some((pair, outcome))
}

fn path(rt: &Runtime) -> PathBuf {
    rt.project_memory
        .home()
        .join("learn/assistance-timing-v1.json")
}

pub(in crate::workflow_reviewer) fn clear(rt: &Runtime) -> Result<()> {
    match fs::remove_file(path(rt)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => Ok(other?),
    }
}

pub(crate) fn has_history(rt: &Runtime) -> bool {
    model_evidence::enabled(rt) && path(rt).is_file()
}

fn history(rt: &Runtime) -> Result<Vec<Sample>> {
    let mut samples: Vec<Sample> = match fs::read(path(rt)) {
        Ok(data) => serde_json::from_slice(&data)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    if let Some(cutoff) = super::super::last_clear(rt)? {
        samples.retain(|s| s.ended > cutoff);
    }
    Ok(samples)
}

// Keep just the newest result for each team. Replaying a reviewer job or
// continuing the same thread never supplies more independent evidence.
fn compact(samples: &mut Vec<Sample>) {
    samples.sort_by_key(|s| std::cmp::Reverse(s.ended));
    let mut seen = BTreeMap::<Pair, BTreeSet<String>>::new();
    samples.retain(|s| {
        let teams = seen.entry(s.pair.clone()).or_default();
        teams.len() < TEAMS && teams.insert(s.team.clone())
    });
}

fn decision(samples: &[Sample], key: &Pair) -> (&'static str, usize) {
    let mut count = 0;
    let mut late = 0;
    let mut during = 0;
    for s in samples.iter().filter(|s| &s.pair == key) {
        count += 1;
        late += usize::from(s.outcome == Return::MostlyAfter);
        during += usize::from(s.outcome == Return::During);
    }
    let policy = if count < MIN_TEAMS {
        "observe"
    } else if late * 3 >= count * 2 {
        "earlier"
    } else if during * 3 >= count * 2 {
        "keep"
    } else {
        "observe"
    };
    (policy, count)
}

/// Called only by the native reviewer inside the project learning lease.
/// The assessment model cannot write timing samples or activate a policy.
pub(in crate::workflow_reviewer) fn learn(
    rt: &Runtime,
    sub: &Subject,
    value: &Value,
) -> Result<Vec<Value>> {
    if !model_evidence::enabled(rt) || sub.subject_id.is_empty() {
        return Ok(vec![]);
    }
    let report: Report = serde_json::from_value(value.clone())?;
    let ended = sub.completed_at.parse::<DateTime<Utc>>()?;
    if ended > Utc::now() || super::super::last_clear(rt)?.is_some_and(|cutoff| ended <= cutoff) {
        return Ok(vec![]);
    }
    let mut changes = BTreeMap::new();
    let mut rows = Vec::new();
    for (index, r) in report.rows.iter().enumerate() {
        if let Some((key, outcome)) = sample(r) {
            changes
                .entry(key.clone())
                .and_modify(|prior| {
                    if *prior != outcome {
                        *prior = Return::Mixed;
                    }
                })
                .or_insert(outcome);
            rows.push((index, r, key));
        }
    }
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let mut samples = history(rt)?;
    let team = super::super::hash(&sub.subject_id);
    samples.extend(changes.into_iter().map(|(pair, outcome)| Sample {
        pair,
        team: team.clone(),
        ended,
        outcome,
    }));
    compact(&mut samples);
    crate::settings::atomic_write(&path(rt), &serde_json::to_vec(&samples)?)?;
    Ok(rows
        .into_iter()
        .map(|(index, r, key)| {
            let (policy, count) = decision(&samples, &key);
            json!({"row_index":index,"from":r.from,"to":r.to,"requester_model":key.requester_model,
            "model":key.model,"category":key.category,"samples":count,"policy":policy})
        })
        .collect())
}

pub(crate) fn earlier(
    rt: &Runtime,
    team: &Team,
    actor: &str,
    turn: &str,
) -> BTreeMap<String, BTreeSet<String>> {
    let now = Utc::now();
    if !has_history(rt) {
        return BTreeMap::new();
    }
    let Some(sender) = admin_workers(team).find(|a| a.id == actor) else {
        return BTreeMap::new();
    };
    let Some(model) = crate::tunnel::current_worker_model(rt, &sender.session_id, turn) else {
        return BTreeMap::new();
    };
    let Ok(mut samples) = history(rt) else {
        return BTreeMap::new();
    };
    let role = model_evidence::category(&sender.role, &sender.prompt);
    samples.retain(|s| {
        s.pair.requester_model == model && s.pair.role_category == role && s.ended < now
    });
    compact(&mut samples);
    let keys: BTreeSet<_> = samples.iter().map(|s| &s.pair).collect();
    let mut recommended = BTreeMap::<&str, BTreeSet<String>>::new();
    for key in keys {
        // Do not inject arbitrary text from a damaged learning file.
        if matches!(
            key.category.as_str(),
            "analysis" | "review" | "research" | "writing" | "coding" | "media" | "general"
        ) && decision(&samples, key).0 == "earlier"
        {
            recommended
                .entry(&key.model)
                .or_default()
                .insert(key.category.clone());
        }
    }
    if recommended.is_empty() {
        return BTreeMap::new();
    }
    let Ok(gateway) = crate::kei::load_kei_config(&rt.outer_home, &rt.config.kei) else {
        return BTreeMap::new();
    };
    let ids = admin_workers(team)
        .filter(|a| a.id != actor && a.status == "pending")
        .filter_map(|a| {
            let model = gateway.profile(&a.profile_id).ok()?.effective_model();
            Some((a.id.clone(), recommended.get(model.as_str())?.clone()))
        })
        .collect();
    if model_evidence::still_current(rt, now) {
        ids
    } else {
        BTreeMap::new()
    }
}
