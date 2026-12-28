//! Review suggestions are local bookmarks, not edits or restore permissions.
//! The review and the inbox contain no copies of note text, titles or IDs.
use super::*;
use crate::project_memory::{MemoryReference, ReferenceKey};
use std::collections::BTreeSet;

mod selection;
#[cfg(test)]
mod tests;

pub(crate) struct MilestoneEvidence {
    pub session_id: String,
    pub turn_id: String,
    pub references: Vec<MemoryReference>,
    pub writes: Vec<ReferenceKey>,
    pub delivery: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MilestoneSuggestion {
    pub id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub count: usize,
    pub reason: String,
    pub kind: String,
    pub review_id: String,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reason {
    BeforeBatch,
    Decision,
    Delivery,
    Search,
    Batch,
    Citation,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    id: String,
    review_id: String,
    created_at: DateTime<Utc>,
    kind: Reason,
    pins: Vec<Pin>,
}

impl Pending {
    fn summary(&self) -> MilestoneSuggestion {
        let count = self.pins.len();
        let (kind, label, reason) = match self.kind {
            Reason::BeforeBatch => (
                "before_batch",
                "批量修改前",
                format!("本次任务改写了 {count} 条已有记忆。建议保留每条首次改写前的版本。"),
            ),
            Reason::Decision => (
                "decision",
                "协作结论",
                format!("智能体在本轮把协作决策或共同完成的成果写入了 {count} 条记忆。"),
            ),
            Reason::Delivery => (
                "delivery",
                "交付引用",
                format!("本次团队交付明确引用了 {count} 条项目记忆。"),
            ),
            Reason::Search => (
                "search",
                "交付检索",
                format!("交付回合主动检索到 {count} 条记忆，可核对当时的检索结果。"),
            ),
            Reason::Batch => (
                "batch",
                "本轮写入",
                format!("本轮智能体共写入 {count} 条记忆，建议一起保留本轮写入的最后版本。"),
            ),
            Reason::Citation => (
                "citation",
                "答复引用",
                format!("本轮答复明确引用了 {count} 条项目记忆。"),
            ),
        };
        MilestoneSuggestion {
            id: self.id.clone(),
            name: format!(
                "{label} · {} · {}",
                self.created_at.format("%Y-%m-%d %H:%M UTC"),
                &self.id[..8]
            ),
            created_at: self.created_at,
            count,
            kind: kind.into(),
            reason,
            review_id: self.review_id.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Board {
    schema: u8,
    project: String,
    pending: Vec<Pending>,
    closed: BTreeSet<String>,
}

const FILE: &str = "milestone-suggestions.json";
const INVALID: &str = "快照建议记录异常，已保留原文件。";
const GONE: &str = "当前项目中已找不到这条建议，请刷新列表。";

fn fingerprint(pins: &[Pin]) -> Result<String> {
    let mut ordered: Vec<_> = pins.iter().collect();
    ordered.sort_unstable_by_key(|p| &p.key);
    digest(ordered)
}

impl Board {
    fn find(&self, id: &str) -> Result<&Pending> {
        self.pending.iter().find(|p| p.id == id).context(GONE)
    }

    fn close(&mut self, id: &str) -> Result<()> {
        let signature = fingerprint(&self.find(id)?.pins)?;
        self.pending.retain(|p| p.id != id);
        self.closed.insert(signature);
        Ok(())
    }
}

impl ProjectMemory {
    fn suggestion_board(&self, index: &Index) -> Result<Board> {
        let bytes = match fs::read(self.home.join(FILE)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Board {
                    schema: 1,
                    project: index.project.clone(),
                    pending: vec![],
                    closed: BTreeSet::new(),
                })
            }
            Err(e) => return Err(e).context(INVALID),
        };
        let mut board: Board = serde_json::from_slice(&bytes).context(INVALID)?;
        ensure!(
            board.schema == 1
                && board.project == index.project
                && board.closed.iter().all(|s| valid_hash(s)),
            INVALID
        );
        let mut ids = HashSet::new();
        let mut seen = HashSet::new();
        for p in &board.pending {
            ensure!(
                Uuid::parse_str(&p.id).is_ok()
                    && p.id.is_ascii()
                    && ids.insert(&p.id)
                    && valid_hash(&p.review_id)
                    && valid_pins(&p.pins)
                    && seen.insert(fingerprint(&p.pins)?),
                INVALID
            );
        }
        // Publication of the real snapshot is the commit point. A failed
        // cleanup cannot resurrect an accepted item or permit a second save.
        if !board.pending.is_empty() {
            let saved = index
                .records
                .iter()
                .map(|r| fingerprint(&r.pins))
                .collect::<Result<HashSet<_>>>()?;
            let mut pending = Vec::new();
            for p in board.pending {
                let signature = fingerprint(&p.pins)?;
                if saved.contains(&signature)
                    || index.records.iter().any(|r| r.milestone.id == p.id)
                {
                    board.closed.insert(signature);
                } else if !board.closed.contains(&signature) {
                    pending.push(p);
                }
            }
            board.pending = pending;
        }
        Ok(board)
    }

    fn publish_suggestions(&self, board: &Board) -> Result<()> {
        atomic_write(&self.home.join(FILE), &serde_json::to_vec(board)?)
    }

    pub(crate) fn clear_milestone_suggestions(&self) -> Result<()> {
        let _lock = self.lock_notes()?;
        match fs::remove_file(self.home.join(FILE)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    pub(crate) fn suggest_milestone(
        &self,
        review_id: &str,
        turns: &[MilestoneEvidence],
    ) -> Result<Option<MilestoneSuggestion>> {
        if !turns.iter().any(selection::relevant) {
            return Ok(None);
        }
        ensure!(valid_hash(review_id), INVALID);
        let (_lock, state) = self.locked_catalog()?;
        let index = self.milestone_index()?;
        let mut board = self.suggestion_board(&index)?;
        if let Some(row) = board.pending.iter().find(|p| p.review_id == review_id) {
            return Ok(Some(row.summary()));
        }
        let Some((kind, pins)) = selection::select(self, &state, turns)? else {
            return Ok(None);
        };
        let signature = fingerprint(&pins)?;
        if board.closed.contains(&signature) {
            return Ok(None);
        }
        for group in index
            .records
            .iter()
            .map(|r| &r.pins)
            .chain(board.pending.iter().map(|p| &p.pins))
        {
            if fingerprint(group)? == signature {
                return Ok(None);
            }
        }
        let row = Pending {
            id: Uuid::new_v4().to_string(),
            review_id: review_id.to_owned(),
            created_at: Utc::now(),
            kind,
            pins,
        };
        let summary = row.summary();
        board.pending.insert(0, row);
        self.publish_suggestions(&board)?;
        Ok(Some(summary))
    }

    pub fn milestone_suggestions(&self) -> Result<Vec<MilestoneSuggestion>> {
        let _lock = self.lock_notes()?;
        let board = self.suggestion_board(&self.milestone_index()?)?;
        Ok(board.pending.iter().map(Pending::summary).collect())
    }

    pub fn dismiss_suggestion(&self, id: &str) -> Result<()> {
        let _lock = self.lock_notes()?;
        let mut board = self.suggestion_board(&self.milestone_index()?)?;
        board.close(id)?;
        self.publish_suggestions(&board)
    }

    fn inspect_suggestion(
        &self,
        state: &Catalog,
        board: &Board,
        id: &str,
    ) -> Result<MilestonePreview> {
        let row = board.find(id)?;
        let meta = row.summary();
        let record = Record {
            milestone: MemoryMilestone {
                id: meta.id,
                name: meta.name,
                created_at: meta.created_at,
                count: meta.count,
            },
            pins: row.pins.clone(),
        };
        let mut preview = self.preview_record(state, &board.project, record)?;
        preview.guard = digest((
            "aris-memory-suggestion-v1",
            &row.review_id,
            row.kind,
            &preview.guard,
        ))?;
        preview.restorable = false;
        Ok(preview)
    }

    pub fn preview_suggestion(&self, id: &str) -> Result<MilestonePreview> {
        let (_lock, state) = self.locked_catalog()?;
        let board = self.suggestion_board(&self.milestone_index()?)?;
        self.inspect_suggestion(&state, &board, id)
    }

    pub fn accept_suggestion(&self, id: &str, guard: &str, name: &str) -> Result<MemoryMilestone> {
        let (_lock, state) = self.locked_catalog()?;
        let mut index = self.milestone_index()?;
        let mut board = self.suggestion_board(&index)?;
        let preview = self.inspect_suggestion(&state, &board, id)?;
        ensure!(
            preview.guard == guard,
            "记忆或建议已变化，请重新预览后再保存。"
        );
        ensure!(
            preview.items.iter().all(|i| i.target.is_some()),
            "原版本缺失，请重新核对建议。"
        );
        let name = name.trim();
        index.check_name(name)?;
        let milestone = MemoryMilestone {
            id: id.to_owned(),
            name: name.to_owned(),
            created_at: Utc::now(),
            count: preview.items.len(),
        };
        let pins = board.find(id)?.pins.clone();
        board.close(id)?;
        index.records.insert(
            0,
            Record {
                milestone: milestone.clone(),
                pins,
            },
        );
        self.publish_milestones(&index)?;
        if let Err(error) = self.publish_suggestions(&board) {
            tracing::warn!(%error, "snapshot saved; suggestion cleanup deferred");
        }
        Ok(milestone)
    }
}
