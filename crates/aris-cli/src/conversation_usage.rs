//! Conversation totals are scoped to a project and an exact team or session.
//! Refreshing the public price cache and matching account logs are independent.
use crate::team_estimate::{count, range, usd};
use anyhow::{ensure, Context, Result};
use aris_core::{
    synthesis::impact::estimate::conversation::{self, Basis, Followup, Report, Summary, Target},
    Runtime,
};
use serde_json::Value;
use std::sync::Arc;

mod activity;
pub(crate) mod project;
#[cfg(test)]
mod tests;

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "项目用量  aris usage --project --days 7\n会话用量  aris usage --session <会话ID>\n单轮用量  aris usage --session <会话ID> --turn <轮次ID>\n团队用量  aris usage --team <团队ID>\n两个联网选项可单独使用，默认不联网。"
)]
pub(crate) struct Args {
    /// 查看当前项目的会话、智能体、模型、每日用量和任务完成情况
    #[arg(long, conflicts_with_all = ["team_id","session_id","turn_id","followups"])]
    project: bool,
    /// 项目用量按 UTC 自然日统计，默认近 7 天。0 表示全部
    #[arg(long, requires = "project", conflicts_with_all = ["team_id", "session_id", "turn_id", "followups"], value_parser = project::days)]
    days: Option<u8>,
    #[command(flatten)]
    query: Query,
    /// 输出结构化报告，含各会话和角色的覆盖情况
    #[arg(long)]
    json: bool,
    /// 展开全部续办对比及逐角色明细，JSON 默认包含完整记录
    #[arg(long, requires = "team_id", conflicts_with_all = ["session_id", "turn_id"])]
    followups: bool,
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
    #[arg(long = "team", required_unless_present_any = ["session_id", "project"], conflicts_with = "session_id", value_parser = identifier)]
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
        if self.project {
            return project::show(
                runtime,
                self.days.unwrap_or(7),
                self.query.refresh_prices,
                self.query.with_billing,
                self.json,
            )
            .await;
        }
        let report = self.query.report(runtime).await?;
        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else if self.followups {
            println!("{}", render_history(&report, true));
        } else {
            println!("{}", render(&report));
        }
        Ok(())
    }
}

pub(crate) fn summary(lines: &mut Vec<String>, value: &Summary, billing: bool) {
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

fn basis(value: &Basis) -> String {
    if value.roles == 0 {
        return "无角色".into();
    }
    let mut s = format!(
        "{} 个角色 · 交付用量覆盖 {}/{} · 已计价 {}/{}",
        value.roles, value.usage_roles, value.roles, value.priced_roles, value.roles
    );
    if value.usage_roles > 0 {
        s.push_str(&format!(" · 上次已知 {} 次请求", value.attempts));
    }
    if value.priced_roles == value.roles {
        s.push_str(&format!(" · {}", range(value.low_usd, value.high_usd)));
    } else {
        s.push_str(" · 未完整计价");
    }
    s
}

fn compare(lines: &mut Vec<String>, plan: &Followup, detail: bool, billing: bool) {
    lines.push(format!(
        "\n续办对比 · {} · 派工 {}/{} 个角色",
        plan.at, plan.selected.roles, plan.all.roles
    ));
    for (label, value) in [
        ("按需派工", &plan.selected),
        ("全员重跑", &plan.all),
        ("计划未派", &plan.skipped),
    ] {
        lines.push(format!("  {label} · {}", basis(value)));
    }
    lines.push("按各角色上次交付的工作量与派工时的主备模型重估。未派角色仍可参与临时协作。".into());
    lines.push("本次续办实际回执 · Admin".into());
    summary(lines, &plan.admin, billing);
    if detail {
        activity::details(lines, &plan.admin_activity, &plan.admin, billing);
    }
    lines.push("本次续办实际回执 · 工作角色".into());
    summary(lines, &plan.workers, billing);
    activity::highlights(lines, plan, billing);
    if detail {
        for role in &plan.roles {
            let dispatch = if role.selected {
                "已派工"
            } else if role.actual.attempts > 0 {
                "计划外开工"
            } else {
                "计划未派"
            };
            let route = role
                .model
                .iter()
                .chain(&role.fallback_models)
                .cloned()
                .collect::<Vec<_>>();
            let model = if route.is_empty() {
                "无可用计价路线".into()
            } else {
                route.join(" → ")
            };
            lines.push(format!(
                "  {} ({}) · {dispatch} · {model}",
                role.name, role.agent_id
            ));
            lines.push(format!("  重估 · {}", basis(&role.previous)));
            summary(lines, &role.actual, billing);
            activity::details(lines, &role.activity, &role.actual, billing);
        }
    }
}

fn render(report: &Report) -> String {
    render_history(report, false)
}

fn render_history(report: &Report, detail: bool) -> String {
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
    if detail {
        if report.followups.is_empty() {
            lines.push("暂无可核对的 Admin 续办记录。".into());
        }
        for plan in &report.followups {
            compare(&mut lines, plan, true, report.with_billing);
        }
    } else if let Some(latest) = report.followups.first() {
        compare(&mut lines, latest, false, report.with_billing);
        lines.push(format!(
            "共 {} 轮续办，加 --followups 展开逐轮明细。",
            report.followups.len()
        ));
    }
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
