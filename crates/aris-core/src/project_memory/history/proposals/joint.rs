//! Review several independent proposals without promoting intermediate heads.
//! Only a user action may retire the selected drafts, all in one publication.
use super::{
    current, merge, retire, validate, Actor, Catalog, Entry, ProjectMemory, Proposal,
    ProposalOrigin, ProposalView,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalPick {
    pub proposal_id: String,
    pub version: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JointSelection {
    pub id: String,
    pub updated_at: String,
    pub picks: Vec<ProposalPick>,
}

#[derive(Debug, Serialize)]
pub struct JointPreview {
    pub current: Entry,
    pub current_version: u64,
    pub proposals: Vec<Proposal>,
    pub title: Vec<MergePart>,
    pub content: Vec<MergePart>,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MergeChoice {
    pub text: String,
    pub proposal_ids: Vec<String>,
}

/// Interleaved literal text and conflicts. A conflict always offers the
/// official fragment (text) plus at least one distinct submitted option.
/// Empty strings are meaningful insertions/deletions, not missing data.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MergePart {
    pub text: String,
    pub choices: Vec<MergeChoice>,
}

impl MergePart {
    pub(super) fn resolve(
        current: String,
        options: BTreeMap<String, Vec<String>>,
        conflict: bool,
    ) -> Self {
        let mut choices = options
            .into_iter()
            .filter(|(text, _)| *text != current)
            .map(|(text, mut proposal_ids)| {
                proposal_ids.sort();
                MergeChoice { text, proposal_ids }
            })
            .collect::<Vec<_>>();
        if !conflict && choices.len() == 1 {
            return Self {
                text: choices.pop().unwrap().text,
                choices,
            };
        }
        Self {
            text: current,
            choices,
        }
    }
}

fn fields(view: &ProposalView) -> (Vec<MergePart>, Vec<MergePart>) {
    let mut titles = BTreeMap::<String, Vec<String>>::new();
    let mut disputed = false;
    for draft in &view.proposals {
        let latest = &draft.versions[0];
        if latest.title != draft.base.title {
            titles
                .entry(latest.title.clone())
                .or_default()
                .push(draft.id.clone());
            disputed |= draft.preview.conflicts.iter().any(|s| s == "title");
        }
    }
    let title = MergePart::resolve(view.current.title.clone(), titles, disputed);
    let current = view.current.content.as_str();
    let first = &view.proposals[0];
    let common = view
        .proposals
        .iter()
        .all(|p| p.base_version == first.base_version);
    // For drafts from different revisions, project each change onto the live
    // text first. Never guess a mapping across ambiguous revisions.
    let inputs: Vec<_> = view
        .proposals
        .iter()
        .map(|p| {
            let conflicted = p.preview.conflicts.iter().any(|s| s == "content");
            let body = if common || conflicted {
                &p.versions[0].content
            } else {
                &p.preview.content
            };
            (p.id.as_str(), body.as_str(), conflicted)
        })
        .collect();
    let body = if common || inputs.iter().all(|(_, _, conflicts)| !conflicts) {
        let base = if common {
            first.base.content.as_str()
        } else {
            current
        };
        merge::joint::compose(
            base,
            current,
            inputs.iter().map(|&(id, text, _)| (id, text)),
        )
    } else {
        None
    };
    let content = body.unwrap_or_else(|| {
        // An uncertain line alignment needs a full-field decision. Keep any
        // independent official changes already carried by a clean projection.
        let mut options = BTreeMap::<String, Vec<String>>::new();
        for p in &view.proposals {
            let content = if p.preview.conflicts.iter().any(|s| s == "content") {
                &p.versions[0].content
            } else {
                &p.preview.content
            };
            options
                .entry(content.clone())
                .or_default()
                .push(p.id.clone());
        }
        vec![MergePart::resolve(current.to_owned(), options, true)]
    });
    (vec![title], content)
}

impl JointPreview {
    pub(super) fn from_view(view: ProposalView) -> Self {
        let (title, content) = fields(&view);
        Self {
            current: view.current,
            current_version: view.current_version,
            proposals: view.proposals,
            title,
            content,
        }
    }
}

impl ProjectMemory {
    pub(super) fn selected_proposals(
        &self,
        state: &Catalog,
        selection: &JointSelection,
    ) -> Result<ProposalView> {
        let JointSelection {
            id,
            updated_at,
            picks,
        } = selection;
        let live = &state.entries[current(&state.entries, id, updated_at)?];
        let heads = state.drafts.get(id).context("当前记忆没有待处理的方案")?;
        let mut ids = HashSet::new();
        let mut bases = HashSet::new();
        for pick in picks {
            ensure!(ids.insert(&pick.proposal_id), "同一方案只能选择一次");
            let head = heads
                .get(&pick.proposal_id)
                .context("所选方案已关闭或不存在，请刷新")?;
            ensure!(
                pick.version > 0 && head.version == pick.version,
                "方案已更新，请刷新后重新核对"
            );
            bases.insert(head.base_version);
        }
        // Validate the committed prefix once, without opening unrelated drafts.
        let head = state.heads.get(id);
        let current_version = head.map_or(1, |h| h.version);
        let history = self
            .selected_revisions(id, head, Some(live), |row| bases.contains(&row.version))
            .context("正式记忆的版本记录无法读取，已停止合并")?;
        let proposals = picks
            .iter()
            .map(|pick| {
                self.read_proposal(
                    live,
                    current_version,
                    &history,
                    &pick.proposal_id,
                    &heads[&pick.proposal_id],
                )
            })
            .collect::<Result<_>>()?;
        Ok(ProposalView {
            current: live.clone(),
            current_version,
            proposals,
        })
    }

    pub fn preview_proposals(&self, selection: &JointSelection) -> Result<JointPreview> {
        ensure!(selection.picks.len() >= 2, "请至少选择两个方案");
        let view = {
            let _lock = self.lock_notes()?;
            self.selected_proposals(&self.catalog()?, selection)?
        };
        Ok(JointPreview::from_view(view))
    }

    pub fn merge_proposals(
        &self,
        selection: JointSelection,
        title: String,
        content: String,
        actor: Actor,
    ) -> Result<Entry> {
        ensure!(selection.picks.len() >= 2, "请至少选择两个方案");
        self.publish_proposals(selection, title, content, actor)
    }

    pub(super) fn publish_proposals(
        &self,
        selection: JointSelection,
        title: String,
        content: String,
        actor: Actor,
    ) -> Result<Entry> {
        ensure!(actor.kind == "user", "只有用户可以合并方案");
        let title = title.trim();
        validate(title, &content)?;
        let (_lock, mut state) = self.locked_catalog()?;
        let view = self.selected_proposals(&state, &selection)?;
        let mut note = view.current;
        ensure!(
            note.title != title || note.content != content,
            "合并结果与当前正式记忆相同，可选择放弃方案"
        );
        ensure!(
            state
                .entries
                .iter()
                .all(|e| e.id == note.id || e.title.to_lowercase() != title.to_lowercase()),
            "已有同名记忆，请更改标题"
        );
        note.title = title.into();
        note.content = content;
        note.source = "user".into();
        let origins = close_proposals(&mut state, &note, view.proposals, None)?;
        let entry = self.commit_revision(&mut state, note, actor, "edited", None, origins)?;
        self.cleanup_after_commit(&mut state);
        Ok(entry)
    }
}

pub(super) fn close_proposals(
    state: &mut Catalog,
    note: &Entry,
    proposals: Vec<Proposal>,
    branch_batch: Option<&str>,
) -> Result<Vec<ProposalOrigin>> {
    let mut origins = Vec::with_capacity(proposals.len());
    for draft in proposals {
        let versions = draft.versions;
        let latest = &versions[0];
        retire(state, &note.id, &draft.id, latest.version)?;
        origins.push(ProposalOrigin {
            id: draft.id,
            name: draft.name,
            branch: draft.branch,
            branch_batch: branch_batch.map(str::to_owned),
            base_version: draft.base_version,
            version: latest.version,
            creator: versions.last().unwrap().actor.clone(),
            author: latest.actor.clone(),
            adjusted: latest.title != note.title || latest.content != note.content,
            versions,
        });
    }
    Ok(origins)
}
