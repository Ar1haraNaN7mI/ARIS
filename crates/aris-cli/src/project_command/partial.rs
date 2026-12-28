//! Partial rollback round-trips the exact digest printed by the preview.
//! The current head may have advanced between the two CLI invocations.
use super::history_policy;
use anyhow::{ensure, Context, Result};
use aris_core::project_memory::{Actor, PartialPreview, ProjectMemory};
use std::{collections::HashSet, io::Write};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Default, clap::Args)]
#[command(group = clap::ArgGroup::new("selection").args(["part", "title"]).multiple(true))]
pub struct Options {
    /// 仅预览差异、段号和摘要，保留当前版本
    #[arg(long, conflicts_with_all = ["digest", "part", "title"])]
    preview: bool,
    /// 将预览输出为 JSON
    #[arg(long, requires = "preview")]
    json: bool,
    /// 预览给出的完整摘要。与 --part 或 --title 一起使用
    #[arg(long, requires = "selection", value_parser = clap::builder::NonEmptyStringValueParser::new())]
    digest: Option<String>,
    /// 选择预览中的变更段号，可重复或用逗号分隔
    #[arg(long, value_delimiter = ',', requires = "digest", value_name = "N", value_parser = part_number)]
    part: Vec<usize>,
    /// 恢复所选版本的标题
    #[arg(long, requires = "digest")]
    title: bool,
}

fn part_number(text: &str) -> Result<usize, String> {
    text.parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "段号必须是从 1 开始的整数".to_owned())
}

pub(crate) fn check_selection(digest: &str, title: bool, parts: &[usize]) -> Result<()> {
    ensure!(
        !digest.trim().is_empty() && digest.trim() == digest,
        "请提供完整的预览摘要"
    );
    ensure!(title || !parts.is_empty(), "请选择要恢复的标题或正文段号");
    let mut seen = HashSet::new();
    ensure!(
        parts.iter().all(|n| *n > 0 && seen.insert(*n)),
        "段号必须为正整数且不能重复"
    );
    Ok(())
}

pub(super) fn selection(title: bool, parts: &[usize]) -> String {
    let mut fields = Vec::new();
    if title {
        fields.push("标题".to_owned());
    }
    if !parts.is_empty() {
        let nums = parts
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join("、");
        fields.push(format!("正文第 {nums} 段"));
    }
    fields.join("和")
}

impl Options {
    pub(super) fn full(&self) -> bool {
        !self.preview && !self.json && self.digest.is_none() && !self.title && self.part.is_empty()
    }

    pub(super) fn run(
        self,
        store: &ProjectMemory,
        id: &str,
        version: u64,
        updated_at: &str,
        mut out: impl Write,
    ) -> Result<()> {
        // Keep the destructive legacy command reachable only when every
        // partial option is absent, including for non-clap callers.
        if self.preview {
            ensure!(
                self.digest.is_none() && !self.title && self.part.is_empty(),
                "请先单独预览差异"
            );
            let preview = store.preview_partial(id, version, updated_at)?;
            if self.json {
                serde_json::to_writer_pretty(&mut out, &preview)?;
                writeln!(out)?;
                return Ok(());
            }
            return render(&preview, out);
        }
        ensure!(!self.json, "--json 仅用于 --preview");
        if self.full() {
            return history_policy::rollback(store, id, version, updated_at, out);
        }
        let digest = self
            .digest
            .as_deref()
            .context("请先用 --preview 获取摘要，再传入 --digest")?;
        check_selection(digest, self.title, &self.part)?;
        let mut parts = self.part;
        parts.sort_unstable();
        let before = history_policy::before_restore(store, id, updated_at);
        let entry = store.restore_partial(
            id,
            version,
            updated_at,
            digest,
            self.title,
            &parts,
            Actor::user("cli"),
        )?;
        writeln!(
            out,
            "已从 v{version} 恢复{}，并将《{}》保存为新版本。",
            selection(self.title, &parts),
            entry.title
        )?;
        history_policy::report_restore(store, &entry, before, out)
    }
}

fn render(preview: &PartialPreview, mut out: impl Write) -> Result<()> {
    let old = preview.version;
    let base = preview.base_version;
    writeln!(
        out,
        "局部回滚预览  {}  ·  当前 v{base}  ·  来源 v{old}",
        preview.id
    )?;
    let title_changed = preview.current_title != preview.previous_title;
    if title_changed {
        writeln!(
            out,
            "标题  --title\n  当前 v{base}  {}\n  来源 v{old}  {}",
            preview.current_title, preview.previous_title
        )?;
    } else {
        writeln!(out, "标题未变  {}", preview.current_title)?;
    }
    let mut first = None;
    for (index, segment) in preview.segments.iter().enumerate() {
        let (Some(part), Some(previous)) = (segment.part, segment.previous.as_deref()) else {
            continue;
        };
        first.get_or_insert(part);
        let action = if previous.is_empty() {
            "移除新增内容"
        } else if segment.current.is_empty() {
            "补回已删内容"
        } else {
            "替换"
        };
        writeln!(out, "\n第 {part} 段  ·  {action}  ·  --part {part}")?;
        // The changed span may be just a number. Keep the unchanged words
        // on the same line visible so two similar edits can be distinguished.
        let left = preview.segments[..index]
            .last()
            .filter(|s| s.part.is_none())
            .and_then(|s| s.current.rsplit('\n').next())
            .unwrap_or("");
        let right = preview
            .segments
            .get(index + 1)
            .filter(|s| {
                s.part.is_none() && !previous.ends_with('\n') && !segment.current.ends_with('\n')
            })
            .and_then(|s| s.current.split('\n').next())
            .unwrap_or("");
        if !left.trim().is_empty() || !right.trim().is_empty() {
            writeln!(out, "  位置  {left:?} 〔第 {part} 段〕 {right:?}")?;
        }
        for (label, text) in [("当前", segment.current.as_str()), ("来源", previous)] {
            if text.is_empty() {
                writeln!(out, "  {label}  （空）")?;
            } else {
                // Quoted whitespace makes newline-only differences visible.
                writeln!(out, "  {label}  {text:?}")?;
            }
        }
    }
    let example = match first {
        Some(n) => format!("--part {n}"),
        None if title_changed => "--title".to_owned(),
        None => {
            writeln!(out, "两个版本的标题和正文完全相同。")?;
            return Ok(());
        }
    };
    writeln!(out, "\n预览摘要  {}", preview.digest)?;
    writeln!(out, "仅恢复所选部分，其他内容保留当前版本。命令示例")?;
    writeln!(
        out,
        "aris memory rollback {} {old} --digest {} {example}",
        preview.id, preview.digest
    )?;
    Ok(())
}
