//! The reviewer can see measured co-work, including declined and unpriced
//! invitations. Only proven, dedicated, dynamic exchanges inform future hints.
mod policy;
#[cfg(test)]
mod tests;
mod timing;

use super::Subject;
use crate::{
    harness::{admin_workers, capacity_offer::Offer, Team, TeamEvent},
    model_evidence, Runtime,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub(super) use policy::{clear, learn};
pub(crate) use policy::{earlier, has_history};

#[derive(Default, Deserialize, Serialize)]
struct Report {
    offers: usize,
    rows: Vec<Row>,
}

#[derive(Default, Deserialize, Serialize)]
struct Row {
    from: String,
    to: String,
    idle_only: bool,
    status: String,
    verified: bool,
    // None if the hint cannot be bound to this exact invitation.
    early: Option<bool>,
    role_category: String,
    requester_model: Option<String>,
    model: Option<String>,
    category: Option<String>,
    start_ms: Option<u64>,
    result_ms: Option<u64>,
    overlap_ms: Option<u64>,
    tail_ms: Option<u64>,
    requests: Option<u64>,
    tokens: Option<u64>,
    cost_microusd: Option<u64>,
}

pub(super) fn snapshot(
    rt: &Runtime,
    team: &Team,
    span: &[TeamEvent],
    in_round: impl Fn(&str) -> bool,
) -> Option<Value> {
    let worker = |id: &str| {
        let mut found = admin_workers(team).filter(|a| a.id == id);
        let a = found.next()?;
        found.next().is_none().then_some(a)
    };
    let offers: Vec<_> = span
        .iter()
        .filter_map(|e| {
            if e.kind != "capacity_offer" || !in_round(&e.at) {
                return None;
            }
            let actor = worker(e.agent_id.as_deref()?)?;
            let offer = serde_json::from_str::<Offer>(&e.message).ok()?;
            let at = e.at.parse::<DateTime<Utc>>().ok()?;
            (offer.valid() && offer.session_id == actor.session_id).then_some((
                actor.id.as_str(),
                at,
                offer,
            ))
        })
        .collect();
    let mut rows = Vec::new();
    for t in &team.tunnels {
        for invite in t
            .messages
            .iter()
            .filter(|m| m.kind == "cowork_invite" && in_round(&m.at))
        {
            let (Some(sender), Some(helper)) = (worker(&invite.from), worker(&invite.to)) else {
                continue;
            };
            if sender.id == helper.id
                || invite.id.is_empty()
                || t.id.is_empty()
                || !t.participants.contains(&sender.id)
                || !t.participants.contains(&helper.id)
            {
                continue;
            }
            let mut replies = t.messages.iter().filter(|r| {
                r.seq > invite.seq
                    && r.from == helper.id
                    && r.to == sender.id
                    && r.reply_to.as_ref() == Some(&invite.id)
                    && in_round(&r.at)
                    && matches!(r.kind.as_str(), "cowork_result" | "cowork_decline")
            });
            let first = replies.next();
            let unique = first.filter(|_| replies.next().is_none());
            let result = unique.filter(|m| m.kind == "cowork_result");
            let status = if result.is_some() {
                "delivered"
            } else if unique.is_some() {
                "declined"
            } else if t.status != "open" || invite.followup_closed_reason.is_some() {
                "closed"
            } else {
                "pending"
            };
            let early = if invite.idle_only {
                let mut hints = offers.iter().filter(|(id, at, offer)| {
                    *id == sender.id
                        && invite.session_id == offer.session_id
                        && invite.task_id == offer.task_id
                        && invite.turn_id == offer.turn_id
                        && offer.available.contains(&helper.id)
                        && invite
                            .at
                            .parse::<DateTime<Utc>>()
                            .is_ok_and(|sent| *at <= sent)
                });
                let hint = hints.next();
                hint.filter(|_| hints.next().is_none())
                    .map(|(_, _, h)| h.early)
            } else {
                None
            };
            let timing = timing::measure(team, span, invite, result);
            let proof = result
                .and_then(|m| model_evidence::verified_assist(rt, team, &helper.id, &t.id, &m.id));
            let mut row = Row {
                from: sender.name.clone(),
                to: helper.name.clone(),
                status: status.into(),
                verified: proof.is_some(),
                idle_only: invite.idle_only,
                early,
                role_category: model_evidence::category(&sender.role, &sender.prompt).into(),
                start_ms: timing.start_ms,
                result_ms: timing.result_ms,
                overlap_ms: timing.overlap_ms,
                tail_ms: timing.tail_ms,
                ..Default::default()
            };
            if let Some(p) = proof {
                row.requester_model = Some(p.requester_model);
                row.model = Some(p.model);
                row.category = Some(p.category);
                row.requests = p.requests;
                row.tokens = p.tokens;
                row.cost_microusd = p.cost_microusd;
            }
            rows.push(row);
        }
    }
    (!offers.is_empty() || !rows.is_empty()).then(|| {
        json!(Report {
            offers: offers.len(),
            rows
        })
    })
}
