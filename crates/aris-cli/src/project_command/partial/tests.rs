use super::*;
use crate::{
    project_command::{show_history, MemoryCmd},
    Cli, Commands,
};
use aris_core::project_memory::{Entry, RecallChange, RecallMode};
use clap::Parser;
use serde_json::Value;

fn note(store: &ProjectMemory) -> Entry {
    let old = store
        .save("旧标题", "定价 10\n渠道保留\n示例甲", None)
        .unwrap();
    store
        .save(
            "新标题",
            "定价 20\n渠道保留\n示例乙",
            Some((&old.id, &old.updated_at.to_rfc3339())),
        )
        .unwrap()
}

fn parse(id: &str, flags: &[&str]) -> Result<Options> {
    let cli = Cli::try_parse_from(
        ["aris", "memory", "rollback", id, "1"]
            .into_iter()
            .chain(flags.iter().copied()),
    )?;
    let Some(Commands::Memory {
        action: MemoryCmd::Rollback { partial, .. },
    }) = cli.command
    else {
        panic!("unexpected command")
    };
    Ok(partial)
}

fn run(store: &ProjectMemory, id: &str, flags: &[&str]) -> Result<String> {
    let options = parse(id, flags)?;
    let mut out = Vec::new();
    let stamp = store
        .list()?
        .into_iter()
        .find(|e| e.id == id)
        .unwrap()
        .updated_at
        .to_rfc3339();
    options.run(store, id, 1, &stamp, &mut out)?;
    Ok(String::from_utf8(out)?)
}

#[test]
fn preview_is_read_only_and_selected_changes_and_policy_are_explained() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&dir.path().join("profile"), dir.path()).unwrap();
    let current = note(&store);
    let id = current.id.as_str();
    let (_, _, policy) = store.policy_snapshot().unwrap();
    store
        .set_recall_policy(
            &policy.revision,
            RecallChange::Mode {
                id: id.into(),
                updated_at: current.updated_at,
                mode: RecallMode::Pinned,
            },
        )
        .unwrap();
    let before = store.history(Some(id)).unwrap();
    let raw: Value =
        serde_json::from_str(&run(&store, id, &["--preview", "--json"]).unwrap()).unwrap();
    let digest = raw["digest"].as_str().unwrap();
    assert_eq!(raw["id"], id);
    assert_eq!(raw["base_version"], 2);
    assert_eq!(raw["version"], 1);
    let text = run(&store, id, &["--preview"]).unwrap();
    for field in [
        digest,
        "旧标题",
        "新标题",
        "--title",
        "--part 1",
        "--part 2",
        "定价",
        "示例乙",
        "示例甲",
    ] {
        assert!(text.contains(field), "{text}");
    }
    assert_eq!(store.history(Some(id)).unwrap(), before);
    let result = run(&store, id, &["--title", "--part", "2", "--digest", digest]).unwrap();
    assert!(result.contains("标题和正文第 2 段") && result.contains("--mode pinned"));
    let rows = store.history(Some(id)).unwrap();
    let head = &rows[0];
    assert_eq!(head.actor.via, "cli");
    assert_eq!(head.action, "edited");
    assert_eq!(head.entry.title, "旧标题");
    assert_eq!(head.entry.content, "定价 20\n渠道保留\n示例甲");
    assert_eq!(head.restored_from, None);
    let mut out = Vec::new();
    show_history(
        &store,
        Some(id),
        Default::default(),
        false,
        &mut out,
        Vec::new(),
    )
    .unwrap();
    let timeline = String::from_utf8(out).unwrap();
    assert!(
        timeline.contains("局部回滚")
            && timeline.contains("以 v2 为基础，从 v1 恢复标题和正文第 2 段")
    );
    assert!(!timeline.contains("回滚至 v1"));
}

#[test]
fn partial_flags_cannot_silently_restore_the_whole_note() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&dir.path().join("profile"), dir.path()).unwrap();
    let current = note(&store);
    let id = current.id.as_str();
    let preview = store
        .preview_partial(id, 1, &current.updated_at.to_rfc3339())
        .unwrap();
    let digest = preview.digest.as_str();
    let all = parse(
        id,
        &[
            "--digest", digest, "--part", "2,3", "--part", "1", "--title",
        ],
    )
    .unwrap();
    assert_eq!(all.part, [2, 3, 1]);
    for flags in [
        &["--json"][..],
        &["--part", "1"],
        &["--title"],
        &["--digest", digest],
        &["--digest", digest, "--part", "0"],
        &["--digest", digest, "--part", "1,1"],
        &["--digest", digest, "--part", "2,"],
        &["--digest", digest, "--part", "3"],
        &["--digest", digest, "--title", "--json"],
        &["--preview", "--digest", digest, "--title"],
        &["--preview", "--part", "1"],
        &["--digest", "wrong", "--title"],
    ] {
        assert!(run(&store, id, flags).is_err(), "{flags:?}");
    }
    assert_eq!(store.history(Some(id)).unwrap().len(), 2);
    assert!(parse(id, &[]).unwrap().full());
    let msg = run(&store, id, &[]).unwrap();
    assert!(msg.contains("回滚至 v1"));
    let head = &store.history(Some(id)).unwrap()[0];
    assert_eq!(head.restored_from, Some(1));
    assert!(head.partial_restore.is_none());
}

#[test]
fn a_new_live_timestamp_must_not_refresh_the_digest_from_an_old_preview() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectMemory::open(&dir.path().join("profile"), dir.path()).unwrap();
    let current = note(&store);
    let id = current.id.as_str();
    let old = store
        .preview_partial(id, 1, &current.updated_at.to_rfc3339())
        .unwrap();
    let newer = store
        .save(
            "并发修改",
            "应保留",
            Some((id, &current.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(run(&store, id, &["--digest", &old.digest, "--title"]).is_err());
    assert_eq!(store.list().unwrap(), [newer]);
    assert_eq!(store.history(Some(id)).unwrap().len(), 3);
}
