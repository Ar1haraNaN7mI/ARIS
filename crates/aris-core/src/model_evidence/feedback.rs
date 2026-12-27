//! Explicit human judgements on one immutable worker delivery. Independent
//! of automatic task feedback, runtime checks, and reviewer inferences.
//! Planning advice contains model/category counts and anonymous role graphs.
use super::{
    delivery::{resolve, Resolved},
    enabled, median, Collaboration, CoworkGroup, CoworkOrigin, DeliveryEffort, Partner,
    PartnerEfficiency, Workflow, WorkflowRun,
};
use crate::{
    synthesis::impact::estimate::ReceiptPrices,
    workflow_reviewer::{last_clear, learning_lease},
    Runtime,
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::ErrorKind,
    path::PathBuf,
};
use uuid::Uuid;

mod effort;
mod modes;
mod workflows;
pub use workflows::{matching_workflows, workflow_hints, workflows};
#[cfg(test)]
mod tests;
use effort::Samples;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Quality {
    pub adopted: usize,
    pub revise: usize,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Rating {
    Adopted,
    Revise,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub token: String,
    pub rated_at: DateTime<Utc>,
    pub rating: Rating,
    pub team_id: String,
    pub team_name: String,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub run_id: String,
    pub turn_id: String,
    pub model: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Partner>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cowork: Option<CoworkOrigin>,
    /// Frozen at the original vote, never inferred from a later roster.
    #[serde(
        default,
        deserialize_with = "optional_evidence",
        skip_serializing_if = "Option::is_none"
    )]
    pub workflow: Option<Workflow>,
    #[serde(
        default,
        deserialize_with = "optional_evidence",
        skip_serializing_if = "Option::is_none"
    )]
    workflow_run: Option<WorkflowRun>,
    // Persist only the counters. Expose a compact summary, repriced when
    // the user opens this history. Never persist previously quoted prices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<DeliveryEffort>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub efficiency: Option<PartnerEfficiency>,
    revision: String,
}

// A malformed optional measurement must not prevent viewing or revoking
// the associated vote, or disable unrelated project learning.
pub(crate) fn optional_evidence<
    'de,
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}

#[derive(Serialize, Deserialize)]
struct Index {
    project: String,
    cleared_at: Option<DateTime<Utc>>,
    records: Vec<Record>,
}

#[derive(Debug, Serialize)]
pub struct View {
    pub workspace: String,
    pub id: String,
    pub agent_id: String,
    pub session_id: String,
    pub run_id: String,
    pub enabled: bool,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<&'static str>,
    pub turn_id: Option<String>,
    pub model: Option<String>,
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<Partner>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cowork: Option<CoworkOrigin>,
    pub revision: Option<String>,
    pub token: Option<String>,
    pub rating: Option<Rating>,
}

pub struct Change<'a> {
    pub revision: &'a str,
    pub expected: Option<&'a str>,
    pub rating: Option<Rating>,
}

fn path(rt: &Runtime) -> PathBuf {
    rt.project_memory
        .home()
        .join("learn/delivery-feedback.json")
}

fn project(rt: &Runtime) -> Result<String> {
    Ok(rt
        .project_memory
        .home()
        .file_name()
        .and_then(|key| key.to_str())
        .context("找不到当前项目的记忆目录")?
        .to_owned())
}

fn read(rt: &Runtime) -> Result<Index> {
    let project = project(rt)?;
    let cleared_at = last_clear(rt)?;
    let empty = || Index {
        project: project.clone(),
        cleared_at,
        records: vec![],
    };
    let file = match fs::File::open(path(rt)) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(empty()),
        Err(e) => return Err(e).context("读取交付评价失败"),
    };
    let index: Index = serde_json::from_reader(std::io::BufReader::new(file))
        .context("无法读取交付评价，请检查项目学习记录")?;
    ensure!(index.project == project, "交付评价来自其他项目");
    // A crash after publishing the clear barrier must not revive older votes.
    if index.cleared_at != cleared_at {
        return Ok(empty());
    }
    let mut tokens = HashSet::new();
    let mut runs = HashSet::new();
    let mut invitations = HashSet::new();
    let mut results = HashSet::new();
    for r in &index.records {
        ensure!(
            !r.token.is_empty()
                && tokens.insert(&r.token)
                && !r.run_id.is_empty()
                && !r.session_id.is_empty()
                && !r.turn_id.is_empty(),
            "交付评价存在重复或缺失的轮次"
        );
        if let Some(c) = &r.cowork {
            ensure!(
                r.inputs.is_empty()
                    && !c.tunnel_id.is_empty()
                    && !c.invite_id.is_empty()
                    && !c.message_id.is_empty()
                    && !c.requester_id.is_empty()
                    && !c.requester_model.is_empty()
                    && c.requester_id != r.agent_id
                    && invitations.insert((&r.team_id, &c.tunnel_id, &c.invite_id))
                    && results.insert((&r.team_id, &c.tunnel_id, &c.message_id)),
                "协助评价存在重复或缺失的邀请、回执或模型"
            );
        } else {
            ensure!(
                runs.insert((&r.session_id, &r.run_id)),
                "交付评价存在重复或缺失的轮次"
            );
        }
    }
    Ok(index)
}

fn persist(rt: &Runtime, index: &Index) -> Result<()> {
    crate::settings::atomic_write(&path(rt), &serde_json::to_vec(index)?)
        .context("保存交付评价失败")
}

// Caller owns the same cross-process learning lease as all rating changes.
pub(crate) fn clear_locked(rt: &Runtime) -> Result<()> {
    match fs::remove_file(path(rt)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e).context("清除交付评价失败"),
        _ => Ok(()),
    }
}

/// The local user may inspect or revoke earlier ratings while learning is off.
pub fn history(rt: &Runtime) -> Result<Vec<Record>> {
    let mut index = read(rt)?;
    let rates = prices(rt, &index);
    for record in &mut index.records {
        workflows::validate(record);
        // Raw per-model counters stay inside the local rating file.
        record.workflow_run = None;
        if let Some(effort) = record
            .effort
            .take()
            .filter(|_| !record.inputs.is_empty() || record.cowork.is_some())
        {
            let mut samples = Samples::default();
            samples.observe(&record.model, effort, rates.as_ref());
            record.efficiency = samples.finish();
        }
    }
    index.records.reverse();
    Ok(index.records)
}

fn prices(rt: &Runtime, index: &Index) -> Option<ReceiptPrices> {
    if index.records.iter().any(|r| {
        r.effort.as_ref().is_some_and(|e| !e.kei.is_empty())
            || r.workflow_run
                .as_ref()
                .is_some_and(|run| run.lanes.iter().any(|(_, e)| !e.kei.is_empty()))
    }) {
        return ReceiptPrices::cached(&rt.outer_home);
    }
    None
}

pub fn forget(rt: &Runtime, token: &str) -> Result<()> {
    let _lease = learning_lease(rt)?;
    let mut index = read(rt)?;
    let i = index
        .records
        .iter()
        .position(|r| r.token == token)
        .context("评价已变更或已撤销，请刷新记录")?;
    index.records.remove(i);
    persist(rt, &index)
}

#[derive(Default)]
pub struct Summary {
    pub individual: BTreeMap<(String, String), Quality>,
    pub collaborations: BTreeMap<String, Vec<Collaboration>>,
    pub cowork: BTreeMap<String, Vec<CoworkGroup>>,
}

#[derive(Default)]
struct Assistance {
    votes: Quality,
    starts: Vec<u64>,
    results: Vec<u64>,
    dedicated: Samples,
}

impl Quality {
    fn count(&mut self, rating: Rating) {
        match rating {
            Rating::Adopted => self.adopted += 1,
            Rating::Revise => self.revise += 1,
        }
    }
}

/// All projections must see the same set of votes, including when a
/// desktop and CLI update the project at the same time.
pub fn summary(rt: &Runtime) -> Summary {
    if !enabled(rt) {
        return Summary::default();
    }
    let Ok(index) = read(rt) else {
        return Summary::default();
    };
    let mut counts = Summary::default();
    let rates = prices(rt, &index);
    let mut grouped = BTreeMap::<_, (Quality, Samples)>::new();
    let mut helpers = BTreeMap::<_, Assistance>::new();
    for r in index.records {
        if let Some(origin) = r.cowork {
            let item = helpers
                .entry((r.model.clone(), origin.requester_model, r.category))
                .or_default();
            item.votes.count(r.rating);
            item.results.extend(origin.result_ms);
            item.starts.extend(
                origin
                    .start_ms
                    .filter(|&ms| origin.result_ms.is_none_or(|total| ms <= total)),
            );
            if let Some(effort) = r.effort {
                item.dedicated.observe(&r.model, effort, rates.as_ref());
            }
            // Never let an assistance vote change ordinary model or
            // publication recommendations, even when it used the same run.
            continue;
        }
        // Only a full, canonical set is attributable. Older records
        // never acquire partners from today's editable team roster.
        if !r.inputs.is_empty()
            && r.inputs.is_sorted()
            && r.inputs
                .iter()
                .all(|input| !input.model.is_empty() && !input.category.is_empty())
        {
            let (votes, samples) = grouped
                .entry((r.model.clone(), r.category.clone(), r.inputs))
                .or_default();
            votes.count(r.rating);
            if let Some(effort) = r.effort {
                samples.observe(&r.model, effort, rates.as_ref());
            }
        }
        counts
            .individual
            .entry((r.model, r.category))
            .or_default()
            .count(r.rating);
    }
    for ((model, requester_model, category), mut group) in helpers {
        counts.cowork.entry(model).or_default().push(CoworkGroup {
            requester_model,
            category,
            adopted: group.votes.adopted,
            revise: group.votes.revise,
            started: group.starts.len(),
            timed: group.results.len(),
            median_start_ms: median(&mut group.starts),
            median_result_ms: median(&mut group.results),
            efficiency: group.dedicated.finish(),
        });
    }
    for ((model, category, inputs), (q, samples)) in grouped {
        counts
            .collaborations
            .entry(model)
            .or_default()
            .push(Collaboration {
                category,
                inputs,
                adopted: q.adopted,
                revise: q.revise,
                efficiency: samples.finish(),
            });
    }
    if enabled(rt) && last_clear(rt).is_ok_and(|now| now == index.cleared_at) {
        counts
    } else {
        Summary::default()
    }
}

pub fn quality(rt: &Runtime) -> BTreeMap<(String, String), Quality> {
    summary(rt).individual
}

/// Pinned reads are used by the browser. A CLI preview can look up the
/// current binding by role. The revision still pins a subsequent CLI write.
pub fn access(
    rt: &Runtime,
    id: &str,
    agent_id: &str,
    binding: Option<(&str, &str)>,
    change: Option<Change<'_>>,
) -> Result<View> {
    access_at(rt, id, agent_id, binding, None, change)
}

#[derive(Clone, Copy)]
pub struct CoworkTarget<'a> {
    pub tunnel_id: &'a str,
    pub message_id: &'a str,
    pub turn_id: Option<&'a str>,
}

/// A co-work result identifies its own worker turn, independently of the
/// latest role binding. Re-check the same historical target under the lease.
pub fn access_at(
    rt: &Runtime,
    id: &str,
    agent_id: &str,
    binding: Option<(&str, &str)>,
    target: Option<CoworkTarget<'_>>,
    change: Option<Change<'_>>,
) -> Result<View> {
    let team = rt.teams.inspection(rt, id)?;
    let mut matches = crate::harness::admin_workers(&team).filter(|a| a.id == agent_id);
    let agent = matches.next().context("当前团队找不到这个角色")?;
    ensure!(matches.next().is_none(), "角色标识重复，请核对团队");
    let session = agent.session_id.as_str();
    let run = if let Some(target) = target {
        ensure!(
            !target.message_id.trim().is_empty() && !target.tunnel_id.trim().is_empty(),
            "请指定协作通道和成果消息"
        );
        let mut results = team
            .tunnels
            .iter()
            .filter(|t| t.id == target.tunnel_id)
            .flat_map(|t| &t.messages)
            .filter(|m| m.id == target.message_id);
        let message = results.next().context("找不到这份协作成果")?;
        ensure!(
            results.next().is_none()
                && message.kind == "cowork_result"
                && message.from == agent_id
                && message.session_id == session
                && !message.run_id.is_empty()
                && !message.turn_id.is_empty()
                && target.turn_id.is_none_or(|turn| turn == message.turn_id),
            "协作成果与所选角色或轮次不一致"
        );
        message.run_id.as_str()
    } else {
        agent.run_id.as_deref().unwrap_or_default()
    };
    ensure!(
        team.id == id && binding.is_none_or(|b| b == (session, run)),
        "这份交付已变化，请重新打开当前版本"
    );
    let mut view = View {
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
        id: id.into(),
        agent_id: agent_id.into(),
        session_id: session.into(),
        run_id: run.into(),
        enabled: enabled(rt),
        available: false,
        reason: None,
        turn_id: None,
        model: None,
        category: None,
        inputs: Vec::new(),
        cowork: None,
        revision: None,
        token: None,
        rating: None,
    };
    let inspect = |team: &crate::harness::Team| match target {
        Some(t) => super::cowork::resolve(rt, team, agent_id, t.tunnel_id, t.message_id),
        None => resolve(rt, team, agent_id),
    };
    let resolved = inspect(&team)?;
    let Some(source) = resolved else {
        ensure!(
            change.is_none(),
            "交付已变化或无法核实，原评价可在派工参考中撤销"
        );
        view.reason = Some(if target.is_some() {
            "团队完成后，需能核对邀请、接单、交付和双方模型回执才能评价协助。"
        } else {
            "需要可核对的当前交付和单一成功请求模型。请检查文件、任务状态和模型回执。"
        });
        return Ok(view);
    };
    ensure!(
        source.session_id == session && source.run_id == run,
        "交付轮次已变化，请刷新"
    );
    // No team, memory or session locks are held when waiting for this lease.
    let _lease = change.as_ref().map(|_| learning_lease(rt)).transpose()?;
    let mut index = read(rt)?;
    if change.is_some() {
        let current = rt.teams.inspection(rt, id)?;
        ensure!(
            inspect(&current)?.is_some_and(|row| row == source),
            "交付已变化，请重新打开最新版本"
        );
    }
    apply(
        rt,
        &mut index,
        &mut view,
        &team.name,
        &agent.name,
        source,
        change,
    )?;
    Ok(view)
}

fn apply(
    rt: &Runtime,
    index: &mut Index,
    view: &mut View,
    team_name: &str,
    agent_name: &str,
    source: Resolved,
    change: Option<Change<'_>>,
) -> Result<()> {
    // Invalidate previews when learning is cleared, even if there was no vote.
    let revision = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(
            &index.project,
            index.cleared_at,
            &view.id,
            &view.agent_id,
            &source.session_id,
            &source.run_id,
            &source.turn_id,
            &source.model,
            &source.category,
            &source.revision,
        ))?)
    );
    // Keep the original delivery fingerprint in the durable record.
    // The short-lived edit token pins the inputs and downstream counters.
    // Updating a price snapshot alone must not invalidate a user's preview.
    let preview = if let Some(origin) = &source.cowork {
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(
                "cowork",
                &revision,
                origin,
                &source.effort
            ))?)
        )
    } else if source.inputs.is_empty() {
        revision.clone()
    } else {
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(
                &revision,
                &source.inputs,
                &source.effort
            ))?)
        )
    };
    let preview = if let Some(graph) = &source.workflow {
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&("workflow", preview, graph))?)
        )
    } else {
        preview
    };
    let preview = if let Some(run) = &source.workflow_run {
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&("dispatch", preview, run))?)
        )
    } else {
        preview
    };
    let existing = index
        .records
        .iter()
        .position(|r| match (&r.cowork, &source.cowork) {
            (None, None) => r.session_id == source.session_id && r.run_id == source.run_id,
            (Some(saved), Some(current)) => {
                r.team_id == view.id
                    && saved.tunnel_id == current.tunnel_id
                    && (saved.message_id == current.message_id
                        || saved.invite_id == current.invite_id)
            }
            _ => false,
        });
    let mut record = existing.map(|i| &index.records[i]);
    ensure!(
        record.is_none_or(|r| r.revision == revision && r.cowork == source.cowork),
        "已有评价对应另一份交付，请在派工参考中核对"
    );
    view.enabled = enabled(rt);
    if let Some(request) = change {
        ensure!(
            request.revision == preview,
            "交付或学习记录已变化，请重新打开评价"
        );
        ensure!(
            request.expected == record.map(|r| r.token.as_str()),
            "评价已变更，请重新打开确认"
        );
        ensure!(
            request.rating.is_none() || view.enabled,
            "请先开启项目记忆读取和自动生成"
        );
        if request.rating != record.map(|r| r.rating) {
            // Editing a prior judgement preserves the evidence the user
            // originally rated, including legacy records without a graph.
            let workflow = record
                .map(|r| r.workflow.clone())
                .unwrap_or(source.workflow);
            let workflow_run = record
                .map(|r| r.workflow_run.clone())
                .unwrap_or(source.workflow_run);
            // Preserve the direct inputs that justified the frozen graph.
            // Editing a vote must not bind yesterday's dispatch to a newly
            // recovered upstream model or backfill a legacy measurement.
            let original = record.filter(|r| r.workflow.is_some());
            let inputs = original.map_or_else(|| source.inputs.clone(), |r| r.inputs.clone());
            let effort = original.map(|r| r.effort.clone()).unwrap_or(source.effort);
            if let Some(i) = existing {
                index.records.remove(i);
            }
            record = None;
            if let Some(rating) = request.rating {
                index.records.push(Record {
                    token: Uuid::new_v4().to_string(),
                    rated_at: Utc::now(),
                    rating,
                    team_id: view.id.clone(),
                    team_name: team_name.into(),
                    agent_id: view.agent_id.clone(),
                    agent_name: agent_name.into(),
                    session_id: source.session_id.clone(),
                    run_id: source.run_id.clone(),
                    turn_id: source.turn_id.clone(),
                    model: source.model.clone(),
                    category: source.category.clone(),
                    inputs,
                    cowork: source.cowork.clone(),
                    workflow,
                    workflow_run,
                    effort,
                    efficiency: None,
                    revision: revision.clone(),
                });
                record = index.records.last();
            }
            persist(rt, index)?;
        }
    }
    view.available = true;
    view.turn_id = Some(source.turn_id);
    view.model = Some(source.model);
    view.category = Some(source.category);
    view.inputs = record.map(|r| r.inputs.clone()).unwrap_or(source.inputs);
    view.cowork = source.cowork;
    view.revision = Some(preview);
    view.token = record.map(|r| r.token.clone());
    view.rating = record.map(|r| r.rating);
    Ok(())
}
