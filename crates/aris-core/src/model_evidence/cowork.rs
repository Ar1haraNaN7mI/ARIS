//! Attribute a peer result to the worker requests that actually exchanged
//! it. A role can publish its main assignment much later in a different run.
use super::{
    delivery::{self, Resolved},
    CoworkOrigin, DeliveryEffort,
};
use crate::{
    harness::Team,
    tunnel::{AgentTunnel, TunnelMessage},
    Runtime, Session, SessionEvent,
};
use anyhow::Result;
use aris_llm::AttemptStatus;
use aris_protocol::RunState;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[cfg(test)]
mod tests;

fn unique<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

fn exchange<'a>(
    team: &'a Team,
    agent_id: &str,
    tunnel_id: &str,
    message_id: &str,
) -> Option<(&'a AgentTunnel, [&'a TunnelMessage; 3])> {
    if team.archived || team.status != "completed" || tunnel_id.is_empty() {
        return None;
    }
    let tunnel = unique(team.tunnels.iter().filter(|t| t.id == tunnel_id))?;
    let find = |id: &str| unique(tunnel.messages.iter().filter(|m| m.id == id));
    let result = find(message_id)?;
    let invite = find(result.reply_to.as_deref()?)?;
    let mut replies = tunnel.messages.iter().filter(|m| {
        m.reply_to.as_ref() == Some(&invite.id)
            && matches!(
                m.kind.as_str(),
                "cowork_accept" | "cowork_decline" | "cowork_result"
            )
    });
    let accept = replies.next()?;
    let sequence = [invite, accept, result];
    if invite.kind != "cowork_invite"
        || !invite.expects_reply
        || invite.from == agent_id
        || invite.to != agent_id
        || !tunnel.participants.contains(&invite.from)
        || !tunnel.participants.contains(&invite.to)
        || accept.kind != "cowork_accept"
        || result.kind != "cowork_result"
        || replies.next()?.id != result.id
        || replies.next().is_some()
        || invite.seq >= accept.seq
        || accept.seq >= result.seq
        || [accept, result]
            .iter()
            .any(|m| m.from != agent_id || m.to != invite.from)
        || sequence.iter().any(|m| {
            m.id.is_empty()
                || m.seq == 0
                || tunnel
                    .messages
                    .get(m.seq - 1)
                    .is_none_or(|row| row.id != m.id)
                || find(&m.id).is_none()
        })
    {
        return None;
    }
    Some((tunnel, sequence))
}

fn matches_call(tunnel: &AgentTunnel, msg: &TunnelMessage, args: &Value, row: &Value) -> bool {
    if row["kind"] != msg.kind
        || row.get("to").is_some_and(|to| to != &msg.to)
        || !crate::tunnel::matches_body(args, msg)
    {
        return false;
    }
    let channel = args["tunnel_id"]
        .as_str()
        .filter(|id| !id.trim().is_empty());
    let reply = args["reply_to"].as_str().filter(|id| !id.trim().is_empty());
    match (msg.kind.as_str(), args["action"].as_str()) {
        ("cowork_invite", Some("invite")) => {
            if msg.resume_on_reply != args["resume_on_reply"].as_bool().unwrap_or_default()
                || msg.idle_only != (args["idle_only"] == true)
            {
                return false;
            }
            if msg.idle_only {
                return channel.is_none()
                    && msg.reply_to.is_none()
                    && args["topic"] == tunnel.topic
                    && row["to"] == msg.to
                    && msg.idle_requested.as_ref().is_some_and(|requested| {
                        args["to"] == *requested
                            && (requested == &msg.to
                                || args["alternatives"]
                                    .as_array()
                                    .is_some_and(|ids| ids.iter().any(|id| id == &msg.to)))
                    });
            }
            if let Some(id) = channel {
                return id == tunnel.id && reply == msg.reply_to.as_deref();
            }
            // With a shortlist, the tool receipt identifies the selected
            // recipient. Older direct invitations did not return a "to".
            msg.reply_to.is_none()
                && args["topic"] == tunnel.topic
                && (args["to"] == msg.to
                    || (row["to"] == msg.to
                        && msg
                            .cowork_choice
                            .as_ref()
                            .is_some_and(|c| args["to"] == c.requested)
                        && args["alternatives"]
                            .as_array()
                            .is_some_and(|a| a.iter().any(|v| v == &msg.to))))
        }
        ("cowork_accept", Some("accept_work")) | ("cowork_result", Some("complete_work")) => {
            channel == Some(&tunnel.id) && reply == msg.reply_to.as_deref()
        }
        _ => false,
    }
}

struct Proof {
    model: String,
    events: [String; 5],
    at: Option<DateTime<Utc>>,
    effort: Option<DeliveryEffort>,
}

/// Model request IDs and provider tool call IDs are separate namespaces.
/// Freeze the preceding request at ToolCall, then join the successful result
/// by provider ID within that step. Never borrow the turn's final model.
fn inspect(
    chat: &Session,
    tunnel: &AgentTunnel,
    msg: &TunnelMessage,
    run: &aris_protocol::RunRecord,
    mut dedicated: bool,
) -> Option<Proof> {
    use SessionEvent::*;
    let (lo, start) = unique(chat.events.iter().enumerate().filter_map(|(i, e)| match e {
        TurnStart { id, at, .. } if id == &msg.turn_id => Some((i, *at)),
        _ => None,
    }))?;
    let (hi, end) = unique(chat.events.iter().enumerate().filter_map(|(i, e)| match e {
        TurnEnd { id, at } if id == &msg.turn_id => Some((i, *at)),
        _ => None,
    }))?;
    if start < run.started_at || end > run.updated_at || end < start {
        return None;
    }
    let mut attempts = HashMap::<&str, u32>::new();
    let mut receipts = Vec::new();
    let mut before_step = 0;
    let mut step = None;
    let mut request = None;
    let mut calls = HashMap::new();
    let mut found: Option<Proof> = None;
    for event in chat.events.get(lo + 1..hi)? {
        match event {
            TurnStart { .. } | TurnEnd { .. } => return None,
            StepStart { id, turn_id, .. } => {
                if turn_id != &msg.turn_id || step.replace(id).is_some() {
                    return None;
                }
                before_step = receipts.len();
                request = None;
                calls.clear();
            }
            StepEnd { id, turn_id, .. } => {
                if turn_id != &msg.turn_id || step.take() != Some(id) {
                    return None;
                }
                // A missing closing request must not turn a three-request
                // assist into a seemingly cheaper two-request sample.
                dedicated &= receipts.len() > before_step;
            }
            ModelReceipt {
                id,
                turn_id,
                receipt,
                at,
            } if receipt.stage == "worker" => {
                let t = &receipt.transport;
                if turn_id != &msg.turn_id
                    || step.is_none()
                    || t.call_id.is_empty()
                    || request.is_some()
                {
                    return None;
                }
                let n = attempts.entry(&t.call_id).or_default();
                *n = n.checked_add(1)?;
                if t.attempt != *n {
                    return None;
                }
                receipts.push((*at, receipt.as_ref()));
                request = (t.status == AttemptStatus::Success).then_some((id, receipt, at));
            }
            ToolCall {
                id,
                call_id,
                name,
                arguments,
                at,
            } if name == "agent_tunnel" => {
                if !matches!(
                    arguments["action"].as_str(),
                    Some("read" | "sources" | "read_source")
                ) && !(arguments["tunnel_id"] == tunnel.id
                    && arguments["reply_to"].as_str() == msg.reply_to.as_deref()
                    && matches!(
                        arguments["action"].as_str(),
                        Some("accept_work" | "complete_work")
                    ))
                {
                    dedicated = false;
                }
                if step.is_none()
                    || call_id.is_empty()
                    || calls
                        .insert(call_id, (id, arguments, at, request))
                        .is_some()
                {
                    return None;
                }
            }
            ToolResult {
                id,
                call_id,
                name,
                ok: true,
                content,
                at,
            } if name == "agent_tunnel" => {
                let (call, args, called_at, prior) = calls.get(call_id).copied()?;
                if !matches!(
                    args["action"].as_str(),
                    Some("invite" | "accept_work" | "complete_work")
                ) {
                    continue;
                }
                let packet: Value = serde_json::from_str(content).ok()?;
                let Some([row]) = packet["tunnel"]["messages"].as_array().map(Vec::as_slice) else {
                    continue;
                };
                if row["id"] != msg.id || packet["tunnel"]["id"] != tunnel.id {
                    continue;
                }
                let (response, receipt, requested_at) = prior?;
                if step.is_none()
                    || !matches_call(tunnel, msg, args, row)
                    || [response, call, id].iter().any(|s| s.is_empty())
                {
                    return None;
                }
                if let Some(original) = &found {
                    // A shortlist retry can return the original invitation
                    // instead of sending it twice. Keep the first author.
                    if msg.kind == "cowork_invite"
                        && row["to"] == msg.to
                        && args["to"].is_string()
                        && (msg.idle_only
                            || args["alternatives"].as_array().is_some_and(|ids| {
                                ids.iter()
                                    .any(|v| v.is_string() && v != &args["to"] && v != &msg.from)
                            }))
                        && original.at.is_some_and(|sent| sent < *called_at)
                        && *call != original.events[1]
                        && *id != original.events[2]
                    {
                        continue;
                    }
                    return None;
                }
                let sent = msg.at.parse::<DateTime<Utc>>().ok().filter(|time| {
                    start <= *requested_at
                        && requested_at <= called_at
                        && called_at <= time
                        && time <= at
                        && *at <= end
                        && *time <= Utc::now()
                });
                found = Some(Proof {
                    model: delivery::requested_model(receipt)?.into(),
                    events: [
                        response.clone(),
                        call.clone(),
                        id.clone(),
                        receipt.transport.call_id.clone(),
                        call_id.clone(),
                    ],
                    at: sent,
                    effort: None,
                });
            }
            _ => {}
        }
    }
    if step.is_some() {
        return None;
    }
    let mut proof = found?;
    if dedicated {
        proof.effort = delivery::measure_turn(start, end, &receipts, &proof.model);
    }
    Some(proof)
}

fn proof(
    rt: &Runtime,
    team: &Team,
    tunnel: &AgentTunnel,
    msg: &TunnelMessage,
    dedicated: bool,
) -> Result<Option<Proof>> {
    let (Some(agent), Some(task), Some(run)) = (
        delivery::worker(team, &msg.from),
        rt.tasks.task(&msg.task_id),
        rt.tasks.run(&msg.run_id),
    ) else {
        return Ok(None);
    };
    let Some(owner) = task.owner.as_ref() else {
        return Ok(None);
    };
    if agent.session_id != msg.session_id
        || msg.turn_id.is_empty()
        || task.session_id.as_ref() != Some(&msg.session_id)
        || owner.team_id != team.id
        || owner.agent_id != msg.from
        || Some(&owner.subagent_id) != agent.subagent_id.as_ref()
        || owner.parent_session_id.as_ref() == Some(&msg.session_id)
        || !rt.task_in_project(&task)
        || run.task_id != task.id
        || run.state != RunState::Completed
    {
        return Ok(None);
    }
    let dedicated = dedicated
        && task
            .goal
            .outcome
            .lines()
            .last()
            .and_then(|line| serde_json::from_str::<Value>(line).ok())
            .is_some_and(|brief| {
                brief["type"] == "aris.brief"
                    && brief["agent_id"] == msg.from
                    && brief["invitations"] == serde_json::json!([msg.reply_to])
            });
    let read = |chat: &Session| {
        if chat.archived || chat.id != msg.session_id || !rt.session_in_project(chat) {
            return None;
        }
        inspect(chat, tunnel, msg, &run, dedicated)
    };
    Ok(if let Some(chat) = rt.sessions.get(&msg.session_id) {
        read(&chat.read())
    } else {
        rt.sessions
            .durable_snapshot(&msg.session_id)?
            .as_ref()
            .and_then(read)
    })
}

pub(super) fn resolve(
    rt: &Runtime,
    team: &Team,
    agent_id: &str,
    tunnel_id: &str,
    message_id: &str,
) -> Result<Option<Resolved>> {
    let Some((tunnel, [invite, accept, result])) = exchange(team, agent_id, tunnel_id, message_id)
    else {
        return Ok(None);
    };
    let Some(sender) = proof(rt, team, tunnel, invite, false)? else {
        return Ok(None);
    };
    let Some(peer) = proof(rt, team, tunnel, accept, false)? else {
        return Ok(None);
    };
    let dedicated = invite.started_as.as_deref() == Some("co_work")
        && accept.turn_id == result.turn_id
        && accept.run_id == result.run_id
        && team
            .tunnels
            .iter()
            .flat_map(|t| &t.messages)
            .filter(|m| m.to == agent_id && m.started_at == invite.started_at)
            .count()
            == 1;
    let Some(helper) = proof(rt, team, tunnel, result, dedicated)? else {
        return Ok(None);
    };
    let mut origin = CoworkOrigin {
        tunnel_id: tunnel_id.into(),
        invite_id: invite.id.clone(),
        message_id: message_id.into(),
        requester_id: invite.from.clone(),
        requester_model: sender.model.clone(),
        start_ms: None,
        result_ms: None,
    };
    if let (Some(sent), Some(taken), Some(done)) = (sender.at, peer.at, helper.at) {
        if sent <= taken && taken <= done {
            origin.result_ms = u64::try_from((done - sent).num_milliseconds()).ok();
            if let Some(stamp) = &invite.started_at {
                if let Some(at) = stamp.parse::<DateTime<Utc>>().ok().filter(|at| {
                    sent <= *at
                        && *at <= taken
                        && team.events.iter().any(|e| {
                            e.kind == "agent_started"
                                && e.agent_id.as_deref() == Some(agent_id)
                                && &e.at == stamp
                        })
                }) {
                    origin.start_ms = u64::try_from((at - sent).num_milliseconds()).ok();
                }
            }
        }
    }
    let mut digest = Sha256::new();
    digest.update(rt.workspace_root.as_os_str().as_encoded_bytes());
    serde_json::to_writer(&mut digest, &(&team.id, tunnel_id, &tunnel.topic))?;
    for (msg, proof) in [(invite, &sender), (accept, &peer), (result, &helper)] {
        if msg.idle_only {
            serde_json::to_writer(&mut digest, &("idle_only", &msg.idle_requested))?;
        }
        serde_json::to_writer(
            &mut digest,
            &(
                (
                    &msg.id,
                    &msg.from,
                    &msg.to,
                    &msg.kind,
                    &msg.reply_to,
                    &msg.text,
                    &msg.data,
                ),
                (&msg.session_id, &msg.task_id, &msg.run_id, &msg.turn_id),
                (&proof.model, &proof.events),
            ),
        )?;
    }
    Ok(Some(Resolved {
        session_id: result.session_id.clone(),
        run_id: result.run_id.clone(),
        turn_id: result.turn_id.clone(),
        model: helper.model,
        category: super::category(&tunnel.topic, &invite.text).into(),
        inputs: vec![],
        effort: helper.effort.filter(|_| origin.start_ms.is_some()),
        cowork: Some(origin),
        workflow: None,
        workflow_run: None,
        revision: format!("{:x}", digest.finalize()),
    }))
}
