//! Project-local index of the last dispatch of each opinion. Receipts here
//! describe what happened. Only stage() can authorize a new consultation.
use super::{role, Plan, Team, TeamMessage};
use crate::{
    harness::proposal_retention::proof::{author_attempt, RETAINED},
    project_memory::{InboxAuthorReview, InboxProposal},
    Runtime,
};
use chrono::DateTime;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

const OPEN: &str = "proposal_retention_started";

// Read only ledgers named by the already-validated proposals, once per
// team. A team need not own any outdated delivery to have an open review.
pub(crate) fn attach(rt: &Runtime, drafts: &mut [InboxProposal], warnings: &mut Vec<String>) {
    let mut owners = BTreeMap::<String, Vec<&mut InboxProposal>>::new();
    for draft in drafts.iter_mut().filter(|p| !p.author_stamps.is_empty()) {
        if let Some(team) = draft.creator.team_id.clone() {
            owners.entry(team).or_default().push(draft);
        }
    }
    let mut partial = false;
    for (id, mut rows) in owners {
        let Ok(Some(team)) = rt.teams.project_ledger(&id) else {
            partial = true;
            continue;
        };
        let mut opinions = BTreeMap::<_, Vec<_>>::new();
        for (index, m) in team.messages.iter().enumerate() {
            let Some(plan) = Plan::parse(&m.text) else {
                continue;
            };
            let Some(draft) = rows
                .iter()
                .position(|p| p.entry_id == plan.id && p.id == plan.proposal_id)
            else {
                continue;
            };
            opinions
                .entry((draft, plan.tunnel_id.clone(), plan.message_id.clone()))
                .or_default()
                .push((index, m, plan));
        }
        if opinions.is_empty() {
            continue;
        }
        let mut starts = HashMap::new();
        for (i, e) in team
            .events
            .iter()
            .enumerate()
            .filter(|(_, e)| e.kind == "proposal_followup")
        {
            starts
                .entry(e.message.as_str())
                .and_modify(|pos| *pos = None)
                .or_insert(Some(i));
        }
        for ((draft, _, _), attempts) in opinions {
            let p = &mut rows[draft];
            if let Some(row) = summary(rt, &team, p, &attempts, &starts) {
                p.author_reviews.push(row);
            } else {
                partial = true;
            }
        }
        for p in rows {
            p.author_reviews
                .sort_by_key(|row| std::cmp::Reverse(DateTime::parse_from_rfc3339(&row.at).ok()));
        }
    }
    if partial {
        warnings.push("部分方案的作者转交记录无法核对，仍可打开方案查看稿件。".into());
    }
}

fn summary(
    rt: &Runtime,
    team: &Team,
    draft: &InboxProposal,
    attempts: &[(usize, &TeamMessage, Plan)],
    starts: &HashMap<&str, Option<usize>>,
) -> Option<InboxAuthorReview> {
    let (_, latest, plan) = attempts.last()?;
    let stamp = draft
        .author_stamps
        .get(usize::try_from(plan.version).ok()?.checked_sub(1)?)?;
    let author = role(team, &plan.author_id, &plan.author_session_id)?;
    let reviewer = role(team, &plan.reviewer_id, &plan.reviewer_session_id)?;
    if plan.team_id != team.id
        || draft.creator.agent_id.as_ref() != Some(&author.id)
        || draft.creator.session_id.as_ref() != Some(&author.session_id)
        || json!(stamp) != plan.updated_at
        || !rt.session_id_in_project(&author.session_id)
        || !rt.session_id_in_project(&reviewer.session_id)
    {
        return None;
    }
    plan.check_notice(team, None).ok()?;
    DateTime::parse_from_rfc3339(&plan.official_updated_at).ok()?;
    let mut previous = None;
    let mut after = 0;
    let mut status = None;
    for (index, message, _) in attempts {
        let sent = starts.get(message.id.as_str()).copied().flatten()?;
        if sent < after
            || message.text != latest.text
            || message.id.is_empty()
            || message.queued
            || message.cascade
            || message.source.as_deref() != Some("user")
            || message.agent_id.as_ref() != Some(&author.id)
            || team.events[sent].agent_id != message.agent_id
            || DateTime::parse_from_rfc3339(&message.at).is_err()
        {
            return None;
        }
        let begin = team.events[after..sent]
            .iter()
            .rposition(|e| e.kind == OPEN)?
            + after;
        let open = &team.events[begin];
        let prior: Value = serde_json::from_str(&open.message).ok()?;
        if open.agent_id != message.agent_id
            || prior["message_count"].as_u64()? != *index as u64
            || prior["team_id"] != team.id
            || prior["session_id"] != author.session_id
            || prior["subagent_id"] != *author.subagent_id.as_ref()?
        {
            return None;
        }
        let boundary = team.events[sent + 1..]
            .iter()
            .position(|e| matches!(e.kind.as_str(), OPEN | RETAINED))
            .map(|i| i + sent + 1);
        if let Some(end) = boundary {
            let proof = author_attempt(team, &team.events[begin..end], &team.events[end])?;
            if proof.request.id != message.id || proof.retry_of.as_deref() != previous {
                return None;
            }
            let result = proof.result["status"].as_str()?;
            if message.id != latest.id
                && (result == "completed" || !proof.result["turn_id"].is_null())
            {
                return None;
            }
            status = Some(result.to_owned());
            after = end + 1;
        } else {
            // No terminal receipt exists yet. Check the in-flight retry
            // against its explicit predecessor, never a time-based guess.
            let mut links = team.events[begin..sent]
                .iter()
                .filter(|e| e.kind == "proposal_followup_retry");
            if let Some(parent) = previous {
                let link = links.next()?;
                let data: Value = serde_json::from_str(&link.message).ok()?;
                if link.agent_id != message.agent_id
                    || data["retry_of"] != parent
                    || data["message_id"] != message.id
                {
                    return None;
                }
            }
            if links.next().is_some()
                || message.id != latest.id
                || !matches!(team.status.as_str(), "running" | "cancelling")
                || team.messages.iter().filter(|m| m.id == message.id).count() != 1
            {
                return None;
            }
            status = Some("pending".into());
        }
        previous = Some(message.id.as_str());
    }
    Some(InboxAuthorReview {
        team_id: team.id.clone(),
        team_name: team.name.clone(),
        archived: team.archived,
        author_id: author.id.clone(),
        author_name: author.name.clone(),
        author_session_id: author.session_id.clone(),
        reviewer_id: reviewer.id.clone(),
        reviewer_name: reviewer.name.clone(),
        tunnel_id: plan.tunnel_id.clone(),
        message_id: plan.message_id.clone(),
        dispatch_id: latest.id.clone(),
        at: latest.at.clone(),
        verdict: plan.verdict.clone(),
        status: status?,
        attempts: attempts.len(),
        version: plan.version,
        updated_at: plan.updated_at.clone(),
        official_updated_at: plan.official_updated_at.clone(),
    })
}
