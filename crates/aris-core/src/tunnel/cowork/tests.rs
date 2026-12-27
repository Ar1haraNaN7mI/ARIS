use super::*;
use crate::{
    model_evidence::PartnerEfficiency,
    tunnel::{
        perform,
        tests::{participant, read_channel, setup_with_memory},
    },
};
use aris_llm::{AttemptReceipt, AttemptRoute};
use serde_json::json;

fn open_capacity(rt: &Runtime, actor: &Actor, offered: &[&str]) -> Team {
    rt.teams
        .mutate(&actor.team_id, |team| {
            crate::harness::capacity::test_team(rt, team, &actor.agent_id, "b");
            team.execution_budget
                .as_mut()
                .unwrap()
                .agent_ids
                .push("c".into());
            let worker = team.agents.iter_mut().find(|a| a.id == "a").unwrap();
            worker.task_id = Some(actor.task_id.clone());
            let backup = team.agents.iter_mut().find(|a| a.id == "c").unwrap();
            backup.status = "pending".into();
            backup.depends_on = vec!["a".into()];
            crate::harness::TeamStore::event(team, None, "started", "test");
            crate::harness::TeamStore::event(team, Some(&actor.agent_id), "capacity_offer",
            &json!({"session_id":actor.session_id,"task_id":actor.task_id,"turn_id":actor.turn_id,
                "available":offered,"blocked":["b","c"],"progress":2}).to_string());
            Ok(())
        })
        .unwrap()
}

fn idle_request() -> Value {
    json!({"action":"invite","idle_only":true,"to":"b","topic":"统计","data":{"row":1}})
}

#[test]
fn idle_invitation_uses_one_turn_and_replays_only_the_same_request_even_after_close() {
    let (fixture, team, _lease) = setup_with_memory(false);
    let rt = &fixture.runtime;
    let actor = participant(&team, "a");
    let args = idle_request();
    assert!(perform(rt, &actor, &args).is_err());
    open_capacity(rt, &actor, &["b", "c"]);
    let mut stale = participant(&team, "a");
    stale.turn_id = "prior".into();
    assert!(perform(rt, &stale, &args).is_err());
    let receipt = perform(rt, &actor, &args).unwrap();
    let first = rt.teams.read(&team.id).unwrap();
    assert_eq!(receipt["tunnel"]["messages"][0]["to"], "b");
    assert_eq!(perform(rt, &actor, &args).unwrap(), receipt);
    for (key, value) in [
        ("data", json!({"row":2})),
        ("topic", json!("different")),
        ("to", json!("c")),
        ("resume_on_reply", json!(true)),
    ] {
        let mut changed = args.clone();
        changed[key] = value;
        assert!(perform(rt, &actor, &changed).is_err());
    }
    let state = rt.teams.read(&team.id).unwrap();
    assert_eq!(state.tunnels.len(), 1);
    assert_eq!(state.events.len(), first.events.len());
    assert_eq!(state.tunnels[0].messages.len(), 1);
    let msg = &state.tunnels[0].messages[0];
    assert!(msg.idle_only && msg.cowork_choice.is_none());
    assert_eq!(msg.idle_requested.as_deref(), Some("b"));
    perform(
        rt,
        &actor,
        &json!({"action":"close","tunnel_id":state.tunnels[0].id}),
    )
    .unwrap();
    let replay = perform(rt, &actor, &args).unwrap();
    assert_eq!(replay["tunnel"]["messages"], receipt["tunnel"]["messages"]);
    assert_eq!(replay["tunnel"]["status"], "closed");
    assert_eq!(rt.teams.read(&team.id).unwrap().tunnels.len(), 1);
}

#[test]
fn spare_dispatch_rechecks_the_live_team_and_cannot_escape_the_offered_set() {
    let (fixture, team, _lease) = setup_with_memory(false);
    let rt = &fixture.runtime;
    let actor = participant(&team, "a");
    let mut args = idle_request();
    args["alternatives"] = json!(["c"]);
    let current = open_capacity(rt, &actor, &["b", "c"]);
    let resolve = |team: &Team| {
        prepare(rt, &actor, "invite", &args)
            .unwrap()
            .unwrap()
            .resolve(team, &actor, &args, "b", "统计")
    };
    assert_eq!(resolve(&current).unwrap().to, "b");
    let mut changed = current.clone();
    changed
        .agents
        .iter_mut()
        .find(|p| p.id == "b")
        .unwrap()
        .profile_id = "rebound".into();
    assert_eq!(resolve(&changed).unwrap().to, "c");
    changed.execution_budget.as_mut().unwrap().max_parallel = 1;
    assert!(resolve(&changed).is_err());
    let mut replaced = current.clone();
    crate::harness::TeamStore::event(&mut replaced, None, "started", "another dispatch");
    assert!(resolve(&replaced).is_err());
    let busy = |t: &mut Team| {
        t.agents.iter_mut().find(|p| p.id == "a").unwrap().files = vec!["sheet.csv".into()];
        t.agents.iter_mut().find(|p| p.id == "b").unwrap().files = vec!["SHEET.CSV".into()];
        Ok(())
    };
    open_capacity(rt, &actor, &["b"]);
    rt.teams.mutate(&team.id, busy).unwrap();
    assert!(perform(rt, &actor, &args).is_err());
    assert!(rt.teams.read(&team.id).unwrap().tunnels.is_empty());
    open_capacity(rt, &actor, &["b", "c"]);
    rt.teams.mutate(&team.id, busy).unwrap();
    assert!(perform(rt, &actor, &idle_request()).is_err());
    let receipt = perform(rt, &actor, &args).unwrap();
    assert_eq!(receipt["tunnel"]["messages"][0]["to"], "c");
    assert_eq!(perform(rt, &actor, &args).unwrap(), receipt);
    let saved = rt.teams.read(&team.id).unwrap();
    let message = &saved.tunnels[0].messages[0];
    assert_eq!(message.idle_requested.as_deref(), Some("b"));
    assert!(message.idle_only && message.cowork_choice.is_none());
    for packet in [
        read_channel(rt, &actor, &receipt),
        read_channel(rt, &participant(&team, "c"), &receipt),
        receipt,
    ] {
        for key in [
            "idle_only",
            "idle_requested",
            "alternatives",
            "cowork_choice",
        ] {
            assert!(!packet.to_string().contains(key));
        }
    }
}

#[test]
fn idle_routing_uses_verified_comparisons_without_inventing_scores_or_falling_back_to_a_busy_peer()
{
    let (_fixture, team, _lease) = setup_with_memory(false);
    let select = |available: &[&str], b, c| {
        idle_target(
            vec![b, c],
            &available.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            "b",
        )
    };
    let both = &["b", "c"];
    let chosen = select(both, peer(&team, "b", 0, 3), peer(&team, "c", 3, 0));
    assert_eq!(chosen.to, "c");
    assert_eq!(chosen.choice.unwrap().reason, "quality");
    let same = select(both, peer(&team, "b", 3, 0), peer(&team, "c", 3, 0));
    assert_eq!(same.to, "b");
    assert!(same.choice.is_none());
    let busy = select(&["c"], peer(&team, "b", 4, 0), peer(&team, "c", 1, 3));
    assert_eq!(busy.to, "c");
    assert_eq!(busy.choice.unwrap().reason, "idle");
    let cold = select(&["c"], peer(&team, "b", 4, 0), peer(&team, "c", 1, 1));
    assert_eq!(cold.to, "c");
    assert!(cold.choice.is_none());
}

#[test]
fn idle_only_cannot_convert_an_existing_tunnel_or_another_action() {
    let (fixture, team, _lease) = setup_with_memory(false);
    let rt = &fixture.runtime;
    let actor = participant(&team, "a");
    open_capacity(rt, &actor, &["b", "c"]);
    let mut args = idle_request();
    args["idle_only"] = json!("true");
    assert!(perform(rt, &actor, &args).is_err());
    args["action"] = json!("send");
    args["idle_only"] = json!(true);
    assert!(perform(rt, &actor, &args).is_err());
    args["idle_only"] = Value::Null;
    let notice = perform(rt, &actor, &args).unwrap();
    let mut request = idle_request();
    request["alternatives"] = json!(["c"]);
    assert!(perform(rt, &actor, &request).is_err());
    request["tunnel_id"] = notice["tunnel"]["id"].clone();
    assert!(perform(rt, &actor, &request).is_err());
    request["idle_only"] = json!(false);
    perform(rt, &actor, &request).unwrap();
    let after = rt.teams.read(&team.id).unwrap();
    assert_eq!(after.tunnels.len(), 1);
    assert_eq!(after.tunnels[0].messages.len(), 2);
    assert!(after.tunnels[0]
        .messages
        .iter()
        .all(|m| !m.idle_only && m.idle_requested.is_none()));
}

fn peer(team: &Team, id: &str, adopted: usize, revise: usize) -> Candidate {
    let p = team.agents.iter().find(|a| a.id == id).unwrap();
    Candidate {
        id: id.into(),
        session: p.session_id.clone(),
        profile: p.profile_id.clone(),
        healthy: true,
        vision: false,
        evidence: CoworkGroup {
            requester_model: "requester".into(),
            category: "analysis".into(),
            adopted,
            revise,
            ..Default::default()
        },
    }
}

fn select(team: &Team, b: Candidate, c: Candidate) -> Option<String> {
    let plan = Plan {
        alternatives: vec!["c"],
        candidates: vec![b, c],
        idle: None,
    };
    let target = plan
        .resolve(team, &participant(team, "a"), &json!({}), "b", "统计")
        .unwrap();
    if let Some(choice) = target.choice {
        assert_eq!(target.to, "c");
        assert_eq!(choice.requested, "b");
        return Some(choice.reason);
    }
    assert_eq!(target.to, "b");
    None
}

fn metrics(peer: &mut Candidate, time_ms: u64, cost: u64) {
    peer.evidence.timed = 3;
    peer.evidence.median_result_ms = Some(time_ms);
    peer.evidence.efficiency = Some(PartnerEfficiency {
        samples: 3,
        median_ms: 500,
        median_requests: 1,
        median_tokens: Some(800),
        median_cost_microusd: Some(cost),
    });
}

#[test]
fn hierarchy_uses_comparable_votes_capacity_then_result_time_and_complete_prices() {
    let (_fixture, mut team, _lease) = setup_with_memory(false);
    let pick = |b, c| select(&team, b, c);
    assert_eq!(pick(peer(&team, "b", 0, 2), peer(&team, "c", 3, 0)), None);
    assert_eq!(pick(peer(&team, "b", 0, 3), peer(&team, "c", 2, 0)), None);
    assert_eq!(pick(peer(&team, "b", 7, 3), peer(&team, "c", 8, 2)), None);
    assert_eq!(
        pick(peer(&team, "b", 7, 3), peer(&team, "c", 9, 1)).as_deref(),
        Some("quality")
    );
    let mut b = peer(&team, "b", 3, 0);
    b.healthy = false;
    assert_eq!(pick(b, peer(&team, "c", 2, 1)).as_deref(), Some("health"));
    let mut c = peer(&team, "c", 3, 0);
    c.healthy = false;
    assert_eq!(pick(peer(&team, "b", 0, 3), c), None);
    let time_choice = |ms: u64, samples: usize, complete: bool| {
        let mut b = peer(&team, "b", 3, 0);
        let mut c = peer(&team, "c", 3, 0);
        metrics(&mut b, ms, 80);
        metrics(&mut c, 1000, 60);
        c.evidence.timed = samples;
        c.evidence.efficiency.as_mut().unwrap().samples = samples;
        if !complete {
            c.evidence.efficiency.as_mut().unwrap().median_cost_microusd = None;
        }
        pick(b, c)
    };
    assert_eq!(time_choice(1201, 3, true).as_deref(), Some("time"));
    assert_eq!(time_choice(1200, 3, true).as_deref(), Some("cost"));
    assert_eq!(time_choice(1200, 3, false), None);
    assert_eq!(time_choice(2000, 2, true), None);
    assert_eq!(time_choice(800, 3, true), None);
    team.agents.iter_mut().find(|a| a.id == "b").unwrap().status = "running".into();
    assert_eq!(
        select(&team, peer(&team, "b", 3, 0), peer(&team, "c", 3, 0)).as_deref(),
        Some("idle")
    );
    assert_eq!(
        select(&team, peer(&team, "b", 3, 0), peer(&team, "c", 2, 1)),
        None
    );
}

#[test]
fn alternatives_must_still_be_authorized_available_workers_at_dispatch() {
    let (_fixture, team, _lease) = setup_with_memory(false);
    let unchanged = |t: &Team| {
        assert_eq!(
            select(t, peer(&team, "b", 0, 3), peer(&team, "c", 3, 0)),
            None
        )
    };
    for status in ["failed", "cancelled", "waiting_input"] {
        let mut t = team.clone();
        t.agents.iter_mut().find(|p| p.id == "c").unwrap().status = status.into();
        unchanged(&t);
    }
    let mut t = team.clone();
    t.dispatch_agent_ids = Some(vec!["a".into(), "b".into()]);
    unchanged(&t);
    let mut t = team.clone();
    t.tunnel_turns
        .insert("c".into(), crate::tunnel::MAX_FOLLOWUPS_PER_AGENT);
    unchanged(&t);
    let mut t = team.clone();
    t.agents
        .iter_mut()
        .find(|p| p.id == "c")
        .unwrap()
        .profile_id = "different".into();
    unchanged(&t);
    let mut t = team.clone();
    t.agents
        .iter_mut()
        .find(|p| p.id == "b")
        .unwrap()
        .requires_vision = true;
    unchanged(&t);
    let mut t = team.clone();
    let a = t.agents.iter_mut().find(|p| p.id == "a").unwrap();
    a.status = "running".into();
    a.files = vec!["Analysis.md".into()];
    t.agents.iter_mut().find(|p| p.id == "c").unwrap().files = vec!["analysis.md".into()];
    unchanged(&t);
    for id in ["a", "final"] {
        assert_eq!(
            select(&team, peer(&team, "b", 0, 3), peer(&team, id, 3, 0)),
            None
        );
    }
}

fn prepare_history(rt: &Runtime, actor: &Actor) {
    let home = &rt.outer_home;
    let mut gateway = crate::kei::KeiConfig::default();
    let mut b = gateway.profile("gpt").unwrap();
    b.api_key_env = Some("ARIS_KEY_ROUTING_TEST".into());
    b.base_url = Some("https://kei-code.com/v1".into());
    b.model = "helper-b".into();
    let mut c = b.clone();
    c.id = "alternate".into();
    c.model = "helper-c".into();
    gateway.profiles = vec![b, c];
    crate::credentials::save_named_api_key(home, "ARIS_KEY_ROUTING_TEST", "fixture").unwrap();
    crate::kei::save_kei_config(home, &gateway).unwrap();
    rt.teams
        .mutate(&actor.team_id, |t| {
            t.agents
                .iter_mut()
                .find(|p| p.id == "c")
                .unwrap()
                .profile_id = "alternate".into();
            Ok(())
        })
        .unwrap();
    let chat = rt.sessions.get(&actor.session_id).unwrap();
    chat.write().append(SessionEvent::TurnStart {
        id: actor.turn_id.clone(),
        profile_id: Some("gpt".into()),
        model_id: Some("assigned-model".into()),
        family: Some("gpt".into()),
        at: Utc::now(),
    });
    rt.model_call("worker", Some("assigned-model"),Some(&actor.session_id),Some(&actor.turn_id))(AttemptReceipt {
        attempt: 2, route: AttemptRoute::Fallback, status: AttemptStatus::Success,
        elapsed_ms: 7, http_status:Some(200), metered:false, kei_gateway:true, kei_request_id:None, skipped_routes:vec![],
        usage:serde_json::from_value(json!({"protocol":"responses","model":"provider","reported_model":"provider","requested_model":"requester"})).unwrap()
    });
    let mut records = vec![];
    for (id, rating) in [("b", "revise"), ("c", "adopted")] {
        for n in 0..3 {
            let key = format!("history-{id}-{n}");
            records.push(json!({
                "team_id": "past","team_name":"past","agent_id":id,"agent_name":id,
                "session_id":key,"turn_id":key,"run_id":key,"revision":key,"token":key,
                "rated_at":Utc::now(),"model":format!("helper-{id}"),"rating":rating,"category":"analysis",
                "cowork":{"tunnel_id":key,"invite_id":"invite","message_id":"result",
                    "requester_id":"a","requester_model":"requester"}
            }));
        }
    }
    let home = rt.project_memory.home();
    let index = json!({"project":home.file_name().unwrap().to_str().unwrap(),"records":records,"cleared_at":null});
    std::fs::create_dir_all(home.join("learn")).unwrap();
    std::fs::write(home.join("learn/delivery-feedback.json"), index.to_string()).unwrap();
}

#[test]
fn switched_invite_is_idempotent_pins_the_thread_and_never_exposes_votes() {
    let (fixture, team, _lease) = setup_with_memory(true);
    let rt = &fixture.runtime;
    let a = participant(&team, "a");
    prepare_history(rt, &a);
    let mut args = json!({"action":"invite","to":"b","alternatives":["c","c","a","missing"],
        "topic":"统计","text":"复核样本数量","data":{"row":1}});
    let first = perform(rt, &a, &args).unwrap();
    assert_eq!(first["tunnel"]["messages"][0]["to"], "c");
    assert_eq!(perform(rt, &a, &args).unwrap(), first);
    let stored = rt.teams.read(&team.id).unwrap();
    assert_eq!(stored.tunnels.len(), 1);
    let messages = &stored.tunnels[0].messages;
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0].cowork_choice.as_ref().unwrap().reason,
        "quality"
    );
    let c = participant(&team, "c");
    let visible = read_channel(rt, &c, &first);
    assert_eq!(visible, read_channel(rt, &a, &first));
    assert_eq!(visible["messages"][0]["to"], "c");
    for value in [&first, &visible] {
        for field in [
            "cowork_choice",
            "adopted",
            "requester_model",
            "helper-c",
            "alternatives",
        ] {
            assert!(!value.to_string().contains(field));
        }
    }
    std::fs::write(
        rt.project_memory
            .home()
            .join("learn/delivery-feedback.json"),
        "{}",
    )
    .unwrap();
    args["data"]["row"] = json!(2);
    let second = perform(rt, &a, &args).unwrap();
    assert_eq!(second["tunnel"]["id"], first["tunnel"]["id"]);
    assert_eq!(second["tunnel"]["messages"][0]["to"], "c");
    assert_ne!(second["tunnel"]["messages"], first["tunnel"]["messages"]);
    args["text"] = json!("再复核分母");
    let third = perform(rt, &a, &args).unwrap();
    assert_ne!(third["tunnel"]["messages"], second["tunnel"]["messages"]);
    assert_eq!(
        read_channel(rt, &a, &first)["messages"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let direct = perform(
        rt,
        &a,
        &json!({"action":"invite","to":"b","topic":"统计","text":"交给原负责人"}),
    )
    .unwrap();
    assert_eq!(direct["tunnel"]["messages"][0]["to"], "b");
    assert_ne!(direct["tunnel"]["id"], first["tunnel"]["id"]);
    let fixed = perform(
        rt,
        &a,
        &json!({"action":"invite","tunnel_id":direct["tunnel"]["id"],
        "to":"c","alternatives":["c"],"text":"继续对齐口径"}),
    )
    .unwrap();
    assert_eq!(fixed["tunnel"]["messages"][0]["to"], "b");
    assert_eq!(perform(rt, &a, &args).unwrap(), third);
}

#[test]
fn invite_without_comparable_evidence_preserves_the_address_and_other_modes() {
    let (fixture, team, _lease) = setup_with_memory(true);
    let rt = &fixture.runtime;
    let a = participant(&team, "a");
    prepare_history(rt, &a);
    let mut args =
        json!({"action":"invite","to":"b","topic":"审查","text":"复核报告","alternatives":["c"]});
    let receipt = perform(rt, &a, &args).unwrap();
    assert_eq!(receipt["tunnel"]["messages"][0]["to"], "b");
    args["topic"] = json!("统计");
    args["action"] = json!("send");
    let notice = perform(rt, &a, &args).unwrap();
    assert_eq!(read_channel(rt, &a, &notice)["messages"][0]["to"], "b");
    args["action"] = json!("invite");
    let pinned = perform(rt, &a, &args).unwrap();
    assert_eq!(pinned["tunnel"]["id"], notice["tunnel"]["id"]);
    assert_eq!(pinned["tunnel"]["messages"][0]["to"], "b");
}
