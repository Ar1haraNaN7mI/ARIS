//! Local user decisions about a KEI suggestion. An event is a record of
//! judgment, never an approval to send, pay, rewrite a note or run a tool.
//! Keep only checks explicitly handled by a user once a newer review arrives.
use super::{checks, CheckRequest, ReviewCheck, State, Watch, FILE};
use crate::{
    project_memory::{sensitive, Revision},
    Runtime,
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionStatus {
    Accepted,
    Deferred,
    Dismissed,
    Completed,
    Reopened,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionVia {
    Panel,
    Cli,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionEvent {
    pub sequence: u64,
    pub at: DateTime<Utc>,
    pub via: DecisionVia,
    pub status: DecisionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionLog {
    pub id: String,
    pub version: u64,
    pub updated_at: DateTime<Utc>,
    pub reviewed_at: DateTime<Utc>,
    pub check: ReviewCheck,
    pub model: String,
    pub returned_model: Option<String>,
    pub events: Vec<DecisionEvent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionRequest {
    pub pointer: CheckRequest,
    pub expected_sequence: u64,
    pub status: DecisionStatus,
    pub note: Option<String>,
}

const INVALID: &str = "复核处理记录不一致，请核对项目复核账本。";
const CONFLICT: &str = "这条建议已有新的处理记录，请刷新后核对，再决定是否保存。";

pub(super) fn validate(id: &str, watch: &Watch) -> Result<()> {
    let mut seen = HashSet::new();
    for log in &watch.decisions {
        ensure!(
            log.id == id
                && log.version > watch.after
                && !log.events.is_empty()
                && !log.check.id.is_empty()
                && seen.insert((log.version, &log.check.id))
                && log.events[0].status != DecisionStatus::Reopened
                && log
                    .events
                    .iter()
                    .enumerate()
                    .all(|(i, e)| e.sequence == i as u64 + 1),
            INVALID
        );
    }
    Ok(())
}

fn comment(text: Option<&str>) -> Result<Option<String>> {
    let Some(text) = text.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    ensure!(
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t')),
        "处理说明含有控制字符，请移除后再保存。"
    );
    ensure!(
        !sensitive(text),
        "处理说明可能包含密钥或凭据，请移除后再保存。"
    );
    Ok(Some(text.to_owned()))
}

/// The selected immutable report (not the current state of the original
/// answer) is the subject. In particular a user can record completion after
/// correcting a publication. Navigating to a source still needs resolve_check.
pub fn decide_review(
    rt: &Runtime,
    request: DecisionRequest,
    via: DecisionVia,
) -> Result<DecisionLog> {
    let DecisionRequest {
        pointer,
        expected_sequence,
        status,
        note,
    } = request;
    let note = comment(note.as_deref())?;
    let memory = &rt.project_memory;
    ensure!(
        memory.home().join(FILE).try_exists()?,
        "当前项目没有可处理的复核记录"
    );
    let _lock = memory.lock_notes()?;
    let mut state = State::read(memory)?;
    let (review, check, _) = checks::selected_locked(memory, &state, &pointer)?;
    let log = DecisionLog {
        id: pointer.id.clone(),
        version: pointer.version,
        updated_at: pointer.updated_at,
        reviewed_at: pointer.reviewed_at,
        check: check.clone(),
        model: review.model.clone(),
        returned_model: review.returned_model.clone(),
        events: Vec::new(),
    };
    let watch = state.watched.get_mut(&pointer.id).context(INVALID)?;
    let position = watch
        .decisions
        .iter()
        .position(|item| item.version == log.version && item.check.id == log.check.id);
    let log = if let Some(index) = position {
        let original = &mut watch.decisions[index];
        ensure!(
            original.updated_at == log.updated_at
                && original.reviewed_at == log.reviewed_at
                && original.check == log.check
                && original.model == log.model
                && original.returned_model == log.returned_model,
            INVALID
        );
        original
    } else {
        watch.decisions.push(log);
        watch.decisions.last_mut().context(INVALID)?
    };
    ensure!(log.events.len() as u64 == expected_sequence, CONFLICT);
    if let Some(last) = log.events.last() {
        ensure!(
            last.status != status || (note.is_some() && last.note != note),
            "处理状态未变化，请填写新的说明或选择其他状态。"
        );
    } else {
        ensure!(
            status != DecisionStatus::Reopened,
            "这条建议还没有处理记录。"
        );
    }
    log.events.push(DecisionEvent {
        sequence: expected_sequence.checked_add(1).context(INVALID)?,
        at: Utc::now(),
        via,
        status,
        note,
    });
    let saved = log.clone();
    state.write(memory)?;
    Ok(saved)
}

pub fn decision_history(rt: &Runtime, id: Option<&str>) -> Result<Vec<DecisionLog>> {
    let versions = rt.project_memory.history(id)?;
    decisions_for_versions(rt, &versions)
}

/// Join to the precise rows already read for a timeline. Recheck the live
/// heads under the same lock as the watch list to handle deletion or opt-out
/// between the version scan and this read. A rollback is its own new version.
pub fn decisions_for_versions(rt: &Runtime, versions: &[Revision]) -> Result<Vec<DecisionLog>> {
    let memory = &rt.project_memory;
    if versions.is_empty() || !memory.home().join(FILE).try_exists()? {
        return Ok(Vec::new());
    }
    let mut stamps = HashMap::new();
    for row in versions.iter().filter(|r| r.action != "deleted") {
        ensure!(
            stamps
                .insert((row.entry.id.as_str(), row.version), row.entry.updated_at)
                .is_none(),
            INVALID
        );
    }
    let mut logs = {
        let _lock = memory.lock_notes()?;
        let state = State::read(memory)?;
        let heads = memory.sync_notes_locked()?;
        let live = heads
            .iter()
            .filter(|n| stamps.get(&(n.id.as_str(), n.version)) == Some(&n.updated_at))
            .map(|n| n.id.as_str())
            .collect::<HashSet<_>>();
        state
            .watched
            .into_iter()
            .filter(|(id, _)| live.contains(id.as_str()))
            .flat_map(|(_, w)| w.decisions)
            .collect::<Vec<_>>()
    };
    logs.retain(|log| stamps.get(&(log.id.as_str(), log.version)) == Some(&log.updated_at));
    logs.sort_by_key(|log| std::cmp::Reverse(log.events.last().map(|e| e.at)));
    Ok(logs)
}
