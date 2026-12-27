//! Local directory of finished batches. Opening history never launches a
//! controller, reads model sessions or resolves gateway credentials.
use super::{label, price, Queue};
use anyhow::{ensure, Context, Result};
use aris_core::Runtime;
use chrono::{DateTime, FixedOffset};
use serde::Serialize;
use std::{collections::HashSet, fs, io::ErrorKind, path::Path, sync::Arc};

#[derive(Serialize)]
struct Batch {
    id: String,
    created_at: DateTime<FixedOffset>,
    status: String,
    resumed_from: Option<String>,
    teams: Vec<String>,
    roles: usize,
    high_usd: Option<f64>,
}

#[derive(Serialize)]
struct History {
    workspace: String,
    incomplete: bool,
    batches: Vec<Batch>,
}

fn batch(path: &Path, expected: Option<&str>, workspace: &str) -> Result<Option<Batch>> {
    // The ledger publishes each document via atomic replacement. A read-only
    // snapshot has no need to create a lock or recover another process's job.
    ensure!(fs::symlink_metadata(path)?.is_file(), "回执路径不可用");
    let receipt: Queue = serde_json::from_slice(&fs::read(path)?)?;
    if receipt.workspace != workspace {
        return Ok(None);
    }
    ensure!(
        uuid::Uuid::parse_str(&receipt.id).is_ok() && expected.is_none_or(|id| receipt.id == id),
        "批次编号不一致"
    );
    match receipt.status.as_str() {
        "running" | "stopping" if expected.is_none() => return Ok(None),
        "completed" | "stopped" | "partial" | "interrupted" => {}
        _ => anyhow::bail!("批次状态异常"),
    }
    let mut ids = HashSet::new();
    let mut teams = Vec::new();
    let mut roles = 0usize;
    for team in receipt.items.into_iter().filter(|team| team.selected) {
        ensure!(
            !team.team_id.is_empty() && ids.insert(team.team_id.clone()),
            "批次团队不一致"
        );
        roles = roles.checked_add(team.roles).context("角色数量异常")?;
        teams.push(if team.name.trim().is_empty() {
            team.team_id
        } else {
            team.name
        });
    }
    ensure!(!teams.is_empty(), "批次缺少团队");
    Ok(Some(Batch {
        id: receipt.id,
        created_at: DateTime::parse_from_rfc3339(&receipt.created_at)?,
        status: receipt.status,
        resumed_from: receipt.resumed_from,
        teams,
        roles,
        high_usd: receipt.high_usd,
    }))
}

fn scan(rt: &Runtime) -> Result<History> {
    let mut history = History {
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
        incomplete: false,
        batches: vec![],
    };
    let root = rt.workspace_outer.join("refresh-queue");
    match fs::symlink_metadata(&root) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(history),
        Err(e) => return Err(e.into()),
        Ok(meta) => ensure!(meta.is_dir(), "批次记录目录不可用"),
    }
    let mut seen = HashSet::new();
    for entry in fs::read_dir(root)? {
        let Ok(entry) = entry else {
            history.incomplete = true;
            continue;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let expected = match name {
            "current.json" => None,
            _ => match name
                .strip_prefix("receipt-")
                .and_then(|s| s.strip_suffix(".json"))
            {
                Some(id) => Some(id),
                None => continue,
            },
        };
        // The current batch may also be archived while this scan is running.
        match batch(&entry.path(), expected, &history.workspace) {
            Ok(Some(row)) if seen.insert(row.id.clone()) => history.batches.push(row),
            Err(_) => history.incomplete = true,
            _ => (),
        }
    }
    history.batches.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(history)
}

async fn load(rt: Arc<Runtime>) -> Result<History> {
    tokio::task::spawn_blocking(move || scan(&rt)).await?
}

pub(crate) async fn list(rt: Arc<Runtime>) -> Result<serde_json::Value> {
    Ok(serde_json::to_value(load(rt).await?)?)
}

pub(crate) async fn show(rt: Arc<Runtime>, json: bool) -> Result<()> {
    let history = load(rt).await?;
    if json {
        println!("{}", serde_json::to_string_pretty(&history)?);
        return Ok(());
    }
    if history.incomplete {
        eprintln!("部分回执无法读取，以下只列出能核对的批次。");
    }
    if history.batches.is_empty() {
        println!("当前项目暂无可查看的已结束批次。");
        return Ok(());
    }
    for row in history.batches {
        println!(
            "{} · {}{} · {} 个角色 · 预估上界 {}",
            row.created_at
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S"),
            if row.resumed_from.is_some() {
                "续办 · "
            } else {
                ""
            },
            label(&row.status),
            row.roles,
            price(row.high_usd)
        );
        println!(
            "  {}\n  aris team queue-usage --id {}",
            row.teams.join("、"),
            row.id
        );
    }
    Ok(())
}
