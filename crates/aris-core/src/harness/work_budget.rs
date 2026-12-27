use super::{Team, TeamStore};
use aris_protocol::TeamTaskOwner;
use serde_json::Value;
use std::collections::{hash_map::DefaultHasher, HashSet};
use std::hash::{Hash, Hasher};

const MAX_ROLE_RENEWALS: usize = 2;

/// Peer follow-ups and the primary assignment share a role's grants until
/// the next dispatch. Advancing the admin clock never resets this count.
pub(crate) fn remaining_renewals(team: &Team, agent_id: &str) -> usize {
    let used = team
        .events
        .iter()
        .rev()
        .take_while(|event| event.kind != "started")
        .filter(|event| {
            event.kind == "worker_continued" && event.agent_id.as_deref() == Some(agent_id)
        })
        .count();
    MAX_ROLE_RENEWALS.saturating_sub(used)
}

/// Distinct successful operations in this native turn. Call IDs change on
/// every model response, even when it repeats exactly the same operation.
#[derive(Default)]
pub(crate) struct WorkReceipts {
    seen: HashSet<u64>,
    credited: usize,
    progress: usize,
    notice: bool,
}

impl WorkReceipts {
    pub fn observe(&mut self, name: &str, arguments: &Value) {
        let mut key = DefaultHasher::new();
        (name, arguments).hash(&mut key);
        if self.seen.insert(key.finish())
            && !matches!(name, "agent_tunnel" | "skill_load" | "tool_search")
        {
            self.progress += 1;
        }
    }

    pub fn progress(&self) -> usize {
        self.progress
    }

    pub fn fresh(&self) -> usize {
        self.seen.len() - self.credited
    }

    pub fn take_notice(&mut self) -> bool {
        std::mem::take(&mut self.notice)
    }

    pub fn renew(
        &mut self,
        store: &TeamStore,
        owner: Option<&TeamTaskOwner>,
        task_id: &str,
        reason: &str,
    ) -> anyhow::Result<bool> {
        let Some(owner) = owner.filter(|_| self.fresh() > 0) else {
            return Ok(false);
        };
        let mut renewed = false;
        store.mutate(&owner.team_id, |team| {
            let active_owner = team.agents.iter().any(|agent| {
                agent.id == owner.agent_id
                    && agent.status == "running"
                    && agent.task_id.as_deref() == Some(task_id)
            });
            if !active_owner
                || team.status != "running"
                || team.execution_budget.is_none()
                || team.admin.is_none()
            {
                return Ok(());
            }
            let remaining = remaining_renewals(team, &owner.agent_id);
            if remaining == 0 {
                return Ok(());
            }
            let next = MAX_ROLE_RENEWALS - remaining + 1;
            let fresh = self.fresh();
            let message = format!(
                "Continued native task {task_id} at its {reason} limit ({next}/{MAX_ROLE_RENEWALS}) after {fresh} distinct successful operations"
            );
            TeamStore::event(team, Some(&owner.agent_id), "worker_continued", &message);
            renewed = true;
            Ok(())
        })?;
        if renewed {
            self.credited = self.seen.len();
            self.notice = true;
        }
        Ok(renewed)
    }
}
