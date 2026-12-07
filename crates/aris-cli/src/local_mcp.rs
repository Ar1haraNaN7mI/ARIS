use anyhow::{ensure, Result};
use aris_core::{mcp::read_mcp, McpTransport};
use aris_tools::ToolRegistry;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use tokio::task::JoinSet;

static LAUNCH_PROFILE: OnceLock<PathBuf> = OnceLock::new();

/// Project .env and config files may select a data directory, but opening a
/// checkout must not authorize executable servers supplied by that checkout.
pub fn capture_launch_profile() {
    let profile = std::env::var_os("ARIS_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|p| p.join(".aris")));
    if let Some(path) = profile.and_then(|p| std::path::absolute(p).ok()) {
        let _ = LAUNCH_PROFILE.set(path);
    }
}

fn trusted_profile(home: &Path) -> bool {
    home.canonicalize().ok().is_some_and(|actual| {
        LAUNCH_PROFILE.get().and_then(|p| p.canonicalize().ok()) == Some(actual)
    })
}

pub fn require_launch_profile(home: &Path) -> Result<()> {
    ensure!(trusted_profile(home), "Local MCP commands require the user profile. To use this profile, set ARIS_HOME in the launching shell.");
    Ok(())
}

pub async fn discover(
    home: &Path,
    registry: Arc<ToolRegistry>,
) -> Result<Vec<(String, Result<Vec<String>>)>> {
    if std::env::var_os("ARIS_MCP_CHILD").as_deref() == Some(std::ffi::OsStr::new("1")) {
        return Ok(Vec::new());
    }
    let mut jobs = JoinSet::new();
    let mut names = BTreeSet::new();
    let servers: Vec<_> = read_mcp(home)?
        .servers
        .into_iter()
        .filter(|server| server.enabled && matches!(server.transport, McpTransport::Stdio { .. }))
        .collect();
    for server in &servers {
        require_launch_profile(home)?;
        ensure!(
            names.insert(&server.name),
            "Duplicate local MCP server name: {}",
            server.name
        );
    }
    for server in servers {
        let McpTransport::Stdio { command, args, env } = server.transport else {
            continue;
        };
        let registry = registry.clone();
        let cwd = home.canonicalize()?;
        jobs.spawn(async move {
            let result = aris_plugin::register_stdio_mcp_server(
                &registry,
                &server.name,
                &command,
                &args,
                &env,
                &cwd,
            )
            .await;
            (server.name, result)
        });
    }
    let mut reports = Vec::new();
    while let Some(report) = jobs.join_next().await {
        reports.push(report?);
    }
    reports.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(reports)
}

pub async fn describe(home: &Path) -> Result<()> {
    let reports = discover(home, Arc::new(ToolRegistry::new())).await?;
    if reports.is_empty() {
        println!("No enabled local stdio MCP servers.");
    }
    let mut failed = false;
    for (server, result) in reports {
        match result {
            Ok(names) => {
                println!("{server}: {} tools", names.len());
                for name in names {
                    println!("  {name}");
                }
            }
            Err(error) => {
                eprintln!("{server}: {error:#}");
                failed = true;
            }
        }
    }
    ensure!(!failed, "MCP discovery failed for one or more servers");
    Ok(())
}
