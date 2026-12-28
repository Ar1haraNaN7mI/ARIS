//! Publisher view over the same validated local transcripts as result-threads.
//! Never resolve a historic edition against the author's current run.
use anyhow::{ensure, Context, Result};
use aris_core::{tunnel::result_threads, Runtime};
use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    sync::Arc,
};

const INVALID: &str = "请指定本项目的作者会话和完整的稿次查询条件。";
const STALE: &str = "本稿协商已变化或无法核对，请刷新后重新打开。";

#[derive(clap::Args, Debug, Clone)]
pub(crate) struct Args {
    /// 发布稿件的团队
    team_id: String,
    /// 稿件作者的角色 ID
    agent_id: String,
    /// 完整原稿编号。和发布轮次一起填写时显示原文
    #[arg(long, requires = "published_turn")]
    result_id: Option<String>,
    /// 本稿发布轮次
    #[arg(long, requires = "result_id")]
    published_turn: Option<String>,
    /// 输出稿次清单或单稿协商原文及统计
    #[arg(long)]
    json: bool,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    List,
    View,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    workspace: String,
    team_id: String,
    agent_id: String,
    session_id: String,
    mode: Mode,
    result_id: Option<String>,
    published_turn: Option<String>,
    tunnel_id: Option<String>,
    message_id: Option<String>,
}

fn locator(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
}

impl Request {
    fn parse(params: Value, workspace: &std::path::Path) -> Result<Self> {
        // Even nulls must not turn a focused read into a full list.
        ensure!(
            params.as_object().is_some_and(|map| map
                .values()
                .all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))),
            INVALID
        );
        let q: Self = serde_json::from_value(params).map_err(|_| anyhow::anyhow!(INVALID))?;
        ensure!(
            workspace.to_str() == Some(q.workspace.as_str()),
            "当前项目已切换，请回到原项目查看本稿协商。"
        );
        let view = q.mode == Mode::View;
        ensure!(
            q.result_id.is_some() == view
                && q.published_turn.is_some() == view
                && q.message_id.is_some() == q.tunnel_id.is_some()
                && (view || q.tunnel_id.is_none()),
            INVALID
        );
        if let Some(result) = &q.result_id {
            ensure!(
                result
                    .split_once('.')
                    .is_some_and(|(id, digest)| id == q.team_id
                        && digest.len() == 64
                        && digest.bytes().all(|b| b.is_ascii_hexdigit()))
                    && q.published_turn.as_deref().is_some_and(locator),
                INVALID
            );
        }
        Ok(q)
    }
}

pub(crate) fn inspect(rt: &Runtime, params: Value) -> Result<Value> {
    let request = Request::parse(params, &rt.workspace_root)?;
    let report =
        result_threads::inspect(rt, &request.team_id, &request.agent_id, &request.session_id)?;
    project(&request, &report)
}

// The core verifies each message chain and both live participants. Borrow
// just the grouping keys here, keeping all text out of the list response.
#[derive(Deserialize, PartialEq, Eq, Hash, Clone, Copy)]
struct Participant<'a> {
    team_id: &'a str,
    agent_id: &'a str,
    session_id: &'a str,
}
#[derive(Deserialize)]
struct Binding<'a> {
    result_id: &'a str,
    published_turn: &'a str,
    reader_turn: &'a str,
    reader: Participant<'a>,
    publisher: Participant<'a>,
}
struct Row<'a> {
    thread: &'a Value,
    binding: Binding<'a>,
    kind: &'a str,
    at: DateTime<FixedOffset>,
    last: &'a str,
    size: usize,
}

// A role may have read results from other authors. Exclude those before
// computing any counts. A renamed publisher can have a new result_id in
// the same turn, but one exact result_id cannot name two different turns.
fn collect<'a>(q: &Request, input: &'a [Value]) -> (Vec<Row<'a>>, bool) {
    let author = Participant {
        team_id: &q.team_id,
        agent_id: &q.agent_id,
        session_id: &q.session_id,
    };
    let mut rows = Vec::new();
    let (mut tunnels, mut messages, mut reads, mut active_turns, mut active_results) = (
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
        HashMap::new(),
    );
    let (mut versions, mut ambiguous) = (HashMap::new(), HashSet::new());
    let (mut sessions, mut aliases) = (HashMap::new(), HashSet::new());
    let mut conflicts = HashSet::new();
    let mut incomplete = false;
    for thread in input {
        let Ok(b) = Binding::deserialize(&thread["binding"]) else {
            incomplete = true;
            continue;
        };
        if b.publisher != author {
            if b.reader != author {
                incomplete = true;
            }
            continue;
        }
        let Some(chain) = thread["messages"].as_array() else {
            incomplete = true;
            continue;
        };
        let Some(last) = chain.last() else {
            incomplete = true;
            continue;
        };
        let Some(at) = last["at"]
            .as_str()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        else {
            incomplete = true;
            continue;
        };
        let kind = last["kind"].as_str().unwrap_or("");
        let id = thread["id"].as_str().unwrap_or("");
        let i = rows.len();
        let mut unique = |previous: Option<usize>| {
            if let Some(other) = previous {
                conflicts.extend([other, i]);
            }
        };
        unique(tunnels.insert(id, i));
        unique(reads.insert((b.reader, b.result_id, b.reader_turn), i));
        for message in chain {
            unique(messages.insert(message["id"].as_str().unwrap_or(""), i));
        }
        // A reader can open a fresh question after closing a discussion.
        // Only two simultaneously active threads for that delivery conflict.
        if !matches!(kind, "accept" | "close") {
            unique(active_turns.insert((b.reader, b.published_turn), i));
            unique(active_results.insert((b.reader, b.result_id), i));
        }
        if versions
            .insert(b.result_id, b.published_turn)
            .is_some_and(|s| s != b.published_turn)
        {
            ambiguous.insert(b.result_id);
        }
        if sessions
            .insert(b.reader.session_id, b.reader)
            .is_some_and(|v| v != b.reader)
        {
            aliases.insert(b.reader.session_id);
        }
        if !locator(b.published_turn)
            || !locator(b.reader_turn)
            || !matches!(kind, "question" | "followup" | "reply" | "accept" | "close")
        {
            conflicts.insert(i);
        }
        rows.push(Row {
            thread,
            binding: b,
            kind,
            at,
            last: last["id"].as_str().unwrap_or(""),
            size: chain.len(),
        });
    }
    let n = rows.len();
    let mut rows: Vec<_> = rows
        .into_iter()
        .enumerate()
        .filter_map(|(i, row)| {
            (!conflicts.contains(&i)
                && !ambiguous.contains(row.binding.result_id)
                && !aliases.contains(row.binding.reader.session_id))
            .then_some(row)
        })
        .collect();
    incomplete |= n != rows.len();
    rows.sort_by_key(|row| (Reverse(row.at), row.last));
    (rows, incomplete)
}

#[derive(Serialize, Default)]
struct Counts {
    teams: usize,
    threads: usize,
    messages: usize,
    pending_replies: usize,
    pending_confirmations: usize,
    accepted: usize,
    closed: usize,
}

fn project(q: &Request, report: &Value) -> Result<Value> {
    ensure!(
        report["workspace"] == q.workspace
            && report["team_id"] == q.team_id
            && report["agent_id"] == q.agent_id
            && report["session_id"] == q.session_id,
        STALE
    );
    let (rows, damaged) = collect(q, report["threads"].as_array().context(STALE)?);
    let mut output = json!({"workspace":q.workspace,"team_id":q.team_id,"agent_id":q.agent_id,
        "session_id":q.session_id,"incomplete":damaged || report["incomplete"]!=false});
    let mut groups = Vec::<(Value, Counts, HashSet<&str>)>::new();
    let mut indices = HashMap::new();
    let mut selected = Vec::new();
    let mut anchor = q.tunnel_id.is_none();
    for row in &rows {
        let b = &row.binding;
        if q.mode == Mode::View {
            if q.result_id.as_deref() != Some(b.result_id)
                || q.published_turn.as_deref() != Some(b.published_turn)
            {
                continue;
            }
            if q.tunnel_id.as_deref() == row.thread["id"].as_str()
                && q.message_id.as_deref() == Some(row.last)
            {
                anchor = true;
            }
            selected.push(row.thread);
        }
        let index = *indices
            .entry((b.result_id, b.published_turn))
            .or_insert_with(|| {
                let item = json!({"result_id":b.result_id,"published_turn":b.published_turn,
                "last_at":row.thread["messages"][row.size-1]["at"]});
                groups.push((item, Counts::default(), HashSet::new()));
                groups.len() - 1
            });
        let (_, counts, teams) = &mut groups[index];
        teams.insert(b.reader.team_id);
        counts.threads += 1;
        counts.messages += row.size;
        match row.kind {
            "question" | "followup" => counts.pending_replies += 1,
            "reply" => counts.pending_confirmations += 1,
            "accept" => counts.accepted += 1,
            "close" => counts.closed += 1,
            _ => anyhow::bail!(STALE),
        }
    }
    let mut editions = groups.into_iter().map(|(mut item, mut counts, teams)| {
        counts.teams = teams.len();
        item["counts"] = json!(counts);
        item
    });
    if q.mode == Mode::List {
        output["editions"] = Value::Array(editions.collect());
    } else {
        ensure!(anchor, STALE);
        if selected.is_empty() && output["incomplete"] == false {
            anyhow::bail!("未找到该原稿编号和发布轮次的协商记录。");
        }
        let edition = editions.next().context(STALE)?;
        output
            .as_object_mut()
            .context(STALE)?
            .extend(edition.as_object().context(STALE)?.clone());
        output["threads"] = json!(selected);
    }
    Ok(output)
}

fn render(report: &Value) -> Result<String> {
    let mut lines = Vec::new();
    let list = report["editions"].as_array();
    let rows = if let Some(editions) = list {
        lines.push(format!("作者稿次 · {} 份有协商记录的稿件", editions.len()));
        if report["incomplete"] == true {
            lines.push("部分协商无法核对，仅列出已确认的记录。".into());
        }
        editions.as_slice()
    } else {
        std::slice::from_ref(report)
    };
    for row in rows {
        let c = &row["counts"];
        lines.push(format!("\n最近消息 {} · {} 个读者团队 · {} 条协商 · {} 条消息\n待答复 {} · 待确认 {} · 已采纳 {} · 已结束 {}",
            row["last_at"].as_str().context(STALE)?, c["teams"],c["threads"],c["messages"],
            c["pending_replies"],c["pending_confirmations"],c["accepted"],c["closed"]));
        let id = row["result_id"].as_str().context(STALE)?;
        let turn = row["published_turn"].as_str().context(STALE)?;
        lines.push(format!("  --result-id {id} --published-turn {turn}"));
    }
    if list.is_none() {
        lines.push(crate::team_result_diff::render_threads(report)?);
    }
    Ok(lines.join("\n"))
}

pub(crate) async fn run(rt: Arc<Runtime>, args: Args) -> Result<()> {
    let team = rt.teams.inspection(&rt, &args.team_id)?;
    let mut roles = aris_core::harness::admin_workers(&team).filter(|a| a.id == args.agent_id);
    let role = roles.next().context("请指定当前团队的工作角色 ID")?;
    ensure!(roles.next().is_none(), "角色 ID 不唯一，请核对团队记录");
    let mut params = json!({"workspace":rt.workspace_root,"team_id":args.team_id,
        "agent_id":args.agent_id,"session_id":role.session_id,"mode":"list"});
    if let Some(id) = args.result_id {
        params["mode"] = json!("view");
        params["result_id"] = json!(id);
        params["published_turn"] = json!(args.published_turn);
    }
    let report = crate::team_service::dispatch(rt, "teams/resultEditions", &params)
        .await
        .unwrap()?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", render(&report)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Commands, TeamCmd};
    use clap::Parser;

    fn id(digit: &str) -> String {
        format!("author.{}", digit.repeat(64))
    }

    fn params() -> Value {
        json!({"workspace":"project","team_id":"author","agent_id":"edit",
            "session_id":"writer","mode":"list"})
    }

    fn view() -> Value {
        let mut q = params();
        q["mode"] = json!("view");
        q["result_id"] = json!(id("a"));
        q["published_turn"] = json!("posted-1");
        q
    }

    fn project_rows(q: Value, rows: &[Value]) -> Result<Value> {
        let mut report = params();
        report["threads"] = json!(rows);
        report["incomplete"] = json!(false);
        project(
            &Request::parse(q, std::path::Path::new("project"))?,
            &report,
        )
    }

    fn row(tunnel: &str, team: &str, session: &str, kinds: &[&str]) -> Value {
        let party = |team: &str, session: &str| {
            json!({
                "team_id":team,"team_name":format!("\u{1b}[33m{team}"),
                "agent_id":"edit","agent_name":"编辑","session_id":session
            })
        };
        let chain: Vec<_> = kinds
            .iter()
            .enumerate()
            .map(|(n, &kind)| {
                json!({
                    "id":format!("{tunnel}-{n}"),"kind":kind,
                    "from":if kind=="reply" {"publisher"} else {"reader"},
                    "text":format!("private-{tunnel}-{kind}\u{1b}[31m"),
                    "at":format!("2026-01-01T12:00:0{n}+08:00")
                })
            })
            .collect();
        json!({"id":tunnel,"messages":chain,"binding":{
            "publisher":party("author","writer"),"reader":party(team,session),
            "result_id":id("a"),"published_turn":"posted-1","reader_turn":format!("read-{tunnel}")
        }})
    }

    #[test]
    fn editions_requires_exact_pairs_and_is_inspection_only() {
        let args = [
            "aris",
            "team",
            "result-editions",
            "author",
            "edit",
            "--result-id",
            "id",
            "--published-turn",
            "turn",
            "--json",
        ];
        assert!(Cli::try_parse_from(&args[..7]).is_err());
        let mut turn_only = args[..5].to_vec();
        turn_only.extend(&args[7..]);
        assert!(Cli::try_parse_from(turn_only).is_err());
        for n in [5, 10] {
            let Some(Commands::Team { action }) = Cli::try_parse_from(&args[..n]).unwrap().command
            else {
                panic!()
            };
            assert!(action.inspection_only());
            assert!(matches!(action, TeamCmd::ResultEditions(a) if a.json == (n==10)));
        }
        for (mut q, key, value) in [
            (params(), "unknown", json!("x")),
            (params(), "workspace", json!("other")),
            (params(), "session_id", json!(" ")),
            (params(), "mode", json!("view")),
            (params(), "result_id", Value::Null),
            (params(), "mode", json!("all")),
            (params(), "published_turn", json!("turn")),
            (view(), "mode", json!("list")),
            (
                view(),
                "result_id",
                json!(format!("other.{}", "a".repeat(64))),
            ),
            (view(), "result_id", json!(id("g"))),
            (view(), "published_turn", json!("a;ls")),
            (view(), "tunnel_id", json!("t")),
            (view(), "message_id", json!("m")),
        ] {
            q[key] = value;
            assert!(
                Request::parse(q, std::path::Path::new("project")).is_err(),
                "{key}"
            );
        }
    }

    #[test]
    fn publisher_lists_no_text_and_can_read_closed_and_reopened_threads_separately() {
        let mut other = row("outsider", "author", "writer", &["question"]);
        other["binding"]["publisher"] =
            row("x", "other", "reader", &["question"])["binding"]["reader"].clone();
        let mut renamed = row("renamed", "other", "reader", &["question"]);
        renamed["binding"]["result_id"] = json!(id("b"));
        let mut recent = row(
            "recent",
            "other",
            "reader",
            &["question", "reply", "accept"],
        );
        recent["binding"]["result_id"] = json!(id("c"));
        recent["binding"]["published_turn"] = json!("posted-2");
        recent["messages"][2]["at"] = json!("2026-01-01T04:00:02.001Z");
        let rows = [
            row("accepted", "a", "one", &["question", "reply", "accept"]),
            row("new", "a", "one", &["question"]),
            row("reply", "a", "two", &["question", "reply"]),
            row("follow", "b", "three", &["question", "reply", "followup"]),
            row("closed", "c", "four", &["question", "close"]),
            other,
            renamed,
            recent,
        ];
        let list = project_rows(params(), &rows).unwrap();
        assert_eq!(list["incomplete"], false);
        assert_eq!(list["editions"].as_array().unwrap().len(), 3);
        assert_eq!(list["editions"][0]["result_id"], id("c"));
        assert_eq!(list["editions"][1]["result_id"], id("a"));
        assert!(!list.to_string().contains("private"));
        assert!(!list.to_string().contains("reader_turn"));
        assert!(render(&list).unwrap().contains(&format!(
            "--result-id {} --published-turn posted-1",
            id("a")
        )));
        let mut q = view();
        q["tunnel_id"] = json!("accepted");
        q["message_id"] = json!("accepted-2");
        let focused = project_rows(q.clone(), &rows).unwrap();
        assert_eq!(focused["last_at"], list["editions"][1]["last_at"]);
        assert_eq!(
            focused["counts"],
            json!({"teams":3,"threads":5,"messages":11,
            "pending_replies":2,"pending_confirmations":1,"accepted":1,"closed":1})
        );
        assert_eq!(focused["threads"].as_array().unwrap().len(), 5);
        let output = render(&focused).unwrap();
        assert!(output.contains("private-accepted-accept"));
        for bad in ["outsider", "renamed", "recent", "\u{1b}"] {
            assert!(!output.contains(bad));
        }
        for m in ["accepted-1", "closed-1", "renamed-0"] {
            q["message_id"] = json!(m);
            assert!(project_rows(q.clone(), &rows).is_err());
        }
        let mut wrong = view();
        wrong["published_turn"] = json!("posted-2");
        assert!(project_rows(wrong, &rows).is_err());
        assert!(project_rows(view(), &[]).is_err());
    }

    #[test]
    fn ambiguous_rows_disappear_from_both_modes_without_losing_valid_readers() {
        let original = row("a", "one", "s1", &["question", "reply"]);
        let control = row("c", "three", "s3", &["question"]);
        for (path, value) in [
            ("/id", "a"),
            ("/messages/0/id", "a-0"),
            ("/messages/1/id", "a-1"),
            ("/binding/published_turn", "different"),
            ("/binding/reader/session_id", "s1"),
            ("/binding/reader", "same"),
        ] {
            let mut bad = row("b", "two", "s2", &["question", "reply"]);
            *bad.pointer_mut(path).unwrap() = if value == "same" {
                original["binding"]["reader"].clone()
            } else {
                json!(value)
            };
            let mut safe = control.clone();
            safe["binding"]["result_id"] = json!(id("b"));
            let rows = [original.clone(), bad, safe];
            let list = project_rows(params(), &rows).unwrap();
            assert_eq!(list["incomplete"], true, "{path}");
            assert_eq!(list["editions"].as_array().unwrap().len(), 1, "{path}");
            assert!(project_rows(view(), &rows).is_err());
            let mut query = view();
            query["result_id"] = json!(id("b"));
            let good = project_rows(query, &rows).unwrap();
            assert_eq!(good["incomplete"], true);
            assert_eq!(good["threads"], json!([rows[2]]));
        }
    }

    #[test]
    fn mismatched_publisher_or_reader_turn_replay_cannot_expose_content() {
        let mut foreign = row("a", "one", "s1", &["question"]);
        foreign["binding"]["publisher"]["session_id"] = json!("somebody-else");
        let mut duplicate = row("b", "one", "s1", &["question", "reply", "accept"]);
        duplicate["binding"]["reader_turn"] = json!("read-c");
        let rows = [foreign, duplicate, row("c", "one", "s1", &["question"])];
        let list = project_rows(params(), &rows).unwrap();
        assert_eq!(list["incomplete"], true);
        assert_eq!(list["editions"], json!([]));
        assert!(project_rows(view(), &rows).is_err());
        for key in ["team_id", "agent_id", "session_id"] {
            let mut q = params();
            q[key] = json!("other");
            assert!(project_rows(q, &[]).is_err());
        }
    }
}
