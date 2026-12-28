//! Compare the reader's receipt against the publisher's verified current
//! result. Never resolve paths against the working tree to render a diff.
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

fn text<'a>(item: &'a Value, key: &str) -> Result<&'a str> {
    item[key].as_str().context("成果记录缺少必要信息")
}

fn files(doc: &Value) -> Result<BTreeMap<&str, &str>> {
    let mut records = BTreeMap::new();
    for f in doc["files"].as_array().context("文件清单缺失")? {
        ensure!(
            records.insert(text(f, "path")?, text(f, "text")?).is_none(),
            "文件清单有重复路径"
        );
    }
    Ok(records)
}

fn urls(doc: &Value) -> Result<BTreeSet<&str>> {
    doc["references"]
        .as_array()
        .context("来源清单缺失")?
        .iter()
        .map(|item| text(item, "url"))
        .collect()
}

// Anchor on exact lines in increasing order. This keeps the work linear
// even for large tables, and a complete rewrite still shows both texts.
pub(crate) fn hunks(out: &mut Vec<String>, before: &str, after: &str) {
    let a: Vec<_> = before.split('\n').collect();
    let b: Vec<_> = after.split('\n').collect();
    let mut positions: HashMap<_, std::collections::VecDeque<usize>> = HashMap::new();
    for (j, line) in b.iter().enumerate() {
        positions.entry(*line).or_default().push_back(j);
    }
    let (mut left, mut right) = (0, 0);
    let mut emit = |i: usize, j: usize| {
        if left < i || right < j {
            out.push(format!(
                "@@ -{},{} +{},{} @@",
                left + 1,
                i - left,
                right + 1,
                j - right
            ));
            for (prefix, slice) in [("-", &a[left..i]), ("+", &b[right..j])] {
                out.extend(slice.iter().map(|line| format!("{prefix} {line}")));
            }
        }
        left = i + 1;
        right = j + 1;
    };
    let mut floor = 0;
    for (i, line) in a.iter().enumerate() {
        let Some(indices) = positions.get_mut(line) else {
            continue;
        };
        while indices.front().is_some_and(|j| *j < floor) {
            indices.pop_front();
        }
        if let Some(j) = indices.pop_front() {
            emit(i, j);
            floor = j + 1;
        }
    }
    emit(a.len(), b.len());
}

pub(crate) fn changes(out: &mut Vec<String>, before: &Value, current: &Value) -> Result<()> {
    let start = out.len();
    let (old, new) = (text(before, "text")?, text(current, "text")?);
    if old != new {
        out.push("正文改动".into());
        hunks(out, old, new);
    }
    let (old, new) = (files(before)?, files(current)?);
    for path in old
        .keys()
        .chain(new.keys())
        .copied()
        .collect::<BTreeSet<_>>()
    {
        match (old.get(path), new.get(path)) {
            (Some(a), Some(b)) if a != b => {
                out.push(format!("修改文件  {path}"));
                hunks(out, a, b);
            }
            (None, Some(body)) | (Some(body), None) => {
                let (label, mark) = if new.contains_key(path) {
                    ("新增", "+")
                } else {
                    ("移除", "-")
                };
                out.push(format!("{label}文件  {path}"));
                out.extend(body.split('\n').map(|line| format!("{mark} {line}")));
            }
            _ => {}
        }
    }
    let (old, new) = (urls(before)?, urls(current)?);
    out.extend(old.difference(&new).map(|url| format!("- 资料来源  {url}")));
    out.extend(new.difference(&old).map(|url| format!("+ 资料来源  {url}")));
    if out.len() == start {
        out.push("正文、文件和来源链接相同。".into());
    }
    Ok(())
}

fn origin(label: &str, doc: &Value) -> Result<String> {
    let r = &doc["result"];
    Ok(format!(
        "{label}  {} · {}  {}  轮次 {}",
        text(r, "team_name")?,
        text(r, "agent_name")?,
        text(r, "saved_at")?,
        text(r, "turn_id")?
    ))
}

pub(super) fn render(report: &Value) -> Result<String> {
    let before = &report["before"];
    let mut out = vec![origin("当时读取", before)?];
    let changed = match text(report, "status")? {
        "changed" => {
            out.push(origin("当前交付", &report["current"])?);
            true
        }
        "same" => {
            out.push("当时读取的就是当前交付。".into());
            false
        }
        "unavailable" => {
            out.push(
                if report["reason"] == "missing_snapshot" {
                    "原稿交付快照缺失，暂时无法核对当前版本。"
                } else {
                    "暂时没有可核对的当前交付，请检查原团队与交付依据。"
                }
                .into(),
            );
            false
        }
        _ => anyhow::bail!("无法识别成果状态"),
    };
    let read = &report["reread"];
    if !read.is_null() {
        out.push(format!(
            "接收会话后来已读取当前稿  {}  轮次 {}",
            text(read, "at")?,
            text(read, "turn_id")?
        ));
    } else if changed {
        out.push("未查到接收会话后续读取当前稿的回执。".into());
    }
    if changed {
        changes(&mut out, before, &report["current"])?;
    }
    Ok(out.join("\n"))
}

/// Each row is one reader session. Older reads are included in its turn
/// count, while the diff command always selects the last verified receipt.
pub(crate) fn render_readers(report: &Value) -> Result<String> {
    let publisher = &report["publisher"];
    let rows = report["readers"].as_array().context("缺少成果读取记录")?;
    let clean = |s: &str| s.replace(char::is_control, " ");
    let mut out = vec![
        format!(
            "{} · {}  当前稿 {}",
            clean(text(publisher, "team_name")?),
            clean(text(publisher, "agent_name")?),
            text(publisher, "saved_at")?
        ),
        format!(
            "{} 个会话有读取回执，其中 {} 个最近读的是历史稿。",
            rows.len(),
            rows.iter().filter(|row| row["current"] == false).count()
        ),
    ];
    if report["incomplete"] == true {
        out.push("部分记录无法核对，仅列出已确认的会话。".into());
    }
    for row in rows {
        let role = match (row["kind"].as_str(), row["agent_name"].as_str()) {
            (Some("chat"), _) => "普通聊天",
            (_, Some(name)) if !name.is_empty() => name,
            _ => "Admin",
        };
        let state = if row["current"].as_bool().context("读取版本未知")? {
            "当前稿"
        } else {
            "历史稿"
        };
        out.push(format!(
            "  {state}  {} · {}  {}  读取 {} 轮",
            clean(text(row, "title")?),
            clean(role),
            text(row, "at")?,
            row["reads"].as_u64().context("缺少读取轮次统计")?
        ));
        out.push(format!(
            "    aris team result-diff {} {} {}",
            clean(text(row, "session_id")?),
            clean(text(row, "turn_id")?),
            clean(text(row, "result_id")?)
        ));
    }
    Ok(out.join("\n"))
}

pub(crate) fn render_inbox(report: &Value) -> Result<String> {
    if report["enabled"] == false {
        return Ok("协商收件箱已关闭。请在本项目启用成果读取和智能体协作。".into());
    }
    let rows = report["items"].as_array().context("缺少协商收件箱记录")?;
    let now = chrono::Utc::now();
    let later = rows
        .iter()
        .filter(|r| crate::team_inbox::later(r, now))
        .count();
    let reviews = rows
        .iter()
        .filter(|r| r["kind"] == "reply" && !crate::team_inbox::later(r, now))
        .count();
    let mut out = vec![format!(
        "协商收件箱 · 待答复 {} · 待确认 {reviews} · 稍后 {later}",
        rows.len() - reviews - later
    )];
    if report["incomplete"] == true {
        out.push("部分协商无法核对，仅列出已确认的记录。".into());
    }
    let label = |who: &Value| -> Result<String> {
        let field = |name, id| -> Result<String> {
            let value = text(who, name)?;
            Ok(if value.trim().is_empty() {
                text(who, id)?
            } else {
                value
            }
            .replace(char::is_control, " "))
        };
        Ok(format!(
            "{} · {}",
            field("team_name", "team_id")?,
            field("agent_name", "agent_id")?
        ))
    };
    for row in rows {
        let (kind, from, to) = match text(row, "kind")? {
            "reply" => ("待确认", &row["publisher"], &row["reader"]),
            "question" => ("待答复", &row["reader"], &row["publisher"]),
            "followup" => ("待答复 · 追问", &row["reader"], &row["publisher"]),
            _ => anyhow::bail!("无法识别协商收件箱状态"),
        };
        out.push(format!(
            "\n{kind}{}  {} → {}  {}",
            crate::team_inbox::labels(row, now),
            label(from)?,
            label(to)?,
            text(row, "at")?.replace(char::is_control, " ")
        ));
        let args = [
            text(to, "team_id")?,
            text(to, "agent_id")?,
            text(row, "tunnel_id")?,
            text(row, "message_id")?,
        ];
        // Print a copyable command only for unambiguous, shell-neutral IDs.
        if args.iter().all(|s| {
            !s.is_empty()
                && !s.starts_with('-')
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
        }) {
            out.push(format!(
                "  aris team result-threads {} {} --tunnel-id {} --message-id {}",
                args[0], args[1], args[2], args[3]
            ));
        } else {
            out.push("  请用 --json 查看待处理的通道与消息编号。".into());
        }
        if let Some(command) = crate::team_inbox::suggestion(row) {
            out.push(format!("  {command}"));
        }
    }
    Ok(out.join("\n"))
}

pub(crate) fn render_threads(report: &Value) -> Result<String> {
    let rows = report["threads"].as_array().context("缺少成果协商记录")?;
    let mut out = vec![format!("跨团队成果协商 · {} 条", rows.len())];
    if report["incomplete"] == true {
        out.push("部分协商的参与者或记录无法核对。".into());
    }
    for row in rows {
        let binding = &row["binding"];
        let label = |key: &str| -> Result<String> {
            Ok(format!(
                "{} · {}",
                text(&binding[key], "team_name")?,
                text(&binding[key], "agent_name")?
            )
            .replace(char::is_control, " "))
        };
        out.push(format!(
            "\n{} ↔ {}  交付轮次 {}",
            label("reader")?,
            label("publisher")?,
            text(binding, "published_turn")?.replace(char::is_control, " ")
        ));
        out.push(format!("通道 {}", text(row, "id")?));
        for message in row["messages"].as_array().context("缺少消息")? {
            let kind = match text(message, "kind")? {
                "question" => "提问",
                "reply" => "答复",
                "followup" => "追问",
                "accept" => "已采纳",
                "close" => "结束协商",
                _ => anyhow::bail!("未知的协商动作"),
            };
            let who = if message["from"] == "publisher" {
                "作者"
            } else {
                "读者"
            };
            out.push(format!("  {}  {who} · {kind}", text(message, "at")?));
            for line in text(message, "text")?.lines() {
                out.push(format!("    {}", line.replace(char::is_control, " ")));
            }
        }
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Commands, TeamCmd};
    use clap::Parser;
    use serde_json::json;
    #[test]
    fn inbox_targets_the_pending_party_and_never_prints_the_message_in_a_command() {
        let Some(Commands::Team { action }) =
            Cli::try_parse_from(["aris", "team", "result-inbox", "--json"])
                .unwrap()
                .command
        else {
            panic!()
        };
        assert!(
            action.inspection_only()
                && matches!(action, TeamCmd::ResultInbox(ref args) if args.json)
        );
        let args = [
            "aris",
            "team",
            "result-threads",
            "source",
            "author",
            "--tunnel-id",
            "t1",
            "--message-id",
            "m1",
        ];
        assert!(Cli::try_parse_from(&args[..7]).is_err());
        let Some(Commands::Team { action }) = Cli::try_parse_from(args).unwrap().command else {
            panic!()
        };
        assert!(action.inspection_only());
        let item = |kind: &str, agent: &str| {
            json!({"kind":kind,"at":"today","tunnel_id":"t1","message_id":"m1",
            "reader":{"team_name":"简报","agent_name":"编辑","agent_id":"editor","team_id":"ops"},
            "publisher":{"team_name":"财务","agent_name":"编辑","agent_id":agent,"team_id":"source"},
            "text":"不显示消息正文"})
        };
        let rendered = render_inbox(&json!({"enabled":true,"incomplete":true,
            "items":[item("question","author"), item("reply","author"), item("followup","a;$foo")]})).unwrap();
        assert!(rendered.contains("待答复 2 · 待确认 1"));
        assert!(rendered.contains("简报 · 编辑 → 财务 · 编辑"));
        assert!(rendered.contains("result-threads source author --tunnel-id t1 --message-id m1"));
        assert!(rendered.contains("result-threads ops editor --tunnel-id t1 --message-id m1"));
        assert!(rendered.contains("部分协商无法核对"));
        assert!(!rendered.contains("$foo") && !rendered.contains("不显示消息正文"));
    }
    #[test]
    fn discussion_history_is_read_only_and_preserves_sender_and_message_boundaries() {
        let Some(Commands::Team { action }) = Cli::try_parse_from([
            "aris",
            "team",
            "result-threads",
            "source",
            "author",
            "--json",
        ])
        .unwrap()
        .command
        else {
            panic!()
        };
        assert!(action.inspection_only());
        assert!(matches!(action, TeamCmd::ResultThreads { json: true, .. }));
        let rendered = render_threads(&json!({
            "incomplete": true,
            "threads": [{
                "id":"topic", "binding": {"published_turn":"draft",
                    "reader":{"team_name":"简报","agent_name":"编辑"},
                    "publisher":{"team_name":"月报","agent_name":"编辑"}},
                "messages":[
                    {"kind":"question","from":"reader","text":"新增还是累计？","at":"10:00"},
                    {"kind":"reply","from":"publisher","text":"新增\n按签约日计算。","at":"10:01"},
                    {"kind":"accept","from":"reader","text":"已更新。","at":"10:02"}
                ]
            }]
        }))
        .unwrap();
        assert!(rendered.contains("部分协商的参与者或记录无法核对"));
        assert!(rendered.contains("简报 · 编辑 ↔ 月报 · 编辑  交付轮次 draft"));
        assert!(rendered.contains("通道 topic\n  10:00  读者 · 提问"));
        assert!(
            rendered.contains("作者 · 答复\n    新增\n    按签约日计算。\n  10:02  读者 · 已采纳")
        );
    }

    #[test]
    fn reader_list_is_local_and_links_to_the_readers_own_turn() {
        let Some(Commands::Team { action }) = Cli::try_parse_from([
            "aris",
            "team",
            "result-readers",
            "source",
            "author",
            "--json",
        ])
        .unwrap()
        .command
        else {
            panic!()
        };
        assert!(action.inspection_only());
        assert!(matches!(action, TeamCmd::ResultReaders { json: true, .. }));
        let rendered = render_readers(&json!({
            "publisher":{"team_name":"月报","agent_name":"汇总","saved_at":"today"},
            "incomplete":true, "readers":[
                {"kind":"chat","title":"上月\n分析","session_id":"chat","turn_id":"review","result_id":"before","reads":3,"at":"recent","current":false},
                {"kind":"team","title":"周报","agent_name":"编辑","session_id":"role","turn_id":"last","result_id":"now","reads":1,"at":"today","current":true}
            ]
        })).unwrap();
        assert!(rendered.contains("2 个会话有读取回执，其中 1 个"));
        assert!(rendered.contains("部分记录无法核对"));
        assert!(rendered.contains("上月 分析 · 普通聊天"));
        assert!(rendered.contains("周报 · 编辑"));
        assert!(rendered.contains("aris team result-diff chat review before"));
        assert!(rendered.contains("aris team result-diff role last now"));
    }
    #[test]
    fn inspect_result_requires_the_reader_turn_and_publication() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(
                ["aris", "team", "result-diff"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
        };
        assert!(parse(&["reader", "publisher"]).is_err());
        let Some(Commands::Team { action }) = parse(&["reader", "turn", "report", "--json"])
            .unwrap()
            .command
        else {
            panic!()
        };
        assert!(action.inspection_only());
        assert!(matches!(action, TeamCmd::ResultDiff { json: true, .. }));
    }
    #[test]
    fn shows_separated_edits_document_paths_and_reread_without_claiming_adoption() {
        let mut report = json!({"status":"changed","before":{
            "result":{"team_name":"月报","agent_name":"数据员","turn_id":"t1","saved_at":"yesterday"},
            "text":"简报\n占比 18%\n未改段落\n数量 6","files":[{"path":"a","text":"旧稿"},{"path":"b","text":"旧明细"}],
            "references":[{"url":"https://old.example.org"},{"url":"https://both.example.org"}]},
            "current":{"result":{"team_name":"月报","agent_name":"数据员","turn_id":"t2","saved_at":"today"},
            "text":"简报\n占比 23%\n未改段落\n数量 8","files":[{"path":"b","text":"新明细"},{"path":"c","text":"新稿"}],
            "references":[{"url":"https://new.example.org"},{"url":"https://both.example.org"}]}});
        let diff = render(&report).unwrap();
        for label in [
            "- 占比 18%",
            "+ 占比 23%",
            "+ 数量 8",
            "移除文件  a",
            "修改文件  b",
            "新增文件  c",
            "- 旧明细",
            "+ 新明细",
            "- 资料来源  https://old",
            "+ 资料来源  https://new",
            "未查到接收会话",
        ] {
            assert!(diff.contains(label), "{label}");
        }
        assert!(!diff.contains("both.example") && !diff.contains("未改段落"));
        report["reread"] = json!({"turn_id":"followup","at":"now"});
        assert!(render(&report)
            .unwrap()
            .contains("接收会话后来已读取当前稿  now  轮次 followup"));
        report["reread"] = Value::Null;
        report["current"] = Value::Null;
        report["status"] = json!("unavailable");
        report["reason"] = json!("missing_snapshot");
        assert!(render(&report).unwrap().contains("原稿交付快照缺失"));
        report["status"] = json!("same");
        assert!(render(&report).unwrap().contains("就是当前交付"));
    }
}
