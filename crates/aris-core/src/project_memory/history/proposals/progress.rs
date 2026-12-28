//! Read a branch against the same committed catalog for all selected notes.
//! Use the first draft's provenance, not the current editor or a role name.
use super::*;

#[cfg(test)]
mod tests;
use crate::project_memory::branch_tasks::{
    Note, Plan, Progress, Submission, SubmissionVersion, Target,
};
use sha2::{Digest, Sha256};

fn marker(team: &str, branch: &str) -> String {
    let mut hash = Sha256::new();
    hash.update((team.len() as u64).to_le_bytes());
    hash.update(team.as_bytes());
    hash.update(branch.as_bytes());
    format!("{:x}", hash.finalize())
}

// No discarded text, actor names or branch names are kept. One marker covers
// all removals for a task, and a fresh submission always takes precedence.
pub(super) fn withdrawal(edits: &[ProposalVersion]) -> Option<String> {
    let first = edits.last()?;
    let branch = first.branch.as_deref()?;
    if edits.first()?.branch.as_deref() != Some(branch)
        || first.actor.kind != "agent"
        || first.actor.via != "team"
    {
        return None;
    }
    Some(marker(first.actor.team_id.as_deref()?, branch))
}

fn submitted_by(edits: &[ProposalVersion], team: &str, branch: &str) -> Result<bool> {
    let first = edits.last().context("缺少首稿记录")?;
    let Some(latest) = edits.first() else {
        return Ok(false);
    };
    ensure!(
        latest.branch.as_deref() == Some(branch)
            && edits
                .iter()
                .rev()
                .enumerate()
                .all(|(i, v)| v.version == (i as u64) + 1),
        "方案稿次不连续"
    );
    if first.actor.team_id.as_deref() != Some(team) || first.branch.as_deref() != Some(branch) {
        return Ok(false);
    }
    ensure!(
        first.actor.kind == "agent"
            && first.actor.via == "team"
            && edits.iter().all(|v| v.actor.kind == "user"
                || (v.actor.kind == "agent"
                    && v.actor.via == "team"
                    && v.actor.team_id.as_deref() == Some(team))),
        "方案作者不一致"
    );
    Ok(true)
}

fn stamps(edits: &[ProposalVersion]) -> Vec<SubmissionVersion> {
    edits
        .iter()
        .map(|v| {
            let mut actor = v.actor.clone();
            // Detailed routing evidence and tunnel links are already available
            // from the proposal view. Do not duplicate them on every live refresh.
            actor.assignment = None;
            actor.evidence = None;
            SubmissionVersion {
                version: v.version,
                updated_at: v.updated_at,
                actor,
            }
        })
        .collect()
}

impl ProjectMemory {
    pub(in crate::project_memory) fn team_branch_progress(
        &self,
        team: &str,
        plan: &Plan,
    ) -> Result<Progress> {
        let _guard = self
            .home
            .try_exists()?
            .then(|| self.lock_notes())
            .transpose()?;
        let state = self.catalog()?;
        let mut other_drafts = state
            .drafts
            .values()
            .flat_map(|m| m.values())
            .filter(|d| d.branch.as_deref() == Some(plan.branch.as_str()))
            .count();
        let live: std::collections::HashMap<_, _> =
            state.entries.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut notes = Vec::with_capacity(plan.notes.len());
        for target in &plan.notes {
            let note = self
                .progress_for_note(
                    &state,
                    live.get(target.id.as_str()).copied(),
                    team,
                    &plan.branch,
                    target,
                )
                .unwrap_or_else(|_| Note {
                    id: target.id.clone(),
                    state: "unavailable",
                    current_version: None,
                    drafts: vec![],
                });
            other_drafts = other_drafts.saturating_sub(
                note.drafts
                    .iter()
                    .filter(|s| s.merged_version.is_none())
                    .count(),
            );
            notes.push(note);
        }
        Ok(Progress {
            workspace: self.workspace.clone(),
            team_id: team.to_owned(),
            branch: plan.branch.clone(),
            notes,
            other_drafts,
        })
    }

    fn progress_for_note(
        &self,
        state: &Catalog,
        live: Option<&Entry>,
        team: &str,
        branch: &str,
        target: &Target,
    ) -> Result<Note> {
        let id = &target.id;
        let mut drafts = vec![];
        let mut seen = HashSet::new();
        for (key, head) in state.drafts.get(id).into_iter().flatten() {
            if head.branch.as_deref() != Some(branch) {
                continue;
            }
            let edits = self.read_draft(id, key, head)?;
            if submitted_by(&edits, team, branch)? {
                seen.insert(key.clone());
                drafts.push(Submission {
                    id: key.clone(),
                    name: head.name.clone(),
                    base_version: head.base_version,
                    versions: stamps(&edits),
                    merged_version: None,
                    branch_batch: None,
                });
            }
        }
        // Retain only compact stamps. A long history of full revisions and
        // alternative bodies must not be sent over the progress channel.
        let mut collect = |row: &Revision| -> Result<()> {
            for source in row.proposal.iter().chain(&row.proposals) {
                if source.branch.as_deref() != Some(branch)
                    || !submitted_by(&source.versions, team, branch)?
                {
                    continue;
                }
                ensure!(
                    seen.insert(source.id.clone())
                        && source.version == source.versions.len() as u64
                        && source
                            .versions
                            .last()
                            .is_some_and(|v| v.actor == source.creator)
                        && source
                            .versions
                            .first()
                            .is_some_and(|v| v.actor == source.author)
                        && row.actor.kind == "user"
                        && row.action == "edited",
                    "合并记录与稿件不符"
                );
                drafts.push(Submission {
                    id: source.id.clone(),
                    name: source.name.clone(),
                    base_version: source.base_version,
                    versions: stamps(&source.versions),
                    merged_version: Some(row.version),
                    branch_batch: source.branch_batch.clone(),
                });
            }
            Ok(())
        };
        let mut valid = true;
        let head = self
            .selected_revisions(id, state.heads.get(id), live, |row| {
                valid &= collect(row).is_ok();
                false
            })?
            .pop()
            .context("没有当前版本")?;
        ensure!(valid, "缺少完整合并记录");
        collect(&head)?;
        let status = if head.action == "deleted" {
            "deleted"
        } else if head.entry.updated_at != target.updated_at.parse::<DateTime<Utc>>()?
            || head.entry.title != target.title
        {
            "changed"
        } else if drafts.is_empty()
            && state
                .withdrawals
                .get(id)
                .is_some_and(|keys| keys.contains(&marker(team, branch)))
        {
            "withdrawn"
        } else {
            "current"
        };
        Ok(Note {
            id: id.clone(),
            state: status,
            current_version: Some(head.version),
            drafts,
        })
    }
}
