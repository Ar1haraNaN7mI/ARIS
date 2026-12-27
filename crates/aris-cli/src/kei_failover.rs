//! Profile-scoped, ordered KEI backups. Discovery here is local and never
//! probes a model or publishes credentials in the CLI output.
use anyhow::{ensure, Context, Result};
use aris_core::{kei::KeiConfig, Runtime};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "列出档案  aris failover\n查看顺序  aris failover gpt\n设置顺序  aris failover gpt --backup gemini --backup kimi\n清空备用  aris failover gpt --clear\n使用档案 ID。仅按主档案的顺序切换，跳过缺少模型或密钥的备用档案。"
)]
pub(crate) struct Args {
    /// 主模型档案 ID。省略时列出所有本地 KEI 档案
    profile: Option<String>,
    /// 按输入顺序替换完整备用列表，可多次传入
    #[arg(
        long,
        value_name = "ID",
        requires = "profile",
        conflicts_with = "clear"
    )]
    backup: Vec<String>,
    /// 清空此主模型的备用列表
    #[arg(long, requires = "profile")]
    clear: bool,
    #[arg(long)]
    json: bool,
}

pub(crate) fn canonical(id: &str) -> &str {
    if id == "codex" {
        "gpt"
    } else {
        id
    }
}

/// Called with the KEI writer lock held. Modify one field of one profile.
/// Full validation, including duplicate routes, precedes atomic publication.
pub(crate) fn replace(config: &mut KeiConfig, id: &str, backups: Vec<String>) -> Result<bool> {
    let ids = backups
        .into_iter()
        .map(|id| canonical(&id).to_owned())
        .collect::<Vec<_>>();
    ensure!(
        ids.iter()
            .all(|id| config.profiles.iter().any(|p| p.id == *id)),
        "备用档案不存在，请运行 aris failover 查看档案 ID"
    );
    let profile = config
        .profiles
        .iter_mut()
        .find(|p| p.id == canonical(id))
        .context("主模型档案不存在，请运行 aris failover 查看档案 ID")?;
    if profile.fallback_profile_ids == ids {
        return Ok(false);
    }
    profile.fallback_profile_ids = ids;
    Ok(true)
}

pub(crate) async fn run(runtime: Arc<Runtime>, args: Args) -> Result<()> {
    let (method, params) = if args.clear || !args.backup.is_empty() {
        (
            "kei/failover",
            json!({"profile_id":args.profile, "fallback_profile_ids":args.backup}),
        )
    } else {
        ("kei/config", json!({}))
    };
    let snapshot = crate::team_service::dispatch(runtime, method, &params)
        .await
        .context("KEI 配置接口不可用")??;
    let report = report(&snapshot, args.profile.as_deref())?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", render(&report));
    }
    Ok(())
}

fn report(snapshot: &Value, primary: Option<&str>) -> Result<Value> {
    let profiles = snapshot["profiles"]
        .as_array()
        .context("无法读取 KEI 档案")?;
    // Allowlist the public fields needed for a route. Do not forward endpoint
    // details, environment references, or profile-specific tuning.
    let entry = |p: &Value| {
        let status = &snapshot["profile_status"][p["id"].as_str().unwrap_or_default()];
        let model = status["model"]
            .as_str()
            .or_else(|| p["model"].as_str())
            .unwrap_or_default();
        json!({"id":p["id"], "model":model.trim(), "state":status["state"]})
    };
    let mut routes = Vec::new();
    for profile in profiles {
        if primary.is_some_and(|id| profile["id"] != canonical(id)) {
            continue;
        }
        let mut row = entry(profile);
        let mut backups = Vec::new();
        let ids = profile["fallback_profile_ids"]
            .as_array()
            .context("无法读取备用顺序")?;
        for id in ids {
            let resolved = canonical(id.as_str().context("备用档案 ID 无效")?);
            let backup = profiles
                .iter()
                .find(|p| p["id"] == resolved)
                .context("备用档案不存在")?;
            backups.push(entry(backup));
        }
        row["fallback_profile_ids"] = json!(ids);
        row["backups"] = Value::Array(backups);
        routes.push(row);
    }
    ensure!(
        primary.is_none() || !routes.is_empty(),
        "主模型档案不存在，请运行 aris failover 查看档案 ID"
    );
    Ok(json!({"revision":snapshot["revision"],"profiles":routes}))
}

fn render(report: &Value) -> String {
    fn describe(entry: &Value, is_backup: bool) -> String {
        let state = entry["state"].as_str().unwrap_or_default();
        let label = match state {
            "ready" => "已配置",
            "missing_key" => "缺少密钥",
            "missing_model" => "未填写模型",
            _ => "配置无效",
        };
        let id = entry["id"].as_str().unwrap_or_default();
        let model = entry["model"].as_str().unwrap_or_default();
        let skipped = if is_backup && state != "ready" {
            "，将跳过"
        } else {
            ""
        };
        if model.is_empty() {
            format!("{id} · {label}{skipped}")
        } else {
            format!("{id} · {model} · {label}{skipped}")
        }
    }
    let mut lines = vec!["KEI 备用顺序 · 按本地配置显示".into()];
    for row in report["profiles"].as_array().into_iter().flatten() {
        lines.push(format!("主档案  {}", describe(row, false)));
        let backups = row["backups"].as_array().map_or(&[][..], |v| v.as_slice());
        if backups.is_empty() {
            lines.push("  未设置备用".into());
        }
        for (index, backup) in backups.iter().enumerate() {
            lines.push(format!("  {}. {}", index + 1, describe(backup, true)));
        }
    }
    if lines.len() == 1 {
        lines.push("请先从 KEI 导入模型。".into());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Commands};
    use clap::Parser;

    #[test]
    fn read_is_default_and_mutations_require_one_primary() {
        let parse = |rest: &[&str]| {
            Cli::try_parse_from(["aris", "failover"].into_iter().chain(rest.iter().copied()))
        };
        let Some(Commands::Failover(list)) = parse(&[]).unwrap().command else {
            panic!()
        };
        assert!(list.profile.is_none() && list.backup.is_empty() && !list.clear);
        assert!(parse(&["--backup", "a"]).is_err());
        assert!(parse(&["--clear"]).is_err());
        assert!(parse(&["gpt", "--clear", "--backup", "a"]).is_err());
        assert!(parse(&["gpt", "--clear"]).is_ok());
        let Some(Commands::Failover(args)) =
            parse(&["gpt", "--backup", "b", "--backup", "a", "--json"])
                .unwrap()
                .command
        else {
            panic!()
        };
        assert_eq!(args.profile.as_deref(), Some("gpt"));
        assert!(args.json && !args.clear);
        assert_eq!(args.backup, ["b", "a"]);
    }

    #[test]
    fn only_route_identity_and_readiness_are_printed() {
        let snapshot = json!({
            "revision":"rev", "base_url":"https://hidden.invalid/v1",
            "profiles":[
                {"id":"gpt","model":"first","api_key_env":"hidden-slot","extra_body":{"secret":"hidden"},"fallback_profile_ids":["b","a"]},
                {"id":"a","model":"","fallback_profile_ids":[]},
                {"id":"b","model":"other","instructions":"hidden","fallback_profile_ids":[]}
            ],
            "profile_status":{"gpt":{"state":"ready","model":"first"},"b":{"state":"missing_key"},"a":{"state":"ready","model":"from-env"}}
        });
        let summary = report(&snapshot, Some("codex")).unwrap();
        assert_eq!(summary["profiles"].as_array().unwrap().len(), 1);
        assert_eq!(
            summary["profiles"][0]["fallback_profile_ids"],
            json!(["b", "a"])
        );
        assert!(!summary.to_string().contains("hidden"));
        let text = render(&summary);
        assert!(text.contains("1. b · other · 缺少密钥，将跳过"));
        assert!(text.contains("2. a · from-env · 已配置"));
        assert!(report(&snapshot, Some("wrong")).is_err());
        assert_eq!(
            report(&snapshot, None).unwrap()["profiles"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
    }
}
