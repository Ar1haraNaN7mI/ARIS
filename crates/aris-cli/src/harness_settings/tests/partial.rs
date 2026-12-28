use super::{json, Fixture, Value};

const PREVIEW: &str = "projectMemory/previewPartial";
const RESTORE: &str = "projectMemory/restorePartial";

fn selection(f: &Fixture) -> (Value, Value) {
    let rt = f.runtime();
    let old = rt
        .project_memory
        .save("原标准", "甲版\n保留\n每月", None)
        .unwrap();
    let current = rt
        .project_memory
        .save(
            "新标准",
            "乙版\n保留\n每周",
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap();
    let params = json!({"workspace":rt.workspace_root,"id":old.id,"version":1,"updated_at":current.updated_at});
    let response = f.call(PREVIEW, params.clone()).unwrap();
    assert_eq!(response["workspace"], params["workspace"]);
    let preview = &response["preview"];
    assert_eq!(preview["id"], old.id);
    assert_eq!(preview["updated_at"], params["updated_at"]);
    assert_eq!(preview["version"], 1);
    assert_eq!(preview["base_version"], 2);
    assert_eq!(preview["current_title"], "新标准");
    assert_eq!(preview["previous_title"], "原标准");
    let mut request = params.clone();
    request["title"] = json!(false);
    request["parts"] = json!([1]);
    request["digest"] = preview["digest"].clone();
    (params, request)
}

#[tokio::test]
async fn restoring_one_change_or_only_the_title_returns_a_current_list_and_a_mixed_revision() {
    for title in [false, true] {
        let f = Fixture::new();
        let (params, mut request) = selection(&f);
        let rt = f.runtime();
        assert_eq!(rt.project_memory.history(None).unwrap().len(), 2);
        if title {
            request["parts"] = json!([]);
            request["title"] = json!(true);
        }
        let restored = f.call(RESTORE, request.clone()).unwrap();
        let note = &restored["entry"];
        assert_eq!(restored["workspace"], params["workspace"]);
        assert_eq!(restored["entries"][0], *note);
        assert_eq!(
            restored["recall_policy"]["items"][0]["updated_at"],
            note["updated_at"]
        );
        assert_eq!(note["title"], if title { "原标准" } else { "新标准" });
        assert_eq!(
            note["content"],
            if title {
                "乙版\n保留\n每周"
            } else {
                "甲版\n保留\n每周"
            }
        );
        let history = f
            .call("projectMemory/history", json!({"id":params["id"]}))
            .unwrap();
        let head = &history["versions"][0];
        assert_eq!(head["action"], "edited");
        assert_eq!(head["actor"]["via"], "panel");
        assert!(head.get("restored_from").is_none());
        assert_eq!(
            head["partial_restore"],
            json!({
                "from_version":1,"base_version":2,"title":title,"parts":request["parts"]
            })
        );
        assert!(f.call(RESTORE, request.clone()).is_err());
        request["updated_at"] = note["updated_at"].clone();
        assert!(f.call(RESTORE, request).is_err());
        assert!(f.call(PREVIEW, params).is_err());
        assert_eq!(rt.project_memory.history(None).unwrap().len(), 3);
    }
}

#[tokio::test]
async fn strict_partial_endpoints_reject_unknown_fields_cross_project_and_misrouted_requests() {
    let f = Fixture::new();
    let (params, request) = selection(&f);
    let before = f.runtime().project_memory.history(None).unwrap();
    for (method, valid) in [(PREVIEW, &params), (RESTORE, &request)] {
        for key in valid.as_object().unwrap().keys() {
            let mut missing = valid.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert!(f.call(method, missing).is_err(), "{method}: {key}");
        }
        for (field, value) in [
            ("workspace", json!(f.runtime().outer_home)),
            ("workspace", json!(null)),
            ("version", json!(0)),
            ("version", json!("1")),
            ("updated_at", json!("invalid")),
            ("id", json!("../other")),
            ("actor", json!({"kind":"user"})),
            ("content", json!("改写")),
        ] {
            let mut bad = valid.clone();
            bad[field] = value;
            assert!(f.call(method, bad).is_err(), "{method}: {field}");
        }
    }
    for (field, value) in [
        ("parts", json!([])),
        ("parts", json!([0])),
        ("parts", json!([1, 1])),
        ("parts", json!([-1])),
        ("parts", json!(["1"])),
        ("parts", json!(null)),
        ("parts", json!([3])),
        ("title", json!("true")),
        ("digest", json!("wrong")),
    ] {
        let mut bad = request.clone();
        bad[field] = value;
        assert!(f.call(RESTORE, bad).is_err());
    }
    assert!(f.call(RESTORE, params).is_err());
    assert!(f.call(PREVIEW, request.clone()).is_err());
    assert!(f.call("projectMemory/rollback", request).is_err());
    assert_eq!(f.runtime().project_memory.history(None).unwrap(), before);
}
