//! Decide the next real wave and explain why the other selected lanes wait.
//! A forecast only limits concurrent work. The request gate owns admission.
use super::{selected_for_run, LaneTurn, Runtime, Team, TeamAgent};
use crate::{model_evidence, reviewer_policy, synthesis::impact::estimate, tunnel};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Forecast {
    sampled_at: Option<DateTime<Utc>>,
    lanes: HashMap<String, LaneSample>,
}

#[derive(Default)]
struct LaneSample {
    calls: Option<u64>,
    tokens: Option<u64>,
    price: Option<f64>,
}

impl Forecast {
    pub(super) async fn load(runtime: &Arc<Runtime>, team: &Team) -> Self {
        let Some(budget) = &team.usage_budget else {
            return Self::default();
        };
        let dollars = budget.limits.max_usd.is_some();
        let roles: Vec<_> = team
            .agents
            .iter()
            .filter(|a| selected_for_run(team, a))
            .map(|a| {
                (
                    a.id.clone(),
                    a.profile_id.clone(),
                    model_evidence::category(&a.role, &a.prompt),
                )
            })
            .collect();
        if roles.len() < 2 {
            return Self::default();
        }
        let rt = runtime.clone();
        // Never retain resolved credentials or replay history in a team event.
        tokio::task::spawn_blocking(move || {
            let sampled = Utc::now();
            let rows = model_evidence::collect(&rt);
            if !dollars && rows.is_empty() {
                return Self::default();
            }
            let Ok(gateway) = crate::kei::load_kei_config(&rt.outer_home, &rt.config.kei) else {
                return Self::default();
            };
            let defaults = rt.llm.config();
            let profiles = roles
                .into_iter()
                .filter_map(|(id, profile, category)| {
                    let config = gateway
                        .profile(&profile)
                        .ok()?
                        .resolve(&gateway, &defaults, &rt.outer_home)
                        .ok()?;
                    Some((
                        id,
                        category,
                        config.model,
                        estimate::official(&config.base_url),
                    ))
                })
                .collect::<Vec<_>>();
            let prices = if dollars {
                let names = profiles
                    .iter()
                    .filter(|x| x.3)
                    .map(|x| x.2.clone())
                    .collect::<Vec<_>>();
                estimate::reference_prices(&rt.outer_home, &names)
            } else {
                Default::default()
            };
            let lanes = profiles
                .into_iter()
                .map(|(id, category, model, official)| {
                    let price = prices.get(&model).copied().filter(|_| official);
                    let evidence = rows.get(&(model, category.into()));
                    (
                        id,
                        LaneSample {
                            price,
                            calls: evidence.and_then(|e| e.median_requests),
                            tokens: evidence.and_then(|e| e.median_tokens),
                        },
                    )
                })
                .collect();
            Self {
                sampled_at: (!rows.is_empty()).then_some(sampled),
                lanes,
            }
        })
        .await
        .unwrap_or_default()
    }

    pub(super) fn refresh_access(&mut self, runtime: &Runtime) {
        if self
            .sampled_at
            .is_some_and(|at| !model_evidence::still_current(runtime, at))
        {
            for sample in self.lanes.values_mut() {
                sample.calls = None;
                sample.tokens = None;
            }
            self.sampled_at = None;
        }
    }

    fn add(&self, mut demand: Demand, id: &str) -> Demand {
        let sample = self.lanes.get(id);
        let requests = sample.and_then(|s| s.calls).unwrap_or(1).max(1);
        demand.requests = demand.requests.saturating_add(requests);
        demand.tokens = demand
            .tokens
            .saturating_add(sample.and_then(|s| s.tokens).unwrap_or(12_000));
        demand.usd += sample.and_then(|s| s.price).unwrap_or(f64::INFINITY) * requests as f64;
        demand
    }
}

#[derive(Default, Clone, Copy)]
struct Demand {
    requests: u64,
    tokens: u64,
    usd: f64,
}

#[derive(Serialize)]
struct QueueEntry {
    agent_id: String,
    reason: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    blocked_by: Vec<String>,
}

#[derive(Default, Serialize)]
pub(super) struct Wave {
    #[serde(skip)]
    pub ready: Vec<LaneTurn>,
    parallel_limit: usize,
    active: Vec<String>,
    pub starting: Vec<String>,
    queued: Vec<QueueEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining_requests: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining_usd: Option<f64>,
}

impl Wave {
    fn wait(&mut self, agent: &TeamAgent, reason: &'static str, blocked_by: Vec<String>) {
        self.queued.push(QueueEntry {
            agent_id: agent.id.clone(),
            reason,
            blocked_by,
        });
    }

    fn constrained(&self, demand: Demand, reserved: u64, invited: bool) -> Option<&'static str> {
        // Never strand the first lane on a forecast. A live peer may be
        // waiting for the invitee, so only hard request slots constrain it.
        if self.active.is_empty() && self.ready.is_empty() {
            return None;
        }
        if self
            .remaining_requests
            .is_some_and(|n| self.ready.len() as u64 >= n)
        {
            return Some("requests");
        }
        if invited {
            return None;
        }
        if self
            .remaining_requests
            .is_some_and(|n| demand.requests.saturating_sub(reserved) > n)
        {
            return Some("requests");
        }
        if self.remaining_tokens.is_some_and(|n| demand.tokens > n) {
            return Some("tokens");
        }
        if self
            .remaining_usd
            .is_some_and(|n| demand.usd > n * (1. + f64::EPSILON * 8.))
        {
            return Some("usd");
        }
        None
    }
}

pub(super) fn schedule(
    team: &Team,
    in_flight: &HashSet<String>,
    policy: reviewer_policy::SchedulingPolicy,
    forecast: &Forecast,
) -> Wave {
    let budget = team.usage_budget.as_ref();
    let balance = budget.map(|b| b.remaining(1));
    let mut wave = Wave {
        parallel_limit: team
            .execution_budget
            .as_ref()
            .map_or(8, |b| b.max_parallel.min(8)),
        active: team
            .agents
            .iter()
            .filter(|a| in_flight.contains(&a.id))
            .map(|a| a.id.clone())
            .collect(),
        remaining_requests: balance.and_then(|b| b.requests),
        remaining_tokens: balance.and_then(|b| b.tokens),
        remaining_usd: balance.and_then(|b| b.usd),
        ..Default::default()
    };
    let complete: HashSet<_> = team
        .agents
        .iter()
        .filter(|a| a.status == "completed" && !in_flight.contains(&a.id))
        .map(|a| &a.id)
        .collect();
    // Keep file claims until join, even while a worker is opening/closing
    // its native task. Never expose a path or tool input in the wave.
    let mut claims: HashMap<String, String> = HashMap::new();
    let mut demand = Demand::default();
    for a in team.agents.iter().filter(|a| in_flight.contains(&a.id)) {
        demand = forecast.add(demand, &a.id);
        for file in &a.files {
            claims.insert(file.to_lowercase(), a.id.clone());
        }
    }
    let mut candidates = team
        .agents
        .iter()
        .filter(|a| {
            a.status == "pending" && !in_flight.contains(&a.id) && selected_for_run(team, a)
        })
        .map(|a| (a, tunnel::pending_invite(team, &a.id)))
        .collect::<Vec<_>>();
    let ranks = reviewer_policy::lane_ranks(team, policy);
    candidates.sort_by_key(|(agent, invite)| {
        let rank = if invite.is_none() {
            ranks.get(agent.id.as_str()).copied().unwrap_or_default()
        } else {
            0
        };
        (invite.is_none(), std::cmp::Reverse(rank))
    });
    for (agent, invite) in candidates {
        let reserved = invite.is_some_and(|m| m.reserved_turn());
        let resumed = reserved && agent.delivery != Some(crate::synthesis::DeliveryKind::Final);
        let blockers = agent
            .depends_on
            .iter()
            .filter(|d| {
                !resumed
                    && !complete.contains(*d)
                    && team
                        .dispatch_agent_ids
                        .as_ref()
                        .is_none_or(|scope| scope.contains(*d))
            })
            .cloned()
            .collect::<Vec<_>>();
        let pending_peer = tunnel::blocks_final(team, agent);
        // The last prerequisite may have settled after the invitation was
        // accepted by the scheduler. Keep optional help separate from the
        // normal assignment and its publication in that race too.
        let cowork_only =
            pending_peer || !blockers.is_empty() || invite.is_some_and(|m| m.idle_only);
        if cowork_only
            && (invite.is_none() || (!reserved && !tunnel::has_followup_budget(team, &agent.id)))
        {
            if pending_peer {
                wave.wait(agent, "cowork", vec![]);
            } else {
                wave.wait(agent, "dependency", blockers);
            }
            continue;
        }
        let mut owners = agent
            .files
            .iter()
            .filter_map(|f| claims.get(&f.to_lowercase()).cloned())
            .collect::<Vec<_>>();
        if !owners.is_empty() {
            owners.sort();
            owners.dedup();
            wave.wait(agent, "files", owners);
            continue;
        }
        if in_flight.len() + wave.ready.len() >= wave.parallel_limit {
            wave.wait(agent, "parallel", vec![]);
            continue;
        }
        let next = forecast.add(demand, &agent.id);
        if let Some(reason) =
            wave.constrained(next, budget.map_or(0, |b| b.in_flight), invite.is_some())
        {
            wave.wait(agent, reason, vec![]);
            continue;
        }
        demand = next;
        for file in &agent.files {
            claims.insert(file.to_lowercase(), agent.id.clone());
        }
        wave.ready.push(LaneTurn {
            agent: agent.clone(),
            cowork_only,
        });
    }
    wave
}
