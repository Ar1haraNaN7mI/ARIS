use aris_core::{
    project_memory::ResultSource,
    synthesis::impact::{Impact, MemoryImpact, Reason},
};

pub(crate) fn parse_revision(value: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        return Err("请先运行 aris team impact 获取预览版本号".into());
    }
    Ok(value.trim().to_owned())
}

pub(crate) fn relation_label(relation: &str) -> &str {
    match relation {
        "cited" => "明确引用",
        "searched" => "检索命中",
        "result" => "经项目成果",
        "provided" => "仅系统提供",
        "downstream" => "下游依赖",
        other => other,
    }
}

/// Describe the publication read by the current role. The evidence on the
/// right belongs to that publication, never to the reader's own answer.
pub(crate) fn result_source(source: &ResultSource) -> String {
    let team = if source.team_name.trim().is_empty() {
        &source.team_id
    } else {
        &source.team_name
    };
    let author = if source.agent_name.trim().is_empty() {
        &source.agent_id
    } else {
        &source.agent_name
    };
    let evidence = match source.relation.as_str() {
        "cited" => "原团队明确引用",
        "searched" => "原团队检索命中",
        "result" => "原团队也读取了已有成果",
        _ => "原稿依据未记录",
    };
    let mut label = format!("来源成果  {team} · {author} · {evidence}");
    if !source.files.is_empty() {
        label.push_str(&format!(" · {}", source.files.join("、")));
    }
    label.replace(char::is_control, " ")
}

pub(crate) fn status_label(status: &str) -> &str {
    match status {
        "current" => "已是最新",
        "affected" => "待更新",
        "review" => "待核对",
        "unverified" => "依据待核实",
        "unpublished" => "尚未交付",
        "active" => "进行中",
        other => other,
    }
}

pub(crate) fn reason_label(kind: &str) -> &str {
    match kind {
        "source_updated" => "上游交付已更新",
        "file_changed" => "文件内容已修改",
        "file_missing" => "文件缺失",
        "file_unavailable" => "文件暂时无法读取",
        "upstream_affected" => "上游角色需要重跑",
        "discussion_changed" => "协作讨论已更新",
        "unverified" => "缺少可核对的交付记录",
        "source_unavailable" => "上游交付暂不可用",
        "graph_changed" => "依赖关系已改变",
        "unpublished" => "尚未交付",
        "new_version" => "版本已更新，内容相同",
        "memory_updated" => "项目记忆已更新",
        "memory_deleted" => "项目记忆已删除",
        "memory_conflict" => "项目记忆存在冲突",
        "memory_expired" => "项目记忆已过期",
        "memory_unavailable" => "项目记忆无法核实",
        "memory_provided" => "项目记忆变动，需核对",
        "memory_merged" => "项目记忆已合并",
        other => other,
    }
}

fn describe(reason: &Reason) -> String {
    let label = reason_label(&reason.kind);
    let mut parts = vec![label];
    parts.extend(reason.source_id.as_deref());
    parts.extend(reason.path.as_deref());
    parts.extend(reason.memory_id.as_deref());
    parts.extend(reason.relation.as_deref().map(relation_label));
    let version = match (reason.version, reason.current_version) {
        (Some(from), Some(to)) if from != to => Some(format!("v{from} → v{to}")),
        (Some(from), _) => Some(format!("v{from}")),
        (None, Some(to)) => Some(format!("当前 v{to}")),
        _ => None,
    };
    parts.extend(version.as_deref());
    parts.join(" · ")
}

pub(crate) fn render_memory(report: &MemoryImpact) -> String {
    let state = if report.deleted {
        "已删除"
    } else {
        "当前"
    };
    let mut lines = vec![
        format!(
            "项目记忆 {} · {state} v{}",
            report.id, report.latest_version
        ),
        format!("项目  {}", report.workspace),
    ];
    if report.incomplete {
        lines.push("部分记录无法读取，以下只列出可核对的交付。".into());
    }
    if report.teams.is_empty() {
        lines.push("可查记录中没有需要更新或核对的团队交付。".into());
    } else if report.teams.iter().any(|t| {
        !t.archived && t.blocked.is_none() && t.lanes.iter().any(|l| l.status == "affected")
    }) {
        lines.push(format!(
            "跨团队预估用量与费用  aris team estimate --memory {}",
            report.id
        ));
    }
    for team in &report.teams {
        let archived = if team.archived { " · 已归档" } else { "" };
        lines.push(format!("\n{} ({}){archived}", team.name, team.team_id));
        if let Some(reason) = &team.blocked {
            lines.push(format!("  暂时无法重跑 · {reason}"));
        }
        for lane in &team.lanes {
            let version = lane.version.map(|v| format!(" v{v}")).unwrap_or_default();
            lines.push(format!(
                "  {} ({}) · {} · {}{version}",
                lane.name,
                lane.agent_id,
                status_label(&lane.status),
                relation_label(&lane.relation)
            ));
            for source in &lane.via_results {
                lines.push(format!("    {}", result_source(source)));
            }
            if !lane.files.is_empty() {
                lines.push(format!("    文件  {}", lane.files.join("、")));
            }
        }
        lines.push(format!("  查看团队预览  aris team impact {}", team.team_id));
    }
    lines.join("\n")
}

pub(crate) fn render(report: &Impact) -> String {
    let mut lines = vec![
        format!("团队 {} · 成果影响预览", report.team_id),
        format!("项目  {}", report.workspace),
        format!("预览版本  {}", report.revision),
    ];
    if let Some(reason) = &report.blocked {
        lines.push(format!("暂时无法重跑 · {reason}"));
    } else if report.waves.is_empty() {
        lines.push("当前没有需要重跑的角色。".into());
    }
    for (index, wave) in report.waves.iter().enumerate() {
        lines.push(format!("第 {} 批  {}", index + 1, wave.join("、")));
    }
    for lane in &report.lanes {
        let status = status_label(&lane.status);
        lines.push(format!("\n{} · {status}", lane.agent_id));
        if !lane.depends_on.is_empty() {
            lines.push(format!("  依赖  {}", lane.depends_on.join("、")));
        }
        if !lane.files.is_empty() {
            lines.push(format!("  文件  {}", lane.files.join("、")));
        }
        for reason in &lane.reasons {
            lines.push(format!("  · {}", describe(reason)));
            for source in &reason.via_results {
                lines.push(format!("    {}", result_source(source)));
            }
        }
    }
    if report.blocked.is_none() && !report.waves.is_empty() {
        lines.push(format!(
            "\n预估用量与费用  aris team estimate {}",
            report.team_id
        ));
        lines.push(format!(
            "\n按此预览重跑\naris team refresh-affected {} --revision {}",
            report.team_id, report.revision
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{team_output::Format, Cli, Commands, TeamCmd};
    use clap::Parser;
    use serde_json::json;

    #[test]
    fn memory_impact_uses_the_complete_note_id_and_defaults_to_text() {
        for json in [false, true] {
            let mut args = vec!["aris", "team", "memory-impact", "note1"];
            if json {
                args.push("--json");
            }
            assert!(matches!(
                Cli::try_parse_from(args).unwrap().command,
                Some(Commands::Team {
                    action: TeamCmd::MemoryImpact { id, json: flag }
                }) if id == "note1" && flag == json
            ));
        }
        assert!(Cli::try_parse_from(["aris", "team", "memory-impact"]).is_err());
        assert!(Cli::try_parse_from([
            "aris",
            "team",
            "memory-impact",
            "note1",
            "--revision",
            "rev1"
        ])
        .is_err());
    }

    #[test]
    fn memory_report_distinguishes_exposure_from_evidence_and_downstream_deliveries() {
        let mut report:MemoryImpact = serde_json::from_value(json!({
            "workspace":"project", "id":"note1", "latest_version":4,
            "latest_updated_at":"2026-12-27T01:40:30Z", "deleted":false, "incomplete":false,
            "teams":[{"team_id":"team1","name":"运费复核","archived":false,"lanes":[
                {"agent_id":"data","session_id":"s1","name":"数据员","files":["data.md"],"relation":"cited","version":2,"status":"affected"},
                {"agent_id":"review","session_id":"s2","name":"复核员","files":[],"relation":"searched","version":3,"status":"affected"},
                {"agent_id":"other","session_id":"s3","name":"美编","files":[],"relation":"provided","version":2,"status":"review"},
                {"agent_id":"editor","session_id":"s4","name":"主笔","files":["final.md"],"relation":"downstream","status":"affected"}
            ]},{"team_id":"team2","name":"存档","archived":true,"blocked":"请先恢复会话","lanes":[]}]
        })).unwrap();
        let text = render_memory(&report);
        assert!(text.contains("项目记忆 note1 · 当前 v4"));
        assert!(text.contains("数据员 (data) · 待更新 · 明确引用 v2"));
        assert!(text.contains("复核员 (review) · 待更新 · 检索命中 v3"));
        assert!(text.contains("美编 (other) · 待核对 · 仅系统提供 v2"));
        assert!(text.contains("主笔 (editor) · 待更新 · 下游依赖\n    文件  final.md"));
        assert!(text.contains("aris team impact team1"));
        assert!(text.contains("存档 (team2) · 已归档"));
        assert!(text.contains("请先恢复会话"));
        assert!(!text.contains("refresh-affected"));

        report.incomplete = true;
        report.deleted = true;
        report.teams.clear();
        let empty = render_memory(&report);
        assert!(empty.contains("已删除 v4"));
        assert!(empty.contains("部分记录无法读取"));
        assert!(empty.contains("可查记录中没有"));
        assert!(!empty.contains("aris team impact"));
    }

    #[test]
    fn result_link_points_to_the_publisher_in_both_views() {
        let source = ResultSource {
            team_name: "费率审核".into(),
            agent_name: "分析员".into(),
            files: vec!["四月.md".into(), "附录.md".into()],
            relation: "cited".into(),
            ..Default::default()
        };
        let memory: MemoryImpact = serde_json::from_value(json!({
            "workspace":"project", "id":"currency", "latest_version":4,
            "latest_updated_at":"2026-12-27T01:40:30Z", "deleted":false, "incomplete":false,
            "teams":[{"team_id":"reader","name":"季报","archived":false,"lanes":[
                {"agent_id":"editor","session_id":"s1","name":"主笔","files":[],"relation":"result",
                    "via_results":[source],"version":2,"status":"affected"}
            ]}]
        }))
        .unwrap();
        let team: Impact = serde_json::from_value(json!({
            "workspace":"project", "team_id":"reader", "revision":"rev", "waves":[["editor"]],
            "lanes":[{"agent_id":"editor","session_id":"s1","status":"affected","depends_on":[],
                "files":[],"reasons":[{"kind":"memory_updated","relation":"result","via_results":[source],
                    "version":2,"current_version":4,"memory_id":"currency"}]}]
        })).unwrap();
        for text in [render_memory(&memory), render(&team)] {
            assert!(text.contains("经项目成果"), "{text}");
            assert!(
                text.contains("费率审核 · 分析员 · 原团队明确引用 · 四月.md、附录.md"),
                "{text}"
            );
        }
    }

    #[test]
    fn preview_renders_only_memory_metadata_even_when_the_latest_version_is_unknown() {
        let mut reason: Reason=serde_json::from_value(json!({
            "kind":"memory_updated","memory_id":"note1","version":2,"current_version":4,"relation":"cited"
        })).unwrap();
        assert_eq!(
            describe(&reason),
            "项目记忆已更新 · note1 · 明确引用 · v2 → v4"
        );
        reason.current_version = None;
        for (kind, label) in [
            ("memory_deleted", "已删除"),
            ("memory_unavailable", "无法核实"),
            ("memory_conflict", "存在冲突"),
            ("memory_expired", "已过期"),
            ("memory_merged", "已合并"),
            ("memory_provided", "需核对"),
        ] {
            reason.kind = kind.into();
            let text = describe(&reason);
            assert!(text.contains(label));
            assert!(text.ends_with(" · v2"));
        }
    }

    #[test]
    fn impact_defaults_to_text_and_refresh_requires_the_preview_revision() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["aris", "team"].into_iter().chain(args.iter().copied()))
                .map(|cli| cli.command)
        };
        for json in [false, true] {
            let mut args = vec!["impact", "team1"];
            if json {
                args.push("--json");
            }
            assert!(matches!(
                parse(&args).unwrap(),
                Some(Commands::Team {
                    action: TeamCmd::Impact { id, json: flag }
                }) if id == "team1" && flag == json
            ));
        }
        assert!(parse(&["refresh-affected", "team1"]).is_err());
        assert!(parse(&["refresh-affected", "team1", "--revision", "  "]).is_err());
        assert!(matches!(
            parse(&["refresh-affected", "team1", "--revision", "rev1", "--output", "text"]).unwrap(),
            Some(Commands::Team {
                action: TeamCmd::RefreshAffected { id, revision, output: Some(Format::Text) }
            }) if id == "team1" && revision == "rev1"
        ));
    }

    #[test]
    fn preview_shows_the_server_order_and_only_offers_an_executable_refresh() {
        let mut report: Impact = serde_json::from_value(json!({
            "workspace":"project", "team_id":"team1", "revision":"rev1", "blocked":null,
            "waves":[["writer","reviewer"],["editor"]],
            "lanes":[
                {"agent_id":"research","session_id":"s1","status":"current","depends_on":[],
                 "files":["notes.md"],"reasons":[{"kind":"new_version"}]},
                {"agent_id":"writer","session_id":"s2","status":"affected","depends_on":["research"],
                 "files":[],"reasons":[{"kind":"file_changed","source_id":"research","path":"notes.md"}]},
                {"agent_id":"reviewer","session_id":"s3","status":"affected","depends_on":[],
                 "files":[],"reasons":[{"kind":"discussion_changed"}]},
                {"agent_id":"editor","session_id":"s4","status":"affected","depends_on":["writer","reviewer"],
                 "files":[],"reasons":[{"kind":"upstream_affected","source_id":"writer"}]}
            ]
        })).unwrap();
        let text = render(&report);
        assert!(text.contains("第 1 批  writer、reviewer\n第 2 批  editor"));
        assert!(text.contains("版本已更新，内容相同"));
        assert!(text.contains("文件内容已修改 · research · notes.md"));
        assert!(text.contains("上游角色需要重跑 · writer"));
        assert!(text.ends_with("aris team refresh-affected team1 --revision rev1"));

        report.blocked = Some("等待用户补充信息".into());
        let text = render(&report);
        assert!(text.contains("等待用户补充信息"));
        assert!(!text.contains("refresh-affected"));

        report.blocked = None;
        report.waves.clear();
        report.lanes.truncate(1);
        let text = render(&report);
        assert!(text.contains("预览版本  rev1"));
        assert!(text.contains("当前没有需要重跑的角色"));
        assert!(!text.contains("refresh-affected"));
    }
}
