//! Read the durable recovery ledger without taking over an orphaned run.
//! Only an explicit request for one execution may reconcile KEI account logs.
use crate::conversation_usage::summary;
use anyhow::{ensure, Result};
use aris_core::{
    harness::recovery::Run,
    synthesis::impact::estimate::conversation::{recovery_usage, RecoveryUsage},
    Runtime,
};
use chrono::DateTime;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[cfg(test)]
mod tests;

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "恢复历史  aris team recovery-history <团队ID>\n本批用量  aris team recovery-history <团队ID> --run <恢复编号>\n核对费用  在本批用量命令后加 --with-billing"
)]
pub(crate) struct Args {
    /// 团队编号
    #[arg(value_parser = identifier)]
    id: String,
    /// 只查看指定批次，并统计该批次各角色的用量
    #[arg(long, value_parser = identifier)]
    run: Option<String>,
    /// 使用相关 KEI Key 核对这次恢复的近期用量日志
    #[arg(long, requires = "run")]
    with_billing: bool,
    /// 输出结构化记录
    #[arg(long)]
    json: bool,
}

fn identifier(value: &str) -> Result<String, String> {
    if value.is_empty() || value.contains(['/', '\\']) || value.contains(char::is_whitespace) {
        return Err("请提供完整编号".into());
    }
    Ok(value.to_owned())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query<'a> {
    workspace: &'a str,
    id: &'a str,
    run_id: &'a str,
    #[serde(default)]
    with_billing: bool,
}

impl Query<'_> {
    async fn report(&self, rt: Arc<Runtime>) -> Result<RecoveryUsage> {
        ensure!(
            self.workspace == rt.workspace_root.to_string_lossy().as_ref(),
            "项目已切换，请在原项目查看恢复用量"
        );
        ensure!(
            identifier(self.id).is_ok() && identifier(self.run_id).is_ok(),
            "请提供团队编号和恢复编号"
        );
        let report = recovery_usage(rt, self.id, self.run_id, self.with_billing).await?;
        ensure!(
            report.workspace == self.workspace
                && report.team_id == self.id
                && report.run.id == self.run_id
                && report.with_billing == self.with_billing
                && report.lanes.len() == report.run.lanes.len()
                && report
                    .lanes
                    .iter()
                    .zip(&report.run.lanes)
                    .all(|(row, lane)| {
                        row.agent_id.as_deref() == Some(lane.agent_id.as_str())
                            && row.session_id == lane.session_id
                    }),
            "恢复用量与所选批次不一致，请重新查看"
        );
        Ok(report)
    }
}

pub(super) async fn rpc(rt: Arc<Runtime>, params: &Value) -> Result<Value> {
    ensure!(params.is_object(), "请指定项目、团队和恢复编号");
    let query =
        Query::deserialize(params).map_err(|_| anyhow::anyhow!("请核对恢复用量查询参数"))?;
    Ok(serde_json::to_value(query.report(rt).await?)?)
}

impl Args {
    pub(crate) async fn run(self, rt: Arc<Runtime>) -> Result<()> {
        let workspace = rt.workspace_root.to_string_lossy().into_owned();
        if let Some(run_id) = &self.run {
            let report = Query {
                workspace: &workspace,
                id: &self.id,
                run_id,
                with_billing: self.with_billing,
            }
            .report(rt)
            .await?;
            if self.json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "{}",
                    render(&self.id, std::slice::from_ref(&report.run), Some(&report))
                );
            }
        } else {
            let runs = rt.teams.recovery_history(&rt, &self.id)?;
            if self.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "workspace": workspace, "team_id": self.id, "recoveries": runs
                    }))?
                );
            } else {
                println!("{}", render(&self.id, &runs, None));
            }
        }
        Ok(())
    }
}

fn timing(status: &str, start: Option<&str>, end: Option<&str>) -> String {
    let state = match status {
        "running" => "运行中",
        "completed" => "已完成",
        "cancelled" => "已取消",
        "waiting_input" => "等待补充",
        "interrupted" => "已中断",
        "failed" => "失败",
        "pending" => "待执行",
        _ => "状态未知",
    };
    let Some(start) = start else {
        return format!("{state} · 无开工记录");
    };
    let Some(end) = end else {
        return format!("{state} · 开始 {start}");
    };
    let mut text = format!("{state} · {start} → {end}");
    if let (Ok(a), Ok(b)) = (
        DateTime::parse_from_rfc3339(start),
        DateTime::parse_from_rfc3339(end),
    ) {
        if b >= a {
            text.push_str(&format!(
                " · 耗时 {:.3} 秒",
                (b - a).num_milliseconds() as f64 / 1000.
            ));
        }
    }
    text
}

fn reason(previous: &str, cause: Option<&str>) -> &'static str {
    match previous {
        "completed" => "受邀协作",
        "cancelled" => "此前已取消",
        "pending" => "此前待执行",
        "failed" => match cause {
            Some("timeout") => "重试 · 请求超时",
            Some("auth") => "重试 · 认证失败",
            Some("rate_limit") => "重试 · 请求限流",
            Some("quota") => "重试 · 额度不足",
            Some("connection") => "重试 · 连接失败",
            Some("server") => "重试 · 服务异常",
            Some("interrupted") => "重试 · 执行中断",
            Some("dependency") => "接续执行 · 前置任务未完成",
            Some("budget") => "重试 · 预算限制",
            _ => "重试 · 上轮失败",
        },
        _ => "续办",
    }
}

fn render(id: &str, runs: &[Run], report: Option<&RecoveryUsage>) -> String {
    let mut lines = vec![if report.is_some() {
        format!("团队 {id} · 恢复用量")
    } else {
        format!("团队 {id} · {} 次恢复", runs.len())
    }];
    if runs.is_empty() {
        lines.push("暂无恢复记录。".into());
    }
    for run in runs.iter().rev() {
        lines.push(format!(
            "\n恢复 {} · {}",
            run.id,
            timing(&run.status, Some(&run.started_at), run.ended_at.as_deref())
        ));
        if !run.retained.is_empty() {
            lines.push(format!("保留成果 · {}", run.retained.join("、")));
        }
        if let Some(r) = report {
            lines.push("本批合计 · 含重试、下游任务和临时协作".into());
            summary(&mut lines, &r.totals, r.with_billing);
            lines.push("其中重试 · 上轮失败的角色，排除等待前置任务的角色".into());
            summary(&mut lines, &r.retry_totals, r.with_billing);
        }
        for (i, lane) in run.lanes.iter().enumerate() {
            let profile = if lane.from_profile == lane.to_profile {
                format!("沿用 {}", lane.from_profile)
            } else {
                format!("{} → {}", lane.from_profile, lane.to_profile)
            };
            lines.push(format!(
                "  {} ({}) · {} · {profile} · {} 轮",
                lane.name,
                lane.agent_id,
                reason(&lane.previous_status, lane.cause.as_deref()),
                lane.turns.len()
            ));
            lines.push(format!(
                "  {}",
                timing(
                    &lane.status,
                    lane.started_at.as_deref(),
                    lane.ended_at.as_deref()
                )
            ));
            if let Some(r) = report {
                let row = &r.lanes[i];
                if !row.models.is_empty() {
                    lines.push(format!("  请求模型 · {}", row.models.join("、")));
                }
                summary(&mut lines, &row.totals, r.with_billing);
            }
        }
    }
    if let Some(r) = report {
        if r.with_billing {
            lines.push("仅在请求完整匹配时显示 KEI 额度折算，可能包含订阅额度。".into());
        } else if r.run.status == "running" {
            lines.push("本批仍在执行，结束后可加 --with-billing 核对费用。".into());
        } else if r.totals.attempts > 0 {
            lines.push("如需用 KEI Key 核对本批费用，可加 --with-billing。".into());
        }
    } else if let Some(last) = runs.last() {
        lines.push(format!(
            "\n查看最近一批用量  aris team recovery-history {id} --run {}",
            last.id
        ));
    }
    lines.join("\n")
}
