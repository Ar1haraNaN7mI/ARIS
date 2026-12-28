use super::*;
use crate::project_command::{write_history, MemoryCmd};
use crate::{Cli, Commands};
use clap::Parser;
use serde_json::{json, Value};

fn run(store: &ProjectMemory, args: &[&str]) -> Result<String> {
    let cli = Cli::try_parse_from(
        ["aris", "memory", "milestone"]
            .into_iter()
            .chain(args.iter().copied()),
    )?;
    let Some(Commands::Memory {
        action: MemoryCmd::Milestone(cmd),
    }) = cli.command
    else {
        anyhow::bail!("expected milestone command")
    };
    let mut out = Vec::new();
    cmd.run(store, &mut out)?;
    Ok(String::from_utf8(out)?)
}

fn data(store: &ProjectMemory, args: &[&str]) -> Value {
    serde_json::from_str(&run(store, &[args, &["--json"]].concat()).unwrap()).unwrap()
}

fn fixture() -> (tempfile::TempDir, ProjectMemory) {
    let root = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&root.path().join("home"), root.path()).unwrap();
    (root, store)
}

#[test]
fn create_requires_a_nonempty_exact_live_selection_and_defaults_to_all() {
    let (_root, store) = fixture();
    assert!(run(&store, &["create", "空快照"]).is_err());
    let one = store.save("甲", "正文一", None).unwrap();
    let two = store.save("乙", "正文二", None).unwrap();
    let deleted = store.save("丙", "正文三", None).unwrap();
    store
        .delete(&deleted.id, &deleted.updated_at.to_rfc3339())
        .unwrap();
    for wrong in ["", one.id.as_str(), &deleted.id, &two.id[..8]] {
        assert!(run(&store, &["create", "误选", "--id", &one.id, "--id", wrong]).is_err());
    }
    assert!(run(&store, &["create", "漏填", "--id"]).is_err());
    assert_eq!(data(&store, &["list"]), json!([]));
    let all = data(&store, &["create", "全部"]);
    assert_eq!(all["count"], 2);
    let single = data(&store, &["create", "指定一条", "--id", &two.id]);
    assert_eq!(single["count"], 1);
    let preview = data(&store, &["preview", single["id"].as_str().unwrap()]);
    assert_eq!(preview["items"][0]["target"]["id"], two.id);
    assert_eq!(preview["items"][0]["status"], "unchanged");
    let list = run(&store, &["list"]).unwrap();
    assert!(list.contains("全部") && list.contains("指定一条"));
    assert!(!list.contains("正文"));
}

#[test]
fn an_unguarded_restore_only_previews_and_a_batch_records_one_shared_identity() {
    let (_root, store) = fixture();
    let one = store.save("原口径", "按日期\n按地区", None).unwrap();
    let two = store.save("主题色", "天青色", None).unwrap();
    let untouched = store.save("页脚", "保持不变", None).unwrap();
    let snapshot = data(
        &store,
        &["create", "发布前", "--id", &one.id, "--id", &two.id],
    );
    let id = snapshot["id"].as_str().unwrap();
    let edit = store
        .save(
            "新口径",
            "含退单",
            Some((&one.id, &one.updated_at.to_rfc3339())),
        )
        .unwrap();
    store.delete(&two.id, &two.updated_at.to_rfc3339()).unwrap();
    let before = store.history(None).unwrap();
    let preview = data(&store, &["preview", id]);
    assert_eq!(preview, data(&store, &["restore", id]));
    assert_eq!(preview["restorable"], true);
    let guard = preview["guard"].as_str().unwrap();
    let text = run(&store, &["restore", id]).unwrap();
    for expected in [
        "原口径",
        "新口径",
        "  │ 含退单",
        "  │ 按日期\n  │ 按地区",
        "已删除",
        "天青色",
        guard,
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(run(&store, &["restore", id, "--guard", ""]).is_err());
    assert!(run(
        &store,
        &["restore", id, "--guard", &guard[..guard.len() - 1]]
    )
    .is_err());
    assert_eq!(store.history(None).unwrap(), before);
    let receipt = data(&store, &["restore", id, "--guard", guard]);
    assert_eq!(receipt["id"], id);
    assert_eq!(receipt["restored"].as_array().unwrap().len(), 2);
    let a = store.history(Some(&one.id)).unwrap();
    let b = store.history(Some(&two.id)).unwrap();
    assert_eq!(a[0].entry.content, one.content);
    assert_eq!(a[1].entry, edit);
    assert_eq!(b[0].entry.content, two.content);
    assert_eq!(a[0].actor.via, "cli");
    let mark = a[0].milestone.as_ref().unwrap();
    assert_eq!(mark.id, id);
    assert!(!mark.batch.is_empty());
    assert_eq!(b[0].milestone.as_ref().unwrap().batch, mark.batch);
    assert_eq!(store.history(Some(&untouched.id)).unwrap().len(), 1);
    let mut history = Vec::new();
    write_history(&mut history, &a).unwrap();
    let history = String::from_utf8(history).unwrap();
    assert!(history.contains(&format!("快照 ID  {id} · 恢复批次 ID  {}", mark.batch)));
}

#[test]
fn stale_preview_cannot_overwrite_a_new_edit_or_reuse_another_projects_snapshot() {
    let (_root, store) = fixture();
    let (_other_root, other) = fixture();
    let one = store.save("指标", "按点击", None).unwrap();
    let snapshot = data(&store, &["create", "月初"]);
    let id = snapshot["id"].as_str().unwrap();
    let edit = store
        .save(
            "指标",
            "按转化",
            Some((&one.id, &one.updated_at.to_rfc3339())),
        )
        .unwrap();
    let preview = data(&store, &["preview", id]);
    let guard = preview["guard"].as_str().unwrap();
    let current = store
        .save(
            "指标",
            "按成交",
            Some((&edit.id, &edit.updated_at.to_rfc3339())),
        )
        .unwrap();
    for project in [&store, &other] {
        assert!(run(project, &["restore", id, "--guard", guard]).is_err());
    }
    assert_eq!(store.list().unwrap(), vec![current]);
    assert_eq!(data(&other, &["list"]), json!([]));
}

#[test]
fn blocked_preview_offers_no_restore_command_and_removal_keeps_history() {
    let (_root, store) = fixture();
    let one = store.save("占用", "之前", None).unwrap();
    let snapshot = data(&store, &["create", "原版"]);
    let id = snapshot["id"].as_str().unwrap();
    store.delete(&one.id, &one.updated_at.to_rfc3339()).unwrap();
    store.save("占用", "已被另一条记忆使用", None).unwrap();
    let before = store.history(None).unwrap();
    let text = run(&store, &["preview", id]).unwrap();
    assert!(text.contains("冲突") && !text.contains("--guard"), "{text}");
    assert!(run(&store, &["remove", id]).is_err());
    assert_eq!(data(&store, &["list"]), json!([snapshot]));
    assert_eq!(
        data(&store, &["remove", id, "--yes"]),
        json!({"id":id, "removed":true})
    );
    assert_eq!(data(&store, &["list"]), json!([]));
    assert_eq!(store.history(None).unwrap(), before);
}

#[test]
fn suggestions_stay_separate_from_snapshots_and_require_explicit_decisions() {
    let (_root, store) = fixture();
    let entry = store.save("说明", "第一版", None).unwrap();
    let snapshot = data(&store, &["create", "已保存"]);
    let id = snapshot["id"].as_str().unwrap();
    store
        .save(
            "说明",
            "第二版",
            Some((&entry.id, &entry.updated_at.to_rfc3339())),
        )
        .unwrap();
    let before = store.history(None).unwrap();
    let preview = data(&store, &["preview", id]);
    let guard = preview["guard"].as_str().unwrap();
    assert_eq!(data(&store, &["suggestions"]), json!([]));
    assert!(run(&store, &["suggestions"]).unwrap().contains("暂无"));
    assert!(run(&store, &["inspect", id]).is_err());
    assert!(run(&store, &["accept", id, "--name", "副本"]).is_err());
    assert!(run(&store, &["accept", id, "--guard", guard]).is_err());
    assert!(run(&store, &["accept", id, "--guard", guard, "--name", "副本"]).is_err());
    assert!(run(&store, &["dismiss", id])
        .unwrap_err()
        .to_string()
        .contains("--yes"));
    assert!(run(&store, &["dismiss", id, "--yes"]).is_err());
    assert_eq!(data(&store, &["list"]), json!([snapshot]));
    assert_eq!(store.history(None).unwrap(), before);
}

#[test]
fn suggestion_previews_offer_capture_even_when_unchanged_or_conflicting_but_never_restore() {
    let (_root, store) = fixture();
    let note = store.save("主题色", "复盘时的天青色", None).unwrap();
    let snapshot = data(&store, &["create", "留档"]);
    let id = snapshot["id"].as_str().unwrap();
    // Exercise the shared renderer with a real version preview in each state.
    // No reviewer files are created or modified.
    let inspect = |expected: &str, available: bool| {
        let preview = store.preview_milestone(id).unwrap();
        assert_eq!(preview.items[0].status, expected);
        let mut out = Vec::new();
        write_preview(&mut out, &preview, PreviewKind::Suggestion).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            !text.contains("milestone restore") && !text.contains("恢复预览"),
            "{text}"
        );
        assert_eq!(text.contains("复盘时的天青色"), available, "{text}");
        assert_eq!(text.contains("milestone accept"), available, "{text}");
        assert_eq!(text.contains(&preview.guard), available, "{text}");
        assert!(text.contains("milestone dismiss"), "{text}");
    };
    inspect("unchanged", true);
    let edited = store
        .save(
            "主题色",
            "新的品牌色",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    inspect("changed", true);
    store
        .delete(&note.id, &edited.updated_at.to_rfc3339())
        .unwrap();
    inspect("deleted", true);
    store.save("主题色", "另一条记忆", None).unwrap();
    inspect("conflict", true);
    let deleted = store.history(Some(&note.id)).unwrap();
    store
        .purge(&note.id, &deleted[0].entry.updated_at.to_rfc3339())
        .unwrap();
    inspect("unavailable", false);
}
