use super::*;
use crate::{
    harness::{
        native_tests::{
            fixture_with_learning, request, settled, tool_reply, worker, worker_packet, Request,
        },
        TeamSpec,
    },
    model_evidence::{
        feedback::{self, Change, CoworkTarget, Rating, View},
        verified_assist,
    },
    tests::RuntimeFixture,
};
use serde_json::json;
use std::time::Duration;

const MODEL: &str = "local-subagent-fixture";

fn split(first: Request, second: Request) -> (Request, Request) {
    if worker_packet(&first)["agent_id"] == "author" {
        (first, second)
    } else {
        (second, first)
    }
}

/// A dependent worker takes one side assignment before its main job.
/// A busy worker takes two invitations in the same ordinary turn.
async fn complete(dedicated: bool) -> (RuntimeFixture, Team) {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    let team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Verify campaign totals".into(),
                goal: "Check the numbers and publish a report".into(),
                agents: vec![
                    worker("author", &[]),
                    worker("helper", if dedicated { &["author"] } else { &[] }),
                ],
                files: vec![],
            },
        )
        .unwrap();
    rt.teams.start(rt.clone(), &team.id).unwrap();
    let first = request(&mut rx).await;
    let (author, busy) = if dedicated {
        (first, None)
    } else {
        let (a, b) = split(first, request(&mut rx).await);
        (a, Some(b))
    };
    tool_reply(
        author,
        "invite",
        json!({
            "action":"invite","to":"helper","topic":"Check totals","text":"Compute 20 times 3"
        }),
    );
    let next = request(&mut rx).await;
    let (held, mut peer) = if let Some(peer) = busy {
        let id = &rt.teams.get(&team.id).unwrap().tunnels[0].id;
        tool_reply(
            next,
            "more",
            json!({
                "action":"invite","tunnel_id":id,"text":"Compute 30 times 3"
            }),
        );
        (request(&mut rx).await, peer)
    } else {
        let (author, peer) = split(next, request(&mut rx).await);
        // A shortlist retry should reuse the existing direct invitation.
        tool_reply(
            author,
            "retry",
            json!({
                "action":"invite","to":"helper","alternatives":["standby"],
                "topic":"Check totals","text":"Compute 20 times 3"
            }),
        );
        (request(&mut rx).await, peer)
    };
    let active = rt.teams.get(&team.id).unwrap();
    let tunnel = &active.tunnels[0];
    assert_eq!(tunnel.messages.len(), if dedicated { 1 } else { 2 });
    for (i, invite) in tunnel.messages.iter().enumerate() {
        tool_reply(
            peer,
            &format!("accept-{i}"),
            json!({
                "action":"accept_work","tunnel_id":tunnel.id,"reply_to":invite.id
            }),
        );
        tool_reply(
            request(&mut rx).await,
            &format!("deliver-{i}"),
            json!({
                "action":"complete_work","tunnel_id":tunnel.id,"reply_to":invite.id,"data":{"total":60 + 30 * i}
            }),
        );
        peer = request(&mut rx).await;
    }
    peer.reply.send("Totals verified.".into()).unwrap();
    if dedicated {
        tokio::time::timeout(Duration::from_secs(5), async {
            while rt.teams.get(&team.id).unwrap().agents[1].status != "pending" {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    held.reply
        .send("Draft with checked totals.".into())
        .unwrap();
    if dedicated {
        request(&mut rx)
            .await
            .reply
            .send("Final report with checked totals.".into())
            .unwrap();
    }
    let team = settled(rt, &team.id).await;
    server.abort();
    assert_eq!(team.status, "completed");
    (fixture, team)
}

fn access(rt: &Runtime, team: &Team, result: &TunnelMessage, change: Option<Change<'_>>) -> View {
    feedback::access_at(
        rt,
        &team.id,
        "helper",
        Some((&result.session_id, &result.run_id)),
        Some(CoworkTarget {
            tunnel_id: &team.tunnels[0].id,
            message_id: &result.id,
            turn_id: Some(&result.turn_id),
        }),
        change,
    )
    .unwrap()
}

fn vote(rt: &Runtime, team: &Team, result: &TunnelMessage, rating: Rating) -> View {
    let preview = access(rt, team, result, None);
    assert!(preview.available && preview.enabled, "{preview:?}");
    assert_eq!(preview.model.as_deref(), Some(MODEL));
    assert_eq!(preview.cowork.as_ref().unwrap().requester_model, MODEL);
    access(
        rt,
        team,
        result,
        Some(Change {
            revision: preview.revision.as_deref().unwrap(),
            expected: None,
            rating: Some(rating),
        }),
    )
}

#[tokio::test]
async fn reviewer_prices_only_a_complete_verified_side_turn_without_a_vote() {
    let (fixture, team) = complete(true).await;
    let rt = &fixture.runtime;
    let tunnel = &team.tunnels[0];
    let result = &tunnel.messages[2];
    let inspect = || verified_assist(rt, &team, "helper", &tunnel.id, &result.id).unwrap();
    assert!(verified_assist(rt, &team, "author", &tunnel.id, &result.id).is_none());
    let local = inspect();
    assert_eq!(local.requester_model, MODEL);
    assert_eq!(local.model, MODEL);
    assert_eq!(local.requests, Some(3));
    assert_eq!(local.cost_microusd, None);
    let chat = rt.sessions.get(&result.session_id).unwrap();
    let mut last = None;
    for (i, event) in chat.write().events.iter_mut().enumerate() {
        if let SessionEvent::ModelReceipt {
            turn_id, receipt, ..
        } = event
        {
            if turn_id == &result.turn_id && receipt.stage == "worker" {
                receipt.transport.kei_gateway = true;
                receipt.transport.metered = true;
                receipt.usage.input_tokens = Some(1000);
                receipt.usage.output_tokens = Some(100);
                receipt.usage.cache_read_tokens = Some(400);
                receipt.usage.cache_write_tokens = Some(0);
                last = Some(i);
            }
        }
    }
    assert_eq!(inspect().cost_microusd, None);
    crate::synthesis::impact::estimate::store_fixture_prices(
        &rt.outer_home,
        Utc::now(),
        json!({"success":true,"group_ratio":{"base":1.0,"low":0.5},
            "data":[{"model_name":MODEL,"quota_type":0,"enable_groups":["base","low"],
                "model_ratio":1.0,"completion_ratio":2.0,"cache_ratio":0.25}]}),
    );
    let priced = inspect();
    assert_eq!(priced.tokens, Some(3300));
    assert_eq!(priced.cost_microusd, Some(5400));
    // The helper already reported its result before this last request.
    chat.write().events.remove(last.unwrap());
    let partial = inspect();
    assert_eq!(partial.model, MODEL);
    assert_eq!(
        (partial.requests, partial.tokens, partial.cost_microusd),
        (None, None, None)
    );
    assert!(feedback::summary(rt).cowork.is_empty());
}

#[tokio::test]
async fn historical_side_turn_survives_primary_run_and_uses_only_its_own_receipts() {
    let (fixture, team) = complete(true).await;
    let rt = &fixture.runtime;
    let tunnel = &team.tunnels[0];
    let result = &tunnel.messages[2];
    assert_ne!(team.agents[1].run_id.as_ref(), Some(&result.run_id));
    let saved = vote(rt, &team, result, Rating::Adopted);
    let origin = saved.cowork.as_ref().unwrap();
    assert!(origin.start_ms.unwrap() <= origin.result_ms.unwrap());
    let summary = feedback::summary(rt);
    assert!(summary.individual.is_empty() && summary.collaborations.is_empty());
    let group = &summary.cowork[MODEL][0];
    assert_eq!((group.adopted, group.started, group.timed), (1, 1, 1));
    assert_eq!(group.efficiency.as_ref().unwrap().median_requests, 3);
    rt.teams
        .mutate(&team.id, |row| {
            row.agents[0].profile_id = "new-requester".into();
            row.agents[1].profile_id = "new-helper".into();
            Ok(())
        })
        .unwrap();
    let after = access(rt, &team, result, None);
    assert_eq!(after.revision, saved.revision);
    assert_eq!(after.token, saved.token);
    feedback::forget(rt, after.token.as_deref().unwrap()).unwrap();
    assert!(feedback::summary(rt).cowork.is_empty());

    let inspect = |t: &Team| resolve(rt, t, "helper", &tunnel.id, &result.id).unwrap();
    let mut other = team.clone();
    other.tunnels[0].messages[2].data = Some(json!({"total":9}));
    assert!(inspect(&other).is_none());
    let mut other = team.clone();
    other.tunnels[0].messages[2].run_id = team.agents[1].run_id.clone().unwrap();
    assert!(inspect(&other).is_none());
    let mut other = team.clone();
    other.tunnels[0].messages.push(tunnel.messages[1].clone());
    assert!(inspect(&other).is_none());
    let mut other = team.clone();
    other.tunnels[0].messages[0].started_at = Some("untrusted".into());
    let unmeasured = inspect(&other).unwrap();
    assert!(unmeasured.effort.is_none() && unmeasured.cowork.unwrap().start_ms.is_none());
    let foreign = RuntimeFixture::new(Default::default(), true);
    assert!(
        resolve(&foreign.runtime, &team, "helper", &tunnel.id, &result.id)
            .unwrap()
            .is_none()
    );

    // A model switch after the tool result cannot change its authorship,
    // but makes the total turn effort unsuitable for attribution.
    let chat = rt.sessions.get(&result.session_id).unwrap();
    let mut session = chat.write();
    let mut requests = session.events.iter_mut().filter_map(|e| match e {
        SessionEvent::ModelReceipt {
            turn_id, receipt, ..
        } if turn_id == &result.turn_id && receipt.stage == "worker" => Some(receipt),
        _ => None,
    });
    requests.nth(2).unwrap().usage.requested_model = Some("other-model".into());
    drop(session);
    let mixed = inspect(&team).unwrap();
    assert!(mixed.effort.is_none());
    assert_eq!(mixed.model, MODEL);
    let mut session = chat.write();
    for event in &mut session.events {
        if let SessionEvent::ToolResult { call_id, ok, .. } = event {
            if call_id == "deliver-0" {
                *ok = false;
            }
        }
    }
    drop(session);
    assert!(inspect(&team).is_none());
}

#[tokio::test]
async fn two_results_and_the_ordinary_delivery_in_one_turn_have_independent_votes() {
    let (fixture, team) = complete(false).await;
    let rt = &fixture.runtime;
    let messages = &team.tunnels[0].messages;
    let shared =
        verified_assist(rt, &team, "helper", &team.tunnels[0].id, &messages[3].id).unwrap();
    assert_eq!(
        (shared.requests, shared.tokens, shared.cost_microusd),
        (None, None, None)
    );
    let a = vote(rt, &team, &messages[3], Rating::Adopted);
    let b = vote(rt, &team, &messages[5], Rating::Revise);
    assert_eq!(a.turn_id, b.turn_id);
    assert_ne!(a.token, b.token);
    assert_ne!(a.revision, b.revision);
    let draft = feedback::access(rt, &team.id, "helper", None, None).unwrap();
    assert_eq!(draft.turn_id, a.turn_id);
    let ordinary = feedback::access(
        rt,
        &team.id,
        "helper",
        Some((&draft.session_id, &draft.run_id)),
        Some(Change {
            revision: draft.revision.as_deref().unwrap(),
            expected: None,
            rating: Some(Rating::Adopted),
        }),
    )
    .unwrap();
    assert!(ordinary.cowork.is_none());
    assert_eq!(feedback::history(rt).unwrap().len(), 3);
    let summary = feedback::summary(rt);
    assert_eq!(summary.individual.len(), 1);
    let group = &summary.cowork[MODEL][0];
    assert_eq!(
        (group.adopted, group.revise, group.started, group.timed),
        (1, 1, 0, 2)
    );
    assert!(group.efficiency.is_none());
    feedback::forget(rt, a.token.as_deref().unwrap()).unwrap();
    let summary = feedback::summary(rt);
    assert_eq!(summary.individual.len(), 1);
    assert_eq!(summary.cowork[MODEL][0].revise, 1);
    assert_eq!(summary.cowork[MODEL][0].adopted, 0);
}
