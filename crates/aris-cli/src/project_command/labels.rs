//! Local annotations for a specific project memory revision.
use anyhow::{ensure, Context, Result};
use aris_core::project_memory::{ProjectMemory, Revision, VersionLabel, VersionLabels};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::Write;

#[cfg(test)]
mod tests;

fn parse_label(value: &str) -> Result<String, String> {
    let label = value.trim();
    if label.is_empty()
        || label
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("请输入非空标签，标签中请勿使用换行等控制字符".into());
    }
    Ok(label.to_owned())
}

#[derive(clap::Args, Debug, Clone, Default)]
pub(crate) struct Filter {
    /// 只显示含此标签的版本，精确匹配并区分大小写
    #[arg(long, value_parser = parse_label)]
    label: Option<String>,
    /// 只显示已添加标签的版本
    #[arg(long)]
    labeled: bool,
}

#[derive(Serialize)]
pub(super) struct Row<'a> {
    #[serde(flatten)]
    pub revision: &'a Revision,
    pub labels: &'a [String],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub labels_unavailable: bool,
}

impl Filter {
    // Filter only the output rows. The renderer still resolves authors,
    // rollbacks and changes against the original, unfiltered version list.
    pub(super) fn select<'a>(
        &self,
        versions: &'a [Revision],
        tags: &'a VersionLabels,
    ) -> Vec<Row<'a>> {
        let by_version: HashMap<_, _> = tags
            .labels
            .iter()
            .map(|v| {
                (
                    (v.id.as_str(), v.version, v.updated_at),
                    v.labels.as_slice(),
                )
            })
            .collect();
        let unavailable: HashSet<_> = tags.labels_unavailable.iter().map(String::as_str).collect();
        versions
            .iter()
            .filter_map(|revision| {
                let entry = &revision.entry;
                let labels_unavailable = unavailable.contains(entry.id.as_str());
                let labels = by_version
                    .get(&(entry.id.as_str(), revision.version, entry.updated_at))
                    .copied()
                    .unwrap_or_default();
                let matches = match &self.label {
                    Some(label) => !labels_unavailable && labels.contains(label),
                    None => !self.labeled || (!labels_unavailable && !labels.is_empty()),
                };
                matches.then_some(Row {
                    revision,
                    labels,
                    labels_unavailable,
                })
            })
            .collect()
    }
}

#[derive(clap::Args, Debug, Clone)]
pub(crate) struct Edit {
    /// 项目记忆 ID，见 aris memory history
    id: String,
    /// 目标版本号。删除事件无法添加标签
    #[arg(value_parser = clap::value_parser!(u64).range(1..))]
    version: u64,
    /// 添加标签，可重复使用。省略增删选项时只查看
    #[arg(long, value_name = "LABEL", value_parser = parse_label)]
    add: Vec<String>,
    /// 移除标签，可重复使用。区分大小写
    #[arg(long, value_name = "LABEL", value_parser = parse_label)]
    remove: Vec<String>,
    /// 输出此版本的完整标签列表和原版本时间
    #[arg(long)]
    json: bool,
}

impl Edit {
    pub(super) fn run(self, store: &ProjectMemory, mut out: impl Write) -> Result<()> {
        let history = store.history(Some(&self.id))?;
        let target = history
            .iter()
            .find(|v| v.version == self.version)
            .with_context(|| format!("找不到这条记忆的 v{}", self.version))?;
        let editing = !self.add.is_empty() || !self.remove.is_empty();
        ensure!(
            !editing || target.action != "deleted",
            "删除事件无法设置标签，请选择保留正文的版本。"
        );
        let tags = store.version_labels(&history)?;
        ensure!(
            !tags.labels_unavailable.contains(&self.id),
            "此记忆的版本标签暂时无法读取。"
        );
        let mut result = tags
            .labels
            .into_iter()
            .find(|v| {
                v.id == self.id
                    && v.version == self.version
                    && v.updated_at == target.entry.updated_at
            })
            .unwrap_or_else(|| VersionLabel {
                id: self.id.clone(),
                version: self.version,
                updated_at: target.entry.updated_at,
                labels: Vec::new(),
            });
        if editing {
            let remove: HashSet<_> = self.remove.into_iter().collect();
            let mut next = result.labels.clone();
            next.retain(|label| !remove.contains(label));
            ensure!(
                self.add.iter().all(|label| !remove.contains(label)),
                "请核对参数，同一标签同时出现在添加和移除列表中。"
            );
            // Core deduplicates while preserving first occurrence and validates
            // all additions under the same rules as edits in the desktop UI.
            next.extend(self.add);
            result = store.set_version_labels(
                &self.id,
                self.version,
                &target.entry.updated_at.to_rfc3339(),
                &result.labels,
                &next,
            )?;
        }
        if self.json {
            serde_json::to_writer(&mut out, &result)?;
            writeln!(out)?;
        } else {
            let labels = if result.labels.is_empty() {
                "暂无标签".to_owned()
            } else {
                result.labels.join(" · ")
            };
            writeln!(out, "{}  v{}  标签  {labels}", result.id, result.version)?;
        }
        Ok(())
    }
}
