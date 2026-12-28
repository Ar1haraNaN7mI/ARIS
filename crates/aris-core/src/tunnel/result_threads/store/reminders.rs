//! Local attention settings apply to one message, not to a tunnel. A reply
//! cannot inherit the outgoing participant's reminder, even after a crash.
use super::super::{enabled, inbox, DENIED};
use super::{
    atomic_write, directory, disk, fs, lock, plain, uuid, Binding, Path, PathBuf, Runtime, Uuid,
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const INVALID: &str = "协商提醒与当前待办不一致，请刷新收件箱。";
const CHANGED: &str = "这条协商的提醒已更新，请刷新后重新操作。";
const TIME: &str = "请指定未来的提醒时间，包含日期、时间和时区。";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reminder {
    pub priority: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    pub remind_at: Option<DateTime<Utc>>,
    pub reminder_revision: String,
}

impl Reminder {
    pub fn rank(&self, now: DateTime<Utc>) -> (u8, Option<DateTime<Utc>>) {
        match self.remind_at {
            Some(at) if at > now => (3, Some(at)),
            _ if self.priority => (0, None),
            Some(_) => (1, None),
            None => (2, None),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    workspace: PathBuf,
    tunnel_id: String,
    message_id: String,
    binding: Binding,
    reminder: Reminder,
}

fn path(root: &Path, tunnel: &str, message: &str) -> Result<PathBuf> {
    ensure!(uuid(tunnel) && uuid(message), INVALID);
    Ok(root.join(format!("{tunnel}.{message}.reminder")))
}

pub fn read(
    rt: &Runtime,
    root: &Path,
    tunnel: &str,
    message: &str,
    binding: &Binding,
) -> Result<Option<Reminder>> {
    let path = path(root, tunnel, message)?;
    if !plain(&path, false)? {
        return Ok(None);
    }
    let saved: Stored = disk(serde_json::from_slice(&disk(fs::read(path))?))?;
    ensure!(
        saved.workspace == rt.workspace_root
            && saved.tunnel_id == tunnel
            && saved.message_id == message
            && &saved.binding == binding
            && uuid(&saved.reminder.reminder_revision),
        INVALID
    );
    Ok(Some(saved.reminder))
}

#[derive(PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Prioritize,
    Unprioritize,
    Snooze,
    Resume,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    workspace: String,
    tunnel_id: String,
    message_id: String,
    expected_revision: String,
    action: Action,
    remind_at: Option<String>,
}

/// Share the writer lock with replies, but never rewrite a transcript,
/// schedule a task or expose an editing tool to the model.
pub fn organize_inbox(rt: &Runtime, params: &Value) -> Result<Value> {
    ensure!(params.is_object(), INVALID);
    let change: Change = serde_json::from_value(params.clone())
        .map_err(|_| anyhow::anyhow!("请指定项目、协商待办、提醒版本和操作。"))?;
    ensure!(
        rt.workspace_root.to_str() == Some(&change.workspace),
        "当前项目已切换，请刷新协商收件箱。"
    );
    ensure!(enabled(rt), DENIED);
    let Change {
        tunnel_id,
        message_id,
        expected_revision,
        action,
        remind_at,
        ..
    } = change;
    ensure!(uuid(&tunnel_id) && uuid(&message_id), INVALID);
    ensure!(
        expected_revision.is_empty() || uuid(&expected_revision),
        CHANGED
    );
    ensure!(
        (action == Action::Snooze) == params.get("remind_at").is_some(),
        "只有稍后提醒需要指定时间。"
    );
    let until = if action == Action::Snooze {
        let at = DateTime::parse_from_rfc3339(remind_at.as_deref().context(TIME)?)
            .map_err(|_| anyhow::anyhow!(TIME))?
            .with_timezone(&Utc);
        ensure!(at > Utc::now() && chrono::Datelike::year(&at) <= 9999, TIME);
        Some(at)
    } else {
        None
    };
    ensure!(directory(rt, false)?.is_some(), INVALID);
    let (root, _guard) = lock(rt)?;
    let binding = inbox::pending_binding(rt, &tunnel_id, &message_id)?;
    let mut reminder = read(rt, &root, &tunnel_id, &message_id, &binding)?.unwrap_or(Reminder {
        priority: false,
        remind_at: None,
        reminder_revision: String::new(),
    });
    ensure!(expected_revision == reminder.reminder_revision, CHANGED);
    match action {
        Action::Prioritize => reminder.priority = true,
        Action::Unprioritize => reminder.priority = false,
        Action::Resume => reminder.remind_at = None,
        Action::Snooze => {
            ensure!(until.is_some_and(|at| at > Utc::now()), TIME);
            reminder.remind_at = until;
        }
    }
    reminder.reminder_revision = Uuid::new_v4().to_string();
    let target = path(&root, &tunnel_id, &message_id)?;
    let saved = Stored {
        workspace: rt.workspace_root.clone(),
        tunnel_id,
        message_id,
        binding,
        reminder,
    };
    let bytes = disk(serde_json::to_vec(&saved))?;
    ensure!(enabled(rt), DENIED);
    ensure!(
        directory(rt, false)?.as_ref() == Some(&root)
            && plain(&target, false)? != expected_revision.is_empty(),
        CHANGED
    );
    disk(atomic_write(&target, &bytes))?;
    Ok(
        json!({"workspace":saved.workspace,"tunnel_id":saved.tunnel_id,"message_id":saved.message_id,
        "priority":saved.reminder.priority,"remind_at":saved.reminder.remind_at,
        "reminder_revision":saved.reminder.reminder_revision}),
    )
}
