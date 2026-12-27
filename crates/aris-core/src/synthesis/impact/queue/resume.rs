//! Re-quote only confirmed, unfinished roles from the most recent queue.
//! Reading a preview does not recover a controller, start a task, or request a key.
use super::super::Impact;
use super::{
    checkpoint, complete_high, current_note, estimate, launch, Item, Ledger, NoteVersion, Queue,
    Runtime,
};
use crate::harness::{admin_workers, Team};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
use tokio::task::spawn_blocking;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumePlan {
    #[serde(default)]
    pub inbox: bool,
    pub id: String,
    pub workspace: String,
    pub memory_id: String,
    pub latest_updated_at: String,
    pub concurrency: usize,
    pub budget_usd: Option<f64>,
    pub items: Vec<ResumeItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeItem {
    // Missing means this team was not re-quoted (or a legacy preview).
    // An empty array clears the old dependencies when all sources finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_teams: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memories: Vec<NoteVersion>,
    #[serde(default)]
    pub models: Vec<ResumeModel>,
    pub team_id: String,
    pub name: String,
    pub revision: Option<String>,
    pub mode: String,
    pub remaining: Vec<String>,
    pub retained: Vec<String>,
    pub message: String,
    pub high_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResumeModel {
    pub name: String,
    pub model: Option<String>,
    pub previous_model: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResumeRequest {
    pub id: String,
    pub revisions: Vec<estimate::Revision>,
    pub concurrency: usize,
    pub budget_usd: Option<f64>,
}

const CHANGED: &str = "最近队列或项目记忆已变化，请重新核对";
fn source(rt: &Runtime, id: &str) -> Result<Queue> {
    let previous = super::status(rt)?
        .filter(|q| q.id == id && !q.live())
        .context(CHANGED)?;
    ensure!(current_note(rt, &previous)?, CHANGED);
    let mut seen = HashSet::new();
    ensure!(
        previous.items.iter().all(|item| seen.insert(&item.team_id)
            && !matches!(item.status.as_str(), "running" | "pending")),
        CHANGED
    );
    Ok(previous)
}

pub(in crate::synthesis::impact) fn inspect(
    rt: &Runtime,
    previous: &Queue,
    item: &Item,
) -> Result<(Team, Impact, bool)> {
    ensure!(
        matches!(
            item.status.as_str(),
            "skipped" | "interrupted" | "failed" | "cancelled"
        ),
        CHANGED
    );
    let _lease = rt.teams.run_lock(&item.team_id)?;
    let team = rt.teams.read(&item.team_id)?;
    let ticket = previous.ticket(item);
    let (plan, retry) = checkpoint::preview(rt, &team, ticket)?;
    Ok((team, plan, retry))
}

// A request for input ends this queue's ownership of the worker. Only a
// checkpoint from this dispatch can attribute a subsequent terminal write
// to it. An ordinary chat continuation starts a separate run.
fn input_status(rt: &Runtime, item: &Item) -> (&'static str, &'static str) {
    let Ok(team) = rt.teams.read(&item.team_id) else {
        return ("blocked", "无法读取原团队记录，请核对会话状态");
    };
    if !checkpoint::matches_origin(&team, item.origin.as_deref().unwrap_or(&item.revision)) {
        return ("blocked", "原团队已另行处理，请到原会话核对最新进度");
    }
    if team.status == "waiting_input" || team.agents.iter().any(|a| a.status == "waiting_input") {
        return ("waiting_input", "请到原团队补充信息");
    }
    match team.status.as_str() {
        "completed" => ("completed", "原团队已经完成"),
        "running" | "planning" => ("blocked", "原团队正在继续处理，请稍后检查"),
        "idle" => ("blocked", "原团队已收到消息，请在原会话继续执行"),
        _ => ("blocked", "原团队已停止等待，请到原会话核对进度"),
    }
}

fn summarize(rt: &Runtime, q: &Queue, item: &Item) -> ResumeItem {
    let mut row = ResumeItem {
        after_teams: None,
        memories: item.memories.clone(),
        models: vec![],
        team_id: item.team_id.clone(),
        name: item.name.clone(),
        mode: "blocked".into(),
        revision: None,
        remaining: vec![],
        retained: vec![],
        message: String::new(),
        high_usd: None,
    };
    if item.status == "completed" {
        row.mode = "completed".into();
        row.message = "已完成，保留上次交付".into();
        return row;
    }
    if item.status == "waiting_input" {
        let (mode, message) = input_status(rt, item);
        row.mode = mode.into();
        row.message = message.into();
        return row;
    }
    match inspect(rt, q, item) {
        Ok((team, plan, retry)) => {
            let ids: HashSet<_> = plan.waves.iter().flatten().collect();
            for a in admin_workers(&team) {
                if ids.contains(&a.id) {
                    row.remaining.push(a.name.clone())
                } else if a.status == "completed" {
                    row.retained.push(a.name.clone())
                }
            }
            row.name = team.name;
            row.mode = if retry { "retry" } else { "pending" }.into();
            row.revision = Some(plan.revision);
        }
        Err(e) => {
            // Project progress may lag a terminal team commit by one write.
            // Never replay a finished team or bypass a pending input request.
            let state = rt.teams.read(&item.team_id).ok();
            if state.as_ref().is_some_and(|team| {
                team.status == "waiting_input"
                    || team.agents.iter().any(|a| a.status == "waiting_input")
            }) || e.to_string().contains("补充信息")
            {
                row.mode = "waiting_input".into();
                row.message = "请到原团队补充信息".into();
            } else if state.as_ref().is_some_and(|team| {
                team.status == "completed"
                    && checkpoint::matches_origin(
                        team,
                        item.origin.as_deref().unwrap_or(&item.revision),
                    )
            }) {
                row.mode = "completed".into();
                row.message = "原团队已经完成".into();
            } else if e.to_string().contains("already running") {
                row.message = "原团队仍在运行，请稍后检查".into();
            } else if let Some(reason) = state
                .as_ref()
                .and_then(|team| crate::harness::budget::before_run(team).err())
            {
                row.message = reason.to_string();
            } else {
                row.message = "无法核对原任务、文件或交付版本，请回到团队检查".into();
            }
        }
    }
    row
}

fn target(previous: &Queue, revisions: Vec<estimate::Revision>) -> estimate::Target {
    estimate::Target::Resume {
        previous: Box::new(previous.clone()),
        revisions,
    }
}

pub async fn preview_resume(rt: Arc<Runtime>, id: String) -> Result<ResumePlan> {
    let reader = rt.clone();
    let (previous, mut items) = spawn_blocking(move || {
        let q = source(&reader, &id)?;
        let items = q
            .items
            .iter()
            .map(|item| summarize(&reader, &q, item))
            .collect::<Vec<_>>();
        Ok::<_, anyhow::Error>((q, items))
    })
    .await??;
    let revisions: Vec<_> = items
        .iter()
        .filter_map(|i| {
            Some(estimate::Revision {
                team_id: i.team_id.clone(),
                revision: i.revision.clone()?,
            })
        })
        .collect();
    if !revisions.is_empty() {
        let report = estimate::run(rt.clone(), target(&previous, revisions), false).await?;
        let mut quotes: HashMap<_, _> = report
            .teams
            .into_iter()
            .map(|team| (team.team_id.clone(), team))
            .collect();
        for item in items.iter_mut().filter(|item| item.revision.is_some()) {
            let quote = quotes.remove(&item.team_id).context(CHANGED)?;
            item.after_teams = Some(quote.after_teams);
            item.high_usd = complete_high(&quote.totals);
            item.models = quote
                .lanes
                .into_iter()
                .map(|l| ResumeModel {
                    name: l.name,
                    model: l.model,
                    previous_model: l.previous_model,
                })
                .collect();
        }
    }
    let expected = previous.id.clone();
    spawn_blocking(move || source(&rt, &expected)).await??;
    Ok(ResumePlan {
        inbox: previous.inbox,
        id: previous.id,
        workspace: previous.workspace,
        memory_id: previous.memory_id,
        latest_updated_at: previous.latest_updated_at,
        concurrency: previous.concurrency,
        budget_usd: previous.budget_usd,
        items,
    })
}

pub async fn resume(rt: Arc<Runtime>, request: ResumeRequest) -> Result<Queue> {
    let ledger = Ledger::new(&rt);
    let owner = ledger.clone();
    let reader = rt.clone();
    let id = request.id;
    let (lease, previous) = spawn_blocking(move || {
        let lease = owner.acquire()?;
        let previous = source(&reader, &id)?;
        Ok::<_, anyhow::Error>((lease, previous))
    })
    .await??;
    super::validate_request(&request.revisions, request.concurrency, request.budget_usd)?;
    let report = estimate::run(rt.clone(), target(&previous, request.revisions), false).await?;
    let mut next = Queue::from_report(report, request.concurrency, request.budget_usd)?;
    next.resumed_from = Some(previous.id);
    // Keep the original input proofs through skipped generations. Each
    // receipt only attributes outputs to turns started in that generation.
    next.reviews = super::reviews::continued(previous.reviews);
    // Keep the original team order and preserve unselected states for another
    // explicit continuation. Each retry is bound to the first approved scope.
    let mut selected: HashMap<_, _> = next
        .items
        .drain(..)
        .map(|i| (i.team_id.clone(), i))
        .collect();
    for mut old in previous.items {
        if let Some(mut updated) = selected.remove(&old.team_id) {
            updated.origin = Some(old.origin.unwrap_or(old.revision));
            next.items.push(updated);
        } else {
            old.selected = false;
            next.items.push(old);
        }
    }
    ensure!(selected.is_empty(), CHANGED);
    launch(rt, ledger, lease, next).await
}
