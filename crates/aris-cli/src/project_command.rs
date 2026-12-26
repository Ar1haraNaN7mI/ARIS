use super::{
    apply_cli_overrides, boot_foreground, boot_tui, llm_ready, load_app_config, require_api_key,
    run_headless, Cli,
};
use anyhow::{Context, Result};
use aris_core::projects;
use aris_tui::{run_tui, TuiOptions};
use clap::Subcommand;
use std::path::{Path, PathBuf};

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
    /// Delete a single note by its exact ID
    Delete { id: String },
}

pub fn memory(cli: &Cli, workspace: &Path, action: MemoryCmd) -> Result<()> {
    let home = load_app_config(workspace, cli.config.as_ref())?.resolve_outer_home()?;
    let store = aris_core::project_memory::ProjectMemory::open(&home, workspace)?;
    let revision = |id: &str| -> Result<String> {
        let entry = store
            .list()?
            .into_iter()
            .find(|note| note.id == id)
            .context("此项目中未找到该记忆，请使用 aris memory list 查看完整 ID")?;
        Ok(entry.updated_at.to_rfc3339())
    };
    match action {
        MemoryCmd::Review { json } => {
            let (entries, review) = store.review_snapshot()?;
            if json {
                println!("{}", serde_json::to_string(&review)?);
            } else {
                use aris_core::project_memory::Kind;
                let titles: std::collections::HashMap<_, _> = entries
                    .iter()
                    .map(|e| (e.id.as_str(), e.title.as_str()))
                    .collect();
                if review.issues.is_empty() {
                    println!("暂无合并或待确认的记忆。");
                }
                for issue in review.issues {
                    let label = match issue.kind {
                        Kind::Merged => "已合并",
                        Kind::Duplicate => "疑似重复",
                        Kind::Conflict => "冲突",
                        Kind::Expired => "可能过期",
                    };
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
                for entry in entries {
                    println!(
                        "{}\t{}\t{}\n{}\n",
                        entry.id, entry.title, entry.updated_at, entry.content
                    );
                }
            }
        }
        MemoryCmd::Save { title, content, id } => {
            let time = id.as_deref().map(revision).transpose()?;
            let note = store.save(&title, &content, id.as_deref().zip(time.as_deref()))?;
            println!("已保存 {}  {}", note.id, note.title);
        }
        MemoryCmd::Delete { id } => {
            store.delete(&id, &revision(&id)?)?;
            println!("已删除 {id}");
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
