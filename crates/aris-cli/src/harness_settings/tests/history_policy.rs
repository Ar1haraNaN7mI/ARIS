use super::{json, Fixture};
use aris_core::project_memory::{Entry, RecallChange, RecallMode};

const HISTORY: &str = "projectMemory/history";
const ROLLBACK: &str = "projectMemory/rollback";

fn edited(f: &Fixture, mode: RecallMode) -> Entry {
    let store = &f.runtime().project_memory;
    let old = store.save("定价", "第一稿", None).unwrap();
    let current = store
        .save(
            "定价",
            "第二稿",
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap();
    let (_, _, policy) = store.policy_snapshot().unwrap();
    store
        .set_recall_policy(
            &policy.revision,
            RecallChange::Mode {
                id: current.id.clone(),
                updated_at: current.updated_at,
                mode,
            },
        )
        .unwrap();
    current
}

#[tokio::test]
async fn management_history_scopes_settings_to_visible_live_heads_and_excludes_chat_references() {
    let f = Fixture::new();
    let note = edited(&f, RecallMode::Pinned);
    let store = &f.runtime().project_memory;
    let other = store.save("交付", "周五", None).unwrap();
    let one = f.call(HISTORY, json!({"id":note.id})).unwrap();
    let all = f.call(HISTORY, json!({})).unwrap();
    let policy = &one["recall_policy"];
    assert_eq!(policy["items"].as_array().unwrap().len(), 1);
    assert_eq!(policy["items"][0]["id"], note.id);
    assert_eq!(policy["items"][0]["mode"], "pinned");
    assert_eq!(
        policy["items"][0]["updated_at"],
        one["versions"][0]["entry"]["updated_at"]
    );
    assert_eq!(policy["revision"], all["recall_policy"]["revision"]);
    assert_eq!(policy["fade_days"], all["recall_policy"]["fade_days"]);
    assert_eq!(all["recall_policy"]["items"].as_array().unwrap().len(), 2);
    assert!(!one.to_string().contains(&other.id));
    for args in [
        json!({"id":note.id,"references_only":true}),
        json!({"references_only":true}),
    ] {
        let chat = f.call(HISTORY, args).unwrap();
        assert!(chat.get("recall_policy").is_none());
        assert!(chat.get("recall_policy_unavailable").is_none());
    }
    store
        .delete(&note.id, &note.updated_at.to_rfc3339())
        .unwrap();
    let deleted = f.call(HISTORY, json!({"id":note.id})).unwrap();
    assert_eq!(deleted["versions"][0]["action"], "deleted");
    assert_eq!(deleted["recall_policy"]["items"], json!([]));
    let live = f.call(HISTORY, json!({})).unwrap();
    assert_eq!(live["recall_policy"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(live["recall_policy"]["items"][0]["id"], other.id);
}

#[tokio::test]
async fn restoring_creates_an_unpinned_version_but_keeps_search_only_on_the_note() {
    for (mode, expected) in [
        (RecallMode::Pinned, "auto"),
        (RecallMode::SearchOnly, "search_only"),
    ] {
        let f = Fixture::new();
        let rt = f.runtime();
        let note = edited(&f, mode);
        let mut args = json!({"workspace":rt.outer_home,"id":note.id,"updated_at":note.updated_at,"version":1});
        assert!(f.call(ROLLBACK, args.clone()).is_err());
        args["workspace"] = json!(rt.workspace_root);
        let restored = f.call(ROLLBACK, args.clone()).unwrap();
        assert_eq!(restored["entry"]["content"], "第一稿");
        let item = &restored["recall_policy"]["items"][0];
        assert_eq!(item["mode"], expected);
        assert_eq!(item["updated_at"], restored["entry"]["updated_at"]);
        let latest = f.call(HISTORY, json!({"id":note.id})).unwrap();
        assert_eq!(latest["recall_policy"], restored["recall_policy"]);
        assert!(f.call(ROLLBACK, args).is_err());
    }
}

#[tokio::test]
async fn inaccessible_policy_does_not_block_history_or_rollback() {
    let f = Fixture::new();
    let note = edited(&f, RecallMode::Pinned);
    let file = f.runtime().project_memory.home().join("recall-policy.json");
    std::fs::write(&file, b"{").unwrap();
    let history = f.call(HISTORY, json!({"id":note.id})).unwrap();
    assert!(history.get("recall_policy").is_none());
    assert_eq!(history["versions"].as_array().unwrap().len(), 2);
    let restored = f
        .call(
            ROLLBACK,
            json!({"id":note.id,"updated_at":note.updated_at,"version":1}),
        )
        .unwrap();
    assert_eq!(restored["entry"]["content"], "第一稿");
    assert_eq!(restored["recall_policy_unavailable"], true);
    assert_eq!(std::fs::read(&file).unwrap(), b"{");
}
