//! A conversation can consult a new revision while its published work still
//! depends on an older one. Report both independently in the current project.
use super::{inbox, InboxTeam};
use crate::{
    project_memory::{
        impact::{ImpactRow, UpdateReceipt},
        InboxNote,
    },
    Runtime,
};
use anyhow::{ensure, Result};
use serde::Serialize;
use std::collections::BTreeMap;

pub mod publications;

#[cfg(test)]
mod integration;
#[cfg(test)]
mod tests;

#[derive(Debug, Serialize)]
pub struct MemoryUpdates {
    pub workspace: String,
    pub generated_at: String,
    pub incomplete: bool,
    pub warnings: Vec<String>,
    pub notes: Vec<InboxNote>,
    pub readers: Vec<MemoryReader>,
    pub teams: Vec<InboxTeam>,
    // Display evidence only. Do not merge it into the affected-team queue.
    pub notices: Vec<UpdateReceipt>,
    pub publications: Vec<publications::Publication>,
}

#[derive(Debug, Serialize)]
pub struct MemoryReader {
    pub note_id: String,
    pub status: String,
    /// Most recent receipt, even when it only accompanied a prompt.
    pub latest: ImpactRow,
    /// Best available evidence about the head revision.
    pub current: Option<ImpactRow>,
    /// Last substantive older observation, else last older prompt.
    pub previous: Option<ImpactRow>,
}

fn strength(row: &ImpactRow) -> u8 {
    if row.cited || row.searched {
        2
    } else {
        u8::from(!row.via_results.is_empty())
    }
}

fn moment(row: &ImpactRow) -> (bool, chrono::DateTime<chrono::Utc>) {
    // As with single-note impact, live steps take precedence over completed
    // answers. Their timestamps record registration, not the exact tool time.
    (row.active, row.at)
}

fn summarize(note: &InboxNote, rows: &[&ImpactRow]) -> MemoryReader {
    let head = |r: &&ImpactRow| !note.deleted && r.version == note.version;
    let newest = |r: &&ImpactRow| (moment(r), r.version);
    let latest = rows.iter().copied().max_by_key(newest).unwrap();
    let previous = rows
        .iter()
        .copied()
        .filter(|r| !head(r))
        .max_by_key(|r| (strength(r) > 0, newest(r)));
    // A newer prompt cannot by itself displace an older search or citation.
    // Tied observations (including multiple versions in one answer) do not
    // establish which revision was used. Show both instead of picking one.
    let prior = previous.filter(|r| strength(r) > 0);
    let current = rows.iter().copied().filter(head).max_by_key(|r| {
        // A direct citation before the last old read cannot stand in for
        // a later recheck via a different team's publication.
        let rechecked = strength(r) > 0 && prior.is_none_or(|old| moment(r) > moment(old));
        (rechecked, strength(r), moment(r))
    });
    let status = match (current.filter(|r| strength(r) > 0), prior) {
        _ if note.deleted => "deleted",
        (Some(new), Some(old)) if moment(old) >= moment(new) => "mixed",
        (Some(new), _) if strength(new) == 2 => "current",
        (Some(_), _) => "indirect",
        (None, Some(_)) => "pending",
        (None, None) => "provided",
    };
    MemoryReader {
        note_id: note.id.clone(),
        status: status.into(),
        latest: latest.clone(),
        current: current.cloned(),
        previous: previous.cloned(),
    }
}

fn readers(note: &InboxNote, rows: &[ImpactRow]) -> Vec<MemoryReader> {
    // A role recreated with the same display name or agent ID is a different
    // reader. Never join it to the old session's answer or billing receipt.
    let mut grouped = BTreeMap::new();
    for row in rows {
        let s = &row.source;
        if (!row.provided && strength(row) == 0) || s.session_id.is_empty() {
            continue;
        }
        grouped
            .entry((s.kind, &s.id, &s.agent_id, &s.session_id))
            .or_insert_with(Vec::new)
            .push(row);
    }
    grouped
        .into_values()
        .map(|rows| summarize(note, &rows))
        .collect()
}

pub fn memory_updates(runtime: &Runtime) -> Result<MemoryUpdates> {
    scan(runtime, false)
}

/// Explicit inspection only. Background reviewers and attention badges do
/// not need prior publications and must never enqueue already updated work.
pub fn tracked_updates(runtime: &Runtime) -> Result<MemoryUpdates> {
    scan(runtime, true)
}

fn scan(runtime: &Runtime, track: bool) -> Result<MemoryUpdates> {
    let memory = &runtime.project_memory;
    let enabled = runtime.memory_access().0;
    let (revision, mut warnings) = memory.inbox_status()?;
    let (impacts, incomplete) =
        memory.project_impacts(&runtime.sessions, &runtime.workspace_outer)?;
    let mut notes = Vec::with_capacity(impacts.len());
    let mut observations = Vec::new();
    let mut partial = incomplete;
    let mut notices = Vec::new();
    let mut prior = std::collections::HashMap::<&str, Vec<(&str, &ImpactRow)>>::new();
    for (title, impact) in &impacts {
        partial |= impact.incomplete;
        if track && !impact.deleted && impact.latest_version > 1 {
            notices.extend(impact.updates.iter().cloned());
            for row in &impact.rows {
                if row.source.kind == "team"
                    && row.source.agent_id.is_some()
                    && !row.active
                    && row.version < impact.latest_version
                    && strength(row) > 0
                {
                    prior
                        .entry(&row.source.id)
                        .or_default()
                        .push((&impact.id, row));
                }
            }
        }
        let note = InboxNote {
            id: impact.id.clone(),
            title: title.clone(),
            version: impact.latest_version,
            updated_at: impact.latest_updated_at,
            deleted: impact.deleted,
        };
        observations.extend(readers(&note, &impact.rows));
        notes.push(note);
    }
    if partial {
        warnings.push("部分版本或会话回执无法读取，以下仅统计可核对的记录。".into());
    }
    let mut publications = Vec::new();
    let teams = inbox::affected_teams(
        runtime,
        &notes,
        &mut warnings,
        &mut |team, preview, snapshots| {
            if track {
                let candidates = prior
                    .get(team.id.as_str())
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                publications.extend(publications::collect(
                    runtime, team, preview, snapshots, &notes, candidates,
                ));
            }
        },
    )?;
    publications.sort_by(|a, b| {
        (a.archived, &a.name, &a.team_id, &a.agent_id, &a.note_id).cmp(&(
            b.archived,
            &b.name,
            &b.team_id,
            &b.agent_id,
            &b.note_id,
        ))
    });
    notices.sort_by(|a, b| {
        b.at.cmp(&a.at)
            .then_with(|| a.source.session_id.cmp(&b.source.session_id))
            .then_with(|| a.note_id.cmp(&b.note_id))
    });
    ensure!(
        memory.inbox_revision()? == revision && runtime.memory_access().0 == enabled,
        "项目记忆或读取设置已变化，请刷新更新中心"
    );
    // Do not send unrelated note titles to a cross-team view.
    let mut used: std::collections::HashSet<_> = observations.iter().map(|r| &r.note_id).collect();
    for lane in teams.iter().flat_map(|team| &team.lanes) {
        used.extend(lane.memories.iter().map(|link| &link.id));
    }
    used.extend(notices.iter().map(|n| &n.note_id));
    used.extend(publications.iter().map(|p| &p.note_id));
    notes.retain(|note| used.contains(&note.id));
    observations.sort_by(|a, b| {
        a.latest
            .source
            .archived
            .cmp(&b.latest.source.archived)
            .then_with(|| moment(&b.latest).cmp(&moment(&a.latest)))
            .then_with(|| a.note_id.cmp(&b.note_id))
    });
    Ok(MemoryUpdates {
        workspace: runtime.workspace_root.to_string_lossy().into_owned(),
        generated_at: super::memory::timestamp(chrono::Utc::now()),
        incomplete: !warnings.is_empty(),
        warnings,
        notes,
        readers: observations,
        notices,
        publications,
        teams,
    })
}
