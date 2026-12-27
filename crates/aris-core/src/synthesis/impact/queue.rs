//! A bounded queue over confirmed team refreshes in one workspace. A batch
//! never chooses new roles, accepts file paths, or launches unselected teams.
pub(crate) mod checkpoint;
pub(super) mod inbox;
mod ledger;
mod order;
use order::SourceOrder;
mod resume;
mod reviews;
use super::estimate::settlement::Scope;
pub use super::estimate::settlement::{
    usage, Counts, LaneUsage, TeamUsage, UsageReport, UsageSummary,
};
use crate::harness::RefreshOutcome;
pub use crate::project_memory::ReferenceKey as NoteVersion;
pub use inbox::{start_inbox, InboxRequest};
pub(super) use resume::inspect;
pub use resume::{preview_resume, resume, ResumeItem, ResumeModel, ResumePlan, ResumeRequest};
pub use reviews::{
    review_batches, review_delivery, review_usage, DeliverySnapshot, ReviewArtifact, ReviewBatch,
    ReviewBatches, ReviewDelivery, ReviewUsage, ReviewUsageBatch, ReviewUsageRequest,
    ReviewUsageTeam,
};
#[cfg(test)]
mod tests;

use super::{estimate, memory};
use crate::{harness::TeamStore, Runtime};
use anyhow::{ensure, Context, Result};
use ledger::Ledger;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs::File, sync::Arc, time::Duration};
use tokio::{
    sync::oneshot,
    task::{spawn_blocking, JoinSet},
};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub memory_id: String,
    pub latest_updated_at: String,
    pub revisions: Vec<estimate::Revision>,
    pub concurrency: usize,
    pub budget_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after_teams: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memories: Vec<NoteVersion>,
    #[serde(default = "initial_selection")]
    pub selected: bool,
    #[serde(default)]
    pub(crate) origin: Option<String>,
    pub team_id: String,
    pub name: String,
    pub revision: String,
    pub roles: usize,
    pub high_usd: Option<f64>,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Queue {
    // Saved only inside the project ledger, never returned by status/stop.
    #[serde(skip)]
    pub(super) accounting: std::collections::BTreeMap<String, Scope>,
    #[serde(skip)]
    reviews: Vec<reviews::Binding>,
    #[serde(default)]
    pub inbox: bool,
    #[serde(default)]
    pub resumed_from: Option<String>,
    pub id: String,
    pub workspace: String,
    pub memory_id: String,
    pub latest_updated_at: String,
    pub created_at: String,
    pub updated_at: String,
    pub status: String,
    pub concurrency: usize,
    pub budget_usd: Option<f64>,
    pub high_usd: Option<f64>,
    pub items: Vec<Item>,
}

fn initial_selection() -> bool {
    true
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

impl Request {
    fn validate(&self) -> Result<()> {
        ensure!(
            !self.memory_id.trim().is_empty() && !self.latest_updated_at.is_empty(),
            "请先核对当前记忆"
        );
        validate_request(&self.revisions, self.concurrency, self.budget_usd)
    }
}

fn validate_request(
    revisions: &[estimate::Revision],
    concurrency: usize,
    budget_usd: Option<f64>,
) -> Result<()> {
    ensure!((1..=4).contains(&concurrency), "并发团队数应为 1 至 4");
    ensure!(
        budget_usd.is_none_or(|n| n.is_finite() && n > 0.),
        "预估费用上限应为正数"
    );
    validate_selection(revisions)
}

pub(super) fn validate_selection(revisions: &[estimate::Revision]) -> Result<()> {
    ensure!(!revisions.is_empty(), "请选择至少一个团队");
    let mut ids = HashSet::new();
    for team in revisions {
        let id = uuid::Uuid::parse_str(&team.team_id).context("请重新预估所选团队")?;
        ensure!(
            team.revision.len() == 64 && team.revision.bytes().all(|b| b.is_ascii_hexdigit()),
            "请重新预估所选团队"
        );
        ensure!(ids.insert(id), "一个团队只能选择一次");
    }
    Ok(())
}

fn complete_high(totals: &estimate::Totals) -> Option<f64> {
    totals.high_usd.filter(|n| {
        totals.roles > 0 && totals.roles == totals.priced_roles && n.is_finite() && *n >= 0.
    })
}

fn check_budget(high: Option<f64>, limit: Option<f64>) -> Result<()> {
    if let Some(limit) = limit {
        let upper =
            high.context("所选角色的公开价不完整，请调整选择，或清空预估费用上限后再确认")?;
        // The same public prices can sum to 0.3 or 0.30000000000000004.
        ensure!(
            upper <= limit || upper - limit <= upper * 8. * f64::EPSILON,
            "最新预估上界 {} 超出预估费用上限，请重新估算后再确认",
            estimate::upper_usd(upper)
        );
    }
    Ok(())
}

impl Queue {
    fn from_report(
        report: estimate::Report,
        concurrency: usize,
        budget_usd: Option<f64>,
    ) -> Result<Self> {
        let high_usd = complete_high(&report.totals);
        check_budget(high_usd, budget_usd)?;
        let created_at = now();
        let (memory_id, latest_updated_at) = if report.inbox {
            ensure!(
                report.memory_id.is_none()
                    && report.latest_updated_at.is_none()
                    && !report.teams.is_empty()
                    && report.teams.iter().all(|t| !t.memories.is_empty()),
                "请重新核对待审中心的团队和记忆"
            );
            (String::new(), String::new())
        } else {
            (
                report.memory_id.context("缺少记忆编号")?,
                report.latest_updated_at.context("缺少记忆版本")?,
            )
        };
        Ok(Self {
            reviews: vec![],
            accounting: report
                .teams
                .iter()
                .map(|team| (team.team_id.clone(), Scope::new(team)))
                .collect(),
            inbox: report.inbox,
            resumed_from: None,
            id: uuid::Uuid::new_v4().to_string(),
            workspace: report.workspace,
            memory_id,
            latest_updated_at,
            updated_at: created_at.clone(),
            created_at,
            status: "running".into(),
            concurrency,
            budget_usd,
            high_usd,
            items: report
                .teams
                .into_iter()
                .map(|t| Item {
                    after_teams: t.after_teams,
                    memories: t.memories,
                    selected: true,
                    origin: Some(t.revision.clone()),
                    team_id: t.team_id,
                    name: t.name,
                    revision: t.revision,
                    roles: t.totals.roles,
                    high_usd: complete_high(&t.totals),
                    status: "pending".into(),
                    message: String::new(),
                })
                .collect(),
        })
    }

    fn live(&self) -> bool {
        matches!(self.status.as_str(), "running" | "stopping")
    }

    fn interrupt(&mut self) {
        self.status = "interrupted".into();
        for item in &mut self.items {
            match item.status.as_str() {
                "pending" => item.message = "队列中断，未派发".into(),
                "running" => item.message = "队列中断，请到原团队核对进度".into(),
                _ => continue,
            }
            item.status = "interrupted".into();
        }
    }

    fn stop_pending(&mut self) {
        self.status = "stopping".into();
        for item in &mut self.items {
            if item.status == "pending" {
                item.status = "cancelled".into();
                item.message = "已停止后续派发".into();
            }
        }
    }

    fn finish(&mut self) {
        self.status = if self.status == "stopping" {
            "stopped"
        } else if self
            .items
            .iter()
            .all(|i| !i.selected || i.status == "completed")
        {
            "completed"
        } else {
            "partial"
        }
        .into();
    }
}

pub fn status(rt: &Runtime) -> Result<Option<Queue>> {
    Ledger::new(rt).query(None, false)
}

/// A prior batch is a receipt only. Only the current batch can be stopped
/// or used as the source for a continuation.
pub fn status_for(rt: &Runtime, id: &str) -> Result<Option<Queue>> {
    Ledger::new(rt).query(Some(id), false)
}

pub fn stop(rt: &Runtime, id: &str) -> Result<Queue> {
    Ledger::new(rt)
        .query(Some(id), true)?
        .context("本项目没有更新队列")
}

/// CLI owners stay alive through the last controller's finalization.
pub async fn wait(rt: &Runtime, id: &str) -> Result<Queue> {
    let ledger = Ledger::new(rt);
    loop {
        let reader = ledger.clone();
        let target = id.to_owned();
        let queue = spawn_blocking(move || reader.query(Some(&target), false))
            .await??
            .context("本项目未找到这次更新的回执")?;
        if !queue.live() {
            return Ok(queue);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Check the entire selection before saving a queue or waking any worker.
/// Reuse the official public quote path; never request authenticated logs.
pub async fn start(rt: Arc<Runtime>, request: Request) -> Result<Queue> {
    request.validate()?;
    let target = estimate::Target::Selected {
        id: request.memory_id,
        latest_updated_at: request.latest_updated_at,
        revisions: request.revisions,
    };
    start_selected(rt, target, request.concurrency, request.budget_usd).await
}

async fn start_selected(
    rt: Arc<Runtime>,
    target: estimate::Target,
    concurrency: usize,
    budget_usd: Option<f64>,
) -> Result<Queue> {
    let ledger = Ledger::new(&rt);
    let owner = ledger.clone();
    let lease = spawn_blocking(move || owner.acquire()).await??;
    let report = estimate::run(rt.clone(), target, false).await?;
    let queue = Queue::from_report(report, concurrency, budget_usd)?;
    launch(rt, ledger, lease, queue).await
}

/// Review requests are preconditions on the user's initial selection, not
/// additional model instructions. Only opaque references enter the ledger.
pub async fn start_accepted(
    rt: Arc<Runtime>,
    request: InboxRequest,
    accepted: Vec<crate::memory_sync::AcceptedReview>,
) -> Result<Queue> {
    validate_request(&request.revisions, request.concurrency, request.budget_usd)?;
    let ledger = Ledger::new(&rt);
    let owner = ledger.clone();
    let lease = spawn_blocking(move || owner.acquire()).await??;
    let (report, plan) =
        crate::memory_sync::quote_accepted(rt.clone(), accepted.clone(), request.revisions, false)
            .await?;
    let owner = rt.clone();
    let queue = spawn_blocking(move || -> Result<_> {
        let bindings = reviews::bind(&owner, &report, &plan)?;
        let mut queue = Queue::from_report(report, request.concurrency, request.budget_usd)?;
        queue.reviews = bindings;
        Ok(queue)
    })
    .await??;
    commit_queue(rt, ledger, lease, queue, Some(accepted)).await
}

async fn launch(rt: Arc<Runtime>, ledger: Ledger, lease: File, queue: Queue) -> Result<Queue> {
    commit_queue(rt, ledger, lease, queue, None).await
}

async fn commit_queue(
    rt: Arc<Runtime>,
    ledger: Ledger,
    lease: File,
    queue: Queue,
    accepted: Option<Vec<crate::memory_sync::AcceptedReview>>,
) -> Result<Queue> {
    // Keep the initial commit and task launch together even if the caller's
    // connection closes while the commit is in the blocking pool.
    spawn_blocking(move || {
        let mut driver = Driver::new(rt, ledger, lease, queue)?;
        {
            let tx = driver.ledger.transaction()?;
            let _guard = accepted
                .as_deref()
                .map(|items| crate::memory_sync::lock_accepted(&driver.rt, items))
                .transpose()?;
            tx.begin(&mut driver.queue)?;
        }
        let result = driver.queue.clone();
        tokio::spawn(async move {
            if let Err(err) = driver.run().await {
                tracing::warn!(%err,"refresh queue interrupted");
            }
        });
        Ok(result)
    })
    .await?
}

struct Driver {
    rt: Arc<Runtime>,
    ledger: Ledger,
    _lease: File,
    queue: Queue,
    files: Vec<Vec<String>>,
    sources: SourceOrder,
}

enum Step {
    Started(usize, oneshot::Receiver<RefreshOutcome>),
    Skipped,
    Wait,
    Finished,
}

fn current_note(rt: &Runtime, queue: &Queue) -> Result<bool> {
    // An inbox batch has separate preconditions for each team. A changed
    // input for one team must not invalidate unrelated pending work.
    if queue.inbox {
        return Ok(queue.memory_id.is_empty()
            && queue.latest_updated_at.is_empty()
            && !queue.items.is_empty()
            && queue.items.iter().all(|i| !i.memories.is_empty()));
    }
    Ok(
        memory::timestamp(rt.project_memory.delivery_head(&queue.memory_id)?.1)
            == queue.latest_updated_at,
    )
}

impl Driver {
    fn new(rt: Arc<Runtime>, ledger: Ledger, lease: File, queue: Queue) -> Result<Self> {
        ensure!(current_note(&rt, &queue)?, "项目记忆已更新，请重新预估");
        let sources = SourceOrder::new(&queue.items)?;
        let files = queue
            .items
            .iter()
            .map(|item| {
                if !item.selected {
                    return Ok(vec![]);
                }
                let team = rt.teams.read(&item.team_id)?;
                Ok(TeamStore::artifact_names(&team))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            rt,
            ledger,
            _lease: lease,
            queue,
            files,
            sources,
        })
    }

    fn next(&self) -> Option<usize> {
        let mut busy = HashSet::new();
        let mut running = 0;
        for (i, item) in self.queue.items.iter().enumerate() {
            if item.status == "running" {
                running += 1;
                busy.extend(&self.files[i]);
            }
        }
        if running >= self.queue.concurrency {
            return None;
        }
        for (i, item) in self.queue.items.iter().enumerate() {
            if !item.selected || item.status != "pending" {
                continue;
            }
            // A waiting consumer must not reserve paths that its publisher
            // needs. Independent teams may still use the available slots.
            if self.sources.waiting(&self.queue.items, i) {
                continue;
            }
            if !self.files[i].iter().any(|name| busy.contains(name)) {
                return Some(i);
            }
            // Preserve relative order for shared paths while letting an
            // unrelated team use the available slot.
            busy.extend(&self.files[i]);
        }
        None
    }

    fn step(&mut self) -> Result<Step> {
        // Serialize claiming *one* new team with stop(). Never hold this
        // transaction over network I/O or while a controller is working.
        let tx = self.ledger.transaction()?;
        let saved = tx
            .read()?
            .filter(|q| q.id == self.queue.id && q.live())
            .context("更新队列状态已改变")?;
        if saved.status == "stopping" {
            self.queue.stop_pending()
        }
        // Resolve failures before selecting another team. Propagate skips
        // even if the confirmed order is the reverse of the read chain.
        self.sources.skip_blocked(&mut self.queue.items);
        let Some(index) = self.next() else {
            let active = self.queue.items.iter().any(|item| item.status == "running");
            if !active {
                self.queue.finish()
            }
            tx.write(&mut self.queue)?;
            if !active {
                // Readers may start the next batch as soon as they see the
                // terminal record. Drop ownership under the same state lock.
                fs2::FileExt::unlock(&self._lease)?;
            }
            return Ok(if active { Step::Wait } else { Step::Finished });
        };
        if !matches!(current_note(&self.rt, &self.queue), Ok(true)) {
            for item in &mut self.queue.items {
                if item.status == "pending" {
                    item.status = "skipped".into();
                    item.message = "记忆已更新或移除，请重新核对".into();
                }
            }
            tx.write(&mut self.queue)?;
            return Ok(Step::Skipped);
        }
        // Commit the claim first. An unexpected exit can leave an uncertain
        // claim, but never causes a second dispatch on restart.
        self.queue.items[index].status = "running".into();
        if let Some(scope) = self
            .queue
            .accounting
            .get_mut(&self.queue.items[index].team_id)
        {
            scope.turns = None;
        }
        tx.write(&mut self.queue)?;
        let item = &self.queue.items[index];
        match self.rt.teams.refresh_tracked(
            self.rt.clone(),
            &item.team_id,
            &item.revision,
            Some(self.queue.ticket(item)),
        ) {
            Ok((_, rx)) => Ok(Step::Started(index, rx)),
            Err(err) => {
                let item = &mut self.queue.items[index];
                if let Some(scope) = self.queue.accounting.get_mut(&item.team_id) {
                    scope.turns = Some(vec![]);
                }
                item.status = "skipped".into();
                item.message = skip_reason(&err).into();
                tx.write(&mut self.queue)?;
                Ok(Step::Skipped)
            }
        }
    }

    fn completed(&mut self, index: usize, outcome: String) {
        let item = &mut self.queue.items[index];
        let (status, message) = match outcome.as_str() {
            "completed" => ("completed", ""),
            "waiting_input" => ("waiting_input", "请到原团队补充信息后继续"),
            "cancelled" => ("cancelled", "团队已取消"),
            "failed" => ("failed", "请到原团队查看失败原因"),
            _ => ("interrupted", "未收到结束回执，请到原团队核对"),
        };
        item.status = status.into();
        item.message = message.into();
    }

    async fn run(mut self) -> Result<()> {
        let mut active = JoinSet::new();
        loop {
            let (driver, action) = spawn_blocking(move || {
                let action = self.step();
                (self, action)
            })
            .await?;
            self = driver;
            match action {
                Ok(Step::Started(i, rx)) => {
                    active.spawn(async move { (i, rx.await.ok()) });
                }
                Ok(Step::Wait) => {
                    let (i, outcome) = active.join_next().await.context("缺少团队运行回执")??;
                    let status = if let Some(outcome) = outcome {
                        if let Some(scope) =
                            self.queue.accounting.get_mut(&self.queue.items[i].team_id)
                        {
                            scope.turns = Some(outcome.turns);
                        }
                        outcome.status
                    } else {
                        "interrupted".into()
                    };
                    self.completed(i, status);
                    if !self.queue.reviews.is_empty() {
                        self = spawn_blocking(move || {
                            reviews::settle(&self.rt, &mut self.queue, i);
                            self
                        })
                        .await?;
                    }
                }
                Ok(Step::Skipped) => (),
                Ok(Step::Finished) => return Ok(()),
                Err(e) => {
                    // A progress write failed. Keep ownership until already
                    // started teams release their files; dispatch nothing else.
                    while active.join_next().await.is_some() {}
                    return Err(e);
                }
            }
        }
    }
}

// Queue summaries can outlive the original model profile. Persist actionable
// categories, never arbitrary errors, provider bodies or credential names.
fn skip_reason(err: &anyhow::Error) -> &'static str {
    let error = err.to_string();
    if error.contains("Another workflow") || error.contains("already running") {
        "团队或交付文件正被其他任务使用，请稍后重新核对"
    } else if error.contains("任务预算") {
        "请到原团队核对任务预算，调整后重新检查更新计划"
    } else if error.contains("KEI") || error.contains("profile") {
        "模型或凭据不可用，请检查 KEI 模型配置"
    } else if error.contains("变化") || error.contains("归档") {
        "交付、角色或任务状态已变化，请重新核对"
    } else {
        "未通过派工检查，请在原团队核对文件和模型"
    }
}
