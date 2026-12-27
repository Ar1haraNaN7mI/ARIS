//! The interactive request always confirms the scope of an earlier local read.
//! The CLI selects the current projection directly with an explicit switch.
use super::{range, usd};
use anyhow::{ensure, Context, Result};
use aris_core::{
    synthesis::impact::estimate::{
        self,
        project::{self, Metrics, Report, Tasks},
    },
    Runtime,
};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

pub(super) fn days(raw: &str) -> Result<u8, String> {
    match raw {
        "0" | "1" | "7" | "30" => Ok(raw.parse().expect("valid days")),
        _ => Err("可选天数为 1、7、30 或 0（全部）".into()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    workspace: String,
    days: u8,
    with_billing: bool,
    snapshot: Option<String>,
}

pub(crate) async fn rpc(rt: Arc<Runtime>, params: Value) -> Result<Value> {
    ensure!(
        params
            .as_object()
            .is_some_and(|obj| obj.values().all(|v| !v.is_null())),
        "请提供当前项目、天数和核对选项"
    );
    let query: Request = serde_json::from_value(params).context("请检查项目用量查询范围")?;
    ensure!(
        query.workspace == rt.workspace_root.to_string_lossy(),
        "项目已切换，请重新打开用量"
    );
    ensure!(
        query.snapshot.is_some() == query.with_billing
            && query
                .snapshot
                .as_deref()
                .is_none_or(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
        "请先查看本地用量再核对费用"
    );
    let report = project::usage(rt, query.days, query.with_billing, query.snapshot).await?;
    Ok(serde_json::to_value(report)?)
}

pub(super) async fn show(
    rt: Arc<Runtime>,
    days: u8,
    refresh: bool,
    billing: bool,
    json: bool,
) -> Result<()> {
    if refresh {
        estimate::refresh_reference_prices(rt.outer_home.clone()).await?;
    }
    let report = project::usage(rt, days, billing, None).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", render(&report));
    }
    Ok(())
}

fn tasks(t: &Tasks) -> String {
    format!(
        "完成 {} · 失败 {} · 已取消 {} · 未结 {}",
        t.completed, t.failed, t.cancelled, t.active
    )
}

fn metrics(m: &Metrics, billing: bool) -> String {
    if m.attempts == 0 {
        return "暂无请求".into();
    }
    let mut parts = vec![
        format!(
            "{} 次调用 · {} 次请求 · 成功 {} · 重试 {} · 备用模型请求 {} · 超时 {}",
            m.calls, m.attempts, m.successful, m.retries, m.fallbacks, m.timeouts
        ),
        format!("请求累计 {:.2} 秒", m.elapsed_ms as f64 / 1000.),
    ];
    if m.token_samples > 0 {
        parts.push(format!(
            "输入 {} · 输出 {} Token（{}/{} 次）",
            m.input_tokens, m.output_tokens, m.token_samples, m.attempts
        ));
    } else {
        parts.push("Token 未记录".into());
    }
    if m.cache_samples > 0 {
        parts.push(format!(
            "缓存读取 {}（{} 次）",
            m.cache_read_tokens, m.cache_samples
        ));
    }
    if m.priced_attempts > 0 {
        parts.push(format!(
            "公开价预估 {}（{} 次）",
            range(m.low_usd, m.high_usd),
            m.priced_attempts
        ));
    }
    if billing {
        parts.push(format!(
            "KEI 折算小计 {}（已核对 {}/{} 次）",
            m.billed_usd.map(usd).unwrap_or_else(|| "未核实".into()),
            m.matched_attempts,
            m.billing_attempts
        ));
        if m.unconfigured_attempts > 0 {
            parts.push(format!("缺少对应档案或 Key {} 次", m.unconfigured_attempts));
        }
        if m.unavailable_attempts > 0 {
            parts.push(format!(
                "KEI 日志或折算信息暂不可用 {} 次",
                m.unavailable_attempts
            ));
        }
        let missing = m.billing_attempts
            - m.matched_attempts
            - m.unconfigured_attempts
            - m.unavailable_attempts;
        if missing > 0 {
            parts.push(format!("近期日志未匹配 {} 次", missing));
        }
    }
    parts.join(" · ")
}

pub(super) fn render(report: &Report) -> String {
    let period = match report.days {
        0 => "全部记录".into(),
        1 => "今天".into(),
        n => format!("近 {n} 天"),
    };
    let mut lines = vec![
        format!("项目用量 · {period}（UTC） · {}", report.workspace),
        metrics(&report.totals, report.with_billing),
        format!("项目任务现状（全部时间） · {}", tasks(&report.tasks)),
    ];
    if report.incomplete {
        lines.push("部分数据无法核实，仅汇总可确认的记录。".into());
    }
    if report.legacy_records > 0 {
        lines.push(format!(
            "另有 {} 条旧用量记录缺少请求标识，未计入。",
            report.legacy_records
        ));
    }
    if !report.conversations.is_empty() {
        lines.push("\n会话与智能体".into());
    }
    for c in &report.conversations {
        let archive = if c.archived { " · 已归档" } else { "" };
        let id = c.id.as_ref().map(|v| format!(" ({v})")).unwrap_or_default();
        lines.push(format!(
            "{}{}{} · {}",
            c.name,
            id,
            archive,
            metrics(&c.totals, report.with_billing)
        ));
        if c.tasks != Tasks::default() {
            lines.push(format!("  全部任务 · {}", tasks(&c.tasks)));
        }
        for lane in &c.lanes {
            let id = lane
                .agent_id
                .as_deref()
                .or(lane.session_id.as_deref())
                .map(|v| format!(" ({v})"))
                .unwrap_or_default();
            lines.push(format!(
                "  {}{} · {} · {}",
                lane.name,
                id,
                lane.models.join("、"),
                metrics(&lane.totals, report.with_billing)
            ));
        }
    }
    if !report.models.is_empty() {
        lines.push("\n请求模型".into());
    }
    for row in &report.models {
        let actual = if row.reported.is_empty() {
            String::new()
        } else {
            format!(" · 回执 {}", row.reported.join("、"))
        };
        lines.push(format!(
            "{}{} · {}",
            row.name,
            actual,
            metrics(&row.totals, report.with_billing)
        ));
    }
    if !report.daily.is_empty() {
        lines.push("\n每日用量（UTC）".into());
    }
    for day in &report.daily {
        lines.push(format!(
            "{} · {}",
            day.date,
            metrics(&day.totals, report.with_billing)
        ));
    }
    if report.totals.attempts > 0 {
        lines.push("\n同一次调用可能涉及多个模型或跨日。请求累计耗时含并发重叠。".into());
        if report.with_billing {
            lines.push(
                "仅汇总有唯一匹配记录的请求，额度折算可能含订阅。钱包扣款以 KEI 账单为准。".into(),
            );
        } else if report.totals.billing_attempts > 0 {
            lines.push(format!(
                "核对费用  aris usage --project --days {} --with-billing",
                report.days
            ));
        }
    }
    lines.join("\n")
}
