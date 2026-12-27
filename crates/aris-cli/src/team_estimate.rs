use anyhow::Result;
use aris_core::{
    synthesis::impact::estimate::{self, Report, Target, Totals},
    Runtime,
};
use std::sync::Arc;

pub(crate) async fn show(
    runtime: Arc<Runtime>,
    id: Option<String>,
    memory: Option<String>,
    with_billing: bool,
    json: bool,
) -> Result<()> {
    let target = match (id, memory) {
        (Some(id), None) => Target::Team { id, revision: None },
        (None, Some(id)) => Target::Memory {
            id,
            latest_updated_at: None,
            revisions: None,
        },
        _ => anyhow::bail!("请选择一个团队或一条项目记忆"),
    };
    let report = estimate::run(runtime, target, with_billing).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", render(&report));
    }
    Ok(())
}

fn count(value: Option<u64>) -> String {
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

fn range(low: Option<f64>, high: Option<f64>) -> String {
    match (low, high) {
        (Some(lo), Some(hi)) if lo != hi => format!("{} – {}", usd(lo), usd(hi)),
        (Some(lo), Some(_)) => usd(lo),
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

fn render(report: &Report) -> String {
    let mut lines = vec![format!(
        "更新预估 · {} · {}",
        report.workspace, report.generated_at
    )];
    if let Some(id) = &report.memory_id {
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
    for team in &report.teams {
        lines.push(format!("\n{} ({})", team.name, team.team_id));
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
    if let (Some(memory), Some(first)) = (&report.memory_id, report.teams.first()) {
        lines.push(format!(
            "\n保存预估  aris team estimate --memory {memory} --json > plan.json\n选择团队  aris team queue --plan plan.json --team {}\n可重复使用 --team，或用 --all 选择文件中的全部团队。",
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
            Some(Commands::Team{action:TeamCmd::Estimate{id:Some(id),memory:None,with_billing:false,json:false}}) if id == "first"));
        assert!(
            matches!(parse(&["--memory","note","--with-billing","--json"]).unwrap().command,
            Some(Commands::Team{action:TeamCmd::Estimate{id:None,memory:Some(id),with_billing:true,json:true}}) if id == "note")
        );
        assert!(parse(&[]).is_err());
        assert!(parse(&["first", "--memory", "note"]).is_err());
    }

    #[test]
    fn format_keeps_unknowns_zero_and_small_charges_distinct() {
        assert_eq!(range(None, None), "未计价");
        assert_eq!(range(Some(0.), Some(0.)), "$0.00");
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
