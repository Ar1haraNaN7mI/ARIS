//! Restore selected differences, retaining everything else from the current
//! entry. Segment numbers are meaningful only for an exact comparison.
use super::{validate, Actor, Entry, ProjectMemory, ReferenceKey, Restoration, Revision};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

mod diff;
#[cfg(test)]
mod tests;

const STALE: &str = "记忆或对比分段已变化，请刷新历史后重新选择。";

/// Unchanged spans occur just once on the wire. Empty old/new text is
/// significant: restoring a removal or insertion needs the empty side too.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Segment {
    pub current: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part: Option<usize>,
}

impl Segment {
    /// Use the same alignment for comparisons, notifications and selection.
    pub fn compare(current: &str, previous: &str) -> Vec<Self> {
        diff::segments(current, previous)
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PartialPreview {
    pub id: String,
    pub version: u64,
    pub base_version: u64,
    pub updated_at: DateTime<Utc>,
    pub current_title: String,
    pub previous_title: String,
    pub segments: Vec<Segment>,
    pub digest: String,
}

/// Both input versions already live in this note's append-only log. Keep
/// only the operator's choices and version links in the new revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartialRestore {
    pub from_version: u64,
    pub base_version: u64,
    pub title: bool,
    pub parts: Vec<usize>,
}

impl ProjectMemory {
    /// Read only the two committed revisions needed for each already-recalled
    /// change. Do not diff a newer head against an outdated prompt snapshot.
    pub(in crate::project_memory) fn visit_comparisons(
        &self,
        pairs: &[(ReferenceKey, ReferenceKey)],
        mut visit: impl FnMut(&Revision, &Revision),
    ) -> Result<()> {
        if pairs.is_empty() {
            return Ok(());
        }
        let state = self.catalog()?;
        let entries: std::collections::HashMap<_, _> = state
            .entries
            .iter()
            .map(|entry| (&entry.id, entry))
            .collect();
        for (old, now) in pairs {
            if old.id != now.id || old.updated_at >= now.updated_at {
                continue;
            }
            let Some(head) = state.heads.get(&now.id) else {
                continue;
            };
            if head.deleted || head.updated_at != now.updated_at {
                continue;
            }
            let Ok(rows) = self.selected_revisions(
                &now.id,
                Some(head),
                entries.get(&now.id).copied(),
                |row| row.entry.updated_at == old.updated_at,
            ) else {
                continue;
            };
            if let [previous, current] = rows.as_slice() {
                if previous.action != "deleted" {
                    visit(previous, current);
                }
            }
        }
        Ok(())
    }

    pub fn preview_partial(
        &self,
        id: &str,
        target: u64,
        updated_at: &str,
    ) -> Result<PartialPreview> {
        let state = self.catalog()?;
        let head = state
            .heads
            .get(id)
            .context("当前项目未找到可对比的历史版本")?;
        ensure!(!head.deleted, "记忆已删除，请先恢复完整版本。");
        ensure!(target > 0 && target < head.version, "请选择早于当前的版本");
        ensure!(
            head.updated_at == updated_at.parse::<DateTime<Utc>>()?,
            STALE
        );
        let live = state.entries.iter().find(|e| e.id == id);
        let rows = self.selected_revisions(id, Some(head), live, |r| r.version == target)?;
        let [old, current] = rows.as_slice() else {
            anyhow::bail!("指定版本不存在");
        };
        ensure!(old.action != "deleted", "请选择删除前的版本");
        let mut preview = PartialPreview {
            id: id.into(),
            version: target,
            base_version: current.version,
            updated_at: current.entry.updated_at,
            current_title: current.entry.title.clone(),
            previous_title: old.entry.title.clone(),
            segments: Segment::compare(&current.entry.content, &old.entry.content),
            digest: String::new(),
        };
        // A change of project, version, contents or segmentation must never
        // cause an old selection to silently restore a different passage.
        let mut hash = Sha256::new();
        hash.update(b"aris-partial-restore-v1\0");
        hash.update(self.home().as_os_str().as_encoded_bytes());
        serde_json::to_writer(&mut hash, &(old.entry.updated_at, &preview))?;
        preview.digest = format!("{:x}", hash.finalize());
        Ok(preview)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn restore_partial(
        &self,
        id: &str,
        target: u64,
        updated_at: &str,
        digest: &str,
        title: bool,
        parts: &[usize],
        actor: Actor,
    ) -> Result<Entry> {
        ensure!(actor.kind == "user", "仅用户可局部回滚项目记忆");
        ensure!(title || !parts.is_empty(), "请选择标题或至少一处正文改动。");
        // Compute the potentially expensive alignment without blocking
        // concurrent saves. Only the original committed head can advance.
        let preview = self.preview_partial(id, target, updated_at)?;
        ensure!(preview.digest == digest, STALE);
        let renamed = title && preview.current_title != preview.previous_title;
        ensure!(!title || renamed, "两个版本的标题相同，请取消标题选择。");
        let mut selected = parts.to_vec();
        selected.sort_unstable();
        ensure!(
            selected.first() != Some(&0) && !selected.windows(2).any(|s| s[0] == s[1]),
            "请使用预览中不重复的改动编号。"
        );
        let mut missing = selected.iter().copied().peekable();
        let mut content = String::new();
        for segment in &preview.segments {
            let replacement = match segment.part {
                Some(part) if missing.next_if_eq(&part).is_some() => {
                    segment.previous.as_deref().context(STALE)?
                }
                _ => &segment.current,
            };
            content.push_str(replacement);
        }
        ensure!(missing.next().is_none(), "所选改动编号不存在，请重新预览。");
        let next_title = if renamed {
            preview.previous_title
        } else {
            preview.current_title
        };
        validate(&next_title, &content)?;

        let (_lock, mut state) = self.locked_catalog()?;
        let head = state.heads.get(id).context(STALE)?;
        ensure!(
            !head.deleted
                && head.version == preview.base_version
                && head.updated_at == preview.updated_at,
            STALE
        );
        let mut entry = state
            .entries
            .iter()
            .find(|e| e.id == id)
            .context(STALE)?
            .clone();
        ensure!(
            renamed || entry.content != content,
            "所选内容与当前版本相同。"
        );
        let key = next_title.to_lowercase();
        ensure!(
            !state
                .entries
                .iter()
                .any(|e| e.id != id && e.title.to_lowercase() == key),
            "当前已有同名记忆，请保留当前标题或先处理重名。"
        );
        entry.title = next_title;
        entry.content = content;
        entry.source = "user".into();
        let selection = PartialRestore {
            from_version: target,
            base_version: preview.base_version,
            title: renamed,
            parts: selected,
        };
        self.commit_revision(
            &mut state,
            entry,
            actor,
            "edited",
            Some(Restoration::Partial(selection)),
            vec![],
        )
    }
}
