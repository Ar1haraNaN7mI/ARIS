//! Local user actions only. No model tool or reviewer API may supply a
//! category, candidate model or vote weight.
use crate::team_output::{category_label, efficiency_label, partner_labels};
use anyhow::{ensure, Context, Result};
use aris_core::{
    model_evidence::{
        self,
        feedback::{self, Change, CoworkTarget, Rating},
        CoworkGroup, CoworkOrigin, Workflow, WorkflowMode, WorkflowScope, WorkflowTask,
    },
    Runtime,
};
use serde::Deserialize;
use serde_json::{json, Value};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, clap::Args)]
pub(crate) struct Args {
    /// 团队 ID，省略时列出全项目的评价
    #[arg(requires = "agent")]
    id: Option<String>,
    /// 角色 ID
    #[arg(requires = "id")]
    agent: Option<String>,
    /// 标记采纳、需要返工或撤销。省略时只查看
    #[arg(value_enum, requires = "agent")]
    action: Option<Action>,
    /// 只接受指定的交付运行编号
    #[arg(long = "run", requires = "agent")]
    run_id: Option<String>,
    /// 评价一份协作成果时，指定协作通道 ID，并同时指定 --message
    #[arg(long, requires_all = ["agent", "message"])]
    tunnel: Option<String>,
    /// 协作通道里已交付的成果消息 ID
    #[arg(long, requires_all = ["agent", "tunnel"])]
    message: Option<String>,
    /// 撤销历史评价，使用列表中的评价编号
    #[arg(long, conflicts_with = "id")]
    forget: Option<String>,
    /// 按直接上游组合，对比同类交付的评价、整轮耗时、请求数和 KEI 公开价估算
    #[arg(long, conflicts_with_all = ["id", "forget"])]
    partners: bool,
    /// 按邀请方模型和任务类型，对比协助者的采纳率、响应和交付用量
    #[arg(long, conflicts_with_all = ["id", "forget", "partners"])]
    helpers: bool,
    /// 按同类任务对比分工、采纳率、执行耗时、请求数和 KEI 公开价估算
    #[arg(long, conflicts_with_all = ["id", "forget", "partners", "helpers", "cowork"])]
    workflows: bool,
    /// 按任务类型和规模预览新会话中 Admin 的分工参考，仅读取本项目记录
    #[arg(long, requires = "workflows", value_name = "任务描述")]
    for_goal: Option<String>,
    /// 列出团队的协作成果与评价所需的消息、通道和角色编号
    #[arg(long, value_name="团队ID", conflicts_with_all = ["id", "forget", "partners", "helpers"])]
    cowork: Option<String>,
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum Action {
    Adopted,
    Revise,
    Clear,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    workspace: String,
    id: String,
    agent_id: String,
    session_id: String,
    run_id: String,
    tunnel_id: Option<String>,
    message_id: Option<String>,
    turn_id: Option<String>,
    revision: Option<String>,
    expected: Option<String>,
    rating: Option<Rating>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    workspace: String,
    forget: Option<String>,
}

fn scope(rt: &Runtime, workspace: &str) -> Result<()> {
    ensure!(
        workspace == rt.workspace_root.to_string_lossy(),
        "当前项目已切换，请回到原项目查看交付评价"
    );
    Ok(())
}

/// Read exactly the historical candidates eligible for this draft. Do not
/// reserve a controller, load credentials, persist the draft or call a model.
pub(super) fn preview(rt: &Runtime, params: &Value) -> Result<Value> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Preview {
        workspace: String,
        goal: String,
        id: Option<String>,
    }
    let request = Preview::deserialize(params).context("请核对派工预览参数")?;
    scope(rt, &request.workspace)?;
    let goal = request.goal.trim();
    ensure!(!goal.is_empty(), "请先填写任务描述");
    let task = if let Some(id) = &request.id {
        ensure!(!id.trim().is_empty(), "请选择当前会话");
        let team = rt.teams.inspection(rt, id)?;
        ensure!(team.id == *id && !team.archived, "请先恢复当前会话");
        WorkflowTask::for_message(goal, &team)
    } else {
        WorkflowTask::new(goal)
    };
    let groups = feedback::matching_workflows(rt, &task, request.id.as_deref());
    let enabled = model_evidence::enabled(rt);
    Ok(
        json!({"workspace":rt.workspace_root, "id":request.id, "task":task,
        "enabled":enabled, "workflows":if enabled { groups } else { Vec::new() }}),
    )
}

fn list(rt: &Runtime, forget: Option<&str>) -> Result<Value> {
    if let Some(token) = forget {
        feedback::forget(rt, token)?;
    }
    Ok(
        json!({"workspace":rt.workspace_root, "enabled":model_evidence::enabled(rt),
        "records":feedback::history(rt)?}),
    )
}

pub(super) fn rpc(rt: &Runtime, history: bool, params: &Value) -> Result<Value> {
    if history {
        let query = History::deserialize(params).context("请核对评价列表的查询参数")?;
        scope(rt, &query.workspace)?;
        return list(rt, query.forget.as_deref());
    }
    let query = Query::deserialize(params).context("请核对交付评价参数")?;
    scope(rt, &query.workspace)?;
    let target = match ["tunnel_id", "message_id", "turn_id"].map(|name| params.get(name).is_some())
    {
        [false, false, false] => None,
        [true, true, true] => Some(CoworkTarget {
            tunnel_id: query.tunnel_id.as_deref().context("缺少协作通道编号")?,
            message_id: query.message_id.as_deref().context("缺少协作成果编号")?,
            turn_id: Some(
                query
                    .turn_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .context("缺少协作轮次")?,
            ),
        }),
        _ => anyhow::bail!("请同时指定协作通道、成果消息和协作轮次"),
    };
    // Null explicitly retracts a vote. Missing fields must never be
    // interpreted as a withdrawal or as permission to overwrite a vote.
    let fields = ["rating", "revision", "expected"].map(|name| params.get(name).is_some());
    let change = match fields {
        [false, false, false] => None,
        [true, true, true] => Some(Change {
            revision: query.revision.as_deref().context("请先读取这次交付")?,
            expected: query.expected.as_deref(),
            rating: query.rating,
        }),
        _ => anyhow::bail!("请重新打开交付评价，核对后再保存"),
    };
    ensure!(
        !query.run_id.is_empty() && !query.session_id.is_empty(),
        "请选择有运行记录的交付"
    );
    Ok(serde_json::to_value(feedback::access_at(
        rt,
        &query.id,
        &query.agent_id,
        Some((&query.session_id, &query.run_id)),
        target,
        change,
    )?)?)
}

fn label(rating: Option<Rating>) -> &'static str {
    match rating {
        Some(Rating::Adopted) => "已采纳",
        Some(Rating::Revise) => "需返工",
        None => "未评价",
    }
}

impl Args {
    pub(crate) fn run(self, rt: &Runtime) -> Result<()> {
        if self.workflows {
            return workflows(rt, self.for_goal.as_deref(), self.json);
        }
        if let Some(team) = self.cowork {
            return results(rt, &team, self.json);
        }
        if self.helpers {
            return helpers(rt, self.json);
        }
        if self.partners {
            return partners(rt, self.json);
        }
        let (Some(id), Some(agent)) = (self.id, self.agent) else {
            if self.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&list(rt, self.forget.as_deref())?)?
                );
            } else {
                if let Some(token) = self.forget {
                    feedback::forget(rt, &token)?;
                    println!("已撤销该条交付评价。");
                }
                let rows = feedback::history(rt)?;
                if !model_evidence::enabled(rt) {
                    println!("项目学习已关闭，历史评价暂停用于派工。");
                }
                println!("当前项目共 {} 条交付评价", rows.len());
                for row in rows {
                    println!(
                        "{} · {} · {} · {} · {} · {}\n  团队 {} · 角色 {} · 运行 {}\n  评价编号 {}",
                        row.rated_at.to_rfc3339(),
                        row.team_name,
                        row.agent_name,
                        row.category,
                        row.model,
                        label(Some(row.rating)),
                        row.team_id,
                        row.agent_id,
                        row.run_id,
                        row.token
                    );
                    if !row.inputs.is_empty() {
                        println!("  直接上游 · {}", partner_labels(&row.inputs));
                    }
                    if let Some(cowork) = &row.cowork {
                        print_cowork(cowork);
                    }
                    if let Some(graph) = &row.workflow {
                        print_workflow(graph);
                    }
                    if let Some(stats) = row.efficiency {
                        println!("  {}", efficiency_label(stats));
                    }
                }
            }
            return Ok(());
        };
        ensure!(
            !rt.tasks.inspection_incomplete(),
            "无法核对交付，请检查项目任务记录"
        );
        let target =
            self.tunnel
                .as_deref()
                .zip(self.message.as_deref())
                .map(|(tunnel_id, message_id)| CoworkTarget {
                    tunnel_id,
                    message_id,
                    turn_id: None,
                });
        let mut row = feedback::access_at(rt, &id, &agent, None, target, None)?;
        ensure!(
            self.run_id.is_none_or(|run| row.run_id == run),
            "本轮交付已更新，请重新核对运行编号"
        );
        if let Some(action) = self.action {
            let revision = row
                .revision
                .as_deref()
                .context(row.reason.unwrap_or("需要可核对的交付和模型回执"))?;
            row = feedback::access_at(
                rt,
                &id,
                &agent,
                Some((&row.session_id, &row.run_id)),
                target.map(|t| CoworkTarget {
                    turn_id: row.turn_id.as_deref(),
                    ..t
                }),
                Some(Change {
                    revision,
                    expected: row.token.as_deref(),
                    rating: match action {
                        Action::Adopted => Some(Rating::Adopted),
                        Action::Revise => Some(Rating::Revise),
                        Action::Clear => None,
                    },
                }),
            )?;
        }
        if self.json {
            println!("{}", serde_json::to_string_pretty(&row)?);
        } else if let Some(reason) = row.reason {
            println!("{reason}");
        } else {
            println!(
                "{agent} · {} · {} · {}\n运行 {}",
                row.model.unwrap_or_default(),
                row.category.unwrap_or_default(),
                label(row.rating),
                row.run_id
            );
            if !row.enabled {
                println!("项目学习已关闭，仍可撤销已有评价。");
            }
            if !row.inputs.is_empty() {
                println!("直接上游 · {}", partner_labels(&row.inputs));
            }
            if let Some(cowork) = &row.cowork {
                print_cowork(cowork);
            }
        }
        Ok(())
    }
}

fn print_cowork(row: &CoworkOrigin) {
    println!(
        "  临时协助 · 邀请方 {} ({}) · 通道 {} · 邀请 {} · 成果 {}",
        row.requester_id, row.requester_model, row.tunnel_id, row.invite_id, row.message_id
    );
    if let Some(start) = row.start_ms {
        println!("  邀请到开工 {start} 毫秒");
    }
    if let Some(total) = row.result_ms {
        println!("  邀请到交付 {total} 毫秒");
    }
}

fn results(rt: &Runtime, id: &str, json: bool) -> Result<()> {
    let team = rt.teams.inspection(rt, id)?;
    let rows = feedback::history(rt)?;
    let mut items = Vec::new();
    for tunnel in &team.tunnels {
        for m in tunnel
            .messages
            .iter()
            .filter(|m| m.kind == "cowork_result" && m.reply_to.is_some())
        {
            let record = rows.iter().find(|r| {
                r.team_id == team.id
                    && r.agent_id == m.from
                    && r.session_id == m.session_id
                    && r.run_id == m.run_id
                    && r.turn_id == m.turn_id
                    && r.cowork.as_ref().is_some_and(|c| {
                        c.tunnel_id == tunnel.id
                            && c.message_id == m.id
                            && Some(&c.invite_id) == m.reply_to.as_ref()
                    })
            });
            let rating = record.map(|r| r.rating);
            if !json {
                println!(
                    "{} · {} → {} · {} · {}\n  通道 {} · 成果 {} · 运行 {}\n  {}",
                    tunnel.topic,
                    m.from,
                    m.to,
                    label(rating),
                    m.at,
                    tunnel.id,
                    m.id,
                    m.run_id,
                    m.text
                );
                if let Some(data) = &m.data {
                    println!("  {}", serde_json::to_string(data)?);
                }
            }
            items.push(
                json!({"agent_id":m.from,"requester_id":m.to,"tunnel_id":tunnel.id,
                "message_id":m.id,"invite_id":m.reply_to,"run_id":m.run_id,"turn_id":m.turn_id,
                "topic":tunnel.topic,"text":m.text,"data":m.data,"at":m.at,"rating":rating}),
            );
        }
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"workspace":rt.workspace_root,
            "team_id":team.id,"status":team.status,"archived":team.archived,"results":items}))?
        );
    } else if items.is_empty() {
        println!("这个团队尚未交回协作成果。");
    } else if team.status == "completed" && !team.archived {
        println!("评价协助用 aris team feedback {} <协助者ID> adopted --tunnel <通道ID> --message <成果ID>", team.id);
    } else {
        println!("团队完成并处于未归档状态时可以评价协助。");
    }
    Ok(())
}

fn print_workflow(graph: &Workflow) {
    let intents = graph
        .intents
        .iter()
        .map(|kind| category_label(kind))
        .collect::<Vec<_>>();
    println!(
        "  {} · {} · {} 个角色",
        intents.join(" + "),
        graph.scope.map_or("规模未标明", WorkflowScope::label),
        graph.nodes.len()
    );
    for (i, node) in graph.nodes.iter().enumerate() {
        let sources = node
            .depends_on
            .iter()
            .map(|index| format!("#{}", index + 1))
            .collect::<Vec<_>>();
        let inputs = if sources.is_empty() {
            String::new()
        } else {
            format!(" · 接收 {}", sources.join("、"))
        };
        let end = if i + 1 == graph.nodes.len() {
            " · 交付"
        } else {
            ""
        };
        println!(
            "    #{} {}{inputs}{end}",
            i + 1,
            category_label(&node.category)
        );
    }
}

fn mode_label(row: &WorkflowMode) -> String {
    let mode = match row.mode.as_str() {
        "solo" => "独立执行",
        "serial" => "多人串行",
        "parallel" => "实际并行",
        _ => "方式未知",
    };
    let samples = row.adopted + row.revise;
    let preference = if row.preferred && samples >= 3 {
        " · 同类历史优选"
    } else {
        ""
    };
    let time = match row.median_ms {
        ms @ 0..=999 => format!("{ms} 毫秒"),
        ms @ 1000..=59999 => format!("{:.2} 秒", ms as f64 / 1000.),
        ms => format!("{} 分 {} 秒", ms / 60_000, ms / 1000 % 60),
    };
    let tokens = row
        .median_tokens
        .map_or_else(|| "Token 记录不全".to_owned(), |n| format!("{n} Token"));
    let cost = row.median_cost_microusd.map_or_else(
        || "KEI 估价暂缺".to_owned(),
        |micro| {
            format!(
                "KEI 估价上限 ${}.{:06}",
                micro / 1_000_000,
                micro % 1_000_000
            )
        },
    );
    format!(
        "    {mode}{preference} · {samples} 个团队 · 已采纳 {} · 需返工 {} · {}\n      中位数 · {time} · {} 次请求 · {tokens} · {cost}",
        row.adopted, row.revise, acceptance(row.adopted, row.revise), row.median_requests,
    )
}

fn workflows(rt: &Runtime, goal: Option<&str>, json: bool) -> Result<()> {
    let task = goal.map(WorkflowTask::new);
    let groups = if let (Some(text), Some(task)) = (goal, &task) {
        ensure!(!text.trim().is_empty(), "请填写要预览的任务描述");
        feedback::matching_workflows(rt, task, None)
    } else {
        feedback::workflows(rt)
    };
    let enabled = model_evidence::enabled(rt);
    if json {
        let mut report =
            json!({"workspace":rt.workspace_root, "enabled":enabled, "workflows":groups});
        if let Some(task) = task {
            report["task"] = json!(task);
        }
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if let Some(task) = task {
        let kinds = task
            .intents
            .iter()
            .map(|k| category_label(k))
            .collect::<Vec<_>>()
            .join(" + ");
        println!(
            "任务识别 · {kinds} · {}",
            task.scope.map_or("规模未标明", WorkflowScope::label)
        );
    }
    if !enabled {
        println!("项目学习已关闭，分工经验暂停使用。");
    } else if groups.is_empty() {
        println!(
            "{}",
            if goal.is_some() {
                "新会话将按当前任务规划。任务类型或规模未匹配，或同一分工的评价不足 3 个团队。"
            } else {
                "还没有带完整分工记录的交付评价。在团队完成后评价最终稿即可积累经验。"
            }
        );
    } else {
        println!(
            "{} · 每种分工按团队取最后一次有效评价",
            if goal.is_some() {
                "新会话分工参考"
            } else {
                "本项目分工经验"
            }
        );
        if groups.iter().any(|group| !group.modes.is_empty()) {
            println!("只对比整轮回执完整的团队。多个角色同时执行过，才计入并行。");
            println!("耗时从派工算到结束，用量统计所有执行者，均不含 Admin 和 Reviewer。费用按本机当前 KEI 公开价估算。");
            if groups
                .iter()
                .flat_map(|group| &group.modes)
                .any(|m| m.preferred)
            {
                println!("同类历史优选要求至少两种执行方式各有 3 个团队。相同交付类别先看采纳率，持平时依次比较耗时、可比费用和请求数。");
            }
        }
        for group in groups {
            print_workflow(&group.workflow);
            println!(
                "    已采纳 {} · 需返工 {} · {}",
                group.adopted,
                group.revise,
                acceptance(group.adopted, group.revise)
            );
            for mode in &group.modes {
                println!("{}", mode_label(mode));
            }
        }
    }
    Ok(())
}

fn helpers(rt: &Runtime, json: bool) -> Result<()> {
    let grouped = feedback::summary(rt).cowork;
    let enabled = model_evidence::enabled(rt);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"workspace":rt.workspace_root,
            "enabled":enabled,"helpers":grouped}))?
        );
    } else if !enabled {
        println!("项目学习已关闭，协助评价暂停用于邀请。");
    } else if grouped.is_empty() {
        println!("这个项目还没有可核对的协助评价。");
    } else {
        let mut groups = std::collections::BTreeMap::<_, Vec<(&str, &CoworkGroup)>>::new();
        for (model, rows) in &grouped {
            for row in rows {
                groups
                    .entry((&row.requester_model, &row.category))
                    .or_default()
                    .push((model, row));
            }
        }
        for ((requester, kind), rows) in groups {
            println!("邀请方 {requester} · {}协助", category_label(kind));
            for (model, row) in rows {
                println!(
                    "  {model} · 采纳 {} 份 · 需返工 {} 份 · {}",
                    row.adopted,
                    row.revise,
                    acceptance(row.adopted, row.revise)
                );
                for (event, value, n) in [
                    ("开工", row.median_start_ms, row.started),
                    ("交付", row.median_result_ms, row.timed),
                ] {
                    if let Some(ms) = value {
                        println!("    邀请到{event}中位数 {ms} 毫秒 · {n} 份");
                    }
                }
                if let Some(effort) = row.efficiency {
                    println!("    专用协作轮 · {}", efficiency_label(effort));
                }
            }
        }
    }
    Ok(())
}

fn acceptance(adopted: usize, revise: usize) -> String {
    let total = adopted + revise;
    if total >= 3 {
        format!("采纳率 {:.1}%", adopted as f64 / total as f64 * 100.)
    } else {
        "未满 3 份".into()
    }
}

fn partners(rt: &Runtime, json: bool) -> Result<()> {
    let mut groups = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (model, rows) in feedback::summary(rt).collaborations {
        for row in rows {
            groups.entry((row.inputs, row.category)).or_default().push((
                model.clone(),
                row.adopted,
                row.revise,
                row.efficiency,
            ));
        }
    }
    let enabled = model_evidence::enabled(rt);
    if json {
        let combinations = groups
            .into_iter()
            .map(|((inputs, category), rows)| {
                let models = rows
                    .into_iter()
                    .map(|(model, adopted, revise, efficiency)| {
                        let mut summary = json!({
                            "model": model, "adopted": adopted, "revise": revise
                        });
                        if let Some(stats) = efficiency {
                            summary["efficiency"] = json!(stats);
                        }
                        summary
                    })
                    .collect::<Vec<_>>();
                json!({"inputs": inputs, "category": category, "models": models})
            })
            .collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "workspace":rt.workspace_root, "enabled":enabled, "groups":combinations
            }))?
        );
    } else if !enabled {
        println!("项目学习已关闭，搭档统计暂停用于派工。");
    } else if groups.is_empty() {
        println!("本项目还没有带直接上游记录的交付评价。");
    } else {
        println!("本项目的搭档记录 · 评价对象为下游交付");
        for ((inputs, category), rows) in groups {
            println!(
                "{} → {}",
                partner_labels(&inputs),
                category_label(&category)
            );
            for (model, adopted, revise, efficiency) in rows {
                let rate = acceptance(adopted, revise);
                println!("  {model} · 已采纳 {adopted} 份 · 需返工 {revise} 份 · {rate}");
                if let Some(stats) = efficiency {
                    println!("    {}", efficiency_label(stats));
                }
            }
        }
    }
    Ok(())
}
