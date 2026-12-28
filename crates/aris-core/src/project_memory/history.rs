//! Only live notes and the committed length of each revision log participate
//! in recall. Append + sync a revision under notes.lock, then publish its head
//! and the current value with one atomic rename. A failed publish leaves an
//! invisible tail which the next writer replaces, never a phantom revision.
use super::{current, sensitive, Actor, Entry, Kind, ProjectMemory, ReferenceKey};
use crate::settings::atomic_write;
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::PathBuf,
};

pub(super) mod inbox;
pub(super) mod labels;
pub(super) mod milestones;
use milestones::MilestoneRestore;
pub(super) mod partial;
use partial::PartialRestore;
pub(super) mod proposals;
use proposals::{DraftHead, ProposalOrigin};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Revision {
    pub version: u64,
    pub action: String,
    pub entry: Entry,
    pub actor: Actor,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restored_from: Option<u64>,
    /// A mixed result is a new user edit. Never trace the whole entry to
    /// one of its two input versions or attribute it to the old author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_restore: Option<PartialRestore>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<MilestoneRestore>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<ProposalOrigin>,
    /// A joint merge has no privileged first author. Single merges keep
    /// the original wire format and archived logs remain readable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<ProposalOrigin>,
}

impl Revision {
    fn legacy(entry: &Entry) -> Self {
        Self {
            version: 1,
            action: "legacy".into(),
            entry: entry.clone(),
            actor: Actor::legacy(),
            restored_from: None,
            partial_restore: None,
            milestone: None,
            proposal: None,
            proposals: Vec::new(),
        }
    }
}

enum Restoration {
    Full(u64),
    Partial(PartialRestore),
}

#[derive(Serialize, Deserialize)]
struct Head {
    version: u64,
    bytes: u64,
    updated_at: DateTime<Utc>,
    deleted: bool,
}

#[derive(Serialize, Deserialize)]
struct Catalog {
    schema: u8,
    entries: Vec<Entry>,
    heads: BTreeMap<String, Head>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_purge: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_review_removal: Option<String>,
    // Only small pointers participate in a normal recall. Unapproved text
    // lives in separate files and is never part of a live note.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    drafts: BTreeMap<String, BTreeMap<String, DraftHead>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    retired_drafts: Vec<String>,
    // A one-way task marker prevents a discarded draft from being solicited again.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    withdrawals: BTreeMap<String, std::collections::BTreeSet<String>>,
}

/// Version identities only. Old titles and bodies stay inside the locked
/// comparison and never enter a team ledger, cache key or refresh event.
#[derive(Debug, Default)]
pub(crate) struct DeliveryVersion {
    pub version: Option<u64>,
    pub current_version: Option<u64>,
    pub target: Option<ReferenceKey>,
    pub change: Option<&'static str>,
}

impl Catalog {
    fn from_notes(entries: Vec<Entry>) -> Self {
        Self {
            schema: 1,
            entries,
            heads: BTreeMap::new(),
            pending_purge: None,
            pending_review_removal: None,
            drafts: BTreeMap::new(),
            retired_drafts: Vec::new(),
            withdrawals: BTreeMap::new(),
        }
    }
}

fn validate(title: &str, content: &str) -> Result<()> {
    ensure!(
        !title.trim().is_empty() && !title.chars().any(char::is_control),
        "请填写单行标题"
    );
    ensure!(!content.trim().is_empty(), "请填写项目记忆内容");
    ensure!(
        !sensitive(title) && !sensitive(content),
        "内容疑似包含密钥或密码，请移除后保存"
    );
    Ok(())
}

fn next_time(previous: Option<DateTime<Utc>>) -> Result<DateTime<Utc>> {
    let now = Utc::now();
    match previous {
        Some(prev) if prev >= now => prev
            .checked_add_signed(chrono::Duration::nanoseconds(1))
            .context("记忆更新时间异常"),
        _ => Ok(now),
    }
}

impl ProjectMemory {
    fn catalog(&self) -> Result<Catalog> {
        Ok(self.catalog_with_source()?.0)
    }

    fn catalog_with_source(&self) -> Result<(Catalog, Vec<u8>)> {
        let bytes = match fs::read(self.home.join("notes.json")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok((Catalog::from_notes(vec![]), Vec::new()))
            }
            Err(e) => return Err(e.into()),
        };
        // Old installs stored an array. Do not rewrite it on open or infer
        // creation details that were never recorded.
        let state = if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') {
            serde_json::from_slice(&bytes).map(Catalog::from_notes)
        } else {
            serde_json::from_slice(&bytes)
        }
        .context("项目记忆格式异常，已保留原文件")?;
        ensure!(state.schema == 1, "项目记忆版本不兼容，请更新 ARIS");
        Ok((state, bytes))
    }

    fn publish(&self, state: &Catalog) -> Result<()> {
        atomic_write(&self.home.join("notes.json"), &serde_json::to_vec(state)?)
    }

    pub fn list(&self) -> Result<Vec<Entry>> {
        Ok(self.catalog()?.entries)
    }

    /// Bind preview titles to versions from the same atomic catalog read.
    pub(super) fn recall_snapshot(&self) -> Result<(Vec<Entry>, HashMap<String, u64>)> {
        let state = self.catalog()?;
        let mut versions = HashMap::new();
        for entry in &state.entries {
            let version = match state.heads.get(&entry.id) {
                None => 1, // Legacy notes are assigned v1 on first revision.
                Some(head) => {
                    ensure!(
                        !head.deleted && head.version > 0 && head.updated_at == entry.updated_at,
                        "项目记忆版本不一致，请刷新"
                    );
                    head.version
                }
            };
            ensure!(versions.insert(entry.id.clone(), version).is_none(), "记忆编号重复");
        }
        Ok((state.entries, versions))
    }

    pub(crate) fn sync_history(&self, id: &str) -> Result<Vec<Revision>> {
        let _lock = self.lock_notes()?;
        let state = self.catalog()?;
        self.revisions(id, &state)
    }

    /// Caller holds notes.lock. Bind approvals to live heads without reading
    /// proposal text, deleted notes or the entire revision history.
    pub(crate) fn sync_notes_locked(&self) -> Result<Vec<inbox::InboxNote>> {
        let state = self.catalog()?;
        Ok(state
            .entries
            .into_iter()
            .map(|entry| inbox::InboxNote {
                version: state.heads.get(&entry.id).map_or(1, |head| head.version),
                id: entry.id,
                title: entry.title,
                updated_at: entry.updated_at,
                deleted: false,
            })
            .collect())
    }

    pub(crate) fn delivery_head(&self, id: &str) -> Result<(u64, DateTime<Utc>, bool)> {
        let state = self.catalog()?;
        if let Some(head) = state.heads.get(id) {
            return Ok((head.version, head.updated_at, head.deleted));
        }
        let note = state
            .entries
            .iter()
            .find(|e| e.id == id)
            .context("当前项目未找到这条记忆")?;
        Ok((1, note.updated_at, false))
    }

    /// Compare one batch against a single committed catalog. A rollback can
    /// restore the exact input under a newer revision. Avoid replaying work
    /// in that case, and never infer identity from a matching title alone.
    pub(crate) fn delivery_versions(
        &self,
        keys: &[ReferenceKey],
    ) -> Result<HashMap<ReferenceKey, DeliveryVersion>> {
        if keys.is_empty() {
            return Ok(HashMap::new());
        }
        // Impact scans must not complete a deferred purge or publish a
        // different set of draft heads while checking delivery receipts.
        let _lock = self.lock_notes()?;
        let state = self.catalog()?;
        let review = self.checked_review(&state.entries)?;
        let live: HashMap<_, _> = state.entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut merged = HashMap::new();
        let mut expired = HashSet::new();
        let mut conflicts = HashSet::new();
        for issue in review.issues {
            match issue.kind {
                Kind::Merged => {
                    if let Some(target) = issue.related_id {
                        merged.insert(issue.entry_id, target);
                    }
                }
                Kind::Expired => {
                    expired.insert(issue.entry_id);
                }
                Kind::Conflict => {
                    conflicts.insert(issue.entry_id);
                    conflicts.extend(issue.related_id);
                }
                Kind::Duplicate => (),
            }
        }
        let mut logs = HashMap::new();
        let mut result = HashMap::new();
        for key in keys {
            if result.contains_key(key) {
                continue;
            }
            let id = key.id.as_str();
            let head = state.heads.get(id);
            let version = head.map_or(1, |h| h.version);
            let mut item = DeliveryVersion::default();
            let current = live.get(id).copied();
            let historical = if current.is_some_and(|entry| entry.updated_at == key.updated_at) {
                item.version = Some(version);
                current
            } else if head.is_some() {
                let log = logs
                    .entry(id)
                    .or_insert_with(|| self.revisions(id, &state).ok());
                let row = log.as_ref().and_then(|rows| {
                    rows.iter()
                        .find(|r| r.action != "deleted" && r.entry.updated_at == key.updated_at)
                });
                item.version = row.map(|r| r.version);
                row.map(|r| &r.entry)
            } else {
                None
            };
            let target_id = merged.get(id).map_or(id, String::as_str);
            if head.is_some_and(|h| h.deleted) {
                item.current_version = Some(version);
                item.change = Some("memory_deleted");
            } else if let (Some(previous), Some(target)) = (historical, live.get(target_id)) {
                item.current_version = Some(state.heads.get(target_id).map_or(1, |h| h.version));
                item.target = Some(ReferenceKey {
                    id: target.id.clone(),
                    updated_at: target.updated_at,
                });
                item.change = if conflicts.contains(id) || conflicts.contains(target_id) {
                    Some("memory_conflict")
                } else if expired.contains(id) || expired.contains(target_id) {
                    Some("memory_expired")
                } else if target_id != id {
                    Some("memory_merged")
                } else if previous.title != target.title || previous.content != target.content {
                    Some("memory_updated")
                } else {
                    None
                };
            } else {
                item.change = Some("memory_unavailable");
            }
            result.insert(key.clone(), item);
        }
        Ok(result)
    }

    /// Resolve a batch under the same project lock. Most references point at
    /// the current catalog, so opening a reply normally reads no history logs.
    /// Never replace a missing revision with today's version of the note.
    pub fn resolve_references(
        &self,
        keys: &[super::ReferenceKey],
    ) -> Result<Vec<serde_json::Value>> {
        use super::Kind;
        use serde_json::json;
        use std::collections::{HashMap, HashSet};
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let (_lock, state) = self.locked_catalog()?;
        let live: HashMap<_, _> = state.entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut flagged = HashSet::new();
        for issue in self.review_for(&state.entries).issues {
            if matches!(issue.kind, Kind::Expired | Kind::Conflict) {
                flagged.insert(issue.entry_id);
                if issue.kind == Kind::Conflict {
                    flagged.extend(issue.related_id);
                }
            }
        }
        let mut seen = HashSet::new();
        let mut logs = HashMap::new();
        let mut results = Vec::new();
        for key in keys {
            if !seen.insert(key) {
                continue;
            }
            let id = key.id.as_str();
            let head = state.heads.get(id);
            let mut result = json!(key);
            if head.is_some_and(|h| h.deleted) {
                result["deleted"] = json!(true);
            } else if let Some(note) = live.get(id) {
                let revision = if note.updated_at == key.updated_at {
                    Some((head.map_or(1, |h| h.version), *note))
                } else {
                    let rows = logs
                        .entry(id)
                        .or_insert_with(|| self.revisions(id, &state).ok());
                    rows.as_ref()
                        .and_then(|rows| {
                            rows.iter().find(|v| {
                                v.entry.updated_at == key.updated_at && v.action != "deleted"
                            })
                        })
                        .map(|v| (v.version, &v.entry))
                };
                if let Some((version, entry)) = revision {
                    let current = note.updated_at == key.updated_at;
                    result["title"] = json!(entry.title);
                    result["content"] = json!(entry.content);
                    result["version"] = json!(version);
                    result["current"] = json!(current);
                    result["needs_confirmation"] = json!(current && flagged.contains(id));
                } else {
                    result["unavailable"] = json!(true);
                }
            } else {
                result["unavailable"] = json!(true);
            }
            results.push(result);
        }
        Ok(results)
    }

    pub fn history_bytes(&self) -> Result<u64> {
        Ok(self
            .catalog()?
            .heads
            .values()
            .fold(0u64, |total, h| total.saturating_add(h.bytes)))
    }

    fn log_path(&self, id: &str) -> PathBuf {
        let key = Sha256::digest(id.as_bytes());
        self.home.join("versions").join(format!("{key:x}.jsonl"))
    }

    // The purge marker lets a subsequent locked operation finish an interrupted
    // permanent deletion without re-exposing the old log or trusting a path.
    fn finish_removals(&self, state: &mut Catalog) -> Result<()> {
        if let Some(id) = state.pending_review_removal.take() {
            ensure!(
                state.heads.get(&id).is_some_and(|h| h.deleted)
                    && !state.entries.iter().any(|e| e.id == id),
                "记忆仍在使用，已保留复核记录"
            );
            crate::memory_sync::forget_locked(self, &id)?;
            self.publish(state)?;
        }
        self.cleanup_drafts(state)?;
        if let Some(id) = state.pending_purge.take() {
            ensure!(
                !state.heads.contains_key(&id) && !state.entries.iter().any(|e| e.id == id),
                "记忆索引异常，已停止清除"
            );
            crate::memory_sync::forget_locked(self, &id)?;
            self.forget_version_labels(&id)?;
            self.forget_recall_policy(&id)?;
            match fs::remove_file(self.log_path(&id)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).context("版本文件清除失败，请刷新后重试"),
            }
            self.publish(state)?;
        }
        Ok(())
    }

    fn locked_catalog(&self) -> Result<(File, Catalog)> {
        let lock = self.lock_notes()?;
        let mut state = self.catalog()?;
        self.finish_removals(&mut state)?;
        Ok((lock, state))
    }

    fn revisions(&self, id: &str, state: &Catalog) -> Result<Vec<Revision>> {
        let live = state.entries.iter().find(|e| e.id == id);
        self.selected_revisions(id, state.heads.get(id), live, |_| true)
    }

    // Validate the same committed prefix for every reader. The inbox only
    // keeps the head and versions referenced by still-open proposals.
    fn selected_revisions(
        &self,
        id: &str,
        head: Option<&Head>,
        live: Option<&Entry>,
        mut include: impl FnMut(&Revision) -> bool,
    ) -> Result<Vec<Revision>> {
        let Some(head) = head else {
            return Ok(vec![Revision::legacy(
                live.context("当前项目未找到这条记忆")?,
            )]);
        };
        let file = File::open(self.log_path(id)).context("记忆的版本文件无法读取")?;
        ensure!(file.metadata()?.len() >= head.bytes, "记忆版本文件不完整");
        let mut rows = Vec::new();
        for (i, line) in BufReader::new(file.take(head.bytes)).lines().enumerate() {
            let row: Revision = serde_json::from_str(&line?).context("记忆版本格式异常")?;
            ensure!(
                row.entry.id == id && row.version == i as u64 + 1 && row.version <= head.version,
                "记忆版本顺序异常"
            );
            if row.version == head.version || include(&row) {
                rows.push(row);
            }
        }
        let last = rows.last().context("未找到历史版本")?;
        ensure!(
            last.version == head.version
                && head.updated_at == last.entry.updated_at
                && (last.action == "deleted") == head.deleted
                && if head.deleted {
                    live.is_none()
                } else {
                    live == Some(&last.entry)
                },
            "记忆版本与当前记录不一致"
        );
        Ok(rows)
    }

    /// Validate each committed log once. Keep its timestamp lookup and head
    /// only, even for a note with a long history of large bodies. Reading a
    /// dashboard must not finish a pending purge or retire drafts.
    pub(super) fn visit_impact_versions(
        &self,
        only: Option<&str>,
        mut visit: impl FnMut(Revision, HashMap<DateTime<Utc>, u64>),
    ) -> Result<bool> {
        let _lock = self
            .home
            .try_exists()?
            .then(|| self.lock_notes())
            .transpose()?;
        let state = self.catalog()?;
        let live: HashMap<_, _> = state.entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let read = |id: &str| -> Result<_> {
            let mut versions = HashMap::new();
            let mut previous = None;
            let mut ordered = true;
            let mut record = |row: &Revision| {
                let at = row.entry.updated_at;
                ordered &= previous.is_none_or(|p| p < at);
                previous = Some(at);
                if row.action != "deleted" {
                    versions.insert(at, row.version);
                }
                false
            };
            let head = self
                .selected_revisions(id, state.heads.get(id), live.get(id).copied(), &mut record)?
                .pop()
                .context("找不到这条项目记忆")?;
            // The head (including a legacy v1) is always returned separately.
            record(&head);
            ensure!(ordered, "记忆版本时间顺序异常");
            Ok((head, versions))
        };
        if let Some(id) = only {
            let (head, versions) = read(id)?;
            visit(head, versions);
            return Ok(false);
        }
        let mut incomplete = false;
        let legacy = live
            .keys()
            .copied()
            .filter(|id| !state.heads.contains_key(*id));
        for id in state.heads.keys().map(String::as_str).chain(legacy) {
            match read(id) {
                Ok((head, versions)) => visit(head, versions),
                Err(_) => incomplete = true,
            }
        }
        Ok(incomplete)
    }

    /// One exact note ID or the whole project. Never sent to a model.
    pub fn history(&self, id: Option<&str>) -> Result<Vec<Revision>> {
        if let Some(id) = id {
            let (_lock, state) = self.locked_catalog()?;
            let mut rows = self.revisions(id, &state)?;
            rows.reverse();
            return Ok(rows);
        }
        self.project_history(false).map(|(rows, _)| rows)
    }

    /// For browsing only. Omit an unreadable note's entire history, never
    /// presenting an older revision as its head. Count notes, not revisions.
    pub fn timeline(&self) -> Result<(Vec<Revision>, usize)> {
        self.project_history(true)
    }

    fn project_history(&self, skip_unreadable: bool) -> Result<(Vec<Revision>, usize)> {
        let (_lock, state) = self.locked_catalog()?;
        let mut rows = Vec::new();
        let mut unavailable = 0;
        for id in state.heads.keys() {
            match self.revisions(id, &state) {
                Ok(versions) => rows.extend(versions),
                Err(_) if skip_unreadable => unavailable += 1,
                Err(error) => return Err(error),
            }
        }
        rows.extend(
            state
                .entries
                .iter()
                .filter(|e| !state.heads.contains_key(&e.id))
                .map(Revision::legacy),
        );
        rows.sort_by_key(|r| std::cmp::Reverse((r.entry.updated_at, r.version)));
        Ok((rows, unavailable))
    }

    fn commit_revision(
        &self,
        state: &mut Catalog,
        entry: Entry,
        actor: Actor,
        action: &str,
        restore: Option<Restoration>,
        proposals: Vec<ProposalOrigin>,
    ) -> Result<Entry> {
        let (entry, file, offset) =
            self.stage_revision(state, entry, actor, action, restore, proposals, None)?;
        if let Err(err) = self.publish(state) {
            // Even if truncation fails, readers consume only the committed prefix.
            let _ = file.set_len(offset);
            return Err(err);
        }
        Ok(entry)
    }

    // Only the in-memory catalog advances here. Keep notes.lock until the
    // caller publishes one or more heads together, or discards the catalog.
    fn stage_revision(
        &self,
        state: &mut Catalog,
        mut entry: Entry,
        actor: Actor,
        action: &str,
        restore: Option<Restoration>,
        mut proposals: Vec<ProposalOrigin>,
        milestone: Option<MilestoneRestore>,
    ) -> Result<(Entry, File, u64)> {
        let head = state.heads.get(&entry.id);
        let previous = state.entries.iter().find(|old| old.id == entry.id);
        let legacy = previous.filter(|_| head.is_none()).map(Revision::legacy);
        let offset = head.map_or(0, |h| h.bytes);
        let version = head
            .map_or(u64::from(legacy.is_some()), |h| h.version)
            .checked_add(1)
            .context("无法创建版本号")?;
        entry.updated_at = next_time(
            head.map(|h| h.updated_at)
                .or_else(|| previous.map(|p| p.updated_at)),
        )?;
        let (restored_from, partial_restore) = match restore {
            None => (None, None),
            Some(Restoration::Full(version)) => (Some(version), None),
            Some(Restoration::Partial(selection)) => (None, Some(selection)),
        };
        let revision = Revision {
            version,
            action: action.into(),
            entry: entry.clone(),
            actor,
            restored_from,
            partial_restore,
            milestone,
            proposal: if proposals.len() == 1 {
                proposals.pop()
            } else {
                None
            },
            proposals,
        };
        fs::create_dir_all(self.home.join("versions"))?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(head.is_none())
            .truncate(false)
            .open(self.log_path(&entry.id))?;
        ensure!(
            file.metadata()?.len() >= offset,
            "历史记录不完整，已停止写入"
        );
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::new();
        for row in legacy.iter().chain(std::iter::once(&revision)) {
            serde_json::to_writer(&mut bytes, row)?;
            bytes.push(b'\n');
        }
        file.write_all(&bytes)?;
        let end = file.stream_position()?;
        file.set_len(end)?;
        file.sync_all()?;
        let deleted = action == "deleted";
        state.heads.insert(
            entry.id.clone(),
            Head {
                version,
                bytes: end,
                updated_at: entry.updated_at,
                deleted,
            },
        );
        state.entries.retain(|e| e.id != entry.id);
        if !deleted {
            state.entries.insert(0, entry.clone());
        }
        Ok((entry, file, offset))
    }

    pub fn save_as(
        &self,
        title: &str,
        content: &str,
        version: Option<(&str, &str)>,
        actor: Actor,
    ) -> Result<Entry> {
        let title = title.trim();
        validate(title, content)?;
        let user = actor.kind == "user";
        ensure!(user || actor.kind == "agent", "缺少有效的写入身份");
        let (_lock, mut state) = self.locked_catalog()?;
        let entries = &state.entries;
        let named = entries
            .iter()
            .find(|e| e.title.to_lowercase() == title.to_lowercase());
        // Retrying a save must not attribute an unrelated note to this
        // exchange. An explicit user confirmation of an agent note writes
        // its own revision below and can therefore carry the new source.
        if let (Some(source), Some(existing)) = (&actor.evidence, named) {
            if existing.content == content && !(user && existing.source == "agent") {
                let rows = self.revisions(&existing.id, &state)?;
                ensure!(
                    rows.last()
                        .is_some_and(|row| row.actor.team_id == actor.team_id
                            && row
                                .actor
                                .evidence
                                .as_ref()
                                .is_some_and(|prior| prior.same_source(source))),
                    "同名记忆的来源不同，请更换标题"
                );
            }
        }
        let old = match version {
            Some((id, stamp)) => {
                let existing = &entries[current(entries, id, stamp)?];
                ensure!(
                    user || existing.source == "agent",
                    "用户确认的项目记忆只能由用户修改"
                );
                ensure!(
                    named.is_none_or(|e| e.id == id),
                    "同名记忆已存在，请编辑原条目或更换标题"
                );
                Some(existing)
            }
            None => {
                if let Some(existing) = named {
                    ensure!(
                        existing.content == content,
                        "同名记忆已存在，请编辑原条目或更换标题"
                    );
                    if !user || existing.source != "agent" {
                        return Ok(existing.clone());
                    }
                }
                named
            }
        };
        let action = match old {
            None => "created",
            Some(prev) if prev.title == title && prev.content == content => {
                if user && prev.source == "agent" {
                    "confirmed"
                } else {
                    return Ok(prev.clone());
                }
            }
            Some(_) => "edited",
        };
        let entry = Entry {
            id: old
                .map(|p| p.id.clone())
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            title: title.into(),
            content: content.into(),
            source: actor.kind.clone(),
            updated_at: Utc::now(),
        };
        self.commit_revision(&mut state, entry, actor, action, None, vec![])
    }

    pub fn delete_as(&self, id: &str, updated_at: &str, actor: Actor) -> Result<()> {
        ensure!(actor.kind == "user", "仅用户可删除项目记忆");
        let (_lock, mut state) = self.locked_catalog()?;
        let entry = state.entries[current(&state.entries, id, updated_at)?].clone();
        // Publish the tombstone and cleanup intent together. Failed writes
        // keep the review and its decisions intact. After a crash, a deleted
        // head is ineligible for dispatch and locked_catalog finishes cleanup
        // before any rollback can make that head live again.
        state.pending_review_removal = Some(id.into());
        self.commit_revision(&mut state, entry, actor, "deleted", None, vec![])?;
        self.finish_removals(&mut state)
            .context("记忆已删除，复核记录待清理。请刷新项目记忆以重试")
    }

    pub fn rollback(&self, id: &str, target: u64, updated_at: &str, actor: Actor) -> Result<Entry> {
        ensure!(actor.kind == "user", "仅用户可回滚项目记忆");
        let (_lock, mut state) = self.locked_catalog()?;
        let rows = self.revisions(id, &state)?;
        let latest = rows.last().context("缺少当前记忆版本")?;
        ensure!(
            latest.entry.updated_at == updated_at.parse::<DateTime<Utc>>()?,
            "记忆已更新，请刷新历史后再回滚"
        );
        ensure!(target < latest.version, "请选择早于当前的版本");
        let old = rows
            .iter()
            .find(|row| row.version == target)
            .context("指定版本不存在")?;
        ensure!(old.action != "deleted", "请选择删除前的版本");
        let mut entry = old.entry.clone();
        validate(&entry.title, &entry.content)?;
        ensure!(
            !state
                .entries
                .iter()
                .any(|e| e.id != id && e.title.to_lowercase() == entry.title.to_lowercase()),
            "当前已有同名记忆，请先更改其标题"
        );
        // A rollback is an explicit user choice, including when the original
        // revision came from an automatic worker. Never restore write privileges.
        entry.source = "user".into();
        self.commit_revision(
            &mut state,
            entry,
            actor,
            "rollback",
            Some(Restoration::Full(target)),
            vec![],
        )
    }

    pub fn purge(&self, id: &str, updated_at: &str) -> Result<()> {
        let (_lock, mut state) = self.locked_catalog()?;
        let head = state
            .heads
            .get(id)
            .context("当前项目未找到这条已删除记忆")?;
        ensure!(head.deleted, "请先删除当前记忆，再清除历史");
        ensure!(
            head.updated_at == updated_at.parse::<DateTime<Utc>>()?,
            "记忆已更新，请刷新时间线"
        );
        // Keep the tombstone and avoid creating a pending purge that would
        // stall unrelated note edits if the private policy file is malformed.
        self.check_recall_policy()?;
        state.heads.remove(id);
        state.withdrawals.remove(id);
        if let Some(drafts) = state.drafts.remove(id) {
            state.retired_drafts.extend(drafts.into_keys());
        }
        state.pending_purge = Some(id.into());
        self.publish(&state)?;
        self.finish_removals(&mut state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{tests::RuntimeFixture, SessionSettings};

    fn rev_of(entry: &Entry) -> String {
        entry.updated_at.to_rfc3339()
    }

    #[test]
    fn legacy_history_is_lazy_and_rollbacks_create_user_owned_revisions() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let store = &fixture.runtime.project_memory;
        let path = store.home().join("notes.json");
        let old = Entry {
            id: uuid::Uuid::new_v4().to_string(),
            title: "受众".into(),
            content: "独立开发者".into(),
            source: "agent".into(),
            updated_at: Utc::now(),
        };
        let original = serde_json::to_vec(&[&old]).unwrap();
        fs::write(&path, &original).unwrap();
        let baseline = store.history(None).unwrap();
        assert_eq!(baseline, [Revision::legacy(&old)]);
        assert_eq!(store.timeline().unwrap(), (baseline.clone(), 0));
        assert_eq!(fs::read(&path).unwrap(), original);
        let v2 = store
            .save_as(
                "目标人群",
                "创业团队",
                Some((&old.id, &rev_of(&old))),
                Actor::agent(),
            )
            .unwrap();
        assert!(store
            .rollback(&old.id, 1, &rev_of(&v2), Actor::agent())
            .is_err());
        assert!(store
            .rollback(&old.id, 1, &rev_of(&old), Actor::user("cli"))
            .is_err());
        let v3 = store
            .rollback(&old.id, 1, &rev_of(&v2), Actor::user("cli"))
            .unwrap();
        assert_eq!(v3.id, old.id);
        assert_eq!(v3.title, old.title);
        assert_eq!(v3.content, old.content);
        assert_eq!(v3.source, "user");
        assert!(v3.updated_at > v2.updated_at);
        assert!(store
            .save_as(
                "受众",
                "第三方",
                Some((&old.id, &rev_of(&v3))),
                Actor::agent()
            )
            .is_err());
        let history = store.history(Some(&old.id)).unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(history[0].version, 3);
        assert_eq!(history[0].restored_from, Some(1));
        assert_eq!(history[0].actor.via, "cli");
        assert_eq!(history[1].entry, v2);
        assert_eq!(history[2], baseline[0]);
        let restored = store
            .rollback(&old.id, 2, &rev_of(&v3), Actor::user("panel"))
            .unwrap();
        assert_eq!(restored.content, v2.content);
        assert_eq!(store.history(None).unwrap()[0].version, 4);
    }

    #[test]
    fn deleting_hides_from_tools_restoring_preserves_history_and_purge_is_scoped() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let rt = &fixture.runtime;
        let store = &rt.project_memory;
        let a = store.save("退款周期", "3 个工作日", None).unwrap();
        let b = store.save("结算周期", "每周", None).unwrap();
        assert!(store.purge(&a.id, &rev_of(&a)).is_err());
        store.delete(&a.id, &rev_of(&a)).unwrap();
        let d = store.history(Some(&a.id)).unwrap()[0].entry.clone();
        assert_eq!(store.list().unwrap(), [b.clone()]);
        assert!(!rt
            .project_context("退款周期")
            .to_string()
            .contains("工作日"));
        assert_eq!(store.recall("退款", true).unwrap()["total"], 0);
        let tmp = store.save("退款周期", "新规定", None).unwrap();
        assert!(store
            .rollback(&a.id, 1, &rev_of(&d), Actor::user("panel"))
            .is_err());
        store.delete(&tmp.id, &rev_of(&tmp)).unwrap();
        let restored = store
            .rollback(&a.id, 1, &rev_of(&d), Actor::user("panel"))
            .unwrap();
        assert_eq!(restored.title, a.title);
        assert!(store
            .rollback(&a.id, 2, &rev_of(&restored), Actor::user("panel"))
            .is_err());
        store.delete(&a.id, &rev_of(&restored)).unwrap();
        let last = store.history(Some(&a.id)).unwrap();
        assert_eq!(last.len(), 4);
        assert!(store.purge(&a.id, &rev_of(&d)).is_err());
        let sibling_path = rt.workspace_root.join("sibling");
        fs::create_dir(&sibling_path).unwrap();
        let sibling = ProjectMemory::open(&rt.outer_home, &sibling_path).unwrap();
        let latest = rev_of(&last[0].entry);
        assert!(sibling.history(Some(&a.id)).is_err());
        assert!(sibling
            .rollback(&a.id, 1, &latest, Actor::user("panel"))
            .is_err());
        assert!(sibling.purge(&a.id, &latest).is_err());
        store.purge(&a.id, &latest).unwrap();
        assert!(!store.log_path(&a.id).exists());
        assert!(store.history(Some(&a.id)).is_err());
        assert_eq!(store.history(None).unwrap().len(), 3);
        assert_eq!(store.list().unwrap(), [b]);
    }

    #[test]
    fn timeline_isolates_a_broken_head_and_keeps_deleted_neighbors_restorable() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let store = &fixture.runtime.project_memory;
        let first = store.save("受众", "个人", None).unwrap();
        let edited = store
            .save("受众", "团队", Some((&first.id, &rev_of(&first))))
            .unwrap();
        let other = store.save("主色", "天青色", None).unwrap();
        store.delete(&other.id, &rev_of(&other)).unwrap();
        assert_eq!(store.timeline().unwrap(), (store.history(None).unwrap(), 0));

        // Corrupt only v2 without changing the committed length. The intact
        // v1 must not surface as a fallback for either browsing or rollback.
        let path = store.log_path(&first.id);
        let mut bytes = fs::read(&path).unwrap();
        let second = bytes.iter().position(|b| *b == b'\n').unwrap() + 1;
        bytes[second] = b'!';
        fs::write(path, bytes).unwrap();
        assert!(store.history(None).is_err());
        assert!(store.history(Some(&first.id)).is_err());
        assert!(store
            .rollback(&first.id, 1, &rev_of(&edited), Actor::user("panel"))
            .is_err());

        let (rows, unavailable) = store.timeline().unwrap();
        assert_eq!(unavailable, 1);
        assert_eq!(rows, store.history(Some(&other.id)).unwrap());
        assert_eq!(rows[0].action, "deleted");
        let stamp = rev_of(&rows[0].entry);
        let restored = store
            .rollback(&other.id, 1, &stamp, Actor::user("panel"))
            .unwrap();
        assert_eq!(restored.content, other.content);
        let (rows, unavailable) = store.timeline().unwrap();
        assert_eq!(unavailable, 1);
        assert_eq!(rows[0].entry, restored);
        assert_eq!(rows[0].restored_from, Some(1));
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn timeline_counts_every_missing_or_truncated_note_but_propagates_catalog_errors() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let store = &fixture.runtime.project_memory;
        assert_eq!(store.timeline().unwrap(), (vec![], 0));
        let live = store.save("受众", "团队", None).unwrap();
        let deleted = store.save("主色", "天青色", None).unwrap();
        store.delete(&deleted.id, &rev_of(&deleted)).unwrap();
        fs::remove_file(store.log_path(&live.id)).unwrap();
        fs::write(store.log_path(&deleted.id), b"short").unwrap();
        assert_eq!(store.timeline().unwrap(), (vec![], 2));
        assert!(store.history(None).is_err());
        assert!(store.history(Some(&deleted.id)).is_err());

        fs::write(store.home().join("notes.json"), b"{").unwrap();
        assert!(store.timeline().is_err());
    }

    #[test]
    fn uncommitted_tails_are_invisible_and_partial_logs_cannot_overwrite_live_notes() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let store = &fixture.runtime.project_memory;
        let first = store.save("标题", "正文\n第二行", None).unwrap();
        let path = store.log_path(&first.id);
        let prior = store.history_bytes().unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"uncommitted")
            .unwrap();
        assert_eq!(store.history(None).unwrap().len(), 1);
        assert_eq!(store.history_bytes().unwrap(), prior);
        let edited = store
            .save("新标题", "新正文", Some((&first.id, &rev_of(&first))))
            .unwrap();
        let rows = store.history(None).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].entry, first);
        assert_eq!(
            store.history_bytes().unwrap(),
            path.metadata().unwrap().len()
        );
        assert!(!fs::read_to_string(&path).unwrap().contains("uncommitted"));
        fs::write(&path, b"short").unwrap();
        assert!(store.history(None).is_err());
        assert!(store.delete(&first.id, &rev_of(&edited)).is_err());
        assert_eq!(store.list().unwrap(), [edited]);
    }

    #[test]
    fn merge_and_dismiss_are_not_edits_and_reconfirmation_is_attributed() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let rt = &fixture.runtime;
        let store = &rt.project_memory;
        let human = store.save("品牌主色", "天青色", None).unwrap();
        let automatic = store
            .save_as("品牌主色：", "天青色", None, Actor::agent())
            .unwrap();
        let before = store.history(None).unwrap();
        let report = store.organize("r1", vec![]).unwrap().unwrap();
        store.dismiss(&report.issues[0].id).unwrap();
        assert_eq!(store.history(None).unwrap(), before);
        rt.remember_declaration("记住：品牌主色： | 天青色")
            .unwrap();
        let latest = store.history(Some(&automatic.id)).unwrap();
        assert_eq!(latest[0].action, "confirmed");
        assert_eq!(latest[0].actor.via, "chat");
        assert_eq!(latest[0].entry.source, "user");
        assert_eq!(store.save("品牌主色", "天青色", None).unwrap(), human);
        assert_eq!(store.history(None).unwrap().len(), 3);
    }
}
