//! A project milestone pins committed revisions, never a second copy of their
//! bodies. The only durable write of a restore is publishing all heads together.
use super::{atomic_write, sensitive, validate, Actor, Catalog, Entry, ProjectMemory};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
};
use uuid::Uuid;

pub(in crate::project_memory) mod suggestions;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemoryMilestone {
    pub id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MilestonePick {
    pub id: String,
    pub updated_at: DateTime<Utc>,
}

/// Repeated restores of one milestone form distinct groups in the timeline.
/// Names stay out of the log so removing a milestone removes its private name.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MilestoneRestore {
    pub id: String,
    pub batch: String,
}

#[derive(Debug, Serialize)]
pub struct MilestonePreview {
    pub milestone: MemoryMilestone,
    pub guard: String,
    pub restorable: bool,
    pub items: Vec<MilestoneItem>,
}

#[derive(Debug, Serialize)]
pub struct MilestoneItem {
    pub status: String,
    pub version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Entry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<Entry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl MilestoneItem {
    fn unavailable(version: u64, reason: &str) -> Self {
        Self {
            status: "unavailable".into(),
            version,
            target: None,
            current: None,
            current_version: None,
            reason: Some(reason.into()),
        }
    }

    fn needs_restore(&self) -> bool {
        matches!(self.status.as_str(), "changed" | "deleted")
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    schema: u8,
    project: String,
    records: Vec<Record>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    milestone: MemoryMilestone,
    pins: Vec<Pin>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    // Use the history log key. After purge, no id, title or body is available
    // even if a new note is created under exactly the same title.
    key: String,
    version: u64,
    digest: String,
}

const BROKEN: &str = "项目快照文件异常，已保留原文件。";
const STALE: &str = "快照中的记忆已变化，请重新预览后再恢复。";
const MISSING: &str = "当前项目未找到此快照，请刷新快照列表。";

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name == name.trim()
        && !sensitive(name)
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
}

fn digest(data: impl Serialize) -> Result<String> {
    let mut h = Sha256::new();
    serde_json::to_writer(&mut h, &data)?;
    Ok(format!("{:x}", h.finalize()))
}

fn key(id: &str) -> String {
    format!("{:x}", Sha256::digest(id.as_bytes()))
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_pins(pins: &[Pin]) -> bool {
    let mut keys = HashSet::new();
    !pins.is_empty()
        && pins.iter().all(|p| {
            p.version > 0 && keys.insert(&p.key) && valid_hash(&p.key) && valid_hash(&p.digest)
        })
}

impl Index {
    fn check_name(&self, name: &str) -> Result<()> {
        ensure!(name_ok(name), "请填写单行快照名称，并移除密钥或密码。");
        let lower = name.to_lowercase();
        ensure!(
            !self
                .records
                .iter()
                .any(|r| r.milestone.name.to_lowercase() == lower),
            "已有同名快照，请换一个名称。"
        );
        Ok(())
    }
}

impl ProjectMemory {
    fn milestone_index(&self) -> Result<Index> {
        let project = format!(
            "{:x}",
            Sha256::digest(self.workspace.as_os_str().as_encoded_bytes())
        );
        let bytes = match fs::read(self.home.join("milestones.json")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Index {
                    schema: 1,
                    project,
                    records: vec![],
                })
            }
            Err(e) => return Err(e).context(BROKEN),
        };
        let index: Index = serde_json::from_slice(&bytes).context(BROKEN)?;
        ensure!(index.schema == 1 && index.project == project, BROKEN);
        let mut ids = HashSet::new();
        for record in &index.records {
            let meta = &record.milestone;
            ensure!(
                Uuid::parse_str(&meta.id).is_ok()
                    && ids.insert(&meta.id)
                    && name_ok(&meta.name)
                    && meta.count == record.pins.len()
                    && valid_pins(&record.pins),
                BROKEN
            );
        }
        Ok(index)
    }

    fn publish_milestones(&self, index: &Index) -> Result<()> {
        atomic_write(
            &self.home.join("milestones.json"),
            &serde_json::to_vec(index)?,
        )
    }

    pub fn milestones(&self) -> Result<Vec<MemoryMilestone>> {
        let _lock = self.lock_notes()?;
        Ok(self
            .milestone_index()?
            .records
            .into_iter()
            .map(|r| r.milestone)
            .collect())
    }

    pub fn create_milestone(
        &self,
        name: &str,
        entries: &[MilestonePick],
    ) -> Result<MemoryMilestone> {
        let name = name.trim();
        ensure!(!entries.is_empty(), "请选择要保存的项目记忆。");
        let (_lock, state) = self.locked_catalog()?;
        let mut index = self.milestone_index()?;
        index.check_name(name)?;
        let live: HashMap<_, _> = state.entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut selected = HashSet::new();
        let mut pins = Vec::with_capacity(entries.len());
        for pick in entries {
            ensure!(
                !pick.id.trim().is_empty() && selected.insert(&pick.id),
                "请选择不同的项目记忆。"
            );
            let entry = live
                .get(pick.id.as_str())
                .copied()
                .context("所选记忆已移除，请刷新后重新选择。")?;
            ensure!(
                entry.updated_at == pick.updated_at,
                "所选记忆已修改，请刷新后重新选择。"
            );
            validate(&entry.title, &entry.content)?;
            let head = state.heads.get(&pick.id);
            // A new bookmark must never point past a damaged committed log.
            self.selected_revisions(&pick.id, head, Some(entry), |_| false)?;
            pins.push(Pin {
                key: key(&pick.id),
                version: head.map_or(1, |h| h.version),
                digest: digest(entry)?,
            });
        }
        let milestone = MemoryMilestone {
            id: Uuid::new_v4().to_string(),
            name: name.to_owned(),
            created_at: Utc::now(),
            count: pins.len(),
        };
        index.records.insert(
            0,
            Record {
                milestone: milestone.clone(),
                pins,
            },
        );
        self.publish_milestones(&index)?;
        Ok(milestone)
    }

    pub fn remove_milestone(&self, id: &str) -> Result<()> {
        let _lock = self.lock_notes()?;
        let mut index = self.milestone_index()?;
        let position = index
            .records
            .iter()
            .position(|r| r.milestone.id == id)
            .context(MISSING)?;
        index.records.remove(position);
        self.publish_milestones(&index)
    }

    pub fn preview_milestone(&self, id: &str) -> Result<MilestonePreview> {
        let (_lock, state) = self.locked_catalog()?;
        self.preview_milestone_locked(&state, id)
    }

    fn preview_milestone_locked(&self, state: &Catalog, id: &str) -> Result<MilestonePreview> {
        let index = self.milestone_index()?;
        let record = index
            .records
            .into_iter()
            .find(|r| r.milestone.id == id)
            .context(MISSING)?;
        self.preview_record(state, &index.project, record)
    }

    fn preview_record(
        &self,
        state: &Catalog,
        project: &str,
        record: Record,
    ) -> Result<MilestonePreview> {
        let live: HashMap<_, _> = state.entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let by_key: HashMap<_, _> = state
            .heads
            .keys()
            .map(String::as_str)
            .chain(live.keys().copied())
            .map(|id| (key(id), id))
            .collect();
        let mut items = Vec::with_capacity(record.pins.len());
        for pin in &record.pins {
            let Some(&id) = by_key.get(&pin.key) else {
                items.push(MilestoneItem::unavailable(
                    pin.version,
                    "原记忆已永久清除或缺失。",
                ));
                continue;
            };
            let current = live.get(id).copied();
            let rows = self.selected_revisions(id, state.heads.get(id), current, |r| {
                r.version == pin.version
            });
            let Ok(rows) = rows else {
                items.push(MilestoneItem::unavailable(
                    pin.version,
                    "版本文件无法读取，请检查项目记忆历史。",
                ));
                continue;
            };
            let Some(target) = rows
                .iter()
                .find(|r| r.version == pin.version && r.action != "deleted")
                .map(|r| &r.entry)
            else {
                items.push(MilestoneItem::unavailable(pin.version, "原版本已缺失。"));
                continue;
            };
            if digest(target)? != pin.digest || validate(&target.title, &target.content).is_err() {
                items.push(MilestoneItem::unavailable(
                    pin.version,
                    "原版本与快照记录不一致。",
                ));
                continue;
            }
            let status = match current {
                None => "deleted",
                Some(e) if e.title == target.title && e.content == target.content => "unchanged",
                Some(_) => "changed",
            };
            items.push(MilestoneItem {
                status: status.into(),
                version: pin.version,
                target: Some(target.clone()),
                current: current.cloned(),
                current_version: rows.last().map(|r| r.version),
                reason: None,
            });
        }

        // Compare the final set of titles. A and B may swap names together;
        // no intermediate state should prevent a valid swap or become visible.
        let selected: HashSet<_> = items
            .iter()
            .filter_map(|i| i.target.as_ref().map(|e| e.id.clone()))
            .collect();
        let mut titles: HashSet<_> = state
            .entries
            .iter()
            .filter(|e| !selected.contains(&e.id))
            .map(|e| e.title.to_lowercase())
            .collect();
        for item in &mut items {
            if let Some(target) = &item.target {
                if !titles.insert(target.title.to_lowercase()) {
                    item.status = "conflict".into();
                    item.reason = Some("恢复后会与另一条记忆同名，请先修改重名标题。".into());
                }
            }
        }
        let guard = digest((
            "aris-memory-milestone-v1",
            project,
            &record.milestone,
            &items,
        ))?;
        let restorable = items.iter().any(MilestoneItem::needs_restore)
            && items
                .iter()
                .all(|item| item.needs_restore() || item.status == "unchanged");
        Ok(MilestonePreview {
            milestone: record.milestone,
            guard,
            restorable,
            items,
        })
    }

    pub fn restore_milestone(&self, id: &str, guard: &str, actor: Actor) -> Result<Vec<Entry>> {
        ensure!(actor.kind == "user", "仅用户可恢复项目快照。");
        let (_lock, mut state) = self.locked_catalog()?;
        let preview = self.preview_milestone_locked(&state, id)?;
        ensure!(guard == preview.guard, STALE);
        ensure!(preview.restorable, "快照无变动或仍有冲突，请重新预览。");
        let restored = self.stage_milestone(&mut state, preview, actor)?;
        // Before this atomic rename, every append is an uncommitted tail.
        // On failure readers still see the old catalog; the next writer
        // replaces the tail using the old byte offset under this same lock.
        self.publish(&state)?;
        Ok(restored)
    }

    fn stage_milestone(
        &self,
        state: &mut Catalog,
        preview: MilestonePreview,
        actor: Actor,
    ) -> Result<Vec<Entry>> {
        let origin = MilestoneRestore {
            id: preview.milestone.id,
            batch: Uuid::new_v4().to_string(),
        };
        let mut restored = Vec::new();
        for item in preview
            .items
            .into_iter()
            .filter(MilestoneItem::needs_restore)
        {
            let mut target = item.target.context(BROKEN)?;
            target.source = "user".into();
            let (entry, _, _) = self.stage_revision(
                state,
                target,
                actor.clone(),
                "rollback",
                Some(super::Restoration::Full(item.version)),
                vec![],
                Some(origin.clone()),
            )?;
            restored.push(entry);
        }
        Ok(restored)
    }
}
