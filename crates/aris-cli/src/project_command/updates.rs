//! CLI view of the local projectMemory/updates snapshot. A fresh search by one
//! reader does not revise their last publication or a downstream team's files.
use super::{inbox, receipt_labels, ImpactRow};
use anyhow::Result;
use aris_core::synthesis::impact::{MemoryReader, MemoryUpdates};
use std::collections::{HashMap, HashSet};
use std::io::Write;

#[cfg(test)]
mod tests;

pub(super) fn write(
    mut out: impl Write,
    mut report: MemoryUpdates,
    pending: bool,
    json: bool,
) -> Result<()> {
    if pending {
        retain_pending(&mut report);
    }
    if json {
        serde_json::to_writer(&mut out, &report)?;
        writeln!(out)?;
    } else {
        writeln!(out, "{}", render(&report, pending))?;
    }
    Ok(())
}

fn retain_pending(report: &mut MemoryUpdates) {
    report.readers.retain(|reader| {
        !reader.latest.source.archived
            && match reader.status.as_str() {
                "pending" | "mixed" => true,
                "deleted" => reader
                    .previous
                    .as_ref()
                    .is_some_and(|r| r.cited || r.searched || !r.via_results.is_empty()),
                _ => false,
            }
    });
    // Filter publication evidence independently. Preserve the full team plan
    // so that an estimate never hides other workers included in the next run.
    report.teams.retain_mut(|team| {
        if team.archived {
            return false;
        }
        team.lanes.retain_mut(|lane| {
            lane.memories.retain(|link| link.relation != "provided");
            !lane.memories.is_empty()
        });
        !team.lanes.is_empty()
    });
    let mut ids: HashSet<_> = report.readers.iter().map(|r| &r.note_id).collect();
    for lane in report.teams.iter().flat_map(|t| &t.lanes) {
        ids.extend(lane.memories.iter().map(|m| &m.id));
    }
    report.notes.retain(|note| ids.contains(&note.id));
}

fn append_evidence(lines: &mut Vec<String>, caption: &str, row: &ImpactRow) {
    lines.push(format!(
        "    {caption} v{} · {} · {} · 轮次 {}",
        row.version,
        receipt_labels(row).join(" · "),
        row.at.to_rfc3339(),
        row.turn_id,
    ));
    for source in &row.via_results {
        lines.push(format!(
            "      {}",
            crate::team_impact::result_source(source)
        ));
        if !row.source.archived && !row.active && row.assistant_id.is_some() {
            lines.push(format!(
                "      对比  aris team result-diff {} {} {}",
                row.source.session_id, row.turn_id, source.result_id
            ));
        }
    }
}

fn append_reader(lines: &mut Vec<String>, reader: &MemoryReader) {
    let latest = &reader.latest;
    let source = &latest.source;
    let status = match reader.status.as_str() {
        "current" => "已检索或引用新版",
        "indirect" => "经成果查阅新版",
        "mixed" => "新旧版查阅时间相同或旧版更晚",
        "pending" => "未见新版查阅记录",
        "provided" => "仅系统提供",
        "deleted" => "记忆已删除",
        other => other,
    };
    let name = source
        .agent_name
        .as_deref()
        .or(source.agent_id.as_deref())
        .unwrap_or("团队角色");
    let who = if source.kind == "chat" {
        format!("独立聊天 · {}", source.name)
    } else {
        format!("{} ({}) · {name}", source.name, source.id)
    };
    let archive = if source.archived { " · 已归档" } else { "" };
    lines.push(format!(
        "  {status} · {who} · 会话 {}{archive}",
        source.session_id
    ));
    let mut shown = false;
    for (caption, row) in [("旧版", &reader.previous), ("当前", &reader.current)] {
        let Some(row) = row else { continue };
        shown |= row.version == latest.version
            && row.turn_id == latest.turn_id
            && row.assistant_id == latest.assistant_id
            && row.active == latest.active;
        append_evidence(lines, caption, row);
    }
    if !shown {
        append_evidence(lines, "最近", latest);
    }
}

fn render(report: &MemoryUpdates, pending: bool) -> String {
    let mut lines = vec![
        format!("项目记忆更新  {}", report.workspace),
        format!(
            "本地快照  {} · {} 条记忆 · {} 组会话记录 · {} 个团队有交付需核对",
            report.generated_at,
            report.notes.len(),
            report.readers.len(),
            report.teams.len()
        ),
    ];
    if pending {
        lines.push("只看待核对会话和交付，排除已归档和仅随上下文提供的记录。".into());
    }
    if report.incomplete {
        lines.push("部分记录无法核对，以下仅列出可查的记录。".into());
    }
    lines.extend(report.warnings.iter().map(|warning| format!("  {warning}")));
    if report.readers.is_empty() && report.teams.is_empty() {
        lines.push("没有匹配的查阅记录或交付。".into());
    }
    let note_label = inbox::note_labels(&report.notes);
    let mut groups = HashMap::<_, Vec<_>>::new();
    for reader in &report.readers {
        groups.entry(&reader.note_id).or_default().push(reader);
    }
    for note in &report.notes {
        let id = &note.id;
        let Some(group) = groups.get(id) else {
            continue;
        };
        lines.push(format!("\n{}", note_label(id, None)));
        for reader in group {
            append_reader(&mut lines, reader);
        }
        lines.push(format!(
            "  回答记录  aris memory impact {id}    修订记录  aris memory history {id}"
        ));
    }
    if !report.teams.is_empty() {
        lines.push("\n受影响的交付 · 按实际交稿时的依据核对，预估覆盖全队待更新计划。".into());
        inbox::append_teams(&mut lines, &report.teams, note_label);
    }
    lines.join("\n")
}
