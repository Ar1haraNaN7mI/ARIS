//! Observe the real committed project inbox at the boundaries of each author
//! dispatch. A retained delivery is independent of its follow-up's outcome.
use super::super::Plan;
use crate::{
    harness::{Team, TeamStore},
    projects::ConversationEdit,
    synthesis::impact::review_inbox,
    Runtime,
};
use serde_json::{json, Value};

const PRIVATE_ERROR: &str = "private worker start failure";

pub(super) fn no_dispatch(rt: &Runtime) {
    let report = review_inbox(rt).unwrap();
    assert_eq!(report.proposals.len(), 1);
    assert!(report.teams.is_empty());
    // A reviewer notice alone is not a dispatched author task.
    assert!(report.proposals[0].author_reviews.is_empty());
    assert!(json!(report.proposals[0]).get("author_reviews").is_none());
}

pub(super) fn latest(
    rt: &Runtime,
    team: &Team,
    plan: &Plan,
    status: &str,
    attempts: usize,
    head: u64,
) {
    let report = review_inbox(rt).unwrap();
    let dispatch = team.messages.last().unwrap();
    assert_eq!(report.proposals.len(), 1);
    let draft = &report.proposals[0];
    assert_eq!(draft.id, plan.proposal_id);
    assert_eq!(draft.entry_id, plan.id);
    assert_eq!(draft.version, head);
    assert_eq!(draft.author_reviews.len(), 1, "{:?}", report.warnings);
    let row = &draft.author_reviews[0];
    assert_eq!(row.team_id, team.id);
    assert_eq!(row.team_name, team.name);
    assert_eq!(row.archived, team.archived);
    assert_eq!(row.author_id, plan.author_id);
    assert_eq!(row.author_name, team.agents[0].name);
    assert_eq!(row.author_session_id, plan.author_session_id);
    assert_eq!(row.reviewer_id, plan.reviewer_id);
    assert_eq!(row.reviewer_name, team.agents[1].name);
    assert_eq!(row.tunnel_id, plan.tunnel_id);
    assert_eq!(row.message_id, plan.message_id);
    assert_eq!(row.verdict, plan.verdict);
    assert_eq!(row.version, plan.version);
    assert_eq!(row.updated_at, plan.updated_at);
    assert_eq!(row.official_updated_at, plan.official_updated_at);
    assert_eq!(row.status, status);
    assert_eq!(row.attempts, attempts);
    assert_eq!(row.dispatch_id, dispatch.id);
    assert_eq!(row.at, dispatch.at);
    if status == "failed" {
        // The unchanged document has no dependent delivery awaiting refresh.
        assert!(report.teams.is_empty());
    }
    let snapshot = json!(report).to_string();
    for private in [
        PRIVATE_ERROR,
        "aris.proposal_followup.v1",
        "Original design report.",
        "Both use the same color.",
        "键盘焦点是否与悬停颜色一致？",
        "天青色",
        "按钮悬停时用深青色",
        "按钮悬停与键盘焦点均用深青色",
    ] {
        assert!(!snapshot.contains(private), "private field in inbox");
    }
}

pub(super) fn fail_before_start(rt: &Runtime, staged: &Team, plan: &Plan) {
    let mut failed = staged.clone();
    TeamStore::event(&mut failed, None, "started", "Starting the author");
    failed.status = "failed".into();
    failed.agents[0].error = Some(PRIVATE_ERROR.into());
    TeamStore::event(&mut failed, None, "error", PRIVATE_ERROR);
    assert!(crate::harness::proposal_retention::finish(rt, &mut failed).unwrap());
    assert_eq!(failed.status, "completed");
    rt.teams.save(&failed).unwrap();
    latest(rt, &failed, plan, "failed", 1, 1);
}

pub(super) fn archive_and_damage(rt: &Runtime, team: &Team, plan: &Plan) {
    // A copied team can still point at a reviewer in a different project.
    // Do not expose that notice even if the local draft and author match.
    let reviewer = rt.sessions.get_or_load(&plan.reviewer_session_id).unwrap();
    let original = reviewer
        .write()
        .cwd
        .replace(rt.outer_home.display().to_string());
    let foreign = review_inbox(rt).unwrap();
    reviewer.write().cwd = original;
    assert_eq!(foreign.proposals.len(), 1);
    assert!(foreign.proposals[0].author_reviews.is_empty());

    rt.teams
        .edit_conversation(rt, &team.id, ConversationEdit::Archive(true))
        .unwrap();
    let archived = rt.teams.read(&team.id).unwrap();
    assert!(archived.archived);
    latest(rt, &archived, plan, "completed", 2, 1);
    let local = Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    latest(&local, &archived, plan, "completed", 2, 1);

    // A broken link invalidates the chain. Never promote its predecessor
    // back into a pending retry, and keep the proposal itself available.
    let mut damaged = archived;
    let event = damaged
        .events
        .iter_mut()
        .find(|e| e.kind == "proposal_followup_retry")
        .unwrap();
    let mut link: Value = serde_json::from_str(&event.message).unwrap();
    link["retry_of"] = json!(plan.message_id);
    event.message = link.to_string();
    rt.teams.save(&damaged).unwrap();
    let partial = review_inbox(rt).unwrap();
    assert!(partial.incomplete);
    assert_eq!(partial.proposals.len(), 1);
    assert!(partial.proposals[0].author_reviews.is_empty());
    assert_eq!(json!(rt.teams.read(&team.id).unwrap()), json!(damaged));
}
