//! Read the original tunnel ledger. A delivery, wakeup or acceptance of work
//! tells us who saw a request, but says nothing about the eventual result.
use crate::{
    harness::{admin_workers, Team},
    tunnel::{AgentTunnel, TunnelMessage},
};
use serde_json::{json, Value};

#[cfg(test)]
mod tests;

fn open_at_finish(team: &Team, tunnel: &AgentTunnel, in_round: &impl Fn(&str) -> bool) -> bool {
    // The coordinator calls close_all before enqueue_team. Only undo that
    // projection for this review. A participant can give the very same
    // reason to the close tool, which also writes an explicit close event.
    match (tunnel.status.as_str(), tunnel.close_reason.as_deref()) {
        ("open", None) => true,
        ("closed", Some("Workflow completed" | "Workflow stopped with an unfinished role"))
            if in_round(&tunnel.updated_at) =>
        {
            !team.events.iter().any(|event| {
                event.kind == "tunnel_closed"
                    && event
                        .message
                        .split_once(": ")
                        .is_some_and(|(id, _)| id == tunnel.id)
            })
        }
        _ => false,
    }
}

fn outstanding(tunnel: &AgentTunnel, request: &TunnelMessage) -> Option<&'static str> {
    if !request.expects_reply || request.followup_closed_reason.is_some() {
        return None;
    }
    let work = match request.kind.as_str() {
        "cowork_invite" => true,
        "proposal"
            if tunnel
                .decision
                .as_ref()
                .is_some_and(|d| d.proposal_id == request.id) =>
        {
            return None
        }
        "question" | "proposal" | "message" => false,
        _ => return None,
    };
    // Mirror tunnel::terminal_reply, including legacy message replies. An
    // answer waiting to be delivered back to its sender is already an answer.
    let resolved = tunnel.messages.iter().any(|reply| {
        reply.seq > request.seq
            && reply.from == request.to
            && reply.to == request.from
            && reply.reply_to.as_ref() == Some(&request.id)
            && if work {
                matches!(reply.kind.as_str(), "cowork_result" | "cowork_decline")
            } else {
                matches!(reply.kind.as_str(), "answer" | "accept" | "message")
            }
    });
    (!resolved).then_some(if work {
        "awaiting_work"
    } else {
        "awaiting_reply"
    })
}

pub(super) fn inspect(team: &Team, in_round: impl Fn(&str) -> bool) -> Vec<Value> {
    let mut findings = Vec::new();
    for channel in &team.tunnels {
        if channel.id.trim().is_empty()
            || !open_at_finish(team, channel, &in_round)
            || team.tunnels.iter().filter(|t| t.id == channel.id).count() != 1
        {
            continue;
        }
        let owners = |id: &str| {
            let mut workers = admin_workers(team).filter(|a| a.id == id);
            let worker = workers.next()?;
            workers.next().is_none().then_some(worker)
        };
        for request in &channel.messages {
            if !in_round(&request.at) || request.id.trim().is_empty() {
                continue;
            }
            let Some(state) = outstanding(channel, request) else {
                continue;
            };
            if request.from == request.to
                || !channel.participants.contains(&request.from)
                || !channel.participants.contains(&request.to)
                || owners(&request.from).is_none_or(|a| a.session_id != request.session_id)
                || owners(&request.to).is_none()
                || channel
                    .messages
                    .iter()
                    .filter(|m| m.id == request.id)
                    .count()
                    != 1
            {
                continue;
            }
            findings.push(json!({
                "tunnel_id":channel.id, "message_id":request.id,
                "from":request.from, "to":request.to, "kind":request.kind,
                "sent_at":request.at, "state":state
            }));
        }
    }
    findings
}
