//! A durable dispatch binds the admin turn to exact worker sessions. Worker
//! turns are appended from their own streams, never reconstructed by time.
use super::{admin_workers, continuation::Continuation, now, Team, TeamAgent};
use crate::{synthesis::impact::estimate::official, KeiConfig};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

mod action;
pub(super) use action::{Launch, Scheduled};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Action {
    pub(crate) kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) links: Vec<Link>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Link {
    pub(crate) tunnel_id: String,
    pub(crate) message_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) id: String,
    pub(crate) at: String,
    pub(crate) admin_session: String,
    pub(crate) admin_turn: String,
    pub(crate) roles: Vec<Role>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Role {
    pub(crate) agent_id: String,
    pub(crate) session_id: String,
    pub(crate) name: String,
    pub(crate) profile_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) fallback_models: Vec<String>,
    pub(crate) selected: bool,
    pub(crate) previous_turn: Option<String>,
    pub(crate) previous_status: String,
    pub(crate) turns: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) actions: BTreeMap<String, Action>,
}

/// Freeze only usable public model identifiers. Do not resolve a key, store
/// gateway details or silently price just part of a configured route.
pub(crate) fn models(kei: &KeiConfig, profile_id: &str) -> (Option<String>, Vec<String>) {
    let Ok(primary) = kei.profile(profile_id) else {
        return (None, vec![]);
    };
    let backups = primary.direct_backups(kei);
    if backups.len() != primary.fallback_profile_ids.len() {
        return (None, vec![]);
    }
    let identifier = |p: &crate::kei::ModelProfileConfig| {
        let model = p.effective_model();
        (official(&p.effective_url(kei))
            && !model.trim().is_empty()
            && !model.contains("://")
            && !model.chars().any(char::is_control)
            && !crate::project_memory::sensitive(&model))
        .then_some(model)
    };
    let Some(model) = identifier(&primary) else {
        return (None, vec![]);
    };
    let Some(fallbacks) = backups.iter().map(identifier).collect::<Option<Vec<_>>>() else {
        return (None, vec![]);
    };
    (Some(model), fallbacks)
}

/// Called inside the admin decision transaction, after assigning real
/// sessions to additions but before the workers' old statuses are reset.
pub(super) fn record(
    team: &mut Team,
    previous: &Continuation,
    turn: &str,
    selected: &HashSet<String>,
    kei: &KeiConfig,
) -> Result<()> {
    if selected.is_empty() || !admin_workers(team).any(|a| a.status == "completed") {
        return Ok(());
    }
    let admin = team.admin.as_ref().context("缺少管理员会话")?;
    ensure!(
        !turn.trim().is_empty() && !admin.request_id.is_empty() && !admin.session_id.is_empty(),
        "缺少本轮派工标识"
    );
    ensure!(
        !team.followups.iter().any(|plan| plan.id == admin.request_id
            || (plan.admin_session == admin.session_id && plan.admin_turn == turn)),
        "本轮分工已保存"
    );
    let roles = admin_workers(team)
        .map(|agent| {
            let (status, prior) = previous.previous(agent);
            let (model, fallback_models) = models(kei, &agent.profile_id);
            Role {
                agent_id: agent.id.clone(),
                session_id: agent.session_id.clone(),
                name: agent.name.clone(),
                profile_id: agent.profile_id.clone(),
                model,
                fallback_models,
                selected: selected.contains(&agent.id),
                previous_turn: prior.map(str::to_owned),
                previous_status: status.into(),
                turns: Vec::new(),
                actions: BTreeMap::new(),
            }
        })
        .collect();
    team.followups.push(Plan {
        id: admin.request_id.clone(),
        at: now(),
        admin_session: admin.session_id.clone(),
        admin_turn: turn.into(),
        roles,
    });
    Ok(())
}

/// This handle lives only as long as the reserved admin execution. A manual
/// retry or refresh may still have the same admin metadata in the ledger.
#[derive(Clone)]
pub(super) struct ActiveRun {
    id: String,
    admin_session: String,
    admin_turn: String,
}

impl ActiveRun {
    pub(super) fn bind(team: &Team) -> Option<Self> {
        let admin = team.admin.as_ref()?;
        let plan = team.followups.last()?;
        (team.status == "planning"
            && admin.phase == "delegated"
            && admin.request_id == plan.id
            && admin.session_id == plan.admin_session
            && plan.roles.iter().all(|r| r.turns.is_empty()))
        .then(|| Self {
            id: plan.id.clone(),
            admin_session: plan.admin_session.clone(),
            admin_turn: plan.admin_turn.clone(),
        })
    }

    pub(super) fn started(&self, team: &mut Team, agent: &TeamAgent, turn: &str, action: Action) {
        if turn.is_empty() || !matches!(team.status.as_str(), "running" | "cancelling") {
            return;
        }
        let Some(plan) = team.followups.last_mut().filter(|plan| {
            plan.id == self.id
                && plan.admin_session == self.admin_session
                && plan.admin_turn == self.admin_turn
        }) else {
            return;
        };
        let Some(role) = plan
            .roles
            .iter_mut()
            .find(|role| role.agent_id == agent.id && role.session_id == agent.session_id)
        else {
            return;
        };
        if role.previous_turn.as_deref() != Some(turn) && !role.turns.iter().any(|id| id == turn) {
            role.turns.push(turn.into());
            role.actions.insert(turn.into(), action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        harness::{
            continuation,
            tests::{agent, team},
            AdminAssignment, TeamStore,
        },
        kei::{save_kei_config, ModelFamily, ModelProfileConfig},
        tests::RuntimeFixture,
    };
    use serde_json::json;

    fn profiles() -> KeiConfig {
        let mut primary = ModelProfileConfig::new(ModelFamily::Gpt, "primary");
        primary.base_url = Some("https://kei-code.com/v1".into());
        primary.instructions = "private profile instructions".into();
        let mut backup = primary.clone();
        backup.id = "alternative".into();
        backup.model = "second".into();
        primary.fallback_profile_ids = vec![backup.id.clone()];
        KeiConfig {
            profiles: vec![primary, backup],
            ..Default::default()
        }
    }

    fn planning() -> Team {
        let mut t = team(vec![
            agent("controller", &[], &[]),
            agent("source", &[], &[]),
            agent("editor", &["source"], &[]),
        ]);
        for a in &mut t.agents {
            a.session_id = format!("{}-session", a.id);
            a.profile_id = "gpt".into();
            a.status = "completed".into();
            a.output = "private output".into();
        }
        t.status = "planning".into();
        t.admin = Some(
            serde_json::from_value(json!({
                "request_id":"request","session_id":"controller-session","profile_id":"gpt",
                "model_id":"primary","family":"gpt","phase":"planning","response":""
            }))
            .unwrap(),
        );
        t
    }

    fn assignment() -> AdminAssignment {
        AdminAssignment {
            agent_id: "editor".into(),
            instruction: "private assignment".into(),
        }
    }

    #[test]
    fn shared_model_names_require_an_entire_official_route() {
        let mut config = profiles();
        assert_eq!(
            models(&config, "codex"),
            (Some("primary".into()), vec!["second".to_string()])
        );
        for invalid in [
            "https://example.org/path",
            "sk-example-secret-string",
            "line\nbreak",
        ] {
            config.profiles[1].model = invalid.into();
            assert_eq!(models(&config, "gpt"), (None, vec![]));
        }
        config = profiles();
        config.profiles[1].base_url = Some("https://kei-code.com/v1/responses".into());
        assert_eq!(models(&config, "gpt"), (None, vec![]));
        config.profiles[1].base_url = Some("https://elsewhere.example/v1".into());
        assert_eq!(models(&config, "gpt"), (None, vec![]));
        config.profiles[0].base_url = config.profiles[1].base_url.clone();
        assert_eq!(models(&config, "gpt"), (None, vec![]));
        assert_eq!(models(&config, "unknown"), (None, vec![]));
    }

    #[test]
    fn checked_assignment_persists_exact_worker_turns_and_keeps_history_separate() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let rt = &fixture.runtime;
        let t = planning();
        rt.teams.save(&t).unwrap();
        save_kei_config(&rt.outer_home, &profiles()).unwrap();
        let prior = continuation::inspect(rt, &t).unwrap();
        let saved = rt
            .teams
            .finish_admin_checked(
                rt,
                &t.id,
                "request",
                "private admin response",
                vec![],
                vec![assignment()],
                Some((&prior, "admin-turn")),
            )
            .unwrap();
        let plan = &saved.followups[0];
        assert_eq!(plan.id, "request");
        assert_eq!(plan.admin_session, "controller-session");
        assert_eq!(plan.admin_turn, "admin-turn");
        assert_eq!(plan.roles.len(), 2);
        assert!(!plan.roles[0].selected && plan.roles[1].selected);
        assert_eq!(plan.roles[1].previous_status, "unverified");
        assert_eq!(plan.roles[1].model.as_deref(), Some("primary"));
        assert_eq!(plan.roles[1].fallback_models, ["second"]);
        let payload = serde_json::to_string(plan).unwrap();
        assert!(!payload.contains("private") && !payload.contains("https://"));
        let run = ActiveRun::bind(&saved).unwrap();
        let editor = &saved.agents[2];
        rt.teams
            .mutate(&t.id, |t| {
                t.status = "running".into();
                let mut wrong = editor.clone();
                wrong.session_id = "other-session".into();
                run.started(t, &wrong, "ignore", Action::plain("work"));
                for turn in ["first", "first", "cowork", "continued"] {
                    run.started(t, editor, turn, Action::plain("work"));
                }
                run.started(t, editor, "first", Action::plain("resume"));
                t.status = "failed".into();
                run.started(t, editor, "after-failure", Action::plain("work"));
                Ok(())
            })
            .unwrap();
        let reopened = TeamStore::from_directory(
            rt.workspace_outer.join("teams"),
            rt.workspace_root.clone(),
            false,
        )
        .unwrap();
        let mut loaded = reopened.read(&t.id).unwrap();
        assert!(ActiveRun::bind(&loaded).is_none());
        let old = loaded.followups[0].clone();
        assert_eq!(old.roles[1].turns, ["first", "cowork", "continued"]);
        assert_eq!(old.roles[1].actions.len(), 3);
        assert_eq!(old.roles[1].actions["first"].kind, "work");
        let mut legacy = serde_json::to_value(&old).unwrap();
        legacy["roles"][1]
            .as_object_mut()
            .unwrap()
            .remove("actions");
        let legacy = serde_json::from_value::<Plan>(legacy).unwrap();
        assert!(legacy.roles[1].actions.is_empty());
        assert!(serde_json::to_value(legacy).unwrap()["roles"][1]
            .get("actions")
            .is_none());
        assert!(old.roles[0].turns.is_empty());
        loaded.status = "running".into();
        let mut later = old.clone();
        later.id = "new-request".into();
        later.admin_turn = "later-admin-turn".into();
        later.roles[1].turns.clear();
        later.roles[1].actions.clear();
        loaded.followups.push(later);
        run.started(&mut loaded, editor, "wrong-run", Action::plain("work"));
        assert_eq!(loaded.followups[0], old);
        assert!(loaded.followups[1].roles[1].turns.is_empty());
    }

    #[test]
    fn no_history_for_first_dispatch_direct_answer_or_rejected_plan() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let rt = &fixture.runtime;
        let t = planning();
        let legacy = serde_json::to_value(&t).unwrap();
        assert!(legacy.get("followups").is_none());
        assert!(serde_json::from_value::<Team>(legacy)
            .unwrap()
            .followups
            .is_empty());
        rt.teams.save(&t).unwrap();
        let prior = continuation::inspect(rt, &t).unwrap();
        let finish = |id: &str, assignments, previous| {
            rt.teams
                .finish_admin_checked(rt, &t.id, id, "reply", vec![], assignments, previous)
        };
        assert!(finish("stale", vec![assignment()], Some((&prior, "t1"))).is_err());
        assert!(finish(
            "request",
            vec![assignment(), assignment()],
            Some((&prior, "t2"))
        )
        .is_err());
        assert!(rt.teams.read(&t.id).unwrap().followups.is_empty());
        assert!(finish("request", vec![], Some((&prior, "t3")))
            .unwrap()
            .followups
            .is_empty());
        rt.teams.save(&t).unwrap();
        assert!(finish("request", vec![assignment()], None)
            .unwrap()
            .followups
            .is_empty());
        let mut fresh = t.clone();
        fresh.agents[1].status = "pending".into();
        fresh.agents[2].status = "pending".into();
        fresh.agents[2].depends_on.clear();
        rt.teams.save(&fresh).unwrap();
        let initial = continuation::inspect(rt, &fresh).unwrap();
        assert!(
            finish("request", vec![assignment()], Some((&initial, "t4")))
                .unwrap()
                .followups
                .is_empty()
        );
    }
}
