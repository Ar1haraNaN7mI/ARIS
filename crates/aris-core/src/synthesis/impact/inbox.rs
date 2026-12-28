//! An on-demand, project-local index of decisions and published work.
//! A report contains no draft/note bodies and never grants execution rights.
use super::*;
use crate::project_memory::{InboxNote, InboxProposal, Issue, ResultSource};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Serialize, Deserialize)]
pub struct ReviewInbox {
    pub workspace: String,
    pub generated_at: String,
    pub incomplete: bool,
    pub warnings: Vec<String>,
    pub notes: Vec<InboxNote>,
    pub proposals: Vec<InboxProposal>,
    pub issues: Vec<Issue>,
    pub teams: Vec<InboxTeam>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InboxTeam {
    pub team_id: String,
    pub name: String,
    pub archived: bool,
    pub blocked: Option<String>,
    pub revision: String,
    pub lanes: Vec<InboxLane>,
    /// Exact team estimate scope, in wave order. Includes independent pending
    /// work in the same team, not just the roles linked to changed notes.
    pub plan: Vec<InboxRole>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InboxRole {
    pub agent_id: String,
    pub session_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InboxLane {
    pub agent_id: String,
    pub session_id: String,
    pub name: String,
    pub files: Vec<String>,
    pub status: String,
    pub memories: Vec<InboxLink>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InboxLink {
    pub id: String,
    pub version: Option<u64>,
    pub relation: String,
    pub change: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub via_results: Vec<ResultSource>,
}

/// The same dependency semantics apply to a single note and the project
/// inbox. Direct use wins over inherited use, which wins over mere delivery.
pub(super) fn linked_lanes(
    team: &Team,
    preview: &Impact,
    include: impl Fn(&str) -> bool,
) -> Result<Vec<InboxLane>> {
    let mut direct: HashMap<&str, Vec<(&str, &Reason)>> = HashMap::new();
    for lane in &preview.lanes {
        for reason in &lane.reasons {
            if let Some(id) = reason.memory_id.as_deref().filter(|id| include(id)) {
                direct.entry(&lane.agent_id).or_default().push((id, reason));
            }
        }
    }
    if direct.is_empty() {
        return Ok(vec![]);
    }
    let mut rows = Vec::new();
    for (agent, lane) in admin_workers(team).zip(&preview.lanes) {
        ensure!(
            agent.id == lane.agent_id && agent.session_id == lane.session_id,
            "交付角色已变更"
        );
        let mut links = BTreeMap::<&str, Vec<InboxLink>>::new();
        for &(id, reason) in direct.get(agent.id.as_str()).into_iter().flatten() {
            // Each recorded result version is independently verifiable. The
            // queue still issues only one recheck for the current note.
            links.entry(id).or_default().push(InboxLink {
                id: id.into(),
                version: reason.version,
                relation: reason.relation.as_deref().unwrap_or("searched").into(),
                change: reason.kind.clone(),
                via_results: reason.via_results.clone(),
            });
        }
        for upstream in ancestors(team, agent)? {
            for &(id, reason) in direct.get(upstream.id.as_str()).into_iter().flatten() {
                if reason.relation.as_deref() == Some("provided")
                    || links
                        .get(id)
                        .is_some_and(|rows| rows.iter().any(|r| r.relation != "provided"))
                {
                    continue;
                }
                links.insert(
                    id,
                    vec![InboxLink {
                        id: id.into(),
                        version: None,
                        relation: "downstream".into(),
                        change: "downstream".into(),
                        via_results: vec![],
                    }],
                );
            }
        }
        if links.is_empty() {
            continue;
        }
        let memories: Vec<_> = links.into_values().flatten().collect();
        let review_only = memories.iter().all(|l| l.relation == "provided");
        rows.push(InboxLane {
            agent_id: agent.id.clone(),
            session_id: agent.session_id.clone(),
            name: agent.name.clone(),
            files: lane.files.clone(),
            status: if review_only {
                "review".into()
            } else {
                lane.status.clone()
            },
            memories,
        });
    }
    Ok(rows)
}

fn summarize(team: &Team, preview: &Impact, known: &HashSet<&str>) -> Result<Option<InboxTeam>> {
    let lanes = linked_lanes(team, preview, |id| known.contains(id))?;
    if lanes.is_empty() {
        return Ok(None);
    }
    let mut plan = Vec::new();
    if !team.archived && preview.blocked.is_none() && lanes.iter().any(|l| l.status == "affected") {
        for id in preview.waves.iter().flatten() {
            let lane = preview
                .lanes
                .iter()
                .find(|l| &l.agent_id == id)
                .context("请重新核对角色")?;
            plan.push(InboxRole {
                agent_id: lane.agent_id.clone(),
                session_id: lane.session_id.clone(),
            });
        }
    }
    Ok(Some(InboxTeam {
        team_id: team.id.clone(),
        name: team.name.clone(),
        archived: team.archived,
        blocked: preview.blocked.clone(),
        revision: preview.revision.clone(),
        lanes,
        plan,
    }))
}

/// Both project views must quote exactly the same set of work. An ordinary
/// chat receiving a new revision doesn't update a team's published files.
pub(super) fn affected_teams(
    runtime: &Runtime,
    notes: &[InboxNote],
    warnings: &mut Vec<String>,
    observe: &mut Observer<'_>,
) -> Result<Vec<InboxTeam>> {
    let known: HashSet<_> = notes.iter().map(|n| n.id.as_str()).collect();
    let mut teams = Vec::new();
    if runtime.tasks.inspection_incomplete {
        warnings.push("任务日志暂时无法读取，已保留记忆和方案，团队交付尚未核对。".into());
    } else if !known.is_empty()
        && memory::visit_previews(runtime, None, observe, |team, preview| {
            if let Some(row) = summarize(team, preview, &known)? {
                teams.push(row);
            }
            Ok(())
        })?
    {
        warnings.push("部分团队记录或交付回执无法核对，以下列表可能不完整。".into());
    }
    teams.sort_by(|a, b| {
        (a.archived, a.plan.is_empty(), &a.name, &a.team_id).cmp(&(
            b.archived,
            b.plan.is_empty(),
            &b.name,
            &b.team_id,
        ))
    });
    Ok(teams)
}

/// Read the committed memory index on either side of the slower team scan.
/// Do not hold the memory lock while checking files, sessions or receipts.
pub fn review_inbox(runtime: &Runtime) -> Result<ReviewInbox> {
    let enabled = runtime.memory_access().0;
    let mut snapshot = runtime.project_memory.inbox_snapshot()?;
    crate::harness::proposal_followup::inbox::attach(
        runtime,
        &mut snapshot.proposals,
        &mut snapshot.warnings,
    );
    let teams = affected_teams(runtime, &snapshot.notes, &mut snapshot.warnings, &mut |_, _, _| {})?;
    ensure!(
        runtime.project_memory.inbox_revision()? == snapshot.revision
            && runtime.memory_access().0 == enabled,
        "项目记忆或复盘记录已更新，请刷新待审中心"
    );

    // Keep unrelated and permanently purged notes out of the response.
    let mut used: HashSet<_> = snapshot.proposals.iter().map(|p| &p.entry_id).collect();
    for issue in &snapshot.issues {
        used.insert(&issue.entry_id);
        used.extend(issue.related_id.as_ref());
    }
    for lane in teams.iter().flat_map(|t| &t.lanes) {
        used.extend(lane.memories.iter().map(|link| &link.id));
    }
    snapshot.notes.retain(|n| used.contains(&n.id));
    Ok(ReviewInbox {
        workspace: runtime.workspace_root.to_string_lossy().into_owned(),
        generated_at: memory::timestamp(chrono::Utc::now()),
        incomplete: !snapshot.warnings.is_empty(),
        warnings: snapshot.warnings,
        notes: snapshot.notes,
        proposals: snapshot.proposals,
        issues: snapshot.issues,
        teams,
    })
}
