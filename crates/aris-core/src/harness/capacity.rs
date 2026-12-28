//! Optional work can borrow a blocked lane, never a primary assignment's slot.
//! Keep the transaction check independent from credentials and other stores.
use super::{admin_workers, budget, selected_for_run, Runtime, TaskState, Team, TeamAgent};
use crate::{kei_balance, synthesis::impact::estimate, tunnel};
use aris_llm::KeiHealthSnapshot;

mod branch;
pub use branch::{branch_capacity, BranchCapacity, BranchSeat};

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) use tests::test_team;

/// Accept the invite, deliver the work, and finish the side turn.
const SIDE_REQUESTS: u64 = 3;
const REFERENCE_TOKENS: u64 = 12_000;

fn selected(team: &Team) -> impl Iterator<Item = &TeamAgent> {
    admin_workers(team).filter(|a| selected_for_run(team, a))
}

pub(crate) fn blocked(team: &Team, actor_id: &str) -> Vec<String> {
    selected(team)
        .filter(|a| a.status == "pending" && a.depends_on.iter().any(|id| id == actor_id))
        .map(|a| a.id.clone())
        .collect()
}

fn worker(team: &Team, a: &TeamAgent) -> bool {
    !a.id.is_empty()
        && !a.session_id.is_empty()
        && a.subagent_id.as_ref().is_some_and(|id| !id.is_empty())
        && !team.agents.iter().any(|other| {
            !std::ptr::eq(other, a)
                && (other.id == a.id
                    || other.session_id == a.session_id
                    || other.subagent_id == a.subagent_id)
        })
}

pub(super) fn unfinished(team: &Team) -> impl Iterator<Item = &TeamAgent> {
    selected(team).filter(|a| matches!(a.status.as_str(), "running" | "pending"))
}

fn room(team: &Team, budget: Option<&budget::TeamBudget>, offer: bool) -> bool {
    let Some(budget) = budget else { return true };
    // Leave a request per remaining primary, including the sender after
    // its tool invocation. The initial suggestion itself goes out in an
    // ordinary worker request, already paid for when the tool is called.
    let requests = unfinished(team).count() as u64 + SIDE_REQUESTS + u64::from(offer);
    let balance = budget.remaining(1);
    budget.blocked.is_none()
        && balance.requests.is_none_or(|n| n >= requests)
        && balance
            .tokens
            .is_none_or(|n| n >= requests * REFERENCE_TOKENS)
}

/// Called again with the live team under its transaction lock. The first
/// accepted invitation is now pending, so a competing offer cannot race it.
pub(crate) fn candidates(team: &Team, actor_id: &str) -> Vec<String> {
    let Some(limit) = &team.execution_budget else {
        return vec![];
    };
    if team.archived
        || team.status != "running"
        || !team.admin.as_ref().is_some_and(|a| a.phase == "delegated")
        || team.dispatch_agent_ids.is_some()
        || team.refresh_checkpoint.is_some()
        || team.recoveries.iter().any(|r| r.ended_at.is_none())
        || team.messages.iter().any(|m| m.queued)
        || team.tunnels.iter().any(tunnel::has_pending_work)
        || team.tunnel_turns.contains_key(actor_id)
        || selected(team).any(|a| !matches!(a.status.as_str(), "pending" | "running" | "completed"))
        || !selected(team).any(|a| a.id == actor_id && a.status == "running" && worker(team, a))
        || blocked(team, actor_id).is_empty()
        || budget::before_request(team).is_err()
        || !room(team, team.usage_budget.as_ref(), false)
    {
        return vec![];
    }
    let mut starts = 0;
    for e in team.events.iter().rev().take_while(|e| e.kind != "started") {
        if e.kind == "final_review" {
            return vec![];
        }
        if e.kind == "agent_started" {
            starts += 1;
        }
    }
    let active: Vec<_> = selected(team).filter(|a| a.status == "running").collect();
    let pending: Vec<_> = selected(team).filter(|a| a.status == "pending").collect();
    if active.len() >= limit.max_parallel.min(8)
        || starts.max(active.len()) + pending.len() >= limit.max_agent_runs
    {
        return vec![];
    }
    let mut choices = vec![];
    for peer in pending {
        if peer.files.iter().any(|f| {
            active.iter().any(|a| {
                a.files
                    .iter()
                    .any(|owned| owned.to_lowercase() == f.to_lowercase())
            })
        }) {
            continue;
        }
        // A pending role already free to run has precedence over side work,
        // even between a scheduling decision and its agent_started event.
        if peer.depends_on.iter().all(|id| {
            team.agents
                .iter()
                .any(|a| a.id == *id && a.status == "completed")
        }) {
            return vec![];
        }
        if worker(team, peer)
            && peer.error.is_none()
            && peer.output.is_empty()
            && peer.task_id.is_none()
            && peer.run_id.is_none()
            && !team.tunnel_turns.contains_key(&peer.id)
            && tunnel::has_followup_budget(team, &peer.id)
            && peer
                .depends_on
                .iter()
                .any(|d| unfinished(team).any(|a| a.id == *d))
        {
            choices.push(peer.id.clone());
        }
    }
    choices
}

/// Before sending a suggestion, include its still-unbilled model request.
pub(crate) fn offer(rt: &Runtime, team: &Team, actor_id: &str) -> Vec<String> {
    local(rt, team, actor_id, true)
}

pub(crate) fn available(rt: &Runtime, team: &Team, actor_id: &str) -> Vec<String> {
    local(rt, team, actor_id, false)
}

fn local(rt: &Runtime, team: &Team, actor_id: &str, offer: bool) -> Vec<String> {
    let choices = candidates(team, actor_id);
    if choices.is_empty()
        || unfinished(team).any(|a| {
            a.task_id
                .as_ref()
                .and_then(|id| rt.tasks.task(id))
                .is_some_and(|task| {
                    matches!(
                        task.state,
                        TaskState::WaitingApproval | TaskState::WaitingEvent
                    )
                })
        })
    {
        return vec![];
    }
    let Ok(project) = rt.project_budget() else {
        return vec![];
    };
    let budget = project.effective(team.usage_budget.as_ref());
    if project.ensure_available().is_err() || !room(team, budget.as_ref(), offer) {
        return vec![];
    }
    let Ok(gateway) = crate::kei::load_kei_config(&rt.outer_home, &rt.config.kei) else {
        return vec![];
    };
    let defaults = rt.llm.config();
    let health = KeiHealthSnapshot::read(&rt.outer_home);
    // This API only reads the existing, credential-scoped local snapshot.
    let balances = rt.kei_balance().ok().filter(|b| b.preflight && !b.stale);
    let usd = budget.as_ref().and_then(|b| b.remaining(1).usd);
    let mut routes = vec![];
    for lane in unfinished(team) {
        let route = gateway.profile(&lane.profile_id).and_then(|profile| {
            let config = profile.resolve(&gateway, &defaults, &rt.outer_home)?;
            Ok((profile, config))
        });
        let Ok((profile, config)) = route else {
            // Unknown cost cannot be charged as zero. Without a dollar
            // cap one unavailable route need not exclude other helpers.
            if usd.is_some() {
                return vec![];
            }
            continue;
        };
        let group = balances.as_ref().and_then(|b| {
            b.groups
                .iter()
                .position(|group| group.profiles.contains(&profile.id))
        });
        let healthy = health.lookup(&config).is_none()
            && (profile.vision
                || !(lane.requires_vision
                    || lane
                        .model_choice
                        .as_ref()
                        .is_some_and(|m| m.requires_vision)));
        routes.push((
            lane,
            config.model,
            estimate::official(&config.base_url),
            group,
            healthy,
        ));
    }
    let prices = if usd.is_some() || balances.is_some() {
        let names = routes
            .iter()
            .filter(|r| r.2)
            .map(|r| r.1.clone())
            .collect::<Vec<_>>();
        estimate::reference_prices(&rt.outer_home, &names)
    } else {
        Default::default()
    };
    routes
        .iter()
        .filter_map(|(peer, _, _, bucket, healthy)| {
            if !healthy || !choices.contains(&peer.id) || !clean_session(rt, peer) {
                return None;
            }
            let group = bucket.and_then(|i| balances.as_ref()?.groups.get(i));
            if group.is_some_and(|g| {
                !matches!(
                    g.status,
                    kei_balance::Status::Active | kei_balance::Status::Unchecked
                )
            }) {
                return None;
            }
            let cap = group.and_then(|g| g.key_remaining_usd);
            let mut total = 0.;
            let mut shared = 0.;
            for (lane, model, official, key, _) in &routes {
                let calls = 1
                    + u64::from(offer && lane.id == actor_id)
                    + if lane.id == peer.id { SIDE_REQUESTS } else { 0 };
                if let Some(price) = prices.get(model).filter(|_| *official) {
                    total += *price * calls as f64;
                    if key == bucket {
                        shared += *price * calls as f64;
                    }
                } else if usd.is_some() || (cap.is_some() && key == bucket) {
                    return None;
                }
            }
            (usd.is_none_or(|n| total <= n) && cap.is_none_or(|n| shared <= n))
                .then(|| peer.id.clone())
        })
        .collect()
}

fn clean_session(rt: &Runtime, peer: &TeamAgent) -> bool {
    let check = |session: &crate::Session| {
        session.id == peer.session_id
            && !session.archived
            && session.pending_mcp.is_none()
            && rt.session_in_project(session)
    };
    if let Some(chat) = rt.sessions.get(&peer.session_id) {
        return check(&chat.read());
    }
    rt.sessions
        .durable_snapshot(&peer.session_id)
        .ok()
        .flatten()
        .as_ref()
        .is_some_and(check)
}
