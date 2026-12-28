use super::*;
use crate::{
    project_memory::{Actor, ChangeKind, Kind, ProjectMemory, UpdateStage},
    tests::RuntimeFixture,
};
use serde_json::json;

mod activity;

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
fn live_memory_updates_follow_edits_rollbacks_and_restores_without_rewriting_past_evidence() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let other = ProjectMemory::open(&rt.outer_home, &rt.workspace_root).unwrap();
    let old = store.save("货运内部约定", "旧稿专属口径", None).unwrap();
    let mut trace = MemoryTrace::from_context(&rt.project_context(""));
    trace.track_turn(store, "session", "turn");
    let mut chat = Session::new();
    let edited = other
        .save(
            "费用内部约定",
            "新稿专属口径",
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap();

    // A reply already in flight only received the old version. Checking for
    // changes after it returns must not acknowledge a refresh on its behalf.
    let late = trace.late_update(rt).unwrap();
    assert!(late.context.is_null());
    late.record(&mut chat, "turn");
    let Some(SessionEvent::MemoryUpdate {
        stage: UpdateStage::Late,
        changes,
        turn_id,
        ..
    }) = chat.events.last()
    else {
        panic!("expected late update")
    };
    assert_eq!(turn_id, "turn");
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].kind, ChangeKind::Updated);
    assert_eq!(changes[0].previous.updated_at, old.updated_at);
    assert_eq!(
        changes[0].current.as_ref().unwrap().updated_at,
        edited.updated_at
    );
    answer(&mut chat, &trace, "first", "查看原稿。");
    let original = refs(&chat).to_vec();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].updated_at, old.updated_at);
    assert_eq!(store.active_turns(&old.id)[0].references, original);

    let refresh = trace.refresh(rt).unwrap();
    assert_eq!(refresh.context["entries"], json!([edited]));
    refresh.record(&mut chat, "turn");
    let Some(SessionEvent::MemoryUpdate {
        stage: UpdateStage::Refreshed,
        changes,
        ..
    }) = chat.events.last()
    else {
        panic!("expected refresh")
    };
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].previous.id, old.id);
    assert!(trace.refresh(rt).is_none() && trace.late_update(rt).is_none());
    let active = store.active_turns(&old.id);
    assert_eq!(active[0].references.len(), 2);
    assert!(active[0].references[1].provided);
    assert_eq!(active[0].references[1].updated_at, edited.updated_at);

    let rollback = other
        .rollback(
            &old.id,
            1,
            &edited.updated_at.to_rfc3339(),
            Actor::user("cli"),
        )
        .unwrap();
    assert_eq!(rollback.content, old.content);
    assert_ne!(rollback.updated_at, old.updated_at);
    let updated = trace.refresh(rt).unwrap();
    assert_eq!(updated.context["entries"], json!([rollback]));
    assert_eq!(
        updated.context["changes"][0]["previous"],
        json!({
            "id":old.id,"updated_at":edited.updated_at
        })
    );
    other
        .delete(&old.id, &rollback.updated_at.to_rfc3339())
        .unwrap();
    let withdrawn = trace.refresh(rt).unwrap();
    assert_eq!(withdrawn.context["entries"], json!([]));
    assert_eq!(withdrawn.context["changes"][0]["kind"], "withdrawn");
    assert!(withdrawn.context["changes"][0].get("current").is_none());
    assert!(trace.refresh(rt).is_none());

    let deleted_at = other.history(Some(&old.id)).unwrap()[0].entry.updated_at;
    let restored = other
        .rollback(&old.id, 2, &deleted_at.to_rfc3339(), Actor::user("panel"))
        .unwrap();
    let resumed = trace.refresh(rt).unwrap();
    assert_eq!(resumed.context["changes"][0]["kind"], "restored");
    assert_eq!(resumed.context["entries"], json!([restored]));
    assert!(trace.refresh(rt).is_none());
    answer(&mut chat, &trace, "last", "查看恢复版本。");
    assert_eq!(
        refs(&chat).iter().map(|r| r.updated_at).collect::<Vec<_>>(),
        [
            old.updated_at,
            edited.updated_at,
            rollback.updated_at,
            restored.updated_at
        ]
    );
    assert!(
        matches!(&chat.events[2], SessionEvent::MemoryTrace { references, .. } if references == &original)
    );
    let saved = serde_json::to_string(&chat.events).unwrap();
    assert!(!saved.contains("专属口径") && !saved.contains("内部约定"));
    let replay = serde_json::to_string(&chat.derive_messages("system")).unwrap();
    assert!(!replay.contains(&old.id) && !replay.contains("专属口径"));
}

#[test]
fn live_memory_updates_follow_search_hits_outside_the_prompt_but_ignore_unseen_and_foreign_notes() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let target = store.save("Aurora", "older", None).unwrap();
    for n in 0..12 {
        store.save(&format!("表格 {n}"), "横向", None).unwrap();
    }
    let context = rt.project_context("");
    assert_eq!(context["entries"].as_array().unwrap().len(), 12);
    assert!(!context.to_string().contains(&target.id));
    let mut reader = MemoryTrace::from_context(&context);
    let mut bystander = MemoryTrace::from_context(&context);
    reader.record_search(&store.recall("Aurora", true).unwrap().to_string());
    assert!(reader.refresh(rt).is_none());
    let sibling = rt.workspace_root.join("elsewhere");
    std::fs::create_dir(&sibling).unwrap();
    let other = ProjectMemory::open(&rt.outer_home, &sibling).unwrap();
    other.save("Aurora", "foreign", None).unwrap();
    store.save("未接触的条目", "unseen", None).unwrap();
    assert!(reader.refresh(rt).is_none());

    let next = store
        .save(
            "Aurora",
            "newer",
            Some((&target.id, &target.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(bystander.refresh(rt).is_none());
    // A second search sees the edit before the next request. It must not
    // mask the stale prompt, or produce two copies of the new revision.
    reader.record_search(&store.recall("Aurora", true).unwrap().to_string());
    let update = reader.refresh(rt).unwrap();
    let sent = update.context["entries"].as_array().unwrap();
    assert_eq!(sent.len(), 13);
    assert!(sent.contains(&json!(next)));
    assert!(!sent.iter().any(|row| matches!(
        row["content"].as_str(),
        Some("older" | "foreign" | "unseen")
    )));
    assert_eq!(update.context["changes"].as_array().unwrap().len(), 1);
    assert!(reader.refresh(rt).is_none());
    let mut chat = Session::new();
    answer(&mut chat, &reader, "review", "参考【记忆：Aurora】。");
    let seen: Vec<_> = refs(&chat).iter().filter(|r| r.id == target.id).collect();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].searched && !seen[0].provided && !seen[0].cited);
    assert_eq!(seen[1].updated_at, next.updated_at);
    assert!(seen[1].searched && seen[1].provided && !seen[1].cited);
}

#[test]
fn live_memory_updates_exclude_both_sides_of_a_conflict_and_expired_data_until_dismissal() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    store.save("重试次数", "3", None).unwrap();
    store
        .save_as("重试次数:", "5", None, Actor::agent())
        .unwrap();
    let expired = store.save("临时优惠", "有效至 2010-01-01", None).unwrap();
    let stable = store.save("品牌主色", "天青色", None).unwrap();
    let mut trace = MemoryTrace::from_context(&rt.project_context(""));
    let review = store.organize("review", vec![]).unwrap().unwrap();
    let flagged = trace.refresh(rt).unwrap();
    assert_eq!(flagged.context["entries"], json!([stable]));
    let changes = flagged.context["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 3);
    assert!(changes.iter().all(|change| change["kind"] == "flagged"));
    assert!(trace.refresh(rt).is_none());
    let mut search = MemoryTrace::default();
    search.record_search(&store.recall("优惠", true).unwrap().to_string());
    assert!(search.refresh(rt).is_none());
    let ledger = store.home().join("organization.json");
    let bytes = std::fs::read(&ledger).unwrap();
    std::fs::remove_file(&ledger).unwrap();
    let mut interrupted = MemoryTrace::from_context(&json!({"entries":[{
        "id":expired.id,"title":expired.title,"updated_at":expired.updated_at,
        "needs_confirmation":["expired"]
    }]}));
    let missing = interrupted.refresh(rt).unwrap();
    assert_eq!(missing.context["changes"][0]["kind"], "unavailable");
    assert_eq!(missing.context["entries"], json!([]));
    std::fs::write(&ledger, bytes).unwrap();
    assert_eq!(
        interrupted.refresh(rt).unwrap().context["changes"][0]["kind"],
        "flagged"
    );
    let issue = review
        .issues
        .iter()
        .find(|i| i.kind == Kind::Expired)
        .unwrap();
    store.dismiss(&issue.id).unwrap();
    let cleared = search.refresh(rt).unwrap();
    assert_eq!(cleared.context["entries"], json!([expired]));
    assert_eq!(cleared.context["changes"][0]["kind"], "cleared");
    assert!(search.refresh(rt).is_none());
    let issue = review
        .issues
        .iter()
        .find(|i| i.kind == Kind::Conflict)
        .unwrap();
    store.dismiss(&issue.id).unwrap();
    let all = trace.refresh(rt).unwrap();
    assert_eq!(all.context["total"], 4);
    assert!(all.context["changes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["kind"] == "cleared"));
    assert!(trace.late_update(rt).is_none());
}

#[test]
fn live_memory_updates_follow_merge_targets_and_restore_unmerged_entries_once() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let human = store.save("品牌主色", "天青色", None).unwrap();
    let agent = store
        .save_as("品牌主色：", "天青色", None, Actor::agent())
        .unwrap();
    let mut trace = MemoryTrace::from_context(&rt.project_context(""));
    let review = store.organize("merge", vec![]).unwrap().unwrap();
    let merged = trace.refresh(rt).unwrap();
    assert_eq!(merged.context["entries"], json!([human]));
    let change = &merged.context["changes"][0];
    assert_eq!(change["kind"], "merged");
    assert_eq!(change["previous"]["id"], agent.id);
    assert_eq!(change["current"]["id"], human.id);
    assert!(trace.refresh(rt).is_none());
    store.dismiss(&review.issues[0].id).unwrap();
    let restored = trace.refresh(rt).unwrap();
    assert_eq!(restored.context["total"], 2);
    assert_eq!(restored.context["changes"][0]["kind"], "restored");
    assert_eq!(restored.context["changes"][0]["current"]["id"], agent.id);
    assert!(trace.refresh(rt).is_none());
}

#[test]
fn live_memory_updates_withhold_notes_while_disabled_or_the_review_index_is_invalid() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let first = store.save("账期", "按周", None).unwrap();
    let mut trace = MemoryTrace::from_context(&rt.project_context(""));
    rt.settings.write().memory_inject = false;
    let disabled = trace.refresh(rt).unwrap();
    assert_eq!(disabled.context["changes"][0]["kind"], "disabled");
    assert_eq!(disabled.context["entries"], json!([]));
    let next = store
        .save(
            "账期",
            "按月",
            Some((&first.id, &first.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(trace.refresh(rt).is_none());
    rt.settings.write().memory_inject = true;
    assert_eq!(trace.refresh(rt).unwrap().context["entries"], json!([next]));

    store.organize("review", vec![]).unwrap();
    let path = store.home().join("organization.json");
    let saved = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"{").unwrap();
    let unavailable = trace.refresh(rt).unwrap();
    assert_eq!(unavailable.context["changes"][0]["kind"], "unavailable");
    assert_eq!(unavailable.context["entries"], json!([]));
    assert!(trace.refresh(rt).is_none());
    std::fs::write(&path, saved).unwrap();
    let restored = trace.refresh(rt).unwrap();
    assert_eq!(restored.context["changes"][0]["kind"], "restored");
    assert_eq!(restored.context["entries"], json!([next]));
    assert!(trace.refresh(rt).is_none());
}

#[tokio::test]
async fn active_turns_follow_successful_searches_and_expire_with_their_own_request() {
    let first = crate::tests::RuntimeFixture::new(Default::default(), true);
    let second = crate::tests::RuntimeFixture::new(Default::default(), true);
    let store = &first.runtime.project_memory;
    let colour = row("colour", "品牌主色");
    let mut trace = MemoryTrace::from_context(&json!({"entries":[colour, row("other", "其他")]}));
    assert!(store.active_turns("colour").is_empty());
    trace.track_turn(store, "one", "first");
    trace.track_turn(store, "one", "first");
    let live = store.active_turns("colour");
    assert_eq!(live.len(), 1);
    let turn = &live[0];
    assert_eq!((&*turn.session_id, &*turn.turn_id), ("one", "first"));
    assert_eq!(turn.references.len(), 1);
    assert!(turn.references[0].provided && !turn.references[0].searched);
    assert!(second
        .runtime
        .project_memory
        .active_turns("colour")
        .is_empty());
    assert!(!format!("{turn:?}").contains("品牌主色"));
    assert!(!format!("{turn:?}").contains("private document"));

    let mut changed = colour.clone();
    changed["updated_at"] = json!("2026-11-05T00:01:02.012345679Z");
    trace.record_search(&json!({"entries":[colour, changed]}).to_string());
    let after = store.active_turns("colour");
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].at, turn.at);
    assert_eq!(after[0].references.len(), 2);
    assert!(after[0].references[0].searched && after[0].references[0].provided);
    assert!(after[0].references[1].searched && !after[0].references[1].provided);
    assert!(!turn.references[0].searched);

    let mut parallel = MemoryTrace::default();
    parallel.track_turn(store, "two", "second");
    parallel.record_search("invalid");
    assert_eq!(store.active_turns("colour").len(), 1);
    parallel.record_search(&json!({"entries":[changed]}).to_string());
    assert_eq!(store.active_turns("colour").len(), 2);
    drop(trace);
    assert!(store.active_turns("other").is_empty());
    assert_eq!(store.active_turns("colour")[0].turn_id, "second");
    let pending = tokio::spawn(async move {
        let _trace = parallel;
        std::future::pending::<()>().await;
    });
    pending.abort();
    assert!(pending.await.unwrap_err().is_cancelled());
    assert!(store.active_turns("colour").is_empty());
}

#[test]
fn indirect_reads_are_local_versioned_and_do_not_grant_direct_citations() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let note = rt
        .project_memory
        .save("内部统计", "旧稿私有内容", None)
        .unwrap();
    let mut trace = MemoryTrace::default();
    trace.track_turn(&rt.project_memory, "worker", "turn");
    let key = ReferenceKey {
        id: note.id.clone(),
        updated_at: note.updated_at,
    };
    let mut session = Session::new();
    let data = |result_id: &str| {
        json!({
            "source": ResultSource { result_id:result_id.into(), ..Default::default() },
            "memory":[[key, "cited"]]
        })
    };
    let args = json!({"action":"read", "result_id":"paper"});
    crate::project_results::record_read(&mut trace, &args, data("different"));
    crate::project_results::record_read(
        &mut trace,
        &json!({"action":"search","result_id":"paper"}),
        data("paper"),
    );
    assert!(!trace.watching());
    for id in ["paper", "paper", "appendix"] {
        crate::project_results::record_read(
            &mut trace,
            &json!({"action":"read", "result_id":id}),
            data(id),
        );
    }
    assert!(trace.refresh(rt).is_none());
    answer(&mut session, &trace, "via", "附录说明。【记忆：内部统计】");
    let indirect = refs(&session);
    assert_eq!(indirect.len(), 1);
    assert_eq!(indirect[0].via_results.len(), 2);
    assert!(!indirect[0].cited && !indirect[0].provided && !indirect[0].searched);
    let saved = serde_json::to_string(&indirect).unwrap();
    assert!(!saved.contains("内部统计") && !saved.contains("旧稿私有内容"));
    trace.record_search(&json!({"entries":[note]}).to_string());
    answer(&mut session, &trace, "search", "新核对。【记忆：内部统计】");
    assert_eq!(refs(&session).len(), 1);
    assert!(refs(&session)[0].cited && refs(&session)[0].searched);
    assert_eq!(refs(&session)[0].via_results.len(), 2);
    let mut other = MemoryTrace::default();
    other.record_result(
        ResultSource {
            result_id: "paper".into(),
            ..Default::default()
        },
        vec![(key, "searched".into())],
    );
    rt.project_memory
        .save(
            "内部统计",
            "已修改",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(other.late_update(rt).is_some());
    let refreshed = other.refresh(rt).unwrap();
    assert_eq!(refreshed.context["entries"][0]["content"], "已修改");
    assert!(other.late_update(rt).is_none());
    answer(&mut session, &other, "updated", "口径已核对");
    assert!(!refs(&session)[0].provided && refs(&session)[1].provided);
    assert!(refs(&session)[1].via_results.is_empty());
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
