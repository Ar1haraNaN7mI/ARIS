//! Optional, project-local routing of one new invitation. The sender defines
//! which peers can substitute for each other. Existing conversations stay put.
use super::{
    has_followup_budget, has_pending_work, idle, matches_body, needs_attention, optional_text,
    selected_for_run, text, wire, Actor, Team, TeamAgent, MAX_ACTIVE_PER_AGENT,
};
use crate::{
    harness::admin_workers,
    model_evidence::{self, CoworkGroup},
    synthesis::impact::estimate,
    Runtime, SessionEvent,
};
use anyhow::{ensure, Context, Result};
use aris_llm::{AttemptStatus, KeiHealthSnapshot};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoworkChoice {
    pub requested: String,
    pub reason: String,
    pub evidence: CoworkGroup,
}

struct Candidate {
    id: String,
    session: String,
    profile: String,
    healthy: bool,
    vision: bool,
    evidence: CoworkGroup,
}

pub(super) struct Plan<'a> {
    alternatives: Vec<&'a str>,
    candidates: Vec<Candidate>,
    idle: Option<idle::Snapshot>,
}

pub(super) struct Target {
    pub(super) to: String,
    pub(super) choice: Option<CoworkChoice>,
    pub(super) replay: Option<(String, usize)>,
}

pub(crate) fn current_worker_model(rt: &Runtime, session_id: &str, turn: &str) -> Option<String> {
    let chat = rt.sessions.get(session_id)?;
    let session = chat.read();
    if session.archived || !rt.session_in_project(&session) {
        return None;
    }
    let mut model = None;
    for event in session.events.iter().rev() {
        match event {
            SessionEvent::TurnEnd { .. } => return None,
            SessionEvent::TurnStart { id, .. } => return (id == turn).then_some(model).flatten(),
            SessionEvent::ModelReceipt {
                turn_id, receipt, ..
            } if model.is_none() && turn_id == turn && receipt.stage == "worker" => {
                if receipt.transport.status != AttemptStatus::Success {
                    return None;
                }
                model = Some(model_evidence::requested_model(receipt)?.to_owned());
            }
            _ => {}
        }
    }
    None
}

// Do not read the ledger, sessions or credentials under the team transaction.
// The transaction rechecks membership, profile binding and live capacity.
pub(super) fn prepare<'a>(
    rt: &Runtime,
    actor: &Actor,
    action: &str,
    args: &'a Value,
) -> Result<Option<Plan<'a>>> {
    let idle_only = args["idle_only"] == true;
    if action != "invite"
        || optional_text(args, "tunnel_id").is_some()
        || (!idle_only && args["alternatives"].is_null())
    {
        return Ok(None);
    }
    let requested = text(args, "to")?;
    let topic = text(args, "topic")?;
    let mut alternatives = Vec::new();
    let listed = &args["alternatives"];
    ensure!(
        listed.is_null() || listed.is_array(),
        "alternatives must list peer IDs"
    );
    for value in listed.as_array().into_iter().flatten() {
        let id = value
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .context("Each alternative needs an exact peer ID")?;
        if id != requested && id != actor.agent_id && !alternatives.contains(&id) {
            alternatives.push(id);
        }
    }
    if alternatives.is_empty() && !idle_only {
        return Ok(None);
    }
    let snapshot = if idle_only {
        let team = rt.teams.read(&actor.team_id)?;
        Some(idle::Snapshot::capture(rt, &team, actor, requested))
    } else {
        None
    };
    let mut plan = Plan {
        alternatives,
        candidates: Vec::new(),
        idle: snapshot,
    };
    let sampled_at = Utc::now();
    if plan.alternatives.is_empty() || !model_evidence::enabled(rt) {
        return Ok(Some(plan));
    }
    let Some(sender) = current_worker_model(rt, &actor.session_id, &actor.turn_id) else {
        return Ok(Some(plan));
    };
    let summary = model_evidence::feedback::summary(rt);
    if summary.cowork.is_empty() {
        return Ok(Some(plan));
    }
    let Ok(gateway) = crate::kei::load_kei_config(&rt.outer_home, &rt.config.kei) else {
        return Ok(Some(plan));
    };
    let team = rt.teams.read(&actor.team_id)?;
    let defaults = rt.llm.config();
    let health = KeiHealthSnapshot::read(&rt.outer_home);
    let body = wire::body(args, "cowork_invite", None)?;
    let kind = model_evidence::category(topic, &body.text);
    for id in std::iter::once(requested).chain(plan.alternatives.iter().copied()) {
        let Some(peer) = admin_workers(&team).find(|p| p.id == id) else {
            continue;
        };
        let Ok(profile) = gateway.profile(&peer.profile_id) else {
            continue;
        };
        let Ok(config) = profile.resolve(&gateway, &defaults, &rt.outer_home) else {
            continue;
        };
        let Some(mut evidence) = summary
            .cowork
            .get(&config.model)
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.requester_model == sender && row.category == kind)
            })
            .cloned()
        else {
            continue;
        };
        if !estimate::official(&config.base_url) {
            if let Some(row) = &mut evidence.efficiency {
                row.median_cost_microusd = None;
            }
        }
        plan.candidates.push(Candidate {
            id: peer.id.clone(),
            session: peer.session_id.clone(),
            profile: peer.profile_id.clone(),
            healthy: health.lookup(&config).is_none(),
            vision: profile.vision,
            evidence,
        });
    }
    if !model_evidence::still_current(rt, sampled_at) {
        plan.candidates.clear();
    }
    Ok(Some(plan))
}

pub(super) fn eligible<'a>(team: &'a Team, actor: &Actor, id: &str) -> Option<&'a TeamAgent> {
    let mut matches = admin_workers(team).filter(|p| p.id == id);
    let peer = matches.next()?;
    (matches.next().is_none()
        && id != actor.agent_id
        && !peer.session_id.is_empty()
        && peer.session_id != actor.session_id
        && peer.subagent_id.is_some()
        && selected_for_run(team, peer)
        && matches!(peer.status.as_str(), "completed" | "pending" | "running"))
    .then_some(peer)
}

struct Ranked {
    candidate: Candidate,
    available: bool,
    idle: bool,
    votes: usize,
}

impl Ranked {
    fn rate(&self) -> f64 {
        self.candidate.evidence.adopted as f64 / self.votes as f64
    }

    fn time(&self) -> Option<u64> {
        let row = &self.candidate.evidence;
        row.median_result_ms
            .filter(|&ms| ms > 0 && (3..=self.votes).contains(&row.timed))
    }

    fn price(&self) -> Option<u64> {
        let row = self.candidate.evidence.efficiency?;
        row.median_cost_microusd.filter(|_| {
            row.median_ms > 0 && row.median_requests > 0 && (3..=self.votes).contains(&row.samples)
        })
    }
}

fn rank(mut pool: Vec<Ranked>, requested: &str) -> Option<(String, CoworkChoice)> {
    // A history on only one side cannot establish a comparative advantage.
    if pool.len() < 2 || pool[0].candidate.id != requested {
        return None;
    }
    let mut reason: Option<&'static str> = None;
    let mut prefer = |pool: &mut Vec<Ranked>, why: &'static str, keep: &dyn Fn(&Ranked) -> bool| {
        pool.retain(keep);
        if pool.first().is_some_and(|p| p.candidate.id != requested) {
            reason.get_or_insert(why);
        }
    };
    prefer(&mut pool, "health", &|row| row.candidate.healthy);
    prefer(&mut pool, "idle", &|row| row.available);
    let best = pool.iter().map(Ranked::rate).reduce(f64::max)?;
    prefer(&mut pool, "quality", &|row| {
        row.rate() + 0.10 + f64::EPSILON >= best
    });
    if pool.iter().any(|p| p.idle) {
        prefer(&mut pool, "idle", &|p| p.idle);
    }
    if pool.iter().all(|p| p.time().is_some()) {
        let fastest = pool.iter().filter_map(Ranked::time).min()?;
        prefer(&mut pool, "time", &|p| {
            p.time()
                .is_some_and(|ms| ms <= fastest.saturating_add(fastest / 5))
        });
    }
    if pool.iter().all(|p| p.price().is_some()) {
        let lowest = pool.iter().filter_map(Ranked::price).min()?;
        prefer(&mut pool, "cost", &|p| p.price() == Some(lowest));
    }
    let chosen = pool.into_iter().next()?.candidate;
    Some((
        chosen.id,
        CoworkChoice {
            requested: requested.to_owned(),
            reason: reason?.to_owned(),
            evidence: chosen.evidence,
        },
    ))
}

/// This list has already passed every idle-only gate. Unlike a direct
/// invitation we must never fall back to a peer who is no longer idle.
fn idle_target(candidates: Vec<Candidate>, available: &[String], requested: &str) -> Target {
    let first = &available[0];
    let pool = candidates
        .into_iter()
        .filter(|c| c.healthy && available.contains(&c.id))
        .filter_map(|candidate| {
            let votes = candidate
                .evidence
                .adopted
                .checked_add(candidate.evidence.revise)?;
            (votes >= 3).then_some(Ranked {
                candidate,
                votes,
                idle: true,
                available: true,
            })
        })
        .collect::<Vec<_>>();
    let fallback = if first != requested {
        pool.first()
            .filter(|p| p.candidate.id == *first)
            .map(|p| CoworkChoice {
                requested: requested.into(),
                reason: "idle".into(),
                evidence: p.candidate.evidence.clone(),
            })
    } else {
        None
    };
    if let Some((to, mut choice)) = rank(pool, first) {
        if first != requested {
            choice.requested = requested.into();
            choice.reason = "idle".into();
        }
        return Target {
            to,
            choice: Some(choice),
            replay: None,
        };
    }
    Target {
        to: first.clone(),
        choice: fallback,
        replay: None,
    }
}

impl Plan<'_> {
    pub(super) fn resolve(
        self,
        team: &Team,
        actor: &Actor,
        args: &Value,
        requested: &str,
        topic: &str,
    ) -> Result<Target> {
        let mut target = Target {
            to: requested.into(),
            choice: None,
            replay: None,
        };
        if let Some(idle) = self.idle {
            if let Some(replay) =
                idle::Snapshot::replay(team, actor, args, requested, topic, &self.alternatives)?
            {
                target.replay = Some(replay);
                return Ok(target);
            }
            let available = idle.eligible(team, actor, requested, topic, &self.alternatives)?;
            let current = self
                .candidates
                .into_iter()
                .filter(|candidate| {
                    eligible(team, actor, &candidate.id).is_some_and(|p| {
                        p.session_id == candidate.session && p.profile_id == candidate.profile
                    })
                })
                .collect();
            return Ok(idle_target(current, &available, requested));
        }
        // Direct addresses pin an existing conversation. Also recover an
        // earlier substitution when the same shortlist is sent again.
        let channels = || {
            team.tunnels.iter().filter(|t| {
                t.status == "open" && t.topic == topic && t.participants.contains(&actor.agent_id)
            })
        };
        let mut direct_open = false;
        let mut pinned = None;
        for channel in channels() {
            let direct = channel.participants.iter().any(|id| id == requested);
            let earlier = channel.messages.iter().find(|m| {
                m.from == actor.agent_id
                    && !m.idle_only
                    && m.kind == "cowork_invite"
                    && channel.participants.contains(&m.to)
                    && self.alternatives.contains(&m.to.as_str())
                    && m.cowork_choice
                        .as_ref()
                        .is_some_and(|c| c.requested == requested)
            });
            if !direct && earlier.is_none() {
                continue;
            }
            if let Some((index, previous)) =
                channel.messages.iter().enumerate().rev().find(|(_, m)| {
                    m.from == actor.agent_id
                        && m.kind == "cowork_invite"
                        && channel.participants.contains(&m.to)
                        && (m.turn_id == actor.turn_id || needs_attention(channel, m))
                        && m.resume_on_reply
                            == args["resume_on_reply"].as_bool().unwrap_or_default()
                        && matches_body(args, m)
                })
            {
                target.replay = Some((channel.id.clone(), index));
                target.to = previous.to.clone();
                return Ok(target);
            }
            direct_open |= direct;
            pinned = pinned.or(earlier);
        }
        if direct_open {
            return Ok(target);
        }
        if let Some(earlier) = pinned {
            target.to = earlier.to.clone();
            target.choice = earlier.cowork_choice.clone();
            eligible(team, actor, &target.to)
                .context("The original co-work recipient is unavailable")?;
            return Ok(target);
        }
        let first = eligible(team, actor, requested)
            .context("Select an available worker in this dispatch")?;
        let mut pool = Vec::new();
        for candidate in self.candidates {
            if candidate.id != requested && !self.alternatives.contains(&candidate.id.as_str()) {
                continue;
            }
            let Some(peer) = eligible(team, actor, &candidate.id) else {
                continue;
            };
            if peer.session_id != candidate.session
                || peer.profile_id != candidate.profile
                || ((first.requires_vision || peer.requires_vision) && !candidate.vision)
                || channels().any(|t| t.participants.contains(&peer.id))
            {
                continue;
            }
            let active = team
                .tunnels
                .iter()
                .filter(|t| t.participants.contains(&peer.id) && has_pending_work(t))
                .count();
            let votes = candidate
                .evidence
                .adopted
                .checked_add(candidate.evidence.revise)
                .unwrap_or(0);
            if votes < 3 {
                continue;
            }
            let file_busy = team.agents.iter().any(|a| {
                a.status == "running"
                    && a.id != peer.id
                    && a.files.iter().any(|file| {
                        peer.files
                            .iter()
                            .any(|owned| owned.to_lowercase() == file.to_lowercase())
                    })
            });
            pool.push(Ranked {
                candidate,
                available: !file_busy
                    && active < MAX_ACTIVE_PER_AGENT
                    && has_followup_budget(team, &peer.id),
                idle: peer.status != "running" && active == 0,
                votes,
            });
        }
        if let Some((to, choice)) = rank(pool, requested) {
            target.to = to;
            target.choice = Some(choice);
        }
        ensure!(
            has_followup_budget(team, &target.to),
            "Co-work follow-up limit reached; continue without another invitation"
        );
        Ok(target)
    }
}
