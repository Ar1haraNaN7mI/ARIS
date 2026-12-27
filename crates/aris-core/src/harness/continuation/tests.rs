use super::*;
use crate::{
    harness::{
        tests::{agent, team},
        TeamExecutionBudget, TeamStore,
    },
    project_memory::MemoryTrace,
    synthesis::{self, DeliveryKind},
    tests::RuntimeFixture,
    SessionEvent, TaskState,
};
use aris_protocol::RunState;
use chrono::Utc;
use std::fs;

fn assignments(ids: &[&str]) -> Vec<AdminAssignment> {
    ids.iter()
        .map(|id| AdminAssignment {
            agent_id: (*id).into(),
            instruction: "复核".into(),
        })
        .collect()
}

fn chain() -> Team {
    let mut t = team(vec![
        agent("research", &[], &["private-report.md"]),
        agent("analysis", &["research"], &[]),
        agent("editor", &["analysis"], &[]),
        agent("unrelated", &[], &[]),
    ]);
    for a in &mut t.agents {
        a.status = "completed".into();
    }
    t
}

// Publish a real task, run, file proof and final-turn trace. The other
// completed workers deliberately represent sessions predating snapshots.
fn publish(rt: &Runtime, t: &mut Team, context: Value) {
    let session = rt.sessions.create();
    session.write().cwd = Some(rt.workspace_root.to_string_lossy().into_owned());
    t.agents[0].session_id = session.read().id.clone();
    t.agents[0].delivery = Some(DeliveryKind::Supporting);
    TeamStore::register_workers(t);
    rt.teams.save(t).unwrap();
    let worker = &t.agents[0];
    let proof = synthesis::prepare(rt, t, worker, "report".into()).unwrap();
    let task = rt.teams.prepare_task(rt, t, worker, "report").unwrap();
    rt.tasks
        .transition_task(&task.id, TaskState::Running)
        .unwrap();
    let run = rt.tasks.create_run(&task.id, 1).unwrap();
    let text = "内部交付【记忆：币种】";
    let path = &worker.files[0];
    fs::write(rt.workspace_root.join(path), text).unwrap();
    {
        let mut s = session.write();
        s.append(SessionEvent::TurnStart {
            id: "published".into(),
            at: Utc::now(),
            profile_id: None,
            model_id: None,
            family: None,
        });
        s.append(SessionEvent::ToolCall {
            id: "write".into(),
            call_id: "file".into(),
            name: "write_file".into(),
            arguments: json!({"path":path, "content":text}),
            at: Utc::now(),
        });
        s.append(SessionEvent::ToolResult {
            id: "result".into(),
            call_id: "file".into(),
            name: "write_file".into(),
            ok: true,
            content: "done".into(),
            at: Utc::now(),
        });
        s.append(SessionEvent::AssistantMessage {
            id: "answer".into(),
            text: text.into(),
            reasoning: None,
            provider_items: None,
            replay_route: None,
            at: Utc::now(),
        });
        MemoryTrace::from_context(&context).append_to(&mut s, "published", "answer", text);
        s.append(SessionEvent::TurnEnd {
            id: "published".into(),
            at: Utc::now(),
        });
    }
    rt.tasks
        .transition_run(&run.id, RunState::Completed)
        .unwrap();
    rt.tasks
        .transition_task(&task.id, TaskState::Completed)
        .unwrap();
    synthesis::capture(rt, t, worker, &task.id, Some(&run.id), &proof).unwrap();
    t.agents[0].task_id = Some(task.id);
    t.agents[0].run_id = Some(run.id);
    t.agents[0].output = text.into();
    t.status = "planning".into();
}

#[test]
fn dollar_planning_prices_only_proven_work_without_exposing_saved_content_or_account_data() {
    use crate::{
        harness::budget::{Limits, TeamBudget},
        kei::{save_kei_config, ModelFamily, ModelProfileConfig},
        synthesis::impact::estimate::{conversation::planning_estimates, store_fixture_prices},
        KeiConfig,
    };
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut t = chain();
    let mut primary = ModelProfileConfig::new(ModelFamily::Gpt, "text");
    primary.id = "private-profile".into();
    primary.base_url = Some("https://kei-code.com/v1".into());
    let mut backup = primary.clone();
    backup.model = "alt".into();
    backup.id = "private-backup".into();
    primary.fallback_profile_ids = vec![backup.id.clone()];
    t.agents[0].profile_id = primary.id.clone();
    save_kei_config(
        &rt.outer_home,
        &KeiConfig {
            profiles: vec![primary, backup],
            ..Default::default()
        },
    )
    .unwrap();
    publish(rt, &mut t, Value::Null);
    let prior = inspect(rt, &t).unwrap();
    let chat = rt.sessions.get(&t.agents[0].session_id).unwrap();
    let receipt = SessionEvent::ModelReceipt{
        id:"private-receipt".into(), turn_id:"published".into(), at:Utc::now(),
        receipt:Box::new(serde_json::from_value(json!({
            "stage":"worker","call_id":"private-call","attempt":1,"route":"primary",
            "elapsed_ms":1,"status":"success","http_status":200,"metered":true,"kei_gateway":true,
            "usage":{"protocol":"responses","model":"text","requested_model":"text",
                "input_tokens":120,"output_tokens":10,"request_id":"private-id"}
        })).unwrap()),
    };
    chat.write().events.insert(1, receipt);
    let prices = json!({"success":true,"group_ratio":{"basic":1.0},"data":[
        {"model_name":"text","quota_type":1,"model_price":0.25,"enable_groups":["basic"]},
        {"model_name":"alt","quota_type":1,"model_price":0.50,"enable_groups":["basic"]}
    ]});
    store_fixture_prices(&rt.outer_home, Utc::now(), prices);
    assert!(planning_estimates(rt, &t, &prior).is_none());
    t.usage_budget = Some(
        TeamBudget::new(Limits {
            max_usd: Some(2.),
            ..Default::default()
        })
        .unwrap(),
    );
    let hint = planning_estimates(rt, &t, &prior).unwrap();
    assert_eq!(
        hint["workers"],
        json!([{"agent_id":"research","calls":1,"attempts":1,"low_usd":0.25,"high_usd":0.75}])
    );
    for secret in [
        "private",
        "内部交付",
        "published",
        "https://",
        "private-report.md",
    ] {
        assert!(!hint.to_string().contains(secret));
    }
    assert_eq!(t.usage_budget.unwrap().requests, 0);
}

#[test]
fn legacy_roles_allow_reuse_but_not_skipping_a_reassigned_bridge() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut t = chain();
    let plan = inspect(rt, &t).unwrap();
    assert_eq!(plan.packet()["roles"][0]["status"], "unverified");
    assert!(!plan.is_current("research", "published"));
    plan.check(&t, &[], &assignments(&["editor"])).unwrap();
    let next = [agent("proofreader", &["editor"], &[])];
    let err = plan
        .check(&t, &next, &assignments(&["proofreader", "research"]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("analysis") && err.contains("editor") && !err.contains("unrelated"));
    plan.check(
        &t,
        &next,
        &assignments(&["proofreader", "research", "analysis", "editor"]),
    )
    .unwrap();
    t.status = "running".into();
    t.agents[0].status = "running".into();
    t.execution_budget = Some(TeamExecutionBudget::dispatch(
        rt,
        vec!["research".into(), "editor".into()],
        false,
    ));
    let live = inspect(rt, &t).unwrap();
    assert_eq!(live.packet()["roles"][0]["status"], "unpublished");
    assert!(live
        .check_inputs(&t, &t.agents[2])
        .unwrap_err()
        .to_string()
        .contains("analysis"));
    t.execution_budget
        .as_mut()
        .unwrap()
        .agent_ids
        .push("analysis".into());
    live.check_inputs(&t, &t.agents[2]).unwrap();
}

#[test]
fn stale_files_cross_unverified_bridges_only_on_the_selected_path() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut t = chain();
    publish(rt, &mut t, Value::Null);
    let original = inspect(rt, &t).unwrap();
    assert!(original.is_current("research", "published"));
    assert!(!original.is_current("research", "other-turn"));
    TeamStore::event(&mut t, None, "model_usage", "billing");
    t.messages
        .push(serde_json::from_value(json!({"id":"followup","text":"继续","at":"today"})).unwrap());
    assert!(original.unchanged(&inspect(rt, &t).unwrap()));
    fs::write(rt.workspace_root.join("private-report.md"), "revised").unwrap();
    let plan = inspect(rt, &t).unwrap();
    assert!(!original.unchanged(&plan));
    assert!(!plan.is_current("research", "published"));
    let packet = plan.packet();
    assert_eq!(
        packet["refresh_waves"],
        json!([["research"], ["analysis"], ["editor"]])
    );
    assert!(!packet.to_string().contains("private-report"));
    assert!(!packet.to_string().contains("内部交付"));
    plan.check(&t, &[], &[]).unwrap();
    plan.check(&t, &[], &assignments(&["unrelated"])).unwrap();
    let err = plan
        .check(&t, &[], &assignments(&["editor"]))
        .unwrap_err()
        .to_string();
    assert!(packet.to_string().contains("file_changed"));
    assert!(err.contains("research") && err.contains("文件已改动") && err.contains("analysis"));
    plan.check(&t, &[], &assignments(&["research", "analysis", "editor"]))
        .unwrap();
    fs::write(rt.workspace_root.join("private-report.md"), "revised twice").unwrap();
    assert!(!plan.unchanged(&inspect(rt, &t).unwrap()));
    t.agents[0].files.push("unverified.bin".into());
    assert_eq!(
        inspect(rt, &t).unwrap().packet()["roles"][0]["status"],
        "affected"
    );
    assert_eq!(
        impact::preview(rt, &t).unwrap().lanes[0].status,
        "unverified"
    );
}

#[test]
fn memory_details_stay_local_and_disabled_memory_does_not_invalidate_a_plan() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    rt.settings.write().memory_inject = true;
    let mut t = chain();
    let cited = rt.project_memory.save("币种", "EUR", None).unwrap();
    let provided = rt.project_memory.save("地区", "CN", None).unwrap();
    publish(rt, &mut t, json!({"entries":[cited,provided]}));
    let initial = inspect(rt, &t).unwrap();
    rt.settings.write().memory_inject = false;
    let disabled = inspect(rt, &t).unwrap();
    for prior in [&cited, &provided] {
        rt.project_memory
            .save(
                &prior.title,
                "new",
                Some((&prior.id, &prior.updated_at.to_rfc3339())),
            )
            .unwrap();
    }
    let hidden = inspect(rt, &t).unwrap();
    assert!(hidden.unchanged(&disabled));
    assert!(!hidden.packet().to_string().contains("memory"));
    assert!(hidden.is_current("research", "published"));
    assert!(hidden.notes(&t).is_empty());
    hidden.check(&t, &[], &assignments(&["editor"])).unwrap();
    rt.settings.write().memory_inject = true;
    let plan = inspect(rt, &t).unwrap();
    assert!(!initial.unchanged(&plan));
    let packet = plan.packet().to_string();
    assert!(packet.contains("memory_updated"));
    assert!(
        !packet.contains(&cited.id) && !packet.contains(&provided.id) && !packet.contains("币种")
    );
    let targets = plan.notes(&t);
    assert_eq!(targets.len(), 1);
    assert_eq!(targets["research"].len(), 1);
    assert_eq!(targets["research"][0].id, cited.id);
    let mut duplicate = plan.clone();
    let extra = duplicate.0.lanes[0].reasons.clone();
    duplicate.0.lanes[0].reasons.extend(extra);
    assert_eq!(duplicate.notes(&t), targets);
    t.dispatch_agent_ids = Some(vec!["editor".into()]);
    assert!(plan.notes(&t).is_empty());
    assert!(plan.check_inputs(&t, &t.agents[2]).is_err());
    t.dispatch_agent_ids = None;
    rt.project_memory
        .delete(&cited.id, &targets["research"][0].updated_at.to_rfc3339())
        .unwrap();
    let deleted = inspect(rt, &t).unwrap();
    assert!(deleted.notes(&t).is_empty());
    let err = deleted
        .check(&t, &[], &assignments(&["analysis"]))
        .unwrap_err();
    assert!(deleted.packet().to_string().contains("memory_deleted"));
    assert!(err.to_string().contains("项目记忆已删除"));
}

#[test]
fn a_changed_discussion_invalidates_the_receipt_but_a_closed_empty_tunnel_does_not() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let mut t = chain();
    publish(rt, &mut t, Value::Null);
    let original = inspect(rt, &t).unwrap();
    t.tunnels.push(
        serde_json::from_value(json!({
            "id":"thread","participants":["research","analysis"],"topic":"口径",
            "status":"closed","messages":[],"created_at":"now","updated_at":"now"
        }))
        .unwrap(),
    );
    assert!(original.unchanged(&inspect(rt, &t).unwrap()));
    t.tunnels[0].decision = Some(
        serde_json::from_value(json!({
            "proposal_id":"proposal","text":"内部决定","accepted_by":["analysis"],"at":"now"
        }))
        .unwrap(),
    );
    let changed = inspect(rt, &t).unwrap();
    assert!(!original.unchanged(&changed));
    assert!(!changed.packet().to_string().contains("内部决定"));
    assert!(changed.packet().to_string().contains("discussion_changed"));
    assert!(changed
        .check(&t, &[], &assignments(&["analysis"]))
        .unwrap_err()
        .to_string()
        .contains("协作记录已更新"));
}
