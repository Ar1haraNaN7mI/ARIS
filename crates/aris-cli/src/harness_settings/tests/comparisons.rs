use super::{json, Fixture, Value};
use aris_core::project_memory::Entry;

const METHOD: &str = "projectMemory/resolveReferences";

fn versions(f: &Fixture) -> [Entry; 3] {
    let store = &f.runtime().project_memory;
    let first = store.save("排期", "周一\n渠道保留", None).unwrap();
    let second = store
        .save(
            "排期",
            "周三\n渠道保留",
            Some((&first.id, &first.updated_at.to_rfc3339())),
        )
        .unwrap();
    let third = store
        .save(
            "排期",
            "周五\n渠道保留",
            Some((&second.id, &second.updated_at.to_rfc3339())),
        )
        .unwrap();
    [first, second, third]
}

fn key(entry: &Entry) -> Value {
    json!({"id":entry.id,"updated_at":entry.updated_at})
}

fn pair(previous: &Entry, current: &Entry) -> Value {
    json!({"previous":key(previous),"current":key(current)})
}

#[tokio::test]
async fn comparisons_require_the_current_workspace_but_existing_callers_need_no_extra_fields() {
    let f = Fixture::new();
    let [a, _, c] = versions(&f);
    let mut args = json!({"references":[key(&a),key(&c)]});
    let legacy = f.call(METHOD, args.clone()).unwrap();
    assert!(legacy.get("comparisons").is_none());
    args["comparisons"] = json!([pair(&a, &c)]);
    assert!(f.call(METHOD, args.clone()).is_err());
    args["workspace"] = json!(f.runtime().outer_home);
    assert!(f.call(METHOD, args.clone()).is_err());
    args["workspace"] = json!(f.runtime().workspace_root);
    let result = f.call(METHOD, args.clone()).unwrap();
    assert_eq!(result["references"], legacy["references"]);
    assert_eq!(result["comparisons"].as_array().unwrap().len(), 1);
    args["comparisons"] = json!([]);
    assert_eq!(
        f.call(METHOD, args.clone()).unwrap()["comparisons"],
        json!([])
    );
    args["comparisons"] = json!({});
    assert!(f.call(METHOD, args).is_err());
}

#[tokio::test]
async fn build_one_ordered_chain_using_only_server_versions_and_text() {
    let f = Fixture::new();
    let [a, b, c] = versions(&f);
    let other = f
        .runtime()
        .project_memory
        .save("无关", "其他内容", None)
        .unwrap();
    let mut forged = key(&a);
    forged["content"] = json!("客户端伪造正文");
    forged["version"] = json!(999);
    let result = f
        .call(
            METHOD,
            json!({
                "workspace":f.runtime().workspace_root,
                "references":[key(&b),forged,key(&c),key(&other),key(&a)],
                "comparisons":[null,{},pair(&a,&a),pair(&b,&a),pair(&other,&b),
                    {"previous":forged,"current":key(&b)},pair(&a,&b),pair(&a,&c),pair(&b,&c)]
            }),
        )
        .unwrap();
    assert_eq!(result["references"].as_array().unwrap().len(), 4);
    assert!(!result.to_string().contains("客户端伪造正文"));
    let diffs = result["comparisons"].as_array().unwrap();
    assert_eq!(diffs.len(), 2);
    for (row, (old, new)) in diffs.iter().zip([(&a, &b), (&b, &c)]) {
        assert_eq!(row["previous"], key(old));
        assert_eq!(row["current"], key(new));
        let segments = row["segments"].as_array().unwrap();
        let before: String = segments
            .iter()
            .map(|s| {
                s["previous"]
                    .as_str()
                    .unwrap_or_else(|| s["current"].as_str().unwrap())
            })
            .collect();
        let after: String = segments
            .iter()
            .map(|s| s["current"].as_str().unwrap())
            .collect();
        assert_eq!(before, old.content);
        assert_eq!(after, new.content);
        assert!(segments.iter().any(|s| s["part"] == 1));
    }
}

#[tokio::test]
async fn missing_unrequested_or_deleted_pointers_cannot_expose_a_body() {
    let f = Fixture::new();
    let [a, b, c] = versions(&f);
    let absent = json!({"id":a.id,"updated_at":"2000-01-01T00:00:00Z"});
    let mut args = json!({
        "workspace":f.runtime().workspace_root,
        "references":[key(&a),key(&c),absent],
        "comparisons":[pair(&a,&b),pair(&b,&c),{"previous":absent,"current":key(&c)}]
    });
    let result = f.call(METHOD, args.clone()).unwrap();
    assert_eq!(result["comparisons"], json!([]));
    assert!(!result.to_string().contains("周三"));
    f.runtime()
        .project_memory
        .delete(&c.id, &c.updated_at.to_rfc3339())
        .unwrap();
    args["comparisons"] = json!([pair(&a, &c)]);
    let deleted = f.call(METHOD, args).unwrap();
    assert_eq!(deleted["comparisons"], json!([]));
    assert!(deleted["references"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["deleted"] == true));
    assert!(!deleted.to_string().contains("渠道保留"));
}
