//! Freeze the approved KEI endpoint and backups before admission. Only the
//! non-secret receipt survives the run, never the resolved credentials.
use super::{
    consultation, policy, proposal_retention, role, ProposalFollowup, Team, TeamAgent, TeamStore,
    STALE,
};
use crate::{harness::recovery::needs_vision, KeiConfig, ModelProfileConfig, Runtime};
use anyhow::{ensure, Context, Result};
use serde_json::json;

impl ProposalFollowup {
    pub fn requested_profile_id(&self) -> &str {
        match self.route_profile_id.as_deref().unwrap_or(&self.profile_id) {
            "codex" => "gpt",
            id => id,
        }
    }
}

pub(crate) struct Route {
    pub(crate) profile: ModelProfileConfig,
    pub(crate) config: aris_llm::LlmConfig,
    team_id: String,
    agent_id: String,
    session_id: String,
    original_profile_id: String,
    message_id: String,
}

impl Route {
    pub(in crate::harness) fn prepare(
        rt: &Runtime,
        team: &Team,
        request: &ProposalFollowup,
        kei: &KeiConfig,
    ) -> Result<Box<Self>> {
        let mut profile = match &request.route_profile_id {
            Some(id) => kei.selected_profile(id)?,
            None => kei.profile(&request.profile_id)?,
        };
        let config = profile.resolve(kei, &rt.llm.config(), &rt.outer_home)?;
        // The visible choice covers the endpoint and generation settings,
        // never another role's hidden instructions or scientific identity.
        if request.route_profile_id.is_some() {
            if let Ok(original) = kei.profile(&request.profile_id) {
                profile.name = original.name;
                profile.instructions = original.instructions;
            } else {
                profile.name.clear();
                profile.instructions.clear();
            }
        }
        let route = Box::new(Self {
            profile,
            config,
            team_id: request.team_id.clone(),
            agent_id: request.agent_id.clone(),
            session_id: request.session_id.clone(),
            original_profile_id: request.profile_id.clone(),
            message_id: String::new(),
        });
        route.check_author(team)?;
        Ok(route)
    }

    fn check_author(&self, team: &Team) -> Result<()> {
        let author = role(team, &self.agent_id, &self.session_id).context(STALE)?;
        ensure!(
            team.id == self.team_id && author.profile_id == self.original_profile_id,
            STALE
        );
        ensure!(
            !needs_vision(author) || self.profile.vision,
            "原作者需要支持视觉输入的模型。"
        );
        Ok(())
    }

    // The preview's temporary message has a different ID. Bind only after
    // staging under the team and project memory locks.
    pub(in crate::harness) fn bind(&mut self, team: &mut Team) -> Result<()> {
        self.check_author(team)?;
        let message = team.messages.last().context(STALE)?;
        ensure!(
            !message.queued
                && message.agent_id.as_ref() == Some(&self.agent_id)
                && policy(team, message).is_some()
                && self.message_id.is_empty(),
            STALE
        );
        self.message_id.clone_from(&message.id);
        TeamStore::event(
            team,
            Some(&self.agent_id),
            "proposal_followup_route",
            &json!({
                "message_id": self.message_id,
                "session_id": self.session_id,
                "original_profile_id": self.original_profile_id,
                "profile_id": self.profile.id,
                "model": self.config.model,
            })
            .to_string(),
        );
        Ok(())
    }

    pub(crate) fn matches(
        &self,
        team: &Team,
        agent: &TeamAgent,
        task_id: &str,
        plan: &super::Policy,
    ) -> bool {
        agent.id == self.agent_id
            && self.check_author(team).is_ok()
            && proposal_retention::is_active(team)
            && consultation::active(team, agent, task_id)
            && team
                .messages
                .iter()
                .rev()
                .find(|m| !m.queued)
                .is_some_and(|m| m.id == self.message_id && policy(team, m).as_ref() == Some(plan))
    }
}
