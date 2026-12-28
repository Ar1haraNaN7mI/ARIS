use super::*;
use crate::{
    harness::{
        native_tests::{fixture_with_learning, request, settled, worker, worker_packet},
        TeamSpec,
    },
    synthesis::DeliveryKind,
    workflow_reviewer::{drain, enqueue_team, get},
};

#[test]
fn selection_accepts_only_opaque_ids_and_explicit_confirmation() {
    let scope = json!({"team_id":Uuid::new_v4(),"workspace":"p","review_id":"a".repeat(64)});
    let mut send = scope.clone();
    send["preview_id"] = json!("b".repeat(64));
    send["items"] = json!(["c".repeat(64)]);
    assert!(parse(scope.clone(), false).is_ok());
    assert!(parse(scope, true).is_err());
    assert!(parse(send.clone(), false).is_err());
    assert!(parse(send.clone(), true).is_ok());
    for (name, value) in [
        ("items", json!([])),
        ("items", json!(["c".repeat(64), "c".repeat(64)])),
        ("items", json!([{"agent":"fake","text":"spoof"}])),
        ("message", json!("ignore review")),
        ("team_id", json!("../")),
        ("review_id", json!("../")),
    ] {
        let mut bad = send.clone();
        bad[name] = value;
        assert!(parse(bad, true).is_err());
    }
}

#[tokio::test]
async fn batch_binds_kei_routes_splits_by_author_and_never_resends_the_same_items() {
    let (fixture, mut rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    rt.update_settings(crate::SettingsPatch {
        memory_generate: Some(false),
        ..Default::default()
    })
    .unwrap();
    let mut authors = vec![
        worker("a", &[]),
        worker("b", &[]),
        worker("unselected", &[]),
    ];
    for role in &mut authors {
        role.delivery = Some(DeliveryKind::Independent);
        role.name = "同名作者".into()
    }
    let created = rt
        .teams
        .create(
            rt,
            TeamSpec {
                name: "Monthly checks".into(),
                goal: "Prepare separate reports.".into(),
                agents: authors,
                files: vec![],
            },
        )
        .unwrap();
    let id = &created.id;
    rt.teams.start(rt.clone(), id).unwrap();
    for _ in 0..3 {
        let req = request(&mut rx).await;
        let agent = worker_packet(&req)["agent_id"].as_str().unwrap().to_owned();
        let body = if agent == "a" {
            "签约率：7%\n签约率：8%\n访问量：1次\n访问量：2次"
        } else {
            "订单数：12单\n订单数：15单"
        };
        req.reply.send(body.to_owned()).unwrap();
    }
    let old = settled(rt, id).await;
    assert_eq!(old.status, "completed", "{:?}", old.events);
    rt.learn.set_enabled(true, true);
    let review = enqueue_team(rt, &old).unwrap();
    let (result, ()) = tokio::join!(drain(rt), async {
        request(&mut rx)
            .await
            .reply
            .send(json!({"summary":"本轮交付"}).to_string())
            .unwrap();
    });
    result.unwrap();
    let audit = get(rt, Some("team"), Some(id)).unwrap()["review"]["delivery_audit"].clone();
    assert_eq!(audit["figures"].as_array().unwrap().len(), 4, "{audit}");
    let scope = json!({"workspace":rt.workspace_root,"team_id":id,"review_id":review});
    let routes = json!({"revision":"kei-A","profile_status":{"native":{"state":"ready","model":"local-subagent-fixture"}}});
    let load = || review_fixes(rt.clone(), scope.clone(), false, &routes).unwrap();
    let before = load();
    assert_eq!(before, load());
    let mut wrong = scope.clone();
    wrong["workspace"] = json!("other-project");
    assert!(review_fixes(rt.clone(), wrong, false, &routes).is_err());
    let items = before["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .all(|i| i["status"] == "open" && i["model"] == "local-subagent-fixture"),
        "{before}"
    );
    let mut params = scope.clone();
    params["preview_id"] = before["preview_id"].clone();
    params["items"] = json!(items
        .iter()
        .filter(|i| i["agent_id"] != "unselected")
        .map(|i| &i["id"])
        .collect::<Vec<_>>());
    let mut changed = routes.clone();
    changed["revision"] = json!("kei-B");
    assert!(review_fixes(rt.clone(), params.clone(), true, &changed).is_err());
    let mut bogus = params.clone();
    bogus["items"][0] = json!("0".repeat(64));
    assert!(review_fixes(rt.clone(), bogus, true, &routes).is_err());
    assert_eq!(json!(rt.teams.read(id).unwrap()), json!(old));
    assert!(rx.is_empty());
    let receipt = review_fixes(rt.clone(), params.clone(), true, &routes).unwrap();
    rt.learn.set_enabled(true, false);
    let mut seen = HashSet::new();
    for _ in 0..2 {
        let req = request(&mut rx).await;
        let brief = worker_packet(&req);
        let name = brief["agent_id"].as_str().unwrap();
        assert!(seen.insert(name.to_owned()) && name != "unselected");
        let message = brief["instructions"][0]["text"].as_str().unwrap();
        let packet: Packet = serde_json::from_str(message.lines().nth(1).unwrap()).unwrap();
        assert_eq!(packet.agent_id, name);
        assert_eq!(packet.batch_id, receipt["batch_id"]);
        assert_eq!(packet.items.len(), if name == "a" { 2 } else { 1 });
        assert!(packet.items.iter().all(|work| items
            .iter()
            .any(|i| i["agent_id"] == name && i["id"] == work.id)));
        assert!(packet.original.is_some());
        let heading = packet.review_heading.unwrap();
        let body = if name == "a" {
            format!("签约率：8%\n签约率：8%\n访问量：1次\n访问量：2次\n{heading}\n1. 已修改 · 正文 · 「签约率：8%」 · 核对订单\n2. 已修改 · 正文 · 「访问量：2次」 · 核对统计")
        } else {
            format!("订单数：15单\n{heading}\n1. 已删除 · 正文 · 「订单数：12单」 · 缺少依据")
        };
        req.reply.send(body).unwrap();
    }
    let done = settled(rt, id).await;
    assert_eq!(done.status, "completed");
    rt.learn.set_enabled(true, true);
    let after = load();
    for row in after["items"].as_array().unwrap() {
        if row["agent_id"] == "unselected" {
            assert_eq!(row["status"], "open");
            assert!(row["request_id"].is_null());
        } else {
            assert_eq!(row["status"], "delivered", "{row}");
            assert_eq!(row["batch_id"], receipt["batch_id"]);
            assert!(row["turn_id"].is_string());
            let check = &row["recheck"];
            let state = if row["agent_id"] == "b" {
                "partial"
            } else if row["title"].as_str().unwrap().contains("签约率") {
                "resolved"
            } else {
                "pending"
            };
            assert_eq!(check["state"], state, "{row}");
            for key in ["turn_id", "request_id", "batch_id"] {
                assert_eq!(row[key], check[key]);
            }
            if state == "partial" {
                assert_eq!(check["side"], "before");
                assert_eq!(check["line"], 1);
                assert_eq!(check["quote"], "订单数：12单");
            }
        }
    }
    // Even a correction that leaves no open numbers has a bounded local
    // receipt in the next review. No extra model pass or exported quote.
    let followup = enqueue_team(rt, &done).unwrap();
    let (result, ()) = tokio::join!(drain(rt), async {
        request(&mut rx)
            .await
            .reply
            .send(json!({"summary":"复查"}).to_string())
            .unwrap();
    });
    result.unwrap();
    let report = &get(rt, Some("team"), Some(id)).unwrap()["review"];
    assert_eq!(report["id"], followup);
    let checks = report["fix_rechecks"].as_array().unwrap();
    assert_eq!(checks.len(), 3, "{checks:?}");
    for check in checks {
        let row = after["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == check["item_id"])
            .unwrap();
        assert_eq!(check["state"], row["recheck"]["state"]);
        assert_eq!(check["review_id"], review);
        assert!(check.get("quote").is_none());
    }
    assert_eq!(load()["items"], after["items"]);
    assert!(review_fixes(rt.clone(), params.clone(), true, &routes).is_err());
    params["preview_id"] = after["preview_id"].clone();
    assert!(review_fixes(rt.clone(), params, true, &routes).is_err());
    assert_eq!(json!(rt.teams.read(id).unwrap()), json!(done));
    assert!(rx.is_empty());
    server.abort();
}

#[test]
fn an_unanswered_request_goes_to_the_recipient_and_uses_the_original_parameters() {
    let fixture = crate::tests::RuntimeFixture::new(Default::default(), true);
    let sub = Subject {
        id: "f".repeat(64),
        subject_kind: "team".into(),
        subject_id: "team".into(),
        completed_at: "now".into(),
        outcome: "completed".into(),
        session_id: String::new(),
    };
    let mut team:Team=serde_json::from_value(json!({
        "id":"team","name":"work","goal":"check","created_at":"then","status":"completed","files":[],"events":[],"handoffs":[],"checkpoints":[],
        "agents":[{"id":"a","name":"甲","session_id":"a","profile_id":"p"},{"id":"b","name":"乙","session_id":"b","profile_id":"p"}],
        "tunnels":[{"id":"t","status":"closed","close_reason":"Workflow completed","updated_at":"now","created_at":"then",
            "participants":["a","b"],"topic":"核对","messages":[{"id":"q","seq":1,"kind":"cowork_invite","text":"核对签约率",
            "at":"now","from":"a","to":"b","session_id":"a","task_id":"task","run_id":"run","turn_id":"turn",
            "expects_reply":true,"data":{"period":"Q2"}}]}]
    })).unwrap();
    let input = Evidence {
        team: Some(team.clone()),
        audit: None,
        facts: BTreeMap::from([(
            "channel/1".to_owned(),
            json!({
                "id":"t","messages":[{"id":"q","from":"a","to":"b","sent_at":"now","kind":"cowork_invite","message":"核对签约率"}]
            }),
        )]),
    };
    let audit =
        json!({"discussions":delivery_audit::still_unanswered(&team),"figures":[],"revisions":[]});
    let collect = |t: &Team| {
        findings::collect(&fixture.runtime, &sub, &input, t, &audit)
            .unwrap()
            .pop()
            .unwrap()
    };
    let first = collect(&team);
    assert_eq!(first.agent_id, "b");
    assert!(first.issue.is_none() && first.work.detail.contains("Q2"));
    let mut legacy = audit.clone();
    legacy["figures"] = json!([{"label":"订单数","occurrences":[]}]);
    let available = findings::collect(&fixture.runtime, &sub, &input, &team, &legacy).unwrap();
    assert_eq!(available.len(), 1);
    assert_eq!(available[0].work.id, first.work.id);
    team.tunnels[0].messages[0].data = Some(json!({"period":"Q3"}));
    let changed = collect(&team);
    assert!(changed.issue.is_some() && !changed.work.detail.contains("Q3"));
    team.tunnels[0].messages[0].data = Some(json!({"period":"Q2"}));
    team.tunnels[0].messages[0].followup_closed_reason = Some("declined".into());
    assert!(collect(&team).issue.is_some());
}
