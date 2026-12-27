//! Local selection for newly generated roles. Exact profile assignments
//! always win. Only aggregate measurements enter the controller request.
use super::{CatalogProfile, PlannedAgent};
use anyhow::{Context, Result};
use aris_core::{
    harness::{ModelChoice, SelectionMode, SelectionReason as Reason},
    model_evidence::{self, Collaboration, CoworkGroup, Evidence, Partner, Quality},
    synthesis::impact::estimate,
    KeiConfig, Runtime,
};
use aris_llm::{KeiHealth, KeiHealthSnapshot, KeiHealthState, LlmConfig};
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

mod batch;
mod quota;
pub(super) use batch::Batch;

#[cfg(test)]
mod tests;

pub(super) const AUTO: &str = "@auto";
pub(super) const GUIDE: &str = r#"For each new role, honor explicit user choices. Use profile_id "@auto" to let ARIS choose locally by role when profiles are interchangeable. Prefer it for ordinary work with comparable capabilities. For specialized capabilities, independent model checks, or a specific requested model use its exact catalog id. A fixed_profile_id always overrides automatic choice. Existing roles retain their bindings. Use a vision-enabled profile when reading images directly.
Set requires_vision=true only for direct image inspection. For @auto roles ARIS checks vision, availability and comparable outcomes, considers the current budget and Key capacity, then project delivery feedback, latency and price. ARIS balances equally suitable routes against project requests still running at dispatch and independent roles at the same dependency depth. Express real dependencies, and leave interchangeable choices on @auto.
Profile quality counts explicit user ratings (adopted, revise) by category. Let @auto compare adoption rates among models with at least three ratings each. Leave new models eligible. A rating refers to a past delivery and never requests more work.
For roles that consume other workers' results, declare exactly the direct dependencies. ARIS can locally match downstream @auto roles using project ratings, whole-turn duration and estimated cost on comparable handoffs. Do not add dependencies to obtain a model preference.
Profile history summarizes this project's worker outcomes by category. completed counts finished turns, verified counts those with recorded verification, median_ms measures model time per request. median_tokens and median_requests measure whole completed turns, including retries. Use these to allow for follow-ups on multi-step tasks. These are operational signals, not content ratings. recommended_for gives local suggestions before applying the current budget or workload. Missing evidence is unknown. reference_usd compares one uncached request with 10000 input and 2000 output tokens at the highest listed group rate, never actual spend. Prefer comparable healthy profiles over cooldown or probing. Keep internal metrics out of the final answer unless requested."#;
const KINDS: [&str; 7] = [
    "coding", "research", "writing", "review", "analysis", "media", "general",
];

#[derive(Default, Clone, Serialize)]
pub(super) struct Signals {
    // Only attached to the submission-time working copy. Neither the grouping
    // nor the remaining Key cap is part of the controller's catalog.
    #[serde(skip)]
    pub(super) allowance: Option<aris_core::kei_balance::Allowance>,
    #[serde(skip)]
    pub(super) route: Option<aris_core::project_budget::RouteLoad>,
    #[serde(skip)]
    pub(super) official: bool,
    #[serde(skip)]
    pub(super) preferred: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) vision: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    history: BTreeMap<String, Evidence>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    quality: BTreeMap<String, Quality>,
    // Matched after upstream profiles are known. The full history of
    // combinations stays local, including on planning retries.
    #[serde(skip)]
    collaborations: Vec<Collaboration>,
    // Co-work is an independent choice made at invitation time. These
    // figures are for the local settings panel, never for the controller.
    #[serde(skip)]
    cowork: Vec<CoworkGroup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reference_usd: Option<f64>,
    #[serde(skip)]
    pub(super) health: Option<KeiHealth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) availability: Option<KeiHealthState>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    recommended_for: Vec<&'static str>,
}

pub(super) fn catalog(
    rt: &Runtime,
    gateway: &KeiConfig,
    defaults: &LlmConfig,
) -> Vec<(CatalogProfile, LlmConfig)> {
    let health = KeiHealthSnapshot::read(&rt.outer_home);
    gateway
        .profiles
        .iter()
        .filter_map(|profile| {
            let config = profile.resolve(gateway, defaults, &rt.outer_home).ok()?;
            let state = health.lookup(&config);
            let signals = Signals {
                official: estimate::official(&config.base_url),
                preferred: defaults.model == config.model
                    && defaults.base_url == config.base_url
                    && defaults.api_key == config.api_key,
                vision: profile.vision,
                availability: state.as_ref().map(|h| h.state),
                health: state,
                ..Signals::default()
            };
            Some((
                CatalogProfile {
                    id: profile.id.clone(),
                    name: profile.name.clone(),
                    family: profile.family.id().into(),
                    model: config.model.clone(),
                    signals,
                },
                config,
            ))
        })
        .collect()
}

pub(super) fn apply_prices(rt: &Runtime, profiles: &mut [CatalogProfile]) {
    let names = profiles
        .iter()
        .filter(|p| p.signals.official)
        .map(|p| p.model.clone())
        .collect::<Vec<_>>();
    let prices = if names.is_empty() {
        Default::default()
    } else {
        estimate::reference_prices(&rt.outer_home, &names)
    };
    for p in &mut *profiles {
        if p.signals.official {
            p.signals.reference_usd = prices.get(&p.model).copied();
        }
        if !official_price(&p.signals) {
            p.signals.collaborations.iter_mut().for_each(clear_cost);
            clear_assistance_cost(&mut p.signals.cowork);
        }
    }
}

fn fill(rt: &Runtime, profiles: &mut [CatalogProfile]) {
    let sampled_at = chrono::Utc::now();
    let history = if model_evidence::enabled(rt) {
        model_evidence::collect(rt)
    } else {
        Default::default()
    };
    apply_prices(rt, profiles);
    for p in &mut *profiles {
        for kind in KINDS {
            if let Some(row) = history.get(&(p.model.clone(), kind.into())) {
                p.signals.history.insert(kind.into(), row.clone());
            }
        }
    }
    if !refresh_history(rt, sampled_at, profiles) {
        suggest(profiles);
    }
}

// Feedback can change while the planner is waiting on a balance check or
// controller response. Replace all categories so withdrawals take effect too.
fn replace_quality(
    profiles: &mut [CatalogProfile],
    ratings: &BTreeMap<(String, String), Quality>,
) -> bool {
    let mut changed = false;
    for p in &mut *profiles {
        let quality = KINDS
            .into_iter()
            .filter_map(|kind| {
                let q = ratings.get(&(p.model.clone(), kind.into()))?;
                (q.adopted > 0 || q.revise > 0).then(|| (kind.into(), *q))
            })
            .collect::<BTreeMap<_, _>>();
        if quality != p.signals.quality {
            p.signals.quality = quality;
            changed = true;
        }
    }
    if changed {
        suggest(profiles);
    }
    changed
}

pub(super) fn refresh_history(
    rt: &Runtime,
    sampled_at: chrono::DateTime<chrono::Utc>,
    profiles: &mut [CatalogProfile],
) -> bool {
    if !model_evidence::enabled(rt) {
        return withdraw_history(profiles);
    }
    let ratings = model_evidence::feedback::summary(rt);
    if !model_evidence::still_current(rt, sampled_at) {
        return withdraw_history(profiles);
    }
    for p in &mut *profiles {
        p.signals.collaborations = ratings
            .collaborations
            .get(&p.model)
            .cloned()
            .unwrap_or_default();
        p.signals.cowork = ratings.cowork.get(&p.model).cloned().unwrap_or_default();
        if !p.signals.official {
            p.signals.collaborations.iter_mut().for_each(clear_cost);
            clear_assistance_cost(&mut p.signals.cowork);
        }
    }
    replace_quality(profiles, &ratings.individual)
}

pub(super) fn withdraw_history(profiles: &mut [CatalogProfile]) -> bool {
    if profiles.iter().all(|p| {
        p.signals.history.is_empty()
            && p.signals.quality.is_empty()
            && p.signals.collaborations.is_empty()
            && p.signals.cowork.is_empty()
    }) {
        return false;
    }
    for p in &mut *profiles {
        p.signals.history.clear();
        p.signals.quality.clear();
        p.signals.collaborations.clear();
        p.signals.cowork.clear();
    }
    suggest(profiles);
    true
}

fn suggest(profiles: &mut [CatalogProfile]) {
    for p in &mut *profiles {
        p.signals.recommended_for.clear();
    }
    for kind in KINDS {
        if let Some((
            index,
            Reason::Health | Reason::Outcome | Reason::Quality | Reason::Time | Reason::Price,
        )) = recommend(profiles, kind)
        {
            profiles[index].signals.recommended_for.push(kind);
        }
    }
}

pub(super) async fn enrich(
    rt: &Arc<Runtime>,
    mut profiles: Vec<CatalogProfile>,
) -> Result<Vec<CatalogProfile>> {
    let runtime = rt.clone();
    Ok(tokio::task::spawn_blocking(move || {
        fill(&runtime, &mut profiles);
        profiles
    })
    .await?)
}

pub(crate) async fn report(rt: Arc<Runtime>, refresh: bool) -> Result<Value> {
    if refresh {
        estimate::refresh_reference_prices(rt.outer_home.clone()).await?;
    }
    tokio::task::spawn_blocking(move || {
        let mut profiles: Vec<_> = super::configured_catalog(&rt)?
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        fill(&rt, &mut profiles);
        let mut rows = BTreeMap::new();
        for p in profiles {
            let mut value = json!({"model":p.model,"history":p.signals.history});
            if !p.signals.quality.is_empty() {
                value["quality"] = json!(p.signals.quality);
            }
            if !p.signals.collaborations.is_empty() {
                value["collaborations"] = json!(p.signals.collaborations);
            }
            if !p.signals.cowork.is_empty() {
                value["cowork"] = json!(p.signals.cowork);
            }
            if let Some(price) = p.signals.reference_usd {
                value["reference_usd"] = json!(price);
            }
            if let Some(status) = p.signals.health {
                value["health"] = json!(status);
            }
            rows.insert(p.id, value);
        }
        let workflows = model_evidence::feedback::workflows(&rt);
        Ok(json!({"profiles":rows, "workspace":rt.workspace_root, "learning_enabled":model_evidence::enabled(&rt),
            "workflows":workflows}))
    })
    .await?
}

// Use three comparable turns before ranking by outcomes. Smooth completion
// toward 2/3 and give a smaller bonus for explicitly verified completions.
// Missing data stays neutral. Never infer a model's abilities from its name.
fn reliability(row: Option<&Evidence>) -> f64 {
    let Some(r) = row.filter(|r| r.turns >= 3) else {
        return 2.0 / 3.0;
    };
    (r.completed as f64 + 2. + 0.10 * r.verified.min(r.completed) as f64) / (r.turns as f64 + 3.)
}

// Record the step that actually decided the selection. A tie broken by
// configuration or profile order is never presented as a measured advantage.
fn recommend(profiles: &[CatalogProfile], kind: &str) -> Option<(usize, Reason)> {
    rank(profiles, kind, false, None, None, &Default::default(), &[])
}

// Hard requirements, comparable outcomes and the user's budget take
// precedence over the provider's per-Key capacity estimate.
fn contenders(
    profiles: &[CatalogProfile],
    kind: &str,
    vision: bool,
    budget: Option<aris_core::harness::budget::BudgetFit>,
) -> Option<(Vec<usize>, Reason)> {
    let mut pool: Vec<_> = (0..profiles.len())
        .filter(|&i| !vision || profiles[i].signals.vision)
        .collect();
    if pool.is_empty() {
        return None;
    }
    if profiles.len() == 1 {
        return Some((pool, Reason::Only));
    }
    if pool.len() == 1 {
        return Some((pool, Reason::Vision));
    }
    let available = |i: usize| {
        !matches!(
            profiles[i].signals.availability,
            Some(KeiHealthState::Cooldown | KeiHealthState::Probing)
        )
    };
    if pool.iter().any(|&i| available(i)) {
        pool.retain(|&i| available(i));
        if pool.len() == 1 {
            return Some((pool, Reason::Health));
        }
    }
    let evidence = |i: usize| profiles[i].signals.history.get(kind);
    let score = |i: usize| reliability(evidence(i));
    let best = pool.iter().map(|&i| score(i)).reduce(f64::max)?;
    pool.retain(|&i| score(i) + 0.05 + f64::EPSILON >= best);
    if pool.len() == 1 {
        return Some((pool, Reason::Outcome));
    }
    if let Some(balance) = budget {
        batch::prefer_fit(&mut pool, profiles, kind, balance);
    }
    Some((pool, Reason::Budget))
}

fn matching<'a>(signals: &'a Signals, kind: &str, inputs: &[Partner]) -> Option<&'a Collaboration> {
    if inputs.is_empty() {
        return None;
    }
    signals
        .collaborations
        .iter()
        .find(|row| row.category == kind && row.inputs == inputs)
}

// One requested model can have multiple profiles. Only a KEI route with
// current public prices may display or compare a KEI whole-turn estimate.
fn official_price(signals: &Signals) -> bool {
    signals.official
        && signals
            .reference_usd
            .is_some_and(|v| v.is_finite() && v >= 0.)
}

fn clear_assistance_cost(groups: &mut [CoworkGroup]) {
    for group in groups {
        if let Some(effort) = &mut group.efficiency {
            effort.median_cost_microusd = None;
        }
    }
}

fn clear_cost(row: &mut Collaboration) {
    if let Some(effort) = &mut row.efficiency {
        effort.median_cost_microusd = None;
    }
}

/// Return the last comparable whole-turn metric. A tie on that metric
/// skips its single-request counterpart, even if the candidate set did
/// not shrink. Only the caller may credit a unique winner with the reason.
fn prefer_efficiency<'a>(
    pool: &mut Vec<usize>,
    profiles: &[CatalogProfile],
    matching_row: impl Fn(usize) -> Option<&'a Collaboration>,
) -> Option<Reason> {
    let first = *pool.first()?;
    if pool
        .iter()
        .all(|&i| profiles[i].model == profiles[first].model)
    {
        return None;
    }
    let mut samples = BTreeMap::new();
    let mut fastest = u64::MAX;
    for &i in pool.iter() {
        let row = matching_row(i)?;
        let sample = row.efficiency?;
        if sample.samples < 3
            || sample.samples > row.adopted.checked_add(row.revise)?
            || sample.median_ms == 0
            || sample.median_requests == 0
        {
            return None;
        }
        fastest = fastest.min(sample.median_ms);
        samples.insert(i, sample);
    }
    pool.retain(|i| samples[i].median_ms <= fastest.saturating_add(fastest / 5));
    if pool.len() == 1
        || !pool.iter().all(|&i| {
            official_price(&profiles[i].signals) && samples[&i].median_cost_microusd.is_some()
        })
    {
        return Some(Reason::PartnerTime);
    }
    let cheapest = pool
        .iter()
        .filter_map(|i| samples[i].median_cost_microusd)
        .min()?;
    pool.retain(|i| samples[i].median_cost_microusd == Some(cheapest));
    Some(Reason::PartnerCost)
}

pub(super) fn adoption(q: Quality) -> Option<f64> {
    let total = q.adopted.checked_add(q.revise)?;
    (total >= 3).then(|| q.adopted as f64 / total as f64)
}

pub(super) fn tied(rate: f64, best: f64) -> bool {
    rate + 0.10 + f64::EPSILON >= best
}

// A single sufficiently rated model cannot displace an unmeasured one.
// Use the same minimum and tie band for both views of the user's ratings.
fn prefer_rated(pool: &mut Vec<usize>, counts: impl Fn(usize) -> Option<Quality>) {
    let rate = |i| counts(i).and_then(adoption);
    if let Some(best) = pool.iter().filter_map(|&i| rate(i)).reduce(f64::max) {
        pool.retain(|&i| rate(i).is_none_or(|r| tied(r, best)));
    }
}

fn rank(
    profiles: &[CatalogProfile],
    kind: &str,
    vision: bool,
    budget: Option<aris_core::harness::budget::BudgetFit>,
    usage: Option<&quota::Ledger>,
    load: &batch::Cohort,
    inputs: &[Partner],
) -> Option<(usize, Reason)> {
    let (mut pool, reason) = contenders(profiles, kind, vision, budget)?;
    if pool.len() == 1 {
        return Some((pool[0], reason));
    }
    if let Some(usage) = usage {
        usage.prefer_fit(&mut pool, profiles, kind);
        if pool.len() == 1 {
            return Some((pool[0], Reason::KeyQuota));
        }
    }
    // Prefer evidence for this exact input set, then fall back to the
    // broader category among remaining candidates. Never add both scores.
    if usage.is_some() && !inputs.is_empty() {
        prefer_rated(&mut pool, |i| {
            let row = matching(&profiles[i].signals, kind, inputs)?;
            Some(Quality {
                adopted: row.adopted,
                revise: row.revise,
            })
        });
        if pool.len() == 1 {
            return Some((pool[0], Reason::Collaboration));
        }
    }
    prefer_rated(&mut pool, |i| {
        profiles[i].signals.quality.get(kind).copied()
    });
    if pool.len() == 1 {
        return Some((pool[0], Reason::Quality));
    }
    let whole = if usage.is_some() && !inputs.is_empty() {
        prefer_efficiency(&mut pool, profiles, |i| {
            matching(&profiles[i].signals, kind, inputs)
        })
    } else {
        None
    };
    if pool.len() == 1 {
        return Some((pool[0], whole?));
    }
    if let Some(reason) = prefer_requests(&mut pool, profiles, kind, whole) {
        return Some((pool[0], reason));
    }
    let load_reason = load.prefer_light(&mut pool, profiles, usage.is_some());
    if pool.len() == 1 {
        return Some((pool[0], load_reason));
    }
    if let Some(&i) = pool.iter().find(|&&i| profiles[i].signals.preferred) {
        Some((i, Reason::Default))
    } else {
        Some((*pool.first()?, Reason::Order))
    }
}

// A comparable whole-turn metric replaces, rather than supplements, the
// corresponding request metric. Batch preselection uses the same tie rules.
fn prefer_requests(
    pool: &mut Vec<usize>,
    profiles: &[CatalogProfile],
    kind: &str,
    whole: Option<Reason>,
) -> Option<Reason> {
    let evidence = |i: usize| profiles[i].signals.history.get(kind);
    // Speed is comparable only if everyone in the remaining group has
    // enough data. Within 20% of the fastest, prefer lower public cost.
    let time = |i: usize| {
        evidence(i)
            .filter(|r| r.turns >= 3)
            .and_then(|r| r.median_ms)
    };
    if whole.is_none() && pool.iter().all(|&i| time(i).is_some()) {
        let fastest = pool.iter().filter_map(|&i| time(i)).min()?;
        pool.retain(|&i| time(i).is_some_and(|v| v <= fastest.saturating_add(fastest / 5)));
        if pool.len() == 1 {
            return Some(Reason::Time);
        }
    }
    let price = |i: usize| {
        profiles[i]
            .signals
            .reference_usd
            .filter(|v| v.is_finite() && *v >= 0.)
    };
    if whole != Some(Reason::PartnerCost) && pool.iter().all(|&i| price(i).is_some()) {
        let lowest = pool.iter().filter_map(|&i| price(i)).reduce(f64::min)?;
        pool.retain(|&i| price(i) == Some(lowest));
        if pool.len() == 1 {
            return Some(Reason::Price);
        }
    }
    None
}

#[cfg(test)]
fn choose(
    agent: &PlannedAgent,
    catalog: &[CatalogProfile],
    fixed: Option<&str>,
) -> Result<ModelChoice> {
    Batch::new(std::slice::from_ref(agent), &[], &[], catalog, None).choose(agent, catalog, fixed)
}

fn select(
    agent: &PlannedAgent,
    catalog: &[CatalogProfile],
    fixed: Option<&str>,
    budget_fit: Option<aris_core::harness::budget::BudgetFit>,
    quota: &quota::Ledger,
    load: &batch::Cohort,
    inputs: &[Partner],
) -> Result<ModelChoice> {
    let kind = model_evidence::category(&agent.role, &agent.prompt);
    // Explicit choices already count against the Key. Comparing that role
    // again would reserve it twice and manufacture a spurious suggestion.
    let automatic = agent.profile_id == AUTO && fixed.is_none();
    let (index, reason) = rank(
        catalog,
        kind,
        agent.requires_vision,
        budget_fit,
        automatic.then_some(quota),
        load,
        inputs,
    )
    .context(if agent.requires_vision {
        "没有可读取图片的模型，请在 KEI 模型设置中检查视觉能力"
    } else {
        "No available model profile"
    })?;
    let informed = matches!(
        reason,
        Reason::Health
            | Reason::Outcome
            | Reason::Quality
            | Reason::Time
            | Reason::Price
            | Reason::Budget
    );
    let recommended = &catalog[index];
    let (selected, mode) = if automatic {
        (recommended, SelectionMode::Auto)
    } else {
        let exact = catalog
            .iter()
            .find(|p| p.id == agent.profile_id)
            .context("Unknown model profile")?;
        anyhow::ensure!(
            !agent.requires_vision || exact.signals.vision,
            "角色 {} 需要直接读取图片，指定模型未启用视觉能力",
            agent.name
        );
        (
            exact,
            if fixed.is_some() {
                SelectionMode::Fixed
            } else {
                SelectionMode::Admin
            },
        )
    };
    let signals = &selected.signals;
    let mut collaboration = matching(signals, kind, inputs).cloned();
    if !official_price(signals) {
        if let Some(row) = &mut collaboration {
            clear_cost(row);
        }
    }
    Ok(ModelChoice {
        profile_id: selected.id.clone(),
        model: selected.model.clone(),
        mode,
        reason: (mode == SelectionMode::Auto).then_some(reason),
        category: kind.into(),
        requires_vision: agent.requires_vision,
        budget_fit,
        key_fit: None,
        route_load: None,
        history: signals.history.get(kind).cloned(),
        quality: signals.quality.get(kind).copied(),
        collaboration,
        reference_usd: signals.reference_usd,
        health: signals.health.clone(),
        suggested_model: (informed
            && mode == SelectionMode::Admin
            && selected.model != recommended.model)
            .then(|| recommended.model.clone()),
    })
}
