use super::super::accounts::{append_models, Accounts};
use super::super::usage::Usage;
use super::*;
use crate::harness::foreign_team_session;
use std::collections::{HashMap, HashSet};

const INVALID: &str = "队列的角色或轮次记录不一致，请先核对原团队";

pub(super) struct Prepared {
    pub queue: queue::Queue,
    with_billing: bool,
    incomplete: bool,
    rows: Vec<Vec<Row>>,
}

struct Row {
    lane: LaneUsage,
    ids: Vec<String>,
}

fn add_targets(
    rt: &Runtime,
    queue: &queue::Queue,
    targets: &mut HashSet<(String, String)>,
) -> Result<()> {
    let mut teams = HashSet::new();
    let mut sessions = HashSet::new();
    for item in queue.items.iter().filter(|item| item.selected) {
        ensure!(teams.insert(&item.team_id), INVALID);
        let Some(scope) = queue.accounting.get(&item.team_id) else {
            continue;
        };
        ensure!(scope.plan.len() == item.roles && item.roles > 0, INVALID);
        let mut roles = HashMap::new();
        for plan in &scope.plan {
            ensure!(
                !plan.agent_id.is_empty()
                    && roles.insert(&plan.agent_id, &plan.session_id).is_none(),
                INVALID
            );
        }
        for turn in scope.turns.iter().flatten() {
            let sid = &turn.session_id;
            ensure!(
                !sid.is_empty()
                    && !sid.contains(['/', '\\', ':'])
                    && !sid.contains("..")
                    && !turn.turn_id.is_empty()
                    && !turn.agent_id.is_empty(),
                INVALID
            );
            ensure!(*roles.entry(&turn.agent_id).or_insert(sid) == sid, INVALID);
            ensure!(targets.insert((sid.clone(), turn.turn_id.clone())), INVALID);
            if sessions.insert(sid) {
                ensure!(
                    !foreign_team_session(&rt.sessions, &rt.workspace_root, sid),
                    "该轮次属于其他项目"
                );
            }
        }
    }
    ensure!(!teams.is_empty(), INVALID);
    Ok(())
}

pub(super) fn prepare(
    rt: &Runtime,
    queue: queue::Queue,
    with_billing: bool,
) -> Result<(Prepared, gateway::Lookup)> {
    let (mut batches, lookup) = prepare_many(rt, vec![queue], with_billing)?.ready();
    Ok((batches.pop().context(INVALID)?, lookup))
}

pub(super) fn prepare_many(
    rt: &Runtime,
    queues: Vec<queue::Queue>,
    with_billing: bool,
) -> Result<Group> {
    // Validate all turns before charging any one batch with a receipt.
    let mut targets = HashSet::new();
    for queue in &queues {
        add_targets(rt, queue, &mut targets)?;
    }
    let targets: Vec<_> = targets.into_iter().collect();
    let (mut history, scan_failed) = super::super::usage::collect(rt, &targets);
    let mut lookup = gateway::Lookup::default();
    let mut accounts = Accounts::new(
        rt,
        with_billing && history.values().any(|v| !v.request_ids.is_empty()),
    );
    let mut batches = Vec::with_capacity(queues.len());
    for queue in queues {
        batches.push(prepare_batch(
            queue,
            with_billing,
            &mut history,
            &mut accounts,
            &mut lookup,
            scan_failed,
        )?);
    }
    Ok(Group {
        batches,
        lookup,
        with_billing,
    })
}

fn prepare_batch(
    queue: queue::Queue,
    with_billing: bool,
    history: &mut HashMap<(String, String), Usage>,
    accounts: &mut Accounts<'_>,
    lookup: &mut gateway::Lookup,
    scan_failed: bool,
) -> Result<Prepared> {
    let mut incomplete = false;
    let mut rows = vec![];
    for item in queue.items.iter().filter(|item| item.selected) {
        let Some(scope) = queue.accounting.get(&item.team_id) else {
            rows.push(vec![]);
            continue;
        };
        let mut roles = scope.plan.clone();
        let mut turns: HashMap<&str, Vec<&RefreshTurn>> = HashMap::new();
        for turn in scope.turns.iter().flatten() {
            let group = turns.entry(&turn.agent_id).or_default();
            if group.is_empty() && !roles.iter().any(|r| r.agent_id == turn.agent_id) {
                roles.push(Baseline {
                    agent_id: turn.agent_id.clone(),
                    session_id: turn.session_id.clone(),
                    name: turn.name.clone(),
                    model: None,
                    planned: Counts::zero(),
                    high_usd: None,
                });
            }
            group.push(turn);
        }
        let mut lanes = vec![];
        for role in roles {
            let observed = turns.remove(role.agent_id.as_str()).unwrap_or_default();
            let mut ids = Vec::new();
            let mut actual = Counts::zero();
            let mut models = Vec::new();
            let mut found = 0;
            let mut missing_attempts = false;
            for turn in &observed {
                let Some(prior) = history.remove(&(turn.session_id.clone(), turn.turn_id.clone()))
                else {
                    incomplete |= scan_failed;
                    actual.add(&Counts::default())?;
                    continue;
                };
                found += 1;
                missing_attempts |= prior.missing_attempts;
                actual.add(&Counts {
                    calls: prior.calls,
                    attempts: prior.attempts,
                    input_tokens: prior.input_tokens,
                    output_tokens: prior.output_tokens,
                    cache_read_tokens: prior.cache_read_tokens,
                })?;
                accounts.register(lookup, Some(&turn.profile_id), &prior);
                append_models(&mut models, prior.models);
                ids.extend(prior.request_ids);
            }
            let status = if observed.is_empty() {
                if scope.turns.is_none() || item.status == "completed" {
                    actual = Counts::default();
                    "missing"
                } else {
                    "not_started"
                }
            } else if found == 0 {
                "missing"
            } else if found < observed.len() || missing_attempts {
                "partial"
            } else {
                "recorded"
            };
            lanes.push(Row {
                ids,
                lane: LaneUsage {
                    agent_id: role.agent_id,
                    name: role.name,
                    model: role.model,
                    models,
                    turns: observed.len(),
                    status,
                    planned: role.planned,
                    actual,
                    high_usd: role.high_usd,
                    matched_attempts: 0,
                    billing_attempts: 0,
                    billed_usd: None,
                    billing: if status == "not_started" {
                        "not_started"
                    } else {
                        "not_requested"
                    },
                },
            });
        }
        rows.push(lanes);
    }
    Ok(Prepared {
        queue,
        with_billing,
        incomplete,
        rows,
    })
}

impl Prepared {
    pub(super) fn signature(&self) -> Result<String> {
        let rows: Vec<_> = self
            .rows
            .iter()
            .flatten()
            .map(|r| (&r.lane, &r.ids))
            .collect();
        // The public queue deliberately skips its worker identities. Bind the
        // local counts and original IDs to those turns before collision removal.
        Ok(crate::synthesis::hash(&serde_json::to_vec(&(
            &self.queue,
            &self.queue.accounting,
            self.incomplete,
            rows,
        ))?))
    }

    pub(super) fn deduplicate(&mut self, lookup: &gateway::Lookup) {
        for row in self.rows.iter_mut().flatten() {
            row.ids.retain(|id| lookup.unique(id));
            row.lane.billing_attempts = row.ids.len();
        }
    }

    pub fn finish(self, rates: &gateway::Rates) -> Result<UsageReport> {
        let mut teams = vec![];
        let mut untracked = 0usize;
        let queue = self.queue;
        for (item, rows) in queue
            .items
            .into_iter()
            .filter(|i| i.selected)
            .zip(self.rows)
        {
            let mut lanes = vec![];
            for Row { mut lane, ids } in rows {
                if self.with_billing && lane.status != "not_started" {
                    let (status, matched, cost) = rates.reconcile(&ids, lane.actual.attempts);
                    lane.matched_attempts = matched;
                    if lane.status == "recorded" {
                        lane.billing = status;
                        lane.billed_usd = cost;
                    } else {
                        lane.billing = if matched > 0 {
                            "partial"
                        } else {
                            "unavailable"
                        };
                    }
                }
                lanes.push(lane);
            }
            let missing = if lanes.is_empty() {
                item.roles.max(1)
            } else {
                0
            };
            untracked = untracked.checked_add(missing).context(INVALID)?;
            let totals = UsageSummary::rollup(lanes.iter(), missing, item.high_usd)?;
            teams.push(TeamUsage {
                team_id: item.team_id,
                name: item.name,
                status: item.status,
                totals,
                lanes,
            });
        }
        let totals = UsageSummary::rollup(
            teams.iter().flat_map(|team| &team.lanes),
            untracked,
            queue.high_usd,
        )?;
        Ok(UsageReport {
            id: queue.id,
            workspace: queue.workspace,
            resumed_from: queue.resumed_from,
            created_at: queue.created_at,
            updated_at: queue.updated_at,
            status: queue.status,
            with_billing: self.with_billing,
            budget_usd: queue.budget_usd,
            incomplete: self.incomplete || totals.verified_roles != totals.roles,
            totals,
            teams,
        })
    }
}
