//! Reconcile a completed dispatch against its own quote. Never consult a
//! team's *current* run or use a date window to infer which turns belong.
mod collect;
#[cfg(test)]
mod tests;

use super::{gateway, queue, TeamReport};
use crate::{harness::RefreshTurn, Runtime};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Counts {
    pub calls: usize,
    pub attempts: usize,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
}

impl Counts {
    fn zero() -> Self {
        Self {
            input_tokens: Some(0),
            output_tokens: Some(0),
            cache_read_tokens: Some(0),
            ..Self::default()
        }
    }

    fn add(&mut self, other: &Self) -> Result<()> {
        self.calls = self
            .calls
            .checked_add(other.calls)
            .context("调用次数无效")?;
        self.attempts = self
            .attempts
            .checked_add(other.attempts)
            .context("请求次数无效")?;
        for (sum, next) in [
            (&mut self.input_tokens, other.input_tokens),
            (&mut self.output_tokens, other.output_tokens),
            (&mut self.cache_read_tokens, other.cache_read_tokens),
        ] {
            *sum = sum.and_then(|n| n.checked_add(next?));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Baseline {
    agent_id: String,
    session_id: String,
    name: String,
    model: Option<String>,
    planned: Counts,
    high_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(in crate::synthesis::impact) struct Scope {
    plan: Vec<Baseline>,
    // None between claim and acknowledgement; Some([]) means known no turns.
    pub(in crate::synthesis::impact) turns: Option<Vec<RefreshTurn>>,
}

impl Scope {
    pub(in crate::synthesis::impact) fn includes(&self, agent: &str, session: &str) -> bool {
        self.plan
            .iter()
            .any(|p| p.agent_id == agent && p.session_id == session)
    }

    pub(in crate::synthesis::impact) fn new(team: &TeamReport) -> Self {
        Self {
            plan: team
                .lanes
                .iter()
                .map(|lane| Baseline {
                    agent_id: lane.agent_id.clone(),
                    session_id: lane.session_id.clone(),
                    name: lane.name.clone(),
                    model: lane.model.clone(),
                    planned: Counts {
                        calls: lane.calls,
                        attempts: lane.attempts,
                        input_tokens: lane.input_tokens,
                        output_tokens: lane.output_tokens,
                        cache_read_tokens: lane.cache_read_tokens,
                    },
                    high_usd: lane.high_usd,
                })
                .collect(),
            turns: Some(vec![]),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct UsageReport {
    pub id: String,
    pub workspace: String,
    pub resumed_from: Option<String>,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub with_billing: bool,
    pub budget_usd: Option<f64>,
    pub incomplete: bool,
    pub totals: UsageSummary,
    pub teams: Vec<TeamUsage>,
}

#[derive(Debug, Serialize)]
pub struct TeamUsage {
    pub team_id: String,
    pub name: String,
    pub status: String,
    pub totals: UsageSummary,
    pub lanes: Vec<LaneUsage>,
}

#[derive(Debug, Serialize)]
pub struct LaneUsage {
    pub agent_id: String,
    pub name: String,
    pub model: Option<String>,
    pub models: Vec<String>,
    pub turns: usize,
    pub status: &'static str,
    pub planned: Counts,
    pub actual: Counts,
    pub high_usd: Option<f64>,
    pub matched_attempts: usize,
    pub billing_attempts: usize,
    pub billing: &'static str,
    pub billed_usd: Option<f64>,
}

#[derive(Debug, Serialize, Default)]
pub struct UsageSummary {
    pub roles: usize,
    pub started_roles: usize,
    pub verified_roles: usize,
    pub planned: Counts,
    pub actual: Counts,
    pub high_usd: Option<f64>,
    pub matched_attempts: usize,
    pub billing_attempts: usize,
    pub billed_roles: usize,
    pub billed_usd: Option<f64>,
    pub delta_usd: Option<f64>,
}

impl UsageSummary {
    fn rollup<'a>(
        lanes: impl Iterator<Item = &'a LaneUsage>,
        untracked: usize,
        high_usd: Option<f64>,
    ) -> Result<Self> {
        let counts = if untracked > 0 {
            Counts::default()
        } else {
            Counts::zero()
        };
        let mut sum = Self {
            roles: untracked,
            planned: counts.clone(),
            actual: counts,
            high_usd,
            ..Default::default()
        };
        let mut cost = 0.;
        let mut all_priced = true;
        for lane in lanes {
            sum.roles = sum.roles.checked_add(1).context("队列角色数量无效")?;
            sum.started_roles += usize::from(lane.turns > 0);
            sum.verified_roles += usize::from(matches!(lane.status, "recorded" | "not_started"));
            sum.planned.add(&lane.planned)?;
            sum.actual.add(&lane.actual)?;
            sum.matched_attempts += lane.matched_attempts;
            sum.billing_attempts += lane.billing_attempts;
            all_priced &= lane.high_usd.is_some();
            if let Some(usd) = lane.billed_usd {
                sum.billed_roles += 1;
                cost += usd;
            }
        }
        sum.billed_usd = (sum.billed_roles > 0 && cost.is_finite()).then_some(cost);
        // Partial receipts and skipped work are not a saving. An extra
        // co-worker without a baseline also changes the comparison scope.
        if all_priced && sum.billed_roles == sum.roles && sum.verified_roles == sum.roles {
            sum.delta_usd = sum.billed_usd.zip(high_usd).map(|(actual, high)| {
                if (actual - high).abs() <= actual.max(high) * f64::EPSILON * 8. {
                    0.
                } else {
                    actual - high
                }
            });
        }
        Ok(sum)
    }
}

fn read(rt: &Runtime, id: Option<&str>) -> Result<queue::Queue> {
    let queue = match id {
        Some(id) => {
            ensure!(uuid::Uuid::parse_str(id).is_ok(), "更新队列编号无效");
            queue::status_for(rt, id)?
        }
        None => queue::status(rt)?,
    }
    .context("本项目未找到这次更新的回执")?;
    ensure!(
        matches!(
            queue.status.as_str(),
            "completed" | "partial" | "stopped" | "interrupted"
        ),
        "本批仍在处理，结束后可查看用量"
    );
    Ok(queue)
}

/// The local path needs neither the public price list nor any credential.
/// The only network path is opted into separately for this particular batch.
pub async fn usage(
    runtime: Arc<Runtime>,
    id: Option<String>,
    with_billing: bool,
) -> Result<UsageReport> {
    let rt = runtime.clone();
    let (prepared, lookup) = tokio::task::spawn_blocking(move || {
        let queue = read(&rt, id.as_deref())?;
        collect::prepare(&rt, queue, with_billing)
    })
    .await??;
    let rates = if with_billing && lookup.needed() {
        let rates = lookup.fetch().await;
        let id = prepared.queue.id.clone();
        let current = tokio::task::spawn_blocking(move || read(&runtime, Some(&id))).await??;
        ensure!(
            current.accounting == prepared.queue.accounting
                && serde_json::to_vec(&current)? == serde_json::to_vec(&prepared.queue)?,
            "队列回执已变化，请重新读取"
        );
        rates
    } else {
        gateway::Rates::default()
    };
    prepared.finish(&rates)
}
