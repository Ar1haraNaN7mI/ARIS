//! The same loopback worker goes through native failure, replacement and
//! resubmission. The request stream catches accidental extra work.
use super::*;
use crate::harness::recovery::Change;

fn add_replacement(rt: &Runtime) {
    let mut config = crate::load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    let mut replacement = config.profile("native").unwrap();
    replacement.id = "replacement".into();
    replacement.model = "local-replacement".into();
    config.profiles.push(replacement);
    crate::save_kei_config(&rt.outer_home, &config).unwrap();
}

fn switch(agent_id: &str, profile_id: &str) -> Change {
    Change {
        agent_id: agent_id.into(),
        profile_id: profile_id.into(),
    }
}

async fn failed_chain(rt: &Arc<Runtime>, rx: &mut mpsc::Receiver<Request>) -> Team {
    add_replacement(rt);
    let team = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Recover a scoped selection".into(),
                goal: "Collect, analyse and publish".into(),
                agents: vec![
                    worker("source", &[]),
                    worker("analysis", &["source"]),
                    worker("writer", &["analysis"]),
                    worker("outside", &[]),
                ],
                files: vec![],
            },
        )
        .unwrap();
    rt.teams
        .mutate(&team.id, |t| {
            t.dispatch_agent_ids = Some(vec!["source".into(), "analysis".into(), "writer".into()]);
            Ok(())
        })
        .unwrap();
    rt.teams.start(rt.clone(), &team.id).unwrap();
    let source = request(rx).await;
    assert_eq!(worker_packet(&source)["agent_id"], "source");
    source.reply.send("retained-source-result".into()).unwrap();
    let analysis = request(rx).await;
    assert_eq!(worker_packet(&analysis)["agent_id"], "analysis");
    analysis
        .reply
        .send("LOCAL_TOOL_FIXTURE:{invalid".into())
        .unwrap();
    let failed = settled(rt, &team.id).await;
    assert_eq!(failed.status, "failed");
    assert_eq!(failed.agents[0].status, "completed");
    assert_eq!(failed.agents[1].status, "failed");
    assert!(failed.agents[2].task_id.is_none() && failed.agents[3].task_id.is_none());
    assert!(rx.try_recv().is_err());
    failed
}

#[tokio::test]
async fn repair_rebinds_only_the_failed_worker_and_continues_its_original_scope() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    let failed = failed_chain(rt, &mut rx).await;
    let id = &failed.id;
    let preview = rt.teams.recovery_preview(rt, id).unwrap();
    assert!(preview.blocked.is_none(), "{:?}", preview.blocked);
    assert_eq!(preview.retained, ["source"]);
    assert_eq!(preview.lanes.len(), 2);
    let target = preview
        .lanes
        .iter()
        .find(|l| l.agent_id == "analysis")
        .unwrap();
    assert_eq!(target.session_id, failed.agents[1].session_id);
    assert_eq!(target.profile_id, "native");
    assert!(preview.lanes.iter().any(|l| l.agent_id == "writer"));
    assert_eq!(json!(rt.teams.get(id).unwrap()), json!(failed));
    assert!(rx.try_recv().is_err());

    let changes = [switch("analysis", "replacement")];
    let start = rt
        .teams
        .recover(rt.clone(), id, &preview.revision, &changes)
        .unwrap();
    assert_eq!(start.status, "running");
    let retry = request(&mut rx).await;
    assert_eq!(retry.body["model"], "local-replacement");
    let packet = worker_packet(&retry);
    assert_eq!(packet["agent_id"], "analysis");
    assert_eq!(
        packet["source_deliveries"][0]["text"],
        "retained-source-result"
    );
    // The in-flight request holds the controller lease. A double click cannot
    // launch another lane or consume the original request.
    assert!(rt
        .teams
        .recover(rt.clone(), id, &preview.revision, &changes)
        .is_err());
    assert!(rx.try_recv().is_err());
    retry
        .reply
        .send("replacement-analysis-result".into())
        .unwrap();
    let writer = request(&mut rx).await;
    assert_eq!(writer.body["model"], "local-subagent-fixture");
    let packet = worker_packet(&writer);
    assert_eq!(packet["agent_id"], "writer");
    assert_eq!(
        packet["source_deliveries"][0]["text"],
        "replacement-analysis-result"
    );
    writer.reply.send("Published after retry.".into()).unwrap();

    let done = settled(rt, id).await;
    assert_eq!(done.status, "completed");
    assert_eq!(json!(done.agents[0]), json!(failed.agents[0]));
    assert_eq!(json!(done.agents[3]), json!(failed.agents[3]));
    let worker = &done.agents[1];
    assert_eq!(worker.profile_id, "replacement");
    assert_eq!(worker.session_id, failed.agents[1].session_id);
    assert_eq!(worker.subagent_id, failed.agents[1].subagent_id);
    assert_ne!(worker.run_id, failed.agents[1].run_id);
    let session = rt.sessions.get_or_load(&worker.session_id).unwrap();
    let turns: Vec<_> = session
        .read()
        .events
        .iter()
        .filter_map(|event| match event {
            crate::SessionEvent::TurnStart { model_id, .. } => model_id.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(turns, ["local-subagent-fixture", "local-replacement"]);
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn invalid_or_stale_repair_never_applies_a_partial_profile_change() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    let failed = failed_chain(rt, &mut rx).await;
    let id = &failed.id;
    let preview = rt.teams.recovery_preview(rt, id).unwrap();
    for invalid in [
        switch("writer", "missing-profile"),
        switch("source", "replacement"),
        switch("outside", "replacement"),
        switch("analysis", "native"),
    ] {
        let edits = [switch("analysis", "replacement"), invalid];
        assert!(rt
            .teams
            .recover(rt.clone(), id, &preview.revision, &edits)
            .is_err());
        assert_eq!(json!(rt.teams.get(id).unwrap()), json!(failed));
        assert!(rx.try_recv().is_err());
    }
    let updated = rt
        .teams
        .set_model(rt, id, "analysis", "replacement")
        .unwrap();
    assert!(rt
        .teams
        .recover(rt.clone(), id, &preview.revision, &[])
        .is_err());
    assert_eq!(json!(rt.teams.get(id).unwrap()), json!(updated));
    assert!(rx.try_recv().is_err());
    server.abort();
}

#[tokio::test]
async fn retry_with_unchanged_profile_preserves_the_admin_dispatch() {
    let (fixture, mut rx, server) = fixture().await;
    let rt = &fixture.runtime;
    let team = start_short_admin_dispatch(rt, vec![worker("reader", &[])]);
    request(&mut rx)
        .await
        .reply
        .send("LOCAL_TOOL_FIXTURE:{invalid".into())
        .unwrap();
    let failed = settled(rt, &team.id).await;
    assert_eq!(failed.status, "failed");
    let preview = rt.teams.recovery_preview(rt, &team.id).unwrap();
    assert!(preview.blocked.is_none(), "{:?}", preview.blocked);
    rt.teams
        .recover(rt.clone(), &team.id, &preview.revision, &[])
        .unwrap();
    let retry = request(&mut rx).await;
    assert_eq!(worker_packet(&retry)["agent_id"], "reader");
    retry.reply.send("Read successfully.".into()).unwrap();
    let done = settled(rt, &team.id).await;
    assert_eq!(done.status, "completed");
    assert_eq!(json!(done.admin), json!(failed.admin));
    assert_eq!(json!(done.execution_budget), json!(failed.execution_budget));
    assert_eq!(json!(done.messages), json!(failed.messages));
    assert_eq!(done.agents[0].session_id, failed.agents[0].session_id);
    assert!(rx.try_recv().is_err());
    server.abort();
}
