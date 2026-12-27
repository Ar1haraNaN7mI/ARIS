//! A read-only preview by default. A saved preview and an explicit selection
//! are both required to create a new queue.
use super::{budget, budget_text, decode, memory_versions, price, select, Revision};
use anyhow::{ensure, Context, Result};
use aris_core::{
    synthesis::impact::queue::{self, Queue, ResumePlan, ResumeRequest},
    Runtime,
};
use std::{path::PathBuf, sync::Arc};

const RETRY_NOTICE: &str = "重跑失败角色可能重复发送消息或发布内容。请先核对已经执行的外部操作。";

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "保存检查结果  aris team queue-resume <QUEUE_ID> --json > resume.json\n续办一个团队  aris team queue-resume <QUEUE_ID> --plan resume.json --team <TEAM_ID>\n重试前请核对发送、发布等外部操作，避免重复执行。"
)]
pub(crate) struct Args {
    /// 用 aris team queue-status 查看最近的队列 ID
    #[arg(value_name = "QUEUE_ID")]
    id: String,
    /// 此队列的续办检查 JSON。省略时只检查待办
    #[arg(long, value_name = "FILE", requires = "selection")]
    plan: Option<PathBuf>,
    /// 选择可续办的团队，可多次传入
    #[arg(
        long,
        value_name = "TEAM_ID",
        group = "selection",
        requires = "plan",
        conflicts_with = "all"
    )]
    team: Vec<String>,
    /// 选择所有可续办的团队，包括需重试的团队
    #[arg(long, group = "selection", requires = "plan")]
    all: bool,
    /// 同时运行的团队数，范围为 1 到 4，默认沿用原队列
    #[arg(long, requires = "plan", value_parser = clap::value_parser!(u8).range(1..=4))]
    concurrency: Option<u8>,
    /// 本次续办的启动预估上限，默认沿用原队列
    #[arg(long, requires = "plan", value_name = "USD", value_parser = budget)]
    budget_usd: Option<f64>,
    /// 明确取消本次启动时的预估费用上限
    #[arg(long, requires = "plan", conflicts_with = "budget_usd")]
    no_budget: bool,
    /// 仅检查时输出可保存的计划，派发后输出新队列的最终结果
    #[arg(long)]
    json: bool,
}

impl Args {
    pub(crate) fn preview_only(&self) -> bool {
        self.plan.is_none()
    }

    fn request(&self, source: &Queue, plan: ResumePlan) -> Result<ResumeRequest> {
        ensure!(
            source.id == self.id
                && plan.id == self.id
                && plan.workspace == source.workspace
                && source.inbox == plan.inbox
                && source.memory_id == plan.memory_id
                && source.latest_updated_at == plan.latest_updated_at,
            "项目、队列或记忆版本与续办计划不一致，请重新检查"
        );
        if source.inbox {
            // An inbox batch has no single note timestamp. Verify the ordered
            // per-team bindings, including retained work, against its ledger.
            ensure!(
                plan.items.len() == source.items.len()
                    && plan.items.iter().zip(&source.items).all(|(item, saved)| {
                        item.team_id == saved.team_id
                            && !item.memories.is_empty()
                            && item.memories == saved.memories
                    }),
                "待审中心的团队或关联记忆版本与续办计划不一致，请重新检查"
            );
        }
        let mut eligible = Vec::new();
        for item in plan.items {
            if matches!(item.mode.as_str(), "pending" | "retry") {
                eligible.push(Revision {
                    team_id: item.team_id,
                    revision: item.revision.context("续办计划缺少团队版本，请重新检查")?,
                });
            }
        }
        // Use the local ledger for defaults. Editing exported JSON must not
        // silently remove the budget or change concurrency.
        Ok(ResumeRequest {
            id: self.id.clone(),
            revisions: select(&self.team, self.all, eligible)?,
            concurrency: self
                .concurrency
                .map(usize::from)
                .unwrap_or(source.concurrency),
            budget_usd: if self.no_budget {
                None
            } else {
                self.budget_usd.or(source.budget_usd)
            },
        })
    }
}

pub(crate) async fn run(runtime: Arc<Runtime>, args: Args) -> Result<()> {
    let json = args.json;
    let Some(path) = args.plan.clone() else {
        let plan = queue::preview_resume(runtime, args.id).await?;
        if json {
            if plan.items.iter().any(|item| item.mode == "retry") {
                eprintln!("{RETRY_NOTICE}");
            }
            println!("{}", serde_json::to_string_pretty(&plan)?);
        } else {
            println!("{}", render(&plan));
        }
        return Ok(());
    };
    let source = super::status(runtime.clone())
        .await?
        .context("本项目没有可续办的队列")?;
    let request = tokio::task::spawn_blocking(move || {
        let bytes =
            std::fs::read(&path).with_context(|| format!("无法读取续办计划 {}", path.display()))?;
        let plan = decode(&bytes)
            .context("请使用 aris team queue-resume <QUEUE_ID> --json 保存的续办计划")?;
        args.request(&source, plan)
    })
    .await??;
    let batch = queue::resume(runtime.clone(), request).await?;
    super::wait(runtime, batch, json).await
}

fn render(plan: &ResumePlan) -> String {
    let mut lines = vec![
        format!("续办检查 {} · 仅预览，尚未派发", plan.id),
        if plan.inbox {
            "待审中心 · 按各团队原有的记忆版本核对待办".into()
        } else {
            format!("项目记忆 {}", plan.memory_id)
        },
        format!(
            "原队列并发 {} · 预估费用上限 {} · 续办时仅重算所选团队",
            plan.concurrency,
            budget_text(plan.budget_usd)
        ),
    ];
    let mut example = None;
    let mut retry = false;
    let teams = plan
        .items
        .iter()
        .map(|row| (row.team_id.as_str(), (row.name.as_str(), None)))
        .collect();
    for item in &plan.items {
        let mode = match item.mode.as_str() {
            "pending" => "可继续",
            "retry" => "可重试",
            "completed" => "已完成，保留交付",
            "waiting_input" => "等你补充",
            _ => "需先处理",
        };
        let mut title = format!("\n{} ({}) · {mode}", item.name, item.team_id);
        if matches!(item.mode.as_str(), "pending" | "retry") && item.revision.is_some() {
            title.push_str(&format!(" · 预估上限 {}", price(item.high_usd)));
            example.get_or_insert(&item.team_id);
            retry |= item.mode == "retry";
        }
        lines.push(title);
        if let Some(ids) = item.after_teams.as_ref().filter(|ids| !ids.is_empty()) {
            lines.push(format!(
                "  同批续办时先更新来源团队  {}",
                super::source_teams(ids, &teams)
            ));
        }
        if plan.inbox {
            lines.push(format!("  关联记忆  {}", memory_versions(&item.memories)));
        }
        if !item.retained.is_empty() {
            lines.push(format!("  保留成果  {}", item.retained.join("、")));
        }
        if !item.remaining.is_empty() {
            lines.push(format!("  待办角色  {}", item.remaining.join("、")));
        }
        for lane in &item.models {
            let model = lane.model.as_deref().unwrap_or("待配置");
            let before = lane
                .previous_model
                .as_deref()
                .filter(|old| *old != model)
                .map(|old| format!("{old} → "))
                .unwrap_or_default();
            lines.push(format!("    {} · {before}{model}", lane.name));
        }
        if !item.message.trim().is_empty() {
            lines.push(format!("  {}", item.message));
        }
        if matches!(item.mode.as_str(), "waiting_input" | "blocked") {
            lines.push(format!("  查看团队  aris team get {}", item.team_id));
        }
    }
    if retry {
        lines.push(format!("\n{RETRY_NOTICE}"));
    }
    if let Some(team) = example {
        lines.push(format!(
            "\n保存计划  aris team queue-resume {0} --json > resume.json\n选择团队  aris team queue-resume {0} --plan resume.json --team {team}\n可重复使用 --team。--all 只选择可继续及可重试的团队。",
            plan.id
        ));
    } else {
        lines.push("\n当前没有可以直接续办的团队。".into());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Commands, TeamCmd};
    use clap::Parser;
    use serde_json::json;

    fn parse(flags: &[&str]) -> Result<Args> {
        let cli = Cli::try_parse_from(
            ["aris", "team", "queue-resume", "source"]
                .into_iter()
                .chain(flags.iter().copied()),
        )?;
        let Some(Commands::Team {
            action: TeamCmd::QueueResume(args),
        }) = cli.command
        else {
            panic!("expected queue-resume")
        };
        Ok(args)
    }

    fn source() -> Queue {
        serde_json::from_value(json!({
            "id":"source","workspace":"project","memory_id":"note","latest_updated_at":"time",
            "created_at":"then","updated_at":"now","status":"partial","concurrency":3,
            "budget_usd":0.5,"high_usd":0.1,"resumed_from":null,
            "items":[
                {"team_id":"a","name":"甲","revision":"old","status":"failed","message":"","roles":1,"high_usd":0.04,"selected":true},
                {"team_id":"b","name":"乙","revision":"old","status":"cancelled","message":"","roles":1,"high_usd":0.06,"selected":true}
            ]
        })).unwrap()
    }

    fn plan() -> ResumePlan {
        serde_json::from_value(json!({
            "id":"source","workspace":"project","memory_id":"note","latest_updated_at":"time",
            "concurrency":3,"budget_usd":0.5,
            "items":[
                {"team_id":"a","name":"甲","mode":"retry","revision":"a2","remaining":["复核"],"retained":["调研"],"message":"请检查发布记录","high_usd":0.04},
                {"team_id":"b","name":"乙","mode":"pending","revision":"b1","remaining":["排版"],"retained":[],"message":"","high_usd":null},
                {"team_id":"c","name":"丙","mode":"completed","revision":null,"remaining":[],"retained":["分析"],"message":"","high_usd":null},
                {"team_id":"d","name":"丁","mode":"waiting_input","revision":null,"remaining":[],"retained":[],"message":"请补充地区","high_usd":null},
                {"team_id":"e","name":"戊","mode":"blocked","revision":null,"remaining":[],"retained":[],"message":"请核对","high_usd":null}
            ]
        })).unwrap()
    }

    #[test]
    fn no_plan_is_preview_only_and_dispatch_requires_an_explicit_selection() {
        assert!(parse(&[]).unwrap().plan.is_none());
        assert!(TeamCmd::QueueResume(parse(&[]).unwrap()).inspection_only());
        assert!(
            !TeamCmd::QueueResume(parse(&["--plan", "file", "--all"]).unwrap()).inspection_only()
        );
        assert!(parse(&["--json"]).unwrap().json);
        for invalid in [
            &["--plan", "file"][..],
            &["--all"],
            &["--team", "a"],
            &["--budget-usd", "1"],
            &["--no-budget"],
            &["--concurrency", "3"],
            &["--plan", "file", "--team", "a", "--all"],
            &[
                "--plan",
                "file",
                "--all",
                "--budget-usd",
                "1",
                "--no-budget",
            ],
            &["--plan", "file", "--all", "--budget-usd", "0"],
            &["--plan", "file", "--all", "--concurrency", "5"],
        ] {
            assert!(parse(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn queue_and_resume_upper_quotes_can_be_copied_into_the_budget() {
        let mut saved = source();
        let mut preview = plan();
        saved.high_usd = Some(0.001000004);
        saved.items[0].high_usd = saved.high_usd;
        saved.budget_usd = Some(0.001000005);
        preview.budget_usd = saved.budget_usd;
        preview.items[0].high_usd = saved.high_usd;
        assert!(super::super::render(Some(&saved)).contains("启动预估上限 $0.00100001"));
        assert!(super::super::render(Some(&saved)).contains("预算 $0.001000005"));
        assert!(render(&preview).contains("预估费用上限 $0.001000005"));
        assert!(render(&preview).contains("预估上限 $0.00100001"));
        let shown = price(saved.high_usd);
        assert!(budget(&shown[1..]).unwrap() >= saved.high_usd.unwrap());
    }

    #[test]
    fn inbox_resume_verifies_the_source_and_each_team_memory_before_dispatch() {
        let mut saved = source();
        let mut preview = plan();
        preview.items.truncate(saved.items.len());
        preview.inbox = true;
        saved.inbox = true;
        preview.memory_id.clear();
        preview.latest_updated_at.clear();
        saved.memory_id.clear();
        saved.latest_updated_at.clear();
        for (row, item) in preview.items.iter_mut().zip(&mut saved.items) {
            item.memories = serde_json::from_value(json!([
                {"id": format!("note-{}", row.team_id), "updated_at":"2026-04-03T10:00:00Z"}
            ]))
            .unwrap();
            row.memories = item.memories.clone();
        }
        for text in [render(&preview), super::super::render(Some(&saved))] {
            assert!(text.contains("待审中心"));
            assert!(text.contains("note-a @ 2026-04-03"));
            assert!(text.contains("note-b @ 2026-04-03"));
        }
        let args = parse(&["--plan", "file", "--team", "a"]).unwrap();
        let request = args.request(&saved, preview.clone()).unwrap();
        assert_eq!(request.revisions.len(), 1);
        assert_eq!(request.revisions[0].revision, "a2");
        assert_eq!(request.budget_usd, Some(0.5));
        let mut changed = preview.clone();
        changed.inbox = false;
        assert!(args.request(&saved, changed).is_err());
        let mut changed = preview.clone();
        changed.items.pop();
        assert!(args.request(&saved, changed).is_err());
        preview.items[0].memories[0].updated_at = "2026-04-03T10:00:01Z".parse().unwrap();
        assert!(args.request(&saved, preview).is_err());
    }

    #[test]
    fn resume_only_selects_eligible_teams_and_trusts_the_stored_budget() {
        let args = parse(&["--plan", "file", "--all"]).unwrap();
        let mut edited = plan();
        edited.concurrency = 1;
        edited.budget_usd = None;
        edited.items[2].revision = Some("forged".into());
        let encoded = serde_json::to_vec(&edited).unwrap();
        let request = args.request(&source(), decode(&encoded).unwrap()).unwrap();
        assert_eq!(request.id, "source");
        assert_eq!(request.concurrency, 3);
        assert_eq!(request.budget_usd, Some(0.5));
        assert_eq!(
            request
                .revisions
                .iter()
                .map(|r| (r.team_id.as_str(), r.revision.as_str()))
                .collect::<Vec<_>>(),
            [("a", "a2"), ("b", "b1")]
        );
        let changed = parse(&[
            "--plan",
            "file",
            "--team",
            "b",
            "--concurrency",
            "2",
            "--budget-usd",
            "0.03",
        ])
        .unwrap()
        .request(&source(), plan())
        .unwrap();
        assert_eq!(changed.revisions.len(), 1);
        assert_eq!(changed.revisions[0].team_id, "b");
        assert_eq!(changed.concurrency, 2);
        assert_eq!(changed.budget_usd, Some(0.03));
        let uncapped = parse(&[
            "--plan",
            "file",
            "--team",
            "a",
            "--team",
            "b",
            "--no-budget",
        ])
        .unwrap()
        .request(&source(), plan())
        .unwrap();
        assert_eq!(uncapped.budget_usd, None);
        assert_eq!(uncapped.revisions.len(), 2);
    }

    #[test]
    fn cross_project_stale_or_ineligible_plans_cannot_dispatch() {
        let args = parse(&["--plan", "file", "--all"]).unwrap();
        for key in ["workspace", "id", "memory_id", "latest_updated_at"] {
            let mut forged = serde_json::to_value(plan()).unwrap();
            forged[key] = json!("other");
            assert!(
                args.request(&source(), serde_json::from_value(forged).unwrap())
                    .is_err(),
                "{key}"
            );
        }
        let mut newer = source();
        newer.id = "new".into();
        assert!(args.request(&newer, plan()).is_err());
        let mut incomplete = plan();
        incomplete.items[0].revision = None;
        assert!(args.request(&source(), incomplete).is_err());
        for id in ["a", "c", "d", "e", "missing"] {
            assert!(
                parse(&["--plan", "file", "--team", "a", "--team", id])
                    .unwrap()
                    .request(&source(), plan())
                    .is_err(),
                "{id}"
            );
        }
    }

    #[test]
    fn preview_separates_retained_work_from_retries_and_resumed_totals_are_scoped() {
        let mut preview = plan();
        preview.items[1].after_teams = Some(vec!["a".into()]);
        let text = render(&preview);
        for expected in [
            "尚未派发",
            "同批续办时先更新来源团队  甲 (a)",
            "保留成果  调研",
            "待办角色  复核",
            "可能重复",
            "请补充地区",
            "aris team get d",
            "--plan resume.json --team a",
        ] {
            assert!(text.contains(expected), "{expected}");
        }
        preview.items.drain(0..2);
        assert!(!render(&preview).contains("--plan"));

        let mut resumed = source();
        resumed.id = "second".into();
        resumed.resumed_from = Some("source".into());
        resumed.status = "completed".into();
        resumed.items[0].status = "completed".into();
        resumed.items[1].selected = false;
        resumed.high_usd = Some(0.04);
        let text = super::super::render(Some(&resumed));
        for expected in [
            "续办自 source",
            "本次已完成 1/1",
            "沿用上批状态",
            "aris team queue-resume second",
        ] {
            assert!(text.contains(expected), "{expected}");
        }
        assert!(!text.contains("$0.06"));
    }
}
