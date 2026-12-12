//! Projects refer to real workspace directories. Transcripts stay in the session store.
use crate::{Runtime, Session, SessionEvent};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub path: PathBuf,
}

pub fn register(outer_home: &Path, path: &Path) -> Result<Project> {
    let path =
        dunce::canonicalize(path).with_context(|| format!("open project {}", path.display()))?;
    ensure!(
        path.is_dir(),
        "project must be a directory: {}",
        path.display()
    );
    let project = Project {
        name: path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned(),
        path,
    };
    // An independent record per path lets concurrent clients register different projects.
    let json = serde_json::to_vec(&project)?;
    let key = Sha256::digest(&json);
    let record = outer_home.join("projects").join(format!("{key:x}.json"));
    if !record.is_file() {
        crate::settings::atomic_write(&record, &json)?;
    }
    Ok(project)
}

pub fn create(outer_home: &Path, path: &Path) -> Result<Project> {
    fs::create_dir_all(path).with_context(|| format!("create project {}", path.display()))?;
    register(outer_home, path)
}

pub fn list(outer_home: &Path) -> Result<Vec<Project>> {
    let dir = outer_home.join("projects");
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("list projects in {}", dir.display())),
    };
    let mut projects = Vec::<Project>::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|s| s.to_str()) == Some("json") {
            projects.push(
                serde_json::from_slice(&fs::read(&path)?)
                    .with_context(|| format!("read project {}", path.display()))?,
            );
        }
    }
    projects.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.path.cmp(&b.path)));
    Ok(projects)
}

pub fn resolve(outer_home: &Path, workspace: &Path, path_or_name: &Path) -> Result<Project> {
    let local = workspace.join(path_or_name);
    if local.try_exists()? {
        return register(outer_home, &local);
    }
    let mut matches = list(outer_home)?
        .into_iter()
        .filter(|p| path_or_name == Path::new(&p.name));
    let project = matches
        .next()
        .with_context(|| format!("project not found: {}", path_or_name.display()))?;
    ensure!(
        matches.next().is_none(),
        "multiple projects share that name; use the project path"
    );
    register(outer_home, &project.path)
}

fn in_project(session: &Session, root: &Path) -> bool {
    session.cwd.as_deref().is_some_and(|cwd| {
        let path = Path::new(cwd);
        path.is_absolute() && (path == root || dunce::canonicalize(path).is_ok_and(|p| p == root))
    })
}

/// Read the project sidebar without starting model clients, background workers or approval recovery.
pub fn list_chats(
    store: &crate::SessionStore,
    teams: &crate::harness::TeamStore,
    workspace: &Path,
    include_archived: bool,
) -> Result<Vec<(String, String, bool)>> {
    let root = dunce::canonicalize(workspace)?;
    let mut chats = Vec::new();
    for (id, mut title, archived) in
        store.matching_summaries(include_archived, true, |s| in_project(s, &root))?
    {
        if teams.owns_session(&id)? {
            continue;
        }
        let chat = store.get_or_load(&id)?;
        let chat = chat.read();
        if chat.name.is_none() {
            if let Some(first) = chat.events.iter().find_map(|e| match e {
                SessionEvent::UserMessage { text, .. } => text.trim().lines().next(),
                _ => None,
            }) {
                title = first.to_owned();
            }
        }
        chats.push((id, title, archived));
    }
    Ok(chats)
}

impl Runtime {
    pub fn session_in_project(&self, session: &Session) -> bool {
        in_project(session, &self.workspace_root)
    }

    pub fn check_chat_workspace(&self, chat: &parking_lot::RwLock<Session>) -> Result<()> {
        let session = chat.read();
        if self.session_in_project(&session) {
            return Ok(());
        }
        // Older controllers stored the relative --workspace argument. Only the
        // owning team's ledger can establish the location of those sessions.
        let id = session.id.clone();
        let legacy = session
            .cwd
            .as_deref()
            .is_none_or(|cwd| !Path::new(cwd).is_absolute());
        let unassigned = session.cwd.is_none();
        drop(session);
        ensure!(
            legacy
                && (self.teams.owns_session(&id)?
                    || (unassigned && !self.tasks.is_team_session(&id))),
            "chat belongs to another project"
        );
        Ok(())
    }

    /// Oldest to newest. Team-owned sessions are always resumed by their coordinator.
    pub fn project_chats(&self, archived: bool) -> Result<Vec<(String, String, bool)>> {
        let mut chats = list_chats(&self.sessions, &self.teams, &self.workspace_root, archived)?;
        chats.retain(|(id, _, _)| !self.tasks.is_team_session(id));
        Ok(chats)
    }

    pub fn project_chat_id(&self, query: Option<&str>) -> Result<Option<String>> {
        let rows = self.project_chats(false)?;
        let Some(q) = query else {
            return Ok(rows.last().map(|r| r.0.clone()));
        };
        ensure!(!q.trim().is_empty(), "chat id or name is empty");
        if let Some((id, _, _)) = rows.iter().find(|r| r.0 == q) {
            return Ok(Some(id.clone()));
        }
        let mut matches = rows
            .iter()
            .filter(|(id, title, _)| id.starts_with(q) || title.eq_ignore_ascii_case(q));
        if let Some((id, _, _)) = matches.next() {
            ensure!(matches.next().is_none(), "ambiguous chat; use its full id");
            return Ok(Some(id.clone()));
        }
        // Earlier CLI releases did not save a working directory. The user can
        // explicitly attach one such transcript by full id; never guess it for --last.
        if self.sessions.try_list_ids()?.iter().any(|id| id == q) {
            let session = self.sessions.get_or_load(q)?;
            let unassigned = {
                let s = session.read();
                s.cwd.as_deref().is_none_or(|p| !Path::new(p).is_absolute()) && !s.archived
            };
            if unassigned && !self.tasks.is_team_session(q) && !self.teams.owns_session(q)? {
                self.sessions
                    .bind_legacy_chat(&session, &self.workspace_root)?;
                return Ok(Some(q.to_owned()));
            }
        }
        bail!("chat not found in this project: {q}. Use aris session list to see active chats.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn registered_name_resolves_against_the_selected_workspace() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let runtime = &fixture.runtime;
        let work = &runtime.workspace_root;
        let home = &runtime.outer_home;
        // A real subdirectory of the test process must not override the
        // registered project when --workspace points somewhere else.
        let name = Path::new("src");
        assert!(name.is_dir());
        let saved = create(home, &work.join("nested").join(name)).unwrap();
        assert_eq!(resolve(home, work, name).unwrap().path, saved.path);
        let local = create(home, &work.join(name)).unwrap();
        assert_eq!(resolve(home, work, name).unwrap().path, local.path);
        assert!(resolve(home, &work.join("elsewhere"), name).is_err());
    }
}
