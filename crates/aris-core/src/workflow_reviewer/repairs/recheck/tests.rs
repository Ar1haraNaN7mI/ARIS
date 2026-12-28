use super::*;

fn draft(turn: &str, text: &str) -> DeliverySource {
    DeliverySource {
        agent_id: "editor".into(),
        session_id: "original".into(),
        turn_id: turn.into(),
        task_id: Some(format!("task-{turn}")),
        run_id: Some(format!("run-{turn}")),
        event_id: format!("reply-{turn}"),
        text: text.into(),
        artifacts: vec![],
        references: vec![],
    }
}

fn request(items: &[(&str, &str)]) -> Packet {
    Packet {
        review_id: "r".into(),
        batch_id: "b".into(),
        agent_id: "editor".into(),
        session_id: "original".into(),
        profile_id: "native".into(),
        model: "model".into(),
        original: None,
        review_heading: Some(heading("b", "editor")),
        items: items
            .iter()
            .enumerate()
            .map(|(i, (kind, state))| Work {
                id: i.to_string(),
                kind: kind.to_string(),
                title: "title".into(),
                detail: "detail".into(),
                evidence: json!({"original_state":state,"original_target":"正文"}),
            })
            .collect(),
    }
}

#[test]
fn rechecks_positions_independently_and_keeps_the_open_question_visible() {
    let packet = request(&[
        ("revision", "missing"),
        ("revision", "multiple"),
        ("revision", "pending"),
        ("discussion", "awaiting_reply"),
        ("revision", "unknown"),
        ("revision", "unchanged"),
    ]);
    let before = draft("before", "保留原文\n旧版的说明");
    let after = draft(
        "after",
        &format!(
            "保留原文\n新版的说明\n仍需取样\n新的答复\n{}\n\
        1. 已修改 · 正文 · 「新版的说明」 · 修正\n\
        2. 已删除 · 正文 · 「旧版的说明」 · 合并\n\
        3. 已修改 · 正文 · 「仍需取样」 · 补充资料\n\
        4. 已修改 · 正文 · 「新的答复」 · 补充\n\
        5. 已符合 · 正文 · 「保留原文」 · 已有数据\n\
        6. 已修改 · 正文 · 「保留原文」 · 已修改",
            heading("b", "editor")
        ),
    );
    let results = assess(&packet, "request", &before, &after).unwrap();
    assert!(results.changed);
    assert_eq!(
        results
            .rows
            .iter()
            .map(|r| r["state"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["resolved", "resolved", "partial", "partial", "resolved", "pending"]
    );
    assert_eq!(results.rows[0]["side"], "after");
    assert_eq!(results.rows[0]["quote"], "新版的说明");
    assert_eq!(results.rows[1]["side"], "before");
    assert_eq!(results.rows[1]["line"], 2);
    assert_eq!(results.rows[4]["line"], 1);
    assert!(results.rows[5]["quote"].is_null());
}

#[test]
fn previous_checklist_never_supplies_current_evidence_or_changes_the_report() {
    let packet = request(&[("revision", "missing")]);
    let before = draft(
        "first",
        "原文\n## 修订说明 · 111111111111\n1. 已修改 · 正文 · 「缺失原句」 · 请核对运费",
    );
    let after = draft(
        "second",
        &format!(
            "{}\n{}\n1. 已修改 · 正文 · 「请核对运费」 · 已补充",
            before.text,
            heading("b", "editor")
        ),
    );
    let checks = assess(&packet, "request", &before, &after).unwrap();
    assert!(!checks.changed);
    assert_eq!(checks.rows[0]["state"], "pending");
    assert!(checks.rows[0]["quote"].is_null());
}

#[test]
fn an_unrelated_chat_quote_or_one_quote_repeated_for_several_items_cannot_close_them() {
    let mut packet = request(&[
        ("revision", "missing"),
        ("revision", "missing"),
        ("revision", "multiple"),
    ]);
    packet.items[0].evidence["original_target"] = json!("monthly.md");
    let before = draft("first", "交付");
    let after = draft(
        "second",
        &format!(
            "我已核对\n统一的说明\n{}\n\
        1. 已修改 · 正文 · 「我已核对」 · 核对\n\
        2. 已修改 · 正文 · 「统一的说明」 · 依据\n\
        3. 已修改 · 正文 · 「统一的说明」 · 依据",
            heading("b", "editor")
        ),
    );
    let checks = assess(&packet, "request", &before, &after).unwrap();
    assert!(checks.rows.iter().all(|r| r["state"] == "partial"));
    assert!(checks.rows[0]["reason"]
        .as_str()
        .unwrap()
        .contains("原文件"));
    assert!(checks.rows[1]["reason"].as_str().unwrap().contains("共用"));
}

#[test]
fn ambiguous_notes_and_a_receipt_from_another_session_cannot_pass() {
    let mut packet = request(&[("revision", "unknown")]);
    let before = draft("first", "交付");
    let note = "1. 已符合 · 正文 · 「交付」 · 依据";
    let mut after = draft(
        "second",
        &format!("交付\n{}\n{note}\n{note}", heading("b", "editor")),
    );
    let checks = assess(&packet, "request", &before, &after).unwrap();
    assert_eq!(checks.rows[0]["state"], "pending");
    assert!(!checks.changed);
    assert!(assess(&packet, "request", &before, &before).is_none());
    after.session_id = "different".into();
    assert!(assess(&packet, "request", &before, &after).is_none());
    after.session_id = "original".into();
    packet.batch_id = "later".into();
    assert!(assess(&packet, "request", &before, &after).is_none());
    packet.review_heading = None;
    assert!(assess(&packet, "request", &before, &after).is_none());
}

#[test]
fn file_proof_requires_the_paths_and_digests_from_the_assignment() {
    let owner: TeamAgent =
        serde_json::from_value(json!({"id":"editor","name":"作者","session_id":"original",
        "profile_id":"native","delivery":"independent","files":["monthly.md"]}))
        .unwrap();
    let mut source = draft("next", "见文件");
    assert!(!synthesis::verified_files(&owner, &source));
    source.artifacts.push(serde_json::from_value(json!({"path":"monthly.md","event_id":"saved",
        "run_id":"run-next","task_id":"task-next","text":"data","size_bytes":4,"sha256":hash("data")})).unwrap());
    assert!(synthesis::verified_files(&owner, &source));
    source.artifacts[0].text = "edit".into();
    assert!(!synthesis::verified_files(&owner, &source));
    source.artifacts[0].text = "data".into();
    source.artifacts[0].path = "other.md".into();
    assert!(!synthesis::verified_files(&owner, &source));
}
