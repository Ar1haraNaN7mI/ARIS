//! Operator preferences and last active use live outside the version catalog.
//! Reading these settings never edits a note or invalidates an inbox approval.
//! A pin approves a particular text. A suppression survives edits and restores.
use super::{Entry, Kind, ProjectMemory, ReferenceKey, Review};
use crate::settings::atomic_write;
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::PathBuf,
};

#[cfg(test)]
mod tests;

const BROKEN: &str = "记忆使用设置无法读取，已保留原文件。";
const STALE: &str = "项目记忆使用设置已变化，请刷新后再操作。";
const DEFAULT_FADE_DAYS: u32 = 90;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RecallMode {
    #[default]
    Auto,
    Pinned,
    SearchOnly,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum RecallChange {
    Mode {
        id: String,
        updated_at: DateTime<Utc>,
        mode: RecallMode,
    },
    Fade {
        fade_days: u32,
    },
}

#[derive(Debug, Serialize)]
pub struct RecallState {
    pub id: String,
    pub updated_at: DateTime<Utc>,
    pub mode: RecallMode,
    pub blocked: bool,
    pub faded: bool,
    pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub struct RecallPolicy {
    pub revision: String,
    pub fade_days: u32,
    pub items: Vec<RecallState>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Use {
    updated_at: DateTime<Utc>,
    at: DateTime<Utc>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preferences {
    schema: u8,
    // Only an operator write changes this token. Concurrent model receipts
    // cannot invalidate a settings draft or overwrite a user's preference.
    generation: Option<uuid::Uuid>,
    fade_days: u32,
    pinned: BTreeMap<String, DateTime<Utc>>,
    search_only: std::collections::BTreeSet<String>,
    activity: BTreeMap<String, Use>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            schema: 1,
            generation: None,
            fade_days: DEFAULT_FADE_DAYS,
            pinned: BTreeMap::new(),
            search_only: Default::default(),
            activity: BTreeMap::new(),
        }
    }
}

fn contended(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
        || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}

fn unavailable(review: &Review) -> HashSet<&str> {
    let mut blocked = HashSet::new();
    for issue in &review.issues {
        if matches!(issue.kind, Kind::Conflict | Kind::Expired | Kind::Merged) {
            blocked.insert(issue.entry_id.as_str());
        }
        if issue.kind == Kind::Conflict {
            if let Some(id) = issue.related_id.as_deref() {
                blocked.insert(id);
            }
        }
    }
    blocked
}

impl Preferences {
    fn revision(&self, store: &ProjectMemory) -> String {
        let mut hash = Sha256::new();
        hash.update(b"aris-recall-policy-v1\0");
        hash.update(store.home().as_os_str().as_encoded_bytes());
        hash.update(self.generation.unwrap_or_default().as_bytes());
        format!("{:x}", hash.finalize())
    }

    fn mode(&self, note: &Entry) -> RecallMode {
        if self.search_only.contains(&note.id) {
            RecallMode::SearchOnly
        } else if self.pinned.get(&note.id) == Some(&note.updated_at) {
            RecallMode::Pinned
        } else {
            RecallMode::Auto
        }
    }

    fn view(
        &self,
        store: &ProjectMemory,
        entries: &[Entry],
        review: &Review,
        now: DateTime<Utc>,
    ) -> RecallPolicy {
        let blocked = unavailable(review);
        let items = entries
            .iter()
            .map(|note| {
                let mode = self.mode(note);
                let last_used_at = self
                    .activity
                    .get(&note.id)
                    .filter(|u| u.updated_at == note.updated_at)
                    .map(|u| u.at);
                let age = now.signed_duration_since(last_used_at.unwrap_or(note.updated_at));
                let faded = note.source == "agent"
                    && mode == RecallMode::Auto
                    && self.fade_days > 0
                    && age.num_days() >= i64::from(self.fade_days);
                RecallState {
                    id: note.id.clone(),
                    updated_at: note.updated_at,
                    mode,
                    blocked: blocked.contains(note.id.as_str()),
                    faded,
                    last_used_at,
                }
            })
            .collect();
        RecallPolicy {
            revision: self.revision(store),
            fade_days: self.fade_days,
            items,
        }
    }
}

pub(super) struct Snapshot {
    pub entries: Vec<Entry>,
    pub versions: HashMap<String, u64>,
    pub review: Review,
    pub policy: RecallPolicy,
}

impl ProjectMemory {
    fn preferences_path(&self) -> PathBuf {
        self.home().join("recall-policy.json")
    }

    fn preferences(&self) -> Result<Preferences> {
        let data = match fs::read(self.preferences_path()) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Preferences::default()),
            Err(e) => return Err(e).context(BROKEN),
        };
        let prefs: Preferences = serde_json::from_slice(&data).context(BROKEN)?;
        ensure!(
            prefs.schema == 1
                && !prefs.pinned.keys().any(|id| prefs.search_only.contains(id))
                && prefs.activity.values().all(|u| u.at >= u.updated_at),
            BROKEN
        );
        Ok(prefs)
    }

    fn write_preferences(&self, prefs: &Preferences) -> Result<()> {
        atomic_write(&self.preferences_path(), &serde_json::to_vec(prefs)?)
    }

    pub(super) fn recall_inputs(&self) -> Result<Snapshot> {
        // No mkdir, new lockfile or session recovery for a CLI inspection of
        // an untouched project. All writers use the existing notes.lock.
        let _guard = match fs::File::open(self.home().join("notes.lock")) {
            Ok(lock) => match fs2::FileExt::try_lock_shared(&lock) {
                Ok(()) => Some(lock),
                Err(e) if contended(&e) => None,
                Err(e) => return Err(e.into()),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        // During another process's long-running transaction, read its last
        // published catalog. Reject concurrent preference changes instead of
        // waiting on an application or model thread holding a lock.
        let prior = if _guard.is_none() {
            Some(self.preferences()?.generation)
        } else {
            None
        };
        let (entries, versions) = self.recall_snapshot()?;
        let review = self.checked_review(&entries)?;
        let current = self.preferences()?;
        ensure!(
            prior.is_none_or(|generation| generation == current.generation),
            STALE
        );
        let policy = current.view(self, &entries, &review, Utc::now());
        Ok(Snapshot {
            entries,
            versions,
            review,
            policy,
        })
    }

    pub fn policy_snapshot(&self) -> Result<(Vec<Entry>, Review, RecallPolicy)> {
        let Snapshot {
            entries,
            review,
            policy,
            ..
        } = self.recall_inputs()?;
        Ok((entries, review, policy))
    }

    pub fn set_recall_policy(&self, expected: &str, change: RecallChange) -> Result<()> {
        ensure!(!expected.is_empty(), STALE);
        fs::create_dir_all(self.home())?;
        let _guard = self.lock_notes()?;
        let mut prefs = self.preferences()?;
        ensure!(expected == prefs.revision(self), STALE);
        match change {
            RecallChange::Fade { fade_days } => {
                if prefs.fade_days == fade_days {
                    return Ok(());
                }
                prefs.fade_days = fade_days;
            }
            RecallChange::Mode {
                id,
                updated_at,
                mode,
            } => {
                let entries = self.list()?;
                let note = entries
                    .iter()
                    .find(|e| e.id == id && e.updated_at == updated_at)
                    .context("该条记忆已被修改或删除，请刷新后重新选择。")?;
                if mode == RecallMode::Pinned {
                    ensure!(
                        !unavailable(&self.checked_review(&entries)?).contains(id.as_str()),
                        "该版本已合并、过期或有冲突，请先处理整理提醒。"
                    );
                }
                if prefs.mode(note) == mode {
                    return Ok(());
                }
                prefs.pinned.remove(&id);
                prefs.search_only.remove(&id);
                match mode {
                    RecallMode::Pinned => {
                        prefs.pinned.insert(id, updated_at);
                    }
                    RecallMode::SearchOnly => {
                        prefs.search_only.insert(id);
                    }
                    RecallMode::Auto => {}
                }
            }
        }
        prefs.generation = Some(uuid::Uuid::new_v4());
        self.write_preferences(&prefs)
    }

    /// Call only for a verified answer's own citation or successful lookup.
    /// Automatic delivery by itself must not keep a memory alive indefinitely.
    pub fn record_recall_use(&self, keys: &[ReferenceKey], at: DateTime<Utc>) -> Result<()> {
        if keys.is_empty() {
            return Ok(());
        }
        // Activity is a hint, not part of publication. A busy settings writer
        // must not indefinitely delay the task's completion notification.
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.home().join("notes.lock"))?;
        let start = std::time::Instant::now();
        loop {
            match fs2::FileExt::try_lock_exclusive(&lock) {
                Ok(()) => break,
                Err(e)
                    if contended(&e) && start.elapsed() < std::time::Duration::from_millis(200) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
                Err(e) => return Err(e).context("暂时无法记录本轮记忆使用时间"),
            }
        }
        let entries = self.list()?;
        let requested: HashSet<_> = keys.iter().map(|k| (k.id.as_str(), k.updated_at)).collect();
        let mut candidates = entries
            .iter()
            .filter(|e| {
                e.source == "agent"
                    && e.updated_at <= at
                    && requested.contains(&(e.id.as_str(), e.updated_at))
            })
            .peekable();
        if candidates.peek().is_none() {
            return Ok(());
        }
        let review = self.checked_review(&entries)?;
        let blocked = unavailable(&review);
        let mut prefs = self.preferences()?;
        let mut changed = false;
        for note in candidates {
            if blocked.contains(note.id.as_str())
                || prefs
                    .activity
                    .get(&note.id)
                    .is_some_and(|u| u.updated_at == note.updated_at && u.at >= at)
            {
                continue;
            }
            prefs.activity.insert(
                note.id.clone(),
                Use {
                    updated_at: note.updated_at,
                    at,
                },
            );
            changed = true;
        }
        if changed {
            self.write_preferences(&prefs)?;
        }
        Ok(())
    }

    pub(super) fn check_recall_policy(&self) -> Result<()> {
        self.preferences().map(|_| ())
    }

    /// Run under notes.lock within the existing resumable purge transaction.
    pub(super) fn forget_recall_policy(&self, id: &str) -> Result<()> {
        let mut prefs = self.preferences()?;
        let pinned = prefs.pinned.remove(id).is_some();
        let muted = prefs.search_only.remove(id);
        let used = prefs.activity.remove(id).is_some();
        if pinned || muted {
            prefs.generation = Some(uuid::Uuid::new_v4());
        }
        if pinned || muted || used {
            self.write_preferences(&prefs)?;
        }
        Ok(())
    }
}
