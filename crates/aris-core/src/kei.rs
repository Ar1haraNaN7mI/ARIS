//! Provider profiles sharing the operator's KEI gateway and credentials.
//! A family is a display/routing label; it never invents a provider model ID.
mod failover;

use anyhow::{bail, ensure, Context, Result};
pub use aris_llm::ModelFamily;
use aris_llm::{LlmBackend, LlmConfig, LlmProtocol};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashSet, path::Path};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelProfileConfig {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub family: ModelFamily,
    /// Exact upstream identifier returned by KEI /models or supplied by the operator.
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<LlmProtocol>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub thinking: Option<bool>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub extra_body: Option<Value>,
    /// Role guidance is private to this agent's turn, never a global prompt mutation.
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub vision: bool,
    /// Direct, ordered alternatives explicitly chosen for this profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_profile_ids: Vec<String>,
}

impl ModelProfileConfig {
    pub fn new(family: ModelFamily, model: impl Into<String>) -> Self {
        Self {
            id: family.id().into(),
            name: family.id().into(),
            family,
            model: model.into(),
            protocol: None,
            base_url: None,
            api_key_env: None,
            thinking: None,
            max_tokens: None,
            temperature: None,
            extra_body: None,
            instructions: String::new(),
            vision: false,
            fallback_profile_ids: Vec::new(),
        }
    }

    pub(crate) fn effective_model(&self) -> String {
        if self.model.trim().is_empty() {
            nonempty_env(&format!(
                "KEI_MODEL_{}",
                self.family.id().to_ascii_uppercase()
            ))
            .unwrap_or_default()
        } else {
            self.model.trim().to_owned()
        }
    }

    pub(crate) fn effective_url(&self, gateway: &KeiConfig) -> String {
        self.base_url
            .as_deref()
            .map(|url| url.trim().to_owned())
            .unwrap_or_else(|| gateway.resolved_base_url())
    }

    pub(crate) fn resolve_single(
        &self,
        gateway: &KeiConfig,
        defaults: &LlmConfig,
        outer_home: &Path,
    ) -> Result<LlmConfig> {
        self.validate()?;
        let base_url = self.effective_url(gateway);
        validate_gateway_url(&base_url)?;
        let model = self.effective_model();
        ensure!(!model.is_empty(), "Profile '{}' needs a real KEI model ID; configure kei.profiles[].model or KEI_MODEL_{} (see aris models)", self.id, self.family.id().to_ascii_uppercase());
        let key_env = self.api_key_env.as_deref().unwrap_or(&gateway.api_key_env);
        let api_key = match self.api_key_env.as_deref() {
            None => gateway.key(outer_home),
            Some(name) => named_key(outer_home, name),
        }
        .unwrap_or_default();
        ensure!(
            !api_key.is_empty(),
            "KEI credentials are missing; set {key_env} or run aris config set-api-key <KEY>"
        );
        Ok(LlmConfig {
            model_family: Some(self.family),
            api_key,
            base_url,
            model,
            backend: LlmBackend::Kei,
            protocol: Default::default(),
            auto_protocol: false,
            thinking: self.thinking.unwrap_or(defaults.thinking),
            max_tokens: self.max_tokens.unwrap_or(defaults.max_tokens),
            temperature: self.temperature.unwrap_or(defaults.temperature),
            extra_body: self.extra_body.clone(),
            fallbacks: Vec::new(),
        }
        .with_protocol(self.protocol))
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.trim().is_empty()
                && self.id.len() <= 128
                && self
                    .id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)),
            "Profile id must contain 1..128 letters, digits, '-' or '_'"
        );
        ensure!(
            !self.model.chars().any(char::is_control),
            "Model ID contains control characters"
        );
        if let Some(url) = &self.base_url {
            validate_gateway_url(url)?;
        }
        if let Some(name) = &self.api_key_env {
            validate_env_name(name)?;
        }
        if let Some(value) = self.max_tokens {
            ensure!(
                value > 0 && value <= 2_000_000,
                "max_tokens must be between 1 and 2000000"
            );
        }
        if let Some(value) = self.temperature {
            ensure!(
                value.is_finite() && (0.0..=2.0).contains(&value),
                "temperature must be between 0 and 2"
            );
        }
        if let Some(value) = &self.extra_body {
            ensure!(value.is_object(), "extra_body must be a JSON object");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KeiConfig {
    pub base_url: String,
    pub api_key_env: String,
    pub profiles: Vec<ModelProfileConfig>,
}

impl Default for KeiConfig {
    fn default() -> Self {
        Self {
            base_url: "https://kei-code.com/v1".into(),
            api_key_env: "KEI_API_KEY".into(),
            profiles: ModelFamily::ALL
                .into_iter()
                .map(|f| ModelProfileConfig::new(f, ""))
                .collect(),
        }
    }
}

impl KeiConfig {
    /// An explicit credential reference must never fall back to a different
    /// account if its own key disappears.
    pub fn key(&self, outer_home: &Path) -> Option<String> {
        if self.api_key_env == "KEI_API_KEY" {
            let key = crate::credentials::resolve_api_key_for_backend(outer_home, LlmBackend::Kei);
            return (!key.trim().is_empty()).then_some(key);
        }
        named_key(outer_home, &self.api_key_env)
    }

    pub fn profile(&self, id: &str) -> Result<ModelProfileConfig> {
        let id = if id == "codex" { "gpt" } else { id };
        self.profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .with_context(|| format!("Unknown model profile '{id}'; configure a KEI profile first"))
    }

    /// A persisted role may still use the legacy codex shortcut. Reject an
    /// ambiguous *new selection* before resolving any credentials.
    pub(crate) fn selected_profile(&self, id: &str) -> Result<ModelProfileConfig> {
        ensure!(
            id != "codex" || self.profiles.iter().all(|p| p.id != "codex"),
            "codex 是 gpt 的旧别名，请明确选择 gpt 或为自定义档案更名。"
        );
        self.profile(id)
    }

    pub fn resolved_base_url(&self) -> String {
        nonempty_env("KEI_BASE_URL")
            .or_else(|| nonempty_env("ARIS_BASE_URL"))
            .unwrap_or_else(|| self.base_url.trim().to_string())
    }

    pub fn validate(&self) -> Result<()> {
        if !self.base_url.is_empty() {
            validate_gateway_url(&self.base_url)?;
        }
        validate_env_name(&self.api_key_env)?;
        ensure!(
            self.profiles.len() <= 128,
            "At most 128 model profiles are supported"
        );
        let mut ids = HashSet::new();
        for profile in &self.profiles {
            profile.validate()?;
            ensure!(
                ids.insert(&profile.id),
                "Duplicate profile id '{}'",
                profile.id
            );
        }
        for profile in &self.profiles {
            profile.validate_failover(self)?;
        }
        Ok(())
    }

    /// Read the gateway's actual catalog; no vendor aliases or model availability are assumed.
    pub async fn discover_models(&self, outer_home: &Path) -> Result<Vec<String>> {
        let base = self.resolved_base_url();
        validate_gateway_url(&base)?;
        let key = self
            .key(outer_home)
            .context("KEI credentials missing; set KEI_API_KEY")?;
        let response = reqwest::Client::new()
            .get(format!("{}/models", api_root(&base)))
            .timeout(std::time::Duration::from_secs(25))
            .bearer_auth(key)
            .send()
            .await
            .context("KEI /models request failed")?;
        ensure!(
            response.status().is_success(),
            "KEI /models returned {}",
            response.status()
        );
        let value: Value = response
            .json()
            .await
            .context("KEI /models returned invalid JSON")?;
        let entries = value
            .get("data")
            .and_then(Value::as_array)
            .context("KEI /models response must contain a data array")?;
        let mut ids: Vec<String> = entries
            .iter()
            .filter_map(|v| v.get("id").and_then(Value::as_str))
            .map(str::to_owned)
            .collect();
        ids.sort();
        ids.dedup();
        Ok(ids)
    }
}

fn named_key(outer_home: &Path, name: &str) -> Option<String> {
    nonempty_env(name)
        .or_else(|| crate::credentials::load_named_api_key(outer_home, name))
        .or_else(|| {
            (name == "KEI_API_KEY")
                .then(|| nonempty_env("ARIS_API_KEY"))
                .flatten()
        })
        .filter(|key| !key.trim().is_empty() && !key.chars().any(char::is_control))
}

// Keep the profile ID as well as the upstream name: two profiles can point
// to the same model on different accounts. Never retain a second key here.
pub(crate) struct ChatBinding {
    profile_id: String,
    model: String,
    family: ModelFamily,
    endpoint: String,
    fixed: bool,
}

impl crate::Runtime {
    /// Capture the client and its owning profile under the same lock that
    /// refresh_kei_chat uses to publish them. A direct client (or key override)
    /// must not inherit a different account just because the model matches.
    pub(crate) fn frozen_chat_config(&self) -> (LlmConfig, Option<String>) {
        let (config, bound) = {
            let binding = self.kei_binding.lock();
            let config = self.llm.config();
            let bound = binding
                .as_ref()
                .filter(|b| {
                    config.backend == LlmBackend::Kei
                        && !config.api_key.is_empty()
                        && b.model == config.model
                        && b.endpoint == config.base_url
                        && Some(b.family) == config.model_family
                })
                .map(|b| b.profile_id.clone());
            (config, bound)
        };
        let confirmed = bound.filter(|id| {
            let Ok(gateway) = load_kei_config(&self.outer_home, &self.config.kei) else {
                return false;
            };
            gateway
                .profile(id)
                .and_then(|p| p.resolve_single(&gateway, &config, &self.outer_home))
                .is_ok_and(|p| {
                    p.model == config.model
                        && p.base_url == config.base_url
                        && p.model_family == config.model_family
                        && p.api_key == config.api_key
                })
        });
        (config, confirmed)
    }

    /// Clear profile-only fields before a connection edit can expose them to
    /// a different service. Unmanaged clients keep their own configuration.
    pub(crate) fn detach_changed_kei_profile(&self, patch: &crate::SettingsPatch) {
        let mut binding = self.kei_binding.lock();
        let Some(old) = binding.as_ref() else { return };
        if patch
            .backend
            .is_some_and(|backend| backend != LlmBackend::Kei)
            || patch
                .model
                .as_ref()
                .is_some_and(|model| model != &old.model)
            || patch
                .base_url
                .as_ref()
                .is_some_and(|url| url.trim_end_matches('/') != old.endpoint.trim_end_matches('/'))
        {
            let mut current = self.llm.config();
            current.api_key.clear();
            current.model_family = None;
            current.extra_body = None;
            current.fallbacks.clear();
            self.llm.replace_config(current.with_protocol(None));
            *binding = None;
        }
    }

    /// Direct KEI clients may use the legacy shared file without a profile.
    /// Only follow its rotation when the prior value was actually inherited.
    pub fn rotate_shared_kei_key(&self, previous: &str, next: &str) {
        for project in self.scheduler.loaded_projects() {
            if project.outer_home != self.outer_home || std::ptr::eq(self, project.as_ref()) {
                continue;
            }
            let current = project.llm.config();
            if current.backend == LlmBackend::Kei
                && current.model_family.is_none()
                && current.api_key == previous
                && current.base_url.trim_end_matches('/') == LlmBackend::Kei.default_base_url()
            {
                project.llm.set_api_key(next);
            }
        }
    }

    /// Swap the defaults used to start the next turn. Running turns have their
    /// own frozen client, and team roles continue to resolve their own profiles.
    pub fn refresh_kei_projects(&self, gateway: &KeiConfig) {
        self.refresh_kei_chat(gateway);
        for project in self.scheduler.loaded_projects() {
            if !std::ptr::eq(self, project.as_ref()) && self.outer_home == project.outer_home {
                project.refresh_kei_chat(gateway);
            }
        }
    }

    pub fn refresh_kei_chat(&self, gateway: &KeiConfig) {
        let settings = self.settings.read();
        let mut binding = self.kei_binding.lock();
        let current = self.llm.config();
        if current.backend != LlmBackend::Kei {
            *binding = None;
            return;
        }
        // A model or service changed outside KEI (TUI, direct endpoint or
        // command-line overrides) is not permission to switch to the first profile.
        if binding.as_ref().is_some_and(|old| {
            old.model != current.model
                || old.endpoint != current.base_url
                || current.model_family != Some(old.family)
        }) {
            *binding = None;
        }
        let previous = binding.as_ref();
        if previous.is_none()
            && !current.api_key.is_empty()
            && !current.model.is_empty()
            && current.api_key
                != crate::resolve_api_key_for_backend(&self.outer_home, LlmBackend::Kei)
        {
            // A direct client supplied its own credential. Even an exact
            // model-name match does not transfer it into a shared profile.
            return;
        }
        let fixed = previous.map_or(!current.model.is_empty(), |old| old.fixed)
            || settings
                .model
                .as_deref()
                .is_some_and(|name| !name.is_empty());
        let endpoint_is_explicit = settings.base_url.is_some()
            || (previous.is_none()
                && current.base_url.trim_end_matches('/')
                    != LlmBackend::Kei.default_base_url().trim_end_matches('/'));
        let eligible = |profile: &&ModelProfileConfig| {
            !profile.model.trim().is_empty()
                && (!fixed || profile.model.trim() == current.model)
                && (!endpoint_is_explicit
                    || profile
                        .base_url
                        .clone()
                        .unwrap_or_else(|| gateway.resolved_base_url())
                        .trim_end_matches('/')
                        == current.base_url.trim_end_matches('/'))
        };
        let mut candidates: Vec<_> = gateway.profiles.iter().filter(eligible).collect();
        candidates.sort_by_key(|p| p.id != "gpt");
        let locked =
            previous.and_then(|old| candidates.iter().copied().find(|p| p.id == old.profile_id));
        if fixed && previous.is_some() && locked.is_none() {
            // A pinned binding has gone away. Keep its identity visible but
            // do not reuse its stale key or jump to a different account.
            let mut unavailable = current;
            unavailable.api_key.clear();
            unavailable.fallbacks.clear();
            self.llm.replace_config(unavailable);
            return;
        }
        let mut defaults = current.clone();
        if previous.is_some() {
            defaults.temperature = settings.temperature.unwrap_or(self.config.llm.temperature);
            defaults.max_tokens = settings.max_tokens.unwrap_or(self.config.llm.max_tokens);
            defaults.thinking = settings.thinking.unwrap_or(self.config.llm.thinking);
        }
        let profile = locked.or_else(|| {
            candidates
                .iter()
                .copied()
                .find(|p| {
                    p.resolve_single(gateway, &defaults, &self.outer_home)
                        .is_ok()
                })
                // Do not pin a fresh, unconfigured workspace to a broken
                // placeholder before its first usable import arrives.
                .or_else(|| candidates.first().copied().filter(|_| fixed))
        });
        let Some(profile) = profile else {
            if previous.is_some() {
                // The last active profile was removed. A later import can
                // attach a new default without resurrecting this account.
                defaults.model.clear();
                defaults.model_family = None;
                defaults.api_key.clear();
                defaults.fallbacks.clear();
                defaults.extra_body = None;
                defaults.base_url = settings
                    .base_url
                    .clone()
                    .unwrap_or_else(|| self.config.to_llm_config(String::new()).base_url);
                self.llm.replace_config(defaults);
                *binding = None;
                self.sync_model_optimization();
            }
            return;
        };
        let next = profile
            .resolve(gateway, &defaults, &self.outer_home)
            .unwrap_or_else(|_| {
                let mut unavailable = defaults;
                unavailable.model = profile.model.clone();
                unavailable.model_family = Some(profile.family);
                unavailable.base_url = profile
                    .base_url
                    .clone()
                    .unwrap_or_else(|| gateway.resolved_base_url());
                unavailable.api_key.clear();
                unavailable.fallbacks.clear();
                unavailable
            });
        *binding = Some(ChatBinding {
            profile_id: profile.id.clone(),
            model: next.model.clone(),
            family: profile.family,
            endpoint: next.base_url.clone(),
            fixed,
        });
        let switched = current.model != next.model;
        self.llm.replace_config(next);
        if switched {
            self.sync_model_optimization();
        }
    }
}

pub fn api_root(base: &str) -> &str {
    let base = base.trim_end_matches('/');
    base.strip_suffix("/chat/completions")
        .or_else(|| base.strip_suffix("/responses"))
        .unwrap_or(base)
}

fn nonempty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

fn validate_env_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
        "api_key_env must be an environment variable name"
    );
    Ok(())
}

pub fn validate_gateway_url(base: &str) -> Result<()> {
    if base.trim().is_empty() {
        bail!("KEI gateway URL is not configured; set KEI_BASE_URL to your gateway's API base (including /v1 when required)");
    }
    let url = reqwest::Url::parse(base).context("Invalid KEI gateway URL")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "KEI URL must be HTTP(S) without credentials, query or fragment"
    );
    Ok(())
}

pub fn load_kei_config(outer_home: &Path, fallback: &KeiConfig) -> Result<KeiConfig> {
    let path = outer_home.join("kei.json");
    let config = if path.exists() {
        serde_json::from_slice(&std::fs::read(&path)?)?
    } else {
        fallback.clone()
    };
    config.validate()?;
    Ok(config)
}

pub fn save_kei_config(outer_home: &Path, config: &KeiConfig) -> Result<()> {
    config.validate()?;
    std::fs::create_dir_all(outer_home)?;
    let temporary = outer_home.join(format!(".kei-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(&serde_json::to_vec_pretty(config)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, outer_home.join("kei.json"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_never_invent_gateway_or_upstream_ids() {
        let config = KeiConfig::default();
        assert_eq!(config.base_url, "https://kei-code.com/v1");
        assert_eq!(config.profiles.len(), 6);
        assert!(config.profiles.iter().all(|p| p.model.is_empty()));
        assert_eq!(config.profile("codex").unwrap().family, ModelFamily::Gpt);
    }
    #[test]
    fn legacy_codex_cannot_redirect_an_explicit_selection_to_another_key() {
        let mut config = KeiConfig::default();
        assert_eq!(config.selected_profile("codex").unwrap().id, "gpt");
        let mut collision = config.profile("gpt").unwrap();
        collision.id = "codex".into();
        collision.api_key_env = Some("ARIS_TEST_OTHER_KEY".into());
        config.profiles.push(collision);
        assert!(config.selected_profile("codex").is_err());
        assert_eq!(config.selected_profile("gpt").unwrap().id, "gpt");
        assert_eq!(config.profile("codex").unwrap().id, "gpt");
    }
    #[test]
    fn rejects_ambiguous_or_credential_bearing_config() {
        let mut config = KeiConfig::default();
        config.profiles.push(config.profiles[0].clone());
        assert!(config.validate().is_err());
        for url in [
            "",
            "file:///tmp/a",
            "https://key:secret@example.com/v1",
            "https://example.com/v1?key=secret",
        ] {
            assert!(validate_gateway_url(url).is_err());
        }
        assert!(validate_gateway_url("http://localhost:5000/v1").is_ok());
    }
    #[test]
    fn profile_resolves_own_model_and_protocol_without_mutating_defaults() {
        let dir = std::env::temp_dir().join(format!("aris-kei-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("credentials.env"), "KEI_API_KEY=fixture-key\n").unwrap();
        let mut profile = ModelProfileConfig::new(ModelFamily::Gpt, "actual-upstream-id");
        profile.protocol = Some(LlmProtocol::Responses);
        profile.base_url = Some("https://gateway.example/v1".into());
        let defaults = LlmConfig::default();
        let resolved = profile
            .resolve(&KeiConfig::default(), &defaults, &dir)
            .unwrap();
        assert_eq!(resolved.model, "actual-upstream-id");
        assert_eq!(resolved.protocol, LlmProtocol::Responses);
        assert!(!resolved.auto_protocol);
        profile.protocol = Some(LlmProtocol::ChatCompletions);
        assert_eq!(
            profile
                .resolve(&KeiConfig::default(), &defaults, &dir)
                .unwrap()
                .protocol,
            LlmProtocol::ChatCompletions
        );
        profile.protocol = None;
        let saved = serde_json::to_value(&profile).unwrap();
        assert!(saved.get("protocol").is_none());
        let restored: ModelProfileConfig = serde_json::from_value(saved).unwrap();
        let automatic = restored
            .resolve(&KeiConfig::default(), &defaults, &dir)
            .unwrap();
        assert!(automatic.auto_protocol);
        assert_eq!(automatic.protocol, LlmProtocol::Responses);
        assert_eq!(resolved.api_key, "fixture-key");
        assert_ne!(defaults.model, resolved.model);
        std::fs::remove_file(dir.join("credentials.env")).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
