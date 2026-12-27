//! Summarize only the dispatches tied to this reviewed revision. CLI reads a
//! fresh scope. A panel must confirm the exact local snapshot before billing.
use super::{label, usage::counts};
use crate::team_estimate::usd;
use anyhow::{ensure, Context, Result};
use aris_core::{
    synthesis::impact::queue::{self, ReviewUsage, ReviewUsageRequest, UsageSummary},
    Runtime,
};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc};

#[cfg(test)]
mod tests;

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "先用 aris memory sync --decisions <NOTE_ID> 查看建议记录。\n跨批统计  aris team review-usage <NOTE_ID> 4\n核对费用  aris team review-usage <NOTE_ID> 4 --with-billing"
)]
pub(crate) struct Args {
    /// 项目记忆编号
    #[arg(value_name = "NOTE_ID", value_parser = note_id)]
    id: String,
    /// 复核时的记忆版本，例如 4 或 v4
    #[arg(value_name = "VERSION", value_parser = version)]
    version: u64,
    /// 使用已配置的 KEI Key 核对相关团队各批次的近期用量日志
    #[arg(long)]
    with_billing: bool,
    /// 输出结构化报告
    #[arg(long)]
    json: bool,
}

fn note_id(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() || raw.contains(['/', '\\']) {
        return Err("请提供完整的记忆编号".into());
    }
    Ok(raw.to_owned())
}

fn version(raw: &str) -> Result<u64, String> {
    raw.strip_prefix('v')
        .unwrap_or(raw)
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "请提供正整数版本号，例如 4 或 v4".to_owned())
}

impl Args {
    pub(crate) async fn run(self, runtime: Arc<Runtime>) -> Result<()> {
        let request = ReviewUsageRequest {
            id: self.id,
            version: self.version,
            workspace: None,
            updated_at: None,
            with_billing: self.with_billing,
            snapshot: None,
        };
        let report = queue::review_usage(runtime, request).await?;
        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("{}", render(&report));
        }
        Ok(())
    }
}

fn query(params: &Value, workspace: &str) -> Result<ReviewUsageRequest> {
    // Reject positional arrays, nulls and implicit consent, even for local reads.
    let fields = params
        .as_object()
        .context("请指定项目、记忆版本和核对方式")?;
    ensure!(
        params["with_billing"].is_boolean() && !fields.values().any(Value::is_null),
        "请明确选择是否核对 KEI 费用，并省略未使用的字段"
    );
    let request: ReviewUsageRequest =
        serde_json::from_value(params.clone()).context("请检查项目、记忆编号、版本和核对方式")?;
    ensure!(
        request.workspace.as_deref() == Some(workspace),
        "项目已切换，请在原项目重新查看"
    );
    ensure!(
        request.updated_at.is_some() && request.version > 0 && note_id(&request.id).is_ok(),
        "请提供记忆编号、版本和保存时间"
    );
    if request.with_billing {
        ensure!(
            request
                .snapshot
                .as_deref()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
            "请先查看本地统计，再核对同一批记录的 KEI 费用"
        );
    } else {
        ensure!(request.snapshot.is_none(), "查看本地统计时请省略快照编号");
    }
    Ok(request)
}

pub(crate) async fn rpc(runtime: Arc<Runtime>, params: &Value) -> Result<Value> {
    let request = query(params, &runtime.workspace_root.to_string_lossy())?;
    Ok(serde_json::to_value(
        queue::review_usage(runtime, request).await?,
    )?)
}

fn usage(totals: &UsageSummary, billing: bool) -> String {
    let mut text = if totals.verified_roles < totals.roles && totals.actual.attempts == 0 {
        "用量未核实".to_owned()
    } else if totals.started_roles == 0 && totals.verified_roles == totals.roles {
        "未开工".to_owned()
    } else {
        counts(&totals.actual)
    };
    if totals.verified_roles < totals.roles {
        text.push_str(&format!(
            " · 已核实 {}/{} 个角色",
            totals.verified_roles, totals.roles
        ));
    }
    if billing && (totals.started_roles > 0 || totals.verified_roles < totals.roles) {
        text.push_str(&format!(
            " · KEI 折算小计 {} · 完整核对 {} 个角色 · 匹配 {}/{} 次可核对请求",
            totals
                .billed_usd
                .map(usd)
                .unwrap_or_else(|| "未核实".into()),
            totals.billed_roles,
            totals.matched_attempts,
            totals.billing_attempts,
        ));
    }
    text
}

fn render(report: &ReviewUsage) -> String {
    let mut lines = vec![format!(
        "记忆 {} · v{} · {}",
        report.id, report.version, report.workspace
    )];
    if report.incomplete {
        lines.push("部分记录无法核实，以下仅汇总可查的回执。".into());
    }
    let batches = &report.batches;
    let teams = || batches.iter().flat_map(|b| &b.teams);
    let linked = teams().flat_map(|t| &t.checks).collect::<HashSet<_>>();
    let published = teams().flat_map(|t| &t.published).collect::<HashSet<_>>();
    lines.push(format!(
        "曾采纳 {} 条交付建议 · 关联派工 {} 条 · 有更新稿回执 {} 条",
        report.accepted.len(),
        linked.len(),
        published.len()
    ));
    let unlinked = report
        .accepted
        .iter()
        .filter(|id| !linked.contains(*id))
        .cloned()
        .collect::<Vec<_>>();
    if !unlinked.is_empty() {
        lines.push(format!("未查到关联派工  {}", unlinked.join("、")));
    }
    if batches.is_empty() {
        return lines.join("\n");
    }
    lines.push(format!(
        "相关批次 {} 批 · 其中续办 {} 批 · 按最近一次派工统计，团队完成 {}/{}",
        batches.len(),
        batches.iter().filter(|b| b.resumed_from.is_some()).count(),
        report.completed_teams,
        report.total_teams
    ));
    if let Some(ms) = report.duration_ms {
        lines.push(format!(
            "批次累计耗时 {}.{:03} 秒 · 已计时 {}/{} 批，含同批其他团队，扣除批次间隔",
            ms / 1000,
            ms % 1000,
            report.timed_batches,
            batches.len()
        ));
    } else {
        lines.push("暂无可核实的批次耗时。".into());
    }
    if let Some(totals) = &report.totals {
        lines.push(format!(
            "已收尾用量  {}",
            usage(totals, report.with_billing)
        ));
    }
    if teams().any(|t| t.shared) {
        lines.push(
            "标有「共享」的团队同时处理多条记忆，用量按整队计一次，跨记忆统计时请勿重复相加。"
                .into(),
        );
    }
    for batch in batches {
        lines.push(format!(
            "\n批次 {} · {} · {}",
            batch.id,
            label(&batch.status),
            batch.created_at
        ));
        if let Some(parent) = &batch.resumed_from {
            lines.push(format!("  续办自 {parent}"));
        }
        for team in &batch.teams {
            let shared = if team.shared { " · 共享" } else { "" };
            lines.push(format!(
                "  {} ({}) · {}{shared} · 关联 {}",
                team.name,
                team.team_id,
                label(&team.status),
                team.checks.join("、")
            ));
            if !team.published.is_empty() {
                lines.push(format!("    本批更新稿回执  {}", team.published.join("、")));
            }
            let detail = match &team.totals {
                Some(totals) => usage(totals, report.with_billing),
                None if matches!(batch.status.as_str(), "running" | "stopping") => {
                    "本批收尾后统计用量".into()
                }
                None => "用量未核实".into(),
            };
            lines.push(format!("    {detail}"));
        }
    }
    if report.with_billing {
        lines.push(
            "\nKEI 小计只含完整匹配的角色，可能包含订阅额度。钱包扣款请查看 KEI 账单。".into(),
        );
    } else if report
        .totals
        .as_ref()
        .is_some_and(|s| s.billing_attempts > 0)
    {
        lines.push(format!(
            "\n核对相关团队费用  aris team review-usage {} {} --with-billing",
            report.id, report.version
        ));
    }
    lines.join("\n")
}
