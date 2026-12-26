//! Project memory dependencies are receipts from the exact publishing turn.
//! Matching by title, similar prose, or other turns in the same chat is unsafe.
use super::*;
use crate::project_memory::{DeliveryVersion, MemoryReference};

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
    pub version: Option<u64>,
    pub status: String,
}

pub(super) fn timestamp(at: chrono::DateTime<chrono::Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}

// A running role may have received several versions. An unambiguous citation
// wins. Otherwise the latest version it actually received is the baseline,
// even if its search happened before an in-turn update.
pub(super) fn baseline(references: &[MemoryReference]) -> Vec<(ReferenceKey, &'static str)> {
    let mut by_id = std::collections::BTreeMap::new();
    for item in references {
        let (selected, searched) = by_id.entry(&item.id).or_insert((item, false));
        *searched |= item.searched;
        if (item.cited, item.updated_at) > (selected.cited, selected.updated_at) {
            *selected = item;
        }
    }
    by_id
        .into_values()
        .map(|(item, searched)| {
            let relation = if item.cited {
                "cited"
            } else if searched {
                "searched"
            } else {
                "provided"
            };
            (
                ReferenceKey {
                    id: item.id.clone(),
                    updated_at: item.updated_at,
                },
                relation,
            )
        })
        .collect()
}

fn apply(
    lane: &mut Lane,
    key: &ReferenceKey,
    relation: &str,
    state: &DeliveryVersion,
    enabled: bool,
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
    reason.before = Some(timestamp(key.updated_at));
    reason.after = state.target.as_ref().map(|t| timestamp(t.updated_at));
    if actionable {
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
            apply(lane, &key, relation, state, enabled);
        }
    }
    format!("{:x}", digest.finalize())
}

pub(super) fn summarize(team: &Team, preview: &Impact, id: &str) -> Result<Option<MemoryTeam>> {
    let direct: HashMap<_, _> = preview
        .lanes
        .iter()
        .filter_map(|lane| {
            lane.reasons
                .iter()
                .find(|r| r.memory_id.as_deref() == Some(id))
                .map(|reason| (lane.agent_id.as_str(), reason))
        })
        .collect();
    if direct.is_empty() {
        return Ok(None);
    }
    let mut lanes = vec![];
    for (agent, lane) in admin_workers(team).zip(&preview.lanes) {
        let own = direct.get(agent.id.as_str());
        let actionable = |r: &&Reason| r.relation.as_deref() != Some("provided");
        let downstream = ancestors(team, agent)?
            .iter()
            .any(|a| direct.get(a.id.as_str()).is_some_and(actionable));
        let (relation, version, status) = match own {
            Some(reason) if actionable(reason) => (
                reason.relation.as_deref().unwrap_or("searched"),
                reason.version,
                lane.status.as_str(),
            ),
            _ if downstream => ("downstream", None, lane.status.as_str()),
            Some(reason) => ("provided", reason.version, "review"),
            None => continue,
        };
        lanes.push(MemoryLane {
            agent_id: agent.id.clone(),
            session_id: agent.session_id.clone(),
            name: agent.name.clone(),
            files: lane.files.clone(),
            relation: relation.into(),
            version,
            status: status.into(),
        });
    }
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
    let unreadable = crate::projects::visit_teams(&runtime.workspace_outer, |summary| {
        let mut lookup = || -> Result<Option<MemoryTeam>> {
            let Some(team) = runtime.teams.project_ledger(&summary.id)? else {
                return Ok(None);
            };
            if !might_reference(runtime, &summary, id)? {
                return Ok(None);
            }
            let (preview, incomplete) = preview_for(runtime, &team, Some(id))?;
            report.incomplete |= incomplete;
            let Some(preview) = preview else {
                return Ok(None);
            };
            let row = summarize(&team, &preview, id)?;
            if let Some(row) = &row {
                inspect(&team, &preview, row);
            }
            Ok(row)
        };
        match lookup() {
            Ok(Some(row)) => report.teams.push(row),
            Ok(None) => (),
            Err(_) => report.incomplete = true,
        }
    })?;
    report.incomplete |= unreadable;
    report
        .teams
        .sort_by(|a, b| (a.archived, &a.name, &a.team_id).cmp(&(b.archived, &b.name, &b.team_id)));
    ensure!(
        runtime.project_memory.delivery_head(id)? == head,
        "项目记忆已变化，请重新检查受影响的交付"
    );
    Ok(report)
}

// Skip unrelated teams before loading full reports, touching workspace files
// or resolving KEI profiles. Legacy file publications need an exact trace lookup.
fn might_reference(
    runtime: &Runtime,
    summary: &crate::projects::TeamSummary,
    id: &str,
) -> Result<bool> {
    let root = directory(&runtime.workspace_outer, &summary.id)?;
    for member in &summary.agents {
        let Some(agent_id) = &member.id else { continue };
        let latest = root.join(latest_name(agent_id));
        if !latest.try_exists()? {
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
            receipt.team_id == summary.id
                && receipt.owner.agent_id == *agent_id
                && receipt.owner.session_id == member.session_id,
            "交付记录与角色不一致"
        );
        if receipt.memory_references.iter().any(|r| r.id == id)
            || (!receipt.owner.artifacts.is_empty() && receipt.memory_references.is_empty())
        {
            return Ok(true);
        }
    }
    Ok(false)
}
