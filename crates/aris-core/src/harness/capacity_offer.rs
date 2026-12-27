//! Surface spare capacity during an existing worker request. A recorded
//! opportunity authorizes only its owner's native turn; admission is checked
//! again in the same transaction that creates a co-work invitation.
use super::{capacity, Runtime, Team, TeamStore};
use aris_protocol::TeamTaskOwner;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;

const KIND: &str = "capacity_offer";
const MIN_OPERATIONS: usize = 2;

/// This is fixed by the scheduler before opening the model turn. No
/// instruction from the model can turn an idle check into the main task.
#[derive(Clone)]
pub(crate) enum SideTurn {
    Ordinary,
    Idle(Vec<(String, String)>),
}

impl SideTurn {
    pub(super) fn scope(team: &Team, actor: &str, invitations: &[String]) -> Self {
        let idle: Vec<_> = team
            .tunnels
            .iter()
            .flat_map(|t| {
                t.messages
                    .iter()
                    .filter(move |m| {
                        m.to == actor
                            && m.idle_only
                            && m.kind == "cowork_invite"
                            && invitations.contains(&m.id)
                    })
                    .map(move |m| (t.id.clone(), m.id.clone()))
            })
            .collect();
        // An explicitly requested ordinary assignment may have joined
        // before admission. Do not strand its replies behind a restricted
        // helper turn. Its own permissions and approval rules still apply.
        if idle.is_empty() || idle.len() != invitations.len() {
            Self::Ordinary
        } else {
            Self::Idle(idle)
        }
    }

    pub(crate) fn idle_only(&self) -> bool {
        matches!(self, Self::Idle(_))
    }

    pub(crate) fn visible(name: &str) -> bool {
        matches!(
            name,
            "agent_tunnel"
                | "web_fetch"
                | "web_crawl"
                | "read_file"
                | "list_dir"
                | "glob"
                | "grep"
                | "skill_list"
                | "skill_search"
                | "skill_recommend"
                | "skill_load"
                | "project_results"
                | "project_memory_search"
        )
    }

    pub(crate) fn allows(&self, name: &str, args: &serde_json::Value) -> bool {
        let Self::Idle(ids) = self else { return true };
        if name != "agent_tunnel" {
            return Self::visible(name);
        }
        match args["action"].as_str() {
            Some("read" | "sources" | "read_source") => true,
            Some("accept_work" | "complete_work" | "decline_work") => ids
                .iter()
                .any(|(t, m)| args["tunnel_id"] == *t && args["reply_to"] == *m),
            _ => false,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Offer {
    pub(crate) session_id: String,
    pub(crate) task_id: String,
    pub(crate) turn_id: String,
    pub(crate) available: Vec<String>,
    blocked: Vec<String>,
    progress: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) early: bool,
}

impl Offer {
    pub(crate) fn valid(&self) -> bool {
        !self.session_id.is_empty()
            && !self.task_id.is_empty()
            && !self.turn_id.is_empty()
            && !self.blocked.is_empty()
            && !self.available.is_empty()
            && (if self.early {
                self.progress == 1
            } else {
                self.progress >= MIN_OPERATIONS
            })
    }
}

fn last(team: &Team, actor: &str) -> Option<usize> {
    team.events
        .iter()
        .enumerate()
        .rev()
        .take_while(|(_, e)| e.kind != "started")
        .find(|(_, e)| e.kind == KIND && e.agent_id.as_deref() == Some(actor))
        .map(|(index, _)| index)
}

pub(crate) fn allowed(team: &Team, actor_id: &str, turn_id: &str) -> Vec<String> {
    let Some(at) = last(team, actor_id) else {
        return vec![];
    };
    let Ok(offer) = serde_json::from_str::<Offer>(&team.events[at].message) else {
        return vec![];
    };
    if turn_id.is_empty()
        || offer.turn_id != turn_id
        || !offer.valid()
        || !team.agents.iter().any(|a| {
            a.id == actor_id
                && a.status == "running"
                && a.session_id == offer.session_id
                && a.task_id.as_deref() == Some(&offer.task_id)
        })
    {
        return vec![];
    }
    offer.available
}

#[derive(Default)]
pub(crate) struct Opportunity {
    inspected: usize,
    offered: bool,
}

impl Opportunity {
    pub(crate) async fn next(
        &mut self,
        rt: &Arc<Runtime>,
        owner: &TeamTaskOwner,
        task_id: &str,
        turn_id: &str,
        progress: usize,
    ) -> Option<String> {
        if self.offered || progress <= self.inspected {
            return None;
        }
        self.inspected = progress;
        let rt = rt.clone();
        let actor = owner.agent_id.clone();
        let team_id = owner.team_id.clone();
        let turn = turn_id.to_owned();
        let task = task_id.to_owned();
        let packet = tokio::task::spawn_blocking(move || {
            let early = progress < MIN_OPERATIONS;
            if early && !crate::workflow_reviewer::assists::has_history(&rt) {
                return None;
            }
            let snapshot = rt.teams.read(&team_id).ok()?;
            if last(&snapshot, &actor).is_some() {
                return None;
            }
            let mut available = capacity::offer(&rt, &snapshot, &actor);
            let mut recommendations = Default::default();
            if early && !available.is_empty() {
                recommendations = crate::workflow_reviewer::assists::earlier(&rt, &snapshot, &actor, &turn);
                available.retain(|id| recommendations.contains_key(id));
            }
            if available.is_empty() {
                return None;
            }
            let mut packet = None;
            rt.teams.mutate(&team_id, |team| {
                let Some(worker) = team.agents.iter().find(|a| a.id == actor && a.status == "running"
                    && a.task_id.as_deref() == Some(&task)) else { return Ok(()) };
                if last(team, &actor).is_some() {
                    return Ok(());
                }
                let available: Vec<_> = capacity::candidates(team, &actor)
                    .into_iter().filter(|id| available.contains(id)).collect();
                let blocked = capacity::blocked(team, &actor);
                if available.is_empty() || blocked.is_empty() {
                    return Ok(());
                }
                let hint = Offer {
                    session_id: worker.session_id.clone(), task_id: task, turn_id: turn,
                    available, blocked, progress, early,
                };
                let mut notice = json!({"work_sharing":{
                    "available":hint.available, "waiting_for_you":hint.blocked, "early":hint.early,
                    "guidance":"Admin found idle peers waiting for inputs. If independent read-only research, checking or calculation remains, delegate one concrete part now via agent_tunnel action=invite, idle_only=true, to one available ID, topic and text or data. List equally suitable available IDs in alternatives if useful. Keep your own work moving and integrate their actual findings. No edits, external actions, duplicate work or polling. If almost done, independence is required or no spare slot remains, finish yourself."
                }});
                if early {
                    recommendations.retain(|id, _| hint.available.contains(id));
                    notice["work_sharing"]["early_categories"] = json!(recommendations);
                    notice["work_sharing"]["timing"] = json!("Comparable project handbacks tended to arrive late. Share now only if one listed independent category is relevant to the current work.");
                }
                packet = Some(notice.to_string());
                TeamStore::event(team, Some(&actor), KIND, &serde_json::to_string(&hint)?);
                Ok(())
            }).ok()?;
            packet
        }).await.ok().flatten();
        self.offered = packet.is_some();
        packet
    }
}
