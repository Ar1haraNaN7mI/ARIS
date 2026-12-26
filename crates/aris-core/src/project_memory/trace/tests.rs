use super::*;
use serde_json::json;

fn row(id: &str, title: &str) -> Value {
    json!({"id":id,"title":title,"content":"private document","source":"user",
        "updated_at":"2026-11-05T00:01:02.012345678Z"})
}

fn answer(session: &mut Session, trace: &MemoryTrace, id: &str, text: &str) {
    session.append(SessionEvent::AssistantMessage {
        id: id.into(),
        text: text.into(),
        reasoning: None,
        provider_items: None,
        replay_route: None,
        at: Utc::now(),
    });
    trace.append_to(session, "turn", id, text);
}

fn refs(session: &Session) -> &[MemoryReference] {
    let Some(SessionEvent::MemoryTrace { references, .. }) = session.events.last() else {
        panic!("expected an answer trace")
    };
    references
}

#[test]
fn only_published_explicit_unique_citations_count_and_search_is_incremental() {
    let mut session = Session::new();
    let colour = row("colour", "主色");
    let mut launch = row("launch", "发布日");
    launch["needs_confirmation"] = json!(["conflict"]);
    let mut trace = MemoryTrace::from_context(&json!({"entries":[colour]}));
    answer(&mut session, &trace, "draft", "主色按规范选择，稍后核对。");
    let first = refs(&session).to_vec();
    assert_eq!(first.len(), 1);
    assert!(first[0].provided && !first[0].searched && !first[0].cited);
    let search = json!({"entries":[colour,launch]}).to_string();
    trace.record_search(&search);
    trace.record_search(&search);
    trace.record_search("not a JSON result");
    answer(
        &mut session,
        &trace,
        "message",
        "选用天青色。【记忆：主色】\n> 【记忆：发布日】",
    );
    let both = refs(&session);
    assert_eq!(both.len(), 2);
    assert!(both[0].provided && both[0].searched && both[0].cited);
    assert!(!both[1].provided && both[1].searched && !both[1].cited && both[1].needs_confirmation);
    let receipt = serde_json::to_string(session.events.last().unwrap()).unwrap();
    assert!(!receipt.contains("private document") && !receipt.contains("主色"));
    assert!(receipt.contains("012345678Z"));
    assert!(
        matches!(&session.events[1],SessionEvent::MemoryTrace{references,..} if references == &first)
    );
    let mut updated = colour.clone();
    updated["updated_at"] = json!("2026-11-05T00:01:02.012345679Z");
    trace.record_search(&json!({"entries":[updated]}).to_string());
    answer(&mut session, &trace, "later", "使用新主色。【记忆：主色】");
    assert_eq!(refs(&session).len(), 3);
    assert!(refs(&session).iter().all(|r| !r.cited));
}

#[test]
fn citation_examples_and_unknown_titles_do_not_manufacture_attribution() {
    let prose = "🌅【记忆：颜色】\n```text\n【记忆：示例】\n```\n> 【记忆：引文】\n`【记忆：代码】` ``【记忆：代码二】`` \\【记忆：转义】\n日期【记忆：日期】";
    assert_eq!(citation_titles(prose), HashSet::from(["颜色", "日期"]));
    let mut chat = Session::new();
    let trace = MemoryTrace::from_context(&json!({"entries":[row("c","配色")]}));
    answer(&mut chat, &MemoryTrace::default(), "a", "【记忆：不存在】");
    answer(&mut chat, &trace, "b", "  ");
    assert_eq!(chat.events.len(), 2);
    trace.append_to(&mut chat, "turn", "a", "【记忆：配色】");
    assert_eq!(chat.events.len(), 2);
    answer(&mut chat, &trace, "c", "【记忆：配色方案】");
    assert!(!refs(&chat)[0].cited);
}

#[test]
fn search_results_expire_for_replay_and_receipts_survive_cursor_sync_and_compaction() {
    let mut chat = Session::new();
    chat.append(SessionEvent::TurnStart {
        id: "turn".into(),
        at: Utc::now(),
        profile_id: None,
        model_id: None,
        family: None,
    });
    let search = json!({"entries":[row("a","项目规范")]}).to_string();
    chat.append(SessionEvent::ToolCall {
        id: "call".into(),
        call_id: "tool".into(),
        name: crate::project_memory::SEARCH.into(),
        arguments: json!({"query":"规范"}),
        at: Utc::now(),
    });
    chat.append(SessionEvent::ToolResult {
        id: "result".into(),
        call_id: "tool".into(),
        name: crate::project_memory::SEARCH.into(),
        ok: true,
        content: search.clone(),
        at: Utc::now(),
    });
    assert_eq!(
        chat.derive_messages("system").last().unwrap().text(),
        search
    );
    let cursor = chat.event_delta(None).2;
    let mut trace = MemoryTrace::default();
    trace.record_search(&search);
    answer(&mut chat, &trace, "visible", "按现行规则处理。");
    let (offset, reset, _) = chat.event_delta(Some(&cursor));
    assert_eq!(offset, 3);
    assert!(!reset);
    assert_eq!(chat.events.len() - offset, 2);
    chat.append(SessionEvent::TurnEnd {
        id: "turn".into(),
        at: Utc::now(),
    });
    let messages = chat.derive_messages("system");
    assert_eq!(messages.len(), 4);
    assert!(!messages
        .iter()
        .any(|m| m.text().contains("private document")));
    for i in 0..6 {
        chat.append(SessionEvent::SystemNote {
            id: i.to_string(),
            at: Utc::now(),
            text: "notice".into(),
        });
    }
    chat.compact(8);
    assert!(matches!(&chat.events[1], SessionEvent::AssistantMessage {id,..} if id=="visible"));
    assert!(
        matches!(&chat.events[2], SessionEvent::MemoryTrace {assistant_id,..} if assistant_id=="visible")
    );
    assert!(chat.event_delta(Some(&cursor)).1);
}
