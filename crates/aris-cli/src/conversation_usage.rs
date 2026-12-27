//! Conversation totals are scoped to a project and an exact team or session.
//! Refreshing the public price cache and matching account logs are independent.
use crate::team_estimate::{count, range, usd};
use anyhow::{ensure, Context, Result};
use aris_core::{
    synthesis::impact::estimate::conversation::{self, Report, Summary, Target},
    Runtime,
};
use serde_json::Value;
use std::sync::Arc;

#[cfg(test)]
mod tests;

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "会话用量  aris usage --session <会话ID>\n单轮用量  aris usage --session <会话ID> --turn <轮次ID>\n团队用量  aris usage --team <团队ID>\n两个联网选项可单独使用，默认不联网。"
)]
pub(crate) struct Args {
    #[command(flatten)]
    query: Query,
    /// 输出结构化报告，含各会话和角色的覆盖情况
    #[arg(long)]
    json: bool,
}

fn identifier(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() {
        return Err("请输入完整编号".into());
    }
    Ok(raw.to_owned())
}

#[derive(clap::Args, Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    /// 统计该团队的 Admin 和所有工作角色
    #[arg(long = "team", required_unless_present = "session_id", conflicts_with = "session_id", value_parser = identifier)]
    team_id: Option<String>,
    /// 统计指定会话，用完整会话 ID
    #[arg(long = "session", value_parser = identifier)]
    session_id: Option<String>,
    /// 只统计当前会话的指定轮次
    #[arg(long = "turn", requires = "session_id", conflicts_with = "team_id", value_parser = identifier)]
    turn_id: Option<String>,
    /// 匿名刷新 KEI 公开价目表。默认只读取有效的本地缓存
    #[arg(long)]
    #[serde(default)]
    refresh_prices: bool,
    /// 使用已配置的 KEI Key 核对近期用量日志
    #[arg(long)]
    #[serde(default)]
    with_billing: bool,
}

impl Query {
    fn target(&self) -> Result<Target> {
        for id in [&self.team_id, &self.session_id, &self.turn_id]
            .into_iter()
            .flatten()
        {
            ensure!(!id.trim().is_empty(), "团队、会话和轮次编号不能为空");
        }
        match (&self.team_id, &self.session_id) {
            (Some(id), None) if self.turn_id.is_none() => Ok(Target::Team(id.clone())),
            (None, Some(session_id)) => Ok(Target::Session {
                session_id: session_id.clone(),
                turn_id: self.turn_id.clone(),
            }),
            _ => anyhow::bail!("请选择一个团队或一个会话，按轮次查询时请同时指定会话"),
        }
    }

    async fn report(&self, runtime: Arc<Runtime>) -> Result<Report> {
        let workspace = runtime.workspace_root.to_string_lossy().into_owned();
        let report = conversation::usage(
            runtime,
            self.target()?,
            self.refresh_prices,
            self.with_billing,
        )
        .await?;
        ensure!(
            report.workspace == workspace
                && report.team_id == self.team_id
                && report.session_id == self.session_id
                && report.turn_id == self.turn_id
                && report.with_billing == self.with_billing,
            "项目或用量查询范围已变化，请重新查询"
        );
        Ok(report)
    }
}

pub(crate) async fn rpc(runtime: Arc<Runtime>, mut params: Value) -> Result<Value> {
    let fields = params.as_object_mut().context("请提供项目和用量查询范围")?;
    // Never resolve a path supplied over RPC. The host selected the project;
    // a stale tab must fail before an optional price or account request.
    let workspace = fields.remove("workspace").context("请提供当前项目路径")?;
    ensure!(
        workspace.as_str() == Some(runtime.workspace_root.to_string_lossy().as_ref()),
        "当前项目已切换，请在原项目查询用量"
    );
    ensure!(
        !fields.values().any(Value::is_null),
        "请省略未使用的查询字段"
    );
    let query: Query = serde_json::from_value(params).context("请检查用量查询的编号和联网选项")?;
    Ok(serde_json::to_value(query.report(runtime).await?)?)
}

impl Args {
    pub(crate) async fn run(self, runtime: Arc<Runtime>) -> Result<()> {
        let report = self.query.report(runtime).await?;
        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("{}", render(&report));
        }
        Ok(())
    }
}

fn summary(lines: &mut Vec<String>, value: &Summary, billing: bool) {
    if value.incomplete {
        lines.push("  部分回执无法核实，仅列已记录的用量。".into());
    }
    if value.attempts == 0 {
        lines.push("  暂无可统计的模型请求。".into());
        return;
    }
    lines.push(format!(
        "  {} 轮 · {} 次调用 · {} 次请求 · 输入 {} · 输出 {} · 缓存读取 {}",
        value.turns,
        value.calls,
        value.attempts,
        count(value.input_tokens),
        count(value.output_tokens),
        count(value.cache_read_tokens)
    ));
    let price = if value.priced_attempts == value.attempts {
        range(value.low_usd, value.high_usd)
    } else {
        "未完整计价".into()
    };
    lines.push(format!(
        "  KEI 公开价估算 {price} · 已计价 {}/{} 次请求",
        value.priced_attempts, value.attempts
    ));
    if billing {
        let cost = match (value.billing, value.billed_usd) {
            ("matched", Some(amount))
                if value.matched_attempts == value.attempts && !value.incomplete =>
            {
                usd(amount)
            }
            ("unavailable", _) => "日志暂不可用".into(),
            ("unmatched", _) => "未匹配".into(),
            ("off", _) => "未查询".into(),
            _ => "未完整匹配".into(),
        };
        lines.push(format!(
            "  KEI 额度折算 {cost} · 匹配 {}/{} 次请求",
            value.matched_attempts, value.attempts
        ));
    }
}

fn render(report: &Report) -> String {
    let mut lines = vec![format!("用量报告 · {}", report.workspace)];
    if let Some(team) = &report.team_id {
        lines.push(format!("团队 {team}"));
    }
    if let Some(session) = &report.session_id {
        let turn = report
            .turn_id
            .as_deref()
            .map(|id| format!(" · 轮次 {id}"))
            .unwrap_or_default();
        lines.push(format!("会话 {session}{turn}"));
    }
    if report.price_refresh_failed {
        lines.push("KEI 公开价刷新失败。".into());
    }
    if let Some(at) = &report.prices_at {
        lines.push(format!("KEI 公开价缓存更新于 {at}"));
    } else {
        lines.push("暂无有效价目表缓存。可加 --refresh-prices 匿名刷新。".into());
    }
    lines.push("\n合计".into());
    summary(&mut lines, &report.totals, report.with_billing);
    for lane in &report.lanes {
        let stage = match lane.stage {
            "chat" => "聊天",
            "admin" => "Admin",
            "worker" => "工作角色",
            other => other,
        };
        let mut heading = format!("\n{stage} · {}", lane.name);
        if let Some(agent) = &lane.agent_id {
            heading.push_str(&format!(" ({agent})"));
        }
        if !lane.session_id.is_empty() {
            heading.push_str(&format!(" · 会话 {}", lane.session_id));
        }
        lines.push(heading);
        if !lane.models.is_empty() {
            lines.push(format!("  请求模型  {}", lane.models.join("、")));
        }
        summary(&mut lines, &lane.totals, report.with_billing);
    }
    lines.push("\n请求数包含重试。Token 按输入、输出和缓存读取列示。公开价估算只覆盖具有 KEI 来源标记且可计价的请求。".into());
    if report.with_billing {
        lines.push(
            "仅在请求完整匹配时显示额度折算，可能包含订阅额度。实际扣款请查看 KEI 账单。".into(),
        );
    } else {
        lines.push("如需用 KEI Key 核对费用，可加 --with-billing。".into());
    }
    lines.join("\n")
}
