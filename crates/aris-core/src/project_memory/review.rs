//! The reviewer owns a reversible index, never the notes. A relation is valid
//! only for the two exact revisions observed when it was made. Changing either
//! note invalidates that relation (and any dismissal) even across processes.
use super::{recall, rules, Entry, ProjectMemory};
use anyhow::{Context, Result};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Merged,
    Duplicate,
    Conflict,
    Expired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issue {
    pub id: String,
    pub kind: Kind,
    pub entry_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub related_id: Option<String>,
    pub reason: String,
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct Review {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<DateTime<Utc>>,
    pub issues: Vec<Issue>,
}

#[derive(Default, Serialize, Deserialize)]
struct Ledger {
    review: Review,
    dismissed: Vec<Issue>,
    job: String,
    cursor: usize,
}

type Index<'a> = HashMap<&'a str, &'a Entry>;

fn identity(kind: Kind, a: &Entry, b: Option<&Entry>) -> String {
    // Dismiss in both directions, and do not promote a dismissed suggestion
    // into an automatic merge on a later run.
    let family = match kind {
        Kind::Merged | Kind::Duplicate => "duplicate",
        Kind::Conflict => "conflict",
        Kind::Expired => "expired",
    };
    let mut ids = [Some(a), b];
    ids.sort_by_key(|e| e.map(|v| v.id.as_str()));
    let mut key = Sha256::new();
    key.update(family);
    for e in ids.into_iter().flatten() {
        key.update(&e.id);
        key.update(e.updated_at.to_rfc3339());
        key.update(&e.source);
    }
    format!("{:x}", key.finalize())
}

impl Issue {
    pub(super) fn new<'a>(
        mut kind: Kind,
        mut a: &'a Entry,
        b: Option<&'a Entry>,
        reason: String,
    ) -> Self {
        let mut other = b;
        if let Some(mut peer) = b {
            if kind == Kind::Merged {
                // Keep an explicit human decision first. For automatic notes
                // prefer the newest, with a deterministic tie-breaker.
                let priority = |e: &Entry| (e.source != "agent", e.updated_at, e.id.clone());
                if priority(a) > priority(peer) {
                    (a, peer) = (peer, a);
                }
                if a.source != "agent" {
                    kind = Kind::Duplicate;
                }
                other = Some(peer);
            }
        }
        Self {
            id: identity(kind, a, other),
            kind,
            entry_id: a.id.clone(),
            related_id: other.map(|v| v.id.clone()),
            reason,
        }
    }

    fn current(&self, index: &Index<'_>) -> bool {
        let Some(a) = index.get(self.entry_id.as_str()) else {
            return false;
        };
        if self.kind == Kind::Merged && a.source != "agent" {
            return false;
        }
        let b = match self.related_id.as_deref() {
            None if self.kind == Kind::Expired => None,
            Some(id) if id != a.id => match index.get(id) {
                Some(e) => Some(*e),
                None => return false,
            },
            _ => return false,
        };
        self.id == identity(self.kind, a, b)
    }
}

impl ProjectMemory {
    fn ledger(&self, index: &Index<'_>) -> Result<Ledger> {
        let mut ledger: Ledger = match fs::read(self.home.join("organization.json")) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).context("项目记忆整理索引异常，原记忆仍保留")?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ledger::default(),
            Err(e) => return Err(e.into()),
        };
        ledger.review.issues.retain(|x| x.current(index));
        ledger.dismissed.retain(|x| x.current(index));
        Ok(ledger)
    }

    fn write_ledger(&self, ledger: &Ledger) -> Result<()> {
        crate::settings::atomic_write(
            &self.home.join("organization.json"),
            &serde_json::to_vec(ledger)?,
        )
    }

    pub fn review_snapshot(&self) -> Result<(Vec<Entry>, Review)> {
        let entries = self.list()?;
        let review = self.review_for(&entries);
        Ok((entries, review))
    }

    // A missing or damaged review must not silently clear a prior warning
    // mid-turn. Unlike the editing UI, this projection needs an intact index.
    pub(super) fn checked_snapshot(&self, reviewed_before: bool) -> Result<(Vec<Entry>, Review)> {
        if reviewed_before {
            anyhow::ensure!(
                self.home.join("organization.json").try_exists()?,
                "项目记忆复盘记录暂时不可用"
            );
        }
        let entries = self.list()?;
        let review = self.checked_review(&entries)?;
        Ok((entries, review))
    }

    pub(super) fn checked_review(&self, entries: &[Entry]) -> Result<Review> {
        let index = entries.iter().map(|e| (e.id.as_str(), e)).collect();
        Ok(self.ledger(&index)?.review)
    }

    pub(super) fn review_for(&self, entries: &[Entry]) -> Review {
        let index = entries.iter().map(|e| (e.id.as_str(), e)).collect();
        // A damaged index must never make original notes uneditable.
        self.ledger(&index).map(|s| s.review).unwrap_or_else(|e| {
            tracing::warn!(%e, "project memory index unavailable");
            Review::default()
        })
    }

    pub fn dismiss(&self, id: &str) -> Result<()> {
        let _lock = self.lock_notes()?;
        let entries = self.list()?;
        let index = entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut state = self.ledger(&index)?;
        if state.dismissed.iter().any(|i| i.id == id) {
            return Ok(());
        }
        let pos = state
            .review
            .issues
            .iter()
            .position(|i| i.id == id)
            .context("整理建议已失效，请刷新列表")?;
        let mut issue = state.review.issues.remove(pos);
        issue.reason.clear();
        state.dismissed.push(issue);
        self.write_ledger(&state)
    }

    pub(crate) fn organize(&self, job: &str, suggestions: Vec<Issue>) -> Result<Option<Review>> {
        let _lock = self.lock_notes()?;
        let mut entries = self.list()?;
        if entries.is_empty() {
            return Ok(None);
        }
        // Sort only the in-memory copy so a human note anchors its group.
        entries.sort_by_key(|e| {
            (
                e.source == "agent",
                std::cmp::Reverse(e.updated_at),
                std::cmp::Reverse(e.id.clone()),
            )
        });
        let index = entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut state = self.ledger(&index)?;
        if state.job == job {
            return Ok(Some(state.review));
        }
        let native = rules::inspect(&entries, Local::now().date_naive())
            .into_iter()
            .map(|signal| {
                use rules::Signal::*;
                match signal {
                    Equivalent(a, b) => Issue::new(
                        Kind::Merged,
                        &entries[a],
                        Some(&entries[b]),
                        "两条记忆记录了相同的字段和值。".into(),
                    ),
                    Conflict(a, b, reason) => {
                        Issue::new(Kind::Conflict, &entries[a], Some(&entries[b]), reason)
                    }
                    Expired(a, reason) => Issue::new(Kind::Expired, &entries[a], None, reason),
                }
            });
        // Retain validated findings outside this model batch. Deterministic
        // local evidence wins over model judgements for the same pair.
        let mut seen: HashSet<_> = state.dismissed.iter().map(|i| i.id.clone()).collect();
        let candidates = native
            .chain(state.review.issues)
            .chain(suggestions)
            .filter(|i| i.current(&index) && seen.insert(i.id.clone()));
        let (mut issues, merges): (Vec<_>, Vec<_>) =
            candidates.partition(|i| i.kind != Kind::Merged);
        let mut hidden = HashSet::new();
        let mut kept = HashSet::new();
        for issue in &issues {
            if matches!(issue.kind, Kind::Expired | Kind::Conflict) {
                kept.insert(issue.entry_id.clone());
                kept.extend(issue.related_id.clone());
            }
        }
        for issue in merges {
            let Some(ref target) = issue.related_id else {
                continue;
            };
            // Never form chains, hide disputed notes or redirect an alias twice.
            if kept.contains(&issue.entry_id)
                || hidden.contains(target)
                || !hidden.insert(issue.entry_id.clone())
            {
                continue;
            }
            kept.insert(target.clone());
            issues.push(issue);
        }
        state.review = Review {
            reviewed_at: Some(Utc::now()),
            issues,
        };
        state.cursor = state.cursor.wrapping_add(6);
        state.job = job.into();
        self.write_ledger(&state)?;
        Ok(Some(state.review))
    }

    // Reuse the normal 12-note allowance in the existing reviewer call. Keep
    // recent/relevant facts and rotate older ones without clipping any note.
    pub(crate) fn review_batch(&self, query: &str) -> Result<Vec<Entry>> {
        let (mut entries, _, policy) = self.policy_snapshot()?;
        // The native duplicate/expiry check still inspects all originals.
        // Don't include search-only data in an automatic model review.
        let suppressed: HashSet<_> = policy.items.iter()
            .filter(|state| state.mode == super::RecallMode::SearchOnly)
            .map(|state| state.id.as_str()).collect();
        entries.retain(|entry| !suppressed.contains(entry.id.as_str()));
        if entries.len() > 12 {
            let index = entries.iter().map(|e| (e.id.as_str(), e)).collect();
            let state = self.ledger(&index)?;
            let cursor = state.cursor;
            recall::rank_review(&mut entries, &state.review, query);
            let others = &mut entries[6..];
            others.rotate_left(cursor % others.len());
            entries.truncate(12);
        }
        Ok(entries)
    }
}
