//! Non-dispatching estimates for selective updates. Reuse the same local plan,
//! including dependencies unrelated to the selected note in a given team.
mod accounts;
pub mod conversation;
mod gateway;
mod pricing;
pub mod project;
mod reference;
pub(super) mod settlement;
mod usage;

pub use gateway::official;
pub use pricing::upper_usd;
pub(crate) use pricing::{BudgetRate, ReceiptCounts, ReceiptPrices};
pub use reference::{reference_prices, refresh_reference_prices};

use super::{admin_workers, memory, preview, queue, Impact, Team};
use crate::{load_kei_config, KeiConfig, Runtime};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// Match all controller and worker candidates against a single local price
/// snapshot. The transport rechecks the actual route at dispatch time.
pub fn priced_models<'a>(
    home: &std::path::Path,
    models: impl Iterator<Item = &'a str>,
) -> HashSet<String> {
    let Some((_, catalog)) = reference::cached_catalog(home) else {
        return HashSet::new();
    };
    models
        .filter(|model| catalog.has_rate(model))
        .map(str::to_owned)
        .collect()
}

/// The local CLI can request the latest state. Interactive callers bind to the
/// exact version of the preview they have already shown.
pub enum Target {
    Inbox {
        revisions: Vec<Revision>,
    },
    Team {
        id: String,
        revision: Option<String>,
    },
    Memory {
        id: String,
        latest_updated_at: Option<String>,
        revisions: Option<Vec<Revision>>,
    },
    Selected {
        id: String,
        latest_updated_at: String,
        revisions: Vec<Revision>,
    },
    Resume {
        previous: Box<super::queue::Queue>,
        revisions: Vec<Revision>,
    },
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub team_id: String,
    pub revision: String,
}

#[derive(Serialize)]
pub struct Report {
    pub inbox: bool,
    pub workspace: String,
    pub generated_at: String,
    pub memory_id: Option<String>,
    pub latest_updated_at: Option<String>,
    pub with_billing: bool,
    pub pricing: &'static str,
    pub incomplete: bool,
    pub skipped_teams: usize,
    pub totals: Totals,
    pub teams: Vec<TeamReport>,
}

#[derive(Serialize)]
pub struct TeamReport {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub after_teams: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub memories: Vec<queue::NoteVersion>,
    pub team_id: String,
    pub name: String,
    pub revision: String,
    pub totals: Totals,
    pub lanes: Vec<Lane>,
}

#[derive(Serialize)]
pub struct Lane {
    pub agent_id: String,
    pub session_id: String,
    pub name: String,
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fallback_models: Vec<String>,
    pub previous_model: Option<String>,
    pub turn_id: String,
    pub model_changed: bool,
    pub calls: usize,
    pub attempts: usize,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub pricing: &'static str,
    pub low_usd: Option<f64>,
    pub high_usd: Option<f64>,
    pub matched_attempts: usize,
    pub billed_usd: Option<f64>,
    pub billing: &'static str,
    pub billing_attempts: usize,
}

#[derive(Serialize, Default)]
pub struct Totals {
    pub roles: usize,
    pub usage_roles: usize,
    pub calls: usize,
    pub attempts: usize,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub priced_roles: usize,
    pub low_usd: Option<f64>,
    pub high_usd: Option<f64>,
    pub billed_roles: usize,
    pub matched_attempts: usize,
    pub billed_usd: Option<f64>,
}

impl Totals {
    fn from_lanes<'a>(lanes: impl Iterator<Item = &'a Lane>) -> Self {
        let mut t = Self::default();
        let (mut low, mut high, mut billed) = (0., 0., 0.);
        for l in lanes {
            // A single unknown token count makes this column unknown. Monetary
            // subtotals, in contrast, carry an explicit role coverage count.
            let sum = |previous: Option<u64>, value: Option<u64>| {
                if t.roles == 0 {
                    value
                } else {
                    previous?.checked_add(value?)
                }
            };
            t.input_tokens = sum(t.input_tokens, l.input_tokens);
            t.output_tokens = sum(t.output_tokens, l.output_tokens);
            t.cache_read_tokens = sum(t.cache_read_tokens, l.cache_read_tokens);
            t.roles += 1;
            t.usage_roles += usize::from(l.attempts > 0);
            t.calls += l.calls;
            t.attempts += l.attempts;
            t.matched_attempts += l.matched_attempts;
            if let (Some(a), Some(b)) = (l.low_usd, l.high_usd) {
                t.priced_roles += 1;
                low += a;
                high += b;
            }
            if let Some(cost) = l.billed_usd {
                t.billed_roles += 1;
                billed += cost;
            }
        }
        if t.priced_roles > 0 && high.is_finite() {
            t.low_usd = Some(low);
            t.high_usd = Some(high);
        }
        t.billed_usd = (t.billed_roles > 0 && billed.is_finite()).then_some(billed);
        t
    }
}

#[derive(PartialEq)]
struct Role {
    id: String,
    name: String,
    session_turn: (String, String),
    profile: String,
    model: Option<String>,
    // (configured profile, upstream model). Only the model goes on the wire.
    backups: Vec<(String, String)>,
    official: Option<bool>,
}

#[derive(PartialEq)]
struct TeamPlan {
    publishers: Vec<(String, String, String)>,
    memories: Vec<queue::NoteVersion>,
    id: String,
    name: String,
    revision: String,
    roles: Vec<Role>,
}

fn team_plan(team: &Team, impact: &Impact, config: Option<&KeiConfig>) -> Result<TeamPlan> {
    let mut roles = vec![];
    let mut publishers = std::collections::BTreeSet::new();
    for id in impact.waves.iter().flatten() {
        let agent = admin_workers(team)
            .find(|a| &a.id == id)
            .context("请重新核对角色")?;
        let planned = impact
            .lanes
            .iter()
            .find(|l| &l.agent_id == id && l.session_id == agent.session_id)
            .context("缺少可核对的交付角色")?;
        let turn = planned
            .published_turn
            .clone()
            .context("缺少可核对的交付轮次")?;
        for source in planned
            .reasons
            .iter()
            .filter(|r| r.target.is_some())
            .flat_map(|r| &r.via_results)
        {
            if source.team_id != team.id {
                publishers.insert((
                    source.team_id.clone(),
                    source.agent_id.clone(),
                    source.session_id.clone(),
                ));
            }
        }
        let mut backups = Vec::new();
        let selected = config.and_then(|kei| {
            let p = kei.profile(&agent.profile_id).ok()?;
            backups = p
                .direct_backups(kei)
                .into_iter()
                .map(|p| (p.id.clone(), p.effective_model()))
                .collect();
            Some((
                p.effective_model(),
                gateway::official(&p.effective_url(kei)),
            ))
        });
        let (model, official) = selected.unzip();
        roles.push(Role {
            id: id.clone(),
            name: agent.name.clone(),
            session_turn: (agent.session_id.clone(), turn),
            profile: agent.profile_id.clone(),
            model: model.filter(|m| !m.is_empty()),
            backups,
            official,
        });
    }
    Ok(TeamPlan {
        publishers: publishers.into_iter().collect(),
        memories: Vec::new(),
        id: team.id.clone(),
        name: team.name.clone(),
        revision: impact.revision.clone(),
        roles,
    })
}

#[derive(Default, PartialEq)]
struct Plan {
    inbox: bool,
    note: Option<(String, String)>,
    skipped: usize,
    incomplete: bool,
    teams: Vec<TeamPlan>,
}

const CHANGED: &str = "交付、记忆或模型已变化，请重新检查后再预估";

fn plan(rt: &Runtime, target: &Target, config: Option<&KeiConfig>) -> Result<Plan> {
    let mut plan = Plan::default();
    match target {
        Target::Inbox { revisions } => {
            queue::validate_selection(revisions)?;
            plan.inbox = true;
            for requested in revisions {
                let team = rt.teams.read(&requested.team_id)?;
                let (impact, memories, partial) =
                    queue::inbox::inspect(rt, &team, &requested.revision)?;
                let mut row = team_plan(&team, &impact, config)?;
                row.memories = memories;
                plan.incomplete |= partial;
                plan.teams.push(row);
            }
        }
        Target::Team { id, revision } => {
            let team = rt.teams.read(id)?;
            let impact = preview(rt, &team)?;
            ensure!(
                revision.as_ref().is_none_or(|v| v == &impact.revision),
                CHANGED
            );
            if let Some(reason) = impact.blocked {
                anyhow::bail!("{reason}")
            }
            plan.teams.push(team_plan(&team, &impact, config)?);
        }
        Target::Memory {
            id,
            latest_updated_at,
            revisions,
        } => {
            let report = memory::scan(rt, id, |team, impact, summary| {
                if summary.archived
                    || summary.blocked.is_some()
                    || !summary.lanes.iter().any(|l| l.status == "affected")
                {
                    plan.skipped += 1;
                    return;
                }
                match team_plan(team, impact, config) {
                    Ok(row) => plan.teams.push(row),
                    Err(_) => {
                        plan.incomplete = true;
                        plan.skipped += 1;
                    }
                }
            })?;
            ensure!(
                latest_updated_at
                    .as_ref()
                    .is_none_or(|v| v == &report.latest_updated_at),
                CHANGED
            );
            if let Some(expected) = revisions {
                let wanted: HashMap<_, _> =
                    expected.iter().map(|r| (&r.team_id, &r.revision)).collect();
                ensure!(
                    wanted.len() == expected.len()
                        && wanted.len() == plan.teams.len()
                        && plan
                            .teams
                            .iter()
                            .all(|t| wanted.get(&t.id) == Some(&&t.revision)),
                    CHANGED
                );
            }
            plan.note = Some((report.id, report.latest_updated_at));
            plan.incomplete |= report.incomplete;
            plan.teams
                .sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        }
        Target::Resume {
            previous,
            revisions,
        } => {
            queue::validate_selection(revisions)?;
            plan.inbox = previous.inbox;
            if !previous.inbox {
                plan.note = Some((
                    previous.memory_id.clone(),
                    previous.latest_updated_at.clone(),
                ));
            }
            for requested in revisions {
                let item = previous
                    .items
                    .iter()
                    .find(|i| i.team_id == requested.team_id)
                    .context(CHANGED)?;
                let (team, impact, _) = super::queue::inspect(rt, previous, item)?;
                ensure!(impact.revision == requested.revision, CHANGED);
                let mut row = team_plan(&team, &impact, config)?;
                row.memories = item.memories.clone();
                plan.teams.push(row);
            }
            if let Some((id, stamp)) = &plan.note {
                ensure!(
                    memory::timestamp(rt.project_memory.delivery_head(id)?.1) == *stamp,
                    CHANGED
                );
            }
        }
        // A queue may select a subset. Read only those teams in the confirmed
        // order, and prove each one still depends on this specific note.
        Target::Selected {
            id,
            latest_updated_at,
            revisions,
        } => {
            let head = rt.project_memory.delivery_head(id)?;
            ensure!(memory::timestamp(head.1) == *latest_updated_at, CHANGED);
            let mut seen = HashSet::new();
            ensure!(!revisions.is_empty(), "请先选择要更新的团队");
            for selected in revisions {
                ensure!(seen.insert(&selected.team_id), "同一团队只能选择一次");
                let team = rt.teams.read(&selected.team_id)?;
                let (impact, _) = super::preview_for(rt, &team, Some(id))?;
                let impact = impact.context(CHANGED)?;
                ensure!(
                    impact.revision == selected.revision && impact.blocked.is_none(),
                    CHANGED
                );
                let summary = memory::summarize(&team, &impact, id)?.context(CHANGED)?;
                ensure!(
                    summary.lanes.iter().any(|l| l.status == "affected"),
                    CHANGED
                );
                plan.teams.push(team_plan(&team, &impact, config)?);
            }
            ensure!(rt.project_memory.delivery_head(id)? == head, CHANGED);
            plan.note = Some((id.clone(), latest_updated_at.clone()));
        }
    }
    if plan.inbox {
        queue::inbox::check_notes(rt, plan.teams.iter().flat_map(|team| &team.memories))?;
    }
    Ok(plan)
}

type History = HashMap<(String, String), usage::Usage>;

fn prepare(
    rt: &Runtime,
    target: &Target,
    billing: bool,
) -> Result<(Plan, History, bool, gateway::Lookup)> {
    let config = load_kei_config(&rt.outer_home, &rt.config.kei).ok();
    let plan = plan(rt, target, config.as_ref())?;
    let roles = plan.teams.iter().flat_map(|t| &t.roles);
    let targets: Vec<_> = roles.clone().map(|r| r.session_turn.clone()).collect();
    ensure!(
        targets.iter().collect::<HashSet<_>>().len() == targets.len(),
        "多条交付重复使用同一会话轮次，请核对后再试"
    );
    let (mut history, incomplete) = usage::collect(rt, &targets);
    let mut lookup = gateway::Lookup::default();
    let mut credentials = HashMap::new();
    for role in roles {
        let Some(prior) = history.get(&role.session_turn) else {
            continue;
        };
        let eligible = role.official == Some(true) && role.model.is_some();
        lookup.catalog |= eligible && prior.attempts > 0;
        if !eligible || !billing || prior.request_ids.is_empty() {
            lookup.add(&prior.request_ids, None);
            continue;
        }
        for id in &prior.request_ids {
            let route = match prior.backup_requests.get(id) {
                Some(model) => role
                    .backups
                    .iter()
                    .find(|(_, name)| name == model)
                    .map(|(profile, name)| (profile, name)),
                None => role.model.as_ref().map(|model| (&role.profile, model)),
            };
            let key = route.and_then(|(profile, model)| {
                credentials
                    .entry((profile, model))
                    .or_insert_with(|| {
                        let kei = config.as_ref()?;
                        let current = kei
                            .profile(profile)
                            .ok()?
                            .resolve_single(kei, &rt.llm.config(), &rt.outer_home)
                            .ok()?;
                        (gateway::official(&current.base_url) && &current.model == model)
                            .then_some(current.api_key)
                    })
                    .clone()
            });
            lookup.add(std::slice::from_ref(id), key);
        }
    }
    for prior in history.values_mut() {
        prior.request_ids.retain(|id| lookup.unique(id));
    }
    let incomplete = incomplete || history.values().any(|row| row.missing_attempts);
    Ok((plan, history, incomplete, lookup))
}

fn lane(role: Role, prior: usage::Usage, rates: &gateway::Rates, billing: bool) -> Lane {
    let fallback_models: Vec<_> = role.backups.into_iter().map(|(_, model)| model).collect();
    let (pricing, low_usd, high_usd) = match (role.official, &role.model, &rates.catalog) {
        _ if prior.attempts == 0 => ("no_receipts", None, None),
        _ if prior.missing_attempts => ("incomplete_usage", None, None),
        (Some(false), _, _) => ("not_kei", None, None),
        (Some(true), Some(model), Some(catalog)) => {
            catalog.quote_routes(model, &fallback_models, &prior)
        }
        (_, None, _) => ("unknown_model", None, None),
        _ => ("unavailable", None, None),
    };
    let eligible = role.official == Some(true) && role.model.is_some();
    let billing_attempts = if eligible { prior.request_ids.len() } else { 0 };
    let (billing, matched_attempts, billed_usd) = if !billing {
        ("not_requested", 0, None)
    } else if !eligible || prior.missing_attempts {
        ("unavailable", 0, None)
    } else {
        rates.reconcile(&prior.request_ids, prior.attempts)
    };
    Lane {
        agent_id: role.id,
        session_id: role.session_turn.0,
        turn_id: role.session_turn.1,
        name: role.name,
        model_changed: matches!((&role.model,&prior.previous_model),(Some(a),Some(b)) if a!=b),
        model: role.model,
        fallback_models,
        previous_model: prior.previous_model,
        calls: prior.calls,
        attempts: prior.attempts,
        input_tokens: prior.input_tokens,
        output_tokens: prior.output_tokens,
        cache_read_tokens: prior.cache_read_tokens,
        pricing,
        low_usd,
        high_usd,
        billing,
        billing_attempts,
        matched_attempts,
        billed_usd,
    }
}

pub async fn run(runtime: Arc<Runtime>, target: Target, with_billing: bool) -> Result<Report> {
    let rt = runtime.clone();
    let (target, (planned, mut history, incomplete, lookup)) =
        tokio::task::spawn_blocking(move || {
            prepare(&rt, &target, with_billing).map(|prepared| (target, prepared))
        })
        .await??;
    let catalog = lookup.catalog;
    let rates = if lookup.needed() {
        let requested_at = chrono::Utc::now();
        let rates = lookup.fetch().await;
        // No team locks across the network. Reject stale results even when
        // only the set of other affected teams changed while we were waiting.
        let rt = runtime.clone();
        let (latest, rates) = tokio::task::spawn_blocking(move || {
            if let Some(public) = rates.catalog.as_ref() {
                // A cache write failure does not invalidate a live quote.
                let _ = reference::store(&rt.outer_home, requested_at, public);
            }
            let config = load_kei_config(&rt.outer_home, &rt.config.kei).ok();
            plan(&rt, &target, config.as_ref()).map(|latest| (latest, rates))
        })
        .await??;
        ensure!(latest == planned, CHANGED);
        rates
    } else {
        gateway::Rates::default()
    };
    // Only wait for the original publisher if the user selected that team
    // and this exact worker session is actually included in its refresh.
    let publishing: HashSet<_> = planned
        .teams
        .iter()
        .flat_map(|team| {
            team.roles.iter().map(move |role| {
                (
                    team.id.clone(),
                    role.id.clone(),
                    role.session_turn.0.clone(),
                )
            })
        })
        .collect();
    let mut teams = Vec::new();
    for team in planned.teams {
        let mut after_teams = team
            .publishers
            .into_iter()
            .filter(|source| publishing.contains(source))
            .map(|(team, _, _)| team)
            .collect::<Vec<_>>();
        after_teams.dedup();
        let lanes: Vec<_> = team
            .roles
            .into_iter()
            .map(|role| {
                let prior = history.remove(&role.session_turn).unwrap_or_default();
                lane(role, prior, &rates, with_billing)
            })
            .collect();
        teams.push(TeamReport {
            after_teams,
            memories: team.memories,
            team_id: team.id,
            name: team.name,
            revision: team.revision,
            totals: Totals::from_lanes(lanes.iter()),
            lanes,
        });
    }
    let (memory_id, latest_updated_at) = planned.note.unzip();
    Ok(Report {
        inbox: planned.inbox,
        workspace: runtime.workspace_root.to_string_lossy().into_owned(),
        generated_at: chrono::Utc::now().to_rfc3339(),
        memory_id,
        latest_updated_at,
        with_billing,
        pricing: if !catalog {
            "not_needed"
        } else if rates.catalog.is_some() {
            "ready"
        } else {
            "unavailable"
        },
        incomplete: planned.incomplete || incomplete,
        skipped_teams: planned.skipped,
        totals: Totals::from_lanes(teams.iter().flat_map(|t| &t.lanes)),
        teams,
    })
}

#[cfg(test)]
pub(crate) fn store_fixture_prices(
    home: &std::path::Path,
    at: chrono::DateTime<chrono::Utc>,
    response: serde_json::Value,
) {
    let catalog = pricing::parse(&serde_json::to_vec(&response).unwrap()).unwrap();
    reference::store(home, at, &catalog).unwrap();
}
