use super::*;
use crate::{
    harness::{
        native_tests::{fixture_with_learning, request, settled, worker, worker_packet},
        review_fix_version, ReviewFixBatch, ReviewFixLane, TeamSpec,
    },
    synthesis::{review_fix_turn, DeliveryKind},
};

// The loopback fixture records real native tasks, model receipts and
// publication snapshots, including the paginated wire instruction.
#[tokio::test]
async fn paged_repairs_stay_with_their_own_supporting_author_turn() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    let mut author = worker("author", &[]);
    author.delivery = Some(DeliveryKind::Supporting);
    let original = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Sales".into(),
                goal: "Report May deliveries.".into(),
                agents: vec![author],
                files: vec![],
            },
        )
        .unwrap();
    let id = &original.id;
    rt.teams.start(rt.clone(), id).unwrap();
    request(&mut rx)
        .await
        .reply
        .send("10 deliveries.".into())
        .unwrap();
    let mut team = settled(rt, id).await;
    let before = review_fix_turn(rt, &team, &team.agents[0]).unwrap();
    let mut completed = Vec::new();
    for (n, message) in ["核对五月份交付数量。".repeat(1000), "Recheck June.".into()]
        .into_iter()
        .enumerate()
    {
        let request_id = Uuid::new_v4().to_string();
        let batch = ReviewFixBatch {
            expected: review_fix_version(&team).unwrap(),
            lanes: vec![ReviewFixLane {
                agent_id: "author".into(),
                request_id: request_id.clone(),
                message,
            }],
        };
        let started = rt.teams.start_review_fixes(rt.clone(), id, &batch).unwrap();
        let progress = |team: &Team| status(rt, team, &team.agents[0], &request_id);
        assert_eq!(progress(&started), ("sent", None));
        let req = request(&mut rx).await;
        if n == 0 {
            assert_eq!(
                worker_packet(&req)["instructions"][0]["encoding"],
                "jsonl-utf8-parts"
            );
        }
        assert_eq!(progress(&rt.teams.get(id).unwrap()), ("running", None));
        req.reply
            .send(format!("Verified {} deliveries.", n + 11))
            .unwrap();
        team = settled(rt, id).await;
        let turn = review_fix_turn(rt, &team, &team.agents[0]).unwrap();
        assert_ne!(turn, before);
        assert_eq!(progress(&team), ("delivered", Some(turn.clone())));
        let mut altered = team.clone();
        altered.messages.last_mut().unwrap().text.push('!');
        assert_eq!(progress(&altered), BLOCKED);
        let mut interrupted = team.clone();
        interrupted
            .events
            .iter_mut()
            .rev()
            .find(|e| e.kind == "agent_finished")
            .unwrap()
            .message = "author: failed".into();
        assert_eq!(progress(&interrupted), ("interrupted", None));
        completed.push((request_id, turn));
    }
    assert_ne!(completed[0].1, completed[1].1);
    for (request, turn) in completed {
        assert_eq!(
            status(rt, &team, &team.agents[0], &request),
            ("delivered", Some(turn))
        );
    }
    server.abort();
}
