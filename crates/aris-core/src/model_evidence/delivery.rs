//! Resolve the publication being rated. Never infer an author's model from
//! the current profile or from a later reply in the same conversation.
use super::{DeliveryEffort, Partner, ReceiptCounts};
use crate::{
    harness::{admin_workers, Team, TeamAgent},
    model_usage::ModelReceipt,
    synthesis::{self, DeliverySource},
    Runtime, Session, SessionEvent,
};
use anyhow::Result;
use aris_llm::AttemptStatus;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

mod dispatch;
#[cfg(test)]
pub(super) mod tests;
mod workflow;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Resolved {
    pub(super) session_id: String,
    pub(super) run_id: String,
    pub(super) turn_id: String,
    pub(super) model: String,
    pub(super) category: String,
    pub(super) inputs: Vec<Partner>,
    pub(super) workflow: Option<super::Workflow>,
    pub(super) workflow_run: Option<super::WorkflowRun>,
    pub(super) cowork: Option<super::CoworkOrigin>,
    pub(super) effort: Option<DeliveryEffort>,
    pub(super) revision: String,
}

pub(super) fn resolve(rt: &Runtime, team: &Team, agent_id: &str) -> Result<Option<Resolved>> {
    if team.archived || team.status != "completed" {
        return Ok(None);
    }
    let Some(agent) = worker(team, agent_id) else {
        return Ok(None);
    };
    // Recheck the immutable publication, latest task/run, dependencies,
    // current files, tunnel decisions and project memory versions.
    let Some((source, at, evidence)) = synthesis::rating_result(rt, team, agent)? else {
        return Ok(None);
    };
    let Some(run) = source.run_id.as_ref() else {
        return Ok(None);
    };
    let Some(origin) = author(rt, agent, &source)? else {
        return Ok(None);
    };
    // An ambiguous peer must not invalidate the author's own rating. Keep
    // the original revision digest independent of this optional attribution.
    let direct =
        direct_inputs(rt, team, agent, &origin.brief, &evidence.direct).unwrap_or_default();
    let (workflow, workflow_run) = evidence
        .upstream
        .as_deref()
        .and_then(|sources| workflow::capture(rt, team, agent, &origin, &direct, sources))
        .map_or((None, None), |(graph, run)| (Some(graph), run));
    let mut inputs: Vec<_> = direct.into_values().map(|a| a.partner).collect();
    inputs.sort();
    let Partner { model, category } = origin.partner;
    let mut digest = Sha256::new();
    digest.update(rt.workspace_root.as_os_str().as_encoded_bytes());
    serde_json::to_writer(&mut digest, &(&team.id, &source, at, &model, &category))?;
    Ok(Some(Resolved {
        run_id: run.clone(),
        session_id: source.session_id,
        turn_id: source.turn_id,
        model,
        category,
        effort: origin.effort.filter(|_| !inputs.is_empty()),
        inputs,
        workflow,
        workflow_run,
        cowork: None,
        revision: format!("{:x}", digest.finalize()),
    }))
}

pub(super) fn worker<'a>(team: &'a Team, agent_id: &str) -> Option<&'a TeamAgent> {
    let agent = admin_workers(team).find(|a| a.id == agent_id)?;
    if agent_id.is_empty()
        || agent.session_id.is_empty()
        || agent.session_id.contains(['/', '\\', ':'])
        || agent.session_id.contains("..")
        || team
            .agents
            .iter()
            .filter(|a| a.id == agent_id || a.session_id == agent.session_id)
            .count()
            != 1
    {
        return None;
    }
    Some(agent)
}

struct Author {
    partner: Partner,
    brief: String,
    effort: Option<DeliveryEffort>,
    trace: dispatch::Trace,
}

fn author(rt: &Runtime, agent: &TeamAgent, source: &DeliverySource) -> Result<Option<Author>> {
    let Some(task) = source.task_id.as_deref().and_then(|id| rt.tasks.task(id)) else {
        return Ok(None);
    };
    if source.session_id != agent.session_id
        || source.task_id != agent.task_id
        || source.run_id != agent.run_id
        || task
            .owner
            .as_ref()
            .and_then(|o| o.parent_session_id.as_ref())
            == Some(&source.session_id)
        || agent.files.len() != source.artifacts.len()
        || source.artifacts.iter().any(|file| file.reused)
    {
        // A rating covers the entire publication. It cannot assign credit
        // for an untouched document created by a different turn.
        return Ok(None);
    }
    let Some(category) = super::brief_category(&task.goal.outcome, &agent.id) else {
        return Ok(None);
    };
    let inspect = |chat: &Session| {
        if chat.id != source.session_id || chat.archived || !rt.session_in_project(chat) {
            return None;
        }
        worker_model(chat, source)
    };
    let model = if let Some(chat) = rt.sessions.get(&source.session_id) {
        inspect(&chat.read())
    } else {
        rt.sessions
            .durable_snapshot(&source.session_id)?
            .as_ref()
            .and_then(inspect)
    };
    let Some((model, effort, trace)) = model else {
        return Ok(None);
    };
    Ok(Some(Author {
        partner: Partner {
            model,
            category: category.into(),
        },
        brief: task.goal.outcome,
        effort,
        trace,
    }))
}

fn direct_inputs(
    rt: &Runtime,
    team: &Team,
    agent: &TeamAgent,
    brief: &str,
    direct: &[DeliverySource],
) -> Option<HashMap<String, Author>> {
    if direct.is_empty() || direct.len() != agent.depends_on.len() {
        return None;
    }
    let packet: Value = serde_json::from_str(brief.lines().last()?).ok()?;
    // Earlier assignments did not freeze this distinction. A later graph
    // edit could elevate an indirect ancestor into a direct input.
    if packet["depends_on"] != serde_json::to_value(&agent.depends_on).ok()? {
        return None;
    }
    let manual = agent.delivery.is_none();
    let mut rows = HashMap::new();
    for row in packet["source_deliveries"].as_array()? {
        if rows.insert(row["agent_id"].as_str()?, row).is_some() {
            return None;
        }
    }
    if manual && rows.len() != direct.len() {
        return None;
    }
    let mut partners = HashMap::with_capacity(direct.len());
    for source in direct {
        let peer = worker(team, &source.agent_id)?;
        let row = rows.remove(source.agent_id.as_str())?;
        if manual {
            // Manual assignments carry only the published reply.
            if source.text.trim().is_empty() || row["text"] != source.text {
                return None;
            }
        } else if !matches_delivery(row, source)? {
            return None;
        }
        partners.insert(peer.id.clone(), author(rt, peer, source).ok()??);
    }
    Some(partners)
}

fn matches_delivery(row: &Value, source: &DeliverySource) -> Option<bool> {
    let expected = serde_json::to_value(source).ok()?;
    matches_value(row, &expected)
}

fn matches_value(row: &Value, expected: &Value) -> Option<bool> {
    if row["encoding"] != "jsonl-utf8-parts" {
        return Some(row == expected);
    }
    // prepare() indexes the serialized JSON value, not the struct field
    // order. Verify the frozen digest without following a path in the brief.
    let bytes = serde_json::to_vec(&expected).ok()?;
    Some(
        row["size_bytes"] == bytes.len()
            && row["sha256"] == format!("{:x}", Sha256::digest(&bytes)),
    )
}

pub(crate) fn requested_model(receipt: &ModelReceipt) -> Option<&str> {
    let model = receipt.usage.requested_model.as_deref()?;
    (!model.is_empty()
        && !model.contains("://")
        && !model.chars().any(|c| c.is_control() || c.is_whitespace())
        && !crate::project_memory::sensitive(model))
    .then_some(model)
}

fn worker_model(
    chat: &Session,
    source: &DeliverySource,
) -> Option<(String, Option<DeliveryEffort>, dispatch::Trace)> {
    let mut active = false;
    let mut ended = false;
    let mut answer = None;
    let mut writes = HashSet::new();
    let mut attempts = HashMap::<&str, u32>::new();
    let mut authored = None;
    let mut trace = dispatch::Trace::default();
    let mut receipts = Vec::new();
    for event in &chat.events {
        trace.observe(event, &source.turn_id, active, ended);
        match event {
            SessionEvent::TurnStart { id, .. } => {
                if active || (ended && id == &source.turn_id) {
                    return None;
                }
                active = id == &source.turn_id;
            }
            SessionEvent::TurnEnd { id, .. } => {
                if active != (id == &source.turn_id) {
                    return None;
                }
                ended |= active;
                active = false;
            }
            SessionEvent::ModelReceipt {
                turn_id,
                receipt,
                at,
                ..
            } if turn_id == &source.turn_id && receipt.stage == "worker" => {
                let transport = &receipt.transport;
                if !active || transport.call_id.is_empty() {
                    return None;
                }
                let count = attempts.entry(&transport.call_id).or_default();
                *count = count.checked_add(1)?;
                if transport.attempt != *count {
                    return None;
                }
                receipts.push((*at, receipt.as_ref()));
                if transport.status == AttemptStatus::Success {
                    let model = requested_model(receipt)?;
                    if authored.is_some_and(|name| name != model) {
                        return None;
                    }
                    authored = Some(model);
                }
            }
            SessionEvent::AssistantMessage { id, text, .. }
                if active && !text.trim().is_empty() =>
            {
                answer = Some((id, text));
            }
            SessionEvent::ToolCall { .. } if active => answer = None,
            SessionEvent::ToolResult { id, ok: true, .. } if active => {
                writes.insert(id);
            }
            _ => {}
        }
    }
    let expected = (!source.text.is_empty()).then_some((&source.event_id, &source.text));
    if !ended
        || answer != expected
        || source
            .artifacts
            .iter()
            .any(|a| !writes.contains(&a.event_id))
    {
        return None;
    }
    let model = authored?;
    let effort = trace
        .start
        .zip(trace.end)
        .and_then(|(begin, finish)| measure_turn(begin, finish, &receipts, model));
    Some((model.to_owned(), effort, trace))
}

/// Count physical attempts for the exact publishing turn. The elapsed time
/// includes tools and retries. A failed primary may still leave a perfectly
/// attributable publication, but its work cannot be assigned to a fallback.
pub(super) fn measure_turn(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    receipts: &[(DateTime<Utc>, &ModelReceipt)],
    model: &str,
) -> Option<DeliveryEffort> {
    let elapsed_ms = u64::try_from((end - start).num_milliseconds()).ok()?;
    if receipts.is_empty() || elapsed_ms == 0 || end > Utc::now() {
        return None;
    }
    let mut previous = start;
    let mut tokens = Some(0_u64);
    let mut kei = Some(Vec::new());
    for &(at, receipt) in receipts {
        let t = &receipt.transport;
        let u = &receipt.usage;
        if u.requested_model.as_deref() != Some(model)
            || at < previous
            || at > end
            || t.elapsed_ms > u64::try_from((at - start).num_milliseconds()).ok()?
        {
            return None;
        }
        previous = at;
        let valid = t.metered
            && u.input_tokens.is_none_or(|input| {
                u.cache_read_tokens
                    .unwrap_or_default()
                    .checked_add(u.cache_write_tokens.unwrap_or_default())
                    .is_some_and(|cached| cached <= input)
            });
        tokens = tokens.filter(|_| valid).and_then(|n| {
            n.checked_add(u.input_tokens?)?
                .checked_add(u.output_tokens?)
        });
        if !valid || !t.kei_gateway || t.status != AttemptStatus::Success {
            kei = None;
        } else if let Some(rows) = &mut kei {
            rows.push(ReceiptCounts::from(u));
        }
    }
    Some(DeliveryEffort {
        elapsed_ms,
        requests: u64::try_from(receipts.len()).ok()?,
        tokens,
        kei: kei.unwrap_or_default(),
    })
}
