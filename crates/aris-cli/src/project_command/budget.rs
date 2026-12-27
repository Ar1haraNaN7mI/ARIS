//! User-owned project limits. Both entry points use the same compare-and-set
//! operation. Reading a budget never starts work or fetches prices.
use crate::team_estimate::usd;
use anyhow::{ensure, Context, Result};
use aris_core::{
    project_budget::{Cycle, Limits, ProjectBudget},
    Runtime,
};
use serde_json::Value;
use std::{io::Write, sync::Arc};
use tokio::task::spawn_blocking;

#[cfg(test)]
mod tests;

const MAX_COUNT: u64 = (1 << f64::MANTISSA_DIGITS) - 1;

#[derive(clap::Args, Clone, Copy, Debug)]
#[group(id = "project_limits", multiple = true)]
struct Flags {
    /// 全项目的模型请求总次数，含重试和备用模型
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..=MAX_COUNT))]
    max_requests: Option<u64>,
    /// 输入和输出 Token 总量
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..=MAX_COUNT))]
    max_tokens: Option<u64>,
    /// 按本地 KEI 公开价上界估算的美元上限
    #[arg(long, value_name = "USD", value_parser = crate::team_queue::budget)]
    max_usd: Option<f64>,
}

#[derive(clap::Args, Clone, Copy, Debug)]
#[command(
    after_help = "只查看  aris project budget\n每月限额  aris project budget --cycle month --max-requests 500 --max-usd 10\n调整时请写出全部上限，未指定的上限会移除。本期累计保留。周期默认为月，省略 --cycle 时保留现有周期。"
)]
pub(crate) struct Options {
    #[command(flatten)]
    flags: Flags,
    /// UTC 自然月 month、自然日 day 或手动结束 manual
    #[arg(long, value_name = "month|day|manual", requires = "project_limits", value_parser = parse_cycle)]
    cycle: Option<Cycle>,
    /// 关闭项目预算并结束本期累计，保留历史用量
    #[arg(long, conflicts_with_all = ["project_limits", "cycle"])]
    clear: bool,
    /// 输出项目路径、上限、本期累计、预留和预算版本
    #[arg(long)]
    json: bool,
}

fn parse_cycle(raw: &str) -> Result<Cycle, String> {
    match raw {
        "month" => Ok(Cycle::Month),
        "day" => Ok(Cycle::Day),
        "manual" => Ok(Cycle::Manual),
        _ => Err("项目预算周期请选择 month、day 或 manual".into()),
    }
}

impl Options {
    pub(super) fn apply(&self, rt: &Runtime) -> Result<ProjectBudget> {
        let previous = rt.project_budget()?;
        let limits = Limits {
            max_requests: self.flags.max_requests,
            max_tokens: self.flags.max_tokens,
            max_usd: self.flags.max_usd,
        };
        if !self.clear && limits == Limits::default() {
            return Ok(previous);
        }
        rt.set_project_budget(
            previous.revision.as_deref(),
            (!self.clear).then_some(limits),
            self.cycle.unwrap_or(previous.cycle),
        )
    }

    pub(super) fn write(&self, budget: &ProjectBudget, mut out: impl Write) -> Result<()> {
        if self.json {
            writeln!(out, "{}", serde_json::to_string_pretty(budget)?)?;
        } else {
            writeln!(out, "{}", render(budget))?;
        }
        Ok(())
    }
}

fn render(b: &ProjectBudget) -> String {
    let Some(limits) = &b.limits else {
        return format!(
            "项目预算未启用 · {}\n设置上限  aris project budget --max-requests 500\n查看历史  aris usage --project",
            b.workspace
        );
    };
    let cycle = match b.cycle {
        Cycle::Month => "每月",
        Cycle::Day => "每日",
        Cycle::Manual => "手动结束",
    };
    let mut lines = vec![format!("项目预算 · {} · {cycle}", b.workspace)];
    if let Some(at) = b.started_at {
        lines.push(format!("本期开始  {}", at.to_rfc3339()));
    }
    if let Some(at) = b.resets_at {
        lines.push(format!("下次重置  {}", at.to_rfc3339()));
    }
    let count = |limit: Option<u64>, used: u64| {
        limit.map_or_else(
            || "不限".to_string(),
            |n| format!("上限 {n} · 剩余 {}", n.saturating_sub(used)),
        )
    };
    lines.push(format!(
        "请求 {}（其中 {} 次进行中） · {}",
        b.requests,
        b.in_flight,
        count(limits.max_requests, b.requests)
    ));
    let measured = |value: String, missing: u64| {
        if missing > 0 {
            format!("已知 {value}（{missing} 次缺数据）")
        } else {
            format!("已结算 {value}")
        }
    };
    let tokens = match limits.max_tokens {
        Some(limit) if b.unknown_tokens > 0 => format!("上限 {limit} · 剩余待核对"),
        other => count(other, b.tokens.saturating_add(b.reserved_tokens)),
    };
    let price = match limits.max_usd {
        Some(limit) if b.unpriced > 0 => format!("上限 {} · 剩余待核对", usd(limit)),
        Some(limit) => format!(
            "上限 {} · 剩余 {}",
            usd(limit),
            usd((limit - b.usd_high - b.reserved_usd).max(0.))
        ),
        None => "不限".to_string(),
    };
    lines.push(format!(
        "输入与输出 Token {} · 预留 {} · {tokens}",
        measured(b.tokens.to_string(), b.unknown_tokens),
        b.reserved_tokens
    ));
    lines.push(format!(
        "KEI 公开价上界 {} · 预留 {} · {price}",
        measured(usd(b.usd_high), b.unpriced),
        usd(b.reserved_usd)
    ));
    if let Some(reason) = &b.blocked {
        lines.push(format!("已暂停新请求 · {reason}"));
    }
    if limits.max_usd.is_some() || b.unpriced > 0 {
        lines.push("刷新 KEI 公开价  aris team prices --refresh".into());
    }
    lines.push("查看历史用量  aris usage --project".into());
    lines.join("\n")
}

// Missing or misspelled fields must never clear a limit. Only explicit null
// disables a budget or removes an individual limit.
fn parse_limits(value: &Value) -> Result<Option<Limits>> {
    if value.is_null() {
        return Ok(None);
    }
    ensure!(
        value.as_object().is_some_and(|obj| obj.len() == 3
            && ["max_requests", "max_tokens", "max_usd"]
                .iter()
                .all(|name| obj.contains_key(*name))),
        "请完整提供 max_requests、max_tokens 和 max_usd，不限的项目填 null"
    );
    let limits: Limits =
        serde_json::from_value(value.clone()).context("请检查项目预算各项上限的数值")?;
    ensure!(limits != Limits::default(), "请至少设置一项项目上限");
    limits.validate()?;
    Ok(Some(limits))
}

pub(crate) async fn rpc(rt: Arc<Runtime>, params: Value) -> Result<Value> {
    let fields = params.as_object().context("请提供当前项目路径")?;
    ensure!(
        params["workspace"].as_str() == Some(rt.workspace_root.to_string_lossy().as_ref()),
        "当前项目已切换，请重新打开项目预算"
    );
    if fields.len() == 1 {
        return Ok(serde_json::to_value(
            spawn_blocking(move || rt.project_budget()).await??,
        )?);
    }
    ensure!(
        fields.len() == 4,
        "设置预算时请完整提供 workspace、revision、limits 和 cycle"
    );
    let expected = match fields.get("revision") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.to_owned()),
        _ => anyhow::bail!("请提供当前预算版本，首次设置时填 null"),
    };
    let limits = parse_limits(fields.get("limits").context("请提供上限，关闭时填 null")?)?;
    let cycle = parse_cycle(params["cycle"].as_str().context("请提供预算周期")?)
        .map_err(anyhow::Error::msg)?;
    let updated =
        spawn_blocking(move || rt.set_project_budget(expected.as_deref(), limits, cycle)).await??;
    Ok(serde_json::to_value(updated)?)
}
