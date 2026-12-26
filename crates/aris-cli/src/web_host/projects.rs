//! A selection belongs to one frontend, never to the process. Every in-flight
//! request keeps its original runtime, even if another tab opens a new folder.
use super::{bootstrap, Host, Request};
use anyhow::{ensure, Context, Result};
use aris_core::{projects, Runtime};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;

#[derive(Default)]
pub(super) struct ProjectHub {
    mounted: RwLock<HashMap<String, Arc<Runtime>>>,
    opening: Mutex<()>,
    picker: Arc<Mutex<()>>,
}

impl Host {
    pub(super) fn project_for(&self, request: &Request) -> Option<Arc<Runtime>> {
        let token = request.headers.get("x-aris-token")?;
        self.service
            .as_ref()?
            .projects
            .mounted
            .read()
            .get(token)
            .cloned()
    }

    pub(super) fn other_projects(&self) -> Vec<Arc<Runtime>> {
        self.service
            .as_ref()
            .map(|service| service.projects.mounted.read().values().cloned().collect())
            .unwrap_or_default()
    }

    fn mounted_project(&self, path: &Path) -> Option<(String, Arc<Runtime>)> {
        let root = self.runtime.as_ref()?;
        if root.workspace_root == path {
            return Some((self.token.clone(), root.clone()));
        }
        self.service
            .as_ref()?
            .projects
            .mounted
            .read()
            .iter()
            .find(|(_, runtime)| runtime.workspace_root == path)
            .map(|(token, runtime)| (token.clone(), runtime.clone()))
    }
}

fn project_path(params: &Value) -> Result<PathBuf> {
    let path = PathBuf::from(params["path"].as_str().context("请选择项目文件夹")?);
    ensure!(path.is_absolute(), "请输入完整的文件夹路径");
    Ok(path)
}

fn conversation_edit(params: &Value) -> Result<projects::ConversationEdit> {
    use projects::ConversationEdit;
    match (
        params.get("name"),
        params.get("pinned"),
        params.get("archived"),
    ) {
        (Some(Value::String(name)), None, None) => Ok(ConversationEdit::Rename(name.clone())),
        (None, Some(Value::Bool(value)), None) => Ok(ConversationEdit::Pin(*value)),
        (None, None, Some(Value::Bool(value))) => Ok(ConversationEdit::Archive(*value)),
        _ => anyhow::bail!("请指定一项有效的会话操作"),
    }
}

// A copied config or directory junction must not reopen a sibling's team ledgers.
// Resolve existing ancestors without creating any directories during history reads.
fn project_outer(root: &Path, directory: &str) -> Result<PathBuf> {
    use std::path::Component;
    let real_root = root.canonicalize()?;
    let mut resolved = real_root.clone();
    let mut outer = root.to_owned();
    for part in Path::new(directory).components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(name) => outer.push(name),
            _ => anyhow::bail!("项目数据目录必须位于当前项目内"),
        }
        if outer.try_exists()? {
            resolved = outer.canonicalize()?;
            ensure!(resolved.starts_with(&real_root), "项目数据目录指向其他项目");
        }
    }
    ensure!(
        outer != root && (!outer.is_dir() || resolved != real_root),
        "请使用独立的项目数据目录"
    );
    let teams = outer.join("teams");
    if teams.try_exists()? {
        ensure!(
            teams.canonicalize()?.starts_with(outer.canonicalize()?),
            "团队记录目录位于项目数据目录之外"
        );
    }
    Ok(outer)
}

fn create_folder(parent: &Path, name: &str) -> Result<PathBuf> {
    let name = name.trim();
    ensure!(
        !name.is_empty()
            && !name.ends_with('.')
            && !name.contains(['/', '\\', ':', '<', '>', '"', '|', '?', '*'])
            && !name.chars().any(char::is_control)
            && Path::new(name).file_name().is_some(),
        "请填写有效的项目名称，不能含路径分隔符"
    );
    ensure!(parent.is_dir(), "请选择已有的上级文件夹");
    let path = parent.join(name);
    match std::fs::create_dir(&path) {
        Ok(()) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            anyhow::bail!("已有同名文件或目录。如需使用已有项目，请选择「打开文件夹」。")
        }
        Err(error) => Err(error).context("无法创建项目文件夹"),
    }
}

pub(super) async fn dispatch(host: &Host, method: &str, params: Value) -> Result<Value> {
    let owner = host.runtime.as_ref().context("项目服务未启动")?.clone();
    let hub = &host.service.as_ref().context("项目服务未启动")?.projects;
    match method {
        "projects/pickFolder" => {
            let initial = params["initial"]
                .as_str()
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_dir());
            let guard = hub
                .picker
                .clone()
                .try_lock_owned()
                .context("已有文件夹选择窗口打开")?;
            let path = tokio::task::spawn_blocking(move || {
                let _guard = guard;
                aris_desktop::pick_project_folder(initial.as_deref())
            })
            .await??;
            Ok(json!({"path":path}))
        }
        "projects/list" => {
            tokio::task::spawn_blocking(move || {
                projects::register(&owner.outer_home, &owner.workspace_root)?;
                let rows: Vec<_> = projects::list(&owner.outer_home)?
                    .into_iter()
                    .map(|p| {
                        json!({
                            "name":p.name, "path":p.path, "available":p.path.is_dir(),
                            "parent":p.path.parent().unwrap_or(&p.path),
                        })
                    })
                    .collect();
                Ok(json!({"projects":rows}))
            })
            .await?
        }
        "projects/history" | "projects/updateConversation" => {
            let path = project_path(&params)?;
            let mounted = host.mounted_project(&path);
            let updating = method == "projects/updateConversation";
            tokio::task::spawn_blocking(move || {
                let (runtime, outer) = if let Some((_, runtime)) = mounted {
                    let outer = runtime.workspace_outer.clone();
                    (runtime, outer)
                } else {
                    ensure!(
                        projects::list(&owner.outer_home)?
                            .iter()
                            .any(|p| p.path == path),
                        "请先打开此项目"
                    );
                    ensure!(path.is_dir(), "项目文件夹不存在");
                    let outer = project_outer(
                        &path,
                        &crate::load_app_config(&path, None)?.paths.workspace_outer,
                    )?;
                    (owner, outer)
                };
                if updating {
                    let id = params["id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .context("缺少会话 ID")?;
                    let kind = params["kind"].as_str().context("缺少会话类型")?;
                    let edit = conversation_edit(&params)?;
                    // Share the turn reservation used by settings and chat submission.
                    // Pinning and renaming don't interfere with an active turn.
                    let _guard = if kind == "chat"
                        && matches!(edit, projects::ConversationEdit::Archive(true))
                    {
                        Some(
                            crate::harness_settings::mutation_guard(&runtime, id).map_err(
                                |error| {
                                    if error.code == -32003 {
                                        anyhow::anyhow!(
                                            "会话仍有待执行的任务，请暂停或结束任务后再归档"
                                        )
                                    } else {
                                        anyhow::anyhow!(error.message)
                                    }
                                },
                            )?,
                        )
                    } else {
                        None
                    };
                    projects::edit_conversation(&runtime, &path, &outer, kind, id, edit)?;
                    return Ok(json!({"ok":true}));
                }
                let mut rows = projects::history_with_archived(
                    &runtime.sessions,
                    &path,
                    &outer,
                    params["all"] == true,
                )?;
                rows.retain(|row| row.kind != "chat" || !runtime.tasks.is_team_session(&row.id));
                Ok(json!({"conversations":rows}))
            })
            .await?
        }
        "projects/open" | "projects/create" => {
            let mut path = project_path(&params)?;
            if method == "projects/create" {
                path = create_folder(&path, params["name"].as_str().context("请输入项目名称")?)?;
            }
            ensure!(path.is_dir(), "找不到项目文件夹，请检查路径或重新选择");
            let path = projects::register(&owner.outer_home, &path)?.path;
            let (token, runtime) = {
                let _guard = hub.opening.lock().await;
                if let Some(existing) = host.mounted_project(&path) {
                    existing
                } else {
                    let mut config = crate::load_app_config(&path, None)?;
                    config.paths.outer_home = owner.outer_home.to_string_lossy().into_owned();
                    let outer = project_outer(&path, &config.paths.workspace_outer)?;
                    if let Ok(resolved) = outer.canonicalize() {
                        ensure!(
                            !std::iter::once(owner.clone())
                                .chain(host.other_projects())
                                .any(|r| r
                                    .workspace_outer
                                    .canonicalize()
                                    .is_ok_and(|p| p == resolved)),
                            "项目数据目录已由其他项目使用"
                        );
                    }
                    let boot = crate::boot_from_config(
                        &path,
                        config,
                        owner.outer_home.clone(),
                        outer,
                        Some(&owner),
                    )
                    .await?;
                    let token = uuid::Uuid::new_v4().to_string();
                    crate::kei_import::attach(&boot.runtime, &host.authority);
                    hub.mounted
                        .write()
                        .insert(token.clone(), boot.runtime.clone());
                    (token, boot.runtime)
                }
            };
            let mut data = bootstrap(host, &runtime)?;
            data["token"] = token.into();
            Ok(data)
        }
        _ => anyhow::bail!("未知项目操作"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_conversation_edit_accepts_one_typed_field() {
        assert!(conversation_edit(&json!({"name":"新标题"})).is_ok());
        assert!(conversation_edit(&json!({"pinned":false})).is_ok());
        assert!(conversation_edit(&json!({"archived":true})).is_ok());
        assert!(conversation_edit(&json!({"archived":"false"})).is_err());
        assert!(conversation_edit(&json!({"archived":true,"name":"其他"})).is_err());
        assert!(conversation_edit(&json!({})).is_err());
    }

    #[test]
    fn creation_is_one_new_child_only() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        for name in [
            "",
            ".",
            "..",
            "../escape",
            "nested/project",
            r"a\b",
            "C:drive",
        ] {
            assert!(create_folder(&root, name).is_err(), "{name}");
        }
        let first = create_folder(&root, "研究 工作").unwrap();
        assert!(create_folder(&root, "研究 工作").is_err());
        assert!(first.is_dir());
        assert!(project_path(&json!({"path":"relative"})).is_err());
        std::fs::remove_dir(first).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
