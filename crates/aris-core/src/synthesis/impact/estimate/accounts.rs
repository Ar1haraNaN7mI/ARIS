//! Resolve the profile frozen at turn start, and only for opted-in KEI checks.
use super::{gateway, usage::Usage};
use crate::{load_kei_config, KeiConfig, Runtime};
use std::collections::HashMap;

pub(super) struct Accounts<'a> {
    rt: &'a Runtime,
    config: Option<KeiConfig>,
    keys: HashMap<(String, String, bool), Option<String>>,
}

impl<'a> Accounts<'a> {
    pub(super) fn new(rt: &'a Runtime, enabled: bool) -> Self {
        Self {
            rt,
            config: if enabled {
                load_kei_config(&rt.outer_home, &rt.config.kei).ok()
            } else {
                None
            },
            keys: HashMap::new(),
        }
    }

    pub(super) fn register(
        &mut self,
        lookup: &mut gateway::Lookup,
        profile: Option<&str>,
        prior: &Usage,
    ) {
        for id in &prior.request_ids {
            let key = profile
                .zip(prior.request_models.get(id))
                .and_then(|(profile, model)| {
                    self.key(profile, model, prior.backup_requests.contains_key(id))
                });
            // Register unresolvable IDs too: collisions must invalidate both claims.
            lookup.add(std::slice::from_ref(id), key);
        }
    }

    // Resolve just the route that actually handled this request. A missing
    // or reconfigured backup must not silently inherit the primary key.
    fn key(&mut self, profile: &str, model: &str, backup: bool) -> Option<String> {
        let config = self.config.as_ref()?;
        self.keys
            .entry((profile.into(), model.into(), backup))
            .or_insert_with(|| {
                let primary = config.profile(profile).ok()?;
                let candidate = if backup {
                    primary
                        .direct_backups(config)
                        .into_iter()
                        .find(|p| p.effective_model() == model)?
                } else {
                    primary
                };
                if candidate.effective_model() != model
                    || !gateway::official(&candidate.effective_url(config))
                {
                    return None;
                }
                let active = candidate
                    .resolve_single(config, &self.rt.llm.config(), &self.rt.outer_home)
                    .ok()?;
                (active.model == model && gateway::official(&active.base_url))
                    .then_some(active.api_key)
            })
            .clone()
    }
}

pub(super) fn append_models(models: &mut Vec<String>, incoming: Vec<String>) {
    for model in incoming {
        if !model.is_empty()
            && !model.contains("://")
            && !model.chars().any(char::is_control)
            && !crate::project_memory::sensitive(&model)
            && !models.contains(&model)
        {
            models.push(model);
        }
    }
}
