//! Provenance is captured when a revision is committed. Never accept author
//! fields from a tool request, or resolve old versions against today's roster.
use super::{sensitive, CollaborationEvidence};
use crate::{harness::Team, Runtime, Session, SessionEvent};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Actor {
    pub kind: String,
    pub via: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The open model turn that issued the save. User declarations and
    /// historical records without a turn must never inherit a later receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<CollaborationEvidence>,
}

// A conversation's title can come from a pasted first message. A stable ID
// is sufficient to identify it if that title contains credentials.
pub(super) fn label(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && !sensitive(text)).then(|| text.to_owned())
}

impl Actor {
    fn new(kind: &str, via: &str) -> Self {
        Self {
            kind: kind.into(),
            via: via.into(),
            session_id: None,
            turn_id: None,
            session_name: None,
            team_id: None,
            team_name: None,
            agent_id: None,
            agent_name: None,
            model: None,
            evidence: None,
        }
    }

    pub fn user(via: &str) -> Self {
        Self::new("user", via)
    }

    pub fn legacy() -> Self {
        Self::new("unknown", "legacy")
    }

    pub fn agent() -> Self {
        Self::new("agent", "chat")
    }

    pub(crate) fn user_chat(session: &Session) -> Self {
        let mut actor = Self::user("chat");
        actor.session_id = Some(session.id.clone());
        actor.session_name = chat_title(session);
        actor
    }

    fn in_team(mut self, team: &Team, session_id: Option<&str>) -> Self {
        self.via = "team".into();
        self.team_id = Some(team.id.clone());
        self.team_name = label(&team.name);
        if let Some(id) = session_id.filter(|id| !id.is_empty()) {
            self.session_id = Some(id.into());
            if let Some(agent) = team.agents.iter().find(|a| a.session_id == id) {
                self.agent_id = label(&agent.id);
                self.agent_name = label(&agent.name);
            } else if team
                .admin
                .as_ref()
                .is_some_and(|admin| admin.session_id == id)
            {
                // An administrator added to an existing team may have a
                // dedicated session without a corresponding worker row.
                self.agent_name = Some("ARIS".into());
            }
        }
        self
    }

    pub fn user_admin(team: &Team) -> Self {
        let session = team.admin.as_ref().map(|admin| admin.session_id.as_str());
        Self::user("team").in_team(team, session)
    }

    /// A user message to a worker is authored by the user. An untargeted
    /// message belongs to the team, not to the first agent that happens to run.
    pub fn user_team(team: &Team, target: Option<&str>) -> Self {
        let session = target
            .and_then(|id| team.agents.iter().find(|agent| agent.id == id))
            .map(|agent| agent.session_id.as_str());
        Self::user("team").in_team(team, session)
    }
}

fn chat_title(session: &Session) -> Option<String> {
    session
        .name
        .as_deref()
        .or_else(|| {
            session.events.iter().find_map(|event| match event {
                SessionEvent::UserMessage { text, .. } => text.trim().lines().next(),
                _ => None,
            })
        })
        .and_then(label)
}

impl Runtime {
    /// ToolContext.agent_id is the durable session ID, not an agent name.
    pub(crate) fn memory_agent_actor(&self, session_id: &str) -> Actor {
        let mut actor = Actor::agent();
        if !self.session_id_in_project(session_id) {
            return actor;
        }
        actor.session_id = Some(session_id.into());
        if let Some(team) = self.teams.cached_session_team(session_id) {
            actor = actor.in_team(&team, Some(session_id));
        }
        if let Ok(session) = self.sessions.get_or_load(session_id) {
            let chat = session.read();
            actor.session_name = if actor.team_id.is_some() {
                // Worker prompts are briefs, never conversation titles.
                chat.name.as_deref().and_then(label)
            } else {
                chat_title(&chat)
            };
            if let Some(SessionEvent::TurnStart {
                id,
                model_id,
                profile_id,
                ..
            }) = chat.events.iter().rev().find(|event| {
                matches!(
                    event,
                    SessionEvent::TurnStart { .. } | SessionEvent::TurnEnd { .. }
                )
            }) {
                actor.turn_id = label(id);
                actor.model = model_id.as_deref().and_then(label);
                if actor.team_id.is_none() {
                    actor.agent_name = profile_id.as_deref().and_then(label);
                }
            }
        }
        actor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{tests::RuntimeFixture, SessionSettings};
    use aris_tools::ToolContext;
    use serde_json::json;

    fn start_turn(chat: &mut Session, model: &str) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        chat.append(SessionEvent::TurnStart {
            id: id.clone(),
            at: chrono::Utc::now(),
            profile_id: Some("gpt".into()),
            model_id: Some(model.into()),
            family: None,
        });
        id
    }

    #[test]
    fn chat_declarations_keep_the_original_title_and_never_borrow_another_project() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let rt = &fixture.runtime;
        let chat = rt.sessions.create();
        let id = chat.read().id.clone();
        chat.write().rename("品牌初稿");
        start_turn(&mut chat.write(), "model-a");
        let turn = start_turn(&mut chat.write(), "model-b");
        let actor = Actor::user_chat(&chat.read());
        assert_eq!(
            rt.remember_declaration_as("记住：品牌 | 天青色", actor)
                .unwrap()["saved"],
            true
        );
        chat.write().rename("新版规范");
        let actor = &rt.project_memory.history(None).unwrap()[0].actor;
        assert_eq!(actor.kind, "user");
        assert_eq!(actor.session_name.as_deref(), Some("品牌初稿"));
        assert_eq!(actor.session_id.as_deref(), Some(id.as_str()));
        assert!(actor.turn_id.is_none());
        let frozen = rt.memory_agent_actor(&id);
        assert_eq!(frozen.model.as_deref(), Some("model-b"));
        assert_eq!(frozen.turn_id.as_deref(), Some(turn.as_str()));
        chat.write().append(SessionEvent::TurnEnd {
            id: turn,
            at: chrono::Utc::now(),
        });
        assert!(rt.memory_agent_actor(&id).turn_id.is_none());
        chat.write().cwd = Some(rt.outer_home.to_string_lossy().into_owned());
        assert_eq!(rt.memory_agent_actor(&id), Actor::agent());
    }

    #[tokio::test]
    async fn tool_writes_use_the_actual_lane_and_keep_user_targets_distinct() {
        let fixture = RuntimeFixture::new(SessionSettings::default(), true);
        let rt = &fixture.runtime;
        let spec = serde_json::from_value(json!({
            "name":"调研报告", "goal":"审阅资料",
            "agents":[{"id":"first","name":"调研员","profile_id":"gpt"},
                      {"id":"check","name":"审稿人","profile_id":"gpt"}]
        }))
        .unwrap();
        let team = rt.teams.create(rt, spec).unwrap();
        let sid = &team.agents[1].session_id;
        let chat = rt.sessions.get_or_load(sid).unwrap();
        let turn = start_turn(&mut chat.write(), "frozen-model");
        let ctx = ToolContext {
            agent_id: sid.clone(),
            cwd: rt.workspace_root.clone(),
            workspace_outer: rt.workspace_outer.clone(),
            outer_home: rt.outer_home.clone(),
            cancel: tokio::sync::watch::channel(false).1,
        };
        let save = rt.tools.get(crate::project_memory::SAVE).unwrap();
        save.call(json!({"title":"引用","content":"原始来源", "actor":{"kind":"user","agent_id":"first","turn_id":"forged"}}), &ctx).await.unwrap();
        start_turn(&mut chat.write(), "later-model");
        let recipient = Actor::user_team(&team, Some("check"));
        assert_eq!(recipient.kind, "user");
        assert_eq!(recipient.agent_id.as_deref(), Some("check"));
        assert!(Actor::user_team(&team, None).agent_id.is_none());
        rt.teams
            .mutate(&team.id, |t| {
                t.name = "已改名".into();
                t.agents[1].name = "编辑".into();
                Ok(())
            })
            .unwrap();
        let actor = &rt.project_memory.history(None).unwrap()[0].actor;
        assert_eq!(actor.kind, "agent");
        assert_eq!(actor.via, "team");
        assert_eq!(actor.session_id.as_ref(), Some(sid));
        assert_eq!(actor.team_id.as_ref(), Some(&team.id));
        assert_eq!(actor.team_name.as_deref(), Some("调研报告"));
        assert_eq!(actor.agent_name.as_deref(), Some("审稿人"));
        assert_eq!(actor.agent_id.as_deref(), Some("check"));
        assert_eq!(actor.model.as_deref(), Some("frozen-model"));
        assert_eq!(actor.turn_id.as_ref(), Some(&turn));
        let legacy: Actor =
            serde_json::from_value(json!({"kind":"agent","via":"team","session_id":sid})).unwrap();
        assert!(legacy.turn_id.is_none());
    }
}
