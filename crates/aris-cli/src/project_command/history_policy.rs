//! A history read and a policy read may straddle a concurrent edit. Attach
//! preferences only to exact, live heads in the requested history, never to
//! the previous text, a deleted version, or another project's timeline.
use anyhow::Result;
use aris_core::project_memory::{
    Actor, Entry, ProjectMemory, RecallMode, RecallPolicy, RecallState, Revision,
};
use chrono::{DateTime, Utc};
use std::{collections::HashMap, io::Write};

#[cfg(test)]
mod tests;

pub(crate) fn for_versions(store: &ProjectMemory, versions: &[Revision]) -> Result<RecallPolicy> {
    let (_, _, mut policy) = store.policy_snapshot()?;
    let mut heads: HashMap<&str, &Revision> = HashMap::new();
    for row in versions {
        let head = heads.entry(&row.entry.id).or_insert(row);
        if row.version > head.version {
            *head = row;
        }
    }
    policy.items.retain(|item| {
        heads.get(item.id.as_str()).is_some_and(|head| {
            head.action != "deleted" && head.entry.updated_at == item.updated_at
        })
    });
    Ok(policy)
}

pub(super) fn description(state: &RecallState) -> &'static str {
    match state.mode {
        RecallMode::Pinned if state.blocked => "常驻已暂停，回滚后需重新设置常驻",
        RecallMode::Pinned => "当前版本常驻，回滚后需重新设置常驻",
        RecallMode::SearchOnly => "仅检索，回滚后保留",
        RecallMode::Auto if state.faded => "自动，已淡出，直接命中时仍可使用",
        RecallMode::Auto if state.blocked => "自动，待核对整理提醒",
        RecallMode::Auto => "自动",
    }
}

fn state_at(
    store: &ProjectMemory,
    id: &str,
    updated_at: DateTime<Utc>,
) -> Option<(String, RecallState)> {
    let (_, _, policy) = store.policy_snapshot().ok()?;
    let state = policy
        .items
        .into_iter()
        .find(|state| state.id == id && state.updated_at == updated_at)?;
    Some((policy.revision, state))
}

pub(super) fn rollback(
    store: &ProjectMemory,
    id: &str,
    target: u64,
    expected: &str,
    mut out: impl Write,
) -> Result<()> {
    let before = before_restore(store, id, expected);
    let entry = store.rollback(id, target, expected, Actor::user("cli"))?;
    writeln!(
        out,
        "已将 {} 回滚至 v{target}，历史版本已保留。",
        entry.title
    )?;
    report_restore(store, &entry, before, out)
}

pub(super) fn before_restore(
    store: &ProjectMemory,
    id: &str,
    expected: &str,
) -> Option<RecallMode> {
    state_at(store, id, expected.parse().ok()?).map(|(_, state)| state.mode)
}

pub(super) fn report_restore(
    store: &ProjectMemory,
    entry: &Entry,
    before: Option<RecallMode>,
    mut out: impl Write,
) -> Result<()> {
    let id = &entry.id;
    let Some((revision, now)) = state_at(store, id, entry.updated_at) else {
        writeln!(
            out,
            "当前用法暂时无法核对，请用 aris memory policy 查看最新设置。"
        )?;
        return Ok(());
    };
    match (before, now.mode) {
        (Some(RecallMode::Pinned), RecallMode::Auto) => {
            writeln!(out, "当前用法  自动。常驻只绑定回滚前的版本。")?;
            writeln!(out, "重新常驻  aris memory policy {id} --mode pinned --updated-at {} --revision {revision}", entry.updated_at.to_rfc3339())?;
        }
        (Some(RecallMode::SearchOnly), RecallMode::SearchOnly) => {
            writeln!(out, "当前用法  仅检索，已保留。")?;
        }
        (_, RecallMode::SearchOnly) => writeln!(out, "当前用法  仅检索")?,
        _ => writeln!(out, "当前用法  {}", description(&now))?,
    }
    Ok(())
}
