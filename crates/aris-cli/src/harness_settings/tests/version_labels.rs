use super::{json, Fixture, Value};

const HISTORY: &str = "projectMemory/history";
const SET: &str = "projectMemory/setVersionLabels";

fn request(f: &Fixture, entry: &Value) -> Value {
    json!({
        "workspace":f.runtime().workspace_root, "id":entry["id"],
        "version":1, "updated_at":entry["updated_at"],
        "expected":[], "labels":["已发布"]
    })
}

fn save(f: &Fixture, title: &str) -> Value {
    f.call(
        "projectMemory/save",
        json!({"title":title,"content":"初稿"}),
    )
    .unwrap()["entry"]
        .clone()
}

fn check_references(f: &Fixture, id: &Value) {
    for scope in [
        json!({"id":id,"references_only":true}),
        json!({"references_only":true}),
    ] {
        let view = f.call(HISTORY, scope).unwrap();
        assert!(!view["versions"].as_array().unwrap().is_empty());
        for key in ["labels_supported", "version_labels", "labels_unavailable"] {
            assert!(view.get(key).is_none(), "{key}");
        }
        assert!(!view.to_string().contains("已发布"));
    }
}

#[tokio::test]
async fn user_labels_follow_the_selected_revision_without_editing_the_note_or_references() {
    let f = Fixture::new();
    let first = save(&f, "发布方式");
    let id = &first["id"];
    let scope = json!({"id":id});
    let edited = f
        .call(
            "projectMemory/save",
            json!({
                "id":id, "updated_at":first["updated_at"], "title":"发布方式", "content":"第二稿"
            }),
        )
        .unwrap()["entry"]
        .clone();
    let before = f.call(HISTORY, scope.clone()).unwrap();
    assert_eq!(before["labels_supported"], true);
    assert!(before.get("version_labels").is_none());
    assert!(before.get("labels_unavailable").is_none());

    f.runtime().settings.write().memory_generate = false;
    *f.runtime().permissions.write() = aris_core::PermissionMode::ReadOnly;
    let mut change = request(&f, &first);
    change["labels"] = json!([" 已发布 ", "已发布", "客户确认"]);
    let reply = f.call(SET, change.clone()).unwrap();
    assert_eq!(
        reply,
        json!({
            "workspace":f.runtime().workspace_root,
            "version_label":{"id":id, "version":1, "updated_at":first["updated_at"],
                             "labels":["已发布","客户确认"]}
        })
    );
    for params in [scope.clone(), json!({})] {
        let view = f.call(HISTORY, params).unwrap();
        assert_eq!(view["versions"], before["versions"]);
        assert_eq!(view["version_labels"], json!([reply["version_label"]]));
    }
    check_references(&f, id);
    assert!(!f
        .call("projectMemory/list", json!({}))
        .unwrap()
        .to_string()
        .contains("已发布"));

    change["expected"] = reply["version_label"]["labels"].clone();
    change["labels"] = json!([]);
    assert_eq!(
        f.call(SET, change).unwrap()["version_label"]["labels"],
        json!([])
    );
    assert_eq!(f.call(HISTORY, scope.clone()).unwrap(), before);
    f.call("projectMemory/delete", edited).unwrap();
    let deleted = f.call(HISTORY, scope).unwrap()["versions"][0].clone();
    let mut invalid = request(&f, &deleted["entry"]);
    invalid["version"] = deleted["version"].clone();
    assert!(f.call(SET, invalid).is_err());
}

#[tokio::test]
async fn version_label_edits_require_an_exact_project_and_complete_revision_and_label_sets() {
    let f = Fixture::new();
    let entry = save(&f, "约定");
    let valid = request(&f, &entry);
    for key in valid.as_object().unwrap().keys() {
        let mut incomplete = valid.clone();
        incomplete.as_object_mut().unwrap().remove(key);
        assert!(f.call(SET, incomplete).is_err(), "{key}");
    }
    for patch in [
        json!({"workspace":f.runtime().outer_home}),
        json!({"version":0}),
        json!({"version":2}),
        json!({"updated_at":"2020-01-01T00:00:00Z"}),
        json!({"labels":[false]}),
        json!({"expected":null}),
        json!({"actor":"agent"}),
    ] {
        let mut invalid = valid.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(f.call(SET, invalid).is_err(), "{patch}");
    }
    let other = Fixture::new();
    assert!(other.call(SET, valid.clone()).is_err());
    assert!(f
        .call(HISTORY, json!({}))
        .unwrap()
        .get("version_labels")
        .is_none());
    f.call(SET, valid).unwrap();
    assert!(other
        .call(HISTORY, json!({}))
        .unwrap()
        .get("version_labels")
        .is_none());
}

#[tokio::test]
async fn two_editors_cannot_overwrite_the_same_label_set() {
    let f = Fixture::new();
    let entry = save(&f, "待审稿");
    let first = request(&f, &entry);
    let mut second = first.clone();
    second["labels"] = json!(["待复核"]);
    let (a, b) = std::thread::scope(|threads| {
        let a = threads.spawn(|| f.call(SET, first));
        let b = threads.spawn(|| f.call(SET, second));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok());
    let winner = a.or(b).unwrap();
    let history = f.call(HISTORY, json!({})).unwrap();
    assert_eq!(history["version_labels"], json!([winner["version_label"]]));
    assert_eq!(history["versions"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn damaged_label_file_only_marks_its_own_note_and_never_hides_versions() {
    let f = Fixture::new();
    let entry = save(&f, "甲");
    f.call(SET, request(&f, &entry)).unwrap();
    let file = std::fs::read_dir(f.runtime().project_memory.home().join("versions"))
        .unwrap()
        .map(|item| item.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with(".labels.json"))
        .unwrap();
    let sibling = save(&f, "乙");
    let good = f.call(SET, request(&f, &sibling)).unwrap();
    let before = f.call(HISTORY, json!({})).unwrap();
    std::fs::write(&file, "{broken").unwrap();
    let after = f.call(HISTORY, json!({})).unwrap();
    assert_eq!(after["versions"], before["versions"]);
    assert_eq!(after["labels_unavailable"], json!([entry["id"]]));
    assert_eq!(after["version_labels"], json!([good["version_label"]]));
    check_references(&f, &entry["id"]);
    assert!(f.call(SET, request(&f, &entry)).is_err());
    assert_eq!(std::fs::read_to_string(file).unwrap(), "{broken");
}
