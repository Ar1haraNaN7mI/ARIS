//! A short project lock protects read-modify-write. Each in-flight request
//! holds its own OS lease, never the project lock, while awaiting the network.
//! Persistent fields are counters and opaque IDs only.
use super::{Cycle, Limits, ProjectBudget};
use crate::{settings::atomic_write, Runtime};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::ErrorKind,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone)]
pub(super) struct Store {
    dir: PathBuf,
    workspace: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    revision: Option<Uuid>,
    cycle: Cycle,
    current: Option<Period>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Period {
    limits: Limits,
    started_at: DateTime<Utc>,
    resets_at: Option<DateTime<Utc>>,
    settled: u64,
    tokens: u64,
    unknown_tokens: u64,
    usd_high: f64,
    unpriced: u64,
    active: BTreeMap<Uuid, Reservation>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reservation {
    pub tokens: u64,
    pub usd: f64,
}

#[derive(Default)]
pub(super) struct Charge {
    pub tokens: Option<u64>,
    pub usd: Option<f64>,
}

impl Period {
    fn new(limits: Limits, started_at: DateTime<Utc>, cycle: Cycle) -> Self {
        Self {
            limits,
            started_at,
            resets_at: cycle.period(started_at).1,
            settled: 0,
            tokens: 0,
            unknown_tokens: 0,
            usd_high: 0.,
            unpriced: 0,
            active: BTreeMap::new(),
        }
    }

    fn commit(&mut self, charge: Charge) -> Result<()> {
        self.settled = self.settled.checked_add(1).context("项目请求数无效")?;
        if let Some(tokens) = charge.tokens.and_then(|n| n.checked_add(self.tokens)) {
            self.tokens = tokens;
        } else {
            self.unknown_tokens += 1;
        }
        if let Some(total) = charge
            .usd
            .map(|v| v + self.usd_high)
            .filter(|n| n.is_finite())
        {
            self.usd_high = total;
        } else {
            self.unpriced += 1;
        }
        Ok(())
    }
}

impl State {
    fn refresh(&mut self, dir: &Path, now: DateTime<Utc>, cleanup: bool) -> Result<()> {
        let Some(period) = self.current.as_mut() else {
            return Ok(());
        };
        period.limits.validate()?;
        ensure!(
            self.revision.is_some()
                && (self.cycle == Cycle::Manual) == period.resets_at.is_none()
                && period.resets_at.is_none_or(|end| end > period.started_at)
                && period.usd_high.is_finite()
                && period.usd_high >= 0.
                && period.unpriced <= period.settled
                && period.unknown_tokens <= period.settled,
            "项目预算记录异常，请检查本机数据"
        );
        let mut abandoned = vec![];
        for (&id, hold) in &period.active {
            ensure!(hold.usd.is_finite() && hold.usd >= 0., "项目预算预留异常");
            if !Lease::live(dir, id)? {
                abandoned.push(id);
            }
        }
        for id in abandoned {
            period.active.remove(&id);
            // An exited process cannot prove that no request was made.
            period.commit(Charge::default())?;
            if cleanup {
                let _ = fs::remove_file(Lease::path(dir, id));
            }
        }
        if period.resets_at.is_some_and(|end| now >= end) {
            // The request belongs to the UTC period in which it was sent.
            // A later settlement cannot consume a new period's allowance.
            *period = Period::new(period.limits.clone(), self.cycle.period(now).0, self.cycle);
        }
        Ok(())
    }

    fn view(&self, workspace: &str) -> Result<ProjectBudget> {
        let mut status = ProjectBudget {
            workspace: workspace.to_owned(),
            revision: self.revision.map(|id| id.to_string()),
            cycle: self.cycle,
            ..Default::default()
        };
        if let Some(p) = &self.current {
            status.limits = Some(p.limits.clone());
            status.started_at = Some(p.started_at);
            status.resets_at = p.resets_at;
            status.in_flight = p.active.len() as u64;
            status.requests = p
                .settled
                .checked_add(status.in_flight)
                .context("项目请求数无效")?;
            status.tokens = p.tokens;
            status.unknown_tokens = p.unknown_tokens;
            status.usd_high = p.usd_high;
            status.unpriced = p.unpriced;
            for hold in p.active.values() {
                status.reserved_tokens = status.reserved_tokens.saturating_add(hold.tokens);
                status.reserved_usd += hold.usd;
            }
            ensure!(status.reserved_usd.is_finite(), "项目预算预留异常");
            status.blocked = status.reason().map(str::to_owned);
        }
        Ok(status)
    }
}

impl Store {
    pub(super) fn new(rt: &Runtime) -> Self {
        Self {
            dir: rt.project_memory.home().join("budget"),
            workspace: rt.workspace_root.to_string_lossy().into_owned(),
        }
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join("period.json")
    }

    fn exists(&self) -> Result<bool> {
        self.state_path()
            .try_exists()
            .context("无法检查项目预算设置")
    }

    fn access<T>(
        &self,
        write: bool,
        change: impl FnOnce(&mut State, DateTime<Utc>) -> Result<T>,
    ) -> Result<T> {
        if write {
            fs::create_dir_all(&self.dir)?;
        }
        let lock = OpenOptions::new()
            .create(write)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.dir.join("period.lock"))?;
        lock.lock_exclusive()?;
        let mut state: State = match fs::read(self.state_path()) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("项目预算记录无法解析")?,
            Err(e) if e.kind() == ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e.into()),
        };
        let was_active = state.current.is_some();
        let now = Utc::now();
        state.refresh(&self.dir, now, write)?;
        let result = change(&mut state, now)?;
        // After a user turns the budget off, keep its CAS token but do not
        // rewrite the disabled record on every unmetered project request.
        if write && (was_active || state.current.is_some()) {
            atomic_write(&self.state_path(), &serde_json::to_vec(&state)?)?;
        }
        Ok(result)
    }

    pub(super) fn read(&self) -> Result<ProjectBudget> {
        if !self.exists()? {
            return State::default().view(&self.workspace);
        }
        self.access(false, |state, _| state.view(&self.workspace))
    }

    /// Only the scheduler needs the IDs. Keep them out of public budget
    /// snapshots and match them to the exact same period as the balance.
    pub(super) fn dispatch(&self) -> Result<super::DispatchBalance> {
        let snapshot = |state: &State| -> Result<_> {
            let view = state.view(&self.workspace)?;
            let holds = state
                .current
                .iter()
                .flat_map(|p| &p.active)
                .map(|(id, hold)| (*id, (hold.tokens, hold.usd)))
                .collect();
            Ok(super::DispatchBalance { view, holds })
        };
        if !self.exists()? {
            return snapshot(&State::default());
        }
        self.access(false, |state, _| snapshot(state))
    }

    pub(super) fn configure(
        &self,
        expected: Option<&str>,
        limits: Option<Limits>,
        cycle: Cycle,
    ) -> Result<ProjectBudget> {
        self.access(true, |state, now| {
            ensure!(
                state.revision.map(|id| id.to_string()).as_deref() == expected,
                "项目预算已被修改，请刷新后再保存"
            );
            match (&mut state.current, limits) {
                (Some(p), Some(limits)) => {
                    p.limits = limits;
                    if state.cycle != cycle {
                        p.resets_at = cycle.period(now).1;
                    }
                }
                (None, Some(limits)) => state.current = Some(Period::new(limits, now, cycle)),
                (Some(p), None) => {
                    ensure!(
                        p.active.is_empty(),
                        "请等项目中已发出的请求结算后再关闭预算"
                    );
                    state.current = None;
                }
                (None, None) => return state.view(&self.workspace),
            }
            state.cycle = cycle;
            state.revision = Some(Uuid::new_v4());
            state.view(&self.workspace)
        })
    }

    pub(super) fn reserve(
        &self,
        quote: impl FnOnce(&ProjectBudget) -> Result<Reservation>,
    ) -> Result<Option<Lease>> {
        // The default, never-configured path creates no files or directories.
        if !self.exists()? {
            return Ok(None);
        }
        self.access(true, |state, _| {
            if state.current.is_none() {
                return Ok(None);
            }
            let status = state.view(&self.workspace)?;
            status.ensure_available()?;
            let reservation = quote(&status)?;
            let lease = Lease::create(&self.dir)?;
            state
                .current
                .as_mut()
                .expect("checked")
                .active
                .insert(lease.id, reservation);
            Ok(Some(lease))
        })
    }

    pub(super) fn settle(&self, lease: &Lease, charge: Option<Charge>) -> Result<()> {
        self.access(true, |state, _| {
            if let Some(p) = &mut state.current {
                if p.active.remove(&lease.id).is_some() {
                    if let Some(charge) = charge {
                        p.commit(charge)?;
                    }
                }
            }
            Ok(())
        })
    }
}

pub(super) struct Lease {
    pub(super) id: Uuid,
    path: PathBuf,
    file: Option<File>,
}

impl Lease {
    fn path(dir: &Path, id: Uuid) -> PathBuf {
        dir.join(format!("{id}.lease"))
    }

    fn create(dir: &Path) -> Result<Self> {
        let id = Uuid::new_v4();
        let path = Self::path(dir, id);
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)?;
        file.lock_exclusive()?;
        Ok(Self {
            id,
            path,
            file: Some(file),
        })
    }

    fn live(dir: &Path, id: Uuid) -> Result<bool> {
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .open(Self::path(dir, id))
        {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        match file.try_lock_exclusive() {
            Ok(()) => Ok(false),
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(true),
            Err(e) => Err(e.into()),
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}
