use super::{
    apply_cli_overrides, boot_foreground, boot_tui, llm_ready, load_app_config, require_api_key,
    run_headless, Cli,
};
use anyhow::{Context, Result};
use aris_core::{
    project_memory::{
        impact::{Impact, ImpactRow},
        Actor, Kind, ProjectMemory, RecallPolicy, Revision,
    },
    projects,
};
use aris_tui::{run_tui, TuiOptions};
use clap::Subcommand;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(crate) mod balance;
pub(crate) mod branches;
pub(crate) mod budget;
mod combine;
pub(crate) mod history_policy;
mod inbox;
mod labels;
mod milestones;
pub(crate) mod partial;
pub(crate) mod policy;
mod proposals;
pub(crate) mod recall;
mod sync;
mod updates;

pub fn last_team(runtime: &aris_core::Runtime) -> Result<String> {
    runtime
        .teams
        .list()?
        .into_iter()
        .map(|team| {
            // A late worker/reviewer event in another team must not hijack the next user turn.
            let at = team
                .events
                .iter()
                .rev()
                .find(|e| {
                    matches!(
                        e.kind.as_str(),
                        "admin_started" | "user_message" | "message_queued"
                    )
                })
                .map(|e| &e.at)
                .unwrap_or(&team.created_at);
            (chrono::DateTime::parse_from_rfc3339(at).ok(), team.id)
        })
        .max()
        .map(|(_, id)| id)
        .context("no teams in this project. Start with: aris team admin <message>")
}

#[derive(Debug, Clone, Subcommand)]
pub enum ProjectCmd {
    /// 查看或调整本项目所有会话和智能体共用的模型预算
    Budget(budget::Options),
    /// 按密钥查看 KEI 余额或设置派工前检查，默认只读本地配置
    Balance(balance::Options),
    /// List chats and team conversations together, pinned first
    History {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Create a workspace directory or register an existing one
    Create {
        path: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Show registered projects
    List {
        #[arg(long)]
        json: bool,
    },
    /// Open a project directory or a unique registered name in the TUI
    Open {
        path: PathBuf,
        #[arg(long)]
        new: bool,
    },
}

pub async fn run(cli: &Cli, workspace: &Path, action: ProjectCmd) -> Result<()> {
    let config = load_app_config(workspace, cli.config.as_ref())?;
    let home = config.resolve_outer_home()?;
    match action {
        ProjectCmd::Balance(options) => {
            let path = workspace.to_owned();
            let runtime = tokio::task::spawn_blocking(move || {
                aris_core::Runtime::open_for_inspection(config, path)
            })
            .await??;
            let report = options.apply(runtime).await?;
            options.write(&report, std::io::stdout().lock())?;
        }
        ProjectCmd::Budget(options) => {
            let path = workspace.to_owned();
            let budget = tokio::task::spawn_blocking(move || {
                let runtime = aris_core::Runtime::open_for_inspection(config, path)?;
                options.apply(&runtime)
            })
            .await??;
            options.write(&budget, std::io::stdout().lock())?;
        }
        ProjectCmd::History { all, json } => {
            let store = aris_core::SessionStore::with_dir(home.join("sessions"));
            let rows = projects::history_with_archived(
                &store,
                workspace,
                &workspace.join(config.paths.workspace_outer),
                all,
            )?;
            if json {
                println!("{}", serde_json::to_string(&rows)?);
            } else {
                for row in rows {
                    let pin = if row.pinned { " [pinned]" } else { "" };
                    let archive = if row.archived { " [archived]" } else { "" };
                    println!("{}\t{}\t{}{pin}{archive}", row.kind, row.id, row.name);
                }
            }
        }
        ProjectCmd::Create { path, json } => {
            let p = projects::create(&home, &workspace.join(path))?;
            if json {
                println!("{}", serde_json::to_string(&p)?)
            } else {
                println!(
                    "{}\nOpen with: aris project open \"{}\"",
                    p.path.display(),
                    p.path.display()
                );
            }
        }
        ProjectCmd::List { json } => {
            let projects = projects::list(&home)?;
            if json {
                println!("{}", serde_json::to_string(&projects)?)
            } else {
                if projects.is_empty() {
                    println!("No projects yet. Create one with: aris project create <directory>")
                }
                for p in projects {
                    println!("{}\t{}", p.name, p.path.display())
                }
            }
        }
        ProjectCmd::Open { path, new } => {
            let p = projects::resolve(&home, workspace, &path)?;
            chat(cli, &p.path, None, new, None, false).await?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Subcommand)]
pub enum MemoryCmd {
    /// 预览发送消息时会用到的项目记忆和入选原因。只读本地记录，不发送消息
    Preview(recall::Options),
    /// 查看记忆使用方式，设置常驻、自动、仅检索或智能体记忆的淡出天数
    Policy(policy::Options),
    /// 查看本项目的待审方案、记忆提醒和受影响的团队交付。仅查看本地记录
    Inbox {
        /// 输出完整的待审清单 JSON
        #[arg(long)]
        json: bool,
    },
    /// 核对各会话、智能体查阅的记忆版本及受影响的交付。只查本地记录
    Updates {
        /// 只看缺少新版查阅记录、新旧混用或涉及已删除记忆的会话，以及相关交付。排除归档和仅系统提供
        #[arg(long)]
        pending: bool,
        /// 输出相同范围的 JSON
        #[arg(long)]
        json: bool,
    },
    /// 查看或设置逐条记忆的自动复核。默认只提醒，命令本身不会发起模型请求
    Sync(sync::Options),
    /// 查看直接收到项目记忆或读取关联成果的回答与留存交付
    #[command(
        after_help = "查看记忆变更后需要核对的团队交付，请运行 aris team memory-impact <MEMORY_ID>"
    )]
    Impact {
        id: String,
        /// 限定一个记忆版本
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
        version: Option<u64>,
        /// 只列出回答中明确引用该记忆的记录
        #[arg(long)]
        cited: bool,
        /// 只列出读取过关联项目成果的记录，可与 --version、--cited 组合
        #[arg(long)]
        via_results: bool,
        #[arg(long)]
        json: bool,
    },
    /// 查看项目记忆时间线或某条记忆的所有版本，包含已删除的记忆
    #[command(visible_alias = "timeline")]
    History {
        id: Option<String>,
        #[command(flatten)]
        filter: labels::Filter,
        #[arg(long)]
        json: bool,
    },
    /// 查看或修改指定版本的标签，正文和历史版本号保持不变
    Label(labels::Edit),
    /// 给多条项目记忆保存里程碑快照，预览改动或一起恢复
    Milestone(milestones::Options),
    /// 查看和合并跨多条记忆的方案分支
    Branch(branches::Options),
    /// 对比未合并方案、历次提交、当前记忆和合并预览
    Proposals {
        id: String,
        /// 只读取指定方案，即使其他草案损坏也可单独核对
        #[arg(long)]
        proposal_id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 新建备选方案，或在指定方案上继续修改。正式记忆保持不变
    Propose(proposals::Submit),
    /// 预演合并。核对结果后加 --yes 才会写入正式记忆
    MergeProposal(proposals::Merge),
    /// 合并同一条记忆的多份方案。默认只预演，确认后合为一个正式版本
    MergeProposals(combine::Merge),
    /// 丢弃指定方案及其全部提交，保留正式记忆和其他方案
    DiscardProposal {
        id: String,
        proposal_id: String,
        /// 方案最新版本号，见 aris memory proposals <ID>
        #[arg(value_parser = clap::value_parser!(u64).range(1..))]
        version: u64,
        /// 确认丢弃
        #[arg(long)]
        yes: bool,
    },
    /// 整版回滚或用 --preview 选择标题和部分正文。仅检索会保留，常驻需重新设置
    #[command(after_help = "省略选项会立即恢复整版。局部回滚先预览，再提交需要恢复的部分。
预览差异    aris memory rollback <ID> <版本> --preview
只恢复标题  aris memory rollback <ID> <版本> --digest <预览摘要> --title
恢复两处    aris memory rollback <ID> <版本> --digest <预览摘要> --part 2,3
标题和正文可以一起选择。记忆已变化时，请重新预览并核对编号。")]
    Rollback {
        id: String,
        #[arg(value_parser = clap::value_parser!(u64).range(1..))]
        version: u64,
        #[command(flatten)]
        partial: partial::Options,
    },
    /// Permanently erase the version history of a deleted note
    Purge {
        id: String,
        /// Confirm the irreversible removal of all versions
        #[arg(long)]
        yes: bool,
    },
    /// Show the latest project memory review, including reversible merges
    Review {
        #[arg(long)]
        json: bool,
    },
    /// Undo a merge or dismiss a warning by its review issue ID
    Dismiss { id: String },
    /// List or search this project's notes
    List {
        query: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Create a note, or edit one by its exact ID
    Save {
        title: String,
        content: String,
        #[arg(long)]
        id: Option<String>,
    },
    /// 删除指定记忆，保留可恢复的版本历史，永久清除复核建议、处理记录和备注
    Delete { id: String },
}

fn issue_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Merged => "已合并",
        Kind::Duplicate => "疑似重复",
        Kind::Conflict => "冲突",
        Kind::Expired => "可能过期",
    }
}

fn actor_line(actor: &Actor) -> String {
    let who = match actor.kind.as_str() {
        "user" => "用户",
        "agent" => "智能体",
        _ => "操作者未知",
    };
    let via = match actor.via.as_str() {
        "panel" => "项目记忆面板",
        "cli" => "命令行",
        "chat" => "独立聊天",
        "team" => "协作会话",
        _ => "旧版未记录来源",
    };
    let mut parts = vec![who.to_owned(), via.to_owned()];
    let mut add = |label: &str, name: Option<&str>, id: Option<&str>| match (name, id) {
        (Some(name), Some(id)) if name != id => parts.push(format!("{label} {name} ({id})")),
        (Some(value), _) | (_, Some(value)) => parts.push(format!("{label} {value}")),
        _ => {}
    };
    add("团队", actor.team_name.as_deref(), actor.team_id.as_deref());
    add(
        "会话",
        actor.session_name.as_deref(),
        actor.session_id.as_deref(),
    );
    add(
        if actor.kind == "user" {
            "对话对象"
        } else {
            "角色"
        },
        actor.agent_name.as_deref(),
        actor.agent_id.as_deref(),
    );
    add("模型", actor.model.as_deref(), None);
    if let Some(choice) = actor.assignment.as_deref().filter(|c| {
        actor.kind == "agent" && actor.via == "team" && actor.model.as_ref() == Some(&c.model)
    }) {
        use crate::team_output::{category_label, choice_reason, partner_labels};
        let paired = choice.collaboration.as_ref();
        let reason = choice_reason(
            choice.mode,
            choice.reason,
            paired,
            choice.quality.is_some(),
            choice.key_fit.is_some(),
            choice.route_load.is_some(),
        );
        parts.push(format!(
            "写入时选模 {} · {reason}",
            category_label(&choice.category)
        ));
        if let Some(row) = paired {
            parts.push(format!(
                "计划上游 {} · 同组采纳 {} 份，返工 {} 份",
                partner_labels(&row.inputs),
                row.adopted,
                row.revise
            ));
            if let Some(stats) = row.efficiency {
                parts.push(crate::team_output::efficiency_label(stats));
            }
        }
    }
    if let Some(e) = &actor.evidence {
        let kind = if e.kind == "decision" {
            "确认结论"
        } else {
            "协作交付"
        };
        parts.push(format!(
            "{kind} {} → {} · {} · {} · 通道 {} · 原文 {} · 关联 {}",
            e.from_name, e.to_name, e.topic, e.at, e.tunnel_id, e.message_id, e.related_id
        ));
    }
    parts.join(" · ")
}

fn show_history(
    store: &ProjectMemory,
    id: Option<&str>,
    filter: labels::Filter,
    json: bool,
    mut out: impl Write,
    mut warnings: impl Write,
) -> Result<()> {
    let (versions, unavailable) = match id {
        Some(id) => (store.history(Some(id))?, 0),
        None => store.timeline()?,
    };
    if unavailable > 0 {
        writeln!(
            warnings,
            "有 {unavailable} 条项目记忆的历史暂时无法读取，已跳过。"
        )?;
    }
    let tags = store.version_labels(&versions)?;
    if !tags.labels_unavailable.is_empty() {
        writeln!(
            warnings,
            "有 {} 条记忆的版本标签暂时无法读取。按标签筛选会跳过这些记忆。",
            tags.labels_unavailable.len()
        )?;
    }
    let rows = filter.select(&versions, &tags);
    if json {
        serde_json::to_writer(&mut out, &rows)?;
        writeln!(out)?;
    } else if !rows.is_empty() {
        let policy = history_policy::for_versions(store, &versions).ok();
        if policy.is_none() {
            writeln!(warnings, "记忆使用设置暂时无法读取，以下仍显示历史版本。")?;
        }
        write_history_rows(out, &versions, &rows, policy.as_ref())?;
    } else if unavailable == 0 && versions.is_empty() {
        writeln!(out, "暂无项目记忆历史。")?;
    } else if !versions.is_empty() {
        writeln!(out, "未找到符合标签条件的可读版本。")?;
    }
    Ok(())
}

#[cfg(test)]
fn write_history(out: impl Write, versions: &[Revision]) -> Result<()> {
    let tags = Default::default();
    let rows = labels::Filter::default().select(versions, &tags);
    write_history_rows(out, versions, &rows, None)
}

fn write_history_rows(
    mut out: impl Write,
    versions: &[Revision],
    rows: &[labels::Row<'_>],
    policy: Option<&RecallPolicy>,
) -> Result<()> {
    let states: std::collections::HashMap<_, _> = policy
        .into_iter()
        .flat_map(|policy| &policy.items)
        .map(|state| ((state.id.as_str(), state.updated_at), state))
        .collect();
    // Project history is interleaved. Resolve each note in version order
    // once, including chains of restores of already confirmed text.
    let mut ordered = versions.iter().collect::<Vec<_>>();
    ordered.sort_unstable_by_key(|v| v.version);
    let mut by_version = std::collections::HashMap::new();
    let mut sources = std::collections::HashMap::new();
    for v in ordered {
        let id = v.entry.id.as_str();
        by_version.insert((id, v.version), v);
        let prior = match v.action.as_str() {
            "confirmed" => v.version.checked_sub(1),
            "rollback" => v.restored_from.filter(|n| *n < v.version),
            _ => None,
        };
        let Some(target) = prior.and_then(|n| by_version.get(&(id, n))).copied() else {
            continue;
        };
        if v.actor.kind != "user"
            || v.entry.source != "user"
            || target.action == "deleted"
            || target.entry.title != v.entry.title
            || target.entry.content != v.entry.content
            || (v.action == "confirmed"
                && (target.entry.source != "agent"
                    || target.actor.kind != "agent"
                    || !matches!(target.action.as_str(), "created" | "edited")))
        {
            continue;
        }
        let trace = if v.action == "confirmed" {
            (target, Some(v))
        } else {
            sources
                .get(&(id, target.version))
                .copied()
                .unwrap_or((target, None))
        };
        sources.insert((id, v.version), trace);
    }
    for row in rows {
        let v = row.revision;
        let note = &v.entry;
        let action = match v.action.as_str() {
            "created" => "创建",
            "edited" if v.partial_restore.is_some() => "局部回滚",
            "edited" => "修改",
            "confirmed" => "用户确认",
            "deleted" => "删除（可恢复）",
            "rollback" => "回滚",
            "legacy" => "旧版快照",
            other => other,
        };
        let target = v
            .restored_from
            .map(|n| format!("至 v{n}"))
            .unwrap_or_default();
        writeln!(
            out,
            "{}  {}  v{}  {action}{target}",
            note.updated_at.to_rfc3339(),
            note.id,
            v.version
        )?;
        if let Some(state) = states.get(&(note.id.as_str(), note.updated_at)) {
            writeln!(out, "当前用法  {}", history_policy::description(state))?;
        }
        if row.labels_unavailable {
            writeln!(out, "标签    暂时无法读取")?;
        } else if !row.labels.is_empty() {
            writeln!(out, "标签    {}", row.labels.join(" · "))?;
        }
        if let Some(mark) = &v.milestone {
            writeln!(out, "快照 ID  {} · 恢复批次 ID  {}", mark.id, mark.batch)?;
        }
        writeln!(out, "{}", actor_line(&v.actor))?;
        let (source, confirmation) = sources
            .get(&(note.id.as_str(), v.version))
            .copied()
            .unwrap_or((v, None));
        if let Some(ack) = confirmation.filter(|ack| ack.version != v.version) {
            writeln!(
                out,
                "原文确认  v{} · {}",
                ack.version,
                actor_line(&ack.actor)
            )?;
        }
        if source.version != v.version {
            writeln!(
                out,
                "正文来源  v{} · {}",
                source.version,
                actor_line(&source.actor)
            )?;
        }
        if let Some(change) = &source.partial_restore {
            writeln!(
                out,
                "局部来源  以 v{} 为基础，从 v{} 恢复{}",
                change.base_version,
                change.from_version,
                partial::selection(change.title, &change.parts)
            )?;
        }
        let mut show_submissions = false;
        for origin in source.proposal.iter().chain(&source.proposals) {
            let adjustment = if origin.adjusted {
                "合并结果与最新提交有差异"
            } else {
                "与最新提交一致"
            };
            writeln!(
                out,
                "合并方案  {} ({}) · 方案 v{} · 基线 v{} · {adjustment}",
                origin.name, origin.id, origin.version, origin.base_version
            )?;
            writeln!(out, "方案创建  {}", actor_line(&origin.creator))?;
            writeln!(out, "本次提交  {}", actor_line(&origin.author))?;
            if let Some(name) = &origin.branch {
                write!(out, "方案分支  {name}")?;
                if let Some(batch) = &origin.branch_batch {
                    write!(out, " · 合并批次 ID  {batch}")?;
                }
                writeln!(out)?;
            }
            show_submissions |= origin.versions.len() > 1 || origin.adjusted;
        }
        if show_submissions || !source.proposals.is_empty() {
            writeln!(
                out,
                "查看方案各次原文  aris memory history {} --json",
                note.id
            )?;
        }
        let previous = by_version.get(&(note.id.as_str(), v.version.saturating_sub(1)));
        if let Some(prev) = previous.filter(|p| p.entry.title != note.title) {
            writeln!(out, "原标题  {}", prev.entry.title)?;
        }
        writeln!(out, "标题    {}", note.title)?;
        match previous {
            Some(prev) if prev.entry.content != note.content => {
                writeln!(
                    out,
                    "修改前\n{}\n修改后\n{}",
                    prev.entry.content, note.content
                )?;
            }
            Some(_) if v.action != "rollback" => writeln!(out, "正文未变")?,
            _ => writeln!(out, "正文\n{}", note.content)?,
        }
        writeln!(out)?;
    }
    Ok(())
}

pub fn memory(cli: &Cli, workspace: &Path, action: MemoryCmd) -> Result<()> {
    let config = load_app_config(workspace, cli.config.as_ref())?;
    // The interactive and foreground hosts both perform startup recovery.
    // Reports and policy edits only need committed local state.
    if let MemoryCmd::Preview(options) = action {
        let runtime = aris_core::Runtime::open_for_inspection(config, workspace.to_owned())?;
        return options.run(&runtime, std::io::stdout().lock());
    }
    if let MemoryCmd::Policy(options) = action {
        let runtime = aris_core::Runtime::open_for_inspection(config, workspace.to_owned())?;
        return options.run(&runtime.project_memory, std::io::stdout().lock());
    }
    if let MemoryCmd::Branch(ref options) = action {
        if options.is_progress() {
            let runtime = aris_core::Runtime::open_for_inspection(config, workspace.to_owned())?;
            return options.progress(&runtime, std::io::stdout().lock());
        }
    }
    if let MemoryCmd::Inbox { json } = action {
        let runtime = aris_core::Runtime::open_for_inspection(config, workspace.to_owned())?;
        let report = aris_core::synthesis::impact::review_inbox(&runtime)?;
        return inbox::write(std::io::stdout().lock(), &report, json);
    }
    if let MemoryCmd::Updates { json, pending } = action {
        let runtime = aris_core::Runtime::open_for_inspection(config, workspace.to_owned())?;
        let report = aris_core::synthesis::impact::tracked_updates(&runtime)?;
        return updates::write(std::io::stdout().lock(), report, pending, json);
    }
    if let MemoryCmd::Sync(options) = action {
        let runtime = aris_core::Runtime::open_for_inspection(config, workspace.to_owned())?;
        return options.run(&runtime, std::io::stdout().lock());
    }
    let home = config.resolve_outer_home()?;
    run_memory(
        &home,
        workspace,
        &workspace.join(config.paths.workspace_outer),
        action,
    )
}

fn receipt_labels(row: &ImpactRow) -> Vec<&'static str> {
    let mut labels = Vec::new();
    if row.provided {
        labels.push("系统提供");
    }
    if row.searched {
        labels.push("检索命中");
    }
    if row.cited {
        labels.push("明确引用");
    }
    if !row.via_results.is_empty() {
        labels.push("经项目成果");
    }
    if row.delivery {
        labels.push("最终聊天稿");
    }
    if row.active {
        labels.push("进行中");
    }
    labels
}

fn write_impact(mut out: impl Write, report: &Impact) -> Result<()> {
    let state = if report.deleted {
        "已删除"
    } else {
        "当前"
    };
    writeln!(
        out,
        "{}  {state} v{} · 本机已保存的会话记录",
        report.id, report.latest_version
    )?;
    if report.incomplete {
        writeln!(out, "部分记录无法读取，以下为可核对的结果。")?;
    }
    if report.rows.is_empty() {
        writeln!(out, "没有匹配的记录。")?;
    }
    for row in &report.rows {
        let source = &row.source;
        let mut labels = receipt_labels(row);
        if source.archived {
            labels.push("已归档");
        }
        writeln!(
            out,
            "{}  v{}  {} · {}  {}",
            row.at.to_rfc3339(),
            row.version,
            source.name,
            source.agent_name.as_deref().unwrap_or("独立聊天"),
            labels.join(" · ")
        )?;
        write!(
            out,
            "  {} {}  会话 {}",
            source.kind, source.id, source.session_id
        )?;
        if let Some(model) = &row.model_id {
            write!(out, "  模型 {model}")?;
        }
        write!(out, "  轮次 {}", row.turn_id)?;
        if let Some(answer) = &row.assistant_id {
            write!(out, "  回答 {answer}")?;
        }
        writeln!(out)?;
        for publication in &row.via_results {
            writeln!(out, "  {}", crate::team_impact::result_source(publication))?;
            if !source.archived && !row.active && row.assistant_id.is_some() {
                writeln!(
                    out,
                    "  对比  aris team result-diff {} {} {}",
                    source.session_id, row.turn_id, publication.result_id
                )?;
            }
        }
    }
    Ok(())
}

fn run_memory(
    home: &Path,
    workspace: &Path,
    workspace_outer: &Path,
    action: MemoryCmd,
) -> Result<()> {
    let store = ProjectMemory::open(home, workspace)?;
    let revision = |id: &str| -> Result<String> {
        let entry = store
            .list()?
            .into_iter()
            .find(|note| note.id == id)
            .context("此项目中未找到该记忆，请使用 aris memory list 查看完整 ID")?;
        Ok(entry.updated_at.to_rfc3339())
    };
    let latest = |id: &str| -> Result<String> {
        let history = store.history(Some(id))?;
        let head = history
            .first()
            .context("找不到这条记忆的历史，请用 aris memory history 查看完整 ID")?;
        Ok(head.entry.updated_at.to_rfc3339())
    };
    match action {
        MemoryCmd::Preview(_)
        | MemoryCmd::Policy(_)
        | MemoryCmd::Inbox { .. }
        | MemoryCmd::Updates { .. }
        | MemoryCmd::Sync(_) => {
            unreachable!("handled before opening the note editor")
        }
        MemoryCmd::Impact {
            id,
            version,
            cited,
            via_results,
            json,
        } => {
            let sessions = aris_core::SessionStore::with_dir(home.join("sessions"));
            let mut report = store.impact(&id, &sessions, workspace_outer)?;
            if let Some(version) = version {
                anyhow::ensure!(
                    version <= report.latest_version,
                    "找不到这条记忆的 v{version}"
                );
                report.rows.retain(|row| row.version == version);
            }
            if cited {
                report.rows.retain(|row| row.cited);
            }
            if via_results {
                report.rows.retain(|row| !row.via_results.is_empty());
            }
            let mut out = std::io::stdout().lock();
            if json {
                serde_json::to_writer(&mut out, &report)?;
                writeln!(out)?;
            } else {
                write_impact(out, &report)?;
            }
        }
        MemoryCmd::History { id, filter, json } => show_history(
            &store,
            id.as_deref(),
            filter,
            json,
            std::io::stdout().lock(),
            std::io::stderr(),
        )?,
        MemoryCmd::Label(options) => options.run(&store, std::io::stdout().lock())?,
        MemoryCmd::Milestone(options) => options.run(&store, std::io::stdout().lock())?,
        MemoryCmd::Branch(options) => options.run(&store, std::io::stdout().lock())?,
        MemoryCmd::Proposals {
            id,
            proposal_id,
            json,
        } => {
            let view = proposals::load_view(&store, &id, proposal_id.as_deref())?;
            proposals::write_view(std::io::stdout().lock(), &view, json)?;
        }
        MemoryCmd::Propose(args) => args.run(&store, revision)?,
        MemoryCmd::MergeProposal(args) => args.run(&store)?,
        MemoryCmd::MergeProposals(args) => args.run(&store, std::io::stdout().lock())?,
        MemoryCmd::DiscardProposal {
            id,
            proposal_id,
            version,
            yes,
        } => {
            anyhow::ensure!(yes, "将丢弃该方案的全部提交，请添加 --yes 确认。");
            store.discard_proposal(&id, &proposal_id, version, Actor::user("cli"))?;
            println!("已丢弃方案 {proposal_id}，正式记忆未变。");
        }
        MemoryCmd::Rollback {
            id,
            version,
            partial,
        } => {
            // Only a full restore can recover a deletion. A partial preview
            // needs the live timestamp, not a second copy of every revision.
            let stamp = if partial.full() { latest(&id)? } else { revision(&id)? };
            partial.run(&store, &id, version, &stamp, std::io::stdout().lock())?;
        }
        MemoryCmd::Purge { id, yes } => {
            anyhow::ensure!(
                yes,
                "永久清除将移除这条记忆的全部版本，无法恢复。请添加 --yes 确认。"
            );
            store.purge(&id, &latest(&id)?)?;
            println!("已永久清除 {id} 的全部记忆版本。");
        }
        MemoryCmd::Review { json } => {
            let (entries, review) = store.review_snapshot()?;
            if json {
                println!("{}", serde_json::to_string(&review)?);
            } else {
                let titles: std::collections::HashMap<_, _> = entries
                    .iter()
                    .map(|e| (e.id.as_str(), e.title.as_str()))
                    .collect();
                if review.issues.is_empty() {
                    println!("暂无合并或待确认的记忆。");
                }
                for issue in review.issues {
                    let label = issue_label(issue.kind);
                    let peer = issue
                        .related_id
                        .as_deref()
                        .and_then(|id| titles.get(id))
                        .map(|title| format!(" → {title}"))
                        .unwrap_or_default();
                    println!(
                        "{}\t{label}\t{}{peer}\n{}\n",
                        issue.id,
                        titles[issue.entry_id.as_str()],
                        issue.reason
                    );
                }
            }
        }
        MemoryCmd::Dismiss { id } => {
            store.dismiss(&id)?;
            println!("已撤销合并或忽略提醒，原文保留。");
        }
        MemoryCmd::List { query, json } => {
            let entries = store.search(query.as_deref().unwrap_or_default())?;
            if json {
                println!("{}", serde_json::to_string(&entries)?);
            } else {
                let counts = store.proposal_counts()?;
                for entry in entries {
                    println!("{}\t{}\t{}", entry.id, entry.title, entry.updated_at);
                    if let Some(count) = counts.get(&entry.id) {
                        println!("待合并方案 {count}  ·  aris memory proposals {}", entry.id);
                    }
                    println!("{}\n", entry.content);
                }
            }
        }
        MemoryCmd::Save { title, content, id } => {
            let time = id.as_deref().map(revision).transpose()?;
            let note = store.save_as(
                &title,
                &content,
                id.as_deref().zip(time.as_deref()),
                Actor::user("cli"),
            )?;
            println!("已保存 {}  {}", note.id, note.title);
        }
        MemoryCmd::Delete { id } => {
            store.delete_as(&id, &revision(&id)?, Actor::user("cli"))?;
            println!("已删除 {id}。用 aris memory history {id} 查看历史，使用 aris memory rollback {id} <版本号> 恢复正文。复核建议、处理记录和备注已清除。");
        }
    }
    Ok(())
}

pub async fn chat(
    cli: &Cli,
    workspace: &Path,
    message: Option<String>,
    new: bool,
    session: Option<&str>,
    json: bool,
) -> Result<()> {
    let boot = if message.is_some() {
        boot_foreground(workspace, cli.config.as_ref()).await?
    } else {
        boot_tui(workspace, cli.config.as_ref(), cli).await?
    };
    apply_cli_overrides(&boot.runtime, cli)?;
    if let Some(text) = message.as_deref() {
        anyhow::ensure!(!text.trim().is_empty(), "chat message is empty");
        require_api_key(&boot.runtime)?;
    }
    let project = projects::register(&boot.runtime.outer_home, workspace)?;
    let session_id = if new {
        None
    } else {
        boot.runtime.project_chat_id(session)?
    };
    if let Some(text) = message {
        return run_headless(boot.runtime, text, session_id, json, None, None, vec![]).await;
    }
    let opts = TuiOptions {
        model: boot.runtime.llm.config().model.clone(),
        cwd: project.path.display().to_string(),
        show_thinking: boot.runtime.config.tui.show_thinking,
        sidebar: boot.runtime.config.tui.sidebar,
        skill_names: boot.skills.list().into_iter().map(|s| s.name).collect(),
        plugin_names: super::plugin_ids(&boot.plugins),
        session_id,
        has_api_key: llm_ready(&boot.runtime),
        initial_prompt: None,
    };
    run_tui(boot.runtime, opts).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Commands;
    use clap::Parser;

    #[test]
    fn memory_timeline_alias_and_version_arguments() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["aris", "memory"].into_iter().chain(args.iter().copied()))
        };
        for alias in ["history", "timeline"] {
            let command = parse(&[alias, "item", "--json"]).unwrap().command;
            assert!(matches!(
                command,
                Some(Commands::Memory {
                    action: MemoryCmd::History { id: Some(id), json: true, .. }
                }) if id == "item"
            ));
            assert!(matches!(
                parse(&[alias]).unwrap().command,
                Some(Commands::Memory {
                    action: MemoryCmd::History {
                        id: None,
                        json: false,
                        ..
                    }
                })
            ));
        }
        assert!(parse(&["rollback", "item", "0"]).is_err());
        assert!(parse(&["impact", "item", "--version", "0"]).is_err());
        assert!(matches!(
            parse(&["impact", "item", "--version", "2", "--cited", "--json"])
                .unwrap()
                .command,
            Some(Commands::Memory {
                action: MemoryCmd::Impact {
                    version: Some(2),
                    cited: true,
                    json: true,
                    ..
                }
            })
        ));
        assert!(matches!(
            parse(&["rollback", "item", "3"]).unwrap().command,
            Some(Commands::Memory {
                action: MemoryCmd::Rollback { version: 3, .. }
            })
        ));
        assert!(matches!(
            parse(&["purge", "item", "--yes"]).unwrap().command,
            Some(Commands::Memory {
                action: MemoryCmd::Purge { yes: true, .. }
            })
        ));
    }

    #[test]
    fn impact_can_filter_indirect_reads_independently_of_explicit_citations() {
        use aris_core::{
            project_memory::{MemoryReference, ResultSource},
            SessionEvent, SessionStore,
        };
        const CHILD: &str = "ARIS_TEST_MEMORY_VIA_RESULTS";
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let home = root.join("profile");
        let store = ProjectMemory::open(&home, root).unwrap();
        let note = store.save("计费依据", "仅保存在记忆里", None).unwrap();
        let sessions = SessionStore::with_dir(home.join("sessions"));
        let chat = sessions.create();
        let at = note.updated_at;
        let publication = ResultSource {
            result_id: "prior".into(),
            team_name: "月报".into(),
            agent_name: "数据员".into(),
            files: vec!["report.md".into()],
            relation: "searched".into(),
            ..Default::default()
        };
        {
            let mut chat = chat.write();
            chat.cwd = Some(root.to_string_lossy().into_owned());
            for (id, direct) in [("direct-answer", true), ("indirect-answer", false)] {
                chat.append(SessionEvent::AssistantMessage {
                    id: id.into(),
                    text: "不应随记录输出的回答".into(),
                    at,
                    reasoning: None,
                    provider_items: None,
                    replay_route: None,
                });
                chat.append(SessionEvent::MemoryTrace {
                    id: format!("trace-{id}"),
                    turn_id: format!("turn-{id}"),
                    assistant_id: id.into(),
                    at,
                    references: vec![MemoryReference {
                        id: note.id.clone(),
                        updated_at: at,
                        provided: direct,
                        searched: false,
                        cited: direct,
                        via_results: if direct {
                            vec![]
                        } else {
                            vec![publication.clone()]
                        },
                        needs_confirmation: false,
                    }],
                });
            }
        }
        sessions.persist_now_result(&chat).unwrap();
        let args = [
            "aris",
            "memory",
            "impact",
            &note.id,
            "--version",
            "1",
            "--via-results",
        ];
        let Some(Commands::Memory { action }) = Cli::try_parse_from(args).unwrap().command else {
            unreachable!()
        };
        assert!(matches!(
            &action,
            MemoryCmd::Impact {
                via_results: true,
                cited: false,
                ..
            }
        ));
        let together = Cli::try_parse_from(args.into_iter().chain(["--cited", "--json"])).unwrap();
        assert!(matches!(
            together.command,
            Some(Commands::Memory {
                action: MemoryCmd::Impact {
                    via_results: true,
                    cited: true,
                    json: true,
                    ..
                }
            })
        ));
        if std::env::var_os(CHILD).is_some() {
            run_memory(&home, root, &root.join(".aris"), action).unwrap();
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "project_command::tests::impact_can_filter_indirect_reads_independently_of_explicit_citations", "--nocapture"])
            .env(CHILD, "1").output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "{text}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains("回答 indirect-answer") && !text.contains("回答 direct-answer"),
            "{text}"
        );
        assert!(
            text.contains("经项目成果")
                && text.contains("月报 · 数据员 · 原团队检索命中 · report.md")
                && text.contains("aris team result-diff ")
                && text.contains("turn-indirect-answer prior")
        );
        assert!(
            !text.contains("明确引用")
                && !text.contains("仅保存在记忆里")
                && !text.contains("不应随记录输出的回答")
        );
    }

    #[test]
    fn memory_history_explains_the_planned_partners_of_the_original_writer() {
        let mut actor: Actor = serde_json::from_value(serde_json::json!({
            "kind":"agent","via":"team","team_id":"team","agent_id":"editor","session_id":"session",
            "model":"chosen-editor","turn_id":"turn",
            "assignment":{"category":"writing","profile_id":"best","model":"chosen-editor",
                "mode":"auto","reason":"collaboration","requires_vision":false,
                "collaboration":{"category":"writing","adopted":4,"revise":1,
                    "inputs":[{"category":"research","model":"original-source"}]}}
        }))
        .unwrap();
        let line = actor_line(&actor);
        assert!(line.contains("计划上游 调研 original-source"));
        assert!(line.contains("同组采纳 4 份，返工 1 份"));
        actor.model = Some("other".into());
        assert!(!actor_line(&actor).contains("original-source"));
    }

    #[test]
    fn timeline_displays_actor_and_changes_against_the_same_notes_previous_version() {
        let root = tempfile::tempdir().unwrap();
        let run = |cmd| run_memory(&root.path().join("outer"), root.path(), root.path(), cmd);
        let store = ProjectMemory::open(&root.path().join("outer"), root.path()).unwrap();
        let mut actor = Actor::user("team");
        actor.team_name = Some("运营讨论".into());
        actor.session_id = Some("session-id".into());
        actor.agent_name = Some("研究员".into());
        let original = "完整的旧内容\n".repeat(1024);
        let note = store.save_as("推广口径", &original, None, actor).unwrap();
        store.save("其他条目", "不相关的决定", None).unwrap();
        run(MemoryCmd::Save {
            id: Some(note.id.clone()),
            title: "宣传口径".into(),
            content: "新内容".into(),
        })
        .unwrap();
        let mut out = Vec::new();
        write_history(&mut out, &store.history(None).unwrap()).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("v2  修改"));
        assert!(text.contains("原标题  推广口径\n标题    宣传口径"));
        assert!(text.contains(&format!("修改前\n{original}\n修改后\n新内容")));
        for label in ["运营讨论", "session-id", "对话对象 研究员", "命令行"] {
            assert!(text.contains(label));
        }
    }

    #[test]
    fn history_distinguishes_the_writer_from_confirmation_and_repeated_restores() {
        let root = tempfile::tempdir().unwrap();
        let store = ProjectMemory::open(&root.path().join("outer"), root.path()).unwrap();
        let mut writer = Actor::agent();
        writer.session_name = Some("春季方案".into());
        writer.agent_name = Some("渠道研究员".into());
        let note = store.save_as("投放", "先看转化率", None, writer).unwrap();
        let confirmed = store
            .save_as("投放", "先看转化率", None, Actor::user("panel"))
            .unwrap();
        store.save("另一个项目指标", "先看转化率", None).unwrap();
        let edited = store
            .save(
                "投放",
                "统计实际成交",
                Some((&note.id, &confirmed.updated_at.to_rfc3339())),
            )
            .unwrap();
        let rollback = |v, at: &str| store.rollback(&note.id, v, at, Actor::user("cli")).unwrap();
        let restored = rollback(2, &edited.updated_at.to_rfc3339());
        let prior = rollback(3, &restored.updated_at.to_rfc3339());
        let nested = rollback(4, &prior.updated_at.to_rfc3339());
        assert_eq!(nested.content, note.content);
        let mut out = Vec::new();
        write_history(&mut out, &store.history(None).unwrap()).unwrap();
        let text = String::from_utf8(out).unwrap();
        let origins = text
            .lines()
            .filter(|line| line.starts_with("正文来源"))
            .collect::<Vec<_>>();
        assert_eq!(origins.len(), 4, "{text}");
        assert_eq!(
            origins
                .iter()
                .filter(|line| line.contains("v1")
                    && line.contains("渠道研究员")
                    && line.contains("春季方案"))
                .count(),
            3
        );
        assert_eq!(text.matches("原文确认  v2").count(), 2);
        assert!(origins[1].contains("v3") && !origins[1].contains("渠道研究员"));
        assert!(text.contains("v6  回滚至 v4") && text.contains("v2  用户确认"));
    }

    #[test]
    fn partial_timeline_warns_on_stderr_and_keeps_json_an_array() {
        let root = tempfile::tempdir().unwrap();
        let store = ProjectMemory::open(&root.path().join("outer"), root.path()).unwrap();
        let show = |id: Option<&str>, json| {
            let (mut out, mut warnings) = (Vec::new(), Vec::new());
            show_history(
                &store,
                id,
                Default::default(),
                json,
                &mut out,
                &mut warnings,
            )
            .unwrap();
            (
                String::from_utf8(out).unwrap(),
                String::from_utf8(warnings).unwrap(),
            )
        };
        let bad = store.save("损坏项", "旧版", None).unwrap();
        let log = std::fs::read_dir(store.home().join("versions"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(show(None, false).1.is_empty());
        std::fs::write(log, b"short").unwrap();
        assert_eq!(show(None, true).0, "[]\n");
        assert!(show(None, false).0.is_empty());
        let good = store.save("可读项", "保留正文", None).unwrap();
        let (json, warning) = show(None, true);
        assert_eq!(json, show(Some(&good.id), true).0);
        assert_eq!(
            serde_json::from_str::<Vec<Revision>>(&json).unwrap()[0].entry,
            good
        );
        assert!(warning.contains("1 条项目记忆"));
        let (plain, notice) = show(None, false);
        assert_eq!(notice, warning);
        assert!(plain.contains("保留正文") && !plain.contains("损坏项"));
        assert!(show_history(
            &store,
            Some(&bad.id),
            Default::default(),
            true,
            Vec::new(),
            Vec::new()
        )
        .is_err());
    }

    #[test]
    fn cli_history_recovers_deletions_and_permanent_purge_requires_confirmation() {
        let root = tempfile::tempdir().unwrap();
        let run = |cmd| run_memory(&root.path().join("outer"), root.path(), root.path(), cmd);
        let store = ProjectMemory::open(&root.path().join("outer"), root.path()).unwrap();
        run(MemoryCmd::Save {
            id: None,
            title: "颜色".into(),
            content: "天青色".into(),
        })
        .unwrap();
        let id = store.list().unwrap()[0].id.clone();
        let purge = |yes| {
            run(MemoryCmd::Purge {
                id: id.clone(),
                yes,
            })
        };
        let delete = || run(MemoryCmd::Delete { id: id.clone() });
        assert!(purge(true).is_err());
        delete().unwrap();
        assert!(purge(false).is_err());
        run(MemoryCmd::Rollback {
            id: id.clone(),
            version: 1,
            partial: Default::default(),
        })
        .unwrap();
        let history = store.history(Some(&id)).unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(history[0].restored_from, Some(1));
        assert!(history
            .iter()
            .all(|v| v.actor.via == "cli" && v.actor.kind == "user"));
        assert_eq!(store.list().unwrap()[0].content, "天青色");
        delete().unwrap();
        purge(true).unwrap();
        assert!(store.history(None).unwrap().is_empty());
    }
}
