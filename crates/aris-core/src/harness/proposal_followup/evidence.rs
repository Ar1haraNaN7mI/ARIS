//! Read-only evidence for a single, already scoped branch submission.
//! The reviewer text and the draft never enter the coordinator's action list.
use super::{role, Plan, Team, TeamAgent, KIND};
use crate::project_memory::branch_tasks::Submission;
use chrono::DateTime;
use serde::Serialize;
use serde_json::json;
use std::collections::HashSet;

#[cfg(test)]
mod tests;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct BranchOpinion {
    pub reviewer_id: String,
    pub verdict: String,
    pub tunnel_id: String,
    pub message_id: String,
    /// The user already forwarded this particular notice, even if its run failed.
    pub forwarded: bool,
}

fn worker<'a>(team: &'a Team, id: &str, session: &str) -> Option<&'a TeamAgent> {
    let agent = role(team, id, session)?;
    let native = agent.subagent_id.as_deref()?;
    if [id, session, native].iter().any(|s| s.trim().is_empty())
        || team
            .agents
            .iter()
            .filter(|a| a.subagent_id == agent.subagent_id)
            .count()
            != 1
    {
        return None;
    }
    Some(agent)
}

/// Return each peer's latest verified opinion, oldest first. An empty list
/// means no opinion yet. None means the draft cannot safely be assigned.
/// The caller owns project, branch, merge and official-version checks.
pub fn branch_opinions(
    team: &Team,
    memory_id: &str,
    draft: &Submission,
) -> Option<Vec<BranchOpinion>> {
    let head = draft.versions.first()?;
    let author = worker(
        team,
        head.actor.agent_id.as_deref()?,
        head.actor.session_id.as_deref()?,
    )?;
    if [team.id.as_str(), memory_id, &draft.id]
        .iter()
        .any(|s| s.trim().is_empty())
        || !draft.versions.iter().rev().enumerate().all(|(i, v)| {
            v.version == i as u64 + 1
                && v.actor.kind == "agent"
                && v.actor.via == "team"
                && v.actor.team_id.as_ref() == Some(&team.id)
                && v.actor.agent_id.as_ref() == Some(&author.id)
                && v.actor.session_id.as_ref() == Some(&author.session_id)
        })
    {
        return None;
    }
    let stamp = json!(head.updated_at);
    let mut turns = HashSet::new();
    let mut candidates = vec![];
    for tunnel in &team.tunnels {
        for notice in &tunnel.messages {
            let Some(data) = notice.data.as_ref() else {
                continue;
            };
            let Some(verdict @ ("approve" | "revise" | "question")) = data["verdict"].as_str()
            else {
                continue;
            };
            if data["type"] != "aris.proposal_review"
                || data["id"] != memory_id
                || data["proposal_id"] != draft.id
                || data["version"] != head.version
                || data["updated_at"] != stamp
                || notice.kind != "notice"
                || notice.from == author.id
                || notice.to != author.id
                || notice.text.trim().is_empty()
                || notice.reply_to.is_some()
            {
                continue;
            }
            if team.tunnels.iter().filter(|t| t.id == tunnel.id).count() != 1
                || tunnel.messages.iter().filter(|m| m.id == notice.id).count() != 1
            {
                return None;
            }
            let plan = Plan {
                kind: KIND.into(),
                team_id: team.id.clone(),
                author_id: author.id.clone(),
                author_session_id: author.session_id.clone(),
                id: memory_id.into(),
                proposal_id: draft.id.clone(),
                version: head.version,
                updated_at: stamp.as_str()?.into(),
                // Deliberately not an executable dispatch. The identity of a
                // notice survives subsequent edits to the official version.
                official_updated_at: String::new(),
                tunnel_id: tunnel.id.clone(),
                message_id: notice.id.clone(),
                verdict: verdict.into(),
                review_at: notice.at.clone(),
                reviewer_id: notice.from.clone(),
                reviewer_session_id: notice.session_id.clone(),
                reviewer_turn_id: notice.turn_id.clone(),
            };
            // The dispatch verifier also checks ordered, exact native read
            // and review events in the same turn. A copied notice is inert.
            if plan.check_notice(team, None).is_err() {
                continue;
            }
            worker(team, &notice.from, &notice.session_id)?;
            if [&tunnel.id, &notice.id, &notice.turn_id]
                .iter()
                .any(|s| s.trim().is_empty())
                || !turns.insert((&notice.from, &notice.turn_id))
            {
                return None;
            }
            candidates.push((DateTime::parse_from_rfc3339(&notice.at).ok()?, plan));
        }
    }
    candidates.sort_by_key(|(at, _)| *at);
    let mut seen = std::collections::HashMap::new();
    let mut opinions = Vec::new();
    for (at, plan) in candidates.into_iter().rev() {
        if let Some(latest) = seen.get(&plan.reviewer_id) {
            if *latest == at {
                return None;
            }
            continue;
        }
        seen.insert(plan.reviewer_id.clone(), at);
        // Match the dispatch guard, including older clients without a
        // proposal_followup event. A notification alone never counts.
        let forwarded = team.messages.iter().any(|m| {
            !m.cascade
                && m.source.as_deref() == Some("user")
                && m.agent_id.as_ref() == Some(&author.id)
                && Plan::parse(&m.text).is_some_and(|p| p.same_notice(&plan))
        });
        opinions.push(BranchOpinion {
            reviewer_id: plan.reviewer_id,
            verdict: plan.verdict,
            tunnel_id: plan.tunnel_id,
            message_id: plan.message_id,
            forwarded,
        });
    }
    opinions.reverse();
    Some(opinions)
}
