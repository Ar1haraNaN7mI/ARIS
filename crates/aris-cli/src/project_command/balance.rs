//! KEI balances are shared by credentials. Only an explicit refresh contacts KEI.
use crate::team_estimate::usd;
use anyhow::{bail, ensure, Context, Result};
use aris_core::{
    kei_balance::{Report, Status},
    Runtime,
};
use serde_json::Value;
use std::{io::Write, sync::Arc};
use tokio::task::spawn_blocking;

#[cfg(test)]
mod tests;

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum Preflight {
    On,
    Off,
}

#[derive(clap::Args, Clone, Copy, Debug)]
#[command(
    after_help = "查看本地配置  aris project balance\n查询当前余额  aris project balance --refresh\n开启检查      aris project balance --preflight on\n余额只保留在当前进程中。多个密钥可能共用钱包和订阅，各组余额请分别查看。"
)]
pub(crate) struct Options {
    /// 用本项目已配置的 KEI 密钥查询余额
    #[arg(long, conflicts_with = "preflight")]
    refresh: bool,
    /// 设置本项目派工前的余额检查，本次只保存设置
    #[arg(long, value_enum)]
    preflight: Option<Preflight>,
    /// 输出项目、检查设置、更新时间和各组余额的 JSON
    #[arg(long)]
    json: bool,
}

impl Options {
    pub(super) async fn apply(self, rt: Arc<Runtime>) -> Result<Report> {
        if self.refresh {
            return rt.refresh_kei_balance().await;
        }
        spawn_blocking(move || {
            let current = rt.kei_balance()?;
            match self.preflight {
                None => Ok(current),
                Some(switch) => rt.set_kei_preflight(
                    current.revision.as_deref(),
                    matches!(switch, Preflight::On),
                ),
            }
        })
        .await?
    }

    pub(super) fn write(&self, report: &Report, mut out: impl Write) -> Result<()> {
        if self.json {
            writeln!(out, "{}", serde_json::to_string_pretty(report)?)?;
        } else {
            writeln!(out, "{}", render(report))?;
        }
        Ok(())
    }
}

fn render(report: &Report) -> String {
    let check = if report.preflight {
        "已开启"
    } else {
        "已关闭"
    };
    let mut lines = vec![format!(
        "KEI 余额 · {} · 派工前检查{check}",
        report.workspace
    )];
    if report.groups.is_empty() {
        lines.push("未找到可查询的 KEI 密钥，请在 ARIS 的模型设置中导入。".into());
        return lines.join("\n");
    }
    if let Some(at) = &report.checked_at {
        let freshness = if report.stale {
            " · 记录已过期"
        } else {
            ""
        };
        lines.push(format!("上次查询  {at}{freshness}"));
    }
    for (index, group) in report.groups.iter().enumerate() {
        let status = match group.status {
            Status::Unchecked => "尚未查询",
            Status::Active => "有效",
            Status::Invalid => "密钥无效",
            Status::Disabled => "已停用",
            Status::Expired => "已过期",
            Status::Exhausted => "密钥额度已用完",
            Status::Unavailable => "暂时无法查询",
            Status::RateLimited => "查询过于频繁，请稍后刷新",
        };
        lines.push(format!(
            "\n第 {} 组 · {status} · {}",
            index + 1,
            group.models.join("、")
        ));
        lines.push(format!("  配置  {}", group.profiles.join("、")));
        if let Some(wallet) = group.wallet_usd {
            lines.push(format!("  钱包余额  {}", usd(wallet)));
        }
        let mut key = match (group.key_remaining_usd, group.key_limit_usd) {
            (Some(left), Some(limit)) => format!("剩余 {} / 上限 {}", usd(left), usd(limit)),
            (Some(left), None) => format!("剩余 {}", usd(left)),
            (None, Some(limit)) => format!("上限 {}", usd(limit)),
            (None, None) if matches!(group.status, Status::Active | Status::Exhausted) => {
                "不限额".into()
            }
            (None, None) => String::new(),
        };
        if let Some(at) = &group.expires_at {
            if !key.is_empty() {
                key.push_str(" · ");
            }
            key.push_str(&format!("{at} 到期"));
        }
        if !key.is_empty() {
            lines.push(format!("  密钥  {key}"));
        }
        if let Some(sub) = &group.subscription {
            let expiry = sub
                .expires_at
                .as_ref()
                .map(|at| format!(" · 最早 {at} 到期"))
                .unwrap_or_default();
            lines.push(format!(
                "  订阅  剩余 {} / 上限 {}{expiry}",
                usd(sub.remaining_usd),
                usd(sub.limit_usd)
            ));
        }
    }
    if report.groups.len() > 1 {
        lines.push("\n多个密钥可能共用钱包和订阅，各组余额请分别查看。".into());
    }
    lines.push("刷新余额  aris project balance --refresh".into());
    lines.join("\n")
}

pub(crate) async fn rpc(rt: Arc<Runtime>, params: Value) -> Result<Value> {
    let fields = params.as_object().context("请提供当前项目路径")?;
    ensure!(
        params["workspace"].as_str() == Some(rt.workspace_root.to_string_lossy().as_ref()),
        "当前项目已切换，请重新打开 KEI 余额"
    );
    // Do not turn a typo or a partial update into a read or a network request.
    let report = match (
        fields.len(),
        fields.get("refresh"),
        fields.get("revision"),
        fields.get("preflight"),
    ) {
        (1, None, None, None) => spawn_blocking(move || rt.kei_balance()).await??,
        (2, Some(Value::Bool(true)), None, None) => rt.refresh_kei_balance().await?,
        (3, None, Some(revision), Some(Value::Bool(enabled))) => {
            let expected = match revision {
                Value::Null => None,
                Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
                _ => bail!("请提供当前检查设置的版本，首次设置时填 null"),
            };
            let enabled = *enabled;
            spawn_blocking(move || rt.set_kei_preflight(expected.as_deref(), enabled)).await??
        }
        _ => bail!("查看只需 workspace，刷新时将 refresh 设为 true，修改时请同时提供 revision 和 preflight"),
    };
    Ok(serde_json::to_value(report)?)
}
