use super::*;
use chrono::Utc;
use serde_json::json;

fn workspace() -> Team {
    serde_json::from_value(json!({
        "id":"team", "name":"研发", "goal":"项目发布", "status":"running",
        "agents":[
            {"id":"a","name":"审稿","role":"编辑","profile_id":"p","session_id":"s",
                "prompt":"核对数字","files":["article.md"],"depends_on":["b"]},
            {"id":"b","name":"队友","role":"摄影","profile_id":"p","output":"相片"}
        ],
        "messages":[
            {"id":"first","text":"旧版需求","agent_id":"a","at":"1"},
            {"id":"current","text":"运费调整","source":"admin","agent_id":"a","at":"2"},
            {"id":"other","text":"他人指令","agent_id":"b","at":"3"},
            {"id":"waiting","text":"尚未派发","queued":true,"at":"4"}
        ],
        "files":[],"handoffs":[],"checkpoints":[],"events":[],"created_at":"now"
    }))
    .unwrap()
}

#[test]
fn ordinary_worker_uses_the_latest_dispatched_instruction_and_own_role() {
    let mut team = workspace();
    let worker = &team.agents[0];
    let query = worker_memory_query(&team, worker, "");
    assert_eq!(query.primary, "运费调整");
    assert_eq!(query.background, "核对数字\n项目发布\n编辑");
    let preview = worker_memory_query(&team, worker, "新委托");
    assert_eq!(preview.primary, "新委托");
    assert_eq!(preview.background, query.background);
    team.messages.last_mut().unwrap().queued = false;
    assert_eq!(worker_memory_query(&team, worker, "").primary, "尚未派发");
    team.messages.clear();
    team.agents[0].prompt = team.goal.clone();
    let initial = worker_memory_query(&team, &team.agents[0], "");
    assert_eq!(initial.primary, team.goal);
    assert_eq!(initial.background, "编辑");
}

#[test]
fn proposal_consultation_does_not_replace_the_ordinary_assignment() {
    let mut team = workspace();
    team.messages.push(
        serde_json::from_value(json!({
            "id":"discuss","text":"审阅备选稿","source":"user","agent_id":"a","at":"5"
        }))
        .unwrap(),
    );
    team.events.push(
        serde_json::from_value(json!({
            "agent_id":"a","kind":"proposal_followup","message":"discuss","at":"5"
        }))
        .unwrap(),
    );
    let worker = &team.agents[0];
    let query = consultation_memory_query(&team, worker);
    assert_eq!(query.primary, "审阅备选稿");
    assert!(query.background.is_empty());
    assert!(consultation_memory_query(&team, &team.agents[1])
        .primary
        .is_empty());
    assert_eq!(worker_memory_query(&team, worker, "").primary, "运费调整");
}

#[test]
fn side_turn_resolves_admitted_invitations_including_structured_work() {
    let mut team = workspace();
    let request = |id, to, kind, text| {
        json!({
            "id":id,"seq":1,"from":if to=="a" {"b"} else {"a"},"to":to,"text":text,
            "kind":kind,"expects_reply":true,"at":"now","session_id":"s","task_id":"t",
            "turn_id":"turn","run_id":"r"
        })
    };
    let mut invite = request("i", "a", "cowork_invite", "请核算");
    invite["data"] = json!({"work":["实验经费"],"receipt":"无关回执"});
    team.tunnels.push(
        serde_json::from_value(json!({
            "id":"thread","participants":["a","b"],"topic":"旧话题","status":"open",
            "created_at":"now","updated_at":"now","messages":[
                invite, request("q","a","question","人数多少"),
                request("old","a","question","旧问题"),
                request("out","b","question","本人发出的消息"),
                request("ack","a","accept","已采纳")
            ]
        }))
        .unwrap(),
    );
    let query = cowork_memory_query(
        &team,
        &team.agents[0],
        &["i", "q", "out", "ack"].map(String::from),
    );
    assert_eq!(query.primary, "请核算\n实验经费\n人数多少");
    assert_eq!(query.background, "编辑");
}

#[test]
fn bare_followup_only_inherits_a_real_user_subject_in_this_chat() {
    let mut session = Session::new();
    session.goal = Some("会话目标".into());
    assert!(chat_memory_query(&session, "继续").background.is_empty());
    for text in ["过期任务", "核对航运报价", "可以", "请继续。"] {
        session.append(SessionEvent::UserMessage {
            id: text.into(),
            text: text.into(),
            at: Utc::now(),
        });
    }
    session.append(SessionEvent::UserMessage {
        id: format!(
            "{}{}",
            crate::session::TASK_INPUT_PREFIX,
            uuid::Uuid::new_v4()
        ),
        text: "周期任务的旧目标".into(),
        at: Utc::now(),
    });
    session.append(SessionEvent::SystemNote {
        id: "note".into(),
        text: "其他线索".into(),
        at: Utc::now(),
    });
    let query = chat_memory_query(&session, "请继续。");
    assert_eq!(query.primary, "请继续。");
    assert_eq!(query.background, "核对航运报价");
    for message in ["继续调研广告投放", "continue with invoices", ""] {
        let query = chat_memory_query(&session, message);
        assert_eq!(query.primary, message);
        assert!(query.background.is_empty());
    }
    session.pending_mcp = Some(
        serde_json::from_value(json!({
            "task_id":"t","question":"缺少编号","pending":[],"completed":[],"created_at":Utc::now()
        }))
        .unwrap(),
    );
    assert!(chat_memory_query(&session, "继续").background.is_empty());
}
