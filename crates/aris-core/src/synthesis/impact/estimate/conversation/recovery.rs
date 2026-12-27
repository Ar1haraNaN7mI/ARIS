//! Cost of one explicitly resumed dispatch. A worker can reuse its session for
//! many jobs, so only the turns recorded by that recovery's controller count.
use super::{
    append_models, comparison::Observed, gateway, history, reference, Accounts, Lane, Summary,
};
use crate::{
    harness::{admin_workers, recovery::Run},
    Runtime,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{collections::HashSet, path::Path, sync::Arc};

#[derive(Debug, Serialize)]
pub struct RecoveryUsage {
    pub workspace: String,
    pub team_id: String,
    pub run: Run,
    pub with_billing: bool,
    pub prices_at: Option<String>,
    pub totals: Summary,
    /// All new work by previously failed roles. First-time downstream work
    /// and peers invited after recovery belong only to the full dispatch.
    pub retry_totals: Summary,
    pub lanes: Vec<Lane>,
}

pub(super) struct Prepared {
    report: RecoveryUsage,
    rows: Vec<history::Row>,
}

pub(super) fn prepare(
    rt: &Runtime,
    id: &str,
    run_id: &str,
    billing: bool,
) -> Result<(Prepared, gateway::Lookup)> {
    let team = rt.teams.read(id)?;
    let mut candidates = team.recoveries.iter().filter(|r| r.id == run_id);
    let run = candidates.next().context("未找到对应的续办记录")?;
    ensure!(
        !run_id.trim().is_empty() && candidates.next().is_none() && !run.lanes.is_empty(),
        "续办编号或分工不完整"
    );
    ensure!(
        !billing || run.status != "running",
        "请在本次续办停止后核对费用"
    );
    let mut sessions = HashSet::new();
    let mut agents = HashSet::new();
    let mut claimed = HashSet::new();
    for role in &run.lanes {
        let mut worker = admin_workers(&team)
            .filter(|agent| agent.id == role.agent_id || agent.session_id == role.session_id);
        ensure!(
            worker
                .next()
                .is_some_and(|a| a.id == role.agent_id && a.session_id == role.session_id)
                && worker.next().is_none()
                && sessions.insert(&role.session_id)
                && agents.insert(&role.agent_id)
                && !run.retained.contains(&role.agent_id)
                && role
                    .turns
                    .iter()
                    .all(|turn| claimed.insert((&role.session_id, turn))),
            "续办记录与角色、会话或轮次不一致"
        );
    }
    ensure!(
        !team
            .recoveries
            .iter()
            .filter(|other| other.id != run_id)
            .flat_map(|other| &other.lanes)
            .any(|lane| lane
                .turns
                .iter()
                .any(|turn| claimed.contains(&(&lane.session_id, turn)))),
        "同一执行轮次被多次续办认领"
    );
    let mut rows = history::recovery_rows(rt, &run.lanes, billing)?;
    let mut lookup = gateway::Lookup::default();
    let mut accounts = None;
    for (record, row) in run.lanes.iter().zip(&mut rows) {
        // A missing or mixed-stage receipt is not evidence of a free run.
        row.turns
            .retain(|_, evidence| evidence.stage == Some("worker"));
        row.lane.totals.incomplete |= row.turns.len() != record.turns.len()
            || record.status == "running"
            || (record.status == "completed" && record.turns.is_empty());
        if billing {
            for turn in row
                .turns
                .values()
                .filter(|t| !t.usage.request_ids.is_empty())
            {
                accounts
                    .get_or_insert_with(|| Accounts::new(rt, true))
                    .register(&mut lookup, turn.profile.as_deref(), &turn.usage);
            }
        }
    }
    let report = RecoveryUsage {
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
        team_id: team.id,
        run: run.clone(),
        with_billing: billing,
        prices_at: None,
        totals: Summary::default(),
        retry_totals: Summary::default(),
        lanes: Vec::new(),
    };
    Ok((Prepared { report, rows }, lookup))
}

impl Prepared {
    pub(super) fn finish(self, home: &Path, rates: gateway::Rates) -> RecoveryUsage {
        let mut report = self.report;
        let cached = reference::cached_catalog(home);
        report.prices_at = cached.as_ref().map(|(at, _)| at.to_rfc3339());
        let prices = cached.as_ref().map(|(_, catalog)| catalog);
        let billing = report.with_billing;
        let mut all = Observed::default();
        let mut retries = Observed::default();
        for (record, row) in report.run.lanes.iter().zip(self.rows) {
            // On failure the scheduler marks even never-started dependents
            // failed. Their first real execution belongs only to the batch.
            let retry =
                record.previous_status == "failed" && record.cause.as_deref() != Some("dependency");
            let mut lane = row.lane;
            let mut actual = Observed::default();
            actual.totals.incomplete = lane.totals.incomplete;
            for turn in row.turns.into_values() {
                actual.observe(&turn, prices, billing);
                all.observe(&turn, prices, billing);
                if retry {
                    retries.observe(&turn, prices, billing);
                }
                append_models(&mut lane.models, turn.usage.models);
            }
            all.totals.incomplete |= actual.totals.incomplete;
            retries.totals.incomplete |= retry && actual.totals.incomplete;
            lane.totals = actual.finish(billing, &rates);
            report.lanes.push(lane);
        }
        report.totals = all.finish(billing, &rates);
        report.retry_totals = retries.finish(billing, &rates);
        report
    }
}

pub async fn recovery_usage(
    runtime: Arc<Runtime>,
    id: &str,
    run_id: &str,
    with_billing: bool,
) -> Result<RecoveryUsage> {
    let rt = runtime.clone();
    let (id, run_id) = (id.to_owned(), run_id.to_owned());
    let (snapshot, lookup) =
        tokio::task::spawn_blocking(move || prepare(&rt, &id, &run_id, with_billing)).await??;
    let rates = if lookup.needed() {
        lookup.fetch().await
    } else {
        gateway::Rates::default()
    };
    Ok(tokio::task::spawn_blocking(move || snapshot.finish(&runtime.outer_home, rates)).await?)
}
