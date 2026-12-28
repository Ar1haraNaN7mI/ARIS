//! One immutable binding per conversation. Only local writes share the
//! project lock; delivery verification and scheduling happen outside it.
use crate::{settings::atomic_write, Runtime};
use anyhow::{anyhow, ensure, Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(super) mod reminders;
#[cfg(test)]
mod tests;

const STORAGE: &str = "成果协商记录不可用，请检查当前项目的本地存储。";
const INVALID: &str = "成果协商记录与当前项目或原始会话不一致。";
const STALE: &str = "对方已更新协商记录，请读取最新消息后再操作。";
const LIMIT: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub(super) struct Endpoint {
    pub(super) team_id: String,
    pub(super) agent_id: String,
    pub(super) session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Binding {
    pub(super) reader: Endpoint,
    pub(super) publisher: Endpoint,
    pub(super) result_id: String,
    pub(super) reader_turn: String,
    pub(super) published_turn: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Message {
    pub(super) id: String,
    pub(super) kind: String,
    pub(super) from: String,
    pub(super) reply_to: Option<String>,
    pub(super) text: String,
    pub(super) at: String,
    pub(super) turn_id: String,
    pub(super) scientific_workflow: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Thread {
    pub(super) id: String,
    pub(super) binding: Binding,
    pub(super) messages: Vec<Message>,
}

// Keep the local path out of both agents' transcripts and the public API.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    workspace: PathBuf,
    thread: Thread,
}

fn uuid(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
}

fn valid(binding: &Binding) -> bool {
    let Binding {
        reader,
        publisher,
        result_id,
        reader_turn,
        published_turn,
    } = binding;
    [reader, publisher].iter().all(|end| {
        uuid(&end.team_id) && !end.agent_id.trim().is_empty() && !end.session_id.trim().is_empty()
    }) && reader.team_id != publisher.team_id
        && reader.session_id != publisher.session_id
        && !reader_turn.trim().is_empty()
        && !published_turn.trim().is_empty()
        && result_id.split_once('.').is_some_and(|(team, digest)| {
            team == publisher.team_id
                && digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

fn terminal(kind: &str) -> bool {
    matches!(kind, "accept" | "close")
}

// Apply exactly the same state machine to a persisted chain and to a new
// action. Every question reserves space for a reply and a terminal message.
fn check(binding: &Binding, history: &[Message], next: &Message) -> Result<()> {
    let kind = next.kind.as_str();
    let side = next.from.as_str();
    ensure!(
        matches!(side, "reader" | "publisher")
            && uuid(&next.id)
            && !next.turn_id.trim().is_empty()
            && DateTime::parse_from_rfc3339(&next.at).is_ok(),
        INVALID
    );
    ensure!(
        terminal(kind) || !next.text.trim().is_empty(),
        "请填写协商内容。"
    );
    let Some(last) = history.last() else {
        ensure!(
            kind == "question"
                && side == "reader"
                && next.reply_to.is_none()
                && next.turn_id == binding.reader_turn,
            INVALID
        );
        return Ok(());
    };
    ensure!(!terminal(&last.kind), "本次协商已结束。");
    ensure!(next.reply_to.as_ref() == Some(&last.id), STALE);
    ensure!(
        kind == "close"
            || matches!(
                (last.kind.as_str(), side, kind),
                ("question" | "followup", "publisher", "reply")
                    | ("reply", "reader", "followup" | "accept")
            ),
        "当前发言方或操作与协商进度不符。"
    );
    let required = match kind {
        "followup" => 3,
        "reply" => 2,
        _ => 1,
    };
    ensure!(
        history.len() + required <= LIMIT,
        "本次协商已到追问上限，请采纳或关闭。"
    );
    Ok(())
}

fn verify(thread: &Thread) -> Result<()> {
    ensure!(
        uuid(&thread.id) && valid(&thread.binding) && (1..=LIMIT).contains(&thread.messages.len()),
        INVALID
    );
    let mut seen = HashSet::new();
    for (index, message) in thread.messages.iter().enumerate() {
        ensure!(seen.insert(&message.id), INVALID);
        check(&thread.binding, &thread.messages[..index], message)?;
    }
    Ok(())
}

fn disk<T, E>(result: std::result::Result<T, E>) -> Result<T> {
    result.map_err(|_| anyhow!(STORAGE))
}

fn plain(path: &Path, directory: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Ok(meta)
            if !meta.file_type().is_symlink()
                && (if directory {
                    meta.is_dir()
                } else {
                    meta.is_file()
                }) =>
        {
            Ok(true)
        }
        _ => Err(anyhow!(STORAGE)),
    }
}

pub(super) fn directory(rt: &Runtime, create: bool) -> Result<Option<PathBuf>> {
    // PathGuard reserves the per-project memory home for managed tools.
    let home = rt.project_memory.home();
    if !plain(home, true)? {
        if !create {
            return Ok(None);
        }
        disk(fs::create_dir_all(home))?;
        ensure!(plain(home, true)?, STORAGE);
    }
    let root = disk(home.canonicalize())?.join("result-threads");
    if !plain(&root, true)? {
        if !create {
            return Ok(None);
        }
        disk(fs::create_dir_all(&root))?;
        ensure!(plain(&root, true)?, STORAGE);
    }
    ensure!(disk(root.canonicalize())? == root, STORAGE);
    Ok(Some(root))
}

fn lock(rt: &Runtime) -> Result<(PathBuf, File)> {
    let root = directory(rt, true)?.context(STORAGE)?;
    let path = root.join("state.lock");
    plain(&path, false)?;
    let guard = disk(
        OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path),
    )?;
    disk(fs2::FileExt::lock_exclusive(&guard))?;
    ensure!(
        plain(&path, false)? && directory(rt, false)?.as_ref() == Some(&root),
        STORAGE
    );
    Ok((root, guard))
}

fn filename(thread: &Thread) -> String {
    format!(
        "{}.{}.{}.json",
        thread.binding.reader.team_id, thread.binding.publisher.team_id, thread.id
    )
}

// Names are only a coarse index. Verify every loaded file against all three
// identifiers so that renaming or copying a record cannot redirect a thread.
fn matching(root: &Path, include: impl Fn(&str, &str, &str) -> bool) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    visit_files(root, |a, b, id, path| {
        if include(a, b, id) {
            paths.push(path);
        }
    })?;
    Ok(paths)
}

fn visit_files(root: &Path, mut visit: impl FnMut(&str, &str, &str, PathBuf)) -> Result<bool> {
    let mut incomplete = false;
    for entry in disk(fs::read_dir(root))? {
        let entry = disk(entry)?;
        let name = entry.file_name();
        let Some(name) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        let mut parts = name.split('.');
        if let (Some(a), Some(b), Some(id), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            visit(a, b, id, entry.path());
        } else {
            incomplete = true;
        }
    }
    Ok(incomplete)
}

fn read(rt: &Runtime, path: &Path) -> Result<Thread> {
    ensure!(plain(path, false)?, INVALID);
    let saved: Stored = disk(serde_json::from_slice(&disk(fs::read(path))?))?;
    let thread = saved.thread;
    ensure!(
        saved.workspace == rt.workspace_root
            && path.file_name().and_then(|s| s.to_str()) == Some(filename(&thread).as_str()),
        INVALID
    );
    verify(&thread)?;
    Ok(thread)
}

fn write(rt: &Runtime, root: &Path, thread: Thread, new: bool) -> Result<(Thread, bool)> {
    verify(&thread)?;
    let path = root.join(filename(&thread));
    ensure!(
        plain(&path, false)? != new && directory(rt, false)?.as_deref() == Some(root),
        STORAGE
    );
    let saved = Stored {
        workspace: rt.workspace_root.clone(),
        thread,
    };
    disk(atomic_write(&path, &disk(serde_json::to_vec(&saved))?))?;
    Ok((saved.thread, true))
}

pub(super) fn get(rt: &Runtime, id: &str) -> Result<Thread> {
    ensure!(uuid(id), INVALID);
    let root = directory(rt, false)?.context(INVALID)?;
    let paths = matching(&root, |_, _, key| key == id)?;
    ensure!(paths.len() == 1, INVALID);
    read(rt, &paths[0])
}

// A project poll walks the directory once, not once per team or participant.
// Check duplicate routing keys before projecting anything, including cases
// where a copied file has a mismatched or damaged binding.
pub(super) fn visit_pending(rt: &Runtime, mut visit: impl FnMut(Thread)) -> Result<bool> {
    use std::collections::HashMap;
    let Some(root) = directory(rt, false)? else {
        return Ok(false);
    };
    let mut files = HashMap::new();
    let mut incomplete = visit_files(&root, |_, _, id, path| {
        files
            .entry(id.to_owned())
            .and_modify(|entry| *entry = None)
            .or_insert(Some(path));
    })?;
    for path in files.into_values() {
        let Some(thread) = path.and_then(|p| read(rt, &p).ok()) else {
            incomplete = true;
            continue;
        };
        if !terminal(&thread.messages.last().unwrap().kind) {
            visit(thread);
        }
    }
    Ok(incomplete)
}

pub(super) fn list(rt: &Runtime, team_id: &str) -> Result<(Vec<Thread>, bool)> {
    ensure!(uuid(team_id), INVALID);
    let Some(root) = directory(rt, false)? else {
        return Ok((vec![], false));
    };
    let mut incomplete = false;
    let mut threads = Vec::new();
    let mut seen = HashSet::new();
    let mut conflicts = HashSet::new();
    for path in matching(&root, |a, b, _| a == team_id || b == team_id)? {
        match read(rt, &path) {
            Ok(thread) if seen.insert(thread.id.clone()) => threads.push(thread),
            Ok(thread) => {
                conflicts.insert(thread.id);
            }
            Err(_) => incomplete = true,
        }
    }
    threads.retain(|t| !conflicts.contains(&t.id));
    threads.sort_by(|a, b| {
        b.messages
            .last()
            .unwrap()
            .at
            .cmp(&a.messages.last().unwrap().at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok((threads, incomplete || !conflicts.is_empty()))
}

fn message(
    kind: &str,
    from: &str,
    previous: Option<&str>,
    text: &str,
    turn: &str,
    scientific: bool,
) -> Message {
    Message {
        id: Uuid::new_v4().to_string(),
        kind: kind.into(),
        from: from.into(),
        reply_to: previous.map(str::to_owned),
        text: text.into(),
        at: Utc::now().to_rfc3339_opts(SecondsFormat::Nanos, true),
        turn_id: turn.into(),
        scientific_workflow: scientific,
    }
}

pub(super) fn open(
    rt: &Runtime,
    binding: Binding,
    text: &str,
    scientific: bool,
) -> Result<(Thread, bool)> {
    ensure!(valid(&binding), INVALID);
    ensure!(!text.trim().is_empty(), "请填写协商内容。");
    let (root, _guard) = lock(rt)?;
    let mut active = false;
    for path in matching(&root, |a, b, _| {
        a == binding.reader.team_id && b == binding.publisher.team_id
    })? {
        let thread = read(rt, &path)?;
        let anchor = &thread.binding;
        if anchor == &binding {
            ensure!(
                thread.messages[0].text == text,
                "本轮已有对该成果的提问，请在原协商中继续。"
            );
            return Ok((thread, false));
        }
        if anchor.reader == binding.reader
            && anchor.publisher == binding.publisher
            // Renaming a team can change its catalog key without changing
            // the author's delivery. Keep the existing discussion in use.
            && (anchor.result_id == binding.result_id
                || anchor.published_turn == binding.published_turn)
            && !terminal(&thread.messages.last().unwrap().kind)
        {
            active = true;
        }
    }
    ensure!(
        !active,
        "双方对这份成果已有未结束的协商，请在原协商中继续。"
    );
    let first = message(
        "question",
        "reader",
        None,
        text,
        &binding.reader_turn,
        scientific,
    );
    let thread = Thread {
        id: Uuid::new_v4().to_string(),
        binding,
        messages: vec![first],
    };
    write(rt, &root, thread, true)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn append(
    rt: &Runtime,
    id: &str,
    actor: &Endpoint,
    previous: &str,
    kind: &str,
    text: &str,
    turn_id: &str,
    scientific: bool,
) -> Result<(Thread, bool)> {
    ensure!(
        uuid(id) && uuid(previous) && !turn_id.trim().is_empty(),
        INVALID
    );
    let (root, _guard) = lock(rt)?;
    let mut thread = get(rt, id)?;
    let side = if actor == &thread.binding.reader {
        "reader"
    } else if actor == &thread.binding.publisher {
        "publisher"
    } else {
        return Err(anyhow!(INVALID));
    };
    // A retried call may arrive after another reply. Do not enqueue a new
    // wakeup or overwrite the original turn's provenance.
    if let Some(sent) = thread
        .messages
        .iter()
        .find(|m| m.reply_to.as_deref() == Some(previous))
    {
        ensure!(
            sent.from == side && sent.kind == kind && sent.text == text,
            STALE
        );
        return Ok((thread, false));
    }
    let next = message(kind, side, Some(previous), text, turn_id, scientific);
    check(&thread.binding, &thread.messages, &next)?;
    thread.messages.push(next);
    write(rt, &root, thread, false)
}
