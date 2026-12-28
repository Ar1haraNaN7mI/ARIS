//! Project-local counts for the workbench. The ordinary read opens no task,
//! draft or revision log. Only an explicit expansion scans reader receipts.
use super::{DecisionStatus, Snapshot, State, Status};
use crate::{
    synthesis::impact::{memory_updates, MemoryUpdates},
    Runtime,
};
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Serialize)]
pub struct Attention {
    pub workspace: String,
    pub revision: String,
    pub has_history: bool,
    pub proposals: usize,
    pub issues: usize,
    pub suggestions: usize,
    pub accepted: usize,
    pub reviewing: usize,
    pub blocked: usize,
    pub incomplete: bool,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversations: Option<Vec<ConversationAttention>>,
}

#[derive(Debug, Serialize)]
pub struct ConversationAttention {
    pub kind: String,
    pub id: String,
    pub pending: usize,
    pub delivery: usize,
}

impl Attention {
    fn warn(&mut self, message: &str) {
        self.incomplete = true;
        if !self.warnings.iter().any(|s| s == message) {
            self.warnings.push(message.into());
        }
    }

    fn suggestions(&mut self, snapshot: Snapshot) {
        for note in snapshot.notes {
            match note.status {
                Status::Pending | Status::Reviewing => self.reviewing += 1,
                Status::Blocked | Status::Failed => self.blocked += 1,
                Status::Complete if note.enabled => {
                    let Some(review) = note.result.filter(|r| r.version == note.note.version)
                    else {
                        self.warn("部分 KEI 复核结果与记忆版本不符，请打开更新中心核对。");
                        continue;
                    };
                    // State::snapshot restricts decisions to this exact
                    // version, review timestamp, and check payload.
                    let mut seen = HashSet::new();
                    if review.decisions.iter().any(|log| {
                        log.model != review.model || log.returned_model != review.returned_model
                    }) || review
                        .checks
                        .iter()
                        .any(|c| c.id.is_empty() || !seen.insert(&c.id))
                    {
                        self.warn("部分 KEI 建议的处理记录无法核对，请刷新复核状态。");
                        continue;
                    }
                    for check in &review.checks {
                        let status = review
                            .decisions
                            .iter()
                            .find(|log| log.check.id == check.id)
                            .and_then(|log| log.events.last())
                            .map(|e| e.status);
                        if matches!(
                            status,
                            Some(DecisionStatus::Completed | DecisionStatus::Dismissed)
                        ) {
                            continue;
                        }
                        self.suggestions += 1;
                        self.accepted += usize::from(status == Some(DecisionStatus::Accepted));
                    }
                }
                _ => {}
            }
        }
    }

    fn summary(rt: &Runtime) -> Result<Self> {
        let memory = &rt.project_memory;
        // An untouched project has neither an index nor a writer's lock.
        // Avoid creating a sidecar solely to display an empty indicator.
        let _lock = memory
            .home()
            .join("notes.lock")
            .try_exists()?
            .then(|| memory.lock_notes())
            .transpose()?;
        let (index, proposals) = memory.attention_index_locked()?;
        let mut view = Self {
            workspace: rt.workspace_root.to_string_lossy().into_owned(),
            revision: index.revision,
            has_history: index.has_history,
            proposals,
            issues: index.issues.len(),
            suggestions: 0,
            accepted: 0,
            reviewing: 0,
            blocked: 0,
            incomplete: !index.warnings.is_empty(),
            warnings: index.warnings,
            conversations: None,
        };
        // No profile discovery, credential lookup, scheduling or policy write.
        match State::read(memory).and_then(|state| state.snapshot(rt, index.notes, vec![])) {
            Ok(snapshot) => view.suggestions(snapshot),
            Err(_) => view.warn("KEI 复核记录暂时无法读取，建议数量可能不完整。"),
        }
        Ok(view)
    }
}

#[derive(Default)]
struct Group<'a> {
    archived: Option<bool>,
    // One item per (role, session, note). True if any delivery also uses it.
    items: HashMap<(Option<&'a str>, &'a str, &'a str), bool>,
}

impl Group<'_> {
    fn observe(&mut self, archived: bool, view: &mut Attention) {
        if self.archived.is_some_and(|old| old != archived) {
            view.warn("扫描期间会话归档状态发生变化，请刷新后再操作。");
        }
        self.archived = Some(archived || self.archived == Some(true));
    }
}

/// Keep in sync with settings/updateIndex.ts. A reader and a publication
/// have independent lifetimes, so a current reader can still owe a delivery.
fn aggregate(view: &mut Attention, updates: &MemoryUpdates) {
    view.incomplete |= updates.incomplete;
    for message in &updates.warnings {
        view.warn(message);
    }
    let notes: HashMap<_, _> = updates.notes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut groups = BTreeMap::<(&str, &str), Group<'_>>::new();
    for reader in &updates.readers {
        let row = &reader.latest.source;
        if row.id.is_empty()
            || row.session_id.is_empty()
            || !(row.kind == "team" || row.kind == "chat" && row.id == row.session_id)
            || !notes.contains_key(reader.note_id.as_str())
        {
            view.warn("部分会话与版本回执不符，已跳过这些记录。");
            continue;
        }
        let group = groups.entry((row.kind, &row.id)).or_default();
        group.observe(row.archived, view);
        if matches!(reader.status.as_str(), "pending" | "mixed")
            || (reader.status == "deleted"
                && reader
                    .previous
                    .as_ref()
                    .is_some_and(|r| r.searched || r.cited || !r.via_results.is_empty()))
        {
            group.items.insert(
                (row.agent_id.as_deref(), &row.session_id, &reader.note_id),
                false,
            );
        }
    }
    for team in &updates.teams {
        let group = groups.entry(("team", &team.team_id)).or_default();
        group.observe(team.archived, view);
        for lane in &team.lanes {
            for link in &lane.memories {
                if team.team_id.is_empty()
                    || lane.agent_id.is_empty()
                    || lane.session_id.is_empty()
                    || !notes.contains_key(link.id.as_str())
                {
                    view.warn("部分交付缺少完整的角色或版本记录，请刷新后核对。");
                    continue;
                }
                if link.relation != "provided" {
                    group
                        .items
                        .insert((Some(&lane.agent_id), &lane.session_id, &link.id), true);
                }
            }
        }
    }
    view.conversations = Some(
        groups
            .into_iter()
            .filter(|(_, group)| group.archived == Some(false) && !group.items.is_empty())
            .map(|((kind, id), group)| ConversationAttention {
                kind: kind.into(),
                id: id.into(),
                pending: group.items.len(),
                delivery: group.items.values().filter(|&&used| used).count(),
            })
            .collect(),
    );
}

pub fn attention(rt: &Runtime, include_updates: bool) -> Result<Attention> {
    let mut view = Attention::summary(rt)?;
    if include_updates {
        // The team scan must never run while holding notes.lock. Its own
        // before/after check also covers a change in memory permissions.
        match memory_updates(rt) {
            Ok(updates)
                if rt
                    .project_memory
                    .inbox_revision()
                    .is_ok_and(|r| r == view.revision) =>
            {
                aggregate(&mut view, &updates);
            }
            _ => {
                view = Attention::summary(rt)?;
                view.warn("会话与交付记录尚未核对完整，请刷新更新中心。");
            }
        }
    }
    Ok(view)
}

#[cfg(test)]
mod tests;
