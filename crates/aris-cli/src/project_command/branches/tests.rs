use super::*;
use crate::project_command::{write_history, MemoryCmd};
use crate::{Cli, Commands};
use aris_core::project_memory::Entry;
use clap::Parser;
use serde_json::json;

fn fixture() -> (tempfile::TempDir, ProjectMemory) {
    let root = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&root.path().join("outer"), root.path()).unwrap();
    (root, store)
}

fn parse(args: &[&str]) -> Result<MemoryCmd> {
    let cli = Cli::try_parse_from(["aris", "memory"].into_iter().chain(args.iter().copied()))?;
    let Some(Commands::Memory { action }) = cli.command else {
        anyhow::bail!("memory command")
    };
    Ok(action)
}

fn run(store: &ProjectMemory, args: &[&str]) -> Result<String> {
    let MemoryCmd::Branch(command) = parse(&[&["branch"][..], args].concat())? else {
        anyhow::bail!("branch command")
    };
    let mut out = vec![];
    command.run(store, &mut out)?;
    Ok(String::from_utf8(out)?)
}

fn data(store: &ProjectMemory, args: &[&str]) -> Value {
    let reply = run(store, &[args, &["--json"]].concat()).unwrap();
    serde_json::from_str(&reply).unwrap()
}

fn submit(store: &ProjectMemory, note: &Entry, name: &str, body: &str, flags: &[&str]) {
    let mut args = vec!["propose", note.id.as_str(), name, note.title.as_str(), body];
    args.extend_from_slice(flags);
    let MemoryCmd::Propose(command) = parse(&args).unwrap() else {
        panic!("propose")
    };
    command
        .run(store, |_| Ok(note.updated_at.to_rfc3339()))
        .unwrap();
}

#[test]
fn branch_cli_previews_one_or_many_drafts_per_note_and_publishes_one_batch() {
    let (_root, store) = fixture();
    let date = store.save("结算", "签约日\n美元", None).unwrap();
    let color = store.save("品牌色", "蓝色", None).unwrap();
    let flags = ["--branch", "发布"];
    submit(&store, &date, "日期", "到账日\n美元", &flags);
    submit(&store, &date, "币种", "签约日\n人民币", &flags);
    submit(&store, &color, "设计", "天青色", &flags);
    submit(&store, &color, "候选", "黑色", &[]);
    assert_eq!(
        data(&store, &["list"]),
        json!([{"name":"发布","count":2,"proposals":3,"deleted":0}])
    );
    assert!(run(&store, &["list"])
        .unwrap()
        .contains("发布  2 条记忆 · 3 份方案"));
    let plan = data(&store, &["preview", "发布"]);
    let guard = plan["guard"].as_str().unwrap();
    let text = run(&store, &["merge", "发布"]).unwrap();
    assert!(
        text.contains(guard) && text.contains("到账日\n人民币") && !text.contains("黑色"),
        "{text}"
    );
    assert_eq!(data(&store, &["merge", "发布", "--guard", guard]), plan);
    assert!(run(&store, &["merge", "发布", "--yes"]).is_err());
    assert!(run(&store, &["merge", "发布", "--guard", "stale", "--yes"]).is_err());
    assert_eq!(store.history(None).unwrap().len(), 2);
    let receipt = data(&store, &["merge", "发布", "--guard", guard, "--yes"]);
    assert_eq!(receipt["name"], "发布");
    assert_eq!(receipt["entries"].as_array().unwrap().len(), 2);
    let batch = receipt["batch"].as_str().unwrap();
    assert!(!batch.is_empty());
    for (id, expected) in [(&date.id, "到账日\n人民币"), (&color.id, "天青色")] {
        let history = store.history(Some(id)).unwrap();
        assert_eq!(history[0].entry.content, expected);
        assert_eq!(history[0].actor.via, "cli");
        let mut out = Vec::new();
        write_history(&mut out, &history).unwrap();
        let trace = String::from_utf8(out).unwrap();
        assert!(
            trace.contains(&format!("方案分支  发布 · 合并批次 ID  {batch}")),
            "{trace}"
        );
    }
    assert_eq!(
        store.proposals(&color.id).unwrap().proposals[0].name,
        "候选"
    );
    assert_eq!(data(&store, &["list"]), json!([]));
}

#[test]
fn manual_resolution_requires_the_complete_branch_and_never_selects_a_conflict_implicitly() {
    let (root, store) = fixture();
    let note = store.save("价格", "原价", None).unwrap();
    let other = store.save("颜色", "蓝", None).unwrap();
    let flags = ["--branch", "活动"];
    submit(&store, &note, "折扣", "九折", &flags);
    submit(&store, &note, "立减", "减一元", &flags);
    submit(&store, &other, "主题", "天青色", &flags);
    let plan = data(&store, &["preview", "活动"]);
    let guard = plan["guard"].as_str().unwrap();
    let text = run(&store, &["preview", "活动"]).unwrap();
    assert!(
        text.contains("--resolutions") && text.contains("九折") && text.contains("减一元"),
        "{text}"
    );
    let before = store.history(None).unwrap();
    let path = root.path().join("确认稿.json");
    let file = path.to_str().unwrap();
    let args = [
        "merge",
        "活动",
        "--guard",
        guard,
        "--yes",
        "--resolutions",
        file,
    ];
    assert!(run(&store, &args[..5]).is_err());
    let a = json!({"id":note.id,"title":"活动价","content":"满十元减一元"});
    let b = json!({"id":other.id,"title":"颜色","content":"天青色"});
    for invalid in [
        json!([a]),
        json!([a, a]),
        json!([a, [other.id, "颜色", "白色"]]),
        json!([a,{"id":other.id,"title":"颜色","content":"白色","ignored":true}]),
        json!([a,{"id":other.id,"title":"颜色","content":"蓝"}]),
    ] {
        fs::write(&path, invalid.to_string()).unwrap();
        assert!(run(&store, &args).is_err());
        assert_eq!(store.history(None).unwrap(), before);
    }
    fs::write(&path, format!("\u{feff}{}", json!([a, b]))).unwrap();
    let commit = data(&store, &args);
    assert_eq!(commit["entries"].as_array().unwrap().len(), 2);
    assert_eq!(
        store.history(Some(&note.id)).unwrap()[0].entry.content,
        "满十元减一元"
    );
}

#[test]
fn omission_keeps_the_last_branch_and_empty_string_moves_the_draft_out() {
    let (_root, store) = fixture();
    let note = store.save("品牌色", "蓝色", None).unwrap();
    submit(&store, &note, "稿件", "天青色", &["--branch", "发布"]);
    let draft = store.proposals(&note.id).unwrap().proposals.remove(0);
    submit(
        &store,
        &note,
        "稿件",
        "湖蓝色",
        &["--proposal-id", &draft.id, "--version", "1"],
    );
    let current = store.proposals(&note.id).unwrap();
    assert_eq!(current.proposals[0].branch.as_deref(), Some("发布"));
    let mut out = vec![];
    crate::project_command::proposals::write_view(&mut out, &current, false).unwrap();
    let log = String::from_utf8(out).unwrap();
    assert!(log.contains("所属分支  发布") && log.contains("投稿时分支  发布"));
    submit(
        &store,
        &note,
        "稿件",
        "湖蓝色",
        &["--proposal-id", &draft.id, "--version", "2", "--branch", ""],
    );
    assert_eq!(data(&store, &["list"]), json!([]));
    let history = store.proposals(&note.id).unwrap().proposals.remove(0);
    assert_eq!(history.versions.len(), 3);
    assert!(history.branch.is_none() && history.versions[0].branch.is_none());
    assert_eq!(history.versions[1].branch.as_deref(), Some("发布"));
    assert_eq!(store.list().unwrap(), vec![note]);
}
