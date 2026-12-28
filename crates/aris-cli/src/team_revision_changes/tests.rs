use super::*;
use crate::{Cli, Commands, TeamCmd};
use clap::Parser;

const HEAD: &str = "## 修订说明 · 0123456789ab";

fn diff(before: &str, after: &str, notes: &[&str]) -> Value {
    let doc = |text: String| json!({"text":text,"files":[],"references":[]});
    let mut data = json!({"request_id":"req","plan":{"review_heading":HEAD,"items":vec![json!({});notes.len()]},
        "before":doc(before.into()),"after":doc(format!("{after}\n\n{HEAD}\n{}",notes.join("\n")))});
    data["before"]["result"] = json!({"turn_id":"t1"});
    data["after"]["result"] = json!({"turn_id":"t2"});
    data
}

#[test]
fn anchors_only_exact_changed_quotes_in_the_specified_document() {
    let mut pair = diff(
        "五月\r\n保留\r\n删除本行",
        "五月\r\n保留\r\n新增 14 单",
        &[
            "1. 已修改 · 正文 · 「新增 14 单」 · 补齐漏单",
            "2. 已删除 · 正文 · 「删除本行」 · 过期",
            "3. 已符合 · 正文 · 「保留」 · 口径沿用",
            "4. 已修改 · 正文 · 「保留」 · 作者误报",
            "5. 待确认 · 缺少签约日期",
            "6. 已修改 · 月报.md · 「新增 14 单」 · 文件也已更新",
            "7. 已修改 · 正文 · 「只在说明里」 · 未落实",
            "8. 已修改 · 不存在.md · 「新增 14 单」 · 跨文件",
            "9. 已修改 · 月报.md · 「aa」 · 重叠",
            "10. 已修改 · 正文 · 「五月」 · 说明错误",
        ],
    );
    pair["after"]["files"] = json!([{"path":"月报.md","text":"aaa\r第二行\r新增 14 单"}]);
    pair["review"] = project_results::revision_index(&pair).unwrap();
    let rows = pair["review"]["entries"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["state"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "located",
            "located",
            "retained",
            "unchanged",
            "pending",
            "located",
            "missing",
            "path",
            "multiple",
            "unchanged"
        ]
    );
    assert_eq!(rows[0]["side"], "after");
    assert_eq!(rows[1]["side"], "before");
    assert_eq!(rows[1]["line"], 3);
    assert_eq!(rows[5]["path"], "月报.md");
    assert_eq!(rows[5]["line"], 3);
    assert_eq!(rows[6]["line"], Value::Null);
    assert_eq!(pair["review"]["after_header"], 5);
    let printed = print_changes(&pair).unwrap();
    assert!(printed.contains("底稿 · 正文 第 3 行") && printed.contains("交付 · 月报.md 第 3 行"));
}

#[test]
fn another_rounds_notes_and_ambiguous_or_missing_entries_do_not_count() {
    let old = "底稿\n## 修订说明 · ffff0000aaaa\n1. 已修改 · 正文 · 「过期内容」 · 第一次修改";
    let mut data = diff(
        old,
        "成稿",
        &[
            "1. 已删除 · 正文 · 「过期内容」 · 更正",
            "2. 已修改 · 正文 · 「成稿」 · 说明",
            "2. 待确认 · 矛盾",
            "4. 随意写的说明",
        ],
    );
    let index = project_results::revision_index(&data).unwrap();
    assert_eq!(index["before_header"], 2);
    assert_eq!(index["entries"][0]["state"], "missing");
    assert!(index["entries"].as_array().unwrap()[1..]
        .iter()
        .all(|r| r["state"] == "unknown"));
    for heading in [Value::Null, json!("## 修订说明 · 000000000001")] {
        data["plan"]["review_heading"] = heading;
        let result = project_results::revision_index(&data).unwrap();
        assert!(result["after_header"].is_null());
        assert!(result["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["state"] == "unknown"));
    }
    let duplicate = diff(
        "旧稿",
        &format!("成稿\n{HEAD}"),
        &["1. 已修改 · 正文 · 「成稿」 · 说明"],
    );
    assert_eq!(
        project_results::revision_index(&duplicate).unwrap()["entries"][0]["state"],
        "unknown"
    );
}

#[test]
fn paths_are_literal_and_linking_does_not_trim_or_cap_user_content() {
    let long = "数字".repeat(5000);
    let data = diff(
        "",
        &long,
        &[
            &format!("1. 已修改 · 正文 · 「{long}」 · 补入"),
            "2. 已修改 · ../../secret.txt · 「数字」 · 文件",
            "3. 已修改 · 正文 · 「 数字」 · 空格",
        ],
    );
    let result = project_results::revision_index(&data).unwrap();
    assert_eq!(result["entries"][0]["quote"], long);
    assert_eq!(result["entries"][0]["state"], "located");
    assert_eq!(result["entries"][1]["state"], "path");
    assert_eq!(result["entries"][2]["state"], "missing");
}

#[test]
fn changes_and_candidate_queries_are_project_bound_and_never_accept_an_untrusted_document() {
    let base = json!({"workspace":"project","team_id":"team","agent_id":"编辑","session_id":"s","request_id":"r"});
    let here = std::path::Path::new("project");
    assert!(parse(base.clone(), here, true).is_ok());
    assert!(parse(base.clone(), here, false).is_err());
    let mut scope = base;
    scope["delivered_turn"] = json!("turn");
    assert!(parse(scope.clone(), here, false).is_ok());
    assert!(parse(scope.clone(), here, true).is_err());
    for (key, value) in [
        ("workspace", json!("other")),
        ("request_id", json!("  ")),
        ("after", json!("override")),
        ("delivered_turn", Value::Null),
    ] {
        let mut bad = scope.clone();
        bad[key] = value;
        assert!(parse(bad, here, false).is_err());
    }
    let base = ["aris", "team", "revision-changes", "team", "editor"];
    let cli = Cli::try_parse_from(base.into_iter().chain([
        "--request-id",
        "req",
        "--delivered-turn",
        "turn",
        "--json",
    ]))
    .unwrap();
    assert!(matches!(
        cli.command,
        Some(Commands::Team {
            action: TeamCmd::RevisionChanges(Args { json: true, .. })
        })
    ));
    assert!(Cli::try_parse_from(base.into_iter().chain(["--delivered-turn", "turn"])).is_err());
}
