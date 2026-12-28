use super::*;
use std::collections::HashSet;
use crate::{tests::RuntimeFixture, PermissionMode, SessionSettings};
use aris_llm::ChatMessage;
use aris_tools::ToolRegistry;

fn ctx(runtime: &Runtime) -> ToolContext {
    let agent_id = runtime.sessions.create().read().id.clone();
    ToolContext {
        agent_id,
        cwd: runtime.workspace_root.clone(),
        workspace_outer: runtime.workspace_outer.clone(),
        outer_home: runtime.outer_home.clone(),
        cancel: tokio::sync::watch::channel(false).1,
    }
}

fn automatic(store: &ProjectMemory, title: &str, content: &str) -> Entry {
    store.put(title, content, None, "agent").unwrap()
}

#[test]
fn delivery_comparison_follows_reviewed_merges_and_respects_both_sides_of_a_conflict() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let store = &fixture.runtime.project_memory;
    let key = |e: &Entry| ReferenceKey {
        id: e.id.clone(),
        updated_at: e.updated_at,
    };
    let official = store.save("品牌主色", "天青色", None).unwrap();
    let alias = automatic(store, "品牌主色：", "天青色");
    let count = store.save("重试次数", "3", None).unwrap();
    let conflict = automatic(store, "重试次数:", "5");
    let past = automatic(store, "临时优惠", "有效至 2010-01-01");
    let old = store.list().unwrap();
    let keys = old.iter().map(key).collect::<Vec<_>>();
    assert!(store
        .delivery_versions(&keys)
        .unwrap()
        .values()
        .all(|v| v.change.is_none()));
    store.organize("review", vec![]).unwrap();
    let compared = store.delivery_versions(&keys).unwrap();
    assert_eq!(compared[&key(&alias)].change, Some("memory_merged"));
    assert_eq!(compared[&key(&alias)].target, Some(key(&official)));
    assert_eq!(compared[&key(&official)].change, None);
    assert_eq!(compared[&key(&count)].change, Some("memory_conflict"));
    assert_eq!(compared[&key(&conflict)].change, Some("memory_conflict"));
    assert_eq!(compared[&key(&past)].change, Some("memory_expired"));
    for note in [&alias, &count, &conflict, &past] {
        assert!(store.recall_for_delivery("", false, &[key(note)]).is_err());
    }
    let context = store
        .recall_for_delivery("", false, &[key(&official)])
        .unwrap();
    assert_eq!(context["recheck_versions"], json!([key(&official)]));
    assert_eq!(store.list().unwrap(), old);
    store
        .save(
            &official.title,
            "深蓝色",
            Some((&official.id, &official.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(store
        .recall_for_delivery("", false, &[key(&official)])
        .is_err());
}

#[test]
fn merging_is_a_reversible_view_and_user_confirmation_freezes_an_automatic_note() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let store = &fixture.runtime.project_memory;
    let human = store.save("品牌主色", "天青色", None).unwrap();
    let agent = automatic(store, "品牌主色：", "天青色");
    let path = store.home().join("notes.json");
    let untouched = fs::read(&path).unwrap();
    let review = store.organize("run1", vec![]).unwrap().unwrap();
    assert_eq!(review.issues.len(), 1);
    let issue = &review.issues[0];
    assert_eq!(issue.kind, Kind::Merged);
    assert_eq!(issue.entry_id, agent.id);
    assert_eq!(issue.related_id.as_deref(), Some(human.id.as_str()));
    assert_eq!(store.recall("", false).unwrap()["entries"], json!([human]));
    assert_eq!(
        store.recall("主色", true).unwrap()["entries"],
        json!([human])
    );
    let other =
        ProjectMemory::open(&fixture.runtime.outer_home, &fixture.runtime.workspace_root).unwrap();
    assert_eq!(
        other.organize("run1", vec![]).unwrap().unwrap().reviewed_at,
        review.reviewed_at
    );
    other.dismiss(&issue.id).unwrap();
    assert!(store
        .organize("run2", vec![issue.clone()])
        .unwrap()
        .unwrap()
        .issues
        .is_empty());
    assert_eq!(store.recall("", false).unwrap()["total"], 2);
    assert_eq!(fs::read(&path).unwrap(), untouched);
    // A user confirmation reuses the ID but becomes a new protected revision.
    let frozen = store.save(&agent.title, &agent.content, None).unwrap();
    assert_eq!(frozen.id, agent.id);
    assert_eq!(frozen.source, "user");
    assert!(frozen.updated_at > agent.updated_at);
    assert!(store
        .put(
            &agent.title,
            "红色",
            Some((&agent.id, &frozen.updated_at.to_rfc3339())),
            "agent"
        )
        .is_err());
    let review = store
        .organize("run3", vec![issue.clone()])
        .unwrap()
        .unwrap();
    assert_eq!(review.issues.len(), 1);
    assert_eq!(review.issues[0].kind, Kind::Duplicate);
    assert_ne!(review.issues[0].id, issue.id);
    assert!(other.dismiss(&issue.id).is_err());
    assert_eq!(
        store.recall("", false).unwrap()["entries"],
        json!([frozen, human])
    );
}

#[test]
fn disputed_and_stale_facts_remain_searchable_with_warnings_and_never_rewrite_users() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let store = &fixture.runtime.project_memory;
    let note = store.save("重试次数", "3", None).unwrap();
    let contested = automatic(store, "重试次数:", "5");
    let past = automatic(store, "临时优惠", "有效至 2010-01-01");
    let keep = store.save("报名", "截止日期 2011-12-11", None).unwrap();
    let before = store.list().unwrap();
    let review = store.organize("task", vec![]).unwrap().unwrap();
    assert_eq!(review.issues.len(), 3);
    let context = fixture.runtime.project_context("");
    assert_eq!(context["total"], 2);
    assert_eq!(context["entries"][0]["id"], keep.id);
    assert_eq!(
        context["entries"][0]["needs_confirmation"],
        json!(["expired"])
    );
    assert_eq!(context["entries"][1]["id"], note.id);
    assert_eq!(
        context["entries"][1]["needs_confirmation"],
        json!(["conflict"])
    );
    let found = store.recall("优惠", true).unwrap();
    assert_eq!(found["entries"][0]["id"], past.id);
    assert_eq!(
        found["entries"][0]["needs_confirmation"],
        json!(["expired"])
    );
    assert_eq!(before, store.list().unwrap());
    store
        .delete(&contested.id, &contested.updated_at.to_rfc3339())
        .unwrap();
    assert_eq!(store.review_snapshot().unwrap().1.issues.len(), 2);
    assert!(store.recall("重试次数", true).unwrap()["entries"][0]["needs_confirmation"].is_null());
}

#[tokio::test]
async fn semantic_merge_checks_citations_and_versions_and_search_preserves_aliases() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let one = automatic(store, "行文基调", "优先给出结论，再解释原因。");
    let two = store
        .save("写作规范", "先给出结论，再说明理由。", None)
        .unwrap();
    let batch = vec![one.clone(), two.clone()];
    let check = json!({"kind":"equivalent","a":0,"b":1,"quote_a":"优先给出结论","quote_b":"先给出结论","reason":"两条都要求结论前置、理由在后。"});
    let mut rows = vec![check.clone()];
    for (key, val) in [
        ("a", json!(400)),
        ("a", json!(1)),
        ("quote_b", json!("不存在的证据")),
        ("kind", json!("delete")),
    ] {
        let mut bad = check.clone();
        bad[key] = val;
        rows.push(bad);
    }
    let decisions = semantic::validate(&json!(rows), &batch);
    assert_eq!(decisions.len(), 1);
    store.organize("same", decisions.clone()).unwrap();
    let result = rt
        .tools
        .get(SEARCH)
        .unwrap()
        .call(json!({"query":"基调"}), &ctx(rt))
        .await
        .unwrap();
    let found: Value = serde_json::from_str(&result).unwrap();
    assert_eq!(found["entries"], json!([two]));
    // A user changed the second record while an older review was running.
    let edited = store
        .save(
            &two.title,
            "先解释理由，再给结论。",
            Some((&two.id, &two.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(store.review_snapshot().unwrap().1.issues.is_empty());
    assert!(store
        .organize("late", decisions)
        .unwrap()
        .unwrap()
        .issues
        .is_empty());
    assert_eq!(rt.project_context("")["entries"], json!([edited, one]));
}

#[test]
fn contradictory_numbers_are_never_auto_merged_and_older_notes_rotate_into_review() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let store = &fixture.runtime.project_memory;
    let a = automatic(store, "测试预算", "每月 50 元");
    let b = automatic(store, "测试投入", "每月 500 元");
    let suggestion = semantic::validate(
        &json!([{"kind":"equivalent","a":0,"b":1,"quote_a":a.content,
        "quote_b":b.content,"reason":"同一指标"}]),
        &[a, b],
    );
    assert_eq!(suggestion[0].kind, Kind::Duplicate);
    for i in 0..16 {
        automatic(store, &format!("记录 {i}"), "上下文");
    }
    let first = store.review_batch("").unwrap();
    store.organize("a", suggestion).unwrap();
    let second = store.review_batch("").unwrap();
    assert_eq!(first.len(), 12);
    assert_eq!(&first[..4], &second[..4]);
    let ids: HashSet<_> = first.iter().chain(&second).map(|e| &e.id).collect();
    assert_eq!(ids.len(), 18);
}

#[tokio::test]
async fn independent_sessions_share_facts_with_admin_but_never_a_sibling() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let writer = ctx(rt);
    let reader = ctx(rt);
    let entry = json!({"title":"品牌主色","content":"天青色"});
    let save = rt.tools.get(SAVE).unwrap();
    let search = rt.tools.get(SEARCH).unwrap();
    assert_ne!(writer.agent_id, reader.agent_id);
    save.call(entry.clone(), &writer).await.unwrap();
    save.call(entry, &writer).await.unwrap();
    let result = search.call(json!({"query":"主色"}), &reader).await.unwrap();
    assert!(result.contains("天青色"));
    assert_eq!(rt.project_memory.list().unwrap().len(), 1);
    let mut messages = [
        ChatMessage::system("admin"),
        ChatMessage::user(r#"{"message":"品牌主色是什么？"}"#),
    ];
    rt.attach_project_context(&mut messages, "主色").unwrap();
    assert_eq!(messages[0].text(), "admin");
    let body: Value = serde_json::from_str(&messages[1].text()).unwrap();
    assert_eq!(body["project_memory"]["entries"][0]["content"], "天青色");
    assert_eq!(body["message"], "品牌主色是什么？");
    let reopened = ProjectMemory::open(&rt.outer_home, &rt.workspace_root.join(".")).unwrap();
    assert_eq!(reopened.list().unwrap()[0].source, "agent");
    rt.learn
        .record_tool_outcome("trial", "read_file", true, "only in A");
    rt.learn.try_persist().unwrap();

    let sibling = Runtime::bootstrap_project(
        rt.config.clone(),
        rt.workspace_root.join("copy").join("workspace"),
        crate::DeepSeekClient::new(rt.llm.config()).unwrap(),
        Arc::new(ToolRegistry::new()),
        rt,
    )
    .unwrap();
    assert_ne!(rt.project_memory.home(), sibling.project_memory.home());
    assert!(sibling.project_context("主色").is_null());
    assert!(sibling.learn.list().episodes.is_empty());
    assert!(sibling
        .tools
        .get(SEARCH)
        .unwrap()
        .call(json!({"query":""}), &writer)
        .await
        .is_err());
    let sibling_ctx = ctx(&sibling);
    assert!(save
        .call(json!({"title":"outside","content":"bad"}), &sibling_ctx)
        .await
        .is_err());
    sibling
        .project_memory
        .save("品牌主色", "杏色", None)
        .unwrap();
    assert!(!rt.project_context("主色").to_string().contains("杏色"));
    assert!(!sibling
        .project_context("主色")
        .to_string()
        .contains("天青色"));
}

#[test]
fn cross_process_updates_are_atomic_and_stale_edit_or_delete_is_rejected() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let runtime = &fixture.runtime;
    let store = &runtime.project_memory;
    let a = store.save("名称", "初稿", None).unwrap();
    let prev = a.updated_at.to_rfc3339();
    let other = ProjectMemory::open(&runtime.outer_home, &runtime.workspace_root).unwrap();
    std::thread::scope(|threads| {
        for i in 0..8 {
            let io = if i % 2 == 0 { store } else { &other };
            threads.spawn(move || io.save(&format!("决定{i}"), "已确认", None).unwrap());
        }
    });
    assert_eq!(other.list().unwrap().len(), 9);
    let version = Some((a.id.as_str(), prev.as_str()));
    let b = other.save("名称", "修订后", version).unwrap();
    assert!(store.save("名称", "过期覆盖", version).is_err());
    assert!(store.delete(&a.id, &prev).is_err());
    assert!(store
        .put(
            "名称",
            "普通角色",
            Some((&b.id, &b.updated_at.to_rfc3339())),
            "agent"
        )
        .is_err());
    assert_eq!(store.list().unwrap()[0], b);
    store.delete(&b.id, &b.updated_at.to_rfc3339()).unwrap();
    assert!(other.search("修订后").unwrap().is_empty());
    let path = store.home().join("notes.json");
    fs::write(&path, b"corrupt").unwrap();
    assert!(store.save("名称", "不得直接覆盖", None).is_err());
    assert_eq!(fs::read(path).unwrap(), b"corrupt");
}

#[tokio::test]
async fn branch_lookup_is_scoped_and_does_not_count_as_peer_review_or_touch_approved_notes() {
    let f = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &f.runtime;
    let author = ctx(rt);
    let stranger = ctx(rt);
    let note = rt.project_memory.save("披露", "已确认", None).unwrap();
    let propose = rt.tools.get(PROPOSE).unwrap();
    let search = rt.tools.get(SEARCH).unwrap();
    let save = rt.tools.get(SAVE).unwrap();
    let input = json!({"id":note.id,"updated_at":note.updated_at,"name":"设计","branch":"年报","title":"披露","content":"提议文字"});
    let receipt: Value =
        serde_json::from_str(&propose.call(input, &author).await.unwrap()).unwrap();
    assert_eq!(receipt["branch"], "年报");
    let lookup = json!({"query":"","branch":"年报"});
    let result = search
        .call_with_receipt(lookup.clone(), &author)
        .await
        .unwrap();
    assert!(result.data.is_none());
    let visible: Value = serde_json::from_str(&result.content).unwrap();
    assert_eq!(visible["drafts"][0]["proposal_id"], receipt["proposal_id"]);
    assert!(!result.content.contains("提议文字"));
    let hidden: Value =
        serde_json::from_str(&search.call(lookup.clone(), &stranger).await.unwrap()).unwrap();
    assert_eq!(hidden["drafts"], json!([]));
    assert!(search
        .call(json!({"query":"文稿","branch":"年报"}), &author)
        .await
        .is_err());
    assert!(save
        .call(
            json!({"branch":"年报","title":"单独标题","content":"稿件"}),
            &author
        )
        .await
        .is_err());
    assert_eq!(rt.project_memory.list().unwrap(), [note]);
    assert!(!rt.project_context("披露").to_string().contains("提议文字"));
}

#[tokio::test]
async fn drafts_are_scoped_to_the_writer_and_obey_project_switches() {
    let f = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &f.runtime;
    let author = ctx(rt);
    let stranger = ctx(rt);
    let note = rt.project_memory.save("文档", "原方案", None).unwrap();
    let mut input = json!({"id":note.id,"updated_at":note.updated_at,"name":"为首页起草","title":"文档","content":"起草内容"});
    let propose = rt.tools.get(PROPOSE).unwrap();
    let search = rt.tools.get(SEARCH).unwrap();
    let receipt: Value =
        serde_json::from_str(&propose.call(input.clone(), &author).await.unwrap()).unwrap();
    let read = json!({"query":"","id":note.id,"proposal_id":receipt["proposal_id"]});
    assert_eq!(receipt["official_changed"], false);
    assert!(search
        .call(read.clone(), &author)
        .await
        .unwrap()
        .contains("起草内容"));
    assert!(search.call(read.clone(), &stranger).await.is_err());
    input["proposal_id"] = receipt["proposal_id"].clone();
    input["version"] = json!(1);
    input["content"] = json!("修订");
    assert!(propose.call(input.clone(), &stranger).await.is_err());
    let mut pinned = read.clone();
    pinned["version"] = json!(1);
    assert!(search
        .call(pinned.clone(), &author)
        .await
        .unwrap()
        .contains("起草内容"));
    propose.call(input.clone(), &author).await.unwrap();
    assert!(search.call(pinned.clone(), &author).await.is_err());
    pinned["version"] = json!(2);
    assert!(search
        .call(pinned.clone(), &author)
        .await
        .unwrap()
        .contains("修订"));
    pinned["version"] = json!("2");
    assert!(search.call(pinned, &author).await.is_err());
    input["version"] = json!(2);
    input["content"] = json!("再修订");
    *rt.permissions.write() = PermissionMode::ReadOnly;
    assert!(propose.call(input.clone(), &author).await.is_err());
    *rt.permissions.write() = PermissionMode::Auto;
    rt.update_settings(crate::SettingsPatch {
        memory_inject: Some(false),
        ..Default::default()
    })
    .unwrap();
    assert!(propose.call(input, &author).await.is_err());
    assert!(search.call(read, &author).await.is_err());
    assert_eq!(rt.project_memory.list().unwrap(), [note]);
}

#[tokio::test]
async fn explicit_notes_and_settings_apply_to_context_and_tool_calls() {
    let fixture = RuntimeFixture::new(SessionSettings::default(), true);
    let rt = &fixture.runtime;
    let agent = ctx(rt);
    assert!(rt
        .remember_declaration("报告引用了一句“记住：...”")
        .is_none());
    let receipt = rt
        .remember_declaration("记住：推广口径 | 只列已上线的模型")
        .unwrap();
    assert_eq!(receipt["saved"], true);
    assert_eq!(rt.project_memory.list().unwrap()[0].source, "user");
    for i in 0..18 {
        rt.project_memory
            .save(&format!("记录{i}"), "其他项目事项", None)
            .unwrap();
    }
    assert!(rt
        .project_context("推广口径")
        .to_string()
        .contains("只列已上线的模型"));
    assert!(rt.project_memory.save("内容", "密码：示例", None).is_err());
    assert!(rt.project_memory.save("任务", "task-runner", None).is_ok());
    *rt.permissions.write() = PermissionMode::ReadOnly;
    assert_eq!(
        rt.remember_declaration("记住：只读").unwrap()["saved"],
        false
    );
    rt.settings.write().memory_inject = false;
    rt.settings.write().memory_generate = false;
    assert!(rt.project_context("推广").is_null());
    assert!(rt
        .tools
        .get(SEARCH)
        .unwrap()
        .call(json!({"query":"推广"}), &agent)
        .await
        .is_err());
    assert!(rt
        .tools
        .get(SAVE)
        .unwrap()
        .call(json!({"title":"自动","content":"已停用"}), &agent)
        .await
        .is_err());
    assert!(rt.project_memory.save("用户手动", "记录", None).is_ok());
}
