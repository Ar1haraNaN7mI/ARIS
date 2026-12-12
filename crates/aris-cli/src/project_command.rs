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
    let home = load_app_config(workspace, cli.config.as_ref())?.resolve_outer_home()?;
    match action {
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
