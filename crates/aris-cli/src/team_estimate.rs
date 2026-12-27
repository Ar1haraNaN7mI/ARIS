use crate::team_queue::{memory_versions, select, source_teams};
use anyhow::{ensure, Context, Result};
use aris_core::{
    memory_sync::{self, AcceptedReview, ReviewPlan},
    synthesis::impact::{
        estimate::{self, upper_usd, Report, Revision, Target, Totals},
        review_inbox, ReviewInbox,
    },
    Runtime,
};
use std::{collections::HashMap, sync::Arc};

type AcceptedByTeam = HashMap<String, Vec<AcceptedReview>>;

// Unavailable suggestions may no longer have a team ID. Count them across
// the project separately from skipped teams and user-selected subsets.
fn unavailable_deliveries(plan: &ReviewPlan) -> usize {
    plan.items
        .iter()
        .filter(|item| item.check.kind == "delivery" && item.unavailable.is_some())
        .count()
}

fn accepted_target(plan: ReviewPlan, teams: &[String]) -> Result<(Vec<Revision>, AcceptedByTeam)> {
    ensure!(
        !plan.teams.is_empty(),
        "当前没有可更新的已采纳交付建议。请用 aris memory sync --plan 核对来源。"
    );
    let revisions = select(
        teams,
        teams.is_empty(),
        plan.teams.into_iter().map(|team| Revision {
            team_id: team.team_id,
            revision: team.revision,
        }),
    )?;
    let mut by_team: AcceptedByTeam = revisions
        .iter()
        .map(|r| (r.team_id.clone(), Vec::new()))
        .collect();
    for step in plan.items {
        if step.check.kind == "delivery" && step.unavailable.is_none() {
            if let Some(pins) = step.team_id.and_then(|id| by_team.get_mut(&id)) {
                pins.push(step.request);
            }
        }
    }
    ensure!(
        by_team.values().all(|pins| !pins.is_empty()),
        "团队缺少有效的已采纳交付建议，请重新核对"
    );
    Ok((revisions, by_team))
}

// Distinct from an ordinary inbox quote even for an older CLI. A missing
// review pin must never silently downgrade a start to a generic team refresh.
fn accepted_json(
    report: &Report,
    by_team: &AcceptedByTeam,
    unavailable: usize,
) -> Result<serde_json::Value> {
    let mut value = serde_json::to_value(report)?;
    value["inbox"] = false.into();
    value["accepted"] = true.into();
    value["unavailable_deliveries"] = unavailable.into();
    for (i, team) in report.teams.iter().enumerate() {
        let pins = by_team.get(&team.team_id).context("团队与采纳记录不符")?;
        value["teams"][i]["accepted"] = serde_json::to_value(pins)?;
    }
    Ok(value)
}

pub(crate) async fn show_accepted(
    runtime: Arc<Runtime>,
    teams: Vec<String>,
    with_billing: bool,
    json: bool,
) -> Result<()> {
    let rt = runtime.clone();
    let plan = tokio::task::spawn_blocking(move || memory_sync::accepted_plan(&rt)).await??;
    let incomplete = plan.incomplete;
    let unavailable = unavailable_deliveries(&plan);
    let (revisions, by_team) = accepted_target(plan, &teams)?;
    let pins = revisions
        .iter()
        .flat_map(|r| by_team[&r.team_id].iter().cloned())
        .collect();
    let mut report = memory_sync::estimate_accepted(runtime, pins, revisions, with_billing).await?;
    report.incomplete |= incomplete;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&accepted_json(&report, &by_team, unavailable)?)?
        );
    } else {
        println!("{}", render(&report, Some(&by_team)));
        if unavailable > 0 {
            println!("本项目另有 {unavailable} 条已采纳的交付建议暂不可用，未计入预估。用 aris memory sync --plan 查看原因。");
        }
    }
    Ok(())
}

fn inbox_target(scan: ReviewInbox, teams: &[String]) -> Result<(Target, usize)> {
    let total = scan.teams.len();
    let eligible: Vec<_> = scan
        .teams
        .into_iter()
        .filter(|t| !t.archived && t.blocked.is_none() && !t.plan.is_empty())
        .map(|t| Revision {
            team_id: t.team_id,
            revision: t.revision,
        })
        .collect();
    ensure!(
        !eligible.is_empty(),
        "待审中心没有可直接更新的团队。请用 aris memory inbox 核对提醒和阻塞项。"
    );
    let skipped = total - eligible.len();
    let revisions = select(teams, teams.is_empty(), eligible)?;
    Ok((Target::Inbox { revisions }, skipped))
}

pub(crate) async fn show(
    runtime: Arc<Runtime>,
    id: Option<String>,
    memory: Option<String>,
    inbox: bool,
    teams: Vec<String>,
    with_billing: bool,
    json: bool,
) -> Result<()> {
    let mut partial = false;
    let mut skipped = 0;
    let target = match (id, memory, inbox) {
        (Some(id), None, false) if teams.is_empty() => Target::Team { id, revision: None },
        (None, Some(id), false) if teams.is_empty() => Target::Memory {
            id,
            latest_updated_at: None,
            revisions: None,
        },
        (None, None, true) => {
            let reader = runtime.clone();
            let scan = tokio::task::spawn_blocking(move || review_inbox(&reader)).await??;
            partial = scan.incomplete;
            if partial {
                eprintln!("待审中心的记录不完整，只预估已核对的团队。");
                for warning in &scan.warnings {
                    eprintln!("{warning}");
                }
            }
            let (target, excluded) = inbox_target(scan, &teams)?;
            skipped = excluded;
            target
        }
        _ => anyhow::bail!(
            "请选择一个团队、--memory、--inbox 或 --accepted，--team 可配合后两项使用"
        ),
    };
    let mut report = estimate::run(runtime, target, with_billing).await?;
    report.incomplete |= partial;
    report.skipped_teams += skipped;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", render(&report, None));
    }
    Ok(())
}

pub(crate) fn count(value: Option<u64>) -> String {
    value.map_or_else(|| "未知".into(), |v| v.to_string())
}

pub(crate) fn usd(value: f64) -> String {
    if value > 0. && value < 1e-8 {
        return "<$0.00000001".into();
    }
    let price = format!("${value:.8}");
    format!(
        "{}{}",
        &price[..price.len() - 6],
        price[price.len() - 6..].trim_end_matches('0')
    )
}

pub(crate) fn range(low: Option<f64>, high: Option<f64>) -> String {
    match (low, high) {
        (Some(lo), Some(hi)) if lo != hi => format!("{} – {}", usd(lo), upper_usd(hi)),
        (Some(_), Some(hi)) => upper_usd(hi),
        _ => "未计价".into(),
    }
}

fn summary(t: &Totals, billing: bool) -> String {
    let mut s = format!(
        "本轮参考价小计 {} · 已计价 {}/{} 个角色\n上次交付覆盖 {}/{} 个角色 · {} 次调用 · {} 次请求 · 输入 {} · 输出 {} · 缓存读取 {}",
        range(t.low_usd,t.high_usd),t.priced_roles,t.roles,t.usage_roles,t.roles,t.calls,t.attempts,
        count(t.input_tokens),count(t.output_tokens),count(t.cache_read_tokens)
    );
    if billing {
        s.push_str(&format!(
            "\n上次用量折算小计 {} · 完整匹配 {}/{} 个角色 · 匹配 {}/{} 次请求",
            t.billed_usd.map(usd).unwrap_or_else(|| "未完整匹配".into()),
            t.billed_roles,
            t.roles,
            t.matched_attempts,
            t.attempts
        ));
    }
    s
}

fn render(report: &Report, accepted: Option<&AcceptedByTeam>) -> String {
    let mut lines = vec![format!(
        "更新预估 · {} · {}",
        report.workspace, report.generated_at
    )];
    if let Some(pins) = accepted {
        lines.push(format!(
            "已采纳交付建议 · {} 条 · {} 个团队 · 按团队完整更新范围估算，含其他待更新角色",
            pins.values().map(Vec::len).sum::<usize>(),
            report.teams.len()
        ));
    } else if report.inbox {
        lines.push(format!(
            "待审中心 · {} 个团队 · 同一团队涉及多条记忆也只计算一次，含其他待更新角色 · 跳过 {} 个归档、阻塞或仅需核对的团队",
            report.teams.len(), report.skipped_teams
        ));
    } else if let Some(id) = &report.memory_id {
        lines.push(format!(
            "项目记忆 {id} · 统计各团队全部待更新角色，含其他变更 · 跳过 {} 个团队",
            report.skipped_teams
        ));
    }
    if report.incomplete {
        lines.push("部分记录无法读取，以下只汇总已查到的数据。".into())
    }
    if report.totals.roles == 0 {
        lines.push("当前可核对的交付中没有可直接更新的角色。".into());
        return lines.join("\n");
    }
    lines.push(summary(&report.totals, report.with_billing));
    let teams = report
        .teams
        .iter()
        .map(|t| (t.team_id.as_str(), (t.name.as_str(), None)))
        .collect();
    for team in &report.teams {
        lines.push(format!("\n{} ({})", team.name, team.team_id));
        if let Some(pins) = accepted.and_then(|rows| rows.get(&team.team_id)) {
            for pin in pins {
                let p = &pin.pointer;
                lines.push(format!(
                    "  已采纳  {} · v{} · {} · 处理序号 {}",
                    p.id, p.version, p.check_id, pin.expected_sequence
                ));
            }
        }
        if !team.after_teams.is_empty() {
            lines.push(format!(
                "  本批先完成来源团队  {}",
                source_teams(&team.after_teams, &teams)
            ));
        }
        if report.inbox {
            lines.push(format!("  关联记忆  {}", memory_versions(&team.memories)));
        }
        if report.teams.len() > 1 {
            lines.push(summary(&team.totals, report.with_billing))
        }
        for lane in &team.lanes {
            let mut model = lane.model.clone().unwrap_or_else(|| "待配置".into());
            if lane.model_changed {
                model = format!(
                    "{} → {model}",
                    lane.previous_model.as_deref().unwrap_or("未知")
                );
            }
            let reason = match lane.pricing {
                "token" => "按 Token",
                "request" => "按请求",
                "no_receipts" => "缺少上次回执",
                "incomplete_usage" => "用量不完整",
                "not_kei" => "使用其他网关",
                "unknown_model" => "未找到模型价格",
                "unsupported" => "暂不支持此计费方式",
                _ => "公开价暂不可用",
            };
            lines.push(format!(
                "  {} ({}) · {model} · {} · {reason}",
                lane.name,
                lane.agent_id,
                range(lane.low_usd, lane.high_usd)
            ));
            if !lane.fallback_models.is_empty() {
                lines.push(format!(
                    "    备用顺序  {}",
                    lane.fallback_models.join(" → ")
                ));
            }
            lines.push(format!(
                "    上次 {} 次调用 · {} 次请求 · 输入 {} · 输出 {} · 缓存读取 {}",
                lane.calls,
                lane.attempts,
                count(lane.input_tokens),
                count(lane.output_tokens),
                count(lane.cache_read_tokens)
            ));
            if report.with_billing {
                let cost = match (lane.billing, lane.billed_usd) {
                    ("matched", Some(n)) => usd(n),
                    ("unmatched", _) if lane.billing_attempts == 0 => {
                        "缺少可核对的 KEI 请求编号".into()
                    }
                    ("unavailable", _) => "用量日志暂不可用".into(),
                    ("partial", _) => "部分匹配，未计入小计".into(),
                    _ => "未匹配".into(),
                };
                lines.push(format!(
                    "    上次用量折算 {cost} · 匹配 {}/{} 次请求",
                    lane.matched_attempts, lane.attempts
                ));
            }
        }
        lines.push(format!("  查看更新顺序  aris team impact {}", team.team_id));
    }
    lines.push("\n按上次交付用量和本轮模型的 KEI 公开分组价估算，区间考虑缓存和按次计费的重试。未计入 Admin 和复盘。".into());
    if report.with_billing {
        lines.push(
            "仅折算全部请求都匹配的角色。日志额度可能来自订阅，钱包扣款请查看 KEI 账单。".into(),
        )
    }
    let scope = if report.inbox {
        // Keep the exact reviewed team set when exporting a fresh quote.
        let ids = report
            .teams
            .iter()
            .map(|t| format!(" --team {}", t.team_id))
            .collect::<String>();
        let mode = if accepted.is_some() {
            "--accepted"
        } else {
            "--inbox"
        };
        Some(format!("{mode}{ids}"))
    } else {
        report.memory_id.as_ref().map(|id| format!("--memory {id}"))
    };
    if let (Some(scope), Some(first)) = (scope, report.teams.first()) {
        let billing = if report.with_billing {
            " --with-billing"
        } else {
            ""
        };
        lines.push(format!(
            "\n保存预估  aris team estimate {scope}{billing} --json > plan.json\n选择团队  aris team queue --plan plan.json --team {}\n可重复使用 --team，或用 --all 选择文件中的全部团队。",
            first.team_id
        ));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Commands, TeamCmd};
    use clap::Parser;
    use serde_json::json;

    #[test]
    fn estimates_require_one_target_and_billing_is_opt_in() {
        let parse = |extra: &[&str]| {
            Cli::try_parse_from(
                ["aris", "team", "estimate"]
                    .into_iter()
                    .chain(extra.iter().copied()),
            )
        };
        assert!(matches!(parse(&["first"]).unwrap().command,
            Some(Commands::Team{action:TeamCmd::Estimate{id:Some(id),memory:None,inbox:false,with_billing:false,json:false,..}}) if id == "first"));
        assert!(
            matches!(parse(&["--memory","note","--with-billing","--json"]).unwrap().command,
            Some(Commands::Team{action:TeamCmd::Estimate{id:None,memory:Some(id),inbox:false,with_billing:true,json:true,..}}) if id == "note")
        );
        let Some(Commands::Team { action }) = parse(&[
            "--inbox",
            "--team",
            "b",
            "--team",
            "a",
            "--with-billing",
            "--json",
        ])
        .unwrap()
        .command
        else {
            panic!("expected team estimate");
        };
        assert!(action.inspection_only());
        assert!(
            matches!(action, TeamCmd::Estimate { id: None, memory: None, inbox:true, accepted:false, team, with_billing:true, json:true } if team == ["b", "a"])
        );
        assert!(parse(&["--inbox"]).is_ok());
        let Some(Commands::Team { action }) = parse(&[
            "--accepted",
            "--team",
            "b",
            "--team",
            "a",
            "--with-billing",
            "--json",
        ])
        .unwrap()
        .command
        else {
            panic!("expected accepted estimate");
        };
        assert!(action.inspection_only());
        assert!(
            matches!(action, TeamCmd::Estimate { id: None, memory: None, inbox:false, accepted:true, team, with_billing:true, json:true } if team == ["b", "a"])
        );
        assert!(matches!(
            parse(&["--accepted"]).unwrap().command,
            Some(Commands::Team {
                action: TeamCmd::Estimate {
                    accepted: true,
                    with_billing: false,
                    json: false,
                    ..
                }
            })
        ));
        assert!(parse(&["--team", "first"]).is_err());
        assert!(parse(&["first", "--accepted"]).is_err());
        assert!(parse(&["--memory", "note", "--accepted"]).is_err());
        assert!(parse(&["--accepted", "--inbox"]).is_err());
        assert!(parse(&[]).is_err());
        assert!(parse(&["first", "--memory", "note"]).is_err());
        assert!(parse(&["first", "--inbox"]).is_err());
        assert!(parse(&["--memory", "note", "--inbox"]).is_err());
        assert!(parse(&["--memory", "note", "--team", "first"]).is_err());
        assert!(parse(&["first", "--team", "second"]).is_err());
    }

    fn sample_inbox() -> ReviewInbox {
        let row = |id: &str| {
            json!({
                "team_id":id, "name":id, "revision":format!("revision-{id}"),
                "archived":false, "blocked":null, "lanes":[],
                "plan":[{"agent_id":"owner","session_id":format!("session-{id}")}]
            })
        };
        let mut blocked = row("busy");
        blocked["blocked"] = json!("尚未收尾");
        let mut archived = row("archived");
        archived["archived"] = json!(true);
        let mut review = row("review");
        review["plan"] = json!([]);
        serde_json::from_value(json!({
            "workspace":"project", "generated_at":"now", "incomplete":true,
            "warnings":["部分记录缺失"], "notes":[], "issues":[], "proposals":[],
            "teams":[row("c"),blocked,row("a"),archived,review,row("b")]
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn quote_inspection_respects_overrides_without_persisting_or_starting_work() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("outer");
        let mut config = aris_core::AppConfig::builtin_default();
        config.paths.outer_home = home.display().to_string();
        let runtime = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
        let cli = Cli::try_parse_from([
            "aris",
            "team",
            "estimate",
            "--inbox",
            "--sandbox",
            "read-only",
            "--ask-for-approval",
            "untrusted",
            "--model",
            "local-override",
        ])
        .unwrap();
        crate::apply_overrides(&runtime, &cli, true).unwrap();
        assert_eq!(
            runtime.settings.read().sandbox,
            crate::SandboxMode::ReadOnly
        );
        assert_eq!(
            runtime.settings.read().approval,
            crate::ApprovalPolicy::Untrusted
        );
        assert_eq!(runtime.llm.config().model, "local-override");
        let error = show_accepted(runtime.clone(), vec![], false, true)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("没有可更新的已采纳交付建议"));
        let error = show(runtime, None, None, true, vec![], false, true)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("没有可直接更新的团队"));
        assert!(!aris_core::settings::settings_path(&home).exists());
        assert!(!home.join("plugins").exists());
        assert!(!home.join("events/events.jsonl").exists());
    }

    fn accepted_sample() -> ReviewPlan {
        use memory_sync::{ReviewStep, ReviewTeam};
        let step = |team: Option<&str>, id: &str| ReviewStep {
            request: serde_json::from_value(json!({
                "expected_sequence": 3,
                "pointer":{"id":"brand", "version":2, "updated_at":"2026-05-04T02:00:00Z",
                    "reviewed_at":"2026-05-04T03:00:00Z","check_id":id}
            }))
            .unwrap(),
            title: "标题".into(),
            check: serde_json::from_value(json!({
                "id":id, "kind":if team.is_some() { "delivery" } else { "answer" },
                "conversation":"月报", "role":"主编", "agent_id":"editor", "relation":"direct",
                "versions":[1], "files":[], "reason":"旧口径", "action":"核对日期"
            }))
            .unwrap(),
            team_id: team.map(str::to_owned),
            unavailable: None,
        };
        let mut stale = step(Some("c"), "D4");
        stale.unavailable = Some("旧交付".into());
        stale.team_id = None;
        ReviewPlan {
            workspace: "project".into(),
            generated_at: "now".into(),
            incomplete: false,
            items: vec![
                step(Some("c"), "D1"),
                step(None, "A1"),
                step(Some("b"), "D2"),
                step(Some("c"), "D3"),
                stale,
            ],
            teams: ["c", "b"]
                .into_iter()
                .map(|id| ReviewTeam {
                    team_id: id.into(),
                    name: "月报".into(),
                    revision: format!("revision-{id}"),
                    roles: vec![],
                })
                .collect(),
        }
    }

    #[test]
    fn accepted_estimate_groups_valid_deliveries_once_by_team_and_filters_in_plan_order() {
        let (teams, pins) = accepted_target(accepted_sample(), &["b".into(), "c".into()]).unwrap();
        assert_eq!(teams.len(), 2);
        assert_eq!(teams[0].team_id, "c");
        assert_eq!(teams[1].team_id, "b");
        assert_eq!(pins["c"].len(), 2);
        assert_eq!(pins["c"][0].pointer.check_id, "D1");
        assert_eq!(pins["c"][1].pointer.check_id, "D3");
        assert_eq!(pins["b"].len(), 1);
        let (teams, pins) = accepted_target(accepted_sample(), &["b".into()]).unwrap();
        assert_eq!(teams.len(), 1);
        assert_eq!(teams[0].revision, "revision-b");
        assert_eq!(pins.len(), 1);
        assert_eq!(pins["b"][0].pointer.check_id, "D2");
        assert!(accepted_target(accepted_sample(), &["missing".into()]).is_err());
        assert!(accepted_target(accepted_sample(), &["b".into(), "b".into()]).is_err());
        let mut invalid = accepted_sample();
        invalid.items.retain(|s| s.team_id.as_deref() != Some("b"));
        assert!(accepted_target(invalid, &[]).is_err());
    }

    #[test]
    fn inbox_quotes_eligible_teams_once_in_inbox_order_and_rejects_missed_selections() {
        let check = |ids: &[&str]| {
            let selection = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
            let (Target::Inbox { revisions }, skipped) =
                inbox_target(sample_inbox(), &selection).unwrap()
            else {
                panic!("expected inbox target");
            };
            assert_eq!(skipped, 3);
            revisions
                .into_iter()
                .map(|r| {
                    assert_eq!(r.revision, format!("revision-{}", r.team_id));
                    r.team_id
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(check(&[]), ["c", "a", "b"]);
        assert_eq!(check(&["b", "c"]), ["c", "b"]);
        for bad in ["missing", "busy", "archived", "review", "c", " "] {
            assert!(
                inbox_target(sample_inbox(), &["c".into(), bad.into()]).is_err(),
                "{bad}"
            );
        }
        let mut scan = sample_inbox();
        scan.teams.clear();
        assert!(inbox_target(scan, &[]).is_err());
        let mut scan = sample_inbox();
        scan.teams[0].revision.clear();
        assert!(inbox_target(scan, &[]).is_err());
        let mut scan = sample_inbox();
        scan.teams[0].team_id = "b".into();
        assert!(inbox_target(scan, &[]).is_err());
    }

    #[test]
    fn inbox_quote_shows_note_versions_and_an_export_bound_to_the_reviewed_teams() {
        let mut report = Report {
            workspace: "project".into(),
            generated_at: "now".into(),
            inbox: true,
            memory_id: None,
            latest_updated_at: None,
            with_billing: true,
            pricing: "ready",
            incomplete: true,
            skipped_teams: 3,
            totals: Totals {
                roles: 2,
                ..Default::default()
            },
            teams: ["c", "b"]
                .into_iter()
                .map(|id| estimate::TeamReport {
                    team_id: id.into(),
                    after_teams: vec![],
                    name: id.into(),
                    revision: format!("revision-{id}"),
                    memories: serde_json::from_value(json!([
                        {"id":"brand","updated_at":"2026-05-04T02:00:00Z"}
                    ]))
                    .unwrap(),
                    totals: Totals {
                        roles: 1,
                        ..Default::default()
                    },
                    lanes: vec![],
                })
                .collect(),
        };
        report.teams[0].after_teams.push("b".into());
        report.teams[1].name = "核对组".into();
        let text = render(&report, None);
        for part in [
            "待审中心 · 2 个团队",
            "本批先完成来源团队  核对组 (b)",
            "部分记录",
            "跳过 3 个",
            "brand @ 2026-05-04",
            "aris team estimate --inbox --team c --team b --with-billing --json > plan.json",
            "aris team queue --plan plan.json --team c",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
        let (_, pins) = accepted_target(accepted_sample(), &[]).unwrap();
        let text = render(&report, Some(&pins));
        assert!(text.contains("已采纳交付建议 · 3 条 · 2 个团队"));
        assert!(text.contains("brand · v2 · D3 · 处理序号 3"));
        assert!(
            text.contains("aris team estimate --accepted --team c --team b --with-billing --json")
        );
        assert!(!text.contains("--inbox"));
        let quote =
            accepted_json(&report, &pins, unavailable_deliveries(&accepted_sample())).unwrap();
        assert_eq!(quote["unavailable_deliveries"], 1);
        assert_eq!(quote["accepted"], true);
        assert_eq!(quote["inbox"], false);
        assert_eq!(quote["teams"][0]["accepted"], json!(pins["c"]));
        assert_eq!(quote["teams"][1]["accepted"], json!(pins["b"]));
        assert!(!quote.to_string().contains("旧口径"));
        assert!(!quote.to_string().contains("核对日期"));
    }

    #[test]
    fn format_keeps_unknowns_zero_and_small_charges_distinct() {
        assert_eq!(range(None, None), "未计价");
        assert_eq!(range(Some(0.), Some(0.)), "$0.00");
        assert_eq!(range(Some(0.001000004), Some(0.001000004)), "$0.00100001");
        assert_eq!(
            range(Some(0.001000004), Some(0.002000004)),
            "$0.001 – $0.00200001"
        );
        assert_eq!(usd(0.001000004), "$0.001");
        assert_eq!(
            range(Some(0.0000000001), Some(0.05)),
            "<$0.00000001 – $0.05"
        );
        let t = Totals {
            roles: 2,
            priced_roles: 1,
            low_usd: Some(0.000006),
            high_usd: Some(0.002),
            ..Default::default()
        };
        let text = summary(&t, false);
        assert!(text.contains("$0.000006 – $0.002"));
        assert!(text.contains("已计价 1/2"));
        assert!(!text.contains("上次用量折算"));
        assert!(summary(&t, true).contains("未完整匹配"));
    }
}
