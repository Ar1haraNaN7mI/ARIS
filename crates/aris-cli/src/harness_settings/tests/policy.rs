use super::{json, Fixture, Value};
use crate::{project_command::MemoryCmd, Cli, Commands};
use clap::Parser;

const LIST: &str = "projectMemory/list";
const SET: &str = "projectMemory/setRecallPolicy";

fn cli(f: &Fixture, args: &[&str]) -> anyhow::Result<String> {
    let parsed = Cli::try_parse_from(
        ["aris", "memory", "policy"]
            .into_iter()
            .chain(args.iter().copied()),
    )?;
    let Some(Commands::Memory {
        action: MemoryCmd::Policy(options),
    }) = parsed.command
    else {
        panic!("unexpected command")
    };
    let mut output = Vec::new();
    options.run(&f.runtime().project_memory, &mut output)?;
    Ok(String::from_utf8(output)?)
}

fn initial(f: &Fixture) -> Value {
    f.runtime()
        .project_memory
        .save("退款政策", "私有正文", None)
        .unwrap();
    f.call(LIST, json!({})).unwrap()
}

fn change(view: &Value, mode: &str) -> Value {
    let policy = &view["recall_policy"];
    let item = &policy["items"][0];
    json!({
        "workspace":view["workspace"], "revision":policy["revision"], "action":"mode",
        "id":item["id"], "updated_at":item["updated_at"], "mode":mode
    })
}

#[tokio::test]
async fn desktop_and_cli_share_the_same_policy_and_preserve_exact_note_versions() {
    let f = Fixture::new();
    let before = initial(&f);
    let policy = &before["recall_policy"];
    let item = &policy["items"][0];
    assert_eq!(policy["fade_days"], 90);
    assert_eq!(item["id"], before["entries"][0]["id"]);
    assert_eq!(item["updated_at"], before["entries"][0]["updated_at"]);
    assert_eq!(item["mode"], "auto");
    assert_eq!(item["faded"], false);
    assert_eq!(item["blocked"], false);
    let listing: Value = serde_json::from_str(&cli(&f, &["--json"]).unwrap()).unwrap();
    assert_eq!(listing["revision"], policy["revision"]);
    assert_eq!(listing["items"][0]["title"], "退款政策");
    assert_eq!(listing["items"][0]["updated_at"], item["updated_at"]);
    assert!(!listing.to_string().contains("私有正文"));
    let pinned = f.call(SET, change(&before, "pinned")).unwrap();
    assert_eq!(pinned, f.call(LIST, json!({})).unwrap());
    assert_eq!(pinned["entries"], before["entries"]);
    assert_eq!(pinned["recall_policy"]["items"][0]["mode"], "pinned");
    let preview = f
        .call(
            "projectMemory/previewRecall",
            json!({"workspace":before["workspace"],"query":"核对演示稿"}),
        )
        .unwrap();
    assert!(preview["items"][0]["reasons"]
        .as_array()
        .unwrap()
        .contains(&json!("pinned")));
    let plain = cli(&f, &[]).unwrap();
    assert!(plain.contains("当前版本常驻") && plain.contains("退款政策"));
    assert!(!plain.contains("私有正文"));

    let id = item["id"].as_str().unwrap();
    let old_at = item["updated_at"].as_str().unwrap();
    let old_rev = policy["revision"].as_str().unwrap();
    assert!(cli(&f, &[id, "--mode", "auto", "--revision", old_rev]).is_err());
    assert!(f.call(SET, change(&before, "search_only")).is_err());
    let store = &f.runtime().project_memory;
    let edit = store
        .save("退款政策", "新版本", Some((id, old_at)))
        .unwrap();
    let live = f.call(LIST, json!({})).unwrap();
    assert_eq!(live["recall_policy"]["items"][0]["mode"], "auto");
    let rev = live["recall_policy"]["revision"].as_str().unwrap();
    assert!(cli(
        &f,
        &[
            id,
            "--mode",
            "pinned",
            "--updated-at",
            old_at,
            "--revision",
            rev
        ]
    )
    .is_err());
    let mut stale = change(&live, "pinned");
    stale["updated_at"] = json!(old_at);
    assert!(f.call(SET, stale).is_err());
    cli(
        &f,
        &[
            id,
            "--mode",
            "search-only",
            "--updated-at",
            &edit.updated_at.to_rfc3339(),
            "--revision",
            rev,
        ],
    )
    .unwrap();
    store
        .save(
            "退款政策",
            "第三稿",
            Some((id, &edit.updated_at.to_rfc3339())),
        )
        .unwrap();
    let scoped = f.call(LIST, json!({})).unwrap();
    assert_eq!(scoped["recall_policy"]["items"][0]["mode"], "search_only");
    let preview = f
        .call(
            "projectMemory/previewRecall",
            json!({"workspace":before["workspace"],"query":"退款政策"}),
        )
        .unwrap();
    assert_eq!(preview["items"], json!([]));
    assert_eq!(store.search("退款政策").unwrap()[0].id, id);
    cli(&f, &[id, "--mode", "auto"]).unwrap();
    assert_eq!(
        f.call(LIST, json!({})).unwrap()["recall_policy"]["items"][0]["mode"],
        "auto"
    );
}

#[tokio::test]
async fn fade_days_are_project_scoped_and_cannot_overwrite_a_concurrent_policy() {
    let f = Fixture::new();
    let before = initial(&f);
    let rev = before["recall_policy"]["revision"].as_str().unwrap();
    let reset =
        json!({"workspace":before["workspace"],"revision":rev,"action":"fade","fade_days":0});
    let disabled = f.call(SET, reset).unwrap();
    assert_eq!(disabled["recall_policy"]["fade_days"], 0);
    assert!(cli(&f, &[]).unwrap().contains("永不淡出"));
    assert!(cli(&f, &["--fade-days", "30", "--revision", rev]).is_err());
    let current = disabled["recall_policy"]["revision"].as_str().unwrap();
    let saved: Value = serde_json::from_str(
        &cli(&f, &["--fade-days", "30", "--revision", current, "--json"]).unwrap(),
    )
    .unwrap();
    assert_eq!(saved["fade_days"], 30);
    assert_eq!(saved["items"][0]["faded"], false);
    let latest = f.call(LIST, json!({})).unwrap();
    assert_eq!(latest["recall_policy"]["revision"], saved["revision"]);
    assert_eq!(latest["entries"], before["entries"]);
    let other = Fixture::new();
    assert_eq!(
        other.call(LIST, json!({})).unwrap()["recall_policy"]["fade_days"],
        90
    );
    assert!(other.call(SET, change(&latest, "pinned")).is_err());
}

#[tokio::test]
async fn require_an_exact_scope_a_single_action_and_every_concurrency_field() {
    let f = Fixture::new();
    let before = initial(&f);
    let request = change(&before, "pinned");
    for key in request.as_object().unwrap().keys() {
        let mut bad = request.clone();
        bad.as_object_mut().unwrap().remove(key);
        assert!(f.call(SET, bad).is_err(), "{key}");
    }
    for patch in [
        json!({"workspace": f.runtime().outer_home}),
        json!({"revision":""}),
        json!({"id":"../note"}),
        json!({"updated_at":null}),
        json!({"mode":"forced"}),
        json!({"mode":{"pinned":null}}),
        json!({"mode":"search-only"}),
        json!({"action":"fade","fade_days":3}),
        json!({"fade_days":3}),
        json!({"content":"覆盖正文"}),
    ] {
        let mut bad = request.clone();
        bad.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        assert!(f.call(SET, bad).is_err());
    }
    for days in [
        json!(null),
        json!("0"),
        json!(2.5),
        json!(-1),
        json!(4294967296u64),
    ] {
        let bad = json!({"workspace":request["workspace"],"revision":request["revision"],"action":"fade","fade_days":days});
        assert!(f.call(SET, bad).is_err());
    }
    let id = request["id"].as_str().unwrap();
    for args in [
        &[id][..],
        &["--mode", "pinned"],
        &[id, "--mode", "other"],
        &[id, "--mode", "auto", "--fade-days", "0"],
        &["--revision", "old"],
        &["--fade-days", "0", "--updated-at", "2020-01-01T00:00:00Z"],
        &["--fade-days", "-1"],
    ] {
        assert!(cli(&f, args).is_err(), "{args:?}");
    }
    assert_eq!(f.call(LIST, json!({})).unwrap(), before);
}

#[tokio::test]
async fn damaged_review_keeps_the_original_notes_visible_without_a_writable_policy() {
    let f = Fixture::new();
    let before = initial(&f);
    let path = f.runtime().project_memory.home().join("organization.json");
    std::fs::write(path, b"{").unwrap();
    let fallback = f.call(LIST, json!({})).unwrap();
    assert_eq!(fallback["entries"], before["entries"]);
    assert_eq!(fallback["recall_policy_unavailable"], true);
    assert!(fallback.get("recall_policy").is_none());
    assert!(f.call(SET, change(&before, "pinned")).is_err());
    assert!(cli(&f, &["--json"]).is_err());
}

#[tokio::test]
async fn switching_off_injection_preserves_policy_controls_and_explicit_search() {
    let f = Fixture::new();
    let before = initial(&f);
    let rt = f.runtime();
    rt.settings.write().memory_inject = false;
    let saved = f.call(SET, change(&before, "pinned")).unwrap();
    assert_eq!(saved["inject"], false);
    assert_eq!(saved["recall_policy"]["items"][0]["mode"], "pinned");
    let preview = f
        .call(
            "projectMemory/previewRecall",
            json!({"workspace":rt.workspace_root,"query":"退款政策"}),
        )
        .unwrap();
    assert_eq!(preview["enabled"], false);
    assert_eq!(preview["items"], json!([]));
    let id = before["entries"][0]["id"].as_str().unwrap();
    cli(&f, &[id, "--mode", "search_only"]).unwrap();
    assert_eq!(rt.project_memory.search("退款政策").unwrap()[0].id, id);
    assert_eq!(
        f.call(LIST, json!({})).unwrap()["recall_policy"]["items"][0]["mode"],
        "search_only"
    );
}
