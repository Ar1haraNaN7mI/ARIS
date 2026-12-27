//! Edit the stored project policy against a single local snapshot. Only the
//! scheduler can start a review, and only for a version after opt-in.
mod receipts;
use anyhow::{ensure, Context, Result};
use aris_core::{
    memory_sync::{
        self, DecisionLog, DecisionRequest, DecisionStatus, DecisionVia, ReviewPlan, Selection,
        Snapshot, Status,
    },
    Runtime,
};
use std::{collections::HashSet, io::Write};

#[derive(clap::Args, Clone, Debug)]
#[command(
    group = clap::ArgGroup::new("policy").args(["watch", "unwatch", "pause", "resume", "profile", "budget_usd", "off"])
        .multiple(true).conflicts_with_all(["check", "decisions", "decide", "expected_sequence", "comment", "plan", "batches", "batch"]),
    after_help = "省略修改选项时，仅查看本地设置、记忆 ID、KEI 档案和最近复核结果。
首次开启  aris memory sync --watch <NOTE_ID> --profile <PROFILE_ID> --budget-usd 0.20
增减记忆  aris memory sync --watch <NOTE_ID> --unwatch <OTHER_ID>
查看影响  aris memory updates --pending
核对来源  aris memory sync --check <NOTE_ID> 4 A1
记录采纳  aris memory sync --check <NOTE_ID> 4 A1 --decide accepted --expected-sequence 0 --comment 已核对
查看计划  aris memory sync --plan
查看记录  aris memory sync --decisions <NOTE_ID>
更新批次  aris memory sync --batches <NOTE_ID> 4 D1
跨批用量  aris team review-usage <NOTE_ID> 4
对比改稿  aris memory sync --batches <NOTE_ID> 4 D1 --batch <BATCH_ID>

每条建议有独立的处理序号。首次处理用 0，后续请用 aris memory sync 显示的最新序号。处理只写入本地记录，记忆正文、文件和任务保持原样。

新开启的记忆从下次变更起生效。若有回答或交付受影响，调度器会将新旧记忆、相关回答或交付路径发给绑定的 KEI 模型，只生成建议。暂停后已发出的请求照常结算。"
)]
pub(crate) struct Options {
    /// 为指定记忆开启复核，保留其他记忆的选择。可重复
    #[arg(long, value_name = "NOTE_ID", num_args = 1..)]
    watch: Vec<String>,
    /// 将指定记忆改回只提醒，永久清除其复核建议、处理记录和备注。可重复
    #[arg(long, value_name = "NOTE_ID", num_args = 1..)]
    unwatch: Vec<String>,
    /// 暂停新请求，保留复核清单、处理记录、备注和预算
    #[arg(long, conflicts_with = "resume")]
    pause: bool,
    /// 恢复复核并检查暂停期间的最新版本
    #[arg(long)]
    resume: bool,
    /// 绑定 KEI 官方档案及其当前模型，适用于本项目全部复核
    #[arg(long, value_name = "PROFILE_ID")]
    profile: Option<String>,
    /// 每日独立复核预算，按 KEI 公开价估算，UTC 零点重置。须大于零
    #[arg(long, value_name = "USD")]
    budget_usd: Option<f64>,
    /// 全部改回只提醒，永久清除所有复核建议、处理记录和备注，移除复核模型和上限，保留当日用量
    #[arg(long, conflicts_with_all = ["watch", "unwatch", "pause", "resume", "profile", "budget_usd"])]
    off: bool,
    /// 在本地核对指定版本的一条 KEI 建议，定位原回答或交付
    #[arg(long, value_names = ["NOTE_ID", "VERSION", "CHECK_ID"], num_args = 3, action = clap::ArgAction::Set)]
    check: Vec<String>,
    /// 记录采纳 accepted、暂缓 deferred、驳回 dismissed、完成 completed 或重新打开 reopened
    #[arg(long, value_name = "STATUS", value_parser = parse_decision, requires_all = ["check", "expected_sequence"])]
    decide: Option<DecisionStatus>,
    /// 上次核对的处理序号，首次用 0。序号有变化时保留他人的操作
    #[arg(long, value_name = "N", requires = "decide")]
    expected_sequence: Option<u64>,
    /// 随本次处理保存的备注
    #[arg(long, value_name = "TEXT", requires = "decide")]
    comment: Option<String>,
    /// 查看该记忆历次复核建议的处理记录
    #[arg(long, value_name = "NOTE_ID", conflicts_with_all = ["check", "decide", "expected_sequence", "comment"])]
    decisions: Option<String>,
    /// 在本机核对已采纳建议，列出原回答和团队完整更新范围。只读，不派工
    #[arg(long, conflicts_with_all = ["check", "decisions", "decide", "expected_sequence", "comment"])]
    plan: bool,
    /// 从历史记录查一条已采纳交付建议的更新批次，支持旧版记忆
    #[arg(long, value_names = ["NOTE_ID", "VERSION", "CHECK_ID"], num_args = 3, action = clap::ArgAction::Set,
        conflicts_with_all = ["check", "decisions", "decide", "expected_sequence", "comment", "plan"])]
    batches: Vec<String>,
    /// 对比所选批次留存的原稿、更新稿及文件内容。与 --batches 同用
    #[arg(long, requires = "batches", value_name = "BATCH_ID", value_parser = crate::team_queue::queue_id)]
    batch: Option<String>,
    /// 输出所选结果的 JSON
    #[arg(long)]
    json: bool,
}

impl Options {
    pub(super) fn run(self, runtime: &Runtime, out: impl Write) -> Result<()> {
        if !self.batches.is_empty() {
            return receipts::show(
                runtime,
                out,
                &self.batches,
                self.batch.as_deref(),
                self.json,
            );
        }
        if self.plan {
            return write_plan(out, &memory_sync::accepted_plan(runtime)?, self.json);
        }
        if let Some(id) = self.decisions.as_deref() {
            ensure!(!id.trim().is_empty(), "请提供完整的记忆 ID");
            let history = memory_sync::decision_history(runtime, Some(id))?;
            return write_decisions(out, id, &history, self.json);
        }
        let current = memory_sync::snapshot(runtime)?;
        if !self.check.is_empty() {
            let request = check_request(&current, &self.check)?;
            // Resolving the original source is a separate read. A user can
            // finish a suggestion even after replacing the original work.
            if let Some(status) = self.decide {
                let decision = DecisionRequest {
                    pointer: request,
                    expected_sequence: self
                        .expected_sequence
                        .context("请提供 --expected-sequence")?,
                    status,
                    note: self.comment,
                };
                let log = memory_sync::decide_review(runtime, decision, DecisionVia::Cli)?;
                return write_decision(out, &log, self.json);
            }
            let result = memory_sync::resolve_check(runtime, request)?;
            return write_check(out, &result, self.json);
        }
        let result = match self.selection(&current)? {
            Some(change) => memory_sync::configure(runtime, change)?,
            None => current,
        };
        write(out, &result, self.json)
    }

    fn selection(&self, current: &Snapshot) -> Result<Option<Selection>> {
        if self.watch.is_empty()
            && self.unwatch.is_empty()
            && !self.pause
            && !self.resume
            && self.profile.is_none()
            && self.budget_usd.is_none()
            && !self.off
        {
            return Ok(None);
        }
        let mut touched = HashSet::new();
        for id in self.watch.iter().chain(&self.unwatch) {
            ensure!(touched.insert(id), "记忆 {id} 重复指定，请只选择一种操作");
            ensure!(
                current.notes.iter().any(|n| &n.note.id == id),
                "本项目没有记忆 {id}，请用 aris memory sync 核对完整 ID"
            );
        }
        let previous: Vec<_> = current
            .notes
            .iter()
            .filter(|n| n.enabled)
            .map(|n| n.note.id.clone())
            .collect();
        let note_ids: Vec<_> = current
            .notes
            .iter()
            .filter(|n| {
                !self.off
                    && (self.watch.contains(&n.note.id)
                        || n.enabled && !self.unwatch.contains(&n.note.id))
            })
            .map(|n| n.note.id.clone())
            .collect();
        let mut selection = Selection {
            revision: current.revision.clone(),
            note_ids,
            paused: false,
            profile_id: None,
            model: None,
            budget_usd: None,
        };
        if selection.note_ids.is_empty() {
            ensure!(
                !self.resume && !self.pause && self.profile.is_none() && self.budget_usd.is_none(),
                "当前没有要复核的记忆，请先用 --watch <NOTE_ID> 选择记忆"
            );
        } else {
            // A missing final note may leave an old binding behind. Starting
            // a fresh watch list always requires explicit consent to both.
            ensure!(
                !previous.is_empty() || (self.profile.is_some() && self.budget_usd.is_some()),
                "首次开启请同时指定 --profile <PROFILE_ID> 和 --budget-usd <USD>"
            );
            selection.paused = self.pause || (current.paused && !self.resume);
            selection.budget_usd = self.budget_usd.or(current.budget_usd);
            ensure!(
                selection
                    .budget_usd
                    .is_some_and(|n| n.is_finite() && n > 0.0),
                "请用 --budget-usd 指定大于零的每日预估费用上限"
            );
            if let Some(id) = &self.profile {
                let mut matches = current.profiles.iter().filter(|p| &p.id == id);
                let profile = matches
                    .next()
                    .context("未找到指定的 KEI 档案，请用 aris memory sync 核对 ID")?;
                ensure!(matches.next().is_none(), "KEI 档案 ID 重复，请检查模型设置");
                selection.profile_id = Some(id.clone());
                selection.model = Some(profile.model.clone());
            } else {
                selection.profile_id = current.profile_id.clone();
                selection.model = current.model.clone();
            }
            // Withdrawing consent must work even if the original model has
            // disappeared, its public price expired or access was revoked.
            if !self.watch.is_empty()
                || self.resume
                || self.profile.is_some()
                || self.budget_usd.is_some()
            {
                let route = current
                    .profiles
                    .iter()
                    .find(|p| {
                        Some(&p.id) == selection.profile_id.as_ref()
                            && Some(&p.model) == selection.model.as_ref()
                    })
                    .context("原 KEI 档案或模型已变化，请核对后用 --profile 重新绑定")?;
                ensure!(route.ready, "KEI 档案尚未就绪，请检查模型设置");
                ensure!(
                    route.priced,
                    "缺少有效公开价，请先运行 aris team prices --refresh"
                );
            }
        }
        if selection.note_ids == previous
            && selection.paused == current.paused
            && selection.profile_id == current.profile_id
            && selection.model == current.model
            && selection.budget_usd == current.budget_usd
        {
            return Ok(None);
        }
        Ok(Some(selection))
    }
}

fn parse_decision(value: &str) -> Result<DecisionStatus, String> {
    match value {
        "accepted" => Ok(DecisionStatus::Accepted),
        "deferred" => Ok(DecisionStatus::Deferred),
        "dismissed" => Ok(DecisionStatus::Dismissed),
        "completed" => Ok(DecisionStatus::Completed),
        "reopened" => Ok(DecisionStatus::Reopened),
        _ => Err("请选择 accepted、deferred、dismissed、completed 或 reopened".into()),
    }
}

fn decision_label(status: DecisionStatus) -> &'static str {
    match status {
        DecisionStatus::Accepted => "已采纳",
        DecisionStatus::Deferred => "暂缓",
        DecisionStatus::Dismissed => "已驳回",
        DecisionStatus::Completed => "已完成",
        DecisionStatus::Reopened => "重新打开",
    }
}

fn write_plan(mut out: impl Write, plan: &ReviewPlan, json: bool) -> Result<()> {
    if json {
        serde_json::to_writer(&mut out, plan)?;
        writeln!(out)?;
        return Ok(());
    }
    writeln!(
        out,
        "已采纳建议 · {} 条 · {} · {}",
        plan.items.len(),
        plan.workspace,
        plan.generated_at
    )?;
    if plan.incomplete {
        writeln!(out, "部分记录未能核对，计划可能不完整。请刷新更新中心。")?;
    } else if plan.items.is_empty() {
        writeln!(out, "当前版本暂无已采纳的建议。")?;
    }
    // Role names and D1/A1 labels are only local to one team or review.
    let mut direct = HashSet::new();
    for item in &plan.items {
        let p = &item.request.pointer;
        let check = &item.check;
        let kind = if check.kind == "answer" {
            "回答"
        } else {
            "交付"
        };
        writeln!(
            out,
            "\n{} ({}) · v{} · {kind} {} · 处理序号 {}",
            item.title, p.id, p.version, p.check_id, item.request.expected_sequence
        )?;
        writeln!(out, "  {} · {}", check.conversation, check.role)?;
        writeln!(out, "  依据  {}\n  建议  {}", check.reason, check.action)?;
        if let Some(reason) = &item.unavailable {
            writeln!(out, "  暂不可用 · {reason}")?;
        } else if check.kind == "answer" {
            writeln!(
                out,
                "  核对原回答  aris memory sync --check {} {} {}",
                p.id, p.version, p.check_id
            )?;
        } else if let (Some(team), Some(agent)) = (&item.team_id, &check.agent_id) {
            direct.insert((team, agent));
            writeln!(out, "  团队 {team} · 角色 {agent}")?;
        }
    }
    if plan.teams.is_empty() {
        return Ok(());
    }
    let roles: usize = plan.teams.iter().map(|team| team.roles.len()).sum();
    writeln!(
        out,
        "\n完整更新范围 · {} 个团队 · {roles} 个角色",
        plan.teams.len()
    )?;
    for team in &plan.teams {
        writeln!(out, "  {} ({})", team.name, team.team_id)?;
        for role in &team.roles {
            let scope = if direct.contains(&(&team.team_id, &role.agent_id)) {
                "建议涉及"
            } else {
                "额外角色"
            };
            writeln!(
                out,
                "    {scope} · {} ({}) · 会话 {}",
                role.name, role.agent_id, role.session_id
            )?;
            if !role.files.is_empty() {
                writeln!(out, "      文件  {}", role.files.join("、"))?;
            }
        }
    }
    if !plan.incomplete {
        write!(out, "核对采纳状态并估算  aris team estimate --accepted")?;
        for team in &plan.teams {
            write!(out, " --team {}", team.team_id)?;
        }
        writeln!(out)?;
    }
    Ok(())
}

fn write_decisions(
    mut out: impl Write,
    id: &str,
    history: &[DecisionLog],
    json: bool,
) -> Result<()> {
    if json {
        serde_json::to_writer(&mut out, history)?;
        writeln!(out)?;
    } else if history.is_empty() {
        writeln!(out, "记忆 {id} 暂无建议处理记录。")?;
    } else {
        for log in history {
            write_decision(&mut out, log, false)?;
        }
    }
    Ok(())
}

fn write_decision(mut out: impl Write, log: &DecisionLog, json: bool) -> Result<()> {
    if json {
        serde_json::to_writer(&mut out, log)?;
        writeln!(out)?;
        return Ok(());
    }
    let c = &log.check;
    writeln!(
        out,
        "{} · v{} · {} · {} · {}",
        log.id, log.version, c.id, c.conversation, c.role
    )?;
    write!(
        out,
        "  复核 {} · 指派 {}",
        log.reviewed_at.to_rfc3339(),
        log.model
    )?;
    if let Some(model) = &log.returned_model {
        write!(out, " · 回执 {model}")?;
    }
    writeln!(out, "\n  依据  {}\n  建议  {}", c.reason, c.action)?;
    for event in &log.events {
        let via = match event.via {
            DecisionVia::Cli => "命令行",
            DecisionVia::Panel => "项目记忆面板",
        };
        writeln!(
            out,
            "  处理序号 {} · {} · 用户 · {via} · {}",
            event.sequence,
            event.at.to_rfc3339(),
            decision_label(event.status)
        )?;
        if let Some(note) = &event.note {
            writeln!(out, "    备注  {note}")?;
        }
    }
    if receipts::was_accepted(log) {
        writeln!(
            out,
            "  更新批次  aris memory sync --batches {} {} {}",
            log.id, log.version, c.id
        )?;
    }
    Ok(())
}

fn check_request(state: &Snapshot, args: &[String]) -> Result<memory_sync::CheckRequest> {
    let [id, version, check_id] = args else {
        anyhow::bail!("请提供记忆 ID、版本号和建议编号");
    };
    let version: u64 = version
        .strip_prefix('v')
        .unwrap_or(version)
        .parse()
        .context("请提供记忆版本号")?;
    let note = state
        .notes
        .iter()
        .find(|n| {
            n.note.id == *id
                && n.note.version == version
                && n.status == Status::Complete
                && n.enabled
                && !n.note.deleted
        })
        .context("版本已变化或尚未复核，请用 aris memory sync 核对当前版本")?;
    let review = note
        .result
        .as_ref()
        .filter(|r| r.version == version && r.checks.iter().any(|c| c.id == *check_id))
        .context("这次复核中没有对应建议，请用 aris memory sync 核对编号")?;
    Ok(memory_sync::CheckRequest {
        id: id.clone(),
        version,
        updated_at: note.note.updated_at,
        reviewed_at: review.at,
        check_id: check_id.clone(),
    })
}

fn write_check(
    mut out: impl Write,
    resolved: &memory_sync::ResolvedCheck,
    json: bool,
) -> Result<()> {
    if json {
        serde_json::to_writer(&mut out, resolved)?;
        writeln!(out)?;
        return Ok(());
    }
    let c = &resolved.check;
    let versions = c
        .versions
        .iter()
        .map(|v| format!("v{v}"))
        .collect::<Vec<_>>()
        .join("、");
    writeln!(
        out,
        "{} · {} · {} · {versions} → v{}",
        c.id, c.conversation, c.role, resolved.request.version
    )?;
    if let Some(answer) = &resolved.answer {
        if answer.source.kind == "team" {
            writeln!(
                out,
                "团队  {} · 角色  {}",
                answer.source.id,
                answer.source.agent_id.as_deref().unwrap_or("Admin")
            )?;
        }
        writeln!(
            out,
            "会话  {} · 轮次  {} · 回答  {}",
            answer.source.session_id,
            answer.turn_id,
            answer.assistant_id.as_deref().context("缺少回答编号")?
        )?;
    }
    if let Some(team) = &resolved.delivery {
        let lane = team.lanes.first().context("缺少交付记录")?;
        writeln!(
            out,
            "团队  {} · 角色  {} · 会话  {}",
            team.team_id, lane.agent_id, lane.session_id
        )?;
        writeln!(out, "交付版本  {}", team.revision)?;
        if !c.files.is_empty() {
            writeln!(out, "关联文件  {}", c.files.join("、"))?;
        }
    }
    writeln!(out, "依据  {}\n建议  {}", c.reason, c.action)?;
    Ok(())
}

fn label(status: Status) -> &'static str {
    match status {
        Status::Notify => "只提醒",
        Status::Watching => "等待新版",
        Status::Pending => "待复核",
        Status::Paused => "已暂停",
        Status::Reviewing => "复核中",
        Status::Complete => "已复核",
        Status::Skipped => "已跳过",
        Status::Blocked => "需处理",
        Status::Failed => "复核失败",
    }
}

fn write(mut out: impl Write, state: &Snapshot, json: bool) -> Result<()> {
    if json {
        serde_json::to_writer(&mut out, state)?;
        writeln!(out)?;
        return Ok(());
    }
    let count = state.notes.iter().filter(|note| note.enabled).count();
    let status = if count == 0 {
        "全部只提醒"
    } else if state.paused {
        "已暂停"
    } else {
        "已开启"
    };
    writeln!(
        out,
        "项目记忆自动复核  {} · {status} · 已选 {count} 条",
        state.workspace
    )?;
    let cap = state
        .budget_usd
        .map_or("未设置".to_owned(), |usd| format!("{usd} USD"));
    writeln!(
        out,
        "{} UTC · 已用及预留 {} USD · 每日上限 {cap}",
        state.day, state.spent_usd
    )?;
    if !state.scheduler_enabled {
        writeln!(out, "本项目后台调度已关闭，自动复核将在调度恢复后运行。")?;
    }
    if !state.can_review {
        writeln!(out, "项目记忆读取或自动整理已关闭。")?;
    }
    if let (Some(id), Some(model)) = (&state.profile_id, &state.model) {
        writeln!(out, "绑定档案  {id} · {model}")?;
        if !state
            .profiles
            .iter()
            .any(|p| &p.id == id && &p.model == model)
        {
            writeln!(out, "原绑定已失效，请核对后用 --profile 重新绑定。")?;
        }
    }
    if state.profiles.is_empty() {
        writeln!(out, "暂无 KEI 官方档案，请先在模型设置中连接 KEI API。")?;
    }
    for p in &state.profiles {
        let availability = if !p.ready {
            "未就绪"
        } else if p.priced {
            "可用"
        } else {
            "缺公开价"
        };
        writeln!(
            out,
            "KEI  {}  {} · {} · {availability}",
            p.id, p.name, p.model
        )?;
    }
    if state.profiles.iter().any(|p| p.ready && !p.priced) {
        writeln!(out, "刷新公开价  aris team prices --refresh")?;
    }
    for n in &state.notes {
        write!(
            out,
            "\n{}  {} · v{} · {}",
            n.note.id,
            n.note.title,
            n.note.version,
            label(n.status)
        )?;
        if let Some(version) = n.after_version {
            write!(out, " · 自 v{version} 之后")?;
        }
        writeln!(out)?;
        if let Some(reason) = &n.reason {
            writeln!(out, "  {reason}")?;
        }
        if let Some(r) = &n.result {
            let price = if r.reserved { "预留" } else { "预估" };
            writeln!(
                out,
                "  复核 v{} · {} · {price} {} USD",
                r.version,
                r.at.to_rfc3339(),
                r.estimated_usd
            )?;
            write!(out, "  指派 {}", r.model)?;
            if let Some(model) = &r.returned_model {
                write!(out, " · 回执 {model}")?;
            }
            if let Some(input) = r.input_tokens {
                write!(out, " · 输入 {input} tokens")?;
            }
            if let Some(output) = r.output_tokens {
                write!(out, " · 输出 {output} tokens")?;
            }
            writeln!(out)?;
            if r.reserved {
                writeln!(out, "  用量未确认，按预留金额计入预算。")?;
            }
            if let Some(report) = &r.report {
                writeln!(out, "{report}")?;
            }
            for (i, check) in r.checks.iter().enumerate() {
                let latest = r
                    .decisions
                    .iter()
                    .find(|d| {
                        d.id == n.note.id
                            && d.version == r.version
                            && d.updated_at == n.note.updated_at
                            && d.reviewed_at == r.at
                            && &d.check == check
                    })
                    .and_then(|d| d.events.last());
                let (status, sequence) = latest.map_or(("待处理", 0), |event| {
                    (decision_label(event.status), event.sequence)
                });
                writeln!(
                    out,
                    "  第 {} 条 · {status} · 处理序号 {sequence}  aris memory sync --check {} {} {}",
                    i + 1,
                    n.note.id,
                    r.version,
                    check.id
                )?;
            }
            if !r.decisions.is_empty() {
                writeln!(
                    out,
                    "  处理记录  aris memory sync --decisions {}",
                    n.note.id
                )?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{project_command::MemoryCmd, Cli, Commands};
    use aris_core::{
        memory_sync::{Note, Profile, Review},
        project_memory::InboxNote,
        AppConfig,
    };
    use chrono::Utc;
    use clap::Parser;

    fn parse(flags: &[&str]) -> Result<Options> {
        let cli = Cli::try_parse_from(
            ["aris", "memory", "sync"]
                .into_iter()
                .chain(flags.iter().copied()),
        )?;
        let Some(Commands::Memory {
            action: MemoryCmd::Sync(opts),
        }) = cli.command
        else {
            panic!("expected the memory sync command")
        };
        Ok(opts)
    }

    fn state() -> Snapshot {
        let note = |id: &str| Note {
            note: InboxNote {
                id: id.into(),
                title: "月报".into(),
                version: 4,
                updated_at: Utc::now(),
                deleted: false,
            },
            enabled: id != "c",
            after_version: (id != "c").then_some(3),
            status: if id == "c" {
                Status::Notify
            } else {
                Status::Pending
            },
            reason: None,
            result: None,
        };
        Snapshot {
            workspace: "/project".into(),
            revision: "fresh".into(),
            paused: false,
            can_review: true,
            scheduler_enabled: true,
            profile_id: Some("kei".into()),
            model: Some("original".into()),
            budget_usd: Some(0.5),
            day: Utc::now().date_naive(),
            spent_usd: 0.05,
            profiles: vec![Profile {
                id: "kei".into(),
                name: "工作".into(),
                model: "original".into(),
                ready: true,
                priced: true,
            }],
            notes: vec![note("a"), note("b"), note("c")],
        }
    }

    #[test]
    fn check_is_version_bound_and_cannot_also_change_dispatch_settings() {
        let mut current = state();
        let input = ["--check", "a", "v4", "A1"];
        let command = parse(&input).unwrap();
        assert!(check_request(&current, &command.check).is_err());
        for switches in [
            &["--pause"][..],
            &["--watch", "b"],
            &["--off"],
            &["--check", "b", "4", "D2"],
        ] {
            assert!(parse(&[&input[..], switches].concat()).is_err());
        }
        assert!(parse(&input[0..3]).is_err());
        let note = &mut current.notes[0];
        note.status = Status::Complete;
        let check = memory_sync::ReviewCheck {
            id: "A1".into(),
            kind: "answer".into(),
            conversation: "原会话".into(),
            role: "助手".into(),
            relation: "searched".into(),
            agent_id: None,
            versions: vec![1],
            files: vec![],
            reason: "原文".into(),
            action: "复查".into(),
        };
        note.result = Some(Review {
            version: 4,
            at: Utc::now(),
            report: Some("复核".into()),
            summary: Some("复核".into()),
            checks: vec![check],
            decisions: Vec::new(),
            model: "m".into(),
            returned_model: None,
            input_tokens: None,
            output_tokens: None,
            estimated_usd: 0.0,
            reserved: true,
        });
        let req = check_request(&current, &command.check).unwrap();
        assert_eq!(req.version, 4);
        assert_eq!(req.check_id, "A1");
        let mut out = Vec::new();
        write(&mut out, &current, false).unwrap();
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("aris memory sync --check a 4 A1"));
        for flags in [["a", "3", "A1"], ["a", "4", "A2"], ["b", "4", "A1"]] {
            assert!(check_request(&current, &flags.map(str::to_string)).is_err());
        }
    }

    #[test]
    fn delivery_receipts_require_a_single_read_only_selection() {
        let base = &["--batches", "note", "v4", "D1"][..];
        let id = "3a535bdb-a0df-4a1d-83ac-6f1b84ac65c3";
        let one = &["--batch", id][..];
        assert!(parse(one).is_err());
        assert!(parse(&base[..3]).is_err());
        let read = parse(&[base, one, &["--json"]].concat()).unwrap();
        assert!(read.json);
        assert_eq!(read.batches, ["note", "v4", "D1"]);
        assert_eq!(read.batch.as_deref(), Some(id));
        for invalid in [
            base,
            &["--batch", "../receipt"],
            &["--batch", id, "--batch", id],
            &["--plan"],
            &["--decisions", "note"],
            &["--check", "note", "4", "D1"],
            &[
                "--check",
                "note",
                "4",
                "D1",
                "--decide",
                "completed",
                "--expected-sequence",
                "1",
            ],
            &["--watch", "other"],
            &["--unwatch", "note"],
            &["--profile", "kei"],
            &["--budget-usd", "1"],
            &["--pause"],
            &["--resume"],
            &["--off"],
        ] {
            assert!(parse(&[base, invalid].concat()).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn decision_flags_require_an_explicit_check_sequence_and_single_action() {
        let check = &["--check", "a", "v4", "A1"][..];
        let plan = &["--plan"][..];
        assert!(parse(&["--plan", "--json"]).unwrap().plan);
        assert!(parse(&[plan, check].concat()).is_err());
        for (word, status) in [
            ("accepted", DecisionStatus::Accepted),
            ("deferred", DecisionStatus::Deferred),
            ("dismissed", DecisionStatus::Dismissed),
            ("completed", DecisionStatus::Completed),
            ("reopened", DecisionStatus::Reopened),
        ] {
            let input = [
                check,
                &[
                    "--decide",
                    word,
                    "--expected-sequence",
                    "0",
                    "--comment",
                    "已与团队核对",
                    "--json",
                ],
            ]
            .concat();
            let opts = parse(&input).unwrap();
            assert!(parse(&[plan, &input].concat()).is_err());
            assert_eq!(opts.decide, Some(status));
            assert_eq!(opts.expected_sequence, Some(0));
            assert_eq!(opts.comment.as_deref(), Some("已与团队核对"));
            assert!(opts.json);
        }
        let decide = &["--decide", "accepted", "--expected-sequence", "1"][..];
        let history = &["--decisions", "a"][..];
        assert!(parse(&[plan, history].concat()).is_err());
        assert!(parse(decide).is_err());
        assert!(parse(&[history, check].concat()).is_err());
        assert!(parse(&[history, decide].concat()).is_err());
        for invalid in [
            &["--comment", "未选择操作"][..],
            &["--decide", "accepted"],
            &["--expected-sequence", "1"],
            &["--decide", "unknown", "--expected-sequence", "1"],
            &["--decide", "accepted", "--expected-sequence", "-1"],
            &[
                "--decide",
                "accepted",
                "--expected-sequence",
                "1",
                "--decide",
                "deferred",
            ],
        ] {
            assert!(parse(&[check, invalid].concat()).is_err(), "{invalid:?}");
        }
        for policy in [
            &["--watch", "b"][..],
            &["--unwatch", "a"],
            &["--pause"],
            &["--resume"],
            &["--profile", "kei"],
            &["--budget-usd", "0.2"],
            &["--off"],
        ] {
            assert!(parse(&[plan, policy].concat()).is_err(), "{policy:?}");
            assert!(parse(&[history, policy].concat()).is_err(), "{policy:?}");
            assert!(
                parse(&[check, decide, policy].concat()).is_err(),
                "{policy:?}"
            );
        }
    }

    #[test]
    fn plan_uses_team_and_role_ids_for_duplicate_labels_and_shows_the_full_scope() {
        use memory_sync::{
            AcceptedReview, CheckRequest, ReviewCheck, ReviewRole, ReviewStep, ReviewTeam,
        };
        let step = |note: &str, team: Option<&str>, role: &str| {
            let id = if team.is_some() { "D1" } else { "A1" };
            ReviewStep {
                request: AcceptedReview {
                    pointer: CheckRequest {
                        id: note.into(),
                        version: 2,
                        updated_at: Utc::now(),
                        reviewed_at: Utc::now(),
                        check_id: id.into(),
                    },
                    expected_sequence: 3,
                },
                title: "日期".into(),
                check: ReviewCheck {
                    id: id.into(),
                    kind: if team.is_some() { "delivery" } else { "answer" }.into(),
                    role: "主编".into(),
                    conversation: "月报".into(),
                    relation: if team.is_some() { "direct" } else { "cited" }.into(),
                    agent_id: Some(role.into()),
                    versions: vec![1],
                    files: vec![],
                    reason: "旧稿仍按签约日".into(),
                    action: "核对统计日期".into(),
                },
                team_id: team.map(str::to_owned),
                unavailable: None,
            }
        };
        let team = |id: &str| ReviewTeam {
            name: "月报".into(),
            team_id: id.into(),
            revision: "a".repeat(64),
            roles: ["a", "b"]
                .into_iter()
                .map(|agent| ReviewRole {
                    agent_id: agent.into(),
                    session_id: format!("{id}-{agent}"),
                    name: "主编".into(),
                    files: vec![format!("{id}-{agent}.md")],
                })
                .collect(),
        };
        let mut stale = step("archived", None, "a");
        stale.unavailable = Some("会话已归档".into());
        let mut plan = ReviewPlan {
            workspace: "/project".into(),
            generated_at: Utc::now().to_rfc3339(),
            incomplete: false,
            items: vec![
                step("east", Some("one"), "a"),
                step("west", Some("two"), "b"),
                step("north", Some("one"), "a"),
                step("answer", None, "a"),
                stale,
            ],
            teams: vec![team("one"), team("two")],
        };
        let render = |plan: &ReviewPlan| {
            let mut out = Vec::new();
            write_plan(&mut out, plan, false).unwrap();
            String::from_utf8(out).unwrap()
        };
        let text = render(&plan);
        for token in [
            "已采纳建议 · 5 条",
            "日期 (east) · v2 · 交付 D1 · 处理序号 3",
            "暂不可用 · 会话已归档",
            "aris memory sync --check answer 2 A1",
            "完整更新范围 · 2 个团队 · 4 个角色",
            "建议涉及 · 主编 (a) · 会话 one-a",
            "额外角色 · 主编 (a) · 会话 two-a",
            "文件  two-a.md",
            "aris team estimate --accepted --team one --team two",
        ] {
            assert!(text.contains(token), "{token}");
        }
        assert_eq!(text.matches("建议涉及").count(), 2);
        assert!(!text.contains("--check archived"));
        let mut out = Vec::new();
        write_plan(&mut out, &plan, true).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out).unwrap(),
            serde_json::to_value(&plan).unwrap()
        );
        plan.incomplete = true;
        let text = render(&plan);
        assert!(text.contains("计划可能不完整"));
        assert!(!text.contains("aris team estimate"));
    }

    #[test]
    fn scopes_watch_and_unwatch_to_note_ids_and_keeps_the_rest() {
        let mut current = state();
        current.paused = true;
        let opts = parse(&["--watch", "c", "--unwatch", "b", "--json"]).unwrap();
        assert!(opts.json);
        let change = opts.selection(&current).unwrap().unwrap();
        assert_eq!(change.revision, "fresh");
        assert_eq!(change.note_ids, ["a", "c"]);
        assert_eq!(change.budget_usd, Some(0.5));
        assert!(change.paused);
        let opts = parse(&["--watch", "a", "b", "--watch", "c", "--resume"]).unwrap();
        assert_eq!(opts.watch, ["a", "b", "c"]);
        assert!(!opts.selection(&current).unwrap().unwrap().paused);
        for flags in [
            &["--pause", "--resume"][..],
            &["--off", "--watch", "a"],
            &["--off", "--profile", "kei"],
        ] {
            assert!(parse(flags).is_err());
        }
        for flags in [
            &["--unwatch", "missing"][..],
            &["--watch", "a", "--unwatch", "a"],
        ] {
            assert!(parse(flags).unwrap().selection(&current).is_err());
        }
    }

    #[test]
    fn fresh_opt_in_needs_a_ready_priced_binding_and_valid_cap_even_after_the_last_note_was_removed(
    ) {
        let mut current = state();
        current.notes.retain(|n| !n.enabled);
        let choose = |tail: &[&str]| {
            let flags = [&["--watch", "c"][..], tail].concat();
            parse(&flags).unwrap()
        };
        for options in [
            &[][..],
            &["--profile", "kei"],
            &["--budget-usd", "1"],
            &["--profile", "kei", "--budget-usd", "0"],
            &["--profile", "kei", "--budget-usd", "NaN"],
        ] {
            assert!(choose(options).selection(&current).is_err());
        }
        let opts = choose(&["--profile", "kei", "--budget-usd", "0.09"]);
        let change = opts.selection(&current).unwrap().unwrap();
        assert_eq!(change.note_ids, ["c"]);
        assert_eq!(change.budget_usd, Some(0.09));
        assert_eq!(change.model.as_deref(), Some("original"));
        current.profiles[0].priced = false;
        assert!(opts.selection(&current).is_err());
        current.profiles[0].priced = true;
        current.profiles[0].ready = false;
        assert!(opts.selection(&current).is_err());
    }

    #[test]
    fn pins_the_model_and_permits_withdrawal_if_access_is_lost() {
        let mut current = state();
        current.profiles[0].model = "changed".into();
        assert!(parse(&["--watch", "c"])
            .unwrap()
            .selection(&current)
            .is_err());
        let rebind = parse(&["--profile", "kei"])
            .unwrap()
            .selection(&current)
            .unwrap()
            .unwrap();
        assert_eq!(rebind.model.as_deref(), Some("changed"));
        current.profiles.clear();
        current.can_review = false;
        let change = |args: &[&str]| parse(args).unwrap().selection(&current).unwrap().unwrap();
        assert!(change(&["--pause"]).paused);
        let subset = change(&["--unwatch", "a"]);
        assert_eq!(subset.note_ids, ["b"]);
        assert_eq!(subset.model.as_deref(), Some("original"));
        assert!(!subset.paused);
        let off = change(&["--off"]);
        assert!(off.note_ids.is_empty() && off.model.is_none() && off.budget_usd.is_none());
    }

    #[test]
    fn shows_the_full_report_usage_and_model_receipt_in_text_and_json() {
        let mut current = state();
        current.notes[0].status = Status::Complete;
        current.notes[0].result = Some(Review {
            version: 4,
            at: Utc::now(),
            report: Some("核对月报。\n更新第二张表。".into()),
            summary: None,
            checks: Vec::new(),
            decisions: Vec::new(),
            model: "original".into(),
            returned_model: Some("actual".into()),
            input_tokens: Some(123),
            output_tokens: Some(12),
            estimated_usd: 0.05,
            reserved: true,
        });
        let mut out = Vec::new();
        write(&mut out, &current, false).unwrap();
        let text = String::from_utf8(out).unwrap();
        for token in [
            "只提醒",
            "待复核",
            "已复核",
            "每日上限 0.5 USD",
            "预留 0.05 USD",
            "指派 original · 回执 actual",
            "输入 123 tokens",
            "核对月报。\n更新第二张表。",
        ] {
            assert!(text.contains(token), "{token}");
        }
        let mut out = Vec::new();
        write(&mut out, &current, true).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&out).unwrap(),
            serde_json::to_value(current).unwrap()
        );
    }

    #[tokio::test]
    async fn recording_a_decision_uses_the_receipt_not_a_live_answer_and_preserves_history() {
        use serde_json::{json, Value};
        let root = tempfile::tempdir().unwrap();
        let mut config = AppConfig::builtin_default();
        config.paths.outer_home = root.path().join("profile").display().to_string();
        let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
        let memory = &rt.project_memory;
        let home = memory.home();
        std::fs::create_dir_all(home).unwrap();
        let first = memory.save("月报", "按签收日", None).unwrap();
        let id = first.id.as_str();
        let head = memory
            .save(
                "月报",
                "按入库日",
                Some((id, &first.updated_at.to_rfc3339())),
            )
            .unwrap();
        // A previously issued recommendation, with no matching live session,
        // price list or model credentials in this inspection-only runtime.
        let receipt = json!({
            "schema": 1, "project": home.file_name().unwrap().to_str().unwrap(),
            "generation": 1, "paused": true, "profile_id": "kei", "model": "review",
            "budget_usd": 1.0, "day": Utc::now().date_naive(), "spent_usd": 0.2,
            "watched": {(id): {"after": 1, "record": {
                "version": 2, "status": "complete", "bindings": {"A1": "a".repeat(64), "D1":"b".repeat(64)},
                "result": {
                    "version": 2, "at": Utc::now(), "model": "review", "returned_model": "actual",
                    "report": "日期有变化", "estimated_usd": 0.2, "reserved": false,
                    "checks": [{"id":"A1", "kind":"answer", "conversation":"月报整理", "role":"助手",
                        "relation":"searched", "versions":[1],"files":[],
                        "reason":"原文仍按签收日", "action":"改按入库日核算"},
                        {"id":"D1","kind":"delivery","conversation":"月报整理","role":"主编",
                        "agent_id":"editor","relation":"direct","versions":[1],"files":["report.md"],
                        "reason":"原稿仍按签收日","action":"修订文件"}]
                }
            }}}
        });
        std::fs::write(
            home.join("memory-rechecks.json"),
            serde_json::to_vec(&receipt).unwrap(),
        )
        .unwrap();
        let run = |args: &[&str]| -> Result<String> {
            let mut out = Vec::new();
            parse(args)?.run(&rt, &mut out)?;
            Ok(String::from_utf8(out)?)
        };
        let check = &["--check", id, "2", "A1"][..];
        assert!(run(check).is_err());
        assert!(run(&[]).unwrap().contains("待处理 · 处理序号 0"));
        let accept = [
            check,
            &[
                "--decide",
                "accepted",
                "--expected-sequence",
                "0",
                "--comment",
                "已核实",
                "--json",
            ],
        ]
        .concat();
        let log: Value = serde_json::from_str(&run(&accept).unwrap()).unwrap();
        assert_eq!(log["events"][0]["via"], "cli");
        assert_eq!(log["events"][0]["sequence"], 1);
        assert_eq!(log["events"][0]["note"], "已核实");
        assert!(run(&[]).unwrap().contains("已采纳 · 处理序号 1"));
        let path = home.join("memory-rechecks.json");
        let saved = std::fs::read(&path).unwrap();
        let report = run(&["--plan", "--json"]).unwrap();
        assert!(!report.contains("已核实"));
        let report: Value = serde_json::from_str(&report).unwrap();
        assert_eq!(report["items"][0]["request"]["expected_sequence"], 1);
        assert_eq!(report["items"][0]["request"]["pointer"]["id"], id);
        assert!(report["items"][0]["unavailable"].is_string());
        assert_eq!(report["teams"], json!([]));
        assert!(run(&["--plan"]).unwrap().contains("暂不可用"));
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        let complete = |sequence| {
            run(&[
                check,
                &["--decide", "completed", "--expected-sequence", sequence],
            ]
            .concat())
        };
        assert!(complete("0").is_err());
        let reply = complete("1").unwrap();
        assert!(run(&["--plan"]).unwrap().contains("暂无已采纳"));
        assert!(
            reply.contains("处理序号 2") && reply.contains("已完成") && reply.contains("命令行")
        );
        assert_eq!(memory.list().unwrap(), [head.clone()]);
        assert_eq!(memory_sync::snapshot(&rt).unwrap().spent_usd, 0.2);
        let initial = run(&[
            "--check",
            id,
            "2",
            "D1",
            "--decide",
            "accepted",
            "--expected-sequence",
            "0",
            "--comment",
            "仅本机查看",
        ])
        .unwrap();
        assert!(initial.contains(&format!("aris memory sync --batches {id} 2 D1")));
        run(&[
            "--check",
            id,
            "2",
            "D1",
            "--decide",
            "completed",
            "--expected-sequence",
            "1",
        ])
        .unwrap();
        memory
            .save(
                "月报",
                "按确认日",
                Some((id, &head.updated_at.to_rfc3339())),
            )
            .unwrap();
        assert!(complete("2").is_err());
        let history: Value =
            serde_json::from_str(&run(&["--decisions", id, "--json"]).unwrap()).unwrap();
        let answer = history
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["check"]["id"] == "A1")
            .unwrap();
        assert_eq!(answer["version"], 2);
        assert_eq!(answer["events"][0], log["events"][0]);
        assert_eq!(answer["events"][1]["status"], "completed");
        // A later edit must not rebind the old D1 to a different version.
        let ledger = std::fs::read(&path).unwrap();
        let batches = run(&["--batches", id, "v2", "D1", "--json"]).unwrap();
        assert!(!batches.contains("仅本机查看"));
        let batches: Value = serde_json::from_str(&batches).unwrap();
        assert_eq!(batches["pointer"]["id"], id);
        assert_eq!(batches["pointer"]["version"], 2);
        assert_eq!(
            batches["pointer"]["updated_at"],
            serde_json::json!(head.updated_at)
        );
        assert_eq!(
            batches["pointer"]["reviewed_at"],
            receipt["watched"][id]["record"]["result"]["at"]
        );
        assert_eq!(batches["pointer"]["check_id"], "D1");
        assert_eq!(batches["batches"], serde_json::json!([]));
        assert!(run(&["--batches", id, "2", "D1"])
            .unwrap()
            .contains("暂无可核对的更新批次"));
        for (version, check) in [
            ("3", "D1"),
            ("2", "D2"),
            ("2", "A1"),
            ("2", "D01"),
            ("bad", "D1"),
        ] {
            assert!(run(&["--batches", id, version, check]).is_err());
        }
        assert!(run(&[
            "--batches",
            id,
            "2",
            "D1",
            "--batch",
            "3a535bdb-a0df-4a1d-83ac-6f1b84ac65c3"
        ])
        .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), ledger);
        let text = run(&["--decisions", id]).unwrap();
        for token in [
            "v2 · A1",
            "月报整理 · 助手",
            "回执 actual",
            "已采纳",
            "已核实",
            "已完成",
        ] {
            assert!(text.contains(token), "{token}");
        }
    }

    #[tokio::test]
    async fn inspection_only_reads_local_state() {
        let root = tempfile::tempdir().unwrap();
        let mut config = AppConfig::builtin_default();
        config.paths.outer_home = root.path().join("profile").display().to_string();
        let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
        let before = memory_sync::snapshot(&rt).unwrap();
        let mut out = Vec::new();
        parse(&["--plan", "--json"])
            .unwrap()
            .run(&rt, &mut out)
            .unwrap();
        let empty: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(empty["workspace"], before.workspace);
        assert_eq!(empty["items"], serde_json::json!([]));
        assert_eq!(empty["teams"], serde_json::json!([]));
        for flags in [&[][..], &["--json"]] {
            let options = parse(flags).unwrap();
            assert!(options.selection(&before).unwrap().is_none());
            options.run(&rt, Vec::new()).unwrap();
        }
        assert_eq!(
            memory_sync::snapshot(&rt).unwrap().revision,
            before.revision
        );
    }
}
