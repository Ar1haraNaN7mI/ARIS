use super::*;
use crate::tests::RuntimeFixture;
use std::{sync::Barrier, thread};

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn binding() -> Binding {
    let end = || Endpoint {
        team_id: id(),
        agent_id: "writer".into(),
        session_id: id(),
    };
    let publisher = end();
    Binding {
        result_id: format!("{}.{}", publisher.team_id, "a".repeat(64)),
        reader: end(),
        publisher,
        reader_turn: id(),
        published_turn: id(),
    }
}

fn post(
    rt: &Runtime,
    thread: &Thread,
    from: &Endpoint,
    kind: &str,
    text: &str,
) -> Result<(Thread, bool)> {
    append(
        rt,
        &thread.id,
        from,
        &thread.messages.last().unwrap().id,
        kind,
        text,
        &id(),
        false,
    )
}

#[test]
fn empty_queries_do_not_create_storage_and_regular_file_tools_cannot_access_threads() {
    use aris_fs::{FsService, PathGuard, PathGuardConfig};

    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let b = binding();
    let root = rt.project_memory.home().join("result-threads");
    assert_eq!(list(rt, &b.reader.team_id).unwrap(), (vec![], false));
    assert!(get(rt, &id()).is_err());
    assert!(!root.exists());
    let guard = PathGuard::new(PathGuardConfig {
        workspace_root: rt.workspace_root.clone(),
        workspace_outer: rt.workspace_outer.clone(),
        outer_home: rt.outer_home.clone(),
        deny_core_writes: rt.config.guard.deny_core_writes,
        deny_patterns: rt.config.guard.deny_patterns.clone(),
    })
    .unwrap();
    let tools = FsService::new(guard);
    assert!(tools.write_text(root.join("forged.json"), "fake").is_err());
    assert!(!root.exists());
    let (question, _) = open(rt, b, "私有协商正文", false).unwrap();
    assert!(!rt.workspace_outer.join("result-threads").exists());
    for path in [root.join(filename(&question)), root.join("state.lock")] {
        assert!(path.is_file());
        assert!(tools.guard().check_read(&path).is_err());
        assert!(tools.guard().check_write(&path).is_err());
        assert!(tools.read_text(&path).is_err());
        assert!(tools.write_text(&path, "fake").is_err());
    }
    assert_eq!(get(rt, &question.id).unwrap(), question);
}

#[test]
fn exact_binding_and_previous_message_make_retries_idempotent_across_turns() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let b = binding();
    let next = Binding {
        reader_turn: id(),
        ..b.clone()
    };
    let body = "首轮问题\n".repeat(20_000);
    let (first, created) = open(rt, b.clone(), &body, true).unwrap();
    assert!(created && first.messages[0].scientific_workflow);
    assert_eq!(first.messages[0].text, body);
    assert_eq!(first.messages[0].turn_id, b.reader_turn);
    assert!(open(rt, b.clone(), "另一个问题", false).is_err());
    assert!(open(rt, next.clone(), "再问", false).is_err());
    let renamed = Binding {
        result_id: format!("{}.{}", b.publisher.team_id, "d".repeat(64)),
        ..next.clone()
    };
    assert!(open(rt, renamed, "改名后再问", false).is_err());
    let (reply, written) = post(rt, &first, &b.publisher, "reply", "答复").unwrap();
    assert!(written);
    let (follow, _) = post(rt, &reply, &b.reader, "followup", "追问").unwrap();
    assert_eq!(
        post(rt, &first, &b.publisher, "reply", "答复").unwrap(),
        (follow.clone(), false)
    );
    assert!(post(rt, &first, &b.publisher, "reply", "覆盖答复").is_err());
    let (last, _) = post(rt, &follow, &b.publisher, "reply", "补充").unwrap();
    let (done, _) = post(rt, &last, &b.reader, "accept", "").unwrap();
    assert_eq!(
        open(rt, b.clone(), &body, false).unwrap(),
        (done.clone(), false)
    );
    assert_eq!(
        post(rt, &last, &b.reader, "accept", "").unwrap(),
        (done.clone(), false)
    );
    assert!(post(rt, &done, &b.publisher, "close", "").is_err());
    for side in [&b.reader, &b.publisher] {
        assert_eq!(
            list(rt, &side.team_id).unwrap(),
            (vec![done.clone()], false)
        );
    }
    assert_eq!(list(rt, &id()).unwrap(), (vec![], false));
    assert!(open(rt, next, "新一轮", false).unwrap().1);
}

#[test]
fn only_the_waiting_side_can_reply_and_either_side_can_close() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    for close_by_reader in [true, false] {
        let b = binding();
        let (q, _) = open(rt, b.clone(), "?", false).unwrap();
        let replaced = Endpoint {
            session_id: id(),
            ..b.publisher.clone()
        };
        assert!(post(rt, &q, &replaced, "reply", "换人").is_err());
        assert!(post(rt, &q, &b.reader, "reply", "自答").is_err());
        assert!(post(rt, &q, &b.reader, "accept", "").is_err());
        assert!(post(rt, &q, &b.publisher, "reply", "  ").is_err());
        assert!(post(rt, &q, &b.publisher, "notice", "额外动作").is_err());
        assert!(append(
            rt,
            &q.id,
            &b.publisher,
            &id(),
            "reply",
            "错位",
            &id(),
            false
        )
        .is_err());
        assert_eq!(get(rt, &q.id).unwrap(), q);
        let actor = if close_by_reader {
            &b.reader
        } else {
            &b.publisher
        };
        let (closed, _) = post(rt, &q, actor, "close", "").unwrap();
        assert!(post(rt, &closed, &b.publisher, "reply", "迟到").is_err());
        assert_eq!(post(rt, &q, actor, "close", "").unwrap(), (closed, false));
    }
}

#[test]
fn races_create_only_one_question_and_commit_only_one_reply() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let b = binding();
    let barrier = Barrier::new(2);
    let create = || {
        barrier.wait();
        open(rt, b.clone(), "问题", false).unwrap()
    };
    let (a, b2) = thread::scope(|scope| {
        let worker = scope.spawn(create);
        (create(), worker.join().unwrap())
    });
    assert_eq!(a.0, b2.0);
    assert_ne!(a.1, b2.1);
    let reply = |text: &str| {
        barrier.wait();
        post(rt, &a.0, &b.publisher, "reply", text)
    };
    let (one, two) = thread::scope(|scope| {
        let worker = scope.spawn(|| reply("甲"));
        (reply("乙"), worker.join().unwrap())
    });
    assert_ne!(one.is_ok(), two.is_ok());
    let (winner, wrote) = one.or(two).unwrap();
    assert!(wrote);
    assert_eq!(get(rt, &a.0.id).unwrap(), winner);
    assert_eq!(winner.messages.len(), 2);
}

#[test]
fn followups_always_leave_room_for_an_answer_and_a_terminal_action() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let b = binding();
    let (mut t, _) = open(rt, b.clone(), "问题", false).unwrap();
    while t.messages.len() < 14 {
        let (actor, kind) = if t.messages.len() % 2 == 1 {
            (&b.publisher, "reply")
        } else {
            (&b.reader, "followup")
        };
        t = post(rt, &t, actor, kind, "继续").unwrap().0;
    }
    assert!(post(rt, &t, &b.reader, "followup", "还有一个问题").is_err());
    let (done, _) = post(rt, &t, &b.reader, "accept", "").unwrap();
    assert_eq!(done.messages.len(), 15);
}

#[test]
fn damaged_workspace_or_chain_is_isolated_without_disclosing_storage_paths() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let b = binding();
    let mut sibling = binding();
    sibling.reader = b.reader.clone();
    let (other, _) = open(rt, sibling.clone(), "保留", false).unwrap();
    let (q, _) = open(rt, b.clone(), "读取", false).unwrap();
    let (answer, _) = post(rt, &q, &b.publisher, "reply", "回答").unwrap();
    let path = rt
        .project_memory
        .home()
        .join("result-threads")
        .join(filename(&answer));
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (pointer, wrong) in [
        ("/workspace", "另一个项目"),
        ("/thread/messages/1/reply_to", "unknown"),
        ("/thread/messages/1/from", "reader"),
        ("/thread/id", "../wrong"),
        ("/thread/binding/published_turn", ""),
    ] {
        let mut forged = saved.clone();
        *forged.pointer_mut(pointer).unwrap() = wrong.into();
        fs::write(&path, forged.to_string()).unwrap();
        let error = get(rt, &answer.id).unwrap_err().to_string();
        assert!(!error.contains(&rt.workspace_root.display().to_string()));
        assert!(post(rt, &answer, &b.reader, "accept", "").is_err());
        assert_eq!(
            list(rt, &b.reader.team_id).unwrap(),
            (vec![other.clone()], true)
        );
        assert_eq!(
            list(rt, &sibling.publisher.team_id).unwrap(),
            (vec![other.clone()], false)
        );
    }
    assert!(get(rt, "../state.lock").is_err());
}

#[cfg(unix)]
#[test]
fn rejects_links_for_directory_lease_and_records() {
    use std::os::unix::fs::symlink;
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let b = binding();
    let root = rt.project_memory.home().join("result-threads");
    symlink(&rt.outer_home, &root).unwrap();
    assert!(open(rt, b.clone(), "问题", false).is_err());
    fs::remove_file(&root).unwrap();
    fs::create_dir_all(&root).unwrap();
    let file = rt.outer_home.join("external");
    fs::write(&file, "original").unwrap();
    symlink(&file, root.join("state.lock")).unwrap();
    assert!(open(rt, b.clone(), "问题", false).is_err());
    fs::remove_file(root.join("state.lock")).unwrap();
    let (q, _) = open(rt, b.clone(), "问题", false).unwrap();
    let record = root.join(filename(&q));
    fs::remove_file(&record).unwrap();
    symlink(&file, &record).unwrap();
    assert!(get(rt, &q.id).is_err());
    assert!(post(rt, &q, &b.publisher, "reply", "回答").is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), "original");
}
