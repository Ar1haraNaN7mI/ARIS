use super::*;
use crate::{
    project_command::{write_history, MemoryCmd},
    Cli, Commands,
};
use aris_core::project_memory::{Entry, ProposalInput};
use clap::Parser;
use serde_json::{json, Value};

fn parse(args: &[&str]) -> Result<Merge> {
    let cli = Cli::try_parse_from(
        ["aris", "memory", "merge-proposals"]
            .into_iter()
            .chain(args.iter().copied()),
    )?;
    let Some(Commands::Memory {
        action: MemoryCmd::MergeProposals(cmd),
    }) = cli.command
    else {
        anyhow::bail!("expected merge-proposals")
    };
    Ok(cmd)
}

#[test]
fn require_multiple_pinned_heads_and_an_official_timestamp() {
    let stamp = "2026-01-01T00:00:00.123456789Z";
    for bad in [
        "b",
        "b:",
        ":2",
        "b:0",
        "b:-1",
        "b:1:2",
        "b:18446744073709551616",
    ] {
        assert!(
            parse(&["id", "a:1", bad, "--updated-at", stamp]).is_err(),
            "{bad}"
        );
    }
    assert!(parse(&["id", "a:1", "--updated-at", stamp]).is_err());
    assert!(parse(&["id", "a:1", "b:2"]).is_err());
    assert!(parse(&["id", "a:1", "b:2", "--updated-at", "bad"]).is_err());
    let cmd = parse(&["id", "a:1", "b:2", "c:13", "--updated-at", stamp]).unwrap();
    assert_eq!(cmd.picks.len(), 3);
    assert_eq!(cmd.picks[2].version, 13);
    assert_eq!(cmd.updated_at.timestamp_subsec_nanos(), 123456789);
    assert!(!cmd.yes);
}

struct Fixture {
    _dir: tempfile::TempDir,
    store: ProjectMemory,
    note: Entry,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectMemory::open(&dir.path().join("outer"), dir.path()).unwrap();
        let note = store.save("月报", "币种\n时间\n范围", None).unwrap();
        Self {
            _dir: dir,
            store,
            note,
        }
    }

    fn draft(&self, name: &str, title: &str, content: &str) -> String {
        let mut author = Actor::agent();
        author.via = "team".into();
        author.session_id = Some(format!("{name}-session"));
        author.agent_name = Some(format!("{name}主笔"));
        let view = self
            .store
            .propose(
                ProposalInput {
                    id: self.note.id.clone(),
                    updated_at: self.note.updated_at.to_rfc3339(),
                    name: name.into(),
                    title: title.into(),
                    content: content.into(),
                    proposal_id: None,
                    version: None,
                },
                author,
            )
            .unwrap();
        let draft = view.proposals.iter().find(|p| p.name == name).unwrap();
        format!("{}:1", draft.id)
    }

    fn run(&self, a: &str, b: &str, extra: &[&str]) -> Result<String> {
        let stamp = self.note.updated_at.to_rfc3339();
        let mut args = vec![self.note.id.as_str(), a, b, "--updated-at", &stamp];
        args.extend_from_slice(extra);
        let mut out = vec![];
        parse(&args)?.run(&self.store, &mut out)?;
        Ok(String::from_utf8(out)?)
    }
}

#[test]
fn preview_is_local_and_confirmation_keeps_both_authors_in_one_revision() {
    let f = Fixture::new();
    let a = f.draft("国内", "月报", "人民币\n时间\n范围");
    let b = f.draft("海外", "月报", "币种\n时间\n海外业务");
    let other = f.draft("财务", "月报", "币种\n自然月\n范围");
    let text = f.run(&a, &b, &[]).unwrap();
    for part in [&a[..], &b, "人民币\n时间\n海外业务", "尚未写入"] {
        assert!(text.contains(part), "{text}");
    }
    let view: Value = serde_json::from_str(&f.run(&a, &b, &["--json"]).unwrap()).unwrap();
    assert_eq!(view["resolved_content"], "人民币\n时间\n海外业务");
    assert_eq!(view["missing"], json!([]));
    assert_eq!(view["proposals"].as_array().unwrap().len(), 2);
    assert_eq!(f.store.list().unwrap(), [f.note.clone()]);
    let done: Value = serde_json::from_str(&f.run(&a, &b, &["--json", "--yes"]).unwrap()).unwrap();
    assert_eq!(done["entry"]["content"], view["resolved_content"]);
    assert_eq!(done["selection"]["picks"].as_array().unwrap().len(), 2);
    let remaining = f.store.proposals(&f.note.id).unwrap();
    assert_eq!(remaining.proposals.len(), 1);
    assert_eq!(format!("{}:1", remaining.proposals[0].id), other);
    let revisions = f.store.history(Some(&f.note.id)).unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0].actor, Actor::user("cli"));
    let mut bytes = vec![];
    write_history(&mut bytes, &revisions).unwrap();
    let history = String::from_utf8(bytes).unwrap();
    for part in ["国内主笔", "国内-session", "海外主笔", "海外-session"] {
        assert!(history.contains(part), "{history}");
    }
    assert_eq!(history.matches("查看方案各次原文").count(), 1);
    assert!(!history.contains("财务主笔"));
}

#[test]
fn conflicts_show_full_fragments_and_require_complete_fields() {
    let f = Fixture::new();
    let a = f.draft("国内", "国内月报", "币种\n北京时间\n范围");
    let b = f.draft("海外", "海外月报", "币种\n纽约时间\n范围");
    let text = f.run(&a, &b, &[]).unwrap();
    for part in [
        &a[..],
        &b,
        "标题冲突",
        "正文冲突",
        "国内月报",
        "海外月报",
        "币种",
        "北京时间",
        "纽约时间",
        "范围",
        "--title",
        "--content",
    ] {
        assert!(text.contains(part), "{text}");
    }
    let view: Value =
        serde_json::from_str(&f.run(&a, &b, &["--title", "联合月报", "--json"]).unwrap()).unwrap();
    assert_eq!(view["missing"], json!(["--content"]));
    assert_eq!(view["resolved_title"], "联合月报");
    assert!(view["resolved_content"].is_null());
    assert!(f
        .run(&a, &b, &["--title", "联合月报", "--yes"])
        .unwrap_err()
        .to_string()
        .contains("--content"));
    assert!(f
        .run(&a, &b, &["--content", "最终稿", "--yes"])
        .unwrap_err()
        .to_string()
        .contains("--title"));
    assert!(f
        .run(
            &a,
            &b,
            &["--title", "月报", "--content", &f.note.content, "--yes"]
        )
        .is_err());
    assert_eq!(f.store.history(Some(&f.note.id)).unwrap().len(), 1);
    let content = "币种\n各地当地时间\n范围\n";
    f.run(
        &a,
        &b,
        &["--title", "联合月报", "--content", content, "--yes"],
    )
    .unwrap();
    assert_eq!(f.store.list().unwrap()[0].content, content);
}

#[test]
fn stale_missing_or_duplicate_heads_never_publish() {
    let f = Fixture::new();
    let a = f.draft("国内", "月报", "人民币\n时间\n范围");
    let b = f.draft("海外", "月报", "币种\n时间\n海外业务");
    let yes = &["--yes"];
    assert!(f.run(&a, &a, yes).is_err());
    assert!(f
        .run(&a, &format!("{}:2", b.split_once(':').unwrap().0), yes)
        .is_err());
    assert_eq!(f.store.list().unwrap(), [f.note.clone()]);
    let stamp = f.note.updated_at.to_rfc3339();
    let edited = f
        .store
        .save("财务月报", &f.note.content, Some((&f.note.id, &stamp)))
        .unwrap();
    assert!(f.run(&a, &b, yes).is_err());
    assert_eq!(f.store.proposal_counts().unwrap()[&f.note.id], 2);
    f.store
        .delete(&f.note.id, &edited.updated_at.to_rfc3339())
        .unwrap();
    assert!(f.run(&a, &b, yes).is_err());
    assert!(f.store.list().unwrap().is_empty());
}
