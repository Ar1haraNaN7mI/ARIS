//! Read-only project snapshot for the cross-team review inbox. Never call
//! locked_catalog here: its crash recovery can retire drafts and republish
//! the catalog, invalidating the read we are trying to check.
use super::{Actor, Catalog, Kind, ProjectMemory};
use crate::project_memory::Issue;
use anyhow::{anyhow, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{cmp::Reverse, collections::HashSet};

#[derive(Debug, Serialize)]
pub(crate) struct InboxSnapshot {
    pub revision: String,
    #[serde(skip)]
    pub has_history: bool,
    pub notes: Vec<InboxNote>,
    pub proposals: Vec<InboxProposal>,
    pub issues: Vec<Issue>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxNote {
    pub id: String,
    pub title: String,
    pub version: u64,
    pub updated_at: DateTime<Utc>,
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxProposal {
    pub id: String,
    pub entry_id: String,
    pub name: String,
    pub base_version: u64,
    pub version: u64,
    pub creator: Actor,
    pub author: Actor,
    pub updated_at: DateTime<Utc>,
    pub conflicts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub author_reviews: Vec<InboxAuthorReview>,
    // The single-author prefix is enough to verify old reviews even when a
    // later draft has changed hands. Never send the draft history to the list.
    #[serde(skip)]
    pub(crate) author_stamps: Vec<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InboxAuthorReview {
    pub team_id: String,
    pub team_name: String,
    pub archived: bool,
    pub author_id: String,
    pub author_name: String,
    pub author_session_id: String,
    pub reviewer_id: String,
    pub reviewer_name: String,
    pub tunnel_id: String,
    pub message_id: String,
    pub dispatch_id: String,
    pub at: String,
    pub verdict: String,
    pub status: String,
    pub attempts: usize,
    pub version: u64,
    pub updated_at: String,
    pub official_updated_at: String,
}

impl ProjectMemory {
    // The caller holds notes.lock. Committed proposal heads are part of
    // notes.json, so a consistency check never has to open a revision log.
    fn inbox_index(&self) -> Result<(Catalog, InboxSnapshot)> {
        let (state, bytes) = self
            .catalog_with_source()
            .map_err(|_| anyhow!("项目记忆索引暂时无法读取，请检查记忆文件"))?;
        let mut hash = Sha256::new();
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
        let mut warnings = Vec::new();
        let mut has_history = state.heads.values().any(|h| h.deleted || h.version > 1);
        let issues = match self.checked_review(&state.entries) {
            Ok(review) => {
                hash.update(serde_json::to_vec(&review)?);
                // Even v1 publications can need attention after an automatic
                // merge or a conflict/expiry finding.
                has_history |= review.issues.iter().any(|i| i.kind != Kind::Duplicate);
                let mut seen = HashSet::new();
                review
                    .issues
                    .into_iter()
                    .filter(|i| i.kind != Kind::Merged && seen.insert(i.id.clone()))
                    .collect()
            }
            Err(_) => {
                hash.update(b"unavailable");
                warnings.push("复盘记录暂时无法读取，部分提醒可能缺失。".into());
                Vec::new()
            }
        };
        let snapshot = InboxSnapshot {
            revision: format!("{:x}", hash.finalize()),
            has_history,
            notes: Vec::new(),
            proposals: Vec::new(),
            issues,
            warnings,
        };
        Ok((state, snapshot))
    }

    /// Caller holds notes.lock. The workbench only needs committed heads.
    /// Opening the full inbox still validates the proposal bodies and history.
    pub(crate) fn attention_index_locked(&self) -> Result<(InboxSnapshot, usize)> {
        let (state, mut snapshot) = self.inbox_index()?;
        let mut count = 0;
        let mut incomplete = false;
        for entry in state.entries {
            let head = state.heads.get(&entry.id);
            let version = head.map_or(1, |h| h.version);
            if head.is_some_and(|h| h.deleted || h.updated_at != entry.updated_at || h.version == 0)
            {
                incomplete = true;
                continue;
            }
            for (id, draft) in state.drafts.get(&entry.id).into_iter().flatten() {
                if !id.is_empty() && draft.valid_for(version) {
                    count += 1;
                } else {
                    incomplete = true;
                }
            }
            snapshot.notes.push(InboxNote {
                id: entry.id,
                title: entry.title,
                version,
                updated_at: entry.updated_at,
                deleted: false,
            });
        }
        if incomplete {
            snapshot
                .warnings
                .push("部分记忆或方案的版本索引不完整，请打开待审中心核对。".into());
        }
        Ok((snapshot, count))
    }

    pub(crate) fn inbox_revision(&self) -> Result<String> {
        Ok(self.inbox_status()?.0)
    }

    pub(crate) fn inbox_status(&self) -> Result<(String, Vec<String>)> {
        let _lock = self
            .home
            .try_exists()?
            .then(|| self.lock_notes())
            .transpose()?;
        let snapshot = self.inbox_index()?.1;
        Ok((snapshot.revision, snapshot.warnings))
    }

    pub(crate) fn inbox_snapshot(&self) -> Result<InboxSnapshot> {
        let _lock = self
            .home
            .try_exists()?
            .then(|| self.lock_notes())
            .transpose()?;
        let (state, mut snapshot) = self.inbox_index()?;
        let mut unreadable = 0;
        for entry in &state.entries {
            let head = state.heads.get(&entry.id);
            let version = head.map_or(1, |h| h.version);
            snapshot.notes.push(InboxNote {
                id: entry.id.clone(),
                title: entry.title.clone(),
                version,
                updated_at: entry.updated_at,
                deleted: false,
            });
            let Some(drafts) = state.drafts.get(&entry.id) else {
                continue;
            };
            // A proposal based on today's note needs no history. If an
            // older log is damaged, those proposals still remain usable.
            let history = self
                .preview_history(&state, entry, version, drafts.values())
                .unwrap_or_default();
            for (key, draft) in drafts {
                let Ok(p) = self.read_proposal(entry, version, &history, key, draft) else {
                    unreadable += 1;
                    continue;
                };
                // read_draft validates a nonempty, newest-first history.
                let latest = &p.versions[0];
                let creator = &p.versions.last().unwrap().actor;
                let author_stamps = p
                    .versions
                    .iter()
                    .rev()
                    .enumerate()
                    .take_while(|(i, v)| {
                        v.version == *i as u64 + 1
                            && v.actor.kind == "agent"
                            && v.actor.via == "team"
                            && v.actor.team_id == creator.team_id
                            && v.actor.agent_id == creator.agent_id
                            && v.actor.session_id == creator.session_id
                    })
                    .map(|(_, v)| v.updated_at)
                    .collect();
                snapshot.proposals.push(InboxProposal {
                    id: p.id,
                    entry_id: entry.id.clone(),
                    name: p.name,
                    base_version: p.base_version,
                    version: latest.version,
                    creator: creator.clone(),
                    author: latest.actor.clone(),
                    updated_at: latest.updated_at,
                    conflicts: p.preview.conflicts,
                    author_reviews: Vec::new(),
                    author_stamps,
                });
            }
        }
        if unreadable > 0 {
            snapshot.warnings.push(format!(
                "有 {unreadable} 个方案或其起草版本暂时无法读取，其余方案仍可查看。"
            ));
        }
        // Only the deletion revision retains the title. Keep drafts hidden
        // until the corresponding note is restored, as in proposal_counts.
        let mut unavailable = 0;
        for (id, head) in state.heads.iter().filter(|(_, h)| h.deleted) {
            let Some(last) = self
                .selected_revisions(id, Some(head), None, |_| false)
                .ok()
                .and_then(|mut rows| rows.pop())
            else {
                unavailable += 1;
                continue;
            };
            snapshot.notes.push(InboxNote {
                id: id.clone(),
                title: last.entry.title,
                version: head.version,
                updated_at: head.updated_at,
                deleted: true,
            });
        }
        if unavailable > 0 {
            snapshot.warnings.push(format!(
                "有 {unavailable} 条已删除记忆的版本记录暂时无法读取。"
            ));
        }
        snapshot.notes.sort_by_key(|row| Reverse(row.updated_at));
        snapshot
            .proposals
            .sort_by_key(|row| Reverse(row.updated_at));
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests;
