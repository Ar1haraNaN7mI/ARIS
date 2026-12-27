//! Edit the stored project policy against a single local snapshot. Only the
//! scheduler can start a review, and only for a version after opt-in.
use anyhow::{ensure, Context, Result};
use aris_core::{
    memory_sync::{self, Selection, Snapshot, Status},
    Runtime,
};
use std::{collections::HashSet, io::Write};

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "省略修改选项时，仅查看本地设置、记忆 ID、KEI 档案和最近复核结果。
首次开启  aris memory sync --watch <NOTE_ID> --profile <PROFILE_ID> --budget-usd 0.20
增减记忆  aris memory sync --watch <NOTE_ID> --unwatch <OTHER_ID>
查看影响  aris memory updates --pending
核对来源  aris memory sync --check <NOTE_ID> 4 A1

新开启的记忆从下次变更起生效。若有回答或交付受影响，调度器会将新旧记忆、相关回答或交付路径发给绑定的 KEI 模型，只生成建议。暂停后已发出的请求照常结算。"
)]
pub(crate) struct Options {
    /// 为指定记忆开启复核，保留其他记忆的选择。可重复
    #[arg(long, value_name = "NOTE_ID", num_args = 1..)]
    watch: Vec<String>,
    /// 将指定记忆改回只提醒。可重复
    #[arg(long, value_name = "NOTE_ID", num_args = 1..)]
    unwatch: Vec<String>,
    /// 暂停新请求，保留复核清单和预算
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
    /// 将全部记忆改回只提醒，移除复核模型和上限，保留当日用量
    #[arg(long, conflicts_with_all = ["watch", "unwatch", "pause", "resume", "profile", "budget_usd"])]
    off: bool,
    /// 在本地核对指定版本的一条 KEI 建议，定位原回答或交付
    #[arg(long, value_names = ["NOTE_ID", "VERSION", "CHECK_ID"], num_args = 3, action = clap::ArgAction::Set,
          conflicts_with_all = ["watch", "unwatch", "pause", "resume", "profile", "budget_usd", "off"])]
    check: Vec<String>,
    /// 输出完整本地快照 JSON
    #[arg(long)]
    json: bool,
}

impl Options {
    pub(super) fn run(self, runtime: &Runtime, out: impl Write) -> Result<()> {
        let current = memory_sync::snapshot(runtime)?;
        if !self.check.is_empty() {
            let request = check_request(&current, &self.check)?;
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
                writeln!(
                    out,
                    "  第 {} 条来源  aris memory sync --check {} {} {}",
                    i + 1,
                    n.note.id,
                    r.version,
                    check.id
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
    async fn inspection_only_reads_local_state() {
        let root = tempfile::tempdir().unwrap();
        let mut config = AppConfig::builtin_default();
        config.paths.outer_home = root.path().join("profile").display().to_string();
        let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
        let before = memory_sync::snapshot(&rt).unwrap();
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
