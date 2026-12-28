//! CLI view of the local projectMemory/updates snapshot. A fresh search by one
//! reader does not revise their last publication or a downstream team's files.
use super::{inbox, receipt_labels, ImpactRow};
use anyhow::Result;
use aris_core::{
    project_memory::{impact::UpdateReceipt, UpdateStage},
    synthesis::impact::{MemoryReader, MemoryUpdates, Publication},
};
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
    // Evidence follows a specific reader, not everyone sharing the same note.
    let mut keys: HashSet<_> = report
        .readers
        .iter()
        .map(|r| {
            let s = &r.latest.source;
            (
                s.kind,
                &s.id,
                s.agent_id.as_deref(),
                &s.session_id,
                &r.note_id,
            )
        })
        .collect();
    for team in &report.teams {
        for lane in &team.lanes {
            keys.extend(lane.memories.iter().map(|m| {
                (
                    "team",
                    &team.team_id,
                    Some(lane.agent_id.as_str()),
                    &lane.session_id,
                    &m.id,
                )
            }));
        }
    }
    report.notices.retain(|n| {
        let s = &n.source;
        !s.archived
            && keys.contains(&(
                s.kind,
                &s.id,
                s.agent_id.as_deref(),
                &s.session_id,
                &n.note_id,
            ))
    });
    report.publications.retain(|p| {
        !p.archived
            && keys.contains(&(
                "team",
                &p.team_id,
                Some(p.agent_id.as_str()),
                &p.session_id,
                &p.note_id,
            ))
    });
    let ids: HashSet<_> = keys.into_iter().map(|key| key.4).collect();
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

fn append_notice(lines: &mut Vec<String>, n: &UpdateReceipt) {
    let s = &n.source;
    let stage = match n.stage {
        UpdateStage::Refreshed => "已同步变更",
        UpdateStage::Late => "本轮结束时发现变更",
    };
    let who = s
        .agent_name
        .as_deref()
        .or(s.agent_id.as_deref())
        .unwrap_or("独立聊天");
    let archive = if s.archived { " · 已归档" } else { "" };
    lines.push(format!(
        "  {stage} v{} → v{} · {} · {who} · 会话 {}{archive}",
        n.previous_version, n.version, s.name, s.session_id
    ));
    let request = n
        .model_call_id
        .as_deref()
        .map(|id| format!(" · 调用 {id}"))
        .unwrap_or_default();
    lines.push(format!(
        "    {} · 轮次 {}{request}",
        n.at.to_rfc3339(),
        n.turn_id
    ));
}

fn append_publication(lines: &mut Vec<String>, p: &Publication) {
    let archive = if p.archived { " · 已归档" } else { "" };
    let status = match p.status.as_str() {
        "current" => "当前有效",
        "affected" => "仍受影响",
        _ => "状态待核实",
    };
    let relation = match p.relation.as_str() {
        "cited" => "引用",
        "searched" => "检索",
        _ => "经项目成果查阅",
    };
    lines.push(format!(
        "  当前版交付 · {relation} v{} · {status} · {} ({}) · {} · 会话 {}{archive}",
        p.version, p.name, p.team_id, p.agent_name, p.session_id
    ));
    lines.push(format!("    {} · 轮次 {}", p.at, p.turn_id));
    if !p.files.is_empty() {
        lines.push(format!("    交付文件  {}", p.files.join("、")));
    }
    let Some(old) = &p.previous else {
        lines.push("    暂无可核对的旧稿".into());
        return;
    };
    let body = if old.text_changed {
        "正文有改动"
    } else {
        "正文未变"
    };
    let count = old.changed_files.len() + old.added_files.len() + old.removed_files.len();
    lines.push(format!(
        "    对比 v{} 旧稿 · 轮次 {} · {body} · {count} 个文件有变化",
        old.version, old.turn_id
    ));
    for (label, paths) in [
        ("修改", &old.changed_files),
        ("新增", &old.added_files),
        ("移除", &old.removed_files),
    ] {
        if !paths.is_empty() {
            lines.push(format!("      {label}  {}", paths.join("、")));
        }
    }
}

#[derive(Default)]
struct Evidence<'a> {
    readers: Vec<&'a MemoryReader>,
    notices: Vec<&'a UpdateReceipt>,
    publications: Vec<&'a Publication>,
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
    if report.readers.is_empty()
        && report.teams.is_empty()
        && report.notices.is_empty()
        && report.publications.is_empty()
    {
        lines.push("没有匹配的查阅记录或交付。".into());
    }
    let note_label = inbox::note_labels(&report.notes);
    let mut groups = HashMap::<_, Evidence<'_>>::new();
    for reader in &report.readers {
        groups
            .entry(&reader.note_id)
            .or_default()
            .readers
            .push(reader);
    }
    for n in &report.notices {
        groups.entry(&n.note_id).or_default().notices.push(n);
    }
    for p in &report.publications {
        groups.entry(&p.note_id).or_default().publications.push(p);
    }
    for note in &report.notes {
        let id = &note.id;
        let Some(group) = groups.get(id) else {
            continue;
        };
        lines.push(format!("\n{}", note_label(id, None)));
        for n in &group.notices {
            append_notice(&mut lines, n);
        }
        for reader in &group.readers {
            append_reader(&mut lines, reader);
        }
        for p in &group.publications {
            append_publication(&mut lines, p);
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
