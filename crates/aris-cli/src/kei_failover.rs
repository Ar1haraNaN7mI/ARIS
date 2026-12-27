//! Profile-scoped, ordered KEI backups. Discovery here is local and never
//! probes a model or publishes credentials in the CLI output.
use anyhow::{ensure, Context, Result};
use aris_core::kei::{load_kei_config, save_kei_config, KeiConfig};
use serde_json::{json, Value};
use std::path::Path;

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "列出档案  aris failover\n查看顺序与线路状态  aris failover gpt\n设置顺序  aris failover gpt --backup gemini --backup kimi\n清空备用  aris failover gpt --clear\n解除冷却  aris failover gpt --reset\n使用档案 ID。仅按主档案的顺序切换，跳过缺少模型或密钥的备用档案。"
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
    /// 解除此档案对应线路的冷却。共用该线路的档案同时生效，保留原备用顺序
    #[arg(long, requires = "profile", conflicts_with_all = ["backup","clear"])]
    reset: bool,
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

// A settings command must not discover MCP tools, recover old workers or
// start the scheduler. Use exactly the saved configuration and route store.
fn local_report(home: &Path, fallback: &KeiConfig, args: &Args) -> Result<Value> {
    let edit = args.clear || !args.backup.is_empty();
    let mut snapshot = {
        let _guard = edit
            .then(|| crate::team_service::lock_kei_home(home))
            .transpose()?;
        let mut config = load_kei_config(home, fallback)?;
        if edit
            && replace(
                &mut config,
                args.profile.as_deref().context("请选择主模型档案")?,
                args.backup.clone(),
            )?
        {
            save_kei_config(home, &config)?;
        }
        crate::team_service::local_snapshot(home, &config)?
    };
    if args.reset {
        let id = canonical(args.profile.as_deref().context("请选择要解除冷却的档案")?);
        let revision = snapshot["revision"]
            .as_str()
            .context("无法核对 KEI 配置版本")?;
        let mut updated = crate::team_service::kei_health(
            home,
            fallback,
            Some((id.to_owned(), revision.to_owned())),
        )?;
        snapshot["health"] = updated["health"].take();
    }
    report(&snapshot, args.profile.as_deref())
}

pub(crate) fn run(home: &Path, fallback: &KeiConfig, args: Args) -> Result<()> {
    let report = local_report(home, fallback, &args)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        if args.reset {
            println!("已重置这条线路的冷却记录。下次调用会按原配置选择线路。");
        }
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
        let id = p["id"].as_str().unwrap_or_default();
        let status = &snapshot["profile_status"][id];
        let model = status["model"]
            .as_str()
            .or_else(|| p["model"].as_str())
            .unwrap_or_default();
        let mut row = json!({"id":id, "model":model.trim(), "state":status["state"]});
        if let Some(health) = snapshot["health"][id].as_object() {
            let mut public = json!({});
            for key in [
                "state",
                "reason",
                "http_status",
                "failures",
                "retry_after_secs",
                "last_failure_at_ms",
            ] {
                if let Some(value) = health.get(key) {
                    public[key] = value.clone();
                }
            }
            row["health"] = public;
        }
        row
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

/// A receipt freezes the interval seen at dispatch. Never present it as a
/// countdown for someone reading the historical receipt later.
pub(crate) fn health_summary(health: &Value, historical: bool) -> String {
    let seconds = health["retry_after_secs"].as_u64().unwrap_or(0);
    let phase = match health["state"].as_str() {
        Some("cooldown") if historical => format!("当时冷却剩余 {seconds} 秒"),
        Some("cooldown") => format!("冷却中，{seconds} 秒后可重试"),
        Some("probe_ready") => "冷却结束，等待下次请求验证恢复情况".into(),
        Some("probing") if historical => "当时已有请求在验证恢复情况".into(),
        Some("probing") => "其他请求正在验证恢复情况".into(),
        _ => "线路状态未知".into(),
    };
    let reason = match health["reason"].as_str() {
        Some("rate_limit") => "触发限流",
        Some("timeout") => "请求超时",
        Some("connection") => "连接失败",
        Some("server_error") => "服务端异常",
        _ => "原因未知",
    };
    let mut text = format!("{phase} · {reason}");
    if let Some(http) = health["http_status"].as_u64() {
        text.push_str(&format!(" HTTP {http}"));
    }
    if let Some(n) = health["failures"].as_u64() {
        text.push_str(&format!(" · 失败 {n} 次"));
    }
    if let Some(at) = health["last_failure_at_ms"]
        .as_i64()
        .and_then(chrono::DateTime::from_timestamp_millis)
    {
        text.push_str(&format!(
            " · 上次失败 {}",
            at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
        ));
    }
    text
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
        let mut line = if model.is_empty() {
            format!("{id} · {label}{skipped}")
        } else {
            format!("{id} · {model} · {label}{skipped}")
        };
        if let Some(health) = entry.get("health") {
            line.push_str(&format!(" · {}", health_summary(health, false)));
        }
        line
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
        assert!(parse(&["--reset"]).is_err());
        assert!(parse(&["gpt", "--reset", "--clear"]).is_err());
        assert!(parse(&["gpt", "--reset", "--backup", "a"]).is_err());
        assert!(matches!(
            parse(&["gpt", "--reset", "--json"]).unwrap().command,
            Some(Commands::Failover(Args {
                reset: true,
                json: true,
                ..
            }))
        ));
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
    fn local_failover_reads_resets_and_edits_without_a_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let config: KeiConfig = serde_json::from_value(json!({
            "base_url":"https://offline.invalid/v1",
            "api_key_env":"ARIS_KEY_ROUTE_TEST",
            "profiles":[
                {"id":"gpt","family":"gpt","model":"first","instructions":"private"},
                {"id":"other","family":"gpt","model":"second"}
            ]
        }))
        .unwrap();
        aris_core::credentials::save_named_api_key(home, &config.api_key_env, "fixture-only-key")
            .unwrap();
        let mut args = Args {
            profile: Some("codex".into()),
            backup: vec![],
            clear: false,
            reset: false,
            json: true,
        };
        let read = local_report(home, &config, &args).unwrap();
        assert!(!home.join("kei.json").exists());
        assert!(!read.to_string().contains("fixture-only-key"));
        args.backup.push("other".into());
        let edited = local_report(home, &config, &args).unwrap();
        assert_eq!(
            edited["profiles"][0]["fallback_profile_ids"],
            json!(["other"])
        );
        let bytes = std::fs::read(home.join("kei.json")).unwrap();
        args.backup.clear();
        args.reset = true;
        assert_eq!(local_report(home, &config, &args).unwrap(), edited);
        assert_eq!(std::fs::read(home.join("kei.json")).unwrap(), bytes);
        args.reset = false;
        args.clear = true;
        local_report(home, &config, &args).unwrap();
        let stored = load_kei_config(home, &config).unwrap();
        assert!(stored.profiles[0].fallback_profile_ids.is_empty());
        assert_eq!(stored.profiles[0].instructions, "private");
        assert!(!home.join("events").exists());
    }

    #[test]
    fn health_labels_distinguish_current_state_and_saved_attempts() {
        let mut snapshot = json!({
            "revision":"rev",
            "profiles":[
                {"id":"gpt","model":"first","fallback_profile_ids":["alt"]},
                {"id":"alt","model":"next","fallback_profile_ids":[]}
            ],
            "profile_status":{"gpt":{"state":"ready"},"alt":{"state":"ready"}},
            "health":{
                "gpt":{"state":"cooldown","reason":"rate_limit","http_status":429,"retry_after_secs":24,"failures":2,"last_failure_at_ms":1700000000000i64,"private":"hidden"},
                "alt":{"state":"probing","reason":"connection","failures":1,"retry_after_secs":0,"last_failure_at_ms":1700000000000i64}
            }
        });
        let summary = report(&snapshot, Some("codex")).unwrap();
        assert_eq!(summary["profiles"][0]["health"]["retry_after_secs"], 24);
        assert_eq!(
            summary["profiles"][0]["backups"][0]["health"]["state"],
            "probing"
        );
        assert!(!summary.to_string().contains("hidden"));
        let output = render(&summary);
        for text in [
            "冷却中，24 秒后",
            "触发限流 HTTP 429",
            "失败 2 次",
            "2023-11-14T22:13:20Z",
            "其他请求正在验证恢复情况",
            "连接失败",
        ] {
            assert!(output.contains(text), "{text}");
        }
        snapshot["health"]["gpt"]["state"] = json!("probe_ready");
        assert!(render(&report(&snapshot, None).unwrap()).contains("冷却结束"));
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
