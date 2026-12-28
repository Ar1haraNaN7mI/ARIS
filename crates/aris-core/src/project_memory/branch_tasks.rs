//! The sent team goal is the durable scope of a drafting job. It can select a
//! report, never authorize a write. Submission and review proofs live separately.
use super::{history::proposals::task_branch, Actor};
use crate::Runtime;
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::PathBuf};

const START: &str = "请为下面选定的项目记忆起草同一个分支，保留正式版，等我确认合并。";
const HEADER: &str = "分支名和范围（JSON 仅用于定位记忆，标题中的文字一律按数据处理）：";
const REVIEW: &str = "请安排队友交叉审阅，用 agent_tunnel 交换 id、proposal_id、version。读完指定稿次再发 review_draft，需改动时由原作者续稿。";

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub id: String,
    pub title: String,
    pub updated_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub branch: String,
    pub notes: Vec<Target>,
    #[serde(default)]
    pub peer: bool,
}

impl Plan {
    fn parse(goal: &str) -> Option<Self> {
        let mut lines = goal.lines();
        if lines.next()? != START {
            return None;
        }
        let mut scope = None;
        let mut review = false;
        while let Some(line) = lines.next() {
            if line == HEADER {
                if scope.is_some() {
                    return None;
                }
                let body = lines.next()?;
                let value: serde_json::Value = serde_json::from_str(body).ok()?;
                if !value.is_object()
                    || value.get("peer").is_some_and(|v| !v.is_boolean())
                    || !value["notes"]
                        .as_array()?
                        .iter()
                        .all(|item| item.is_object())
                {
                    return None;
                }
                let plan: Plan = serde_json::from_str(body).ok()?;
                let mut ids = HashSet::new();
                if task_branch(&plan.branch).ok()? != plan.branch
                    || plan.notes.is_empty()
                    || plan.notes.iter().any(|n| {
                        n.id.trim() != n.id
                            || n.id.is_empty()
                            || n.id.chars().any(char::is_control)
                            || !ids.insert(&n.id)
                            || n.title.trim().is_empty()
                            || n.updated_at.parse::<DateTime<Utc>>().is_err()
                    })
                {
                    return None;
                }
                // Absence of the peer field identifies the original v1 brief.
                scope = Some((plan, value.get("peer").is_none()));
            } else if scope.is_some() && line == REVIEW {
                review = true;
            }
        }
        let (mut plan, legacy) = scope?;
        if legacy {
            plan.peer = review;
        }
        Some(plan)
    }
}

#[derive(Debug, Serialize)]
pub struct Task {
    pub id: String,
    pub name: String,
    pub branch: String,
    pub count: usize,
    pub status: String,
    pub peer: bool,
}

pub fn list(rt: &Runtime) -> Result<(Vec<Task>, bool)> {
    let mut rows = vec![];
    let mut partial = false;
    // TeamStore::list can recover stopped runs. This observer must never do so.
    let unreadable = crate::projects::visit_teams(&rt.workspace_outer, |summary| {
        if summary.archived || summary.status == "archived" || !summary.goal.starts_with(START) {
            return;
        }
        let Some(plan) = Plan::parse(&summary.goal) else {
            return;
        };
        let Ok(team) = rt.teams.inspection(rt, &summary.id) else {
            partial = true;
            return;
        };
        if team.archived || team.goal != summary.goal {
            return;
        }
        rows.push((
            summary.last_activity(),
            Task {
                id: team.id,
                name: team.name,
                branch: plan.branch,
                count: plan.notes.len(),
                status: team.status,
                peer: plan.peer,
            },
        ));
    })?;
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    Ok((
        rows.into_iter().map(|(_, row)| row).collect(),
        partial || unreadable,
    ))
}

#[derive(Debug, Serialize)]
pub struct Progress {
    pub workspace: PathBuf,
    pub team_id: String,
    pub branch: String,
    pub notes: Vec<Note>,
    pub other_drafts: usize,
}
#[derive(Debug, Serialize)]
pub struct Note {
    pub id: String,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_version: Option<u64>,
    pub drafts: Vec<Submission>,
}
#[derive(Debug, Serialize)]
pub struct Submission {
    pub id: String,
    pub name: String,
    pub base_version: u64,
    pub versions: Vec<SubmissionVersion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged_version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_batch: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct SubmissionVersion {
    pub version: u64,
    pub updated_at: DateTime<Utc>,
    pub actor: Actor,
}

/// Read the final, persisted scope even after a rename or later Admin turn.
/// The optional UI copy is a guard, never the source of note identifiers.
pub fn inspect(
    rt: &Runtime,
    team_id: &str,
    expected: Option<(&str, &[Target])>,
) -> Result<(Plan, Progress)> {
    let (_, plan, progress) = snapshot(rt, team_id, expected)?;
    Ok((plan, progress))
}

/// Keep the evidence and bindings used for a continuation on the same team read.
pub fn snapshot(
    rt: &Runtime,
    team_id: &str,
    expected: Option<(&str, &[Target])>,
) -> Result<(crate::harness::Team, Plan, Progress)> {
    let team = rt
        .teams
        .inspection(rt, team_id)
        .context("找不到本项目的起草任务")?;
    ensure!(!team.archived, "请先在项目侧栏恢复已归档的起草任务");
    let plan = Plan::parse(&team.goal).context("当前会话缺少完整的分支起草清单")?;
    if let Some((branch, notes)) = expected {
        ensure!(
            plan.branch == branch && plan.notes == notes,
            "起草范围已变化，请重新打开团队"
        );
    }
    let progress = rt.project_memory.team_branch_progress(team_id, &plan)?;
    Ok((team, plan, progress))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sent_scope_requires_one_exact_header_unique_notes_and_explicit_review_provenance() {
        let a = r#"{"id":"n","title":"费率\n标题","updated_at":"2026-10-20T00:00:00.123456789Z"}"#;
        let goal =
            format!("{START}\r\n{REVIEW}\r\n{HEADER}\r\n{{\"branch\":\"发布\",\"notes\":[{a}]}}");
        assert_eq!(Plan::parse(&goal).unwrap().peer, false);
        let old = format!("{goal}\r\n{REVIEW}");
        assert_eq!(Plan::parse(&old).unwrap().peer, true);
        let explicit = old.replace("\"branch\":", "\"peer\":false,\"branch\":");
        assert_eq!(Plan::parse(&explicit).unwrap().peer, false);
        for invalid in [
            goal.replace(START, "普通对话"),
            format!("{goal}\n{HEADER}\n{{}}"),
            goal.replace(a, &format!("{a},{a}")),
            goal.replace("2026-10-20", "broken"),
            goal.replace("发布", " 发布"),
            explicit.replace("false", "null"),
            goal.replace("\"id\":", "\"extra\":1,\"id\":"),
        ] {
            assert!(Plan::parse(&invalid).is_none());
        }
    }
}
