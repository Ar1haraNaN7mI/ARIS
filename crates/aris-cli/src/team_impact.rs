use aris_core::synthesis::impact::{Impact, Reason};

pub(crate) fn parse_revision(value: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        return Err("请先运行 aris team impact 获取预览版本号".into());
    }
    Ok(value.trim().to_owned())
}

fn describe(reason: &Reason) -> String {
    let label = match reason.kind.as_str() {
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
        other => other,
    };
    let mut parts = vec![label];
    parts.extend(reason.source_id.as_deref());
    parts.extend(reason.path.as_deref());
    parts.join(" · ")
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
        let status = match lane.status.as_str() {
            "current" => "已是最新",
            "affected" => "受影响",
            "unverified" => "待核对",
            "unpublished" => "尚未交付",
            "active" => "进行中",
            other => other,
        };
        lines.push(format!("\n{} · {status}", lane.agent_id));
        if !lane.depends_on.is_empty() {
            lines.push(format!("  依赖  {}", lane.depends_on.join("、")));
        }
        if !lane.files.is_empty() {
            lines.push(format!("  文件  {}", lane.files.join("、")));
        }
        for reason in &lane.reasons {
            lines.push(format!("  · {}", describe(reason)));
        }
    }
    if report.blocked.is_none() && !report.waves.is_empty() {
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
