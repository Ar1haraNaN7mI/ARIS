use super::super::{
    accounts::{model_label, Accounts},
    reference,
};
use super::{
    roster::{Owner, Roster},
    *,
};
use aris_llm::AttemptRoute;
use chrono::NaiveDate;
use sha2::{Digest, Sha256};
use std::collections::{btree_map::Entry, HashMap, HashSet};

type Key = (String, u32);
type Source = (Option<String>, String);
const UNKNOWN: &str = "未记录请求模型";

// Private evidence only. Never serialize this structure into the API response.
// In particular a provider's request_id is not a KEI billing reference.
#[derive(PartialEq, Serialize)]
pub(super) struct Observation {
    pub source: Source,
    pub date: NaiveDate,
    pub model: String,
    pub reported: Option<String>,
    pub status: AttemptStatus,
    pub retry: bool,
    pub elapsed_ms: u64,
    pub tokens: Option<(u64, u64)>,
    pub cache: Option<u64>,
    pub price: Option<(f64, f64)>,
    pub invoice: Option<String>,
    profile: Option<String>,
    pub backup: bool,
}

pub(super) struct Snapshot {
    pub workspace: String,
    pub days: u8,
    pub as_of: DateTime<Utc>,
    pub prices_at: Option<DateTime<Utc>>,
    pub signature: String,
    pub incomplete: bool,
    pub legacy_records: usize,
    pub roster: Roster,
    pub owners: BTreeMap<Source, Owner>,
    pub rows: BTreeMap<Key, Observation>,
}

impl Snapshot {
    pub fn read(rt: &Runtime, days: u8, now: DateTime<Utc>) -> Result<Self> {
        let today = now.date_naive();
        let start = if days == 0 {
            NaiveDate::MIN
        } else {
            today - chrono::Duration::days(i64::from(days) - 1)
        };
        let cached = reference::cached_catalog(&rt.outer_home);
        let mut incomplete = false;
        let mut legacy = HashSet::new();
        let mut legacy_records = 0;
        let mut rows = BTreeMap::<Key, Observation>::new();
        let mut invoices = HashMap::<String, Key>::new();
        let mut disputed = HashSet::new();
        let mut conflicts = HashSet::new();
        let mut previous = HashMap::<String, u32>::new();
        let tasks = crate::model_usage::project_receipts(rt, |event| {
            let at = event
                .occurred_at
                .as_deref()
                .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
                .map(|at| at.with_timezone(&Utc));
            let in_range = match at {
                Some(at) if at <= now => at.date_naive() >= start,
                Some(_) => false,
                None => {
                    incomplete = true;
                    false
                }
            };
            let payload = event.payload;
            let Some(t) = payload.transport else {
                if in_range && event.event_id.is_none_or(|id| legacy.insert(id)) {
                    legacy_records += 1;
                }
                return;
            };
            let key = (t.call_id, t.attempt);
            let invoice = t.kei_request_id.filter(|s| {
                t.kei_gateway && !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic())
            });
            // A receipt outside the current date filter can still disprove the
            // uniqueness of an invoice number inside the selected interval.
            if let Some(id) = &invoice {
                if invoices
                    .insert(id.clone(), key.clone())
                    .is_some_and(|k| k != key)
                {
                    disputed.insert(id.clone());
                }
            }
            if !in_range {
                if at.is_some_and(|at| at.date_naive() < start) {
                    previous
                        .entry(key.0)
                        .and_modify(|n| *n = (*n).max(key.1))
                        .or_insert(key.1);
                }
                return;
            }
            if key.0.trim().is_empty() || key.1 == 0 {
                incomplete = true;
                return;
            }
            let u = payload.usage;
            let requested = model_label(u.requested_model.as_deref());
            let price = cached
                .as_ref()
                .filter(|_| t.kei_gateway && t.metered)
                .and_then(|(_, catalog)| catalog.observed(requested.as_deref()?, &u));
            let backup = t.route == AttemptRoute::Fallback
                || (t.route == AttemptRoute::ProtocolRetry
                    && u.requested_model
                        .as_ref()
                        .zip(t.assigned_model.as_ref())
                        .is_some_and(|(requested, assigned)| requested != assigned));
            let observed = Observation {
                source: (payload.session_id, payload.stage.unwrap_or_default()),
                date: at.expect("date checked").date_naive(),
                model: requested.unwrap_or_else(|| UNKNOWN.into()),
                reported: model_label(u.reported_model.as_deref()),
                status: t.status,
                retry: t.attempt > 1,
                elapsed_ms: t.elapsed_ms,
                tokens: u.input_tokens.zip(u.output_tokens),
                cache: u
                    .cache_read_tokens
                    .filter(|read| u.input_tokens.is_some_and(|input| *read <= input)),
                price,
                invoice,
                profile: payload.profile_id,
                backup,
            };
            match rows.entry(key) {
                Entry::Vacant(v) => {
                    v.insert(observed);
                }
                Entry::Occupied(o) if *o.get() != observed => {
                    incomplete = true;
                    conflicts.insert(o.key().clone());
                }
                _ => {}
            }
        })
        .context("无法完整读取项目请求日志，请检查本机记录")?;
        let roster = Roster::from_tasks(rt, tasks)?;
        incomplete |= roster.incomplete();
        let mut owners = BTreeMap::new();
        for key in conflicts {
            rows.remove(&key);
        }
        let mut last = None;
        for ((call, n), obs) in &mut rows {
            if !owners.contains_key(&obs.source) {
                let owner = roster.owner(obs.source.0.as_deref(), &obs.source.1);
                owners.insert(obs.source.clone(), owner);
            }
            let expected = match last {
                Some((id, p)) if id == call => p,
                _ => previous.get(call).copied().unwrap_or_default(),
            };
            incomplete |= expected.checked_add(1) != Some(*n);
            last = Some((call, *n));
            // An old gateway ID alone cannot identify the account to query.
            if obs.profile.as_deref().is_none_or(|id| id.trim().is_empty())
                || obs.model == UNKNOWN
                || obs.invoice.as_ref().is_some_and(|id| disputed.contains(id))
            {
                obs.invoice = None;
            }
        }
        let workspace = rt.workspace_root.to_string_lossy().into_owned();
        let prices_at = cached.map(|(at, _)| at);
        let mut signature = Sha256::new();
        {
            let tasks = roster.tasks().collect::<Vec<_>>();
            serde_json::to_writer(
                &mut signature,
                &(
                    "project-usage-v1",
                    &workspace,
                    days,
                    today,
                    &prices_at,
                    incomplete,
                    legacy_records,
                    tasks,
                    owners.iter().collect::<Vec<_>>(),
                ),
            )?;
            for (key, observation) in &rows {
                serde_json::to_writer(&mut signature, &(key, observation))?;
            }
        }
        Ok(Self {
            workspace,
            days,
            as_of: now,
            prices_at,
            roster,
            owners,
            rows,
            incomplete,
            legacy_records,
            signature: format!("{:x}", signature.finalize()),
        })
    }

    // Resolve only exact historical routes after the caller opted in and the
    // snapshot still matches. Never substitute the user's current default.
    pub fn lookup(&self, rt: &Runtime) -> (gateway::Lookup, HashSet<String>) {
        let mut lookup = gateway::Lookup::default();
        let mut unconfigured = HashSet::new();
        let mut accounts = None;
        for row in self.rows.values() {
            let Some(id) = &row.invoice else { continue };
            let configured = accounts
                .get_or_insert_with(|| Accounts::new(rt, true))
                .register_attempt(
                    &mut lookup,
                    id,
                    row.profile.as_deref(),
                    Some(&row.model),
                    row.backup,
                );
            if !configured {
                unconfigured.insert(id.clone());
            }
        }
        (lookup, unconfigured)
    }
}
