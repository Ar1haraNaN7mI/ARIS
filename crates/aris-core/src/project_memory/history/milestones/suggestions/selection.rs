//! Read only logs named by verified receipts. No "latest revision" fallback.
use super::*;
use crate::project_memory::Revision;
use std::collections::BTreeMap;

pub(super) fn relevant(turn: &MilestoneEvidence) -> bool {
    !turn.session_id.is_empty()
        && !turn.turn_id.is_empty()
        && (!turn.writes.is_empty()
            || turn
                .references
                .iter()
                .any(|r| !r.needs_confirmation && (r.cited || (turn.delivery && r.searched))))
}

#[derive(Default)]
struct Group {
    pins: Vec<Pin>,
    titles: HashSet<String>,
}

impl Group {
    fn add(&mut self, row: &Revision) -> Result<()> {
        validate(&row.entry.title, &row.entry.content)?;
        self.titles.insert(row.entry.title.to_lowercase());
        self.pins.push(Pin {
            key: key(&row.entry.id),
            version: row.version,
            digest: digest(&row.entry)?,
        });
        Ok(())
    }

    fn candidate(self, kind: Reason, threshold: usize) -> Option<(Reason, Vec<Pin>)> {
        (self.pins.len() >= threshold && self.titles.len() == self.pins.len())
            .then_some((kind, self.pins))
    }
}

fn written_here(row: &Revision, turns: &[&MilestoneEvidence]) -> bool {
    row.actor.kind == "agent"
        && row.entry.source == "agent"
        && matches!(row.action.as_str(), "created" | "edited")
        && turns.iter().any(|turn| {
            row.actor.session_id.as_ref() == Some(&turn.session_id)
                && row.actor.turn_id.as_ref() == Some(&turn.turn_id)
                && turn
                    .writes
                    .iter()
                    .any(|k| k.id == row.entry.id && k.updated_at == row.entry.updated_at)
        })
}

fn referenced(
    store: &ProjectMemory,
    state: &Catalog,
    rows: &[&MemoryReference],
    kind: Reason,
    minimum: usize,
) -> Result<Option<(Reason, Vec<Pin>)>> {
    if rows.len() < minimum {
        return Ok(None);
    }
    let mut dates = BTreeMap::new();
    for row in rows {
        if dates
            .insert(row.id.as_str(), row.updated_at)
            .is_some_and(|at| at != row.updated_at)
        {
            // Two versions of one note cannot both be part of one snapshot.
            return Ok(None);
        }
    }
    if dates.len() < minimum {
        return Ok(None);
    }
    let mut group = Group::default();
    for (id, at) in dates {
        let live = state.entries.iter().find(|e| e.id == id);
        if live.is_none() && !state.heads.contains_key(id) {
            return Ok(None);
        }
        let log = store
            .selected_revisions(id, state.heads.get(id), live, |r| r.entry.updated_at == at)?;
        let mut hits = log.iter().filter(|r| r.entry.updated_at == at);
        let Some(row) = hits.next() else {
            return Ok(None);
        };
        if row.action == "deleted" || hits.next().is_some() {
            return Ok(None);
        }
        group.add(row)?;
    }
    Ok(group.candidate(kind, minimum))
}

pub(super) fn select(
    store: &ProjectMemory,
    state: &Catalog,
    turns: &[MilestoneEvidence],
) -> Result<Option<(Reason, Vec<Pin>)>> {
    let mut writes: BTreeMap<&str, Vec<&MilestoneEvidence>> = BTreeMap::new();
    let (mut published, mut searched, mut cited) = (vec![], vec![], vec![]);
    for turn in turns.iter().filter(|t| relevant(t)) {
        for receipt in &turn.writes {
            writes.entry(&receipt.id).or_default().push(turn);
        }
        for r in turn.references.iter().filter(|r| !r.needs_confirmation) {
            match (turn.delivery, r.cited, r.searched) {
                (true, true, _) => published.push(r),
                (true, false, true) => searched.push(r),
                (false, true, _) => cited.push(r),
                _ => {}
            }
        }
    }
    let mut before = Group::default();
    let mut decisions = Group::default();
    let mut after = Group::default();
    let mut complete = true;
    for (id, sources) in writes {
        if !state.heads.contains_key(id) {
            complete = false;
            continue;
        }
        let log = store.revisions(id, state)?;
        // A successful idempotent save can return someone else's version.
        // Match the actual author and turn before crediting a write.
        let mut matching = log
            .iter()
            .enumerate()
            .filter(|(_, r)| written_here(r, &sources));
        let Some((first, start)) = matching.next() else {
            continue;
        };
        if let Some(prev) = first.checked_sub(1).map(|n| &log[n]) {
            if prev.action != "deleted" {
                before.add(prev)?;
            }
        }
        let end = matching.last().map(|(_, r)| r).unwrap_or(start);
        after.add(end)?;
        if end
            .actor
            .evidence
            .as_ref()
            .is_some_and(|e| matches!(e.kind.as_str(), "decision" | "cowork_result"))
        {
            decisions.add(end)?;
        }
    }
    // Offer one useful group per review. Explicit delivery citations take
    // precedence over search results, which do not prove use in the answer.
    if complete {
        if let Some(group) = before
            .candidate(Reason::BeforeBatch, 2)
            .or_else(|| decisions.candidate(Reason::Decision, 1))
        {
            return Ok(Some(group));
        }
    }
    if !published.is_empty() {
        return referenced(store, state, &published, Reason::Delivery, 1);
    }
    if complete {
        if let Some(group) = after.candidate(Reason::Batch, 2) {
            return Ok(Some(group));
        }
    }
    if !searched.is_empty() {
        return referenced(store, state, &searched, Reason::Search, 1);
    }
    referenced(store, state, &cited, Reason::Citation, 2)
}
