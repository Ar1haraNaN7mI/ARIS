//! Start only teams explicitly selected from a memory, review or inbox estimate.
pub(crate) mod history;
pub(crate) mod resume;
pub(crate) mod review_usage;
pub(crate) mod usage;

use anyhow::{ensure, Context, Result};
use aris_core::{
    memory_sync::AcceptedReview,
    synthesis::impact::{
        estimate::{upper_usd, Revision},
        queue::{self, InboxRequest, NoteVersion, Queue, Request},
    },
    Runtime,
};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};
use tokio::task::spawn_blocking;

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "已采纳建议  aris team estimate --accepted --json > plan.json\n待审中心    aris team estimate --inbox --json > plan.json\n单条记忆    aris team estimate --memory <MEMORY_ID> --json > plan.json\n选择团队    aris team queue --plan plan.json --team <TEAM_ID> --team <TEAM_ID>\n查看进度    aris team queue-status\n历史批次    aris team queue-history\n核对用量    aris team queue-usage --id <QUEUE_ID>\n停止派发    aris team queue-stop <QUEUE_ID>"
)]
pub(crate) struct Args {
    /// 同一项目的 aris team estimate --accepted、--inbox 或 --memory 预估 JSON 文件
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

pub(crate) fn budget(value: &str) -> Result<f64, String> {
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
    #[serde(default)]
    inbox: bool,
    #[serde(default)]
    accepted: bool,
    #[serde(default)]
    incomplete: bool,
    memory_id: Option<String>,
    latest_updated_at: Option<String>,
    teams: Vec<PlannedTeam>,
}

#[derive(Deserialize)]
struct PlannedTeam {
    team_id: String,
    revision: String,
    #[serde(default)]
    memories: Vec<NoteVersion>,
    #[serde(default)]
    accepted: Vec<AcceptedReview>,
}

enum Dispatch {
    Memory(Request),
    Inbox(InboxRequest),
    Accepted(InboxRequest, Vec<AcceptedReview>),
}

fn selected_reviews(teams: &[PlannedTeam], revisions: &[Revision]) -> Result<Vec<AcceptedReview>> {
    let selected: HashSet<_> = revisions.iter().map(|r| &r.team_id).collect();
    let mut pins = Vec::new();
    let mut seen = HashSet::new();
    for team in teams {
        ensure!(
            !team.accepted.is_empty(),
            "团队缺少采纳记录，请用 --accepted 重新预估"
        );
        for pin in &team.accepted {
            let p = &pin.pointer;
            ensure!(
                pin.expected_sequence > 0
                    && p.version > 1
                    && !p.check_id.trim().is_empty()
                    && seen.insert((&p.id, &p.check_id))
                    && team
                        .memories
                        .iter()
                        .any(|note| { note.id == p.id && note.updated_at == p.updated_at }),
                "采纳记录重复或与关联记忆不符，请用 --accepted 重新预估"
            );
        }
        if selected.contains(&team.team_id) {
            pins.extend_from_slice(&team.accepted);
        }
    }
    Ok(pins)
}

fn validate_memories(teams: &[PlannedTeam]) -> Result<()> {
    let mut dates = HashMap::new();
    for team in teams {
        ensure!(
            !team.memories.is_empty(),
            "缺少团队 {} 关联的记忆，请重新预估",
            team.team_id
        );
        let mut seen = HashSet::new();
        for note in &team.memories {
            ensure!(
                !note.id.trim().is_empty()
                    && seen.insert(&note.id)
                    && dates
                        .insert(&note.id, &note.updated_at)
                        .is_none_or(|v| v == &note.updated_at),
                "待审中心的记忆编号重复或版本不一致，请重新预估"
            );
        }
    }
    Ok(())
}

pub(crate) fn memory_versions(notes: &[NoteVersion]) -> String {
    notes
        .iter()
        .map(|n| format!("{} @ {}", n.id, n.updated_at.to_rfc3339()))
        .collect::<Vec<_>>()
        .join("、")
}

/// Resolve only within this saved batch. Renames outside the batch should
/// not change its history, and identically named teams retain distinct IDs.
pub(crate) fn source_teams(ids: &[String], teams: &HashMap<&str, (&str, Option<&str>)>) -> String {
    ids.iter()
        .map(|id| {
            let Some((name, status)) = teams.get(id.as_str()) else {
                return id.clone();
            };
            let mut text = if name.trim().is_empty() {
                id.clone()
            } else {
                format!("{name} ({id})")
            };
            if let Some(status) = status {
                text.push_str(&format!(" · {}", label(status)));
            }
            text
        })
        .collect::<Vec<_>>()
        .join("、")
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
    fn request(&self, workspace: &str, bytes: &[u8]) -> Result<Dispatch> {
        let plan: Plan = decode(bytes).context(
            "请用 aris team estimate --accepted、--inbox 或 --memory 加 --json 保存预估文件",
        )?;
        ensure!(
            plan.workspace == workspace,
            "预估文件属于其他项目，请在原项目运行或重新预估"
        );
        ensure!(
            !(plan.inbox && plan.accepted)
                && (plan.accepted || plan.teams.iter().all(|t| t.accepted.is_empty())),
            "采纳记录与预估类型不一致，请用 --accepted 重新预估"
        );
        if plan.inbox || plan.accepted {
            validate_memories(&plan.teams)?;
        }
        let revisions = select(
            &self.team,
            self.all,
            plan.teams.iter().map(|t| Revision {
                team_id: t.team_id.clone(),
                revision: t.revision.clone(),
            }),
        )?;
        let concurrency = self.concurrency.into();
        let budget_usd = self.budget_usd;
        let request = match (
            plan.inbox || plan.accepted,
            plan.memory_id,
            plan.latest_updated_at,
        ) {
            (true, None, None) => {
                let request = InboxRequest {
                    revisions,
                    concurrency,
                    budget_usd,
                };
                if plan.accepted {
                    let pins = selected_reviews(&plan.teams, &request.revisions)?;
                    Dispatch::Accepted(request, pins)
                } else {
                    Dispatch::Inbox(request)
                }
            }
            (false, Some(memory_id), Some(latest_updated_at))
                if !memory_id.trim().is_empty() && !latest_updated_at.trim().is_empty() =>
            {
                Dispatch::Memory(Request {
                    memory_id,
                    latest_updated_at,
                    revisions,
                    concurrency,
                    budget_usd,
                })
            }
            _ => {
                anyhow::bail!("请用 --accepted、--inbox 或 --memory 重新生成完整预估")
            }
        };
        if plan.incomplete {
            eprintln!("预估文件标记了缺失记录，只会派发文件中已选择的团队。");
        }
        Ok(request)
    }
}

pub(crate) fn select(
    teams: &[String],
    all: bool,
    rows: impl IntoIterator<Item = Revision>,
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
            revisions.push(row);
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

pub(crate) fn queue_id(raw: &str) -> Result<String, String> {
    uuid::Uuid::parse_str(raw.trim())
        .map(|id| id.to_string())
        .map_err(|_| "队列 ID 无效，请提供完整的队列 ID".into())
}

pub(crate) async fn show_status(
    runtime: Arc<Runtime>,
    id: Option<String>,
    json: bool,
) -> Result<()> {
    let Some(id) = id else {
        return show(status(runtime).await?.as_ref(), json);
    };
    let id = queue_id(&id).map_err(anyhow::Error::msg)?;
    let batch = spawn_blocking(move || {
        queue::status_for(&runtime, &id)?
            .with_context(|| format!("当前项目没有找到队列 {id}。请核对项目和队列 ID。"))
    })
    .await??;
    if json {
        show(Some(&batch), true)
    } else {
        println!("{}", render_status(Some(&batch), true));
        Ok(())
    }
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
    let batch = match request {
        Dispatch::Memory(request) => queue::start(runtime.clone(), request).await?,
        Dispatch::Inbox(request) => queue::start_inbox(runtime.clone(), request).await?,
        Dispatch::Accepted(request, pins) => {
            queue::start_accepted(runtime.clone(), request, pins).await?
        }
    };
    wait(runtime, batch, json).await
}

async fn wait(runtime: Arc<Runtime>, batch: Queue, json: bool) -> Result<()> {
    eprintln!(
        "{}更新队列 {} · {} 个团队 · 并发 {}\n{}\n按 Ctrl+C 停止后续派发，已开工的团队继续收尾。另开终端可运行 aris team queue-status --id {}",
        if batch.inbox { "待审中心" } else { "" },
        batch.id,
        batch.items.iter().filter(|i| i.selected).count(),
        batch.concurrency,
        budget_summary(&batch),
        batch.id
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

pub(crate) fn label(status: &str) -> &str {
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
    value.map(upper_usd).unwrap_or_else(|| "未完整计价".into())
}

// Keep the user's exact cap, even when it has more than eight decimal places.
fn budget_text(value: Option<f64>) -> String {
    let Some(limit) = value else {
        return "未设置".into();
    };
    let mut text = format!("${limit}");
    match text.split_once('.').map(|(_, decimals)| decimals.len()) {
        None => text.push_str(".00"),
        Some(1) => text.push('0'),
        _ => {}
    }
    text
}

fn budget_summary(q: &Queue) -> String {
    format!(
        "启动预估上限 {} · 预算 {} · 实际扣费以 KEI 账单为准",
        price(q.high_usd),
        budget_text(q.budget_usd)
    )
}

fn render(queue: Option<&Queue>) -> String {
    render_status(queue, false)
}

fn render_status(queue: Option<&Queue>, by_id: bool) -> String {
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
        if q.inbox {
            format!(
                "待审中心 · 按团队更新关联记忆 · 队列更新于 {}",
                q.updated_at
            )
        } else {
            format!("项目记忆 {} · 队列更新于 {}", q.memory_id, q.updated_at)
        },
        budget_summary(q),
    ];
    if let Some(source) = &q.resumed_from {
        lines.push(format!("续办自 {source} · 本次预估仅含所选团队"));
        lines.push(format!("查看原队列  aris team queue-status --id {source}"));
    }
    let teams = q
        .items
        .iter()
        .map(|i| {
            (
                i.team_id.as_str(),
                (i.name.as_str(), Some(i.status.as_str())),
            )
        })
        .collect::<HashMap<_, _>>();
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
        if q.inbox {
            lines.push(format!("    关联记忆  {}", memory_versions(&item.memories)));
        }
        if !item.after_teams.is_empty() {
            let waiting = item.selected
                && item.status == "pending"
                && q.status == "running"
                && item.after_teams.iter().any(|id| {
                    matches!(
                        teams.get(id.as_str()),
                        Some((_, Some("pending" | "running")))
                    )
                });
            let title = if waiting {
                "等待来源团队"
            } else {
                "来源团队"
            };
            lines.push(format!(
                "    {title}  {}",
                source_teams(&item.after_teams, &teams)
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
    if !matches!(q.status.as_str(), "running" | "stopping") {
        lines.push(format!("查看本批用量  aris team queue-usage --id {}", q.id));
    }
    match q.status.as_str() {
        "running" => lines.push(format!(
            "停止后续派发，保留已开工的团队  aris team queue-stop {}",
            q.id
        )),
        "stopping" => lines.push("已停止后续派发，正在等待已开工的团队收尾。".into()),
        _ if by_id && q.items.iter().any(|i| i.status != "completed") => {
            lines.push("仅最近一次队列支持续办，请用 aris team queue-status 查看。".into());
        }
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
        let Dispatch::Memory(request) = all
            .request("project", plan().to_string().as_bytes())
            .unwrap()
        else {
            panic!("legacy estimate must stay scoped to one note");
        };
        assert_eq!(request.revisions.len(), 3);
        assert!(matches!(
            Cli::try_parse_from(["aris", "team", "queue-status", "--json"])
                .unwrap()
                .command,
            Some(Commands::Team {
                action: TeamCmd::QueueStatus {
                    id: None,
                    json: true
                }
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["aris", "team", "queue-status", "--id", "batch", "--json"]).unwrap().command,
            Some(Commands::Team { action: TeamCmd::QueueStatus { id: Some(id), json: true } }) if id == "batch"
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
            let Dispatch::Memory(request) = args.request("project", bytes).unwrap() else {
                panic!("expected a single-note estimate");
            };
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
    fn inbox_dispatch_binds_one_revision_per_selected_team_and_rejects_mixed_scopes() {
        let mut quote = plan();
        quote["inbox"] = json!(true);
        quote["memory_id"] = json!(null);
        quote["latest_updated_at"] = json!(null);
        let a = json!({"id":"price","updated_at":"2026-05-04T01:00:00Z"});
        let b = json!({"id":"brand","updated_at":"2026-05-04T02:00:00Z"});
        quote["teams"][0]["memories"] = json!([a, b]);
        quote["teams"][1]["memories"] = json!([a]);
        quote["teams"][2]["memories"] = json!([b]);
        let args = parse(&[
            "--team",
            "c",
            "--team",
            "a",
            "--budget-usd",
            "1.5",
            "--concurrency",
            "3",
        ])
        .unwrap();
        let request =
            |quote: &serde_json::Value| args.request("project", quote.to_string().as_bytes());
        let Dispatch::Inbox(selected) = request(&quote).unwrap() else {
            panic!("expected an inbox dispatch");
        };
        assert_eq!(selected.concurrency, 3);
        assert_eq!(selected.budget_usd, Some(1.5));
        assert_eq!(
            selected
                .revisions
                .iter()
                .map(|r| (&*r.team_id, &*r.revision))
                .collect::<Vec<_>>(),
            [("a", "a1"), ("c", "c3")]
        );
        assert!(
            matches!(parse(&["--all"]).unwrap().request("project", quote.to_string().as_bytes()).unwrap(),
            Dispatch::Inbox(selected) if selected.revisions.len() == 3)
        );
        for (key, value) in [
            ("workspace", json!("other")),
            ("inbox", json!(false)),
            ("memory_id", json!("price")),
            ("latest_updated_at", json!("time")),
        ] {
            let mut invalid = quote.clone();
            invalid[key] = value;
            assert!(request(&invalid).is_err(), "{key}");
        }
        for notes in [
            json!([]),
            json!([a, a]),
            json!([{"id":"price","updated_at":"2026-05-04T03:00:00Z"}]),
        ] {
            let mut invalid = quote.clone();
            invalid["teams"][0]["memories"] = notes;
            assert!(request(&invalid).is_err());
        }
    }

    #[test]
    fn accepted_dispatch_selects_exact_pins_in_plan_order_and_never_falls_back_to_inbox() {
        let mut quote = plan();
        quote["accepted"] = json!(true);
        quote["inbox"] = json!(false);
        quote["memory_id"] = json!(null);
        quote["latest_updated_at"] = json!(null);
        let at = "2026-05-04T02:00:00.000001Z";
        let pin = |id: &str, check_id: &str| {
            json!({
                "pointer":{"id":id,"version":2,"updated_at":at,
                    "reviewed_at":"2026-05-04T03:00:00Z","check_id":check_id},
                "expected_sequence":3
            })
        };
        for (i, id) in ["price", "brand", "date"].iter().enumerate() {
            quote["teams"][i]["memories"] = json!([{"id":id,"updated_at":at}]);
            quote["teams"][i]["accepted"] = json!([pin(id, "D1")]);
        }
        quote["teams"][0]["accepted"] = json!([pin("price", "D1"), pin("price", "D2")]);
        let request = |flags: &[&str], value: &serde_json::Value| {
            parse(flags)
                .unwrap()
                .request("project", value.to_string().as_bytes())
        };
        let subset = &[
            "--team",
            "c",
            "--team",
            "a",
            "--concurrency",
            "3",
            "--budget-usd",
            "0.4",
        ];
        let Dispatch::Accepted(selected, pins) = request(subset, &quote).unwrap() else {
            panic!("expected a decision-bound dispatch");
        };
        assert_eq!(selected.concurrency, 3);
        assert_eq!(selected.budget_usd, Some(0.4));
        assert_eq!(
            selected
                .revisions
                .iter()
                .map(|t| &*t.team_id)
                .collect::<Vec<_>>(),
            ["a", "c"]
        );
        assert_eq!(
            json!(pins),
            json!([pin("price", "D1"), pin("price", "D2"), pin("date", "D1")])
        );
        assert!(matches!(request(&["--all"], &quote).unwrap(),
            Dispatch::Accepted(all, pins) if all.revisions.len() == 3 && pins.len() == 4));
        for (key, value) in [
            ("workspace", json!("other")),
            ("inbox", json!(true)),
            ("accepted", json!(false)),
            ("memory_id", json!("price")),
            ("latest_updated_at", json!(at)),
        ] {
            let mut invalid = quote.clone();
            invalid[key] = value;
            assert!(request(subset, &invalid).is_err(), "{key}");
        }
        let mut downgraded = quote.clone();
        downgraded.as_object_mut().unwrap().remove("accepted");
        downgraded["inbox"] = json!(true);
        assert!(request(subset, &downgraded).is_err());
        let mut missing = quote.clone();
        missing["teams"][0]
            .as_object_mut()
            .unwrap()
            .remove("accepted");
        assert!(request(subset, &missing).is_err());
        let mut zero = pin("price", "D2");
        zero["expected_sequence"] = json!(0);
        let mut changed = pin("price", "D1");
        changed["pointer"]["updated_at"] = json!("2026-05-04T02:00:00.000002Z");
        let mut comment = pin("price", "D1");
        comment["note"] = json!("private");
        for pins in [
            json!([]),
            json!([pin("price", "D1"), pin("price", "D1")]),
            json!([pin("brand", "D2")]),
            json!([zero]),
            json!([changed]),
            json!([comment]),
        ] {
            let mut invalid = quote.clone();
            invalid["teams"][0]["accepted"] = pins;
            assert!(request(subset, &invalid).is_err());
        }
    }

    #[test]
    fn status_names_the_exact_publisher_and_stops_saying_waiting_after_completion() {
        let mut q: Queue = serde_json::from_value(json!({
            "id":"batch", "workspace":"project", "memory_id":"note","latest_updated_at":"time",
            "created_at":"start", "updated_at":"now", "status":"running","concurrency":2,
            "items":[
                {"team_id":"a","name":"月报","revision":"a1","status":"pending","message":"","roles":1,"after_teams":["b"]},
                {"team_id":"b","name":"费率核算","revision":"b2","status":"running","message":"","roles":2}
            ]
        })).unwrap();
        assert!(render(Some(&q)).contains("等待来源团队  费率核算 (b) · 进行中"));
        q.items[1].status = "completed".into();
        let text = render(Some(&q));
        assert!(text.contains("来源团队  费率核算 (b) · 已完成"));
        assert!(!text.contains("等待来源团队"));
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

    #[test]
    fn queue_history_inspects_only_the_current_project_without_billing() {
        for json in [false, true] {
            let mut args = vec!["aris", "team", "queue-history"];
            if json {
                args.push("--json");
            }
            let Some(Commands::Team { action }) = Cli::try_parse_from(args).unwrap().command else {
                panic!("expected queue-history")
            };
            assert!(action.inspection_only());
            assert!(matches!(action, TeamCmd::QueueHistory { json: value } if value == json));
        }
        for invalid in ["--with-billing", "--all", "--id"] {
            assert!(Cli::try_parse_from(["aris", "team", "queue-history", invalid]).is_err());
        }
    }

    #[tokio::test]
    async fn queue_history_rpc_orders_terminal_batches_and_preserves_readable_receipts() {
        const METHOD: &str = "teams/refreshQueueHistory";
        let root = tempfile::tempdir().unwrap();
        let mut config = aris_core::AppConfig::builtin_default();
        config.paths.outer_home = root.path().join("outer").display().to_string();
        let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
        let ledger = rt.workspace_outer.join("refresh-queue");
        let empty = crate::app_server::dispatch_http(rt.clone(), METHOD, json!({})).await;
        assert_eq!(empty["result"]["batches"], json!([]));
        assert_eq!(empty["result"]["incomplete"], false);
        for invalid in [
            json!(null),
            json!([]),
            json!({"workspace":"another"}),
            json!({"with_billing":true}),
        ] {
            assert!(crate::team_service::dispatch(rt.clone(), METHOD, &invalid)
                .await
                .unwrap()
                .is_err());
        }

        std::fs::create_dir_all(&ledger).unwrap();
        let previous = uuid::Uuid::new_v4().to_string();
        let latest = uuid::Uuid::new_v4().to_string();
        let archive = |id: &str| ledger.join(format!("receipt-{id}.json"));
        let batch = |id: &str, start: &str| {
            json!({
                "id":id, "workspace":rt.workspace_root, "memory_id":"note",
                "latest_updated_at":"2026-01-04T00:00:00Z","created_at":start,
                "updated_at":"2026-01-04T07:00:00Z","status":"completed","concurrency":2,
                "high_usd":0.03, "budget_usd":0.5,
                "items":[
                    {"team_id":uuid::Uuid::new_v4().to_string(),"name":"财务月报","revision":"a".repeat(64),
                        "roles":2,"high_usd":0.03,"selected":true,"message":"私有详情","status":"completed"},
                    {"team_id":uuid::Uuid::new_v4().to_string(),"name":"上批保留","revision":"b".repeat(64),
                        "roles":3,"high_usd":0.5,"selected":false,"message":"","status":"completed"}
                ]
            })
        };
        let mut prior = batch(&previous, "2026-01-04T11:00:00+08:00");
        prior["status"] = json!("partial");
        std::fs::write(archive(&previous), prior.to_string()).unwrap();
        let mut current = batch(&latest, "2026-01-04T04:00:00Z");
        current["resumed_from"] = json!(previous);
        let path = ledger.join("current.json");
        std::fs::write(&path, current.to_string()).unwrap();
        let report = crate::app_server::dispatch_http(rt.clone(), METHOD, json!({})).await;
        let result = &report["result"];
        assert_eq!(result["workspace"], json!(rt.workspace_root), "{report}");
        assert_eq!(result["incomplete"], false);
        let rows = result["batches"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], latest);
        assert_eq!(rows[0]["resumed_from"], previous);
        assert_eq!(rows[1]["id"], previous);
        assert_eq!(rows[1]["status"], "partial");
        for row in rows {
            assert_eq!(row["teams"], json!(["财务月报"]));
            assert_eq!(row["roles"], 2);
            assert_eq!(row["high_usd"], 0.03);
            assert!(!row.to_string().contains("私有详情"));
        }

        // Archiving saves a receipt just before replacing current.json.
        std::fs::write(&path, prior.to_string()).unwrap();
        let overlap = history::list(rt.clone()).await.unwrap();
        assert_eq!(overlap["batches"].as_array().unwrap().len(), 1);
        assert_eq!(overlap["incomplete"], false);

        let other = uuid::Uuid::new_v4().to_string();
        let mut foreign = batch(&other, "2026-01-04T05:00:00Z");
        foreign["workspace"] = json!("other");
        std::fs::write(archive(&other), foreign.to_string()).unwrap();
        std::fs::write(archive(&uuid::Uuid::new_v4().to_string()), b"broken").unwrap();
        current["status"] = json!("running");
        std::fs::write(&path, current.to_string()).unwrap();
        let partial = crate::app_server::dispatch_http(rt, METHOD, json!({})).await;
        let result = &partial["result"];
        assert_eq!(result["incomplete"], true);
        assert_eq!(result["batches"].as_array().unwrap().len(), 1);
        assert_eq!(result["batches"][0]["id"], previous);
        assert_eq!(std::fs::read_to_string(path).unwrap(), current.to_string());
    }

    #[tokio::test]
    async fn queue_status_by_id_finds_terminal_receipt_without_falling_back_to_latest() {
        let root = tempfile::tempdir().unwrap();
        let mut config = aris_core::AppConfig::builtin_default();
        config.paths.outer_home = root.path().join("outer").display().to_string();
        let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
        let ledger = rt.workspace_outer.join("refresh-queue");
        std::fs::create_dir_all(&ledger).unwrap();
        let previous = uuid::Uuid::new_v4().to_string();
        let current = uuid::Uuid::new_v4().to_string();
        let mut receipt = json!({
            "id":previous, "workspace":rt.workspace_root, "memory_id":"note","latest_updated_at":"time",
            "created_at":"then", "updated_at":"now", "status":"partial","concurrency":2,
            "budget_usd":null, "high_usd":null,
            "items":[
                {"team_id":"a","name":"甲","revision":"a1","status":"failed","message":"","roles":1,"high_usd":0,"selected":true}
            ]
        });
        let old: Queue = serde_json::from_value(receipt.clone()).unwrap();
        assert!(!render_status(Some(&old), true).contains("queue-resume"));
        assert!(render(Some(&old)).contains("queue-resume"));
        std::fs::write(
            ledger.join(format!("receipt-{previous}.json")),
            receipt.to_string(),
        )
        .unwrap();
        receipt["id"] = json!(current);
        let latest = ledger.join("current.json");
        std::fs::write(&latest, receipt.to_string()).unwrap();
        show_status(rt.clone(), Some(previous), true).await.unwrap();
        let miss = show_status(rt.clone(), Some(uuid::Uuid::new_v4().to_string()), true)
            .await
            .unwrap_err();
        assert!(miss.to_string().contains("没有找到队列"));
        let malformed = show_status(rt, Some("invalid".into()), false)
            .await
            .unwrap_err();
        assert!(malformed.to_string().contains("ID 无效"));
        assert_eq!(
            std::fs::read_to_string(latest).unwrap(),
            receipt.to_string()
        );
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
