use super::*;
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
