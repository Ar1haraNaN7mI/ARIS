//! Reverse lookups for versioned project memory receipts.
//!
//! Scope and versions are authoritative. Team status, message timestamps and
//! similar text never serve as evidence that a note reached an agent.
use super::{origin::label, MemoryReference, ProjectMemory, UpdateStage};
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
    pub updates: Vec<UpdateReceipt>,
}

/// Last recorded notice of the head version for one source session.
/// A refresh identifies a request, not a search, citation or publication.
#[derive(Serialize, Clone, Debug)]
pub struct UpdateReceipt {
    #[serde(flatten)]
    pub source: Source,
    pub note_id: String,
    pub version: u64,
    pub updated_at: DateTime<Utc>,
    pub previous_version: u64,
    pub previous_updated_at: DateTime<Utc>,
    pub turn_id: String,
    pub event_id: String,
    pub at: DateTime<Utc>,
    pub stage: UpdateStage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_call_id: Option<String>,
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
    #[serde(skip)]
    request_stage: &'static str,
}

#[derive(Serialize, Clone, Debug)]
pub struct ImpactRow {
    #[serde(flatten)]
    pub source: Source,
    pub version: u64,
    /// Exact revision stamp, separate from the observation time below.
    #[serde(skip)]
    pub(crate) updated_at: DateTime<Utc>,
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
                request_stage: if admin == Some(sid) {
                    "admin"
                } else {
                    "worker"
                },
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

struct Indexed {
    title: String,
    versions: HashMap<DateTime<Utc>, u64>,
    report: Impact,
}

impl ProjectMemory {
    pub fn impact(&self, id: &str, store: &SessionStore, outer: &Path) -> Result<Impact> {
        self.scan_impacts(Some(id), store, outer)?
            .0
            .pop()
            .map(|(_, report)| report)
            .context("找不到这条项目记忆")
    }

    /// All notes, newest first. One roster and one pass over sessions, even
    /// when an answer cites a mix of old, restored and current revisions.
    /// An unreadable log is isolated and sets the project-level partial flag.
    pub fn project_impacts(
        &self,
        store: &SessionStore,
        outer: &Path,
    ) -> Result<(Vec<(String, Impact)>, bool)> {
        self.scan_impacts(None, store, outer)
    }

    fn scan_impacts(
        &self,
        only: Option<&str>,
        store: &SessionStore,
        outer: &Path,
    ) -> Result<(Vec<(String, Impact)>, bool)> {
        let mut notes = HashMap::new();
        let partial = self.visit_impact_versions(only, |head, versions| {
            let report = Impact {
                workspace: self.workspace.clone(),
                id: head.entry.id,
                latest_version: head.version,
                latest_updated_at: head.entry.updated_at,
                deleted: head.action == "deleted",
                incomplete: false,
                rows: Vec::new(),
                updates: Vec::new(),
            };
            notes.insert(
                report.id.clone(),
                Indexed {
                    title: head.entry.title,
                    versions,
                    report,
                },
            );
        })?;
        if notes.is_empty() {
            return Ok((vec![], partial));
        }
        let roster = roster(store, &self.workspace, outer)?;
        let mut incomplete = roster.incomplete;
        let mut running: HashMap<_, Vec<_>> = HashMap::new();
        for turn in self.active_for_notes(only) {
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
            // Only ledger-bound legacy members can lack an absolute cwd.
            let snapshot = match store.note_receipts(&sid, only, |cwd| {
                (owner.is_some() && !cwd.is_some_and(|p| Path::new(p).is_absolute()))
                    || projects::in_project(cwd, &self.workspace)
            }) {
                Ok(Some(s)) => s,
                Ok(None) => continue,
                Err(_) => {
                    incomplete = true;
                    continue;
                }
            };
            let chat = &snapshot.summary;
            let live = running.remove(&sid).unwrap_or_default();
            let source = if let Some(Some(s)) = owner {
                s.clone()
            } else {
                if snapshot.is_empty() && live.is_empty() {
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
                    request_stage: "chat",
                }
            };
            session(&mut notes, &source, snapshot, live);
            if let Some(agent) = source.agent_id.as_deref().filter(|_| source.final_owner) {
                match synthesis::retained_receipt(outer, &source.id, agent, &source.session_id) {
                    Ok(Some(receipt)) => retained(&mut notes, &source, receipt),
                    Err(_) => incomplete = true,
                    Ok(None) => {}
                }
            }
        }
        let mut reports = Vec::with_capacity(notes.len());
        for Indexed {
            title, mut report, ..
        } in notes.into_values()
        {
            report.incomplete = incomplete;
            report.updates.sort_by(|a, b| {
                b.at.cmp(&a.at)
                    .then_with(|| a.source.session_id.cmp(&b.source.session_id))
            });
            report.rows.sort_by(|a, b| {
                b.active
                    .cmp(&a.active)
                    .then_with(|| b.at.cmp(&a.at))
                    .then_with(|| b.version.cmp(&a.version))
                    .then_with(|| a.source.session_id.cmp(&b.source.session_id))
                    .then_with(|| a.assistant_id.cmp(&b.assistant_id))
            });
            reports.push((title, report));
        }
        reports.sort_by(|(_, a), (_, b)| {
            b.latest_updated_at
                .cmp(&a.latest_updated_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok((reports, incomplete || partial))
    }
}

fn session(
    notes: &mut HashMap<String, Indexed>,
    source: &Source,
    snapshot: ReceiptSnapshot<'_>,
    running: Vec<super::ActiveTurn>,
) {
    snapshot.visit_updates(|id, hits| {
        let Some(note) = notes.get_mut(id) else {
            return;
        };
        let report = &mut note.report;
        if report.deleted {
            return;
        }
        // Use log order, not wall time. A later malformed pointer must not
        // hide the last verifiable observation of this exact revision.
        let Some((hit, previous_version)) = hits.iter().rev().find_map(|hit| {
            let previous = *note.versions.get(&hit.previous)?;
            (hit.current == report.latest_updated_at && previous < report.latest_version)
                .then_some((hit, previous))
        }) else {
            return;
        };
        let event = &hit.event;
        report.updates.push(UpdateReceipt {
            source: source.clone(),
            note_id: id.to_owned(),
            version: report.latest_version,
            updated_at: hit.current,
            previous_version,
            previous_updated_at: hit.previous,
            turn_id: event.turn_id.clone(),
            event_id: event.event_id.clone(),
            at: event.at,
            stage: event.stage,
            model_call_id: event
                .call
                .as_ref()
                .filter(|(_, stage)| *stage == source.request_stage)
                .map(|(id, _)| id.clone()),
        });
    });
    snapshot.visit(|id, hits| {
        let Some(note) = notes.get_mut(id) else {
            return;
        };
        for hit in hits {
            let Some(&version) = note.versions.get(&hit.updated_at) else {
                continue;
            };
            let answer = &hit.answer;
            note.report.rows.push(ImpactRow {
                source: source.clone(),
                version,
                updated_at: hit.updated_at,
                at: answer.at,
                turn_id: answer.turn_id.clone(),
                assistant_id: Some(answer.assistant_id.clone()),
                model_id: answer.model_id.as_deref().and_then(label),
                provided: hit.provided,
                searched: hit.searched,
                cited: hit.cited,
                via_results: hit.via_results.clone(),
                active: false,
                delivery: false,
            });
        }
    });
    // A turn may already have published a progress update while waiting
    // for another tool. The active task and that message are distinct.
    for live in running {
        for reference in live.references {
            let Some(note) = notes.get_mut(&reference.id) else {
                continue;
            };
            let Some(&version) = note.versions.get(&reference.updated_at) else {
                continue;
            };
            let mut row =
                ImpactRow::detached(source, version, &live.turn_id, live.at, &reference, false);
            row.model_id = snapshot
                .live_model
                .as_ref()
                .filter(|(turn, _)| turn == &live.turn_id)
                .and_then(|(_, model)| label(model));
            note.report.rows.push(row);
        }
    }
}

fn retained(
    notes: &mut HashMap<String, Indexed>,
    source: &Source,
    receipt: synthesis::RetainedReceipt,
) {
    for reference in receipt.memory_references {
        let Some(note) = notes.get_mut(&reference.id) else {
            continue;
        };
        let Some(&version) = note.versions.get(&reference.updated_at) else {
            continue;
        };
        // Rows are appended one session at a time and sorted after the scan.
        let rows = &mut note.report.rows;
        let attached = rows
            .iter_mut()
            .rev()
            .take_while(|r| r.source.session_id == source.session_id)
            .find(|r| {
                r.version == version
                    && r.turn_id == receipt.owner.turn_id
                    && r.assistant_id.as_ref() == Some(&receipt.owner.event_id)
            });
        if let Some(row) = attached {
            row.delivery = true;
        } else {
            // A retained final can outlive transcript compaction.
            // Never manufacture an answer anchor that can't open.
            rows.push(ImpactRow::detached(
                source,
                version,
                &receipt.owner.turn_id,
                receipt.at,
                &reference,
                true,
            ));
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
            updated_at: r.updated_at,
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
