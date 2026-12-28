use super::{json, Fixture, Value};

const LIST: &str = "projectMemory/branches";
const PREVIEW: &str = "projectMemory/previewBranch";
const MERGE: &str = "projectMemory/mergeBranch";
const SUBMIT: &str = "projectMemory/propose";
const SNAPSHOT: &str = "projectMemory/list";
const NAME: &str = "六月发布";

fn save(f: &Fixture, title: &str) -> Value {
    f.call(
        "projectMemory/save",
        json!({"title":title,"content":"旧文"}),
    )
    .unwrap()["entry"]
        .clone()
}

fn submit(f: &Fixture, note: &Value, name: &str, content: &str) -> Value {
    json!({"workspace":f.runtime().workspace_root,"id":note["id"],"updated_at":note["updated_at"],
        "branch":NAME,"name":name,"title":note["title"],"content":content})
}

fn preview(f: &Fixture) -> Value {
    f.call(
        PREVIEW,
        json!({"workspace":f.runtime().workspace_root, "name": NAME}),
    )
    .unwrap()["preview"]
        .clone()
}

fn request(f: &Fixture, notes: &[&Value]) -> Value {
    let entries: Vec<_> = notes
        .iter()
        .map(|note| json!({"id":note["id"],"title":note["title"],"content":"定稿"}))
        .collect();
    json!({"workspace":f.runtime().workspace_root,"name":NAME,"guard":preview(f)["guard"],
        "entries":entries,"confirm":true})
}

#[tokio::test]
async fn branch_publication_returns_one_receipt_for_all_notes_and_keeps_unrelated_drafts() {
    let f = Fixture::new();
    let workspace = &f.runtime().workspace_root;
    let first = save(&f, "发布时间");
    let second = save(&f, "主题色");
    for note in [&first, &second] {
        let view = f.call(SUBMIT, submit(&f, note, "发布稿", "定稿")).unwrap();
        assert_eq!(view["proposals"][0]["branch"], NAME);
        assert_eq!(view["current"], *note);
    }
    let mut other = submit(&f, &first, "独立稿", "不参与");
    other.as_object_mut().unwrap().remove("branch");
    f.call(SUBMIT, other).unwrap();
    let listed = f.call(LIST, json!({"workspace":workspace})).unwrap();
    assert_eq!(
        listed,
        json!({"workspace":workspace,"branches":[{"name":NAME,"count":2,"proposals":2,"deleted":0}]})
    );
    let plan = preview(&f);
    assert_eq!(plan["items"].as_array().unwrap().len(), 2);
    assert!(!plan.to_string().contains("不参与"));
    let input = request(&f, &[&first, &second]);
    let mut receipt = f.call(MERGE, input.clone()).unwrap();
    let commit = receipt.as_object_mut().unwrap().remove("branch").unwrap();
    assert_eq!(receipt, f.call(SNAPSHOT, json!({})).unwrap());
    assert_eq!(commit["name"], NAME);
    assert!(!commit["batch"].as_str().unwrap().is_empty());
    assert_eq!(commit["entries"].as_array().unwrap().len(), 2);
    for note in commit["entries"].as_array().unwrap() {
        assert_eq!(note["content"], "定稿");
        assert!(receipt["entries"].as_array().unwrap().contains(note));
        let view = f
            .call("projectMemory/history", json!({"id":note["id"]}))
            .unwrap();
        assert_eq!(view["versions"][0]["actor"]["via"], "panel");
    }
    assert_eq!(receipt["proposal_counts"][first["id"].as_str().unwrap()], 1);
    assert!(f.call(MERGE, input).is_err());
    assert_eq!(
        f.call(LIST, json!({"workspace":workspace})).unwrap()["branches"],
        json!([])
    );
}

#[tokio::test]
async fn branch_routes_reject_foreign_workspaces_unknown_fields_and_non_object_resolutions() {
    let f = Fixture::new();
    let other = Fixture::new();
    let workspace = &f.runtime().workspace_root;
    let note = save(&f, "交付范围");
    let draft = submit(&f, &note, "提案", "定稿");
    for invalid in [Value::Null, json!(4), json!("   "), json!([])] {
        let mut bad = draft.clone();
        bad["branch"] = invalid;
        assert_eq!(f.call(SUBMIT, bad).unwrap_err().code, -32602);
    }
    let mut anonymous = draft.clone();
    anonymous.as_object_mut().unwrap().remove("workspace");
    assert_eq!(f.call(SUBMIT, anonymous).unwrap_err().code, -32602);
    f.call(SUBMIT, draft.clone()).unwrap();
    let merge = request(&f, &[&note]);
    let before = f.call(SNAPSHOT, json!({})).unwrap();
    for (method, args) in [
        (LIST, json!({"workspace":workspace})),
        (PREVIEW, json!({"workspace":workspace,"name":NAME})),
        (MERGE, merge.clone()),
        (SUBMIT, draft),
    ] {
        assert_eq!(other.call(method, args.clone()).unwrap_err().code, -32602);
        let mut forged = args.clone();
        forged["actor"] = json!({"kind":"user"});
        assert_eq!(f.call(method, forged).unwrap_err().code, -32602);
        if method != SUBMIT {
            for key in args.as_object().unwrap().keys() {
                let mut bad = args.clone();
                bad.as_object_mut().unwrap().remove(key);
                assert_eq!(f.call(method, bad).unwrap_err().code, -32602);
            }
        }
    }
    for invalid in [
        json!([]),
        json!([["note", "title", "content"]]),
        json!([{"id":"x","title":"t","content":""}]),
        json!([{"id":"x","title":"t","content":"ok","extra":true}]),
        json!([merge["entries"][0], merge["entries"][0]]),
    ] {
        let mut bad = merge.clone();
        bad["entries"] = invalid;
        assert_eq!(f.call(MERGE, bad).unwrap_err().code, -32602);
    }
    let mut bad = merge;
    bad["confirm"] = json!("true");
    assert_eq!(f.call(MERGE, bad).unwrap_err().code, -32602);
    assert_eq!(f.call(SNAPSHOT, json!({})).unwrap(), before);
}

#[tokio::test]
async fn moving_an_unchanged_draft_between_branches_invalidates_the_entire_preview() {
    let f = Fixture::new();
    let first = save(&f, "日期");
    let other = save(&f, "语言");
    let mut update = submit(&f, &first, "提案", "定稿");
    let view = f.call(SUBMIT, update.clone()).unwrap();
    f.call(SUBMIT, submit(&f, &other, "另一个提案", "定稿"))
        .unwrap();
    let input = request(&f, &[&first, &other]);
    update["proposal_id"] = view["proposals"][0]["id"].clone();
    update["version"] = json!(1);
    update["branch"] = json!("");
    let moved = f.call(SUBMIT, update).unwrap();
    assert!(moved["proposals"][0]["branch"].is_null());
    let versions = &moved["proposals"][0]["versions"];
    assert_eq!(versions[0]["version"], 2);
    assert_eq!(versions[1]["branch"], NAME);
    assert!(f.call(MERGE, input).is_err());
    let after = f.call(SNAPSHOT, json!({})).unwrap();
    assert!(after["entries"].as_array().unwrap().contains(&first));
    assert!(after["entries"].as_array().unwrap().contains(&other));
}
