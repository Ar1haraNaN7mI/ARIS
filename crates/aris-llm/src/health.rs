//! Passive circuit breakers for explicitly configured KEI routes.
//! A healthy call never writes. Only incidents are stored under the ARIS
//! home, indexed by the same opaque route identity as provider replay.
use crate::LlmConfig;
use chrono::{DateTime, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KeiHealthState {
    Cooldown,
    ProbeReady,
    Probing,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum KeiFailure {
    RateLimit,
    Timeout,
    Connection,
    ServerError,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeiHealth {
    pub state: KeiHealthState,
    pub reason: KeiFailure,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    pub failures: u32,
    pub retry_after_secs: u64,
    pub last_failure_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkippedRoute {
    pub model: String,
    #[serde(flatten)]
    pub health: KeiHealth,
}

fn now() -> i64 {
    Utc::now().timestamp_millis()
}

fn retry_ms(value: Option<&str>, at: i64) -> i64 {
    let Some(raw) = value.map(str::trim) else {
        return 0;
    };
    if let Ok(seconds) = raw.parse::<u64>() {
        return seconds.min(86_400) as i64 * 1000;
    }
    DateTime::parse_from_rfc2822(raw)
        .map(|stamp| stamp.timestamp_millis().saturating_sub(at).clamp(0, DAY_MS))
        .unwrap_or_default()
}

#[derive(Serialize, Deserialize)]
struct Incident {
    generation: Uuid,
    reason: KeiFailure,
    status: Option<u16>,
    failures: u32,
    at: i64,
    until: i64,
}

impl Incident {
    fn active(&self, at: i64) -> bool {
        // Retire old incidents even when a model has not been selected again.
        // Discard future/implausible timestamps after clock corrections.
        self.at <= at.saturating_add(60_000)
            && self.until >= self.at
            && self.until <= self.at.saturating_add(DAY_MS)
            && at < self.until.saturating_add(DAY_MS)
    }

    fn lease_path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("probe-{}.lock", self.generation))
    }

    fn status(&self, at: i64, state: KeiHealthState) -> KeiHealth {
        KeiHealth {
            state,
            reason: self.reason,
            http_status: self.status,
            failures: self.failures,
            last_failure_at_ms: self.at,
            retry_after_secs: (self.until.saturating_sub(at).max(0) as u64).div_ceil(1000),
        }
    }

    fn view(&self, dir: &Path, at: i64) -> KeiHealth {
        let state = if self.until > at {
            KeiHealthState::Cooldown
        } else if File::open(self.lease_path(dir))
            .is_ok_and(|f| FileExt::try_lock_shared(&f).is_err())
        {
            KeiHealthState::Probing
        } else {
            KeiHealthState::ProbeReady
        };
        self.status(at, state)
    }
}

type Entries = BTreeMap<String, Incident>;

fn load(dir: &Path) -> io::Result<Entries> {
    match fs::read(dir.join("active.json")) {
        Ok(data) => Ok(serde_json::from_slice(&data).unwrap_or_default()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Entries::new()),
        Err(e) => Err(e),
    }
}

fn lock_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

// Hold the registry lock only for short local transactions. The per-incident
// probe lock is independent and released by the OS even if a process exits.
fn update<T>(dir: &Path, at: i64, edit: impl FnOnce(&mut Entries) -> (T, bool)) -> io::Result<T> {
    fs::create_dir_all(dir)?;
    let guard = lock_file(&dir.join("registry.lock"))?;
    FileExt::lock_exclusive(&guard)?;
    let mut rows = load(dir)?;
    let previous: Vec<_> = rows.values().map(|r| r.generation).collect();
    rows.retain(|_, r| r.active(at));
    let (value, changed) = edit(&mut rows);
    if changed || rows.len() != previous.len() {
        let temp = dir.join(format!("{}.tmp", Uuid::new_v4()));
        let mut file = File::create_new(&temp)?;
        let result = (|| -> io::Result<()> {
            file.write_all(&serde_json::to_vec(&rows)?)?;
            drop(file);
            fs::rename(&temp, dir.join("active.json"))
        })();
        if let Err(e) = result {
            let _ = fs::remove_file(temp);
            return Err(e);
        }
        let active: std::collections::HashSet<_> = rows.values().map(|r| r.generation).collect();
        for id in previous {
            if !active.contains(&id) {
                let _ = fs::remove_file(dir.join(format!("probe-{id}.lock")));
            }
        }
    }
    Ok(value)
}

pub struct KeiHealthSnapshot {
    dir: PathBuf,
    rows: Entries,
    at: i64,
}

impl KeiHealthSnapshot {
    pub fn read(home: &Path) -> Self {
        let dir = home.join("kei-health");
        let mut rows = load(&dir).unwrap_or_default();
        let at = now();
        rows.retain(|_, r| r.active(at));
        Self { dir, rows, at }
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn lookup(&self, config: &LlmConfig) -> Option<KeiHealth> {
        self.rows
            .get(&config.replay_route())
            .map(|r| r.view(&self.dir, self.at))
    }
}

pub fn reset_kei_health(home: &Path, config: &LlmConfig) -> io::Result<()> {
    let key = config.replay_route();
    update(&home.join("kei-health"), now(), |rows| {
        ((), rows.remove(&key).is_some())
    })
}

pub(crate) struct Permit {
    dir: PathBuf,
    key: String,
    probe: Option<(Uuid, File)>,
}

fn skip(config: &LlmConfig, health: KeiHealth) -> SkippedRoute {
    let name = &config.model;
    let credential = config.api_key.trim();
    let safe = !name.contains("://")
        && !name.starts_with("//")
        && name != credential
        && (credential.len() < 8 || !name.contains(credential))
        && !name.to_ascii_lowercase().starts_with("sk-")
        && !name.chars().any(char::is_control);
    SkippedRoute {
        model: if safe { name.clone() } else { String::new() },
        health,
    }
}

pub(crate) fn acquire(home: &Path, config: &LlmConfig) -> Result<Permit, SkippedRoute> {
    acquire_at(home, config, now())
}

fn acquire_at(home: &Path, config: &LlmConfig, at: i64) -> Result<Permit, SkippedRoute> {
    let mut permit = Permit {
        dir: home.join("kei-health"),
        key: config.replay_route(),
        probe: None,
    };
    let Ok(rows) = load(&permit.dir) else {
        return Ok(permit);
    };
    let Some(incident) = rows.get(&permit.key).filter(|r| r.active(at)) else {
        return Ok(permit);
    };
    if incident.until > at {
        return Err(skip(config, incident.status(at, KeiHealthState::Cooldown)));
    }

    // Recheck under the short registry lock: another lane may have completed
    // its recovery, reset the route, or started a new cooldown since the read.
    let claimed = update(&permit.dir, at, |rows| {
        let Some(current) = rows.get(&permit.key) else {
            return (Ok(None), false);
        };
        if current.until > at {
            return (Err(current.status(at, KeiHealthState::Cooldown)), false);
        }
        let Ok(file) = lock_file(&current.lease_path(&permit.dir)) else {
            return (Ok(None), false);
        };
        if FileExt::try_lock_exclusive(&file).is_err() {
            return (Err(current.status(at, KeiHealthState::Probing)), false);
        }
        (Ok(Some((current.generation, file))), false)
    });
    // Health storage is optional. A local I/O failure must not strand a task.
    permit.probe = claimed
        .unwrap_or(Ok(None))
        .map_err(|status| skip(config, status))?;
    Ok(permit)
}

impl Permit {
    pub(crate) fn success(self) {
        if let Some((generation, _lease)) = self.probe {
            let _ = update(&self.dir, now(), |rows| {
                if rows
                    .get(&self.key)
                    .is_some_and(|r| r.generation == generation)
                {
                    rows.remove(&self.key);
                    return ((), true);
                }
                ((), false)
            });
        }
    }

    pub(crate) fn failure(self, status: Option<u16>, timeout: bool, retry_after: Option<&str>) {
        self.failure_at(status, timeout, retry_after, now());
    }

    fn failure_at(self, status: Option<u16>, timeout: bool, retry_after: Option<&str>, at: i64) {
        let reason = match status {
            Some(429) => KeiFailure::RateLimit,
            _ if timeout => KeiFailure::Timeout,
            Some(_) => KeiFailure::ServerError,
            None => KeiFailure::Connection,
        };
        let previous = self.probe.as_ref().map(|(id, _)| *id);
        let _ = update(&self.dir, at, |rows| {
            let old = rows.get_mut(&self.key);
            // Many requests may have been in flight before the first error.
            // A burst counts once. A late probe cannot undo a manual reset.
            if old.as_ref().map(|r| r.generation) != previous {
                // Concurrent responses may carry a stricter gateway deadline.
                // Respect it without multiplying the burst's failure count.
                if let Some(row) = old.filter(|r| previous.is_none() && r.until > at) {
                    let deadline = at
                        .saturating_add(retry_ms(retry_after, at))
                        .min(row.at.saturating_add(DAY_MS));
                    if deadline > row.until {
                        row.until = deadline;
                        row.status = status;
                        row.reason = reason;
                        return ((), true);
                    }
                }
                return ((), false);
            }
            let failures = old.map_or(1, |r| r.failures.saturating_add(1));
            let initial = if matches!(reason, KeiFailure::RateLimit | KeiFailure::Timeout) {
                30
            } else {
                15
            };
            let seconds = (initial << (failures - 1).min(5)).min(300);
            let delay = retry_ms(retry_after, at).max(i64::from(seconds) * 1000);
            rows.insert(
                self.key.clone(),
                Incident {
                    generation: Uuid::new_v4(),
                    reason,
                    status,
                    failures,
                    at,
                    until: at.saturating_add(delay),
                },
            );
            ((), true)
        });
    }
}
