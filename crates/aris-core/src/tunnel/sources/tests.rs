use super::*;
use chrono::Utc;

#[test]
fn old_directory_and_content_are_omitted_even_when_call_ids_are_reused() {
    let mut session = crate::Session::new();
    let at = Utc::now();
    let turn = |id: &str| SessionEvent::TurnStart {
        id: id.into(),
        at,
        model_id: None,
        family: None,
        profile_id: None,
    };
    let call = |s: &mut crate::Session, action: &str, text: &str| {
        s.append(SessionEvent::ToolCall {
            id: format!("call-{action}"),
            call_id: "same".into(),
            name: "agent_tunnel".into(),
            arguments: json!({"action":action}),
            at,
        });
        s.append(SessionEvent::ToolResult {
            id: format!("reply-{action}"),
            call_id: "same".into(),
            name: "agent_tunnel".into(),
            ok: true,
            content: text.into(),
            at,
        });
    };
    session.append(turn("one"));
    call(&mut session, "sources", "OLD_DIRECTORY");
    call(&mut session, "read_source", "OLD_CONTENT");
    call(&mut session, "read_thread", "OLD_THREAD");
    call(&mut session, "read", "ORDINARY_TUNNEL");
    let active =
        serde_json::to_string(&session.messages_for_request("test", None, None, false, true))
            .unwrap();
    assert!(active.contains("OLD_DIRECTORY") && active.contains("OLD_CONTENT"));
    assert!(active.contains("OLD_THREAD"));
    let copied = serde_json::to_string(&session.fork_clone().events).unwrap();
    assert!(!copied.contains("OLD_THREAD") && !copied.contains("OLD_CONTENT"));
    assert!(copied.contains("ORDINARY_TUNNEL"));
    assert!(serde_json::to_string(&session.events)
        .unwrap()
        .contains("OLD_THREAD"));
    session.append(SessionEvent::TurnEnd {
        id: "end".into(),
        at,
    });
    session.append(turn("two"));
    call(&mut session, "read_source", "FRESH_CONTENT");
    call(&mut session, "read_thread", "FRESH_THREAD");
    let next = serde_json::to_string(&session.derive_messages("test")).unwrap();
    assert!(next.contains("FRESH_CONTENT"));
    assert!(next.contains("FRESH_THREAD"));
    for view in [next, session.transcript_lines().join("\n")] {
        assert!(!view.contains("OLD_DIRECTORY") && !view.contains("OLD_CONTENT"));
        assert!(!view.contains("OLD_THREAD"));
        assert!(view.contains("ORDINARY_TUNNEL"));
    }
}
