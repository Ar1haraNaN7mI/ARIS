use super::*;
use crate::{
    project_memory::{Entry, MemoryTrace, ResultSource},
    synthesis::{
        answer_references,
        impact::{memory_updates, tracked_updates},
        save,
        tests::published_team,
    },
    tests::RuntimeFixture,
    GoalSpec, SessionEvent, TaskRecord,
};

fn reply(rt: &Runtime, owner: &DeliverySource, note: &Entry) -> Vec<MemoryReference> {
    let session = rt.sessions.get(&owner.session_id).unwrap();
    let mut chat = session.write();
    let mut trace = MemoryTrace::default();
    trace.record_search(&json!({"entries":[note]}).to_string());
    chat.append(SessionEvent::TurnStart {
        id: owner.turn_id.clone(),
        at: Utc::now(),
        profile_id: None,
        model_id: None,
        family: None,
    });
    chat.append(SessionEvent::AssistantMessage {
        id: owner.event_id.clone(),
        text: owner.text.clone(),
        at: Utc::now(),
        reasoning: None,
        provider_items: None,
        replay_route: None,
    });
    trace.append_to(&mut chat, &owner.turn_id, &owner.event_id, &owner.text);
    chat.append(SessionEvent::TurnEnd {
        id: owner.turn_id.clone(),
        at: Utc::now(),
    });
    answer_references(&chat, owner)
}

fn pair(rt: &Runtime) -> (Team, Snapshot, Snapshot, Entry) {
    let note = rt.project_memory.save("口径", "内部旧依据", None).unwrap();
    let (mut team, mut old, _) = published_team(rt);
    let role = &mut team.agents[0];
    let chat = rt.sessions.get(&role.session_id).unwrap();
    chat.write().events.clear();
    old.memory_references = reply(rt, &old.owner, &note);
    save(rt, &team, &old).unwrap();
    // A subsequent consultation observed V1 but did not publish anything.
    let mut extra = old.owner.clone();
    extra.turn_id = "later-chat".into();
    extra.event_id = "answer-chat".into();
    reply(rt, &extra, &note);
    let head = rt
        .project_memory
        .save(
            "口径",
            "内部新依据",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    let role = &mut team.agents[0];
    let mut task = TaskRecord::new(GoalSpec::new("revise report")).unwrap();
    task.session_id = Some(role.session_id.clone());
    task.owner = rt
        .tasks
        .task(role.task_id.as_deref().unwrap())
        .unwrap()
        .owner;
    let task = rt.tasks.create_task(task).unwrap();
    rt.tasks
        .transition_task(&task.id, TaskState::Running)
        .unwrap();
    let run = rt.tasks.create_run(&task.id, 1).unwrap();
    rt.tasks
        .transition_run(&run.id, RunState::Completed)
        .unwrap();
    rt.tasks
        .transition_task(&task.id, TaskState::Completed)
        .unwrap();
    role.task_id = Some(task.id);
    role.run_id = Some(run.id);
    let mut now = old.clone();
    now.owner.task_id = role.task_id.clone();
    now.owner.run_id = role.run_id.clone();
    now.owner.turn_id = "turn-2".into();
    now.owner.event_id = "answer-2".into();
    now.owner.text = "new answer".into();
    let file = &mut now.owner.artifacts[0];
    file.event_id = "write-2".into();
    file.task_id = role.task_id.clone();
    file.run_id = role.run_id.clone();
    file.text = "new publication".into();
    file.size_bytes = file.text.len();
    file.sha256 = synthesis::hash(file.text.as_bytes());
    fs::write(rt.workspace_root.join(&file.path), &file.text).unwrap();
    now.memory_references = reply(rt, &now.owner, &head);
    now.at = Utc::now().to_rfc3339();
    save(rt, &team, &now).unwrap();
    rt.sessions.persist_now_result(&chat).unwrap();
    fs::write(
        rt.workspace_outer
            .join("teams")
            .join(&team.id)
            .join("team.json"),
        serde_json::to_vec(&team).unwrap(),
    )
    .unwrap();
    (team, old, now, head)
}

fn request(rt: &Runtime, p: &Publication) -> Value {
    json!({"workspace":rt.workspace_root,"team_id":p.team_id,"agent_id":p.agent_id,
        "session_id":p.session_id,"turn_id":p.turn_id,"note_id":p.note_id,
        "version":p.version,"updated_at":p.updated_at,"revision":p.revision,
        "previous_turn_id":p.previous.as_ref().map(|v| &v.turn_id)})
}

#[test]
fn comparison_uses_publications_even_after_an_intervening_chat_and_live_file_drift() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let (_, old, now, note) = pair(rt);
    assert!(memory_updates(rt).unwrap().publications.is_empty());
    let updates = tracked_updates(rt).unwrap();
    assert_eq!(updates.publications.len(), 1);
    let p = &updates.publications[0];
    assert_eq!(p.status, "current");
    assert_eq!(p.version, 2);
    assert_eq!(p.relation, "searched");
    let diff = p.previous.as_ref().unwrap();
    assert_eq!(diff.version, 1);
    assert_eq!(diff.turn_id, old.owner.turn_id);
    assert!(diff.text_changed);
    assert_eq!(diff.changed_files, ["evidence.md"]);
    let brief = serde_json::to_string(p).unwrap();
    for private in [
        "内部新依据",
        "private draft",
        "new publication",
        "new answer",
    ] {
        assert!(!brief.contains(private));
    }
    let params = request(rt, p);
    fs::write(rt.workspace_root.join("evidence.md"), "later draft").unwrap();
    let view = compare(rt, &params).unwrap();
    assert_eq!(view["publication"]["status"], "affected");
    assert_eq!(view["before"]["artifacts"][0]["text"], "private draft");
    assert_eq!(view["after"]["artifacts"][0]["text"], "new publication");
    assert_eq!(view["after"]["text"], now.owner.text);
    assert!(!view.to_string().contains("access_token=private"));
    for key in [
        "workspace",
        "session_id",
        "turn_id",
        "previous_turn_id",
        "revision",
    ] {
        let mut wrong = params.clone();
        wrong[key] = json!("unrelated");
        assert!(compare(rt, &wrong).is_err(), "{key}");
    }
    rt.project_memory
        .delete(&note.id, &note.updated_at.to_rfc3339())
        .unwrap();
    assert!(compare(rt, &params).is_err());
}

#[test]
fn an_old_read_requires_a_verified_distinct_publication() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let (team, mut old, mut now, _) = pair(rt);
    let p = tracked_updates(rt).unwrap().publications.pop().unwrap();
    let params = request(rt, &p);
    let path = synthesis::directory(&rt.workspace_outer, &team.id)
        .unwrap()
        .join(synthesis::publication_name(
            &old.owner.agent_id,
            &old.owner.turn_id,
        ));
    old.owner.text = "different frozen reply".into();
    fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
    assert!(compare(rt, &params).is_err());
    old.owner.artifacts[0].text = "broken".into();
    fs::write(path, serde_json::to_vec(&old).unwrap()).unwrap();
    let p = tracked_updates(rt).unwrap().publications.pop().unwrap();
    assert!(p.previous.is_none());
    assert!(compare(rt, &request(rt, &p)).unwrap()["before"].is_null());
    let reference = &mut now.memory_references[0];
    reference.searched = false;
    reference.provided = true;
    save(rt, &team, &now).unwrap();
    assert!(tracked_updates(rt).unwrap().publications.is_empty());
    now.memory_references[0].via_results.push(ResultSource {
        result_id: "upstream".into(),
        ..Default::default()
    });
    save(rt, &team, &now).unwrap();
    let p = tracked_updates(rt).unwrap().publications.pop().unwrap();
    assert_eq!(p.relation, "result");
    assert!(p.previous.is_none());
}

#[test]
fn a_mixed_turn_cannot_be_its_own_previous_publication() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let (team, old, mut now, _) = pair(rt);
    let mut row = rt
        .project_memory
        .impact(
            &old.memory_references[0].id,
            &rt.sessions,
            &rt.workspace_outer,
        )
        .unwrap()
        .rows
        .into_iter()
        .find(|r| r.turn_id == old.owner.turn_id)
        .unwrap();
    row.turn_id = now.owner.turn_id.clone();
    row.assistant_id = Some(now.owner.event_id.clone());
    now.memory_references.extend(old.memory_references);
    save(rt, &team, &now).unwrap();
    let head = &now.memory_references[0];
    let note = InboxNote {
        id: head.id.clone(),
        title: String::new(),
        version: 2,
        updated_at: head.updated_at,
        deleted: false,
    };
    let mut result = vec![];
    preview_with(rt, &team, None, &mut |t, preview, snapshots| {
        result = collect(
            rt,
            t,
            preview,
            snapshots,
            std::slice::from_ref(&note),
            &[(&note.id, &row)],
        );
    })
    .unwrap();
    assert_eq!(result.len(), 1);
    assert!(result[0].previous.is_none());
}

#[test]
fn file_delta_uses_frozen_bytes_not_the_write_event_or_reuse_flag() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let (_, old, mut now, _) = pair(&fixture.runtime);
    let old = Earlier {
        team_id: old.team_id,
        owner: old.owner,
        at: old.at,
        memory_references: old.memory_references,
    };
    now.owner.text = old.owner.text.clone();
    now.owner.artifacts[0].text = old.owner.artifacts[0].text.clone();
    now.owner.artifacts[0].sha256 = old.owner.artifacts[0].sha256.clone();
    let diff = old.difference(1, &now.owner);
    assert!(!diff.text_changed && diff.changed_files.is_empty());
    now.owner.artifacts[0].path = "renamed.md".into();
    let diff = old.difference(1, &now.owner);
    assert_eq!(diff.removed_files, ["evidence.md"]);
    assert_eq!(diff.added_files, ["renamed.md"]);
    assert!(diff.changed_files.is_empty());
}
