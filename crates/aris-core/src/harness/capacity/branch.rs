//! Advisory assignment of work to existing branch authors and reviewers.
//! The snapshot is local to one preview. Dispatch still validates live inputs,
//! dependencies and budgets under the normal Admin lease.
use super::{
    admin_workers, budget, clean_session, estimate, kei_balance, worker, KeiHealthSnapshot,
    Runtime, Team, REFERENCE_TOKENS,
};
use crate::harness::ADMIN_WORKER_LIMIT;
use anyhow::Result;
use serde::Serialize;

/// Only sampled project activity belongs in the receipt. Anonymous Key
/// groups and the preview's own assignments stay out of the transcript.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BranchSeat {
    pub agent_id: String,
    pub profile_id: String,
    pub active_key: usize,
    pub active_model: usize,
}

#[derive(Clone, Copy, Default)]
struct Quote {
    usd: Option<f64>,
    account: Option<usize>,
}

#[derive(Clone)]
struct Candidate {
    seat: BranchSeat,
    key_group: usize,
    model: String,
    quote: Quote,
    assigned: usize,
}

/// Clone to try a whole group of assignments before accepting it. Each
/// distinct role occupies one Admin assignment even when handling many notes.
#[derive(Clone, Default)]
pub struct BranchCapacity {
    candidates: Vec<Candidate>,
    slots: usize,
    usd: Option<f64>,
    key_caps: Vec<Option<f64>>,
}

impl BranchCapacity {
    fn fits(&self, quote: Quote) -> bool {
        let key = quote.account.and_then(|i| self.key_caps[i]);
        [self.usd, key].into_iter().flatten().all(|left| {
            quote
                .usd
                .is_some_and(|cost| cost.is_finite() && cost >= 0. && cost <= left)
        })
    }

    fn charge(&mut self, quote: Quote) {
        if let Some(cost) = quote.usd {
            if let Some(left) = &mut self.usd {
                *left -= cost;
            }
            if let Some(left) = quote.account.and_then(|i| self.key_caps[i].as_mut()) {
                *left -= cost;
            }
        }
    }

    fn pressure(&self, candidate: &Candidate) -> (usize, usize, usize) {
        let mut key = candidate.seat.active_key;
        let mut model = candidate.seat.active_model;
        for peer in &self.candidates {
            if peer.key_group == candidate.key_group {
                key = key.saturating_add(peer.assigned);
                if peer.model == candidate.model {
                    model = model.saturating_add(peer.assigned);
                }
            }
        }
        (key, model, candidate.assigned)
    }

    fn take(&mut self, filter: impl Fn(&str) -> bool) -> Option<BranchSeat> {
        let (index, choice) = self
            .candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                filter(&c.seat.agent_id)
                    && (c.assigned > 0 || (self.slots > 0 && self.fits(c.quote)))
            })
            .min_by_key(|(_, c)| self.pressure(c))?;
        if choice.assigned == 0 {
            self.slots -= 1;
            self.charge(choice.quote);
        }
        let selected = &mut self.candidates[index];
        selected.assigned = selected.assigned.saturating_add(1);
        Some(selected.seat.clone())
    }

    pub fn pick(&mut self, excluded: &[&str]) -> Option<BranchSeat> {
        self.take(|id| !excluded.contains(&id))
    }

    /// Revisions keep their original author, including the original profile.
    pub fn fixed(&mut self, agent_id: &str) -> Option<BranchSeat> {
        self.take(|id| id == agent_id)
    }
}

fn available(group: &kei_balance::Group) -> bool {
    matches!(
        group.status,
        kei_balance::Status::Active | kei_balance::Status::Unchecked
    ) && group.expires_at.as_deref().is_none_or(|at| {
        chrono::DateTime::parse_from_rfc3339(at).is_ok_and(|end| end > chrono::Utc::now())
    }) && match (group.key_limit_usd, group.key_remaining_usd) {
        (None, None) => true,
        (Some(limit), Some(left)) => limit.is_finite() && left > 0. && left <= limit,
        _ => false,
    }
}

pub fn branch_capacity(
    rt: &Runtime,
    team: &Team,
    controller: Option<&str>,
) -> Result<BranchCapacity> {
    let mut plan = BranchCapacity::default();
    if team.archived
        || !matches!(
            team.status.as_str(),
            "idle" | "completed" | "failed" | "cancelled" | "planning"
        )
        || team.messages.iter().any(|m| m.queued)
        || team
            .agents
            .iter()
            .any(|a| matches!(a.status.as_str(), "running" | "waiting_input"))
        || budget::before_run(team).is_err()
    {
        return Ok(plan);
    }
    let project = rt.project_budget()?;
    let budget = project.effective(team.usage_budget.as_ref());
    if project.ensure_available().is_err() || budget.as_ref().is_some_and(|b| b.blocked.is_some()) {
        return Ok(plan);
    }
    // Include one planning request and at least one ordinary request per
    // worker, using the same 10k input + 2k output sample as other offers.
    let room = budget.as_ref().map(|b| b.remaining(1)).unwrap_or_default();
    let requests = room
        .requests
        .unwrap_or(u64::MAX)
        .min(room.tokens.unwrap_or(u64::MAX) / REFERENCE_TOKENS);
    plan.slots = requests.saturating_sub(1).min(ADMIN_WORKER_LIMIT as u64) as usize;
    if plan.slots == 0 {
        return Ok(plan);
    }
    plan.usd = room.usd;

    let gateway = crate::load_kei_config(&rt.outer_home, &rt.config.kei)?;
    let defaults = rt.llm.config();
    let health = KeiHealthSnapshot::read(&rt.outer_home);
    let groups = rt
        .kei_balance()
        .ok()
        .filter(|b| b.preflight && !b.stale)
        .map(|b| b.groups)
        .unwrap_or_default();
    plan.key_caps = groups.iter().map(|g| g.key_remaining_usd).collect();
    let routes: Vec<_> = gateway
        .profiles
        .iter()
        .filter_map(|p| {
            let config = p.resolve(&gateway, &defaults, &rt.outer_home).ok()?;
            let account = groups.iter().position(|g| g.profiles.contains(&p.id));
            if account.is_some_and(|i| !available(&groups[i])) || health.lookup(&config).is_some() {
                return None;
            }
            Some((p, config, account))
        })
        .collect();
    let prices = if plan.usd.is_some() || plan.key_caps.iter().any(Option::is_some) {
        let names = routes
            .iter()
            .filter(|(_, c, _)| estimate::official(&c.base_url))
            .map(|(_, c, _)| c.model.clone())
            .collect::<Vec<_>>();
        estimate::reference_prices(&rt.outer_home, &names)
    } else {
        Default::default()
    };
    let quotes: Vec<_> = routes
        .iter()
        .map(|(_, c, account)| Quote {
            usd: prices
                .get(&c.model)
                .filter(|_| estimate::official(&c.base_url))
                .copied(),
            account: *account,
        })
        .collect();
    let binding = |id: &str| {
        let profile = gateway.profile(id).ok()?;
        routes.iter().position(|(p, _, _)| p.id == profile.id)
    };
    // Match the planner's override for this turn, even when the previous
    // controller is unavailable. Only an unbound team may infer a profile.
    let fixed = controller.or_else(|| team.admin.as_ref().map(|a| a.profile_id.as_str()));
    let admin = match fixed {
        Some(id) => binding(id),
        None => routes
            .iter()
            .enumerate()
            .filter(|(i, _)| plan.fits(quotes[*i]))
            .min_by_key(|(_, (p, c, _))| {
                if c.model == "gpt-6.2-astra" {
                    0
                } else if c.model == defaults.model && c.base_url == defaults.base_url {
                    1
                } else if p.family.id() == "gpt" {
                    2
                } else {
                    3
                }
            })
            .map(|(i, _)| i),
    };
    let Some(admin) = admin.filter(|&i| plan.fits(quotes[i])) else {
        return Ok(plan);
    };
    plan.charge(quotes[admin]);

    let configs: Vec<_> = routes.iter().map(|(_, config, _)| config).collect();
    let load = rt.route_load(&configs);
    for lane in admin_workers(team) {
        let Some(i) = binding(&lane.profile_id) else {
            continue;
        };
        let (profile, config, _) = &routes[i];
        if !worker(team, lane)
            || lane.id.trim() != lane.id
            || lane.id.chars().any(char::is_control)
            || lane
                .subagent_id
                .as_ref()
                .is_some_and(|id| id.trim().is_empty())
            || !matches!(
                lane.status.as_str(),
                "completed" | "pending" | "failed" | "cancelled"
            )
            || (!profile.vision
                && (lane.requires_vision
                    || lane
                        .model_choice
                        .as_ref()
                        .is_some_and(|m| m.requires_vision)))
            || lane.depends_on.iter().any(|id| {
                !team
                    .agents
                    .iter()
                    .any(|a| &a.id == id && a.status == "completed")
            })
            || !clean_session(rt, lane)
        {
            continue;
        }
        plan.candidates.push(Candidate {
            seat: BranchSeat {
                agent_id: lane.id.clone(),
                profile_id: lane.profile_id.clone(),
                active_key: load[i].active_key,
                active_model: load[i].active_model,
            },
            key_group: load[i].key_group,
            model: config.model.clone(),
            quote: quotes[i],
            assigned: 0,
        });
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        harness::{
            budget::{Limits, TeamBudget},
            capacity::test_team,
            tests::agent,
            TeamSpec,
        },
        project_budget::Cycle,
        tests::RuntimeFixture,
    };
    use serde_json::json;

    fn candidate(id: &str, key: usize, model: &str) -> Candidate {
        Candidate {
            seat: BranchSeat {
                agent_id: id.into(),
                profile_id: format!("profile-{id}"),
                active_key: 0,
                active_model: 0,
            },
            key_group: key,
            model: model.into(),
            quote: Quote::default(),
            assigned: 0,
        }
    }

    #[test]
    fn split_work_across_accounts_then_models_without_inflating_load_receipts() {
        let mut plan = BranchCapacity {
            slots: 5,
            candidates: vec![
                candidate("writer", 0, "one"),
                candidate("alias", 0, "one"),
                candidate("review", 0, "two"),
                candidate("peer", 1, "one"),
                candidate("busy", 2, "one"),
            ],
            ..Default::default()
        };
        plan.candidates[4].seat.active_key = 3;
        plan.candidates[4].seat.active_model = 2;
        assert!(plan
            .pick(&["writer", "alias", "review", "peer", "busy"])
            .is_none());
        assert_eq!(plan.fixed("writer").unwrap().agent_id, "writer");
        assert_eq!(plan.pick(&[]).unwrap().agent_id, "peer");
        assert_eq!(plan.pick(&["writer"]).unwrap().agent_id, "review");
        assert_eq!(plan.pick(&["peer"]).unwrap().agent_id, "alias");
        let busy = plan.fixed("busy").unwrap();
        assert_eq!(plan.fixed("busy").unwrap(), busy);
        assert_eq!(
            serde_json::to_value(busy).unwrap(),
            json!({
                "agent_id": "busy", "profile_id": "profile-busy", "active_key": 3, "active_model": 2
            })
        );
    }

    #[test]
    fn affordability_is_shared_by_credential_and_distinct_roles() {
        let mut plan = BranchCapacity {
            candidates: vec![
                candidate("a", 0, "one"),
                candidate("b", 0, "two"),
                candidate("c", 1, "three"),
                candidate("unknown", 1, "four"),
            ],
            slots: 4,
            usd: Some(0.75),
            key_caps: vec![Some(0.50), None],
        };
        for c in &mut plan.candidates[..3] {
            c.quote = Quote {
                usd: Some(0.25),
                account: Some(c.key_group),
            };
        }
        plan.charge(plan.candidates[0].quote); // Admin shares the first Key.
        assert!(plan.fixed("unknown").is_none());
        assert!(plan.fixed("a").is_some());
        assert!(plan.fixed("a").is_some());
        assert!(plan.fixed("b").is_none());
        assert!(plan.fixed("c").is_some());
        assert_eq!((plan.slots, plan.usd), (2, Some(0.)));
    }

    #[test]
    fn a_fresh_receipt_cannot_extend_an_expired_or_exhausted_key() {
        let mut group = kei_balance::Group::default();
        assert!(available(&group));
        group.status = kei_balance::Status::Disabled;
        assert!(!available(&group));
        group.status = kei_balance::Status::Active;
        group.key_limit_usd = Some(1.);
        group.key_remaining_usd = Some(0.);
        assert!(!available(&group));
        group.key_remaining_usd = Some(0.5);
        assert!(available(&group));
        group.expires_at = Some("2000-01-01T00:00:00Z".into());
        assert!(!available(&group));
    }

    fn fixture() -> (RuntimeFixture, Team) {
        let f = RuntimeFixture::new(Default::default(), false);
        let rt = &f.runtime;
        let agents = ["a", "b", "admin"].map(|id| {
            let mut lane = agent(id, &[], &[]);
            lane.profile_id = "gpt".into();
            lane
        });
        let mut team = rt
            .teams
            .create(
                rt,
                TeamSpec {
                    name: "Branch".into(),
                    goal: "Review".into(),
                    agents: agents.into(),
                    files: vec![],
                },
            )
            .unwrap();
        test_team(rt, &mut team, "a", "b");
        team.admin.as_mut().unwrap().session_id = team.agents[2].session_id.clone();
        team.status = "completed".into();
        for a in &mut team.agents {
            a.status = "completed".into();
        }
        team.agents[0].profile_id = "codex".into();
        (f, team)
    }

    #[test]
    fn preserve_fixed_alias_and_exclude_ambiguous_or_unavailable_sessions() {
        let (f, mut team) = fixture();
        let rt = &f.runtime;
        let mut plan = branch_capacity(rt, &team, None).unwrap();
        assert!(plan.fixed("admin").is_none());
        assert_eq!(plan.fixed("a").unwrap().profile_id, "codex");
        assert_eq!(plan.pick(&["a"]).unwrap().agent_id, "b");
        team.agents[0].profile_id = "missing".into();
        assert!(branch_capacity(rt, &team, None)
            .unwrap()
            .fixed("a")
            .is_none());
        team.agents[0].profile_id = "gpt".into();
        let session = rt.sessions.get_or_load(&team.agents[0].session_id).unwrap();
        session.write().archived = true;
        assert!(branch_capacity(rt, &team, None)
            .unwrap()
            .fixed("a")
            .is_none());
        session.write().archived = false;
        team.agents[1].session_id = team.agents[0].session_id.clone();
        assert!(branch_capacity(rt, &team, None)
            .unwrap()
            .pick(&[])
            .is_none());
    }

    #[test]
    fn controller_override_has_precedence_and_workers_are_identified_by_session() {
        let (f, mut team) = fixture();
        let rt = &f.runtime;
        team.admin.as_mut().unwrap().profile_id = "removed".into();
        assert!(branch_capacity(rt, &team, None)
            .unwrap()
            .pick(&[])
            .is_none());
        assert!(branch_capacity(rt, &team, Some("gpt"))
            .unwrap()
            .fixed("a")
            .is_some());
        assert_eq!(team.admin.as_ref().unwrap().profile_id, "removed");
        team.admin.as_mut().unwrap().profile_id = "gpt".into();
        assert!(branch_capacity(rt, &team, Some("unknown"))
            .unwrap()
            .pick(&[])
            .is_none());
        team.agents[2].id = "controller".into();
        team.agents[1].id = "admin".into();
        team.agents[1].role = "admin".into();
        let mut plan = branch_capacity(rt, &team, None).unwrap();
        assert!(plan.fixed("controller").is_none());
        assert!(plan.fixed("admin").is_some());
    }

    #[test]
    fn preview_reserves_admin_under_the_tighter_limit_without_spending() {
        let (f, mut team) = fixture();
        let rt = &f.runtime;
        team.status = "planning".into();
        team.admin.as_mut().unwrap().phase = "planning".into();
        team.usage_budget = Some(
            TeamBudget::new(Limits {
                max_requests: Some(4),
                ..Default::default()
            })
            .unwrap(),
        );
        rt.set_project_budget(
            None,
            Some(Limits {
                max_requests: Some(2),
                ..Default::default()
            }),
            Cycle::Manual,
        )
        .unwrap();
        let mut plan = branch_capacity(rt, &team, None).unwrap();
        assert!(plan.fixed("a").is_some());
        assert!(plan.pick(&["a"]).is_none());
        assert!(plan.fixed("a").is_some());
        assert_eq!(rt.project_budget().unwrap().requests, 0);
        team.usage_budget.as_mut().unwrap().limits.max_tokens = Some(2 * REFERENCE_TOKENS - 1);
        assert!(branch_capacity(rt, &team, None)
            .unwrap()
            .pick(&[])
            .is_none());
        team.usage_budget = None;
        team.status = "running".into();
        assert!(branch_capacity(rt, &team, None)
            .unwrap()
            .pick(&[])
            .is_none());
    }
}
