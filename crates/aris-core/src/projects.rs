//! Projects refer to real workspace directories. Transcripts stay in the session store.
use crate::{Runtime, Session};
use anyhow::{bail, ensure, Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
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

fn same_workspace(path: &Path, root: &Path) -> bool {
    path.is_absolute() && (path == root || dunce::canonicalize(path).is_ok_and(|p| p == root))
}

pub(crate) fn in_project(cwd: Option<&str>, root: &Path) -> bool {
    cwd.is_some_and(|cwd| same_workspace(Path::new(cwd), root))
}

#[derive(Debug, Clone, Serialize)]
pub struct Conversation {
    pub kind: &'static str,
    pub id: String,
    pub name: String,
    pub at: String,
    pub status: Option<String>,
    pub pinned: bool,
    pub archived: bool,
}

/// Changing the title or pin should never alter the last conversation turn.
pub enum ConversationEdit {
    Rename(String),
    Pin(bool),
    Archive(bool),
}

/// Inactive projects use their existing ledgers and the host's shared session
/// store. Editing a sidebar entry must not start plugins, schedulers or recovery.
pub fn edit_conversation(
    runtime: &Runtime,
    workspace: &Path,
    workspace_outer: &Path,
    kind: &str,
    id: &str,
    edit: ConversationEdit,
) -> Result<()> {
    let root = dunce::canonicalize(workspace)?;
    ensure!(root == workspace, "项目目录已变更，请重新打开");
    if let ConversationEdit::Rename(name) = &edit {
        ensure!(
            !name.trim().is_empty() && !name.chars().any(char::is_control),
            "请填写有效的会话名称"
        );
    }
    let team_dir = workspace_outer.join("teams");
    let inactive;
    let teams = if root == runtime.workspace_root {
        Some(runtime.teams.as_ref())
    } else if team_dir.try_exists()? {
        inactive = crate::harness::TeamStore::open(team_dir, root.clone())?;
        Some(&inactive)
    } else {
        None
    };
    match kind {
        "team" => teams
            .context("项目中没有这段协作会话")?
            .edit_conversation(runtime, id, edit),
        "chat" => {
            // Never resolve a stale sidebar id as another chat's title or prefix.
            let session = runtime.sessions.get_or_load(id)?;
            ensure!(
                in_project(session.read().cwd.as_deref(), &root),
                "项目中没有这段独立聊天"
            );
            ensure!(
                !runtime.tasks.is_team_session(id)
                    && !teams
                        .map(|store| store.owns_session(id))
                        .transpose()?
                        .unwrap_or(false),
                "项目中没有这段独立聊天"
            );
            runtime.sessions.commit_change(&session, |chat| match edit {
                ConversationEdit::Rename(name) => chat.rename(name),
                ConversationEdit::Pin(pinned) => chat.pinned = pinned,
                ConversationEdit::Archive(archived) => chat.archived = archived,
            })
        }
        _ => bail!("未知会话类型"),
    }
}

// Deserialize only the metadata. In particular, skip agent outputs, prompts,
// checkpoints and message bodies, and never acquire a team run or state lock.
#[derive(Deserialize)]
pub(crate) struct Member {
    #[serde(default)]
    pub session_id: String,
    pub id: Option<String>,
    pub name: Option<String>,
    pub delivery: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Deserialize)]
struct Activity {
    at: DateTime<Utc>,
}

#[derive(Deserialize)]
pub(crate) struct TeamSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub goal: String,
    pub status: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pinned: bool,
    created_at: DateTime<Utc>,
    pub agents: Vec<Member>,
    pub admin: Option<Member>,
    #[serde(default)]
    events: Vec<Activity>,
    #[serde(default)]
    messages: Vec<Activity>,
}

impl TeamSummary {
    pub(crate) fn last_activity(&self) -> DateTime<Utc> {
        self.events
            .iter()
            .chain(&self.messages)
            .fold(self.created_at, |last, event| last.max(event.at))
    }
}

fn read_team_summary(entry: &fs::DirEntry) -> Result<TeamSummary> {
    let bytes = fs::read(entry.path().join("team.json"))?;
    let team: TeamSummary = serde_json::from_slice(&bytes)?;
    ensure!(
        entry.file_name().to_str() == Some(team.id.as_str()),
        "mismatched team id"
    );
    Ok(team)
}

/// Inspect an inactive project without bootstrapping its runtime. Opening a
/// TeamStore would create files and reading teams through it can recover runs.
pub fn history(
    store: &crate::SessionStore,
    workspace: &Path,
    workspace_outer: &Path,
) -> Result<Vec<Conversation>> {
    history_with_archived(store, workspace, workspace_outer, false)
}

/// Visit one ledger at a time. Report partial results to readers that display
/// coverage rather than treating an unreadable ledger as an empty team.
pub(crate) fn visit_teams(
    workspace_outer: &Path,
    mut visit: impl FnMut(TeamSummary),
) -> Result<bool> {
    let mut incomplete = false;
    let teams = match fs::read_dir(workspace_outer.join("teams")) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    for entry in teams.into_iter().flatten() {
        let entry = entry?;
        if !entry.file_type()?.is_dir()
            || uuid::Uuid::parse_str(&entry.file_name().to_string_lossy()).is_err()
        {
            continue;
        }
        let team = match read_team_summary(&entry) {
            Ok(team) => team,
            Err(error) => {
                tracing::warn!(path = %entry.path().display(), %error, "skipping unreadable team");
                incomplete = true;
                continue;
            }
        };
        visit(team);
    }
    Ok(incomplete)
}

pub fn history_with_archived(
    store: &crate::SessionStore,
    workspace: &Path,
    workspace_outer: &Path,
    include_archived: bool,
) -> Result<Vec<Conversation>> {
    let root = dunce::canonicalize(workspace)?;
    let mut owned = HashSet::new();
    let mut rows = Vec::new();
    visit_teams(workspace_outer, |team| {
        let at = team.last_activity();
        // Members of archived teams must never reappear as ordinary chats.
        let members = team
            .agents
            .into_iter()
            .chain(team.admin)
            .map(|m| m.session_id)
            .collect::<Vec<_>>();
        let foreign = members
            .iter()
            .any(|id| crate::harness::foreign_team_session(store, &root, id));
        owned.extend(members);
        let archived = team.archived || team.status == "archived";
        if foreign || (archived && !include_archived) {
            return;
        }
        rows.push(Conversation {
            kind: "team",
            id: team.id,
            name: team.name,
            at: at.to_rfc3339_opts(SecondsFormat::Nanos, true),
            status: Some(team.status),
            pinned: team.pinned,
            archived,
        });
    })?;
    for chat in store.matching_summaries(include_archived, false, |s| {
        !owned.contains(&s.id) && in_project(s.cwd.as_deref(), &root)
    })? {
        rows.push(Conversation {
            kind: "chat",
            id: chat.id,
            name: chat.title,
            at: chat.at.to_rfc3339_opts(SecondsFormat::Nanos, true),
            status: None,
            pinned: chat.pinned,
            archived: chat.archived,
        });
    }
    // UTC with fixed fractional precision keeps lexical and temporal order identical.
    rows.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| b.at.cmp(&a.at))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(rows)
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
    for chat in store.matching_summaries(include_archived, true, |s| {
        in_project(s.cwd.as_deref(), &root)
    })? {
        if teams.owns_session(&chat.id)? {
            continue;
        }
        chats.push((chat.id, chat.title, chat.archived));
    }
    Ok(chats)
}

impl Runtime {
    pub fn session_in_project(&self, session: &Session) -> bool {
        in_project(session.cwd.as_deref(), &self.workspace_root)
    }

    /// Scope events and history to the selected workspace. A legacy session
    /// without an absolute cwd needs a matching team ledger to establish ownership.
    pub fn session_id_in_project(&self, id: &str) -> bool {
        let Ok(cwd) = self.sessions.session_cwd(id) else {
            return false;
        };
        match cwd
            .as_deref()
            .map(Path::new)
            .filter(|path| path.is_absolute())
        {
            Some(path) => same_workspace(path, &self.workspace_root),
            None => self.teams.owns_session(id).unwrap_or(false),
        }
    }

    /// Team tasks carry their own durable binding, even if the transcript is
    /// unavailable. Ordinary tasks inherit their project's session directory.
    pub fn task_in_project(&self, task: &crate::TaskRecord) -> bool {
        match &task.owner {
            Some(owner) => same_workspace(Path::new(&owner.workspace), &self.workspace_root),
            None => task
                .session_id
                .as_deref()
                .is_some_and(|id| self.session_id_in_project(id)),
        }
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
    async fn history_reads_inactive_teams_and_ordinary_chats_without_recovery() {
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let work = &fixture.runtime.workspace_root;
        let outer = work.join("inactive");
        let store = crate::SessionStore::new();
        assert!(history(&store, work, &outer).unwrap().is_empty());
        assert!(!outer.exists());

        for id in ["worker", "admin", "former", "chat", "archived", "elsewhere"] {
            let mut chat = Session::with_id(id.to_owned());
            let cwd = if id == "elsewhere" { &outer } else { work };
            chat.cwd = Some(cwd.to_string_lossy().into_owned());
            chat.archived = id == "archived";
            chat.append(crate::SessionEvent::UserMessage {
                id: "first".into(),
                text: "  Compare designs\nFollow-up".into(),
                at: "2026-01-01T00:00:02Z".parse().unwrap(),
            });
            store.insert(chat);
        }
        let teams = outer.join("teams");
        let broken = teams.join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join("team.json"), "{").unwrap();
        let mut current = String::new();
        for archived in [true, false] {
            let id = uuid::Uuid::new_v4().to_string();
            let directory = teams.join(&id);
            fs::create_dir(&directory).unwrap();
            let record = serde_json::json!({
                "id": id, "name": "Research", "status": "running", "archived": archived,
                "created_at": "2026-01-01T00:00:00Z",
                "events": [{"at": "2026-01-01T08:00:03+08:00"}],
                "agents": [{"session_id": if archived { "former" } else { "worker" }}],
                "admin": {"session_id": "admin"}
            });
            fs::write(directory.join("team.json"), record.to_string()).unwrap();
            if !archived {
                current = id;
            }
        }
        let rows = history(&store, work, &outer).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, "team");
        assert_eq!(rows[0].id, current);
        assert_eq!(rows[0].status.as_deref(), Some("running"));
        assert_eq!(rows[1].kind, "chat");
        assert_eq!(rows[1].id, "chat");
        assert_eq!(rows[1].name, "Compare designs");
        let all = history_with_archived(&store, work, &outer, true).unwrap();
        assert_eq!(all.len(), 4);
        assert_eq!(all.iter().filter(|row| row.archived).count(), 2);
        assert!(!all.iter().any(|row| row.id == "former"));
        assert_eq!(fs::read_dir(teams.join(current)).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn project_chat_edits_persist_without_changing_the_transcript_or_targeting_a_prefix() {
        use ConversationEdit::*;
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let rt = &fixture.runtime;
        let path = create(&rt.outer_home, &rt.workspace_root.join("other"))
            .unwrap()
            .path;
        let outer = path.join(".aris");
        let mut chat = Session::new();
        chat.cwd = Some(path.to_string_lossy().into_owned());
        chat.append(crate::SessionEvent::UserMessage {
            id: "first".into(),
            text: "保存历史".into(),
            at: "2026-01-01T00:00:02Z".parse().unwrap(),
        });
        let id = chat.id.clone();
        rt.sessions.insert(chat);
        let edit = |id: &str, change| edit_conversation(rt, &path, &outer, "chat", id, change);
        let other_id = rt.sessions.create().read().id.clone();
        assert!(edit(&other_id, Archive(true)).is_err());
        assert!(edit(&id[..8], Pin(true)).is_err());
        assert!(edit(&id, Rename("  ".into())).is_err());
        assert!(edit(&id, Rename("a\nb".into())).is_err());
        let title = "实验对照组".repeat(128);
        edit(&id, Rename(title.clone())).unwrap();
        edit(&id, Pin(true)).unwrap();
        edit(&id, Archive(true)).unwrap();
        let saved = crate::SessionStore::with_dir(rt.outer_home.join("sessions"));
        assert!(history(&saved, &path, &outer).unwrap().is_empty());
        let rows = history_with_archived(&saved, &path, &outer, true).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].pinned && rows[0].archived);
        assert_eq!(rows[0].name, title);
        assert_eq!(rows[0].id, id);
        edit(&id, Archive(false)).unwrap();
        edit(&id, Pin(false)).unwrap();
        let chat = saved.get_or_load(&id).unwrap();
        assert!(!chat.read().archived && !chat.read().pinned);
        assert_eq!(chat.read().events.len(), 1);
        assert!(!outer.exists());
    }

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
