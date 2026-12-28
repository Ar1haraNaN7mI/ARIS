//! Apply the user's selected review follow-ups as one explicit dispatch.
//! Never change a profile, enlist downstream roles, or publish a partial batch.
use super::{
    admin_workers, apply_queued_messages, consultation, now, validate_graph, Preparation, Team,
    TeamMessage, TeamStore,
};
use crate::{synthesis, Runtime};
use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, sync::Arc};
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug)]
pub(crate) struct ReviewFixBatch {
    pub expected: String,
    pub lanes: Vec<ReviewFixLane>,
}

#[derive(Clone, Debug)]
pub(crate) struct ReviewFixLane {
    pub agent_id: String,
    pub request_id: String,
    pub message: String,
}

pub(crate) fn review_fix_version(team: &Team) -> Result<String> {
    // Includes the roster, durable task/model bindings, full transcript,
    // budgets and file checkpoints. Map order can change on every reload.
    let mut value = serde_json::to_value(team)?;
    value.sort_all_objects();
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &("aris-review-fixes-v1", value))?;
    Ok(format!("{:x}", digest.finalize()))
}

impl TeamStore {
    pub(crate) fn start_review_fixes(
        self: &Arc<Self>,
        runtime: Arc<Runtime>,
        id: &str,
        batch: &ReviewFixBatch,
    ) -> Result<Team> {
        self.inspection(&runtime, id)?;
        let lease = self.run_lock(id)?;
        self.start_with_preview(
            runtime,
            id,
            lease.into(),
            Preparation::ReviewFixes(batch),
            None,
            None,
        )
    }
}

impl ReviewFixBatch {
    /// Called under the run and file leases, first on a preview and then
    /// against the committed ledger immediately before saving the dispatch.
    pub(super) fn stage(&self, rt: &Runtime, team: &mut Team) -> Result<()> {
        ensure!(!self.lanes.is_empty(), "请选择需要原作者处理的复盘项。");
        ensure!(
            self.expected == review_fix_version(team)?,
            "团队记录已变化，请刷新复盘后重新选择。"
        );
        ensure!(
            !team.archived
                && team.status == "completed"
                && team.admin.as_ref().is_none_or(|a| a.phase != "planning")
                && !team.messages.iter().any(|m| m.queued)
                && !team
                    .agents
                    .iter()
                    .any(|a| matches!(a.status.as_str(), "running" | "waiting_input")),
            "请等团队结束执行并处理待补充的消息后再派工。"
        );
        validate_graph(&team.agents)?;
        let mut selected = HashSet::new();
        let mut requests = HashSet::new();
        for lane in &self.lanes {
            ensure!(
                selected.insert(&lane.agent_id),
                "请合并同一作者的复盘项后再派工。"
            );
            ensure!(
                Uuid::parse_str(&lane.request_id)
                    .is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == lane.request_id)
                    && requests.insert(&lane.request_id)
                    && !team.messages.iter().any(|m| m.id == lane.request_id)
                    && !team.events.iter().any(|e| matches!(
                        e.kind.as_str(),
                        "review_followup" | "edition_revision"
                    ) && e.message == lane.request_id),
                "复盘派工编号无效或已使用，请刷新会话。"
            );
            ensure!(!lane.message.trim().is_empty(), "请填写复盘修订要求。");
            let author = admin_workers(team)
                .find(|a| a.id == lane.agent_id)
                .context("请在原团队中选择本次交付的作者。")?;
            ensure!(
                author.status == "completed"
                    && !author.session_id.is_empty()
                    && team
                        .agents
                        .iter()
                        .filter(|a| a.session_id == author.session_id
                            || a.subagent_id == author.subagent_id)
                        .count()
                        == 1
                    && author.depends_on.iter().all(|id| team
                        .agents
                        .iter()
                        .any(|a| a.id == *id && a.status == "completed")),
                "{} 的会话或依赖已变化，请刷新复盘。",
                author.name
            );
            {
                let session = rt.sessions.inspect_session(&author.session_id)?;
                let chat = session.read();
                ensure!(
                    !chat.archived && chat.id == author.session_id && chat.pending_mcp.is_none(),
                    "请先恢复 {} 的原会话或处理待补参数。",
                    author.name
                );
            }
            synthesis::review_fix_turn(rt, team, author)?;
        }
        // No mutation above. A later lane cannot accidentally validate
        // against its peer's newly scheduled status or instructions.
        team.execution_budget = None;
        for lane in &self.lanes {
            let text = lane.message.trim();
            let scientific_workflow = team.research_for_worker(&lane.agent_id);
            team.messages.push(TeamMessage {
                id: lane.request_id.clone(),
                agent_id: Some(lane.agent_id.clone()),
                text: text.to_owned(),
                source: Some("user".into()),
                workflow_task: None,
                scientific_workflow,
                at: now(),
                queued: true,
                cascade: false,
            });
            ensure!(
                consultation::requested(team, 1).is_none(),
                "仅协商消息不能作为复盘修订。"
            );
            TeamStore::event(team, Some(&lane.agent_id), "user_message", text);
            TeamStore::event(
                team,
                Some(&lane.agent_id),
                "review_followup",
                &lane.request_id,
            );
        }
        apply_queued_messages(team);
        team.dispatch_agent_ids = Some(
            self.lanes
                .iter()
                .map(|lane| lane.agent_id.clone())
                .collect(),
        );
        team.status = "idle".into();
        Ok(())
    }
}
