//! A queue comparison uses the original quote and this batch's receipts.
//! Only explicit --with-billing requests may read KEI logs.
use super::{budget_text, label, price};
use crate::team_estimate::{count, usd};
use anyhow::Result;
use aris_core::{
    synthesis::impact::queue::{self, Counts, LaneUsage, UsageReport, UsageSummary},
    Runtime,
};
use std::sync::Arc;

#[cfg(test)]
mod tests;

pub(crate) async fn show(
    runtime: Arc<Runtime>,
    id: Option<String>,
    with_billing: bool,
    json: bool,
) -> Result<()> {
    let report = queue::usage(runtime, id, with_billing).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", render(&report));
    }
    Ok(())
}

pub(super) fn counts(value: &Counts) -> String {
    if value.calls == 0
        && value.attempts == 0
        && value.input_tokens.is_none()
        && value.output_tokens.is_none()
        && value.cache_read_tokens.is_none()
    {
        return "未记录".into();
    }
    format!(
        "{} 次调用 · {} 次请求 · 输入 {} · 输出 {} · 缓存读取 {}",
        value.calls,
        value.attempts,
        count(value.input_tokens),
        count(value.output_tokens),
        count(value.cache_read_tokens)
    )
}

fn summary(lines: &mut Vec<String>, totals: &UsageSummary, billing: bool) {
    let started = if totals.started_roles == 0 && totals.verified_roles < totals.roles {
        "开工记录不完整".to_owned()
    } else {
        format!("已开工 {}/{} 个角色", totals.started_roles, totals.roles)
    };
    lines.push(format!(
        "  {started} · 可核实 {}/{} 个角色 · 启动预估上界 {}",
        totals.verified_roles,
        totals.roles,
        price(totals.high_usd)
    ));
    lines.push(format!("  预估依据  {}", counts(&totals.planned)));
    let actual =
        if totals.started_roles == 0 && totals.roles > 0 && totals.verified_roles == totals.roles {
            "本批未开工".into()
        } else if totals.actual.attempts == 0 && totals.verified_roles < totals.roles {
            "记录不完整".into()
        } else {
            counts(&totals.actual)
        };
    lines.push(format!("  本批回执  {actual}"));
    if billing {
        lines.push(format!(
            "  KEI 额度折算小计 {} · 完整匹配 {} 个已开工角色 · 匹配 {}/{} 个可核对请求",
            totals
                .billed_usd
                .map(usd)
                .unwrap_or_else(|| "未核实".into()),
            totals.billed_roles,
            totals.matched_attempts,
            totals.billing_attempts
        ));
        if let Some(delta) = totals.delta_usd {
            let comparison = if delta > 0. {
                format!("高 {}", usd(delta))
            } else if delta < 0. {
                format!("低 {}", usd(-delta))
            } else {
                "相同".into()
            };
            lines.push(format!("  本批折算金额与预估上界相比  {comparison}"));
        }
    }
}

fn lane(lines: &mut Vec<String>, role: &LaneUsage, billing: bool) {
    let state = match role.status {
        "recorded" => "回执完整",
        "not_started" => "未开工",
        "missing" => "缺少回执",
        "partial" => "部分回执",
        _ => "待核对",
    };
    let models = if role.models.is_empty() {
        "未记录".into()
    } else {
        role.models.join("、")
    };
    lines.push(format!(
        "    {} ({}) · {state} · {} 轮 · 启动预估上界 {}",
        role.name,
        role.agent_id,
        role.turns,
        price(role.high_usd)
    ));
    lines.push(format!(
        "      计划模型 {} · 实际请求 {models}",
        role.model.as_deref().unwrap_or("未记录")
    ));
    lines.push(format!("      预估依据  {}", counts(&role.planned)));
    if matches!(role.status, "recorded" | "partial") {
        lines.push(format!("      本批回执  {}", counts(&role.actual)));
    }
    if billing && role.status != "not_started" {
        let result = match (role.billing, role.billed_usd) {
            ("matched", Some(amount)) => usd(amount),
            ("partial", _) => "部分匹配，未计入小计".into(),
            ("unavailable", _) => "日志暂不可用".into(),
            ("not_requested", _) => "未查询".into(),
            _ if role.billing_attempts == 0 => "缺少可核对的请求编号".into(),
            _ => "未匹配".into(),
        };
        lines.push(format!(
            "      KEI 额度折算 {result} · 匹配 {}/{} 个可核对请求",
            role.matched_attempts, role.billing_attempts
        ));
    }
}

fn render(report: &UsageReport) -> String {
    let mut lines = vec![
        format!(
            "队列用量 {} · {} · {}",
            report.id,
            label(&report.status),
            report.workspace
        ),
        format!(
            "{} → {} · 启动预算 {}",
            report.created_at,
            report.updated_at,
            budget_text(report.budget_usd)
        ),
    ];
    if let Some(previous) = &report.resumed_from {
        lines.push(format!(
            "本批仅统计续办所选团队。查看上一批  aris team queue-usage --id {previous}"
        ));
    }
    if report.incomplete {
        lines.push("部分角色或回执无法核实。缺失的用量与费用按未知处理。".into());
    }
    lines.push("\n本批合计".into());
    summary(&mut lines, &report.totals, report.with_billing);
    for team in &report.teams {
        lines.push(format!(
            "\n{} ({}) · {}",
            team.name,
            team.team_id,
            label(&team.status)
        ));
        summary(&mut lines, &team.totals, report.with_billing);
        if team.lanes.is_empty() && team.totals.roles > 0 {
            lines.push("    缺少角色明细，无法核对本批用量。".into());
        }
        for role in &team.lanes {
            lane(&mut lines, role, report.with_billing);
        }
    }
    lines.push("\n预估依据取自派工时参考的上次交付。请求数含重试，Token 按输入、输出和缓存读取列示。可核实角色包括确认未开工的角色。".into());
    if report.with_billing {
        lines.push("KEI 小计只含请求完整匹配的角色，可能包括订阅额度。钱包扣款请查看账单。全部角色已开工、定价和对账完整时才比较差额。".into());
    } else {
        lines.push(format!(
            "核对本批费用  aris team queue-usage --id {} --with-billing",
            report.id
        ));
    }
    lines.join("\n")
}
