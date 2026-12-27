//! Read-only KEI account evidence. Project limits and provider funding are
//! independent. Only the user's per-project opt-in is stored on disk.
mod gateway;
mod preference;
#[cfg(test)]
mod tests;

use crate::{load_kei_config, synthesis::impact::estimate::official, Runtime};
use anyhow::{ensure, Result};
use aris_llm::{LlmBackend, LlmConfig};
use chrono::Utc;
use preference::Preference;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

const FRESH: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Unchecked,
    Active,
    Invalid,
    Disabled,
    Expired,
    Exhausted,
    RateLimited,
    Unavailable,
}

#[derive(Clone, Serialize)]
pub struct Subscription {
    pub remaining_usd: f64,
    pub limit_usd: f64,
    pub expires_at: Option<String>,
}

#[derive(Clone, Default, Serialize)]
pub struct Group {
    pub profiles: Vec<String>,
    pub models: Vec<String>,
    pub status: Status,
    pub wallet_usd: Option<f64>,
    pub key_limit_usd: Option<f64>,
    pub key_remaining_usd: Option<f64>,
    pub subscription: Option<Subscription>,
    pub expires_at: Option<String>,
}

#[derive(Default, Serialize)]
pub struct Report {
    pub workspace: String,
    pub revision: Option<String>,
    pub preflight: bool,
    pub checked_at: Option<String>,
    pub stale: bool,
    pub groups: Vec<Group>,
}

// The account API has no wallet id. Never aggregate across keys, or bind an
// old receipt to a newly imported credential under the same profile name.
type KeyId = [u8; 32];

fn identity(config: &LlmConfig) -> Option<KeyId> {
    (config.backend == LlmBackend::Kei && !config.api_key.is_empty() && official(&config.base_url))
        .then(|| Sha256::digest(config.api_key.as_bytes()).into())
}

#[derive(PartialEq, Eq)]
struct Binding {
    id: KeyId,
    profiles: Vec<String>,
    models: Vec<String>,
}

#[derive(PartialEq, Eq)]
struct Scope {
    preference: Preference,
    bindings: Vec<Binding>,
}

impl Scope {
    fn collect(rt: &Runtime, preference: Preference) -> Result<(Self, Vec<String>)> {
        let gateway = load_kei_config(&rt.outer_home, &rt.config.kei)?;
        let defaults = rt.llm.config();
        let mut bindings: Vec<Binding> = vec![];
        let mut keys = vec![];
        for profile in &gateway.profiles {
            if !official(&profile.effective_url(&gateway)) {
                continue;
            }
            let Ok(config) = profile.resolve_single(&gateway, &defaults, &rt.outer_home) else {
                continue;
            };
            let Some(id) = identity(&config) else {
                continue;
            };
            let index = bindings.iter().position(|b| b.id == id).unwrap_or_else(|| {
                keys.push(config.api_key);
                bindings.push(Binding {
                    id,
                    profiles: vec![],
                    models: vec![],
                });
                bindings.len() - 1
            });
            let group = &mut bindings[index];
            group.profiles.push(profile.id.clone());
            if !group.models.contains(&config.model) {
                group.models.push(config.model);
            }
        }
        Ok((
            Self {
                preference,
                bindings,
            },
            keys,
        ))
    }

    fn report(&self, rt: &Runtime, snapshot: Option<&Snapshot>) -> Report {
        let snapshot = snapshot.filter(|s| &s.scope == self);
        let groups = self
            .bindings
            .iter()
            .enumerate()
            .map(|(i, binding)| {
                let mut group = snapshot.map(|s| s.groups[i].clone()).unwrap_or_default();
                group.profiles.clone_from(&binding.profiles);
                group.models.clone_from(&binding.models);
                group
            })
            .collect();
        Report {
            workspace: rt.workspace_root.display().to_string(),
            revision: self.preference.revision(),
            preflight: self.preference.enabled,
            checked_at: snapshot.map(|s| s.checked_at.clone()),
            stale: snapshot.is_some_and(|s| s.received.elapsed() >= FRESH),
            groups,
        }
    }
}

struct Snapshot {
    scope: Scope,
    groups: Vec<Group>,
    checked_at: String,
    received: Instant,
}

#[derive(Default)]
pub(crate) struct Cache {
    snapshot: parking_lot::Mutex<Option<Snapshot>>,
    fetch: tokio::sync::Mutex<()>,
}

/// Key cap for a single planning pass. Bucket ordinals have no meaning across
/// checks. Keep both the ordinal and the cap out of logs and model inputs.
#[derive(Clone, Copy, PartialEq)]
pub struct Allowance {
    pub bucket: usize,
    /// None means that KEI explicitly reported an unlimited Key.
    pub remaining_usd: Option<f64>,
}

struct KeyState {
    status: Status,
    allowance: Option<(Allowance, Instant)>,
}

impl Group {
    fn allowance(&self, bucket: usize, received: Instant) -> Option<(Allowance, Instant)> {
        if self.status != Status::Active {
            return None;
        }
        let remaining_usd = self.key_remaining_usd;
        match (remaining_usd, self.key_limit_usd) {
            (Some(left), Some(limit)) if limit.is_finite() && left > 0. && left <= limit => (),
            (None, None) => (),
            _ => return None,
        }
        // A long planning turn may outlive the receipt or the Key itself.
        let mut until = received + FRESH;
        if let Some(at) = &self.expires_at {
            let expires = chrono::DateTime::parse_from_rfc3339(at)
                .ok()?
                .with_timezone(&Utc);
            let now = Instant::now();
            let ttl = (expires - Utc::now()).to_std().ok()?;
            until = until.min(now + ttl.min(FRESH));
        }
        let allowance = Allowance {
            bucket,
            remaining_usd,
        };
        Some((allowance, until))
    }
}

/// Local decision aid keyed by the same credential identity as the receipt.
/// An unknown status must never make a profile ineligible.
#[derive(Default)]
pub struct Preflight {
    states: HashMap<KeyId, KeyState>,
}

impl Preflight {
    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    pub fn blocked(&self, config: &LlmConfig) -> Option<&'static str> {
        if self.is_empty() {
            return None;
        }
        match self.states.get(&identity(config)?)?.status {
            Status::Expired => Some("KEI Key 已过期"),
            Status::Invalid => Some("KEI Key 无效"),
            Status::Disabled => Some("KEI 账号或 Key 已停用"),
            Status::Exhausted => Some("KEI Key 限额已用完"),
            _ => None,
        }
    }

    pub fn allowance(&self, config: &LlmConfig) -> Option<Allowance> {
        if self.is_empty() {
            return None;
        }
        let (allowance, until) = self.states.get(&identity(config)?)?.allowance?;
        (Instant::now() < until).then_some(allowance)
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn for_test(config: &LlmConfig, status: Status) -> Self {
        let state = KeyState {
            status,
            allowance: None,
        };
        Self {
            states: identity(config).map(|k| (k, state)).into_iter().collect(),
        }
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn with_allowance_for_test(mut self, config: &LlmConfig, allowance: Allowance) -> Self {
        if let Some(key) = identity(config) {
            let group = Group {
                status: Status::Active,
                key_remaining_usd: allowance.remaining_usd,
                key_limit_usd: allowance.remaining_usd,
                ..Default::default()
            };
            let state = KeyState {
                status: group.status,
                allowance: group.allowance(allowance.bucket, Instant::now()),
            };
            self.states.insert(key, state);
        }
        self
    }
}

impl Snapshot {
    fn decisions(&self) -> Preflight {
        if !self.scope.preference.enabled || self.received.elapsed() >= FRESH {
            return Preflight::default();
        }
        Preflight {
            states: self
                .scope
                .bindings
                .iter()
                .zip(&self.groups)
                .enumerate()
                .map(|(bucket, (b, g))| {
                    let state = KeyState {
                        status: g.status,
                        allowance: g.allowance(bucket, self.received),
                    };
                    (b.id, state)
                })
                .collect(),
        }
    }
}

impl Runtime {
    pub fn kei_balance(&self) -> Result<Report> {
        let (scope, _) = Scope::collect(self, Preference::read(self)?)?;
        Ok(scope.report(self, self.kei_balances.snapshot.lock().as_ref()))
    }

    pub fn set_kei_preflight(&self, revision: Option<&str>, enabled: bool) -> Result<Report> {
        let (mut scope, _) = Scope::collect(self, Preference::read(self)?)?;
        scope.preference = Preference::save(self, revision, enabled)?;
        *self.kei_balances.snapshot.lock() = None;
        Ok(scope.report(self, None))
    }

    pub async fn refresh_kei_balance(&self) -> Result<Report> {
        let (report, _) = self.balance_check(true, gateway::fetch).await?;
        report.ok_or_else(|| anyhow::anyhow!("请重新刷新 KEI 余额"))
    }

    pub async fn kei_preflight(&self) -> Preflight {
        self.balance_check(false, gateway::fetch)
            .await
            .map(|(_, decision)| decision)
            .unwrap_or_default()
    }

    async fn balance_check<F, Fut>(
        &self,
        manual: bool,
        fetch: F,
    ) -> Result<(Option<Report>, Preflight)>
    where
        F: FnOnce(Vec<String>) -> Fut,
        Fut: std::future::Future<Output = Vec<Group>>,
    {
        let start = Instant::now();
        let pref = Preference::read(self)?;
        if !manual && !pref.enabled {
            return Ok(Default::default());
        }
        let _guard = self.kei_balances.fetch.lock().await;
        ensure!(
            pref == Preference::read(self)?,
            "项目派工检查设置已改变，请刷新"
        );
        let (scope, keys) = Scope::collect(self, pref)?;
        if keys.is_empty() {
            *self.kei_balances.snapshot.lock() = None;
            return Ok((
                manual.then(|| scope.report(self, None)),
                Preflight::default(),
            ));
        }
        {
            let cache = self.kei_balances.snapshot.lock();
            if let Some(s) = cache.as_ref().filter(|s| {
                s.scope == scope && s.received.elapsed() < FRESH && (!manual || s.received >= start)
            }) {
                return Ok((manual.then(|| scope.report(self, Some(s))), s.decisions()));
            }
        }
        let groups = fetch(keys).await;
        let (current, _) = Scope::collect(self, Preference::read(self)?)?;
        ensure!(
            scope == current && groups.len() == scope.bindings.len(),
            "KEI 配置或项目设置已改变，请重新刷新余额"
        );
        let snapshot = Snapshot {
            scope,
            groups,
            checked_at: Utc::now().to_rfc3339(),
            received: Instant::now(),
        };
        let result = (
            manual.then(|| snapshot.scope.report(self, Some(&snapshot))),
            snapshot.decisions(),
        );
        *self.kei_balances.snapshot.lock() = Some(snapshot);
        Ok(result)
    }
}
