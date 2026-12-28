use super::*;
use crate::project_command::{show_history, MemoryCmd};
use crate::{Cli, Commands};
use aris_core::project_memory::Actor;
use clap::Parser;
use serde_json::{json, Value};

fn parse(args: &[&str]) -> Result<MemoryCmd> {
    let cli = Cli::try_parse_from(["aris", "memory"].into_iter().chain(args.iter().copied()))?;
    match cli.command {
        Some(Commands::Memory { action }) => Ok(action),
        _ => anyhow::bail!("expected a memory command"),
    }
}

fn run(store: &ProjectMemory, args: &[&str]) -> Result<(String, String)> {
    let (mut out, mut warnings) = (Vec::new(), Vec::new());
    match parse(args)? {
        MemoryCmd::History { id, filter, json } => {
            show_history(store, id.as_deref(), filter, json, &mut out, &mut warnings)?;
        }
        MemoryCmd::Label(edit) => edit.run(store, &mut out)?,
        _ => anyhow::bail!("expected history or label"),
    }
    Ok((String::from_utf8(out)?, String::from_utf8(warnings)?))
}

fn output(store: &ProjectMemory, args: &[&str]) -> Value {
    let (text, warnings) = run(store, &[args, &["--json"]].concat()).unwrap();
    assert!(warnings.is_empty(), "{warnings}");
    serde_json::from_str(&text).unwrap()
}

#[test]
fn validates_version_and_repeated_label_arguments() {
    assert!(parse(&["label", "item", "0"]).is_err());
    assert!(parse(&["label", "item", "1", "--add", "  "]).is_err());
    assert!(parse(&["label", "item", "1", "--remove", "a\nb"]).is_err());
    for cmd in ["history", "timeline"] {
        assert!(parse(&[cmd, "--label", " "]).is_err());
        assert!(parse(&[cmd, "item", "--labeled", "--json"]).is_ok());
    }
}

#[test]
fn edits_an_old_version_without_editing_the_note_or_inheriting_labels() {
    let root = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&root.path().join("home"), root.path()).unwrap();
    let original = store.save("口径", "原文", None).unwrap();
    let id = original.id.as_str();
    let head = store
        .save(
            "口径",
            "新版",
            Some((id, &original.updated_at.to_rfc3339())),
        )
        .unwrap();
    let before = store.history(Some(id)).unwrap();
    let initial = output(&store, &["label", id, "1"]);
    assert_eq!(initial["id"], id);
    assert_eq!(initial["version"], 1);
    assert_eq!(initial["updated_at"], json!(original.updated_at));
    assert_eq!(initial["labels"], json!([]));
    let added = output(
        &store,
        &[
            "label",
            id,
            "1",
            "--add",
            " A ",
            "--add",
            "a",
            "--add",
            "A",
            "--add",
            "已发布",
        ],
    );
    assert_eq!(added["labels"], json!(["A", "a", "已发布"]));
    let changed = output(
        &store,
        &[
            "label",
            id,
            "1",
            "--remove",
            "A",
            "--add",
            "最终 稿",
            "--remove",
            "已发布",
        ],
    );
    assert_eq!(changed["labels"], json!(["a", "最终 稿"]));
    assert!(run(&store, &["label", id, "1", "--add", "X", "--remove", " X "]).is_err());
    assert_eq!(output(&store, &["label", id, "1"]), changed);
    assert!(run(&store, &["label", id, "1"])
        .unwrap()
        .0
        .contains("a · 最终 稿"));
    assert_eq!(output(&store, &["label", id, "2"])["labels"], json!([]));
    assert_eq!(store.history(Some(id)).unwrap(), before);
    store.delete(id, &head.updated_at.to_rfc3339()).unwrap();
    assert!(run(&store, &["label", id, "3", "--add", "删除记录"]).is_err());
    assert!(run(&store, &["label", id, "4", "--add", "未来版本"]).is_err());
    let cleared = output(
        &store,
        &["label", id, "1", "--remove", "a", "--remove", "最终 稿"],
    );
    assert_eq!(cleared["labels"], json!([]));
    assert_eq!(output(&store, &["timeline", "--labeled"]), json!([]));
}

#[test]
fn filtering_hides_unmatched_rows_but_keeps_the_diff_and_original_author() {
    let root = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&root.path().join("home"), root.path()).unwrap();
    let mut writer = Actor::agent();
    writer.agent_name = Some("投放分析师".into());
    let original = store.save_as("口径", "按点击", None, writer).unwrap();
    let id = original.id.as_str();
    let other = store.save("另一个指标", "按收入", None).unwrap();
    let changed = store
        .save(
            "新版口径",
            "按转化",
            Some((id, &original.updated_at.to_rfc3339())),
        )
        .unwrap();
    store
        .rollback(id, 1, &changed.updated_at.to_rfc3339(), Actor::user("cli"))
        .unwrap();
    run(&store, &["label", id, "3", "--add", "Final"]).unwrap();
    run(&store, &["label", &other.id, "1", "--add", "Final2"]).unwrap();
    let (text, _) = run(&store, &["timeline", "--label", " Final "]).unwrap();
    for expected in [
        "v3  回滚至 v1",
        "标签    Final",
        "正文来源  v1",
        "投放分析师",
        "原标题  新版口径",
        "修改前\n按转化\n修改后\n按点击",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(!text.contains("另一个指标"));
    assert!(!text.contains("v2  修改"));
    assert_eq!(output(&store, &["history", "--label", "final"]), json!([]));
    assert_eq!(
        output(&store, &["history", "--labeled"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let selected = output(&store, &["timeline", id, "--labeled"]);
    assert_eq!(selected, output(&store, &["history", "--label", "Final"]));
    assert_eq!(selected[0]["labels"], json!(["Final"]));
    let decoded: Vec<Revision> = serde_json::from_value(selected).unwrap();
    assert_eq!(decoded.as_slice(), &store.history(Some(id)).unwrap()[..1]);
}

#[test]
fn broken_labels_keep_history_readable_without_matching_or_overwriting_the_damaged_note() {
    let root = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&root.path().join("home"), root.path()).unwrap();
    let a = store.save("受损标签", "正文仍在", None).unwrap();
    run(&store, &["label", &a.id, "1", "--add", "复核"]).unwrap();
    let damaged = std::fs::read_dir(store.home().join("versions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with(".labels.json"))
        .unwrap();
    std::fs::write(&damaged, b"invalid").unwrap();
    let b = store.save("正常标签", "可见正文", None).unwrap();
    run(&store, &["label", &b.id, "1", "--add", "复核"]).unwrap();
    let (all, warning) = run(&store, &["timeline", "--json"]).unwrap();
    assert!(warning.contains("1 条记忆的版本标签"));
    let rows: Vec<Value> = serde_json::from_str(&all).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|r| r["entry"]["id"] == a.id && r["labels_unavailable"] == true));
    let (visible, warning) = run(&store, &["history", "--label", "复核"]).unwrap();
    assert!(!warning.is_empty());
    assert!(visible.contains("可见正文") && !visible.contains("正文仍在"));
    assert!(run(&store, &["label", &a.id, "1", "--remove", "复核"]).is_err());
    assert_eq!(std::fs::read(&damaged).unwrap().as_slice(), b"invalid");
}
