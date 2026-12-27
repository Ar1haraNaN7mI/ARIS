//! Local user actions only. No model tool or reviewer API may supply a
//! category, candidate model or vote weight.
use crate::team_output::{category_label, efficiency_label, partner_labels};
use anyhow::{ensure, Context, Result};
use aris_core::{
    model_evidence::{
        self,
        feedback::{self, Change, Rating},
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
    /// 撤销历史评价，使用列表中的评价编号
    #[arg(long, conflicts_with = "id")]
    forget: Option<String>,
    /// 按直接上游组合，对比同类交付的评价、整轮耗时、请求数和 KEI 公开价估算
    #[arg(long, conflicts_with_all = ["id", "forget"])]
    partners: bool,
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
    Ok(serde_json::to_value(feedback::access(
        rt,
        &query.id,
        &query.agent_id,
        Some((&query.session_id, &query.run_id)),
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
        let mut row = feedback::access(rt, &id, &agent, None, None)?;
        ensure!(
            self.run_id.is_none_or(|run| row.run_id == run),
            "本轮交付已更新，请重新核对运行编号"
        );
        if let Some(action) = self.action {
            let revision = row
                .revision
                .as_deref()
                .context("需要可核对的当前交付和单一成功请求模型")?;
            row = feedback::access(
                rt,
                &id,
                &agent,
                Some((&row.session_id, &row.run_id)),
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
        }
        Ok(())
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
                let total = adopted + revise;
                let rate = if total >= 3 {
                    format!("采纳率 {:.1}%", adopted as f64 / total as f64 * 100.)
                } else {
                    "未满 3 份".into()
                };
                println!("  {model} · 已采纳 {adopted} 份 · 需返工 {revise} 份 · {rate}");
                if let Some(stats) = efficiency {
                    println!("    {}", efficiency_label(stats));
                }
            }
        }
    }
    Ok(())
}
