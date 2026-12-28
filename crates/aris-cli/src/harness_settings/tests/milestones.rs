use super::{json, Fixture, Value};

const LIST: &str = "projectMemory/milestones";
const CREATE: &str = "projectMemory/createMilestone";
const PREVIEW: &str = "projectMemory/previewMilestone";
const RESTORE: &str = "projectMemory/restoreMilestone";
const REMOVE: &str = "projectMemory/removeMilestone";
const INSPECT: &str = "projectMemory/previewSuggestion";
const ACCEPT: &str = "projectMemory/acceptSuggestion";
const DISMISS: &str = "projectMemory/dismissSuggestion";
const HISTORY: &str = "projectMemory/history";
const NAME: &str = "交付前快照";

fn save(f: &Fixture, title: &str) -> Value {
    f.call(
        "projectMemory/save",
        json!({"title":title,"content":"首次确认的文案"}),
    )
    .unwrap()["entry"]
        .clone()
}

fn edit(f: &Fixture, entry: &Value) -> Value {
    f.call(
        "projectMemory/save",
        json!({"id":entry["id"],"updated_at":entry["updated_at"],
            "title":entry["title"],"content":"修改后的文案"}),
    )
    .unwrap()["entry"]
        .clone()
}

fn selection(f: &Fixture, entries: &[&Value]) -> Value {
    let picks: Vec<_> = entries
        .iter()
        .map(|e| json!({"id":e["id"],"updated_at":e["updated_at"]}))
        .collect();
    json!({"workspace":f.runtime().workspace_root, "name":NAME, "entries":picks})
}

#[tokio::test]
async fn milestones_are_private_until_preview_and_restore_returns_live_state_and_exact_receipts() {
    let f = Fixture::new();
    let workspace = &f.runtime().workspace_root;
    let scope = json!({"workspace":workspace});
    let first = save(&f, "品牌主色");
    let second = save(&f, "活动日期");
    let same = save(&f, "门店名称");
    let before = f.call("projectMemory/list", json!({})).unwrap();
    let created = f
        .call(CREATE, selection(&f, &[&first, &second, &same]))
        .unwrap();
    assert_eq!(created["workspace"], scope["workspace"]);
    let milestone = &created["milestone"];
    assert_eq!(milestone["count"], 3);
    assert_eq!(milestone["name"], NAME);
    assert!(milestone["created_at"].is_string());
    assert!(!created.to_string().contains("首次确认的文案"));
    assert_eq!(
        f.call(LIST, scope.clone()).unwrap(),
        json!({"workspace":workspace,"milestones":[milestone]})
    );
    assert_eq!(f.call("projectMemory/list", json!({})).unwrap(), before);
    for params in [json!({}), json!({"references_only":true, "id":first["id"]})] {
        assert!(!f.call(HISTORY, params).unwrap().to_string().contains(NAME));
    }
    assert!(!f
        .runtime()
        .project_context("品牌主色")
        .to_string()
        .contains(NAME));

    edit(&f, &first);
    f.call("projectMemory/delete", second.clone()).unwrap();
    let extra = save(&f, "交付后新增");
    let pick = json!({"workspace":workspace,"id":milestone["id"]});
    let result = f.call(PREVIEW, pick.clone()).unwrap();
    assert_eq!(result["workspace"], scope["workspace"]);
    let preview = &result["preview"];
    assert_eq!(preview["milestone"], *milestone);
    assert_eq!(preview["restorable"], true);
    let items = preview["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    for (entry, status) in [
        (&first, "changed"),
        (&second, "deleted"),
        (&same, "unchanged"),
    ] {
        let item = items
            .iter()
            .find(|row| row["target"]["id"] == entry["id"])
            .unwrap();
        assert_eq!(item["version"], 1);
        assert_eq!(item["target"], *entry);
        assert_eq!(item["status"], status);
    }
    let mut request = pick.clone();
    request["guard"] = preview["guard"].clone();
    let mut reply = f.call(RESTORE, request).unwrap();
    let restored = reply.as_object_mut().unwrap().remove("restored").unwrap();
    assert_eq!(reply, f.call("projectMemory/list", json!({})).unwrap());
    let live = reply["entries"].as_array().unwrap();
    assert_eq!(live.len(), 4);
    assert!(live.contains(&extra) && live.contains(&same));
    let receipts = restored.as_array().unwrap();
    assert_eq!(receipts.len(), 2);
    for note in [&first, &second] {
        let entry = receipts.iter().find(|e| e["id"] == note["id"]).unwrap();
        assert!(live.contains(entry));
        assert_eq!(entry["content"], note["content"]);
        assert_eq!(entry["source"], "user");
        assert_ne!(entry["updated_at"], note["updated_at"]);
        let history = f.call(HISTORY, json!({"id":note["id"]})).unwrap();
        let latest = &history["versions"][0];
        assert_eq!(latest["restored_from"], 1);
        assert_eq!(latest["actor"]["kind"], "user");
        assert_eq!(latest["actor"]["via"], "panel");
    }
    let history = f.call(HISTORY, json!({})).unwrap();
    assert_eq!(f.call(REMOVE, pick.clone()).unwrap(), pick);
    assert_eq!(f.call(LIST, scope).unwrap()["milestones"], json!([]));
    assert!(f.call(PREVIEW, pick).is_err());
    assert_eq!(f.call(HISTORY, json!({})).unwrap(), history);
}

#[tokio::test]
async fn milestone_methods_reject_foreign_projects_extra_fields_and_incomplete_selections() {
    let f = Fixture::new();
    let other = Fixture::new();
    let workspace = &f.runtime().workspace_root;
    let entry = save(&f, "例会");
    let create = selection(&f, &[&entry]);
    for entries in [
        json!([]),
        json!([entry]),
        json!([{"id":entry["id"],"updated_at":"invalid"}]),
        json!([[entry["id"], entry["updated_at"]]]),
    ] {
        let mut invalid = create.clone();
        invalid["entries"] = entries;
        assert_eq!(f.call(CREATE, invalid).unwrap_err().code, -32602);
    }
    let created = f.call(CREATE, create.clone()).unwrap();
    let id = &created["milestone"]["id"];
    let pick = json!({"workspace":workspace,"id":id});
    edit(&f, &entry);
    let preview = f.call(PREVIEW, pick.clone()).unwrap();
    let restore = json!({"workspace":workspace,"id":id,"guard":preview["preview"]["guard"]});
    for (method, params) in [
        (LIST, json!({"workspace":workspace})),
        (CREATE, create),
        (PREVIEW, pick.clone()),
        (RESTORE, restore),
        (REMOVE, pick.clone()),
    ] {
        assert_eq!(other.call(method, params.clone()).unwrap_err().code, -32602);
        for key in params.as_object().unwrap().keys() {
            let mut missing = params.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert_eq!(f.call(method, missing).unwrap_err().code, -32602);
        }
        let mut forged = params;
        forged["actor"] = json!({"kind":"agent"});
        assert_eq!(f.call(method, forged).unwrap_err().code, -32602);
    }
    assert!(other
        .call(
            PREVIEW,
            json!({"workspace":other.runtime().workspace_root,"id":id})
        )
        .is_err());
    assert_eq!(f.call(PREVIEW, pick).unwrap(), preview);
}

#[tokio::test]
async fn stale_selection_or_preview_cannot_restore_even_one_note() {
    let f = Fixture::new();
    let first = save(&f, "发布城市");
    let second = save(&f, "投放时段");
    let request = selection(&f, &[&first, &second]);
    let created = f.call(CREATE, request.clone()).unwrap();
    let mut pick = json!({"workspace":f.runtime().workspace_root,"id":created["milestone"]["id"]});
    edit(&f, &first);
    let mut stale = request;
    stale["name"] = json!("新日期");
    assert!(f.call(CREATE, stale).is_err());
    let preview = f.call(PREVIEW, pick.clone()).unwrap();
    pick["guard"] = preview["preview"]["guard"].clone();
    edit(&f, &second);
    let history = f.call(HISTORY, json!({})).unwrap();
    assert!(f.call(RESTORE, pick).is_err());
    assert_eq!(f.call(HISTORY, json!({})).unwrap(), history);
}

#[tokio::test]
async fn suggestion_methods_never_accept_saved_snapshots_or_client_selected_versions() {
    let f = Fixture::new();
    let other = Fixture::new();
    let workspace = &f.runtime().workspace_root;
    let scope = json!({"workspace":workspace});
    let first = save(&f, "所选版本");
    let snapshot = f.call(CREATE, selection(&f, &[&first])).unwrap();
    let id = &snapshot["milestone"]["id"];
    edit(&f, &first);
    let history = f.call(HISTORY, json!({})).unwrap();
    let saved = f.call(LIST, scope.clone()).unwrap();
    assert_eq!(
        saved,
        json!({"workspace":workspace, "milestones":[snapshot["milestone"]]})
    );
    let pick = json!({"workspace":workspace,"id":id});
    let view = f.call(PREVIEW, pick.clone()).unwrap();
    let accept = json!({"workspace":workspace,"id":id,
        "guard":view["preview"]["guard"],"name":"误用已保存的快照"});
    for (method, request) in [(INSPECT, pick.clone()), (ACCEPT, accept), (DISMISS, pick)] {
        assert!(f.call(method, request.clone()).is_err());
        assert_eq!(
            other.call(method, request.clone()).unwrap_err().code,
            -32602
        );
        for key in request.as_object().unwrap().keys() {
            let mut missing = request.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert_eq!(f.call(method, missing).unwrap_err().code, -32602);
            for invalid in [Value::Null, json!(true), json!("   "), json!([])] {
                let mut bad = request.clone();
                bad[key.as_str()] = invalid;
                assert_eq!(f.call(method, bad).unwrap_err().code, -32602);
            }
        }
        for key in ["entries", "actor", "workspace_override"] {
            let mut forged = request.clone();
            forged[key] = json!([first]);
            assert_eq!(f.call(method, forged).unwrap_err().code, -32602);
        }
    }
    assert_eq!(f.call(LIST, scope).unwrap(), saved);
    assert_eq!(f.call(HISTORY, json!({})).unwrap(), history);
}
