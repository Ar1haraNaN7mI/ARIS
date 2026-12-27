use super::*;
use crate::{tests::RuntimeFixture, GoalSpec, Session, TaskRecord, TaskStore};
use aris_protocol::TeamTaskOwner;
use serde_json::json;
use std::fs;
use uuid::Uuid;

fn chat(rt: &Runtime, name: &str, archived: bool) -> String {
    let session = rt.sessions.create();
    let mut s = session.write();
    s.rename(name);
    s.archived = archived;
    s.id.clone()
}

fn team(rt: &Runtime, name: &str, admin: &str, worker: &str) -> String {
    let id = Uuid::new_v4().to_string();
    let root = rt.workspace_outer.join("teams").join(&id);
    fs::create_dir_all(&root).unwrap();
    let data = json!({
        "id": id, "name": name, "status": "running", "archived": true,
        "created_at": "2026-06-01T09:20:00Z",
        "agents": [{"id":"writer","session_id":worker, "name":"主笔"}],
        "admin": {"session_id":admin}
    });
    fs::write(root.join("team.json"), data.to_string()).unwrap();
    id
}

fn assignment(rt: &Runtime, session: &str, team: Option<&str>) -> TaskRecord {
    let mut task = TaskRecord::new(GoalSpec::new("private goal")).unwrap();
    task.session_id = Some(session.to_owned());
    task.owner = team.map(|id| TeamTaskOwner {
        team_id: id.to_owned(),
        agent_id: "writer".into(),
        workspace: rt.workspace_root.to_string_lossy().into_owned(),
        subagent_id: Uuid::new_v4().to_string(),
        parent_session_id: None,
    });
    task
}

#[test]
fn roles_match_archived_conversations_admin_aliases_and_reviewer_without_recovery() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let plain = chat(rt, "月报", true);
    let admin = chat(rt, "hidden-admin", false);
    let writer = chat(rt, "hidden-worker", false);
    let dual = chat(rt, "hidden-dual", false);
    let first = team(rt, "月报", &admin, &writer);
    let second = team(rt, "月报", &dual, &dual);
    let root = rt.workspace_outer.join("teams").join(&first);
    let before = fs::read(root.join("team.json")).unwrap();

    let roster = Roster::read(rt).unwrap();
    assert!(!roster.incomplete());
    let ordinary = roster.owner(Some(&plain), "chat");
    assert_eq!(ordinary.id.as_deref(), Some(plain.as_str()));
    assert!(ordinary.archived);
    let worker = roster.owner(Some(&writer), "worker");
    let manager = roster.owner(Some(&admin), "admin");
    assert_eq!(worker.id.as_deref(), Some(first.as_str()));
    assert_eq!(manager.id, worker.id);
    assert_eq!(worker.agent_id.as_deref(), Some("writer"));
    assert_eq!(manager.agent_id, None);
    assert_eq!(worker.lane, "主笔");
    assert!(worker.archived && manager.archived);
    assert_eq!(manager.stage, "admin");
    let alias = roster.owner(Some(&dual), "worker");
    assert_eq!(alias, roster.owner(Some(&dual), "admin"));
    assert_eq!(alias.id.as_deref(), Some(second.as_str()));
    assert_eq!(alias.agent_id.as_deref(), Some("writer"));
    assert_eq!(alias.stage, "admin");
    let review = roster.owner(Some(&writer), "reviewer");
    assert_eq!(review, roster.owner(Some(&admin), "reviewer"));
    assert_eq!(review.id, worker.id);
    assert_eq!(review.stage, "reviewer");
    assert!(review.agent_id.is_none() && review.session_id.is_none());
    assert_eq!(fs::read(root.join("team.json")).unwrap(), before);
    assert_eq!(fs::read_dir(root).unwrap().count(), 1);
}

#[test]
fn untrusted_sessions_and_background_receipts_never_expose_source_labels() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let bad = "Bearer confidential";
    let secret = chat(rt, bad, true);
    let contested = chat(rt, "hidden", false);
    team(rt, "first", "", &contested);
    team(rt, "second", "", &contested);
    let foreign = chat(rt, "foreign", false);
    rt.sessions.get(&foreign).unwrap().write().cwd =
        Some(rt.outer_home.to_string_lossy().into_owned());
    let local = chat(rt, "local", false);
    team(rt, "foreign team", &foreign, &local);
    let roster = Roster::read(rt).unwrap();
    assert!(roster.incomplete());
    for sid in [&foreign, &local, &contested, &bad.to_owned()] {
        for stage in ["worker", "chat", "reviewer"] {
            assert_eq!(roster.owner(Some(sid), stage), Owner::unknown());
        }
    }
    let chat = roster.owner(Some(&secret), "chat");
    assert_eq!(chat.kind, "chat");
    assert!(!json!(chat).to_string().contains("confidential"));
    for stage in [
        "planner",
        "reviewer",
        "optimizer",
        "memory_sync",
        "connection-test",
        bad,
    ] {
        let system = roster.owner(None, stage);
        assert_eq!(system.kind, "background");
        assert_eq!(system, roster.owner(Some(""), stage));
        assert!(system.id.is_none() && system.session_id.is_none() && system.agent_id.is_none());
        assert!(!json!(system).to_string().contains("confidential"));
    }
}

#[test]
fn last_task_state_is_counted_once_and_other_projects_are_excluded() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let sid = chat(rt, "worker", false);
    let id = team(rt, "team", "", &sid);
    let task = rt
        .tasks
        .create_task(assignment(rt, &sid, Some(&id)))
        .unwrap();
    for state in [
        TaskState::Running,
        TaskState::Failed,
        TaskState::Queued,
        TaskState::Running,
    ] {
        rt.tasks.transition_task(&task.id, state).unwrap();
    }
    let external = TaskStore::open(rt.events.clone()).unwrap();
    external
        .transition_task(&task.id, TaskState::Completed)
        .unwrap();
    for state in [TaskState::Failed, TaskState::Cancelled, TaskState::Paused] {
        let mut record = assignment(rt, &sid, Some(&id));
        record.state = state;
        external.create_task(record).unwrap();
    }
    let gone = Uuid::new_v4().to_string();
    external
        .create_task(assignment(rt, "orphan", Some(&gone)))
        .unwrap();
    let mut foreign = assignment(rt, "foreign", Some(&gone));
    foreign.owner.as_mut().unwrap().workspace = rt.outer_home.to_string_lossy().into_owned();
    external.create_task(foreign).unwrap();

    let roster = Roster::read(rt).unwrap();
    assert!(roster.incomplete());
    let totals: BTreeMap<_, _> = roster.tasks().map(|(k, v)| (k.clone(), *v)).collect();
    assert_eq!(totals.len(), 2);
    assert_eq!(
        totals[&roster.owner(Some(&sid), "worker")],
        Tasks {
            completed: 1,
            failed: 1,
            cancelled: 1,
            active: 1
        }
    );
    assert_eq!(
        totals[&Owner::unknown()],
        Tasks {
            active: 1,
            ..Tasks::default()
        }
    );
    // A passive dashboard cannot refresh or mutate the host's scheduler.
    assert_eq!(rt.tasks.task(&task.id).unwrap().state, TaskState::Running);
}

#[test]
fn cold_chat_only_project_reads_tasks_without_creating_a_team_directory() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let path = rt.workspace_root.join("standalone");
    fs::create_dir_all(&path).unwrap();
    let mut session = Session::new();
    session.cwd = Some(path.to_string_lossy().into_owned());
    session.rename("independent");
    session.archived = true;
    let sid = session.id.clone();
    rt.sessions.insert(session);
    let mut task = assignment(rt, &sid, None);
    task.state = TaskState::Completed;
    rt.tasks.create_task(task).unwrap();
    let foreign = chat(rt, "another", false);
    rt.tasks
        .create_task(assignment(rt, &foreign, None))
        .unwrap();
    let cold = Runtime::open_for_inspection(rt.config.clone(), path).unwrap();
    let teams = cold.workspace_outer.join("teams");
    assert!(!teams.exists());
    let roster = Roster::read(&cold).unwrap();
    assert!(!roster.incomplete());
    let owner = roster.owner(Some(&sid), "chat");
    assert_eq!(owner.name, "independent");
    assert!(owner.archived);
    assert_eq!(roster.tasks().count(), 1);
    assert_eq!(roster.tasks[&owner].completed, 1);
    assert!(!teams.exists());
    assert!(cold.sessions.get(&sid).is_none());
}
