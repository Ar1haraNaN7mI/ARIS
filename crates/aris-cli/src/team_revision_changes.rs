//! Read-only inspection of one dispatched revision. Text quoted in a
//! checklist is evidence only when it matches the archived publications.
use anyhow::{ensure, Context, Result};
use aris_core::{project_results, Runtime};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[cfg(test)]
mod tests;

const INVALID: &str = "请指定本项目原作者、派工编号和交付轮次。";

#[derive(Debug, Clone, clap::Args)]
pub(crate) struct Args {
    team_id: String,
    agent_id: String,
    /// 省略时列出本作者的修订派工
    #[arg(long)]
    request_id: Option<String>,
    /// 有多个执行轮次时指定交付轮次
    #[arg(long, requires = "request_id")]
    delivered_turn: Option<String>,
    #[arg(long)]
    json: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    workspace: String,
    team_id: String,
    agent_id: String,
    session_id: String,
    request_id: String,
    delivered_turn: Option<String>,
}

fn parse(params: Value, workspace: &std::path::Path, turns: bool) -> Result<Query> {
    ensure!(
        params.as_object().is_some_and(|fields| fields
            .values()
            .all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))),
        INVALID
    );
    let q: Query = serde_json::from_value(params).context(INVALID)?;
    ensure!(q.delivered_turn.is_none() == turns, INVALID);
    ensure!(
        workspace.to_str() == Some(&q.workspace),
        "当前项目已切换，请在原项目查看修订记录。"
    );
    Ok(q)
}

pub(crate) fn inspect(rt: &Runtime, params: Value, turns: bool) -> Result<Value> {
    let q = parse(params, &rt.workspace_root, turns)?;
    let Some(turn) = q.delivered_turn else {
        let ids = project_results::revision_turns(
            rt,
            &q.team_id,
            &q.agent_id,
            &q.session_id,
            &q.request_id,
        )?;
        return Ok(
            json!({"workspace":q.workspace,"team_id":q.team_id,"agent_id":q.agent_id,
            "session_id":q.session_id,"request_id":q.request_id,"turns":ids}),
        );
    };
    let mut pair = project_results::revision_pair(
        rt,
        &q.team_id,
        &q.agent_id,
        &q.session_id,
        &q.request_id,
        &turn,
    )?;
    pair["review"] = project_results::revision_index(&pair)?;
    Ok(pair)
}

fn print_changes(report: &Value) -> Result<String> {
    let before = &report["before"];
    let after = &report["after"];
    let mut lines = vec![format!(
        "派工 {} · 底稿 {} → 交付 {}",
        report["request_id"].as_str().context(INVALID)?,
        before["result"]["turn_id"].as_str().context(INVALID)?,
        after["result"]["turn_id"].as_str().context(INVALID)?
    )];
    for row in report["review"]["entries"].as_array().context(INVALID)? {
        let number = row["number"].as_u64().context(INVALID)?;
        let state = match row["state"].as_str() {
            Some("located") => "引文与改动一致",
            Some("retained") => "两稿均有该引文",
            Some("unchanged") => "对照稿也有相同文字",
            Some("multiple") => "引文有多处",
            Some("path") => "文件路径未匹配",
            Some("missing") => "引文未找到",
            Some("pending") => "待确认",
            _ => "需对照原文",
        };
        let at = row["line"]
            .as_u64()
            .map(|line| {
                format!(
                    " · {} · {} 第 {line} 行",
                    if row["side"] == "before" {
                        "底稿"
                    } else {
                        "交付"
                    },
                    row["path"].as_str().unwrap_or("正文")
                )
            })
            .unwrap_or_default();
        lines.push(format!("{number}. {state}{at}"));
        if let Some(text) = row["statement"].as_str() {
            lines.push(format!("   作者说明  {text}"));
        }
    }
    lines.push("两次交付的完整差异（含作者说明）".to_owned());
    crate::team_result_diff::changes(&mut lines, before, after)?;
    Ok(lines
        .join("\n")
        .replace(|c: char| c.is_control() && c != '\n' && c != '\t', " "))
}

pub(crate) async fn run(rt: Arc<Runtime>, args: Args) -> Result<()> {
    let team = rt.teams.inspection(&rt, &args.team_id)?;
    let mut authors = aris_core::harness::admin_workers(&team).filter(|a| a.id == args.agent_id);
    let author = authors.next().context(INVALID)?;
    ensure!(
        !team.archived && authors.next().is_none() && rt.session_id_in_project(&author.session_id),
        INVALID
    );
    let Some(request) = args.request_id else {
        let mut jobs = vec![];
        for event in team
            .events
            .iter()
            .rev()
            .filter(|e| e.kind == "edition_revision" && e.agent_id.as_ref() == Some(&author.id))
        {
            if team.messages.iter().any(|m| {
                m.id == event.message
                    && m.source.as_deref() == Some("user")
                    && !m.queued
                    && !m.cascade
                    && m.agent_id.as_ref() == Some(&author.id)
            }) {
                jobs.push(json!({"request_id":event.message,"at":event.at}));
            }
        }
        if args.json {
            println!("{}", serde_json::to_string_pretty(&jobs)?);
        } else if jobs.is_empty() {
            println!("此作者暂无修订派工。");
        } else {
            for job in jobs {
                println!(
                    "{}  --request-id {}",
                    job["at"].as_str().unwrap(),
                    job["request_id"].as_str().unwrap()
                );
            }
        }
        return Ok(());
    };
    let mut params = json!({"workspace":rt.workspace_root,"team_id":args.team_id,"agent_id":args.agent_id,
         "session_id":author.session_id,"request_id":request});
    if let Some(turn) = args.delivered_turn {
        params["delivered_turn"] = json!(turn);
    } else {
        let verified = inspect(&rt, params.clone(), true)?;
        let turns = verified["turns"].as_array().context(INVALID)?;
        if let [turn] = turns.as_slice() {
            params["delivered_turn"] = turn.clone();
        } else {
            if args.json {
                println!("{}", serde_json::to_string_pretty(&verified)?);
            } else if turns.is_empty() {
                println!("暂无可核对的执行轮次。");
            } else {
                println!("此派工有多个执行轮次，请指定交付时的轮次。");
                for id in turns {
                    println!("  --delivered-turn {}", id.as_str().context(INVALID)?);
                }
            }
            return Ok(());
        }
    }
    let pair = inspect(&rt, params, false)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&pair)?);
    } else {
        println!("{}", print_changes(&pair)?);
    }
    Ok(())
}
