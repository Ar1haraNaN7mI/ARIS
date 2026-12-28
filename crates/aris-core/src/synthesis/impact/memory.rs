//! Project memory dependencies are receipts from the exact publishing turn.
//! Matching by title, similar prose, or other turns in the same chat is unsafe.
use super::*;
use crate::project_memory::{DeliveryVersion, MemoryReference, ResultSource};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

#[derive(Debug, Serialize, Deserialize)]
pub struct MemoryImpact {
    pub workspace: String,
    pub id: String,
    pub latest_version: u64,
    pub latest_updated_at: String,
    pub deleted: bool,
    pub incomplete: bool,
    pub teams: Vec<MemoryTeam>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MemoryTeam {
    pub team_id: String,
    pub name: String,
    pub archived: bool,
    pub blocked: Option<String>,
    pub lanes: Vec<MemoryLane>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MemoryLane {
    pub agent_id: String,
    pub session_id: String,
    pub name: String,
    pub files: Vec<String>,
    pub relation: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via_results: Vec<ResultSource>,
    pub version: Option<u64>,
    pub status: String,
}

pub(super) fn timestamp(at: chrono::DateTime<chrono::Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

// Receiving fresh context cannot revise an older report read during this
// turn. A fresh explicit search or citation can supersede those older inputs.
pub(super) fn baseline(references: &[MemoryReference]) -> Vec<(ReferenceKey, &'static str)> {
    let mut by_id = BTreeMap::new();
    for item in references {
        by_id.entry(&item.id).or_insert_with(Vec::new).push(item);
    }
    let mut selected = Vec::new();
    for (id, rows) in by_id {
        let key = |updated_at| ReferenceKey {
            id: id.clone(),
            updated_at,
        };
        let indirect: BTreeSet<_> = rows
            .iter()
            .filter(|r| !r.via_results.is_empty())
            .map(|r| r.updated_at)
            .collect();
        if indirect.is_empty() {
            // A refreshed prompt supersedes the earlier prompt, but an older
            // search is not proof that the publisher searched the new version.
            let item = rows
                .iter()
                .max_by_key(|r| (r.cited, r.updated_at, r.searched))
                .unwrap();
            let relation = if item.cited {
                "cited"
            } else if item.searched {
                "searched"
            } else {
                "provided"
            };
            selected.push((key(item.updated_at), relation));
            continue;
        }
        let direct = rows
            .iter()
            .filter(|r| r.cited || r.searched)
            .max_by_key(|r| (r.updated_at, r.cited));
        if let Some(row) = direct {
            selected.push((
                key(row.updated_at),
                if row.cited { "cited" } else { "searched" },
            ));
        }
        for at in indirect {
            if direct.is_none_or(|r| r.updated_at < at) {
                selected.push((key(at), "result"));
            }
        }
    }
    selected
}

fn apply(
    lane: &mut Lane,
    key: &ReferenceKey,
    relation: &str,
    state: &DeliveryVersion,
    enabled: bool,
    references: &[MemoryReference],
) {
    let Some(change) = state.change else {
        return;
    };
    let actionable = matches!(change, "memory_updated" | "memory_merged") && enabled;
    let kind = if relation == "provided" {
        "memory_provided"
    } else if !enabled {
        "memory_unavailable"
    } else {
        change
    };
    let mut reason = Reason::new(kind, None);
    reason.memory_id = Some(key.id.clone());
    reason.version = state.version;
    reason.current_version = state.current_version;
    reason.relation = Some(relation.into());
    // Keep provenance local to the exact reader and version. Descendants
    // depend on this role, not on a tool call they did not make.
    let mut seen = HashSet::new();
    reason.via_results = references
        .iter()
        .filter(|r| r.id == key.id && r.updated_at == key.updated_at)
        .flat_map(|r| &r.via_results)
        .filter(|source| seen.insert(&source.result_id))
        .cloned()
        .collect();
    reason.before = Some(timestamp(key.updated_at));
    reason.after = state.target.as_ref().map(|t| timestamp(t.updated_at));
    // A lane can be updating for a different reason. Never force a
    // prompt-only note into its recheck_versions.
    if actionable && matches!(relation, "cited" | "searched" | "result") {
        reason.target = state.target.clone();
    }
    if relation == "provided" {
        // Merely being included in a prompt is not evidence of use.
        lane.reasons.push(reason);
    } else if actionable && reason.target.is_some() {
        lane.changed(reason);
    } else {
        lane.status = "unverified".into();
        lane.reasons.push(reason);
    }
}

pub(super) fn annotate(
    runtime: &Runtime,
    snapshots: &HashMap<&str, Snapshot>,
    lanes: &mut [Lane],
) -> String {
    let evidence: Vec<_> = lanes
        .iter()
        .map(|lane| {
            snapshots
                .get(lane.agent_id.as_str())
                .map(|s| baseline(&s.memory_references))
                .unwrap_or_default()
        })
        .collect();
    let keys: Vec<_> = evidence
        .iter()
        .flatten()
        .map(|(key, _)| key.clone())
        .collect();
    if keys.is_empty() {
        return String::new();
    }
    let enabled = runtime.memory_access().0;
    let versions = runtime
        .project_memory
        .delivery_versions(&keys)
        .unwrap_or_else(|error| {
            tracing::warn!(%error,"Cannot validate delivery memory versions");
            HashMap::new()
        });
    let unknown = DeliveryVersion {
        change: Some("memory_unavailable"),
        ..Default::default()
    };
    let mut digest = Sha256::new();
    digest.update([u8::from(enabled)]);
    for (lane, refs) in lanes.iter_mut().zip(evidence) {
        let Some(snapshot) = snapshots.get(lane.agent_id.as_str()) else {
            continue;
        };
        for (key, relation) in refs {
            let state = versions.get(&key).unwrap_or(&unknown);
            // Bind a click even to a same-content restoration, and distinguish
            // two merge destinations with the same title and version number.
            digest.update(
                json!([
                    key,
                    relation,
                    state.target,
                    state.current_version,
                    state.change
                ])
                .to_string(),
            );
            apply(
                lane,
                &key,
                relation,
                state,
                enabled,
                &snapshot.memory_references,
            );
        }
    }
    format!("{:x}", digest.finalize())
}

pub(super) fn summarize(team: &Team, preview: &Impact, id: &str) -> Result<Option<MemoryTeam>> {
    let rows = inbox::linked_lanes(team, preview, |note| note == id)?;
    if rows.is_empty() {
        return Ok(None);
    }
    let lanes = rows
        .into_iter()
        .map(|row| {
            // Keep one row per agent. The detailed preview preserves the
            // individual reasons if the reader combined different revisions.
            let mut links = row.memories.into_iter();
            let mut link = links.next().expect("at least one matching memory per lane");
            for extra in links {
                if link.version != extra.version {
                    link.version = None;
                }
                for source in extra.via_results {
                    if !link
                        .via_results
                        .iter()
                        .any(|r| r.result_id == source.result_id)
                    {
                        link.via_results.push(source);
                    }
                }
            }
            MemoryLane {
                agent_id: row.agent_id,
                session_id: row.session_id,
                name: row.name,
                files: row.files,
                relation: link.relation,
                via_results: link.via_results,
                version: link.version,
                status: row.status,
            }
        })
        .collect();
    Ok(Some(MemoryTeam {
        team_id: team.id.clone(),
        name: team.name.clone(),
        archived: team.archived,
        blocked: preview.blocked.clone(),
        lanes,
    }))
}

/// A cross-team lookup only reads committed ledgers in the active workspace.
/// Execution always requires a fresh team preview, never a list from this scan.
pub fn memory_impact(runtime: &Runtime, id: &str) -> Result<MemoryImpact> {
    scan(runtime, id, |_, _, _| {})
}

pub(super) fn scan(
    runtime: &Runtime,
    id: &str,
    mut inspect: impl FnMut(&Team, &Impact, &MemoryTeam),
) -> Result<MemoryImpact> {
    let head = runtime.project_memory.delivery_head(id)?;
    let mut report = MemoryImpact {
        workspace: runtime.workspace_root.to_string_lossy().into_owned(),
        id: id.into(),
        latest_version: head.0,
        latest_updated_at: timestamp(head.1),
        deleted: head.2,
        incomplete: false,
        teams: vec![],
    };
    report.incomplete = visit_previews(runtime, Some(id), &mut |_, _, _| {}, |team, preview| {
        if let Some(row) = summarize(team, preview, id)? {
            inspect(team, preview, &row);
            report.teams.push(row);
        }
        Ok(())
    })?;
    report
        .teams
        .sort_by(|a, b| (a.archived, &a.name, &a.team_id).cmp(&(b.archived, &b.name, &b.team_id)));
    ensure!(
        runtime.project_memory.delivery_head(id)? == head,
        "项目记忆已变化，请重新检查受影响的交付"
    );
    Ok(report)
}

/// Check each candidate at most once, including when several notes changed.
/// Failed ledgers and incomplete deliveries must not hide other teams.
pub(super) fn visit_previews(
    runtime: &Runtime,
    focus: Option<&str>,
    observe: &mut Observer<'_>,
    mut inspect: impl FnMut(&Team, &Impact) -> Result<()>,
) -> Result<bool> {
    let mut incomplete = false;
    let unreadable = crate::projects::visit_teams(&runtime.workspace_outer, |summary| {
        let mut visit = || -> Result<bool> {
            let Some(team) = runtime.teams.project_ledger(&summary.id)? else {
                return Ok(false);
            };
            // The cheap filter is only allowed to skip a team after a clean
            // negative. A damaged first receipt must not hide later roles.
            let suspect = match might_reference(runtime, &team, focus) {
                Ok(false) => return Ok(false),
                Ok(true) => false,
                Err(_) => true,
            };
            let (preview, partial) = preview_with(runtime, &team, focus, observe)?;
            if let Some(preview) = preview {
                inspect(&team, &preview)?;
            }
            Ok(partial || suspect)
        };
        incomplete |= visit().unwrap_or(true);
    })?;
    Ok(incomplete || unreadable)
}

// Skip unrelated teams before loading full reports, touching workspace files
// or resolving KEI profiles. Legacy file publications need an exact trace lookup.
fn might_reference(runtime: &Runtime, team: &Team, focus: Option<&str>) -> Result<bool> {
    let root = directory(&runtime.workspace_outer, &team.id)?;
    for member in admin_workers(team) {
        let latest = root.join(latest_name(&member.id));
        if !latest.try_exists()? {
            ensure!(member.status != "completed", "已完成的角色缺少交付回执");
            continue;
        }
        ensure!(
            fs::symlink_metadata(&latest)?.is_file()
                && root
                    .canonicalize()?
                    .starts_with(runtime.workspace_outer.canonicalize()?),
            "无效的交付记录"
        );
        let receipt: RetainedReceipt = serde_json::from_slice(&fs::read(latest)?)?;
        ensure!(
            receipt.team_id == team.id
                && receipt.owner.agent_id == member.id
                && receipt.owner.session_id == member.session_id,
            "交付记录与角色不一致"
        );
        if receipt
            .memory_references
            .iter()
            .any(|r| focus.is_none_or(|id| r.id == id))
            || (!receipt.owner.artifacts.is_empty() && receipt.memory_references.is_empty())
        {
            return Ok(true);
        }
    }
    Ok(false)
}
