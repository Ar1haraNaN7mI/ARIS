//! Dispatch the selected inbox teams as a single project queue. The caller
//! supplies team revisions only. Derive note ownership from verified turns.
use super::{estimate, memory, NoteVersion};
use crate::{
    harness::Team,
    synthesis::impact::{self, Impact},
    Runtime,
};
use anyhow::{ensure, Context, Result};
use std::collections::BTreeMap;

const CHANGED: &str = "团队交付或关联记忆已变化，请刷新待审中心后重新预估";

/// Never promote a prompt-only reference into a reason for starting work.
/// A reviewed merge redirects to its current target. Several roles can cite
/// the same note, or cite different aliases of it.
pub(in crate::synthesis::impact) fn targets(impact: &Impact) -> Vec<NoteVersion> {
    let mut notes = BTreeMap::new();
    for reason in impact
        .lanes
        .iter()
        .filter(|lane| lane.status == "affected")
        .flat_map(|lane| &lane.reasons)
    {
        if matches!(
            reason.relation.as_deref(),
            Some("cited" | "searched" | "result")
        ) {
            if let Some(target) = &reason.target {
                notes.insert(&target.id, target.clone());
            }
        }
    }
    notes.into_values().collect()
}

/// The same check is used when quoting a selection and when a queued team
/// is actually admitted. Never use role or note lists submitted by the UI.
pub(in crate::synthesis::impact) fn inspect(
    rt: &Runtime,
    team: &Team,
    revision: &str,
) -> Result<(Impact, Vec<NoteVersion>, bool)> {
    let (preview, partial) = impact::preview_for(rt, team, None)?;
    let preview = preview.context(CHANGED)?;
    ensure!(
        preview.revision == revision && preview.blocked.is_none(),
        CHANGED
    );
    let notes = targets(&preview);
    ensure!(
        !notes.is_empty() && !preview.waves.is_empty(),
        "所选团队没有需要更新的记忆依据"
    );
    Ok((preview, notes, partial))
}

/// Read all selected targets against one committed catalog. A recovery may
/// retain a successful author whose new turn no longer cites the old source,
/// so also check the pins saved with that author's initial dispatch.
pub(in crate::synthesis::impact) fn check_notes<'a>(
    rt: &Runtime,
    notes: impl IntoIterator<Item = &'a NoteVersion>,
) -> Result<()> {
    let mut versions = BTreeMap::new();
    for note in notes {
        ensure!(
            versions
                .insert(&note.id, note)
                .is_none_or(|old| old == note),
            CHANGED
        );
    }
    ensure!(!versions.is_empty() && rt.memory_access().0, CHANGED);
    let keys: Vec<_> = versions.into_values().cloned().collect();
    let states = rt.project_memory.delivery_versions(&keys)?;
    ensure!(
        keys.iter().all(|key| states
            .get(key)
            .is_some_and(|state| state.change.is_none() && state.target.as_ref() == Some(key))),
        CHANGED
    );
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    Note { id: &'a str, updated_at: &'a str },
    Inbox(&'a [NoteVersion]),
}

impl<'a> Source<'a> {
    pub(super) fn check(self, rt: &Runtime) -> Result<()> {
        match self {
            Self::Note { id, updated_at } => {
                ensure!(
                    memory::timestamp(rt.project_memory.delivery_head(id)?.1) == updated_at,
                    CHANGED
                );
                Ok(())
            }
            Self::Inbox(notes) => check_notes(rt, notes),
        }
    }
}

impl super::Queue {
    pub(super) fn ticket<'a>(&'a self, item: &'a super::Item) -> super::checkpoint::Ticket<'a> {
        super::checkpoint::Ticket {
            origin: item.origin.as_deref().unwrap_or(&item.revision),
            source: if self.inbox {
                Source::Inbox(&item.memories)
            } else {
                Source::Note {
                    id: &self.memory_id,
                    updated_at: &self.latest_updated_at,
                }
            },
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxRequest {
    pub revisions: Vec<estimate::Revision>,
    pub concurrency: usize,
    pub budget_usd: Option<f64>,
}

pub async fn start_inbox(
    rt: std::sync::Arc<Runtime>,
    request: InboxRequest,
) -> Result<super::Queue> {
    super::validate_request(&request.revisions, request.concurrency, request.budget_usd)?;
    super::start_selected(
        rt,
        estimate::Target::Inbox {
            revisions: request.revisions,
        },
        request.concurrency,
        request.budget_usd,
    )
    .await
}
