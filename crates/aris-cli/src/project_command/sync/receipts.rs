//! Resolve against the reviewed version, not today's recommendation or the
//! latest team output. Only display text retained by the selected batch.
use super::{DecisionLog, DecisionStatus};
use crate::{team_queue::label, team_result_diff::hunks};
use anyhow::{ensure, Context, Result};
use aris_core::{
    memory_sync::{decision_history, CheckRequest},
    synthesis::impact::queue::{
        self, DeliverySnapshot, ReviewBatch, ReviewBatches, ReviewDelivery,
    },
    Runtime,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
};

pub(super) fn was_accepted(log: &DecisionLog) -> bool {
    log.check.kind == "delivery"
        && log
            .events
            .iter()
            .any(|event| event.status == DecisionStatus::Accepted)
}

fn pointer(rt: &Runtime, args: &[String]) -> Result<CheckRequest> {
    let [id, version, check_id] = args else {
        anyhow::bail!("请提供记忆 ID、版本号和交付建议编号");
    };
    ensure!(!id.trim().is_empty(), "请提供完整的记忆 ID");
    let version: u64 = version
        .strip_prefix('v')
        .unwrap_or(version)
        .parse()
        .context("请提供记忆版本号")?;
    ensure!(
        version > 0
            && check_id.strip_prefix('D').is_some_and(|n| !n.is_empty()
                && !n.starts_with('0')
                && n.bytes().all(|b| b.is_ascii_digit())),
        "请提供有效的记忆版本和交付建议编号，例如 4 D1"
    );
    let history = decision_history(rt, Some(id))?;
    let mut matches = history
        .iter()
        .filter(|log| log.id == *id && log.version == version && log.check.id == *check_id);
    let log = matches.next().with_context(|| {
        format!("未找到对应处理记录，请用 aris memory sync --decisions {id} 核对版本和建议编号")
    })?;
    ensure!(
        matches.next().is_none() && was_accepted(log),
        "请选择有采纳记录的交付建议"
    );
    Ok(CheckRequest {
        id: id.clone(),
        version,
        updated_at: log.updated_at,
        reviewed_at: log.reviewed_at,
        check_id: check_id.clone(),
    })
}

pub(super) fn show(
    rt: &Runtime,
    mut out: impl Write,
    args: &[String],
    batch: Option<&str>,
    json: bool,
) -> Result<()> {
    let pointer = pointer(rt, args)?;
    if let Some(id) = batch {
        let delivery = queue::review_delivery(rt, &pointer, id)?;
        if !json {
            return compare(&mut out, &delivery);
        }
        serde_json::to_writer(&mut out, &delivery)?;
    } else {
        let history = queue::review_batches(rt, &pointer)?;
        if !json {
            return list(&mut out, &history);
        }
        serde_json::to_writer(&mut out, &history)?;
    }
    writeln!(out)?;
    Ok(())
}

fn heading(out: &mut impl Write, p: &CheckRequest, workspace: &str) -> Result<()> {
    writeln!(
        out,
        "记忆 {} · v{} · 交付建议 {} · {workspace}",
        p.id, p.version, p.check_id
    )?;
    Ok(())
}

fn batch(out: &mut impl Write, row: &ReviewBatch) -> Result<()> {
    writeln!(
        out,
        "\n批次 {} · {} · 采纳序号 {}",
        row.id,
        label(&row.status),
        row.sequence
    )?;
    writeln!(out, "  创建 {} · 更新 {}", row.created_at, row.updated_at)?;
    if let Some(previous) = &row.resumed_from {
        writeln!(out, "  续办自 {previous}")?;
    }
    writeln!(
        out,
        "  {} ({}) · {} · 本批 {} 个角色",
        row.team_name,
        row.team_id,
        label(&row.team_status),
        row.roles
    )?;
    writeln!(out, "  建议涉及 {} ({})", row.role, row.agent_id)?;
    if !matches!(row.status.as_str(), "running" | "stopping") {
        writeln!(out, "  查看整批用量  aris team queue-usage --id {}", row.id)?;
        writeln!(
            out,
            "  通过 KEI 核对整批费用  aris team queue-usage --id {} --with-billing",
            row.id
        )?;
    }
    Ok(())
}

fn list(out: &mut impl Write, history: &ReviewBatches) -> Result<()> {
    let p = &history.pointer;
    heading(out, p, &history.workspace)?;
    writeln!(
        out,
        "查看本版本跨批次统计  aris team review-usage {} {}",
        p.id, p.version
    )?;
    if history.incomplete {
        writeln!(out, "有批次回执无法核对，以下仅列出已确认的记录。")?;
    } else if history.batches.is_empty() {
        writeln!(out, "这条建议暂无可核对的更新批次。")?;
    }
    for row in &history.batches {
        batch(out, row)?;
        let available = |has| if has { "有记录" } else { "暂无记录" };
        writeln!(
            out,
            "  原稿 {} · 更新稿 {}",
            available(row.before_available),
            available(row.after_available)
        )?;
        if row.before_available || row.after_available {
            writeln!(
                out,
                "  查看留存交付  aris memory sync --batches {} {} {} --batch {}",
                p.id, p.version, p.check_id, row.id
            )?;
        }
    }
    Ok(())
}

fn files(snapshot: &DeliverySnapshot) -> BTreeMap<&str, Option<&str>> {
    let mut result: BTreeMap<_, _> = snapshot
        .files
        .iter()
        .map(|path| (path.as_str(), None))
        .collect();
    for file in &snapshot.artifacts {
        result.insert(file.path.as_str(), Some(file.text.as_str()));
    }
    result
}

fn diff(out: &mut impl Write, before: &str, after: &str) -> Result<()> {
    let mut changes = Vec::new();
    hunks(&mut changes, before, after);
    for line in changes {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

fn compare(out: &mut impl Write, delivery: &ReviewDelivery) -> Result<()> {
    heading(out, &delivery.pointer, &delivery.workspace)?;
    batch(out, &delivery.batch)?;
    for (heading, value) in [("原稿", &delivery.before), ("更新稿", &delivery.after)] {
        if let Some(snapshot) = value {
            writeln!(out, "\n{heading} · {}", snapshot.at)?;
            if !snapshot.text.is_empty() {
                writeln!(out, "{}", snapshot.text)?;
            }
            if !snapshot.files.is_empty() {
                writeln!(out, "  文件  {}", snapshot.files.join("、"))?;
            }
        } else {
            writeln!(out, "\n{heading} · 暂无可核对的交付快照")?;
        }
    }
    let (Some(old), Some(new)) = (&delivery.before, &delivery.after) else {
        // A missing publication cannot establish removal or addition.
        if let Some(retained) = delivery.before.as_ref().or(delivery.after.as_ref()) {
            for file in &retained.artifacts {
                writeln!(out, "\n留存文件  {}\n{}", file.path, file.text)?;
            }
        }
        return Ok(());
    };
    if old.text == new.text {
        writeln!(out, "\n交付正文相同。")?;
    } else {
        writeln!(out, "\n正文改动")?;
        diff(out, &old.text, &new.text)?;
    }
    let (old, new) = (files(old), files(new));
    for path in old
        .keys()
        .chain(new.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        match (old.get(path), new.get(path)) {
            (Some(Some(a)), Some(Some(b))) if a == b => writeln!(out, "文件内容相同  {path}")?,
            (Some(Some(a)), Some(Some(b))) => {
                writeln!(out, "修改文件  {path}")?;
                diff(out, a, b)?;
            }
            (Some(_), Some(_)) => writeln!(out, "文件正文留存不全  {path}")?,
            (Some(body), None) | (None, Some(body)) => {
                let action = if new.contains_key(path) {
                    "仅更新稿留存"
                } else {
                    "仅原稿留存"
                };
                writeln!(out, "{action}文件  {path}")?;
                if let Some(body) = body {
                    writeln!(out, "{body}")?;
                }
            }
            _ => unreachable!(),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aris_core::synthesis::impact::queue::ReviewArtifact;
    use chrono::Utc;
    use sha2::{Digest, Sha256};

    fn snapshot(at: &str, text: &str, docs: &[(&str, &str)]) -> DeliverySnapshot {
        DeliverySnapshot {
            at: at.into(),
            text: text.into(),
            files: docs.iter().map(|(path, _)| path.to_string()).collect(),
            artifacts: docs
                .iter()
                .map(|(path, text)| ReviewArtifact {
                    path: path.to_string(),
                    text: text.to_string(),
                    size_bytes: text.len(),
                    sha256: format!("{:x}", Sha256::digest(text.as_bytes())),
                })
                .collect(),
        }
    }

    #[test]
    fn receipt_output_uses_the_selected_batch_and_does_not_invent_missing_changes() {
        let pointer = CheckRequest {
            id: "note".into(),
            version: 2,
            check_id: "D1".into(),
            updated_at: Utc::now(),
            reviewed_at: Utc::now(),
        };
        let mut history = ReviewBatches {
            workspace: "reports".into(),
            pointer,
            incomplete: true,
            batches: vec![ReviewBatch {
                id: "second".into(),
                team_id: "team".into(),
                team_name: "财务".into(),
                agent_id: "copy editor".into(),
                role: "编辑".into(),
                created_at: "start".into(),
                updated_at: "finish".into(),
                status: "partial".into(),
                team_status: "completed".into(),
                sequence: 3,
                resumed_from: Some("first".into()),
                roles: 2,
                before_available: true,
                after_available: true,
            }],
        };
        let mut out = Vec::new();
        list(&mut out, &history).unwrap();
        let text = String::from_utf8(out).unwrap();
        for token in [
            "有批次回执无法核对",
            "续办自 first",
            "部分完成",
            "采纳序号 3",
            "财务 (team) · 已完成",
            "编辑 (copy editor)",
            "aris team review-usage note 2",
            "查看整批用量  aris team queue-usage --id second",
            "aris team queue-usage --id second --with-billing",
            "aris memory sync --batches note 2 D1 --batch second",
        ] {
            assert!(text.contains(token), "{token}: {text}");
        }
        let mut delivery = ReviewDelivery {
            workspace: history.workspace,
            pointer: history.pointer,
            batch: history.batches.remove(0),
            before: Some(snapshot(
                "yesterday",
                "按签收日",
                &[("old.md", "旧稿"), ("report.md", "数量\n1")],
            )),
            after: Some(snapshot(
                "today",
                "按入库日",
                &[("report.md", "数量\n2"), ("new.md", "新稿")],
            )),
        };
        let mut out = Vec::new();
        compare(&mut out, &delivery).unwrap();
        let text = String::from_utf8(out).unwrap();
        for token in [
            "原稿 · yesterday",
            "更新稿 · today",
            "- 按签收日",
            "+ 按入库日",
            "仅更新稿留存文件  new.md",
            "仅原稿留存文件  old.md",
            "修改文件  report.md",
            "- 1\n+ 2",
        ] {
            assert!(text.contains(token), "{token}: {text}");
        }
        delivery.after = None;
        delivery.batch.team_status = "failed".into();
        delivery.batch.after_available = false;
        let mut out = Vec::new();
        compare(&mut out, &delivery).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("更新稿 · 暂无可核对") && text.contains("留存文件  report.md\n数量\n1")
        );
        assert!(!text.contains("仅原稿留存") && !text.contains("仅更新稿留存"));
    }
}
