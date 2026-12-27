use super::*;
use crate::project_command::{run_memory, write_history, MemoryCmd};
use crate::{Cli, Commands};
use clap::Parser;
use serde_json::Value;
use std::path::Path;

fn parse(args: &[&str]) -> Result<MemoryCmd> {
    let cli = Cli::try_parse_from(["aris", "memory"].into_iter().chain(args.iter().copied()))?;
    match cli.command {
        Some(Commands::Memory { action }) => Ok(action),
        _ => anyhow::bail!("expected a memory command"),
    }
}

fn run(root: &Path, args: &[&str]) -> Result<()> {
    run_memory(&root.join("outer"), root, root, parse(args)?)
}

#[test]
fn require_both_revision_arguments_and_positive_versions() {
    let draft = ["propose", "id", "name", "title", "body"];
    for extra in [
        &["--proposal-id", "p"][..],
        &["--version", "1"][..],
        &["--proposal-id", "p", "--version", "0"][..],
    ] {
        assert!(parse(&[&draft[..], extra].concat()).is_err());
    }
    assert!(parse(&["discard-proposal", "id", "p", "0", "--yes"]).is_err());
    assert!(parse(&["merge-proposal", "id", "p", "1", "--yes"]).is_err());
    assert!(parse(&["merge-proposal", "id", "p", "1", "--updated-at", "bad"]).is_err());
    assert!(matches!(parse(&["proposals", "note", "--json"]).unwrap(),
        MemoryCmd::Proposals { id, proposal_id: None, json:true } if id == "note"));
    assert!(
        matches!(parse(&["proposals", "note", "--proposal-id", "p", "--json"]).unwrap(),
        MemoryCmd::Proposals { id, proposal_id: Some(key), json:true } if id == "note" && key == "p")
    );
}

#[test]
fn unreadable_sibling_does_not_block_single_proposal_review_preview_or_merge() {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = ProjectMemory::open(&root.join("outer"), root).unwrap();
    let base = store.save("原题", "原文", None).unwrap();
    let id = base.id.as_str();
    let run = |args: &[&str]| run(root, args);
    run(&["propose", id, "官网", "原题", "新版正文"]).unwrap();
    let good = store.proposals(id).unwrap().proposals[0].id.clone();
    run(&["propose", id, "移动端", "原题", "移动版简述"]).unwrap();
    let all = store.proposals(id).unwrap();
    let bad = &all.proposals.iter().find(|p| p.id != good).unwrap().id;
    let digest = Sha256::digest(bad.as_bytes());
    let path = store
        .home()
        .join("proposals")
        .join(format!("{digest:x}.jsonl"));
    std::fs::write(&path, b"broken").unwrap();

    let error = run(&["proposals", id, "--json"]).unwrap_err().to_string();
    for hint in ["无法完整读取方案列表", "aris memory inbox", "--proposal-id"] {
        assert!(error.contains(hint), "{error}");
    }
    assert!(run(&["proposals", id, "--proposal-id", bad]).is_err());
    run(&["proposals", id, "--proposal-id", &good, "--json"]).unwrap();
    let view = load_view(&store, id, Some(&good)).unwrap();
    assert_eq!(view.proposals.len(), 1);
    assert_eq!(view.proposals[0].id, good);
    let stamp = base.updated_at.to_rfc3339();
    let mut args = vec!["merge-proposal", id, &good, "1", "--updated-at", &stamp];
    run(&args).unwrap();
    assert_eq!(store.list().unwrap(), [base.clone()]);
    args.push("--yes");
    run(&args).unwrap();
    assert_eq!(store.list().unwrap()[0].content, "新版正文");
    let history = store.history(Some(id)).unwrap();
    assert_eq!(history[0].proposal.as_ref().unwrap().id, good);
    assert_eq!(store.proposal_counts().unwrap()[id], 1);
    assert_eq!(std::fs::read(path).unwrap(), b"broken");
}

#[test]
fn compare_revisions_preview_then_merge_only_the_selected_proposal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = ProjectMemory::open(&root.join("outer"), root).unwrap();
    let base = store.save("原题", "原文", None).unwrap();
    let id = base.id.as_str();
    let initial_stamp = base.updated_at.to_rfc3339();
    let run = |args: &[&str]| run(root, args);
    run(&["propose", id, "官网", "备选标题", "原文"]).unwrap();
    let first = store.proposals(id).unwrap();
    let proposal = first.proposals[0].id.as_str();
    run(&["propose", id, "移动端", "移动版标题", "移动版简述"]).unwrap();
    let edit = [
        "propose",
        id,
        "官网",
        "新标题",
        "原文",
        "--proposal-id",
        proposal,
        "--version",
        "1",
    ];
    run(&edit).unwrap();
    assert!(run(&edit).is_err());
    assert_eq!(store.history(Some(id)).unwrap().len(), 1);
    let live = store
        .save("原题", "正式正文", Some((id, &initial_stamp)))
        .unwrap();
    assert!(run(&[
        "propose",
        id,
        "过期方案",
        "旧标题",
        "旧正文",
        "--updated-at",
        &initial_stamp,
    ])
    .is_err());
    let view = store.proposals(id).unwrap();
    let mut text = Vec::new();
    write_view(&mut text, &view, false).unwrap();
    let text = String::from_utf8(text).unwrap();
    for part in [
        "官网",
        "移动端",
        "基线 v1",
        "提交 v2",
        "提交 v1",
        "备选标题",
        "新标题",
        "命令行",
        "正式正文",
        "合并预览",
        proposal,
    ] {
        assert!(text.contains(part), "{part}");
    }
    let mut data = Vec::new();
    write_view(&mut data, &view, true).unwrap();
    let data: Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(data, serde_json::to_value(&view).unwrap());
    // The timestamp from JSON may end in Z instead of +00:00.
    let stamp = data["current"]["updated_at"].as_str().unwrap();
    let merge = |version: &str, time: &str, yes: bool| {
        let mut args = vec![
            "merge-proposal",
            id,
            proposal,
            version,
            "--updated-at",
            time,
        ];
        if yes {
            args.push("--yes");
        }
        run(&args)
    };
    assert!(merge("1", stamp, true)
        .unwrap_err()
        .to_string()
        .contains("方案版本已过期"));
    assert!(merge("2", &initial_stamp, true)
        .unwrap_err()
        .to_string()
        .contains("正式记忆已更新"));
    merge("2", stamp, false).unwrap();
    assert_eq!(store.list().unwrap(), vec![live]);
    assert_eq!(store.proposals(id).unwrap().proposals.len(), 2);
    merge("2", stamp, true).unwrap();
    assert!(merge("2", stamp, true).is_err());
    let after = store.proposals(id).unwrap();
    assert_eq!(after.current.title, "新标题");
    assert_eq!(after.current.content, "正式正文");
    assert_eq!(after.proposals.len(), 1);
    assert_eq!(after.proposals[0].name, "移动端");
    let history = store.history(Some(id)).unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[0].actor, Actor::user("cli"));
    let origin = history[0].proposal.as_ref().unwrap();
    assert_eq!(
        (origin.id.as_str(), origin.base_version, origin.version),
        (proposal, 1, 2)
    );
    assert_eq!(origin.author, Actor::user("cli"));
    assert_eq!(origin.creator, Actor::user("cli"));
    let mut out = Vec::new();
    write_history(&mut out, &history).unwrap();
    let out = String::from_utf8(out).unwrap();
    for part in [
        "合并方案  官网",
        "方案 v2",
        "基线 v1",
        "方案创建",
        "本次提交",
        proposal,
    ] {
        assert!(out.contains(part), "{part}");
    }
}

#[test]
fn resolve_title_and_body_explicitly_and_confirm_discard_at_the_current_head() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let store = ProjectMemory::open(&root.join("outer"), root).unwrap();
    let base = store.save("标题", "正文", None).unwrap();
    let id = base.id.as_str();
    let run = |args: &[&str]| run(root, args);
    let mut agent = Actor::agent();
    agent.via = "team".into();
    agent.session_id = Some("review-session".into());
    agent.agent_name = Some("交叉审阅员".into());
    let draft = store
        .propose(
            ProposalInput {
                id: id.into(),
                name: "候选".into(),
                title: "标题甲".into(),
                content: "正文甲".into(),
                updated_at: base.updated_at.to_rfc3339(),
                proposal_id: None,
                version: None,
            },
            agent.clone(),
        )
        .unwrap();
    let pid = draft.proposals[0].id.as_str();
    let current = store
        .save(
            "标题乙",
            "正文乙",
            Some((id, &base.updated_at.to_rfc3339())),
        )
        .unwrap();
    let stamp = current.updated_at.to_rfc3339();
    let mut preview = Vec::new();
    write_view(&mut preview, &store.proposals(id).unwrap(), false).unwrap();
    let preview = String::from_utf8(preview).unwrap();
    for part in [
        "交叉审阅员",
        "review-session",
        "标题冲突",
        "正文冲突",
        "--title",
        "--content",
        &stamp,
    ] {
        assert!(preview.contains(part), "{part}");
    }
    let merge = |extra: &[&str]| {
        let mut args = vec![
            "merge-proposal",
            id,
            pid,
            "1",
            "--updated-at",
            &stamp,
            "--yes",
        ];
        args.extend_from_slice(extra);
        run(&args)
    };
    let missing = merge(&[]).unwrap_err().to_string();
    assert!(missing.contains("--title") && missing.contains("--content"));
    assert!(merge(&["--title", "终稿"])
        .unwrap_err()
        .to_string()
        .contains("--content"));
    assert!(merge(&["--content", "终稿"])
        .unwrap_err()
        .to_string()
        .contains("--title"));
    assert_eq!(store.list().unwrap(), vec![current]);
    merge(&["--title", "正式标题", "--content", "共同确认的正文"]).unwrap();
    assert_eq!(store.list().unwrap()[0].content, "共同确认的正文");
    let history = store.history(Some(id)).unwrap();
    let origin = history[0].proposal.as_ref().unwrap();
    assert!(origin.adjusted);
    assert_eq!(history[0].actor, Actor::user("cli"));
    assert_eq!(origin.author, agent);
    assert_eq!(origin.versions[0].content, "正文甲");

    run(&["propose", id, "保留测试", "标题丙", "正文丙"]).unwrap();
    let next = store.proposals(id).unwrap();
    let other = next.proposals[0].id.as_str();
    run(&[
        "propose",
        id,
        "保留测试",
        "标题丁",
        "正文丁",
        "--proposal-id",
        other,
        "--version",
        "1",
    ])
    .unwrap();
    assert!(run(&["discard-proposal", id, other, "2"]).is_err());
    assert!(run(&["discard-proposal", id, other, "1", "--yes"]).is_err());
    assert_eq!(store.proposals(id).unwrap().proposals[0].versions.len(), 2);
    run(&["discard-proposal", id, other, "2", "--yes"]).unwrap();
    let final_view = store.proposals(id).unwrap();
    assert!(final_view.proposals.is_empty());
    assert_eq!(final_view.current, next.current);
}
