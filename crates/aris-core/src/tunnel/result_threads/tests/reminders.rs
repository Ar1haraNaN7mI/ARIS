use super::*;
use std::{fs, path::PathBuf, sync::Barrier, thread};
use uuid::Uuid;

const LATER: &str = "2099-08-14T13:45:00+08:00";
const UTC: &str = "2099-08-14T05:45:00Z";

fn change(rt: &Runtime, t: &Thread, action: &str, revision: &str) -> Value {
    let mut params = json!({
        "workspace":rt.workspace_root, "action":action, "expected_revision":revision,
        "tunnel_id":t.id, "message_id":t.messages.last().unwrap().id,
    });
    if action == "snooze" {
        params["remind_at"] = json!(LATER);
    }
    params
}

fn path(rt: &Runtime, t: &Thread) -> PathBuf {
    rt.project_memory
        .home()
        .join("result-threads")
        .join(format!(
            "{}.{}.reminder",
            t.id,
            t.messages.last().unwrap().id
        ))
}

fn revision(value: &Value) -> &str {
    let rev = value["reminder_revision"].as_str().unwrap();
    assert!(Uuid::parse_str(rev).is_ok());
    rev
}

fn prompts(rt: &Runtime, receiver: &Team) -> Vec<String> {
    let Some(raw) = hints(rt, &receiver.id, "editor", &receiver.agents[0].session_id) else {
        return Vec::new();
    };
    assert!(!raw.contains("priority") && !raw.contains("remind") && !raw.contains("Private"));
    let packet: Value = serde_json::from_str(&raw).unwrap();
    ids(&packet["threads"])
}

fn ids(rows: &Value) -> Vec<String> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["tunnel_id"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn reminder_follows_one_message_and_leaves_discussion_and_publication_untouched() {
    let (fixture, rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    file_tools(rt);
    let publisher = editor_team(rt, "Publisher");
    let reader = editor_team(rt, "Reader");
    let t = discussion(rt, &reader, &publisher, "Private question");
    let original = open_for(rt, &publisher, &t).unwrap();
    let pin = change(rt, &t, "prioritize", "");
    let saved = organize_inbox(rt, &pin).unwrap();
    assert_eq!(
        saved,
        json!({
            "workspace":rt.workspace_root, "tunnel_id":t.id, "message_id":t.messages[0].id,
            "priority":true, "remind_at":null, "reminder_revision":revision(&saved)
        })
    );
    assert!(organize_inbox(rt, &pin).is_err());
    let snooze = change(rt, &t, "snooze", revision(&saved));
    let later = organize_inbox(rt, &snooze).unwrap();
    assert_eq!(later["priority"], true);
    assert_eq!(later["remind_at"], UTC);
    assert_ne!(revision(&later), revision(&saved));
    assert!(!fs::read_to_string(path(rt, &t))
        .unwrap()
        .contains("Private"));
    assert!(prompts(rt, &publisher).is_empty());
    assert_eq!(open_for(rt, &publisher, &t).unwrap(), original);
    assert_eq!(store::get(rt, &t.id).unwrap(), t);
    let all = index(rt, &t.binding.publisher, false).unwrap();
    assert_eq!(ids(&all["threads"]), [t.id.clone()]);
    assert!(!all.to_string().contains("remind"));
    let wake = change(rt, &t, "resume", revision(&later));
    let restored = organize_inbox(rt, &wake).unwrap();
    assert_eq!(restored["priority"], true);
    assert!(restored["remind_at"].is_null());
    assert_eq!(prompts(rt, &publisher), [t.id.clone()]);
    let later = organize_inbox(rt, &change(rt, &t, "snooze", revision(&restored))).unwrap();
    let clear = change(rt, &t, "unprioritize", revision(&later));
    let unpinned = organize_inbox(rt, &clear).unwrap();
    assert_eq!(unpinned["priority"], false);
    assert_eq!(unpinned["remind_at"], UTC);
    // A deliberate reply is still possible. The new recipient gets a fresh
    // inbox item and a prompt hint, regardless of the prior deadline.
    let (reply, _) = store::append(
        rt,
        &t.id,
        &t.binding.publisher,
        &t.messages[0].id,
        "reply",
        "Private response",
        "reply-turn",
        false,
    )
    .unwrap();
    assert!(!path(rt, &reply).exists());
    assert!(organize_inbox(rt, &change(rt, &t, "resume", revision(&unpinned))).is_err());
    assert_eq!(prompts(rt, &reader), [t.id.clone()]);
    let visible = inbox(rt).unwrap();
    assert_eq!(visible["incomplete"], false);
    let item = &visible["items"][0];
    assert_eq!(item["message_id"], reply.messages[1].id);
    assert!(item.get("reminder_revision").is_none() && item.get("priority").is_none());
    let next = organize_inbox(rt, &change(rt, &reply, "prioritize", "")).unwrap();
    let (closed, _) = store::append(
        rt,
        &t.id,
        &t.binding.reader,
        &reply.messages[1].id,
        "accept",
        "",
        "last-turn",
        false,
    )
    .unwrap();
    assert!(organize_inbox(rt, &change(rt, &reply, "unprioritize", revision(&next))).is_err());
    assert!(organize_inbox(rt, &change(rt, &closed, "prioritize", "")).is_err());
    assert!(prompts(rt, &reader).is_empty());
    assert_eq!(inbox(rt).unwrap()["items"], json!([]));
    assert!(rx.is_empty());
    server.abort();
}

#[tokio::test]
async fn orders_active_priority_then_due_then_new_and_snoozed_by_instant() {
    let (fixture, rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    file_tools(rt);
    let publisher = editor_team(rt, "Publisher");
    let make = |name| discussion(rt, &editor_team(rt, name), &publisher, "Private question");
    let first = make("First");
    let due = make("Due");
    let far = make("Far");
    let near = make("Near");
    let newest = make("Newest");
    let save = |t, action| organize_inbox(rt, &change(rt, t, action, "")).unwrap();
    save(&first, "prioritize");
    let snoozed = save(&due, "snooze");
    let priority = save(&far, "prioritize");
    organize_inbox(rt, &change(rt, &far, "snooze", revision(&priority))).unwrap();
    let mut soon = change(rt, &near, "snooze", "");
    soon["remind_at"] = json!("2099-08-14T05:44:59Z");
    organize_inbox(rt, &soon).unwrap();
    assert_eq!(
        prompts(rt, &publisher),
        [first.id.clone(), newest.id.clone()]
    );
    // Move one persisted deadline into the past without sleeping or
    // changing the host clock. Expiration is a projection, never a write.
    let file = path(rt, &due);
    let mut entry: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    entry["reminder"]["remind_at"] = json!("2000-01-01T00:00:00Z");
    let bytes = serde_json::to_vec(&entry).unwrap();
    fs::write(&file, &bytes).unwrap();
    let visible = inbox(rt).unwrap();
    assert_eq!(
        ids(&visible["items"]),
        [
            first.id.clone(),
            due.id.clone(),
            newest.id.clone(),
            near.id.clone(),
            far.id.clone()
        ]
    );
    assert_eq!(visible["items"][1]["remind_at"], "2000-01-01T00:00:00Z");
    assert_eq!(revision(&visible["items"][1]), revision(&snoozed));
    assert_eq!(
        prompts(rt, &publisher),
        [first.id, due.id.clone(), newest.id]
    );
    assert_eq!(fs::read(file).unwrap(), bytes);
    let acknowledged = organize_inbox(rt, &change(rt, &due, "resume", revision(&snoozed))).unwrap();
    assert!(acknowledged["remind_at"].is_null());
    assert!(rx.is_empty());
    server.abort();
}

#[tokio::test]
async fn concurrent_writers_cannot_replace_each_other_or_reuse_the_initial_version() {
    let (fixture, rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    file_tools(rt);
    let t = discussion(
        rt,
        &editor_team(rt, "A"),
        &editor_team(rt, "B"),
        "Private question",
    );
    let barrier = Barrier::new(2);
    let edit = |action| {
        barrier.wait();
        organize_inbox(rt, &change(rt, &t, action, ""))
    };
    let (a, b) = thread::scope(|scope| {
        let writer = scope.spawn(|| edit("prioritize"));
        (edit("snooze"), writer.join().unwrap())
    });
    assert_ne!(a.is_ok(), b.is_ok());
    let current = a.or(b).unwrap();
    let undo = if current["priority"] == true {
        "unprioritize"
    } else {
        "resume"
    };
    let restored = organize_inbox(rt, &change(rt, &t, undo, revision(&current))).unwrap();
    assert_eq!(restored["priority"], false);
    assert!(restored["remind_at"].is_null());
    assert_ne!(revision(&current), revision(&restored));
    assert!(organize_inbox(rt, &change(rt, &t, "prioritize", "")).is_err());
    assert_eq!(
        revision(&inbox(rt).unwrap()["items"][0]),
        revision(&restored)
    );
    assert!(rx.is_empty());
    server.abort();
}

#[tokio::test]
async fn only_unambiguous_live_and_authorized_items_can_be_organized() {
    let (fixture, rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    file_tools(rt);
    let reader = editor_team(rt, "A");
    let publisher = editor_team(rt, "B");
    let t = discussion(rt, &reader, &publisher, "Private question");
    let pin = change(rt, &t, "prioritize", "");
    let reject = |request: &Value| {
        assert!(organize_inbox(rt, request).is_err());
        assert!(!path(rt, &t).exists());
    };
    for patch in [
        json!({"workspace":rt.workspace_root.join("other")}),
        json!({"message_id":Uuid::new_v4()}),
        json!({"tunnel_id":"../../outside"}),
        json!({"action":"accept"}),
        json!({"dispatch":true}),
        json!({"expected_revision":null}),
        json!({"action":"snooze"}),
        json!({"action":"snooze","remind_at":null}),
        json!({"action":"snooze","remind_at":"2000-01-01T00:00:00Z"}),
        json!({"action":"snooze","remind_at":"2099-01-01T00:00:00"}),
        json!({"action":"resume","remind_at":LATER}),
        json!({"remind_at":null}),
    ] {
        let mut request = pin.clone();
        request
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        reject(&request);
    }
    let mut missing = pin.clone();
    missing.as_object_mut().unwrap().remove("expected_revision");
    reject(&missing);
    rt.sessions
        .set_archived(&reader.agents[0].session_id, true)
        .unwrap();
    reject(&pin);
    rt.sessions
        .set_archived(&reader.agents[0].session_id, false)
        .unwrap();
    let archive = |flag| {
        rt.teams
            .mutate(&publisher.id, |team| {
                team.archived = flag;
                Ok(())
            })
            .unwrap()
    };
    archive(true);
    reject(&pin);
    archive(false);
    let root = rt.project_memory.home().join("result-threads");
    let file = |id: &str| root.join(format!("{}.{}.{}.json", reader.id, publisher.id, id));
    let other = Uuid::new_v4().to_string();
    let mut copy: Value = serde_json::from_slice(&fs::read(file(&t.id)).unwrap()).unwrap();
    copy["thread"]["id"] = json!(other);
    copy["thread"]["messages"][0]["id"] = json!(Uuid::new_v4());
    fs::write(file(&other), serde_json::to_vec(&copy).unwrap()).unwrap();
    reject(&pin);
    let list = inbox(rt).unwrap();
    assert_eq!(list["incomplete"], true);
    assert_eq!(list["items"], json!([]));
    fs::remove_file(file(&other)).unwrap();
    rt.update_settings(crate::SettingsPatch {
        memory_inject: Some(false),
        ..Default::default()
    })
    .unwrap();
    reject(&pin);
    assert!(rx.is_empty());
    server.abort();
}

#[tokio::test]
async fn broken_or_copied_reminder_never_hides_a_question_or_overwrites_the_record() {
    let (fixture, rx, server) = fixture_with_learning(true).await;
    let rt = &fixture.runtime;
    file_tools(rt);
    let publisher = editor_team(rt, "Publisher");
    let other = discussion(rt, &editor_team(rt, "Reader A"), &publisher, "Private A");
    let t = discussion(rt, &editor_team(rt, "Reader B"), &publisher, "Private B");
    let saved = organize_inbox(rt, &change(rt, &other, "snooze", "")).unwrap();
    let from = path(rt, &other);
    let target = path(rt, &t);
    let original = fs::read(&from).unwrap();
    let check = || {
        let visible = inbox(rt).unwrap();
        assert_eq!(visible["incomplete"], true);
        assert_eq!(ids(&visible["items"]), [t.id.clone(), other.id.clone()]);
        assert!(visible["items"][0].get("remind_at").is_none());
        assert_eq!(revision(&visible["items"][1]), revision(&saved));
        assert_eq!(prompts(rt, &publisher), [t.id.clone()]);
        assert!(open_for(rt, &publisher, &t).is_ok());
        let result = organize_inbox(rt, &change(rt, &t, "resume", "")).unwrap_err();
        assert!(!result.to_string().contains("result-threads"));
    };
    for damaged in [&original[..], b"{" as &[u8]] {
        fs::write(&target, damaged).unwrap();
        check();
        assert_eq!(fs::read(&target).unwrap(), damaged);
    }
    fs::remove_file(&target).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&from, &target).unwrap();
        check();
        assert_eq!(fs::read_link(&target).unwrap(), from);
    }
    #[cfg(windows)]
    if std::os::windows::fs::symlink_file(&from, &target).is_ok() {
        check();
        assert!(fs::symlink_metadata(&target)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(target.canonicalize().unwrap(), from.canonicalize().unwrap());
    }
    assert_eq!(fs::read(&from).unwrap(), original);
    assert!(rx.is_empty());
    server.abort();
}
