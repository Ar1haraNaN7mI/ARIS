//! A per-project lease covers one request, including settlement. The ordinary
//! note lock is released during evidence collection and while KEI responds.
use super::{
    evidence::{self, Evidence},
    model, Record, Review, State, Status, FILE,
};
use crate::{scheduler::TaskScheduler, synthesis::impact::memory_updates, Runtime};
use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use fs2::FileExt;
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    sync::{Arc, OnceLock},
    time::Duration,
};

pub(crate) async fn poll(scheduler: &TaskScheduler) {
    let mut ticks = tokio::time::interval(Duration::from_secs(10));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        ticks.tick().await;
        for rt in scheduler.loaded_projects() {
            if rt.config.agent.scheduler_enabled && rt.can_organize_memory() {
                if let Err(err) = run(rt).await {
                    tracing::warn!(error = %err, "memory recheck unavailable");
                }
            }
        }
    }
}

async fn run(rt: Arc<Runtime>) -> Result<()> {
    let local = rt.clone();
    let Some(Job { claim, prepared }) =
        tokio::task::spawn_blocking(move || prepare_next(&local)).await??
    else {
        return Ok(());
    };
    let permit = claim.clone();
    let host = rt.clone();
    let result = model::review(&rt, prepared, move || permit.admit(&host)).await;
    tokio::task::spawn_blocking(move || settle(&rt, claim, result)).await?
}

pub(super) struct Job {
    pub(super) claim: Arc<Claim>,
    pub(super) prepared: model::Prepared,
}

#[cfg(test)]
pub(super) fn plan(rt: &Runtime) -> Result<Option<Job>> {
    Ok(prepare_next(rt)?.filter(|job| job.claim.admit(rt)))
}

pub(super) struct Claim {
    _lease: File,
    sources: BTreeMap<String, evidence::Source>,
    id: String,
    version: u64,
    generation: u64,
    reserve_usd: f64,
    // Unset if the HTTP client never reached its attempt gate. An explicit
    // rejection, including a local budget block, already has its own state.
    attempt: OnceLock<Option<NaiveDate>>,
}

impl Claim {
    // Called by the single-use transport gate after building the request.
    // A cancelled background scan can never reserve or send anything.
    pub(super) fn admit(&self, rt: &Runtime) -> bool {
        let day = match record(
            rt,
            self.generation,
            &self.id,
            self.version,
            Decision::Request(self.reserve_usd),
        ) {
            Ok(day) => day,
            Err(err) => {
                tracing::warn!(error = %err, "memory recheck reservation failed");
                None
            }
        };
        self.attempt.set(day).is_ok() && day.is_some()
    }
}

struct Batch {
    generation: u64,
    profile: String,
    model: String,
    due: Vec<(String, u64)>,
}

fn due(rt: &Runtime, now: DateTime<Utc>) -> Result<Option<Batch>> {
    let memory = &rt.project_memory;
    let _lock = memory.lock_notes()?;
    let mut state = State::read(memory)?;
    // An exclusive worker lease proves that no caller can settle a leftover
    // attempt. Keep its reservation, even if we lost the response on shutdown.
    let mut changed = false;
    for record in state.watched.values_mut().filter_map(|w| w.record.as_mut()) {
        if record.status == Status::Reviewing {
            record.status = Status::Failed;
            record.reason = Some("上次复核中断，保留预留金额。同一版本不会自动重复请求。".into());
            changed = true;
        }
    }
    if changed {
        state.write(memory)?;
    }
    if state.paused || state.watched.is_empty() {
        return Ok(None);
    }
    let mut due = Vec::new();
    for note in memory.sync_notes_locked()? {
        let Some(watch) = state.watched.get(&note.id) else {
            continue;
        };
        if note.version <= watch.after {
            continue;
        }
        if let Some(record) = watch.record.as_ref().filter(|r| r.version == note.version) {
            if record.status != Status::Blocked || record.retry_after.is_none_or(|at| at > now) {
                continue;
            }
        }
        due.push((note.id, note.version));
    }
    Ok(Some(Batch {
        generation: state.generation,
        profile: state.profile_id.context("未绑定复核档案")?,
        model: state.model.context("未绑定复核模型")?,
        due,
    }))
}

enum Decision {
    Skip(&'static str),
    Block(String),
    Request(f64),
}

pub(super) fn prepare_next(rt: &Runtime) -> Result<Option<Job>> {
    let home = rt.project_memory.home();
    if !home.join(FILE).try_exists()? || !rt.can_organize_memory() {
        return Ok(None);
    }
    let lease = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join("memory-rechecks.lock"))?;
    match lease.try_lock_exclusive() {
        Ok(()) => (),
        Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
            return Ok(None)
        }
        Err(e) => return Err(e.into()),
    }
    let Some(batch) = due(rt, Utc::now())? else {
        return Ok(None);
    };
    if batch.due.is_empty() {
        return Ok(None);
    }
    // Don't scan sessions and deliveries on idle ticks. One stable index can
    // serve all locally blocked or skipped heads before the first request.
    let updates = memory_updates(rt);
    for (id, version) in batch.due {
        let evidence = updates
            .as_ref()
            .ok()
            .and_then(|u| evidence::collect(rt, u, &id, version).ok());
        let decision = match evidence {
            Some(Evidence::Skipped(reason)) => Decision::Skip(reason),
            Some(Evidence::Deferred(reason)) => Decision::Block(reason.to_owned()),
            None => Decision::Block("部分复核依据暂时无法读取，稍后重新检查".into()),
            Some(Evidence::Ready(packet)) => {
                match model::prepare(rt, &batch.profile, &batch.model, &packet.body) {
                    Ok(prepared) => {
                        return Ok(Some(Job {
                            claim: Arc::new(Claim {
                                _lease: lease,
                                sources: packet.sources,
                                id,
                                version,
                                generation: batch.generation,
                                reserve_usd: prepared.reserve_usd,
                                attempt: OnceLock::new(),
                            }),
                            prepared,
                        }))
                    }
                    Err(e) => Decision::Block(e.to_string()),
                }
            }
        };
        record(rt, batch.generation, &id, version, decision)?;
    }
    Ok(None)
}

fn record(
    rt: &Runtime,
    generation: u64,
    id: &str,
    version: u64,
    decision: Decision,
) -> Result<Option<NaiveDate>> {
    let memory = &rt.project_memory;
    let _lock = memory.lock_notes()?;
    let mut state = State::read(memory)?;
    let Some(watch) = state.watched.get_mut(id) else {
        return Ok(None);
    };
    if state.generation != generation
        || state.paused
        || !rt.can_organize_memory()
        || version <= watch.after
        || watch
            .record
            .as_ref()
            .is_some_and(|r| r.version == version && r.status != Status::Blocked)
    {
        return Ok(None);
    }
    let (head, _, deleted) = memory.delivery_head(id)?;
    if head != version || deleted || !memory.active_turns(id).is_empty() {
        return Ok(None);
    }
    let now = Utc::now();
    let mut row = Record {
        version,
        status: Status::Blocked,
        reason: None,
        result: None,
        retry_after: Some(now + chrono::Duration::minutes(1)),
        bindings: BTreeMap::new(),
    };
    let mut request = None;
    match decision {
        Decision::Skip(reason) => {
            row.status = Status::Skipped;
            row.reason = Some(reason.to_owned());
            row.retry_after = None;
        }
        Decision::Block(reason) => row.reason = Some(reason),
        Decision::Request(reserve) => {
            let cap = state.budget_usd.context("缺少复核预算")?;
            anyhow::ensure!(
                reserve.is_finite() && reserve >= 0.0 && cap.is_finite() && cap > 0.0,
                "复核金额无效，已停止派发"
            );
            if state.spent_usd + reserve > cap {
                let remaining = (cap - state.spent_usd).max(0.0);
                row.reason = Some(format!("本次需预留 ${reserve:.6}，今日剩余 ${remaining:.6}。可调整预算或等待 UTC 次日。"));
                row.retry_after = state
                    .day
                    .succ_opt()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .map(|t| t.and_utc());
            } else {
                state.spent_usd += reserve;
                row.status = Status::Reviewing;
                row.retry_after = None;
                row.result = Some(Review {
                    version,
                    at: now,
                    report: None,
                    summary: None,
                    checks: Vec::new(),
                    decisions: Vec::new(),
                    model: state.model.clone().context("未绑定复核模型")?,
                    returned_model: None,
                    input_tokens: None,
                    output_tokens: None,
                    estimated_usd: reserve,
                    reserved: true,
                });
                request = Some(state.day);
            }
        }
    }
    watch.record = Some(row);
    state.write(memory)?;
    Ok(request)
}

pub(super) fn settle(rt: &Runtime, claim: Arc<Claim>, outcome: model::Outcome) -> Result<()> {
    let day = match claim.attempt.get() {
        Some(Some(day)) => *day,
        Some(None) => return Ok(()),
        None => {
            let reason = outcome
                .error
                .unwrap_or_else(|| "请求尚未发送，稍后重新检查".into());
            record(
                rt,
                claim.generation,
                &claim.id,
                claim.version,
                Decision::Block(reason),
            )?;
            return Ok(());
        }
    };
    let memory = &rt.project_memory;
    let _lock = memory.lock_notes()?;
    let mut state = State::read(memory)?;
    let Some(record) = state
        .watched
        .get_mut(&claim.id)
        .and_then(|w| w.record.as_mut())
        .filter(|r| r.status == Status::Reviewing && r.version == claim.version)
    else {
        // Deleted/withdrawn in flight. The reservation remains and no note
        // content is restored from the in-flight request.
        return Ok(());
    };
    let review = record.result.as_mut().context("缺少复核预留记录")?;
    // Only the transport's explicit local rejection proves that no request
    // left this machine. Timeouts and missing receipts retain the reservation.
    if outcome.not_dispatched {
        if state.day == day {
            state.spent_usd = (state.spent_usd - review.estimated_usd).max(0.0);
        }
        record.result = None;
        record.status = Status::Blocked;
        record.reason = Some("本地请求构建失败，未发送至 KEI，稍后重新检查".into());
        record.retry_after = Some(Utc::now() + chrono::Duration::minutes(1));
        return state.write(memory);
    }
    if let Some(price) = outcome.estimated_usd.filter(|v| v.is_finite() && *v >= 0.0) {
        if state.day == day {
            state.spent_usd = (state.spent_usd - review.estimated_usd).max(0.0) + price;
        }
        review.estimated_usd = price;
        review.reserved = false;
    }
    review.at = Utc::now();
    review.returned_model = outcome.returned_model;
    review.input_tokens = outcome.input_tokens;
    review.output_tokens = outcome.output_tokens;
    if let (Some(report), None) = (outcome.report, outcome.error.as_ref()) {
        if let Some((checks, bindings)) = super::checks::bind(report.checks, &claim.sources) {
            record.status = Status::Complete;
            review.report = Some(report.text);
            review.summary = Some(report.summary);
            review.checks = checks;
            record.bindings = bindings;
        } else {
            record.status = Status::Failed;
            record.reason = Some("复核建议与本地依据不匹配，请核对更新中心。".into());
        }
    } else {
        record.status = Status::Failed;
        record.reason = Some(outcome.error.unwrap_or_else(|| "没有可用的复核结果".into()));
    }
    state.write(memory)
}
