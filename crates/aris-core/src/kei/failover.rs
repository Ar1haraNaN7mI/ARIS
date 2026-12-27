//! Explicit KEI alternatives are a single list, never a graph traversal.
use super::{api_root, KeiConfig, ModelProfileConfig};
use anyhow::{ensure, Result};
use aris_llm::{LlmConfig, LlmEndpoint};
use reqwest::Url;
use std::{collections::HashSet, path::Path};

fn same_gateway(left: &str, right: &str) -> bool {
    fn root(url: &str) -> Option<Url> {
        let mut base = Url::parse(api_root(url.trim())).ok()?;
        if base.as_str() == "https://kei-code.com/" {
            base.set_path("/v1");
        }
        Some(base)
    }
    matches!((root(left), root(right)), (Some(a), Some(b)) if a == b)
}

impl ModelProfileConfig {
    pub(super) fn validate_failover(&self, gateway: &KeiConfig) -> Result<()> {
        if self.fallback_profile_ids.is_empty() {
            return Ok(());
        }
        let mut ids = HashSet::from([self.id.clone()]);
        let mut models = HashSet::from([self.model.trim().to_owned()]);
        for id in &self.fallback_profile_ids {
            let other = gateway.profile(id)?;
            ensure!(
                ids.insert(other.id.clone()),
                "模型 {} 的备用列表包含自身或重复档案 {id}",
                self.id
            );
            ensure!(
                other.model.trim().is_empty() || models.insert(other.model.trim().to_owned()),
                "模型 {} 的备用档案 {id} 与已有模型重复",
                self.id
            );
            ensure!(
                !self.vision || other.vision,
                "模型 {} 的备用档案 {id} 也需要支持视觉输入",
                self.id
            );
            // Check the persisted addresses, independently of a temporary
            // environment override. Two inherited URLs always move together.
            ensure!(
                (self.base_url.is_none() && other.base_url.is_none())
                    || same_gateway(
                        self.base_url.as_deref().unwrap_or(&gateway.base_url),
                        other.base_url.as_deref().unwrap_or(&gateway.base_url)
                    ),
                "模型 {} 与备用档案 {id} 需要使用同一网关",
                self.id
            );
        }
        Ok(())
    }

    /// The effective URL and model may be environment overrides. Do not let
    /// one unavailable or re-pointed backup take a healthy primary offline.
    pub(crate) fn direct_backups(&self, gateway: &KeiConfig) -> Vec<ModelProfileConfig> {
        if self.fallback_profile_ids.is_empty() {
            return vec![];
        }
        let base = self.effective_url(gateway);
        let mut models = HashSet::from([self.effective_model()]);
        self.fallback_profile_ids
            .iter()
            .filter_map(|id| gateway.profile(id).ok())
            .filter(|other| {
                let model = other.effective_model();
                other.id != self.id
                    && (!self.vision || other.vision)
                    && !model.is_empty()
                    && same_gateway(&base, &other.effective_url(gateway))
                    && models.insert(model)
            })
            .map(|mut other| {
                other.fallback_profile_ids.clear();
                other
            })
            .collect()
    }

    pub fn resolve(
        &self,
        gateway: &KeiConfig,
        defaults: &LlmConfig,
        outer_home: &Path,
    ) -> Result<LlmConfig> {
        let mut primary = self.resolve_single(gateway, defaults, outer_home)?;
        self.validate_failover(gateway)?;
        for other in self.direct_backups(gateway) {
            if let Ok(route) = other.resolve_single(gateway, defaults, outer_home) {
                primary.fallbacks.push(LlmEndpoint::from_kei_profile(route));
            }
        }
        Ok(primary.with_kei_health_home(outer_home))
    }
}

impl KeiConfig {
    /// Read one coherent set of local incidents, ignoring removed, unconfigured
    /// and rotated credentials. A family shortcut and its import can share one.
    pub fn health(
        &self,
        outer_home: &Path,
    ) -> std::collections::BTreeMap<String, aris_llm::KeiHealth> {
        let snapshot = aris_llm::KeiHealthSnapshot::read(outer_home);
        if snapshot.is_empty() {
            return Default::default();
        }
        let defaults = LlmConfig::default();
        self.profiles
            .iter()
            .filter_map(|p| {
                let route = p.resolve_single(self, &defaults, outer_home).ok()?;
                Some((p.id.clone(), snapshot.lookup(&route)?))
            })
            .collect()
    }

    pub fn reset_health(&self, id: &str, outer_home: &Path) -> Result<()> {
        let route = self
            .profile(id)?
            .resolve_single(self, &LlmConfig::default(), outer_home)?;
        aris_llm::reset_kei_health(outer_home, &route)?;
        Ok(())
    }

    /// Used only in local preview hashes. Never load credentials when
    /// checking for changes to the ordered set of possible dispatches.
    pub(crate) fn route_snapshot(
        &self,
        id: &str,
    ) -> Result<Vec<(String, String, ModelProfileConfig)>> {
        let primary = self.profile(id)?;
        let backups = primary.direct_backups(self);
        Ok(std::iter::once(primary)
            .chain(backups)
            .map(|p| (p.effective_model(), p.effective_url(self), p))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{credentials::save_named_api_key, tests::RuntimeFixture, ModelFamily};

    fn gateway() -> KeiConfig {
        let mut config = KeiConfig::default();
        for p in &mut config.profiles {
            p.base_url = Some("https://kei-code.com/v1".into());
            p.model = format!("test-{}", p.id);
            p.api_key_env = Some(format!("ARIS_KEY_{}_FIXTURE", p.id));
        }
        config
    }

    fn ordered(config: &mut KeiConfig, id: &str, ids: &[&str]) {
        config
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .unwrap()
            .fallback_profile_ids = ids.iter().map(|s| s.to_string()).collect();
    }

    #[test]
    fn failover_rejects_self_aliases_duplicate_models_and_incompatible_profiles() {
        let mut config = gateway();
        for invalid in [
            &["gpt"][..],
            &["codex"],
            &["missing"],
            &["kimi", "kimi"],
            &[""],
        ] {
            ordered(&mut config, "gpt", invalid);
            assert!(config.validate().is_err());
        }
        ordered(&mut config, "gpt", &["kimi", "glm"]);
        let primary = config.profile("gpt").unwrap();
        for (model, url) in [
            ("test-gpt", "https://kei-code.com/v1"),
            ("test-glm", "https://kei-code.com/v1"),
            ("test-kimi", "http://kei-code.com/v1"),
            ("test-kimi", "https://kei-code.com:8443/v1"),
            ("test-kimi", "https://kei-code.com/other"),
            ("test-kimi", "https://kei-code.com.example.org/v1"),
        ] {
            let target = config.profiles.iter_mut().find(|p| p.id == "kimi").unwrap();
            target.model = model.into();
            target.base_url = Some(url.into());
            assert!(config.validate().is_err());
        }
        let target = config.profiles.iter_mut().find(|p| p.id == "kimi").unwrap();
        target.base_url = Some("https://KEI-CODE.com:443/v1/chat/completions/".into());
        config.validate().unwrap();
        assert_eq!(primary.direct_backups(&config).len(), 2);
        assert!(same_gateway(
            "https://KEI-CODE.com",
            "https://kei-code.com/v1/responses/"
        ));
        config
            .profiles
            .iter_mut()
            .find(|p| p.id == "gpt")
            .unwrap()
            .vision = true;
        assert!(config.validate().is_err());
        for p in &mut config.profiles {
            p.vision = true;
        }
        config.validate().unwrap();
    }

    #[test]
    fn failover_resolves_only_direct_profiles_and_skips_missing_named_credentials() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let home = &fixture.runtime.outer_home;
        let mut config = gateway();
        ordered(&mut config, "gpt", &["glm", "kimi", "gemini"]);
        ordered(&mut config, "kimi", &["codex", "deepseek"]);
        for id in ["gpt", "kimi", "gemini", "deepseek"] {
            save_named_api_key(
                home,
                &format!("ARIS_KEY_{id}_FIXTURE"),
                &format!("fixture-{id}"),
            )
            .unwrap();
        }
        crate::save_kei_config(home, &config).unwrap();
        let saved = crate::load_kei_config(home, &KeiConfig::default()).unwrap();
        let route = saved
            .profile("codex")
            .unwrap()
            .resolve(&saved, &LlmConfig::default(), home)
            .unwrap();
        assert_eq!(route.api_key, "fixture-gpt");
        assert_eq!(
            route
                .fallbacks
                .iter()
                .map(|r| (r.model.as_deref(), r.api_key.as_deref()))
                .collect::<Vec<_>>(),
            [
                (Some("test-kimi"), Some("fixture-kimi")),
                (Some("test-gemini"), Some("fixture-gemini"))
            ]
        );
        assert!(!serde_json::to_string(&route.fallbacks)
            .unwrap()
            .contains("fixture-kimi"));
        assert!(saved
            .profile("glm")
            .unwrap()
            .resolve(&saved, &route, home)
            .is_err());
        let snapshot =
            |g: &KeiConfig| serde_json::to_string(&g.route_snapshot("gpt").unwrap()).unwrap();
        let original = snapshot(&config);
        ordered(&mut config, "kimi", &["deepseek"]);
        assert_eq!(original, snapshot(&config));
        config
            .profiles
            .iter_mut()
            .find(|p| p.family == ModelFamily::Kimi)
            .unwrap()
            .temperature = Some(0.75);
        assert_ne!(original, snapshot(&config));
        let changed = snapshot(&config);
        ordered(&mut config, "gpt", &["gemini", "kimi", "glm"]);
        assert_ne!(changed, snapshot(&config));
    }

    #[test]
    fn failover_disabled_by_default_and_removed_with_chat_binding() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let rt = &fixture.runtime;
        let mut config = gateway();
        assert!(config.profiles.iter().all(|p| !serde_json::to_value(p)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("fallback_profile_ids")));
        for id in ["gpt", "gemini"] {
            save_named_api_key(
                &rt.outer_home,
                &format!("ARIS_KEY_{id}_FIXTURE"),
                &format!("fixture-{id}"),
            )
            .unwrap();
        }
        ordered(&mut config, "gpt", &["gemini"]);
        rt.llm.replace_config(LlmConfig {
            backend: aris_llm::LlmBackend::Kei,
            model: "test-gpt".into(),
            base_url: config.base_url.clone(),
            api_key: String::new(),
            ..LlmConfig::default()
        });
        rt.refresh_kei_chat(&config);
        assert_eq!(rt.llm.config().fallbacks.len(), 1);
        let frozen = rt.llm.config();
        config.profiles.retain(|p| p.id != "gpt");
        rt.refresh_kei_chat(&config);
        assert!(rt.llm.config().fallbacks.is_empty());
        assert!(!rt.llm.is_ready());
        assert_eq!(frozen.fallbacks.len(), 1);
    }
}
