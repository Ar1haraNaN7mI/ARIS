//! Reverse lookups for versioned project memory receipts.
//!
//! Scope and versions are authoritative. Team status, message timestamps and
//! similar text never serve as evidence that a note reached an agent.
use super::{origin::label, MemoryReference, ProjectMemory};
use crate::{projects, session::receipts::ReceiptSnapshot, synthesis, SessionStore};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

#[derive(Serialize, Debug)]
pub struct Impact {
    pub workspace: PathBuf,
    pub id: String,
    pub latest_version: u64,
    pub latest_updated_at: DateTime<Utc>,
    pub deleted: bool,
    pub incomplete: bool,
    pub rows: Vec<ImpactRow>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Source {
    pub kind: &'static str,
    pub id: String,
    pub name: String,
    pub archived: bool,
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    #[serde(skip)]
    final_owner: bool,
}

#[derive(Serialize, Debug)]
pub struct ImpactRow {
    #[serde(flatten)]
    pub source: Source,
    pub version: u64,
    pub at: DateTime<Utc>,
    pub turn_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assistant_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub provided: bool,
    pub searched: bool,
    pub cited: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub via_results: Vec<super::ResultSource>,
    pub active: bool,
    pub delivery: bool,
}

struct Roster {
    // None reserves a foreign or ambiguous member ID. Never fall back to
    // treating a worker's first (internal) assignment as a public chat title.
    owners: HashMap<String, Option<Source>>,
    incomplete: bool,
}

fn roster(store: &SessionStore, root: &Path, outer: &Path) -> Result<Roster> {
    let mut owners = HashMap::new();
    let mut ambiguous = false;
    let unreadable = projects::visit_teams(outer, |team| {
        let foreign = team
            .agents
            .iter()
            .chain(&team.admin)
            .any(|m| crate::harness::foreign_team_session(store, root, &m.session_id));
        let admin = team.admin.as_ref().map(|a| &a.session_id);
        let separate_admin = team
            .admin
            .as_ref()
            .filter(|a| !team.agents.iter().any(|m| m.session_id == a.session_id));
        for member in team.agents.iter().chain(separate_admin) {
            let sid = &member.session_id;
            if sid.is_empty() {
                continue;
            }
            let source = (!foreign).then(|| Source {
                kind: "team",
                id: team.id.clone(),
                name: label(&team.name).unwrap_or_else(|| team.id.clone()),
                archived: team.archived || team.status == "archived",
                session_id: sid.clone(),
                agent_id: member.id.as_deref().and_then(label),
                agent_name: member
                    .name
                    .as_deref()
                    .and_then(label)
                    .or_else(|| (admin == Some(sid)).then(|| "Admin".to_owned())),
                final_owner: member.delivery.as_deref() == Some("final"),
            });
            if owners.insert(sid.clone(), source).is_some() {
                owners.insert(sid.clone(), None);
                ambiguous = true;
            }
        }
    })?;
    Ok(Roster {
        owners,
        incomplete: ambiguous || unreadable,
    })
}

impl ProjectMemory {
    pub fn impact(&self, id: &str, store: &SessionStore, outer: &Path) -> Result<Impact> {
        let history = self.history(Some(id))?;
        let head = history.first().context("找不到这条项目记忆")?;
        let mut report = Impact {
            workspace: self.workspace.clone(),
            id: id.into(),
            latest_version: head.version,
            latest_updated_at: head.entry.updated_at,
            deleted: head.action == "deleted",
            incomplete: false,
            rows: Vec::new(),
        };
        let versions: HashMap<_, _> = history
            .iter()
            .filter(|v| v.action != "deleted")
            .map(|v| (v.entry.updated_at, v.version))
            .collect();
        drop(history);
        let roster = roster(store, &report.workspace, outer)?;
        report.incomplete = roster.incomplete;
        let mut running: HashMap<_, Vec<_>> = HashMap::new();
        for turn in self.active_turns(id) {
            running
                .entry(turn.session_id.clone())
                .or_default()
                .push(turn);
        }
        let mut ids: HashSet<String> = store.try_list_ids()?.into_iter().collect();
        ids.extend(roster.owners.keys().cloned());
        for sid in ids {
            let owner = roster.owners.get(&sid);
            if matches!(owner, Some(None)) {
                continue;
            }
            let snapshot = match store.note_receipts(&sid, id) {
                Ok(s) => s,
                Err(_) => {
                    report.incomplete = true;
                    continue;
                }
            };
            // Check the actual snapshot even if it has just replaced an older
            // file. Only ledger-bound legacy members can lack an absolute cwd.
            let chat = &snapshot.summary;
            let cwd = chat.cwd.as_deref();
            let legacy_member = owner.is_some() && !cwd.is_some_and(|p| Path::new(p).is_absolute());
            if !legacy_member && !projects::in_project(cwd, &report.workspace) {
                continue;
            }
            let live = running.remove(&sid).unwrap_or_default();
            let source = if let Some(Some(s)) = owner {
                s.clone()
            } else {
                if snapshot.hits.is_empty() && live.is_empty() {
                    continue;
                }
                Source {
                    kind: "chat",
                    id: sid.clone(),
                    session_id: sid,
                    name: label(&chat.title).unwrap_or_else(|| chat.id.clone()),
                    archived: chat.archived,
                    agent_id: None,
                    agent_name: None,
                    final_owner: false,
                }
            };
            report.session(outer, &versions, source, snapshot, live);
        }
        report.rows.sort_by(|a, b| {
            b.active
                .cmp(&a.active)
                .then_with(|| b.at.cmp(&a.at))
                .then_with(|| b.version.cmp(&a.version))
                .then_with(|| a.source.session_id.cmp(&b.source.session_id))
                .then_with(|| a.assistant_id.cmp(&b.assistant_id))
        });
        Ok(report)
    }
}

impl Impact {
    fn session(
        &mut self,
        outer: &Path,
        versions: &HashMap<DateTime<Utc>, u64>,
        source: Source,
        snapshot: ReceiptSnapshot,
        running: Vec<super::ActiveTurn>,
    ) {
        let start = self.rows.len();
        for hit in snapshot.hits {
            let Some(&version) = versions.get(&hit.updated_at) else {
                continue;
            };
            let answer = hit.answer;
            self.rows.push(ImpactRow {
                source: source.clone(),
                version,
                at: answer.at,
                turn_id: answer.turn_id.clone(),
                assistant_id: Some(answer.assistant_id.clone()),
                model_id: answer.model_id.as_deref().and_then(label),
                provided: hit.provided,
                searched: hit.searched,
                cited: hit.cited,
                via_results: hit.via_results,
                active: false,
                delivery: false,
            });
        }
        if let Some(agent) = source.agent_id.as_deref().filter(|_| source.final_owner) {
            match synthesis::retained_receipt(outer, &source.id, agent, &source.session_id) {
                Ok(Some(receipt)) => {
                    for reference in receipt.memory_references {
                        if reference.id != self.id {
                            continue;
                        }
                        let Some(&version) = versions.get(&reference.updated_at) else {
                            continue;
                        };
                        if let Some(row) = self.rows[start..].iter_mut().find(|r| {
                            r.version == version
                                && r.turn_id == receipt.owner.turn_id
                                && r.assistant_id.as_ref() == Some(&receipt.owner.event_id)
                        }) {
                            row.delivery = true;
                        } else {
                            // A retained final can outlive transcript compaction.
                            // Never manufacture an answer anchor that can't open.
                            self.rows.push(ImpactRow::detached(
                                &source,
                                version,
                                &receipt.owner.turn_id,
                                receipt.at,
                                &reference,
                                true,
                            ));
                        }
                    }
                }
                Err(_) => self.incomplete = true,
                Ok(None) => {}
            }
        }
        // A turn may already have published a progress update while waiting
        // for another tool. The active task and that message are distinct.
        for live in running {
            for reference in live.references {
                let Some(&version) = versions.get(&reference.updated_at) else {
                    continue;
                };
                let mut row = ImpactRow::detached(
                    &source,
                    version,
                    &live.turn_id,
                    live.at,
                    &reference,
                    false,
                );
                row.model_id = snapshot
                    .live_model
                    .as_ref()
                    .filter(|(turn, _)| turn == &live.turn_id)
                    .and_then(|(_, model)| label(model));
                self.rows.push(row);
            }
        }
    }
}

impl ImpactRow {
    fn detached(
        source: &Source,
        version: u64,
        turn: &str,
        at: DateTime<Utc>,
        r: &MemoryReference,
        delivery: bool,
    ) -> Self {
        Self {
            source: source.clone(),
            version,
            turn_id: turn.into(),
            at,
            assistant_id: None,
            model_id: None,
            provided: r.provided,
            searched: r.searched,
            cited: delivery && r.cited,
            via_results: r.via_results.clone(),
            active: !delivery,
            delivery,
        }
    }
}
