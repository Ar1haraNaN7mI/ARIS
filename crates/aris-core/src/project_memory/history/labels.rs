//! Private bookmarks for an exact historical revision. Keep them out of
//! Revision, the recall catalog, reviewer prompts and model-visible tools.
//! Each note has an independent atomic file under the existing notes lock.
use super::{atomic_write, sensitive, ProjectMemory, Revision};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::PathBuf,
};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct VersionLabel {
    pub id: String,
    pub version: u64,
    pub updated_at: DateTime<Utc>,
    pub labels: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct VersionLabels {
    pub labels: Vec<VersionLabel>,
    pub labels_unavailable: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    schema: u8,
    versions: Vec<VersionLabel>,
}

const BROKEN: &str = "本条记忆的标签文件异常，已保留原文件。";
const STALE: &str = "此版本的标签已在其他窗口修改，请刷新历史后再编辑。";
const MISSING: &str = "请从当前项目选择一个可恢复的记忆版本。";

fn normalize(values: &[String]) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut labels = Vec::new();
    for raw in values {
        let label = raw.trim();
        ensure!(
            !label.is_empty()
                && !label
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
            "请填写单行标签。"
        );
        ensure!(!sensitive(label), "标签疑似包含密钥或密码，请移除后保存。");
        if seen.insert(label) {
            labels.push(label.to_owned());
        }
    }
    Ok(labels)
}

impl ProjectMemory {
    fn labels_path(&self, id: &str) -> PathBuf {
        self.log_path(id).with_extension("labels.json")
    }

    fn label_book(&self, id: &str) -> Result<BTreeMap<u64, VersionLabel>> {
        let bytes = match fs::read(self.labels_path(id)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => return Err(e).context(BROKEN),
        };
        let book: Book = serde_json::from_slice(&bytes).context(BROKEN)?;
        ensure!(book.schema == 1, BROKEN);
        let mut entries = BTreeMap::new();
        for item in book.versions {
            ensure!(
                item.id == id
                    && item.version > 0
                    && !item.labels.is_empty()
                    && normalize(&item.labels)? == item.labels,
                BROKEN
            );
            ensure!(entries.insert(item.version, item).is_none(), BROKEN);
        }
        Ok(entries)
    }

    /// The pending purge marker owns cleanup, even after an interrupted
    /// purge. A damaged file need not be parsed in order to remove it.
    pub(super) fn forget_version_labels(&self, id: &str) -> Result<()> {
        match fs::remove_file(self.labels_path(id)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).context("清除版本标签失败，请刷新后重试。"),
        }
    }

    /// Pair labels with the caller's exact committed history snapshot. A
    /// concurrent append can add a label outside that snapshot, which is
    /// not an error. Never attach it by note title or by version alone.
    pub fn version_labels(&self, versions: &[Revision]) -> Result<VersionLabels> {
        let mut result = VersionLabels::default();
        if versions.is_empty() {
            return Ok(result);
        }
        let _guard = self.lock_notes()?;
        let state = self.catalog()?;
        let mut notes = BTreeMap::<&str, HashMap<u64, &Revision>>::new();
        for row in versions {
            notes
                .entry(&row.entry.id)
                .or_default()
                .insert(row.version, row);
        }
        for (id, versions) in notes {
            if state.pending_purge.as_deref() == Some(id) {
                continue;
            }
            let Ok(book) = self.label_book(id) else {
                result.labels_unavailable.push(id.into());
                continue;
            };
            let mut matches = Vec::new();
            for item in book.into_values() {
                let Some(row) = versions.get(&item.version) else {
                    continue;
                };
                if row.action == "deleted" || row.entry.updated_at != item.updated_at {
                    result.labels_unavailable.push(id.into());
                    matches.clear();
                    break;
                }
                matches.push(item);
            }
            result.labels.extend(matches);
        }
        Ok(result)
    }

    /// Compare only the target revision's annotation. A newer body or an
    /// unrelated label edit cannot move or invalidate this bookmark.
    pub fn set_version_labels(
        &self,
        id: &str,
        version: u64,
        updated_at: &str,
        expected: &[String],
        labels: &[String],
    ) -> Result<VersionLabel> {
        let stamp: DateTime<Utc> = updated_at.parse().context(MISSING)?;
        ensure!(version > 0 && !id.trim().is_empty(), MISSING);
        let labels = normalize(labels)?;
        let (_lock, state) = self.locked_catalog()?;
        let mut book = self.label_book(id)?;
        let live = state.entries.iter().find(|e| e.id == id);
        let rows = self.selected_revisions(id, state.heads.get(id), live, |row| {
            row.version == version || book.contains_key(&row.version)
        })?;
        let row = rows
            .iter()
            .find(|row| row.version == version)
            .context(MISSING)?;
        ensure!(
            row.action != "deleted" && row.entry.updated_at == stamp,
            MISSING
        );
        let mut verified = 0;
        for item in &rows {
            if let Some(stored) = book.get(&item.version) {
                ensure!(
                    stored.updated_at == item.entry.updated_at && item.action != "deleted",
                    BROKEN
                );
                verified += 1;
            }
        }
        ensure!(verified == book.len(), BROKEN);
        let previous = book
            .get(&version)
            .map_or(&[][..], |item| item.labels.as_slice());
        ensure!(expected == previous, STALE);
        let record = VersionLabel {
            id: id.into(),
            version,
            updated_at: stamp,
            labels,
        };
        if record.labels == previous {
            return Ok(record);
        }
        if record.labels.is_empty() {
            book.remove(&version);
        } else {
            book.insert(version, record.clone());
        }
        if book.is_empty() {
            self.forget_version_labels(id)?;
        } else {
            let doc = Book {
                schema: 1,
                versions: book.into_values().collect(),
            };
            atomic_write(&self.labels_path(id), &serde_json::to_vec(&doc)?)?;
        }
        Ok(record)
    }
}
