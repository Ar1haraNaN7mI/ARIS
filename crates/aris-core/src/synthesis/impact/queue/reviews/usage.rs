//! Usage across deliveries triggered by one reviewed revision. The stable
//! unit of work is a selected (queue, team), even when several checks, roles
//! or memories share it. Use the queue's original bindings, never live teams.
use super::{
    batch, Attribution, Binding, CheckRequest, DecisionLog, DecisionStatus, Ledger, Queue, Runtime,
    INVALID, STALE,
};
use crate::{
    memory_sync::decision_history,
    synthesis::{
        self,
        impact::estimate::settlement::{Group, UsageSummary},
    },
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};
use tokio::task::spawn_blocking;

const CHANGED: &str = "派工范围或用量已变化，请刷新协作统计后再核对费用。";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewUsageRequest {
    pub id: String,
    pub version: u64,
    pub workspace: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
    pub with_billing: bool,
    pub snapshot: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ReviewUsage {
    pub workspace: String,
    pub id: String,
    pub version: u64,
    pub updated_at: DateTime<Utc>,
    pub snapshot: String,
    pub with_billing: bool,
    pub incomplete: bool,
    pub accepted: Vec<String>,
    pub completed_teams: usize,
    pub total_teams: usize,
    pub duration_ms: Option<u64>,
    pub timed_batches: usize,
    pub totals: Option<UsageSummary>,
    pub batches: Vec<ReviewUsageBatch>,
}

#[derive(Debug, Serialize)]
pub struct ReviewUsageBatch {
    pub id: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub resumed_from: Option<String>,
    pub teams: Vec<ReviewUsageTeam>,
}

#[derive(Debug, Serialize)]
pub struct ReviewUsageTeam {
    pub team_id: String,
    pub name: String,
    pub status: String,
    pub checks: Vec<String>,
    pub published: Vec<String>,
    pub shared: bool,
    pub totals: Option<UsageSummary>,
}

fn accepted(rt: &Runtime, request: &ReviewUsageRequest) -> Result<Vec<DecisionLog>> {
    ensure!(rt.memory_access().0, "项目记忆读取已关闭");
    ensure!(!request.id.trim().is_empty() && request.version > 0, STALE);
    let mut logs = decision_history(rt, Some(&request.id))?;
    logs.retain(|log| {
        log.id == request.id
            && log.version == request.version
            && log.check.kind == "delivery"
            && log
                .events
                .iter()
                .any(|e| e.status == DecisionStatus::Accepted)
    });
    logs.sort_by(|a, b| a.check.id.cmp(&b.check.id));
    let stamp = logs.first().context(STALE)?.updated_at;
    ensure!(request.updated_at.is_none_or(|t| t == stamp), STALE);
    ensure!(
        logs.iter().all(|log| log.updated_at == stamp)
            && logs.windows(2).all(|w| w[0].check.id != w[1].check.id),
        INVALID
    );
    Ok(logs)
}

struct Selection {
    queue: Queue,
    teams: Vec<ReviewUsageTeam>,
}

// A selected downstream role can be the only new work after a retry. Require
// the original approval to survive all the way back to the first dispatch.
// Intermediate generations can legitimately leave this team unselected.
struct Link {
    parent: Option<String>,
    tags: HashSet<String>,
}

fn lineage(queue: &Queue, links: &HashMap<String, Link>) -> Option<usize> {
    let mut parent = queue.resumed_from.as_ref();
    let mut depth = 0;
    while let Some(id) = parent {
        depth += 1;
        if depth >= links.len() {
            return None;
        }
        let link = links.get(id)?;
        if !queue.reviews.iter().all(|b| link.tags.contains(&b.tag)) {
            return None;
        }
        parent = link.parent.as_ref();
    }
    Some(depth)
}

fn select(mut q: Queue, logs: &[DecisionLog]) -> Result<Option<Selection>> {
    let mut by_team: BTreeMap<String, Vec<(String, Binding)>> = BTreeMap::new();
    for log in logs {
        let pointer = CheckRequest {
            id: log.id.clone(),
            version: log.version,
            updated_at: log.updated_at,
            reviewed_at: log.reviewed_at,
            check_id: log.check.id.clone(),
        };
        if let Some((_, binding)) = batch(&q, &pointer, log, Attribution::Team)? {
            by_team
                .entry(binding.team.clone())
                .or_default()
                .push((log.check.id.clone(), binding));
        }
    }
    if by_team.is_empty() {
        return Ok(None);
    }
    ensure!(
        q.live()
            || matches!(
                q.status.as_str(),
                "completed" | "partial" | "interrupted" | "stopped"
            ),
        INVALID
    );
    q.items
        .retain(|i| i.selected && by_team.contains_key(&i.team_id));
    q.accounting.retain(|id, _| by_team.contains_key(id));
    q.budget_usd = None; // the original cap may include unrelated teams
    q.high_usd = q
        .items
        .iter()
        .try_fold(0., |n, i| Some(n + i.high_usd?))
        .filter(|n: &f64| n.is_finite() && *n >= 0.);
    q.reviews.clear();
    let mut teams = vec![];
    for item in &q.items {
        ensure!(
            matches!(
                item.status.as_str(),
                "completed" | "failed" | "waiting_input" | "interrupted" | "skipped" | "cancelled"
            ) || (q.live() && matches!(item.status.as_str(), "running" | "pending")),
            INVALID
        );
        let matches = by_team.remove(&item.team_id).context(INVALID)?;
        let mut checks = vec![];
        let mut published = vec![];
        for (id, binding) in matches {
            if binding.after.is_some() {
                published.push(id.clone());
            }
            checks.push(id);
            q.reviews.push(binding);
        }
        teams.push(ReviewUsageTeam {
            team_id: item.team_id.clone(),
            name: item.name.clone(),
            status: item.status.clone(),
            checks,
            published,
            shared: item.memories.len() > 1,
            totals: None,
        });
    }
    ensure!(by_team.is_empty(), INVALID);
    Ok(Some(Selection { queue: q, teams }))
}

fn history(rt: &Runtime, logs: &[DecisionLog]) -> Result<(Vec<Selection>, bool)> {
    let note = &logs[0];
    let mut links = HashMap::new();
    let mut rows = vec![];
    let mut incomplete = Ledger::new(rt).inspect(None, |q| {
        if !q.inbox
            || q.reviews.is_empty()
            || !q.items.iter().any(|i| {
                i.memories
                    .iter()
                    .any(|m| m.id == note.id && m.updated_at == note.updated_at)
            })
        {
            return Ok(());
        }
        let id = q.id.clone();
        let parent = q.resumed_from.clone();
        let carried = q.reviews.iter().map(|b| b.tag.clone()).collect();
        let selected = select(q, logs)?;
        let tags = match (&parent, &selected) {
            // Only fully validated original approvals can establish a chain.
            (None, Some(row)) => row.queue.reviews.iter().map(|b| b.tag.clone()).collect(),
            (None, None) => return Ok(()),
            (Some(_), _) => carried,
        };
        links.insert(id, Link { parent, tags });
        if let Some(row) = selected {
            rows.push(row);
        }
        Ok(())
    })?;
    let mut ordered = vec![];
    for row in rows {
        let Some(depth) = lineage(&row.queue, &links) else {
            incomplete = true;
            continue;
        };
        let start = DateTime::parse_from_rfc3339(&row.queue.created_at)?;
        ordered.push((std::cmp::Reverse((start, depth, row.queue.id.clone())), row));
    }
    ordered.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok((
        ordered.into_iter().map(|(_, row)| row).collect(),
        incomplete,
    ))
}

// Only terminal writes are end timestamps. Recovery of an orphaned queue
// stamps the time it was discovered, which can be days later. Merge overlapping
// intervals and leave idle time between successive dispatches out of the sum.
fn timings(batches: &[ReviewUsageBatch]) -> Result<(Option<u64>, usize)> {
    let mut intervals = vec![];
    for row in batches {
        if !matches!(row.status.as_str(), "completed" | "partial" | "stopped") {
            continue;
        }
        let start = DateTime::parse_from_rfc3339(&row.created_at)?;
        let end = DateTime::parse_from_rfc3339(&row.updated_at)?;
        if end >= start {
            intervals.push((start, end));
        }
    }
    intervals.sort_unstable();
    let mut total = chrono::Duration::zero();
    let mut last = None;
    for &(start, end) in &intervals {
        let from = last.map_or(start, |t| start.max(t));
        if end >= from {
            total = total.checked_add(&(end - from)).context(INVALID)?;
            last = Some(end);
        }
    }
    Ok((
        (!intervals.is_empty()).then_some(total.num_milliseconds() as u64),
        intervals.len(),
    ))
}

fn prepare(rt: &Runtime, req: &ReviewUsageRequest) -> Result<(ReviewUsage, Group)> {
    let workspace = rt.workspace_root.to_string_lossy().into_owned();
    ensure!(
        req.workspace.as_ref().is_none_or(|w| w == &workspace),
        CHANGED
    );
    let logs = accepted(rt, req)?;
    let (rows, incomplete) = history(rt, &logs)?;
    let mut latest = HashMap::new();
    let mut batches = vec![];
    let mut settled = vec![];
    let mut proofs = vec![];
    for Selection { queue, teams } in rows {
        for team in &teams {
            latest
                .entry(team.team_id.clone())
                .or_insert(team.status == "completed");
        }
        proofs.push(synthesis::hash(&serde_json::to_vec(&queue.reviews)?));
        batches.push(ReviewUsageBatch {
            id: queue.id.clone(),
            created_at: queue.created_at.clone(),
            updated_at: queue.updated_at.clone(),
            resumed_from: queue.resumed_from.clone(),
            status: queue.status.clone(),
            teams,
        });
        if !queue.live() {
            settled.push(queue);
        }
    }
    let (duration_ms, timed_batches) = timings(&batches)?;
    let mut report = ReviewUsage {
        workspace,
        id: req.id.clone(),
        version: req.version,
        updated_at: logs[0].updated_at,
        snapshot: String::new(),
        with_billing: false,
        incomplete,
        accepted: logs.iter().map(|l| l.check.id.clone()).collect(),
        completed_teams: latest.values().filter(|v| **v).count(),
        total_teams: latest.len(),
        duration_ms,
        timed_batches,
        totals: None,
        batches,
    };
    let group = Group::prepare(rt, settled, req.with_billing)?;
    // Never serialize a note, a draft, a KEI request ID or an API credential
    // into the report. Pin only the reviewed event positions and the same
    // local evidence the user saw before choosing to check their charges.
    let events: Vec<_> = logs
        .iter()
        .map(|l| (l.reviewed_at, l.events.len()))
        .collect();
    report.snapshot = synthesis::hash(&serde_json::to_vec(&(
        "review-usage-v1",
        &report,
        events,
        proofs,
        group.signature()?,
    ))?);
    ensure!(
        req.snapshot.as_ref().is_none_or(|s| s == &report.snapshot),
        CHANGED
    );
    ensure!(accepted(rt, req)? == logs, CHANGED);
    Ok((report, group))
}

pub async fn review_usage(rt: Arc<Runtime>, request: ReviewUsageRequest) -> Result<ReviewUsage> {
    // Interactive clients must pin their displayed scope. A local CLI with
    // an explicit billing flag takes the latest snapshot of this revision.
    ensure!(
        request.workspace.is_some() == request.updated_at.is_some()
            && (request.workspace.is_none() || request.snapshot.is_some() == request.with_billing)
            && (request.with_billing || request.snapshot.is_none()),
        CHANGED
    );
    let reader = rt.clone();
    let query = request.clone();
    let (mut report, group) = spawn_blocking(move || prepare(&reader, &query)).await??;
    let (usage, totals) = group.finish().await?;
    if request.with_billing {
        let check = ReviewUsageRequest {
            with_billing: false,
            snapshot: Some(report.snapshot.clone()),
            ..request
        };
        // Re-read the same project after I/O. A withdrawal, new retry, or
        // replaced set of local receipts invalidates the entire comparison.
        spawn_blocking(move || prepare(&rt, &check).map(|_| ())).await??;
        report.with_billing = true;
    }
    let mut usage = usage.into_iter();
    for row in &mut report.batches {
        if matches!(row.status.as_str(), "running" | "stopping") {
            continue;
        }
        let batch = usage.next().context(INVALID)?;
        ensure!(
            batch.id == row.id && batch.teams.len() == row.teams.len(),
            INVALID
        );
        report.incomplete |= batch.incomplete;
        for (team, receipt) in row.teams.iter_mut().zip(batch.teams) {
            ensure!(
                team.team_id == receipt.team_id && team.status == receipt.status,
                INVALID
            );
            team.totals = Some(receipt.totals);
        }
    }
    ensure!(usage.next().is_none(), INVALID);
    report.totals = totals;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(status: &str, start: u32, end: u32) -> ReviewUsageBatch {
        let time = |n| format!("2026-07-01T10:00:{n:02}Z");
        ReviewUsageBatch {
            id: format!("{start}"),
            status: status.into(),
            created_at: time(start),
            updated_at: time(end),
            resumed_from: None,
            teams: vec![],
        }
    }

    #[test]
    fn time_uses_the_union_of_reliable_queue_intervals_only() {
        let mut rows = vec![
            row("interrupted", 1, 55),
            row("running", 6, 34),
            row("stopping", 12, 38),
            row("stopped", 17, 11),
        ];
        assert_eq!(timings(&rows).unwrap(), (None, 0));
        rows.extend([
            row("completed", 45, 48),
            row("partial", 11, 14),
            row("stopped", 10, 13),
            row("completed", 12, 13),
        ]);
        assert_eq!(timings(&rows).unwrap(), (Some(7000), 4));
    }
}
