//! Local delivery evidence for incremental admin dispatch. Only a projection
//! of status codes crosses the model boundary; the evidence stays in ARIS.
use super::{selected_for_run, AdminAssignment, Team, TeamAgent};
use crate::{synthesis::impact, Runtime};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone)]
pub struct Continuation(impact::Impact);

pub fn inspect(runtime: &Runtime, team: &Team) -> Result<Continuation> {
    impact::continuation(runtime, team).map(Continuation)
}

fn reasons(lane: &impact::Lane) -> BTreeSet<&str> {
    lane.reasons.iter().map(|r| r.kind.as_str()).collect()
}

fn explanation(lane: &impact::Lane) -> String {
    let labels = reasons(lane)
        .into_iter()
        .filter_map(|code| {
            Some(match code {
                "file_changed" => "文件已改动",
                "file_missing" => "文件已移除",
                "file_unavailable" => "文件无法读取",
                "discussion_changed" => "协作记录已更新",
                "graph_changed" => "依赖关系已变",
                "source_updated" | "upstream_affected" => "上游交付需更新",
                "memory_updated" | "memory_merged" => "引用的项目记忆已更新",
                "memory_deleted" => "引用的项目记忆已删除",
                "memory_expired" => "引用的项目记忆可能过期",
                "memory_conflict" => "引用的项目记忆存在冲突",
                _ => return None,
            })
        })
        .collect::<BTreeSet<_>>();
    if labels.is_empty() {
        return "交付需复核".into();
    }
    labels.into_iter().collect::<Vec<_>>().join("、")
}

fn status(lane: &impact::Lane) -> &str {
    match lane.status.as_str() {
        "current" | "affected" | "unverified" => lane.status.as_str(),
        _ => "unpublished",
    }
}

impl Continuation {
    pub(crate) fn previous(&self, agent: &TeamAgent) -> (&str, Option<&str>) {
        self.0
            .lanes
            .iter()
            .find(|lane| lane.agent_id == agent.id && lane.session_id == agent.session_id)
            .map_or(("new", None), |lane| {
                (status(lane), lane.published_turn.as_deref())
            })
    }

    pub fn packet(&self) -> Value {
        let roles = self
            .0
            .lanes
            .iter()
            .map(|lane| {
                json!({
                    "agent_id":lane.agent_id,
                    "status":status(lane),
                    "reasons":reasons(lane),
                    "depends_on":lane.depends_on
                })
            })
            .collect::<Vec<_>>();
        json!({"roles":roles,"refresh_waves":self.0.waves})
    }

    pub fn unchanged(&self, new: &Self) -> bool {
        self.0.revision == new.0.revision
    }

    pub(crate) fn is_current(&self, id: &str, turn: &str) -> bool {
        self.0.lanes.iter().any(|lane| {
            lane.agent_id == id
                && lane.status == "current"
                && lane.published_turn.as_deref() == Some(turn)
        })
    }

    pub(super) fn notes(
        &self,
        team: &Team,
    ) -> HashMap<String, Vec<crate::project_memory::ReferenceKey>> {
        let mut result = HashMap::new();
        if self.0.team_id != team.id {
            return result;
        }
        for lane in &self.0.lanes {
            if !team.agents.iter().any(|a| {
                a.id == lane.agent_id
                    && a.session_id == lane.session_id
                    && selected_for_run(team, a)
            }) {
                continue;
            }
            // Only actionable citations and searches have a target. Multiple
            // prior entries can have been merged into the same live version.
            let mut seen = HashSet::new();
            let targets: Vec<_> = lane
                .reasons
                .iter()
                .filter_map(|r| r.target.as_ref())
                .filter(|key| seen.insert(*key))
                .cloned()
                .collect();
            if !targets.is_empty() {
                result.insert(lane.agent_id.clone(), targets);
            }
        }
        result
    }

    pub fn check(
        &self,
        team: &Team,
        additions: &[TeamAgent],
        assignments: &[AdminAssignment],
    ) -> Result<()> {
        if assignments.is_empty() {
            return Ok(());
        }
        let selected: HashSet<_> = assignments.iter().map(|a| a.agent_id.as_str()).collect();
        self.check_dependencies(
            team,
            additions,
            assignments.iter().map(|a| a.agent_id.as_str()),
            &selected,
        )
    }

    pub(crate) fn check_inputs(&self, team: &Team, consumer: &TeamAgent) -> Result<()> {
        let selected = team
            .agents
            .iter()
            .filter(|a| selected_for_run(team, a))
            .map(|a| a.id.as_str())
            .collect();
        self.check_dependencies(team, &[], [consumer.id.as_str()], &selected)
    }

    fn check_dependencies<'a>(
        &self,
        team: &'a Team,
        additions: &'a [TeamAgent],
        consumers: impl IntoIterator<Item = &'a str>,
        selected: &HashSet<&'a str>,
    ) -> Result<()> {
        ensure!(self.0.team_id == team.id, "团队已切换，请重新核对交付");
        let graph: HashMap<_, _> = team
            .agents
            .iter()
            .chain(additions)
            .map(|a| (a.id.as_str(), a))
            .collect();
        // Bound the check to actual inputs. A stale, unrelated branch can
        // stay untouched. Walk through selected workers as well, since some
        // briefs carry transitive dependencies.
        let mut pending = consumers.into_iter().collect::<Vec<_>>();
        let mut inputs = BTreeSet::new();
        while let Some(id) = pending.pop() {
            let agent = graph
                .get(id)
                .with_context(|| format!("未找到角色 {id}，请核对依赖"))?;
            for dep in &agent.depends_on {
                if inputs.insert(dep.as_str()) {
                    pending.push(dep);
                }
            }
        }
        let mut updating = selected.clone();
        let mut missing = vec![];
        for &id in &inputs {
            if selected.contains(id) {
                continue;
            }
            let lane = self.0.lanes.iter().find(|l| l.agent_id == id);
            if graph[id].status != "completed" {
                missing.push(format!("{id}（尚未交付）"));
            } else if let Some(lane) = lane.filter(|l| l.status == "affected") {
                missing.push(format!("{id}（{}）", explanation(lane)));
            } else {
                // Missing old receipts alone do not invalidate completed work.
                continue;
            }
            updating.insert(id);
        }
        // When A and C are selected in A -> B -> C, today's B may still be
        // current. Once A runs, C must not receive yesterday's B alongside it.
        loop {
            let before = updating.len();
            for &id in &inputs {
                if updating.contains(id) {
                    continue;
                }
                if let Some(dep) = graph[id]
                    .depends_on
                    .iter()
                    .find(|d| updating.contains(d.as_str()))
                {
                    missing.push(format!("{id}（上游 {dep} 本轮重新执行）"));
                    updating.insert(id);
                }
            }
            if before == updating.len() {
                break;
            }
        }
        ensure!(
            missing.is_empty(),
            "本轮需要补派角色 {}，以便按顺序更新交付。",
            missing.join("、")
        );
        Ok(())
    }
}
