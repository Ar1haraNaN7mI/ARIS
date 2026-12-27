//! Recovery continues a failed dispatch in its original worker sessions.
//! The preview is local. Bindings, the before-run checkpoint and the new
//! running state are committed together under the same controller lease.
use super::{admin_workers, budget, selected_for_run, Preparation, Team, TeamAgent, TeamStore};
use crate::{KeiConfig, ModelProfileConfig, Runtime};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, sync::Arc};

mod history;
pub(super) use history::{admit, finish, settle, turn};
pub use history::{Record, Run};

#[cfg(test)]
mod tests;

#[derive(Debug, Serialize)]
pub struct Preview {
    pub workspace: String,
    pub id: String,
    pub revision: String,
    pub lanes: Vec<Lane>,
    pub retained: Vec<String>,
    pub blocked: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Lane {
    pub agent_id: String,
    pub session_id: String,
    pub profile_id: String,
    pub status: String,
    pub requires_vision: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub agent_id: String,
    pub profile_id: String,
}

#[derive(Clone, Copy)]
pub(super) struct Request<'a> {
    pub revision: &'a str,
    pub changes: &'a [Change],
}

fn needs_vision(agent: &TeamAgent) -> bool {
    agent.requires_vision
        || agent
            .model_choice
            .as_ref()
            .is_some_and(|c| c.requires_vision)
}

pub(super) fn bind(agent: &mut TeamAgent, profile: &ModelProfileConfig) -> Result<()> {
    agent.requires_vision = needs_vision(agent);
    ensure!(
        !agent.requires_vision || profile.vision,
        "角色 {} 需要支持视觉输入的模型",
        agent.name
    );
    agent.model_choice = None;
    agent.profile_id.clone_from(&profile.id);
    Ok(())
}

fn revision(team: &Team) -> Result<String> {
    // Scope the token to the durable team, not the absolute path spelling
    // used by a frontend. Only state that can affect the retry is included.
    // In particular HashMap iteration order is not stable across processes.
    let workers: Vec<_> = team
        .agents
        .iter()
        .map(|a| {
            (
                &a.id,
                &a.session_id,
                &a.subagent_id,
                &a.task_id,
                &a.run_id,
                &a.status,
                &a.profile_id,
                needs_vision(a),
                &a.depends_on,
                &a.files,
                &a.delivery,
            )
        })
        .collect();
    let bytes = serde_json::to_vec(&(
        "aris-lane-recovery-v1",
        &team.id,
        &team.created_at,
        &team.status,
        team.archived,
        team.events.len(),
        team.events.last(),
        &team.execution_budget,
        &team.dispatch_agent_ids,
        &team.usage_budget,
        &workers,
        team.admin
            .as_ref()
            .map(|a| (&a.session_id, &a.request_id, &a.phase)),
        team.refresh_checkpoint.is_some(),
        team.messages.len(),
        team.checkpoints.len(),
    ))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn eligible(rt: &Runtime, team: &Team) -> Result<()> {
    ensure!(!team.archived, "请先恢复已归档的会话");
    ensure!(
        team.refresh_checkpoint.is_none(),
        "本轮属于交付更新队列，请在原队列预览并续办，保留队列断点"
    );
    ensure!(
        !team.messages.iter().any(|m| m.queued),
        "仍有消息排队，请先处理排队消息"
    );
    ensure!(
        team.status != "waiting_input",
        "有角色正在等待补充信息，请在原泳道回答"
    );
    ensure!(
        team.status == "failed",
        "仅可恢复已停止且未完成的失败任务，请刷新会话"
    );
    let last_operation = team
        .events
        .iter()
        .rev()
        .find(|e| matches!(e.kind.as_str(), "started" | "admin_started"));
    ensure!(
        last_operation.is_none_or(|e| e.kind == "started"),
        "本轮 Admin 尚未执行分工，请回到主会话重新发送指令"
    );
    if let Some(admin) = &team.admin {
        ensure!(
            !team.agents.iter().any(|a| selected_for_run(team, a)
                && a.session_id == admin.session_id
                && a.status != "completed"),
            "请回到主会话继续 Admin 的指令"
        );
    }
    let mut failed = false;
    for a in admin_workers(team).filter(|a| selected_for_run(team, a)) {
        if a.status == "completed" {
            continue;
        }
        ensure!(
            matches!(a.status.as_str(), "failed" | "pending" | "cancelled"),
            "角色 {} 尚未停止或正在等待补充信息，请在原泳道处理",
            a.name
        );
        let session = rt
            .sessions
            .get_or_load(&a.session_id)
            .with_context(|| format!("找不到 {} 的原会话", a.name))?;
        ensure!(
            !session
                .read()
                .pending_mcp
                .as_ref()
                .is_some_and(|m| m.waiting()),
            "角色 {} 等待补充参数，请回到原泳道回答",
            a.name
        );
        for dep in &a.depends_on {
            ensure!(team.agents.iter().any(|d| &d.id == dep && (d.status == "completed" || selected_for_run(team, d))),
                "角色 {} 的前置任务尚未完成且不在本轮分工内，请先处理前置任务", a.name);
        }
        failed |= a.status == "failed";
    }
    ensure!(failed, "本轮没有可恢复的失败角色");
    budget::before_run(team)?;
    Ok(())
}

impl TeamStore {
    fn recovery_snapshot(&self, rt: &Runtime, id: &str) -> Result<Team> {
        ensure!(
            std::ptr::eq(self, Arc::as_ref(&rt.teams)),
            "当前项目已切换，请重新打开恢复面板"
        );
        let team = self.read(id)?;
        self.ensure_workspace(rt, &team)?;
        Ok(team)
    }

    /// Inspection must never interrupt a controller or update a checkpoint.
    pub fn recovery_history(&self, rt: &Runtime, id: &str) -> Result<Vec<Run>> {
        Ok(self.recovery_snapshot(rt, id)?.recoveries)
    }

    pub fn recovery_preview(&self, rt: &Runtime, id: &str) -> Result<Preview> {
        let team = self.recovery_snapshot(rt, id)?;
        let mut view = Preview {
            workspace: rt.workspace_root.display().to_string(),
            id: team.id.clone(),
            revision: revision(&team)?,
            lanes: vec![],
            retained: vec![],
            blocked: eligible(rt, &team)
                .and_then(|()| rt.project_budget()?.ensure_available())
                .err()
                .map(|err| err.to_string()),
        };
        for a in admin_workers(&team).filter(|a| selected_for_run(&team, a)) {
            if a.status == "completed" {
                view.retained.push(a.id.clone());
            } else if matches!(a.status.as_str(), "failed" | "pending" | "cancelled") {
                view.lanes.push(Lane {
                    agent_id: a.id.clone(),
                    session_id: a.session_id.clone(),
                    profile_id: a.profile_id.clone(),
                    status: a.status.clone(),
                    requires_vision: needs_vision(a),
                });
            }
        }
        Ok(view)
    }

    pub fn recover(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        revision: &str,
        changes: &[Change],
    ) -> Result<Team> {
        ensure!(
            Arc::ptr_eq(self, &runtime.teams),
            "当前项目已切换，请重新打开恢复面板"
        );
        self.ensure_workspace(&runtime, &self.read(id)?)?;
        let lease = self.run_lock(id)?;
        self.start_with_preview(
            runtime,
            id,
            lease.into(),
            Preparation::Recover(Request { revision, changes }),
            None,
            None,
        )
    }
}

impl Request<'_> {
    /// Called first on a private copy for connection validation, then again
    /// inside TeamStore::mutate. An error at either point leaves the team intact.
    pub(super) fn stage(&self, rt: &Runtime, team: &mut Team, config: &KeiConfig) -> Result<()> {
        ensure!(
            self.revision == revision(team)?,
            "分工或执行记录已变化，请重新查看恢复范围"
        );
        eligible(rt, team)?;
        let pending: HashSet<_> = admin_workers(team)
            .filter(|a| selected_for_run(team, a) && a.status != "completed")
            .map(|a| a.id.clone())
            .collect();
        let mut seen = HashSet::new();
        for change in self.changes {
            ensure!(
                pending.contains(&change.agent_id) && seen.insert(&change.agent_id),
                "只能为本轮未完成的角色各指定一次模型"
            );
            ensure!(!change.profile_id.trim().is_empty(), "请选择模型档案");
        }
        let mut changed = vec![];
        for a in &mut team.agents {
            if !pending.contains(&a.id) {
                continue;
            }
            let target = self
                .changes
                .iter()
                .find(|c| c.agent_id == a.id)
                .map_or(a.profile_id.as_str(), |c| c.profile_id.as_str());
            let profile = config
                .profile(target)
                .with_context(|| format!("请为 {} 选择可用档案", a.name))?;
            ensure!(
                !needs_vision(a) || profile.vision,
                "角色 {} 需要支持视觉输入的模型",
                a.name
            );
            if a.profile_id != profile.id {
                let message = format!("{} → {}", a.profile_id, profile.id);
                bind(a, &profile)?;
                changed.push((a.id.clone(), message));
            }
        }
        for (id, message) in changed {
            TeamStore::event(team, Some(&id), "model_changed", &message);
        }
        Ok(())
    }
}
