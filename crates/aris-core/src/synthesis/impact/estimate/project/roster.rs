//! Read the same archived and active identities as the project sidebar.
//! No transcript is promoted to a live chat and no team controller is opened.
use super::Tasks;
use crate::{
    harness::foreign_team_session, project_memory::sensitive, projects, Runtime, TaskState,
};
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, Serialize, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Owner {
    pub(super) kind: &'static str,
    pub(super) id: Option<String>,
    pub(super) name: String,
    pub(super) archived: bool,
    pub(super) session_id: Option<String>,
    pub(super) agent_id: Option<String>,
    pub(super) lane: String,
    pub(super) stage: &'static str,
}

impl Owner {
    fn unknown() -> Self {
        Self {
            kind: "unassigned",
            id: None,
            name: "归属待核对".into(),
            archived: false,
            session_id: None,
            agent_id: None,
            lane: "归属待核对".into(),
            stage: "unassigned",
        }
    }

    fn background(stage: &str) -> Self {
        let (stage, lane) = match stage {
            "planner" => ("planner", "任务规划"),
            "reviewer" => ("reviewer", "工作流复盘"),
            "optimizer" => ("optimizer", "规则优化"),
            "memory_sync" => ("memory_sync", "项目记忆复核"),
            "connection-test" => ("connection-test", "连接测试"),
            "admin" | "worker" | "chat" => return Self::unknown(),
            _ => ("other", "其他后台请求"),
        };
        Self {
            kind: "background",
            name: "项目后台".into(),
            stage,
            lane: lane.into(),
            ..Self::unknown()
        }
    }
}

#[derive(Default)]
pub(super) struct Roster {
    sessions: HashMap<String, Owner>,
    tasks: BTreeMap<Owner, Tasks>,
    incomplete: bool,
}

// Sidebar titles can come from the opening message. Do not copy a pasted
// credential, URL with parameters, terminal escapes or an invalid identity.
fn safe(text: &str) -> bool {
    !text.trim().is_empty()
        && !text.contains("://")
        && !text.chars().any(char::is_control)
        && !sensitive(text)
}

fn valid_id(text: &str) -> bool {
    safe(text) && !text.contains(['/', '\\', ':']) && !text.contains("..")
}

fn label(text: &str, fallback: &str) -> String {
    if safe(text) {
        text.trim().to_owned()
    } else {
        fallback.to_owned()
    }
}

impl Roster {
    #[cfg(test)]
    pub(super) fn read(rt: &Runtime) -> Result<Self> {
        Self::from_tasks(rt, crate::model_usage::project_receipts(rt, |_| {})?)
    }

    pub(super) fn from_tasks(rt: &Runtime, tasks: Vec<crate::TaskRecord>) -> Result<Self> {
        let mut roster = Self::default();
        // Reserve every team-owned session, including archived teams and
        // damaged ledgers. A worker's opening brief is never a chat title.
        let mut reserved: HashSet<String> = tasks
            .iter()
            .filter(|t| t.owner.is_some())
            .filter_map(|t| t.session_id.clone())
            .collect();
        let mut claimed = HashSet::new();
        let mut conflicts = HashSet::new();
        let skipped = projects::visit_teams(&rt.workspace_outer, |team| {
            let members: HashSet<_> = team
                .agents
                .iter()
                .chain(&team.admin)
                .map(|m| &m.session_id)
                .filter(|sid| !sid.is_empty())
                .collect();
            for sid in &members {
                reserved.insert((*sid).clone());
                if !claimed.insert((*sid).clone()) {
                    conflicts.insert((*sid).clone());
                }
            }
            if members.iter().any(|sid| {
                !valid_id(sid) || foreign_team_session(&rt.sessions, &rt.workspace_root, sid)
            }) {
                roster.incomplete = true;
                return;
            }
            let admin = team
                .admin
                .as_ref()
                .map(|a| a.session_id.as_str())
                .filter(|s| !s.is_empty());
            let base = Owner {
                kind: "team",
                id: Some(team.id),
                name: label(&team.name, "协作会话"),
                archived: team.archived || team.status == "archived",
                ..Owner::unknown()
            };
            let mut agent_ids = HashSet::new();
            let mut sessions = HashSet::new();
            for agent in &team.agents {
                let sid = &agent.session_id;
                if sid.is_empty() {
                    continue;
                }
                let Some(id) = agent.id.as_ref().filter(|id| valid_id(id)) else {
                    conflicts.insert(sid.clone());
                    continue;
                };
                if !agent_ids.insert(id) || !sessions.insert(sid.as_str()) {
                    conflicts.extend(members.into_iter().cloned());
                    return;
                }
                let is_admin = admin == Some(sid.as_str());
                roster.sessions.insert(
                    sid.clone(),
                    Owner {
                        session_id: Some(sid.clone()),
                        agent_id: Some(id.clone()),
                        lane: label(
                            agent.name.as_deref().unwrap_or(""),
                            if is_admin { "Admin" } else { "智能体" },
                        ),
                        stage: if is_admin { "admin" } else { "worker" },
                        ..base.clone()
                    },
                );
            }
            if let Some(sid) = admin.filter(|sid| !sessions.contains(sid)) {
                roster.sessions.insert(
                    sid.into(),
                    Owner {
                        session_id: Some(sid.into()),
                        lane: "Admin".into(),
                        stage: "admin",
                        ..base
                    },
                );
            }
        })?;
        roster.incomplete |= skipped;
        for task in &tasks {
            if let (Some(owner), Some(sid)) = (&task.owner, &task.session_id) {
                if let Some(current) = roster.sessions.get(sid) {
                    if !rt.task_in_project(task)
                        || current.id.as_ref() != Some(&owner.team_id)
                        || current.agent_id.as_ref() != Some(&owner.agent_id)
                    {
                        conflicts.insert(sid.clone());
                    }
                }
            }
        }
        roster.incomplete |= !conflicts.is_empty();
        for sid in conflicts {
            roster.sessions.remove(&sid);
        }
        for chat in rt.sessions.matching_summaries(true, false, |s| {
            !reserved.contains(&s.id) && projects::in_project(s.cwd.as_deref(), &rt.workspace_root)
        })? {
            if !valid_id(&chat.id) {
                roster.incomplete = true;
                continue;
            }
            let name = label(&chat.title, "普通聊天");
            roster.sessions.insert(
                chat.id.clone(),
                Owner {
                    kind: "chat",
                    id: Some(chat.id.clone()),
                    name: name.clone(),
                    archived: chat.archived,
                    session_id: Some(chat.id),
                    agent_id: None,
                    lane: name,
                    stage: "chat",
                },
            );
        }

        // A task can have many runs and HTTP retries. Only its last committed
        // TaskState is counted, including tasks which made no model request.
        for task in tasks {
            let sid = task.session_id.as_deref().filter(|id| valid_id(id));
            if (task.owner.is_none() && sid.is_none()) || !rt.task_in_project(&task) {
                continue;
            }
            let current = sid.and_then(|s| roster.sessions.get(s));
            let owner = current
                .filter(|o| (o.kind == "team") == task.owner.is_some())
                .cloned()
                .unwrap_or_else(Owner::unknown);
            roster.incomplete |= owner.kind == "unassigned";
            let totals = roster.tasks.entry(owner).or_default();
            match task.state {
                TaskState::Completed => totals.completed += 1,
                TaskState::Failed => totals.failed += 1,
                TaskState::Cancelled => totals.cancelled += 1,
                TaskState::Queued
                | TaskState::Running
                | TaskState::Paused
                | TaskState::WaitingEvent
                | TaskState::WaitingApproval => totals.active += 1,
            }
        }
        Ok(roster)
    }

    pub(super) fn owner(&self, session: Option<&str>, stage: &str) -> Owner {
        let Some(sid) = session.filter(|id| !id.is_empty()) else {
            return Owner::background(stage);
        };
        let Some(owner) = self.sessions.get(sid) else {
            return Owner::unknown();
        };
        match stage {
            "reviewer" => Owner {
                session_id: None,
                agent_id: None,
                lane: "工作流复盘".into(),
                stage: "reviewer",
                ..owner.clone()
            },
            "admin" | "worker" if owner.kind == "chat" => Owner::unknown(),
            "admin" | "worker" | "chat" => owner.clone(),
            _ => Owner::unknown(),
        }
    }

    pub(super) fn tasks(&self) -> impl Iterator<Item = (&Owner, &Tasks)> {
        self.tasks.iter()
    }

    pub(super) fn incomplete(&self) -> bool {
        self.incomplete
    }
}
