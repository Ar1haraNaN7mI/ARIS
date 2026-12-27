//! Start only teams explicitly selected from a project memory estimate.
pub(crate) mod resume;

use crate::team_estimate::usd;
use anyhow::{ensure, Context, Result};
use aris_core::{
    synthesis::impact::{
        estimate::Revision,
        queue::{self, Queue, Request},
    },
    Runtime,
};
use serde::Deserialize;
use std::{collections::HashSet, path::PathBuf, sync::Arc};
use tokio::task::spawn_blocking;

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "先保存预估  aris team estimate --memory <MEMORY_ID> --json > plan.json\n选择团队    aris team queue --plan plan.json --team <TEAM_ID> --team <TEAM_ID>\n查看进度    aris team queue-status\n停止派发    aris team queue-stop <QUEUE_ID>"
)]
pub(crate) struct Args {
    /// 同一项目的 aris team estimate --memory <MEMORY_ID> --json 输出文件
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// 更新指定团队，可多次传入，按预估文件中的顺序入队
    #[arg(
        long,
        value_name = "TEAM_ID",
        required_unless_present = "all",
        conflicts_with = "all"
    )]
    team: Vec<String>,
    /// 选择预估文件中列出的全部团队
    #[arg(long)]
    all: bool,
    /// 同时运行的团队数，范围为 1 到 4
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(1..=4))]
    concurrency: u8,
    /// 启动时按 KEI 公开价重算，未完整计价或预估超出预算时不启动。实际扣费以账单为准
    #[arg(long, value_name = "USD", value_parser = budget)]
    budget_usd: Option<f64>,
    /// 等待队列结束后输出 JSON
    #[arg(long)]
    json: bool,
}

fn budget(value: &str) -> Result<f64, String> {
    value
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.)
        .ok_or_else(|| "预算须为大于 0 的美元金额".into())
}

// Only identifiers go back into the scheduler. Charges, roles, artifacts and
// other fields in an exported estimate are never instructions for dispatch.
#[derive(Deserialize)]
struct Plan {
    workspace: String,
    memory_id: String,
    latest_updated_at: String,
    teams: Vec<PlannedTeam>,
}

#[derive(Deserialize)]
struct PlannedTeam {
    team_id: String,
    revision: String,
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    // Windows PowerShell 5.1 redirects native output as BOM-marked UTF-16LE.
    if let Some(body) = bytes.strip_prefix(b"\xff\xfe") {
        let words = body.chunks_exact(2);
        ensure!(words.remainder().is_empty(), "预估文件不完整");
        let text = String::from_utf16(
            &words
                .map(|v| u16::from_le_bytes([v[0], v[1]]))
                .collect::<Vec<_>>(),
        )?;
        return Ok(serde_json::from_str(&text)?);
    }
    Ok(serde_json::from_slice(
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes),
    )?)
}

impl Args {
    fn request(&self, workspace: &str, bytes: &[u8]) -> Result<Request> {
        let plan: Plan = decode(bytes)
            .context("请使用 aris team estimate --memory <MEMORY_ID> --json 保存的预估文件")?;
        ensure!(
            plan.workspace == workspace,
            "预估文件属于其他项目，请在原项目运行或重新预估"
        );
        ensure!(
            !plan.memory_id.trim().is_empty() && !plan.latest_updated_at.trim().is_empty(),
            "缺少项目记忆或更新时间，请重新预估"
        );
        Ok(Request {
            memory_id: plan.memory_id,
            latest_updated_at: plan.latest_updated_at,
            revisions: select(&self.team, self.all, plan.teams)?,
            concurrency: self.concurrency.into(),
            budget_usd: self.budget_usd,
        })
    }
}

fn select(
    teams: &[String],
    all: bool,
    rows: impl IntoIterator<Item = PlannedTeam>,
) -> Result<Vec<Revision>> {
    let mut selected = HashSet::new();
    for id in teams {
        ensure!(!id.trim().is_empty(), "请填写团队 ID");
        ensure!(selected.insert(id.as_str()), "重复选择了团队 {id}");
    }
    let mut revisions = Vec::new();
    let mut seen = HashSet::new();
    for row in rows {
        ensure!(
            !row.team_id.trim().is_empty()
                && !row.revision.trim().is_empty()
                && seen.insert(row.team_id.clone()),
            "计划中缺少团队版本或团队重复，请重新检查"
        );
        if all || selected.remove(row.team_id.as_str()) {
            revisions.push(Revision {
                team_id: row.team_id,
                revision: row.revision,
            });
        }
    }
    if let Some(id) = selected.iter().next() {
        anyhow::bail!("团队 {id} 不在可选范围内，请核对计划和团队 ID");
    }
    ensure!(!revisions.is_empty(), "计划中没有可更新的团队");
    Ok(revisions)
}

pub(crate) async fn status(runtime: Arc<Runtime>) -> Result<Option<Queue>> {
    spawn_blocking(move || queue::status(&runtime)).await?
}

pub(crate) async fn stop(runtime: Arc<Runtime>, id: String) -> Result<Queue> {
    spawn_blocking(move || queue::stop(&runtime, &id)).await?
}

pub(crate) async fn run(runtime: Arc<Runtime>, args: Args) -> Result<()> {
    let json = args.json;
    let workspace = runtime.workspace_root.clone();
    let request = spawn_blocking(move || {
        let bytes = std::fs::read(&args.plan)
            .with_context(|| format!("无法读取预估文件 {}", args.plan.display()))?;
        args.request(&workspace.to_string_lossy(), &bytes)
    })
    .await??;
    let batch = queue::start(runtime.clone(), request).await?;
    wait(runtime, batch, json).await
}

async fn wait(runtime: Arc<Runtime>, batch: Queue, json: bool) -> Result<()> {
    eprintln!(
        "更新队列 {} · {} 个团队 · 并发 {}\n{}\n按 Ctrl+C 停止后续派发，已开工的团队继续收尾。另开终端可运行 aris team queue-status",
        batch.id,
        batch.items.iter().filter(|i| i.selected).count(),
        batch.concurrency,
        budget_summary(&batch)
    );
    let wait = queue::wait(&runtime, &batch.id);
    tokio::pin!(wait);
    let result = tokio::select! {
        result = &mut wait => result,
        signal = tokio::signal::ctrl_c() => {
            match signal {
                Ok(()) => match stop(runtime.clone(), batch.id.clone()).await {
                    Ok(_) => eprintln!("已请求停止派发，正在等待已开工的团队收尾。"),
                    Err(error) => eprintln!("停止派发失败，继续等待队列结果。{error}"),
                },
                Err(error) => eprintln!("无法监听 Ctrl+C，可运行 aris team queue-stop {}。{error}", batch.id),
            }
            // Keep the very same waiter alive, including when the final team
            // finished between the signal and the stop request.
            wait.await
        }
    };
    runtime.computer.shutdown().await;
    let finished = result?;
    show(Some(&finished), json)?;
    ensure!(
        finished.status == "completed",
        "队列{}，请查看团队结果。",
        label(&finished.status)
    );
    Ok(())
}

fn label(status: &str) -> &str {
    match status {
        "running" => "进行中",
        "stopping" => "停止派发中",
        "stopped" => "已停止派发",
        "completed" => "已完成",
        "partial" => "部分完成",
        "interrupted" => "已中断",
        "pending" => "待派发",
        "waiting_input" => "等你补充",
        "failed" => "失败",
        "cancelled" => "已取消",
        "skipped" => "已跳过",
        other => other,
    }
}

fn price(value: Option<f64>) -> String {
    value.map(usd).unwrap_or_else(|| "未完整计价".into())
}

fn budget_summary(q: &Queue) -> String {
    format!(
        "启动预估上限 {} · 预算 {} · 实际扣费以 KEI 账单为准",
        price(q.high_usd),
        q.budget_usd.map(usd).unwrap_or_else(|| "未设置".into())
    )
}

fn render(queue: Option<&Queue>) -> String {
    let Some(q) = queue else {
        return "当前项目还没有更新队列。".into();
    };
    let selected = q.items.iter().filter(|i| i.selected).count();
    let completed = q
        .items
        .iter()
        .filter(|i| i.selected && i.status == "completed")
        .count();
    let mut lines = vec![
        format!(
            "更新队列 {} · {} · 本次已完成 {completed}/{selected} 个团队 · 并发 {}",
            q.id,
            label(&q.status),
            q.concurrency
        ),
        format!("项目记忆 {} · 队列更新于 {}", q.memory_id, q.updated_at),
        budget_summary(q),
    ];
    if let Some(source) = &q.resumed_from {
        lines.push(format!("续办自 {source} · 本次预估仅含所选团队"));
    }
    for item in &q.items {
        if item.selected {
            lines.push(format!(
                "  {} ({}) · {} · {} 个角色 · {}",
                item.name,
                item.team_id,
                label(&item.status),
                item.roles,
                price(item.high_usd)
            ));
        } else {
            lines.push(format!(
                "  {} ({}) · 沿用上批状态 · {}",
                item.name,
                item.team_id,
                label(&item.status)
            ));
        }
        if !item.message.trim().is_empty() {
            lines.push(format!("    {}", item.message));
        }
        if item.status == "waiting_input" {
            lines.push(format!(
                "    查看待补充内容  aris team get {}",
                item.team_id
            ));
        }
    }
    match q.status.as_str() {
        "running" => lines.push(format!(
            "停止后续派发，保留已开工的团队  aris team queue-stop {}",
            q.id
        )),
        "stopping" => lines.push("已停止后续派发，正在等待已开工的团队收尾。".into()),
        _ if q.items.iter().any(|i| i.status != "completed") => {
            lines.push(format!("查看可续办的团队  aris team queue-resume {}", q.id));
        }
        _ => {}
    }
    lines.join("\n")
}

pub(crate) fn show(queue: Option<&Queue>, json: bool) -> Result<()> {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"queue": queue}))?
        );
    } else {
        println!("{}", render(queue));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Commands, TeamCmd};
    use clap::Parser;
    use serde_json::json;

    fn parse(flags: &[&str]) -> Result<Args> {
        let cli = Cli::try_parse_from(
            ["aris", "team", "queue", "--plan", "plan.json"]
                .into_iter()
                .chain(flags.iter().copied()),
        )?;
        let Some(Commands::Team {
            action: TeamCmd::Queue(args),
        }) = cli.command
        else {
            panic!("expected team queue")
        };
        Ok(args)
    }

    fn plan() -> serde_json::Value {
        json!({
            "workspace":"project", "memory_id":"note", "latest_updated_at":"time",
            "totals":{"high_usd":0}, "with_billing":true,
            "teams":[
                {"team_id":"a","revision":"a1","name":"甲","lanes":[]},
                {"team_id":"b","revision":"b2","name":"乙"},
                {"team_id":"c","revision":"c3","name":"丙"}
            ]
        })
    }

    #[test]
    fn requires_explicit_selection_and_rejects_invalid_limits() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--team", "a", "--all"]).is_err());
        assert!(Cli::try_parse_from(["aris", "team", "queue", "--all"]).is_err());
        for invalid in ["0", "5", "2.5"] {
            assert!(parse(&["--all", "--concurrency", invalid]).is_err());
        }
        for invalid in ["0", "-1", "NaN", "inf", "1e350"] {
            assert!(parse(&["--all", "--budget-usd", invalid]).is_err());
        }
        let all = parse(&["--all"]).unwrap();
        assert_eq!(all.concurrency, 2);
        assert_eq!(all.budget_usd, None);
        assert!(!all.json);
        assert_eq!(
            all.request("project", plan().to_string().as_bytes())
                .unwrap()
                .revisions
                .len(),
            3
        );
        assert!(matches!(
            Cli::try_parse_from(["aris", "team", "queue-status", "--json"])
                .unwrap()
                .command,
            Some(Commands::Team {
                action: TeamCmd::QueueStatus { json: true }
            })
        ));
        assert!(
            matches!(Cli::try_parse_from(["aris","team","queue-stop","batch"]).unwrap().command,
            Some(Commands::Team { action: TeamCmd::QueueStop{id,json:false} }) if id == "batch")
        );
    }

    #[test]
    fn plan_binds_project_note_time_and_only_selected_versions_in_plan_order() {
        let args = parse(&[
            "--team",
            "c",
            "--team",
            "a",
            "--concurrency",
            "4",
            "--budget-usd",
            "0.04",
            "--json",
        ])
        .unwrap();
        assert!(args.json);
        let text = plan().to_string();
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let bom = format!("\u{feff}{text}");
        for bytes in [text.as_bytes(), bom.as_bytes(), &utf16] {
            let request = args.request("project", bytes).unwrap();
            assert_eq!(request.memory_id, "note");
            assert_eq!(request.latest_updated_at, "time");
            assert_eq!(request.budget_usd, Some(0.04));
            assert_eq!(request.concurrency, 4);
            assert_eq!(
                request
                    .revisions
                    .iter()
                    .map(|r| (r.team_id.as_str(), r.revision.as_str()))
                    .collect::<Vec<_>>(),
                [("a", "a1"), ("c", "c3")]
            );
        }
        utf16.pop();
        assert!(args.request("project", &utf16).is_err());
        assert!(args.request("another", text.as_bytes()).is_err());
        for flags in [&["--team", "absent"][..], &["--team", "a", "--team", "a"]] {
            assert!(parse(flags)
                .unwrap()
                .request("project", text.as_bytes())
                .is_err());
        }
        let all = parse(&["--all"]).unwrap();
        for (key, value) in [
            ("memory_id", json!(null)),
            ("latest_updated_at", json!("")),
            ("teams", json!([])),
            ("teams", json!([{"team_id":"a","revision":""}])),
            (
                "teams",
                json!([{"team_id":"a","revision":"a1"},{"team_id":"a","revision":"a2"}]),
            ),
        ] {
            let mut invalid = plan();
            invalid[key] = value;
            assert!(
                all.request("project", invalid.to_string().as_bytes())
                    .is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn text_explains_waiting_teams_and_stopping_without_losing_unknown_prices() {
        let q: Queue = serde_json::from_value(json!({
            "id":"batch", "workspace":"project", "memory_id":"note","latest_updated_at":"time",
            "created_at":"start", "updated_at":"now", "status":"running","concurrency":2,
            "budget_usd":null, "high_usd":null,
            "items":[
                {"team_id":"a","name":"甲","revision":"a1","status":"completed","message":"","roles":1,"high_usd":0,"selected":true},
                {"team_id":"b","name":"乙","revision":"b2","status":"waiting_input","message":"请补充文件","roles":2,"high_usd":null,"selected":true}
            ]
        })).unwrap();
        let text = render(Some(&q));
        for expected in [
            "已完成 1/2",
            "未完整计价",
            "$0.00",
            "等你补充",
            "请补充文件",
            "aris team get b",
            "aris team queue-stop batch",
        ] {
            assert!(text.contains(expected), "{expected}");
        }
        assert!(render(None).contains("还没有"));
    }

    #[tokio::test]
    async fn rpc_reads_empty_project_and_rejects_unbound_requests() {
        let root = tempfile::tempdir().unwrap();
        let mut config = aris_core::AppConfig::builtin_default();
        config.paths.outer_home = root.path().join("outer").display().to_string();
        config.agent.scheduler_enabled = false;
        config.ctm.enabled = false;
        config.learn.enabled = false;
        let llm = aris_llm::DeepSeekClient::new(config.to_llm_config(String::new())).unwrap();
        let rt = Runtime::bootstrap(
            config,
            root.path().to_owned(),
            llm,
            Arc::new(aris_tools::ToolRegistry::new()),
        )
        .unwrap();
        let status = crate::team_service::dispatch(rt.clone(), "teams/refreshQueue", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status, json!({"queue":null}));
        for (method, params) in [
            ("teams/startRefreshQueue", plan()),
            (
                "teams/startRefreshQueue",
                json!({"memory_id":"note","latest_updated_at":"time","concurrency":2,"revisions":[]}),
            ),
            ("teams/stopRefreshQueue", json!({"id":" "})),
            ("teams/previewRefreshResume", json!({"id":" "})),
            ("teams/previewRefreshResume", json!({"id":"missing"})),
            ("teams/resumeRefreshQueue", json!({"id":"missing"})),
        ] {
            assert!(crate::team_service::dispatch(rt.clone(), method, &params)
                .await
                .unwrap()
                .is_err());
        }
    }
}
