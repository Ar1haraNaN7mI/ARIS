//! Render the same local snapshot as projectMemory/inbox, without fetching
//! any note bodies, drafting proposals, or starting a refresh.
use super::{actor_line, issue_label, Kind};
use crate::team_impact::{reason_label, relation_label, result_source, status_label};
use anyhow::Result;
use aris_core::project_memory::InboxNote;
use aris_core::synthesis::impact::{InboxTeam, ReviewInbox};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;

#[cfg(test)]
mod tests;

pub(super) fn write(mut out: impl Write, report: &ReviewInbox, json: bool) -> Result<()> {
    if json {
        serde_json::to_writer(&mut out, report)?;
        writeln!(out)?;
    } else {
        writeln!(out, "{}", render(report))?;
    }
    Ok(())
}

pub(super) fn note_labels(notes: &[InboxNote]) -> impl Fn(&str, Option<u64>) -> String + '_ {
    let notes: HashMap<_, _> = notes.iter().map(|n| (n.id.as_str(), n)).collect();
    move |id: &str, from: Option<u64>| {
        let Some(note) = notes.get(id) else {
            return format!("{id} · 当前版本未知");
        };
        let version = match from {
            Some(v) if v != note.version => format!("v{v} → v{}", note.version),
            _ => format!("v{}", note.version),
        };
        let deleted = if note.deleted { " · 已删除" } else { "" };
        format!("{} ({id}) · {version}{deleted}", note.title)
    }
}

fn render(report: &ReviewInbox) -> String {
    let mut lines = vec![
        format!("项目记忆待办  {}", report.workspace),
        format!("本地快照  {}", report.generated_at),
    ];
    if report.incomplete {
        lines.push("部分记录无法核对，以下仅列出已读取的事项。".into());
    }
    let mut warnings = HashSet::new();
    for warning in &report.warnings {
        if warnings.insert(warning) {
            lines.push(format!("  {warning}"));
        }
    }
    let note_label = note_labels(&report.notes);
    let mut proposals = BTreeMap::<_, Vec<_>>::new();
    let mut seen = HashSet::new();
    for p in &report.proposals {
        if seen.insert((&p.entry_id, &p.id)) {
            proposals.entry(&p.entry_id).or_default().push(p);
        }
    }
    if !proposals.is_empty() {
        lines.push(format!("\n待审方案 · {} 个", seen.len()));
    }
    for (id, alternatives) in proposals {
        lines.push(format!("  {}", note_label(id, None)));
        for p in alternatives {
            lines.push(format!(
                "    {} ({}) · 方案 v{} · 基线 v{} · {}",
                p.name,
                p.id,
                p.version,
                p.base_version,
                p.updated_at.to_rfc3339()
            ));
            if p.creator != p.author {
                lines.push(format!("      创建  {}", actor_line(&p.creator)));
            }
            lines.push(format!("      提交  {}", actor_line(&p.author)));
            if !p.conflicts.is_empty() {
                let fields = p
                    .conflicts
                    .iter()
                    .map(|s| match s.as_str() {
                        "title" => "标题",
                        "content" => "正文",
                        other => other,
                    })
                    .collect::<Vec<_>>()
                    .join("、");
                lines.push(format!("      {fields}有冲突，合并前需确认最终值"));
            }
            if report.incomplete {
                lines.push(format!(
                    "      查看对比  aris memory proposals {id} --proposal-id {}",
                    p.id
                ));
            }
        }
        if !report.incomplete {
            lines.push(format!("  查看对比  aris memory proposals {id}"));
        }
    }

    let mut issue_ids = HashSet::new();
    let issues: Vec<_> = report
        .issues
        .iter()
        .filter(|issue| issue.kind != Kind::Merged && issue_ids.insert(&issue.id))
        .collect();
    if !issues.is_empty() {
        lines.push(format!(
            "\n待核对提醒 · {} 条    aris memory review",
            issues.len()
        ));
        for issue in &issues {
            let related = issue
                .related_id
                .as_deref()
                .map(|id| format!(" ↔ {}", note_label(id, None)))
                .unwrap_or_default();
            lines.push(format!(
                "  {} · {}{related}",
                issue_label(issue.kind),
                note_label(&issue.entry_id, None)
            ));
            lines.push(format!("    {} · 提醒 ID {}", issue.reason, issue.id));
        }
    }

    if report.teams.is_empty() && issues.is_empty() && seen.is_empty() {
        lines.push("\n可查记录中暂无待办。".into());
    }
    append_teams(&mut lines, &report.teams, note_label);
    lines.join("\n")
}

pub(super) fn append_teams(
    lines: &mut Vec<String>,
    teams: &[InboxTeam],
    note_label: impl Fn(&str, Option<u64>) -> String,
) {
    let mut seen = HashSet::new();
    let mut ready = Vec::new();
    let mut review = Vec::new();
    let mut blocked = Vec::new();
    let mut archived = Vec::new();
    let mut count = 0;
    let mut roles = 0;
    for team in teams {
        if !seen.insert(&team.team_id) {
            continue;
        }
        // A single team plan can cover several changed notes plus other
        // dependent roles. Use its distinct role identities for estimates.
        let plan: BTreeSet<_> = team
            .plan
            .iter()
            .map(|r| (&r.agent_id, &r.session_id))
            .collect();
        let actionable = !team.archived && team.blocked.is_none() && !plan.is_empty();
        let group = if team.archived {
            &mut archived
        } else if team.blocked.is_some() {
            &mut blocked
        } else if actionable {
            count += 1;
            roles += plan.len();
            &mut ready
        } else {
            &mut review
        };
        group.push(format!("  {} ({})", team.name, team.team_id));
        if let Some(reason) = &team.blocked {
            group.push(format!("    暂时无法更新 · {reason}"));
        }
        let mut lanes = BTreeSet::new();
        for lane in &team.lanes {
            if !lanes.insert((&lane.agent_id, &lane.session_id)) {
                continue;
            }
            let only_provided =
                !lane.memories.is_empty() && lane.memories.iter().all(|m| m.relation == "provided");
            let status = if only_provided {
                "仅供核对"
            } else {
                status_label(&lane.status)
            };
            group.push(format!("    {} ({}) · {status}", lane.name, lane.agent_id));
            let mut linked = HashSet::new();
            for m in &lane.memories {
                if linked.insert((&m.id, m.version, &m.relation, &m.change)) {
                    let relation = relation_label(&m.relation);
                    let change = match m.change.as_str() {
                        "downstream" | "memory_provided" => String::new(),
                        other => format!(" · {}", reason_label(other)),
                    };
                    group.push(format!(
                        "      {} · {relation}{change}",
                        note_label(&m.id, m.version)
                    ));
                    for source in &m.via_results {
                        group.push(format!("        {}", result_source(source)));
                    }
                }
            }
            if !lane.files.is_empty() {
                group.push(format!("      文件  {}", lane.files.join("、")));
            }
        }
        group.push(format!("    查看影响  aris team impact {}", team.team_id));
        if actionable {
            let other: Vec<_> = plan.difference(&lanes).map(|(id, _)| id.as_str()).collect();
            if !other.is_empty() {
                group.push(format!(
                    "    完整计划还包括其他待更新角色  {}",
                    other.join("、")
                ));
            }
            group.push(format!(
                "    预估完整计划（{} 个角色）  aris team estimate {}",
                plan.len(),
                team.team_id
            ));
        }
    }
    if !ready.is_empty() {
        lines.push(format!(
            "\n可预估更新 · {count} 个团队 · {roles} 个角色（已去重）"
        ));
        if count > 1 {
            lines.push("  合并预估  aris team estimate --inbox  （可重复加 --team <团队ID> 只选择部分团队）".into());
        }
        lines.extend(ready);
    }
    for (title, rows) in [
        ("仅需核对", review),
        ("暂不可更新", blocked),
        ("已归档 · 仅供查阅", archived),
    ] {
        if !rows.is_empty() {
            lines.push(format!("\n{title}"));
            lines.extend(rows);
        }
    }
}
