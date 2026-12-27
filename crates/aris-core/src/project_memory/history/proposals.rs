//! Parallel, user-reviewed alternatives for a single project note.
//! The note and proposal heads move in one atomic catalog publication.
//! A draft edit never updates the live revision, reviewer or recall index.
use super::{current, next_time, validate, Actor, Catalog, Entry, ProjectMemory, Revision};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

mod merge;
mod storage;
#[cfg(test)]
mod tests;

#[derive(Serialize, Deserialize)]
pub(super) struct DraftHead {
    name: String,
    base_version: u64,
    version: u64,
    bytes: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalInput {
    pub id: String,
    pub updated_at: String,
    pub name: String,
    pub title: String,
    pub content: String,
    pub proposal_id: Option<String>,
    pub version: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeInput {
    pub id: String,
    pub updated_at: String,
    pub proposal_id: String,
    pub version: u64,
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProposalVersion {
    pub version: u64,
    pub title: String,
    pub content: String,
    pub actor: Actor,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProposalOrigin {
    pub id: String,
    pub name: String,
    pub base_version: u64,
    pub version: u64,
    pub creator: Actor,
    pub author: Actor,
    pub adjusted: bool,
    pub versions: Vec<ProposalVersion>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProposalText {
    pub title: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProposalPreview {
    pub title: String,
    pub content: String,
    pub conflicts: Vec<String>,
}

impl ProposalPreview {
    fn compare(base: &ProposalText, current: &Entry, draft: &ProposalVersion) -> Self {
        let mut conflicts = vec![];
        let title = if draft.title == base.title || current.title == draft.title {
            current.title.clone()
        } else if current.title == base.title {
            draft.title.clone()
        } else {
            conflicts.push("title".into());
            current.title.clone()
        };
        let content = merge::combine(&base.content, &current.content, &draft.content)
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| {
                conflicts.push("content".into());
                current.content.clone()
            });
        Self {
            title,
            content,
            conflicts,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Proposal {
    pub id: String,
    pub name: String,
    pub base_version: u64,
    pub base: ProposalText,
    /// Newest submission first, including the author of every edit.
    pub versions: Vec<ProposalVersion>,
    pub preview: ProposalPreview,
}

#[derive(Debug, Serialize)]
pub struct ProposalView {
    pub current: Entry,
    pub current_version: u64,
    pub proposals: Vec<Proposal>,
}

fn same_author(left: &Actor, right: &Actor) -> bool {
    left.kind == right.kind
        && (left.kind == "user"
            || (left.session_id.is_some()
                && left.session_id == right.session_id
                && left.agent_id == right.agent_id
                && left.team_id == right.team_id))
}

impl ProjectMemory {
    /// Return counts without opening or replaying draft bodies.
    pub fn proposal_counts(&self) -> Result<BTreeMap<String, usize>> {
        let state = self.catalog()?;
        Ok(state
            .entries
            .iter()
            .filter_map(|e| state.drafts.get(&e.id).map(|map| (e.id.clone(), map.len())))
            .collect())
    }

    pub fn proposals(&self, id: &str) -> Result<ProposalView> {
        let (_lock, state) = self.locked_catalog()?;
        self.proposal_view(&state, id)
    }

    /// Open exactly one inbox item. Resolve both IDs again under the same
    /// lock, without cleaning up files or opening any neighbouring draft.
    /// The full view stays strict so a caller listing every proposal still
    /// learns about any damaged records.
    pub fn proposal_by_id(&self, id: &str, proposal_id: &str) -> Result<ProposalView> {
        let _lock = self.lock_notes()?;
        let state = self
            .catalog()
            .map_err(|_| anyhow::anyhow!("项目记忆索引暂时无法读取，请检查记忆文件"))?;
        let current = state
            .entries
            .iter()
            .find(|entry| entry.id == id)
            .context("当前项目未找到有效记忆，请刷新")?;
        let draft = state
            .drafts
            .get(id)
            .and_then(|rows| rows.get(proposal_id))
            .context("此方案已关闭或不存在，请刷新待审列表")?;
        let head = state.heads.get(id);
        let current_version = head.map_or(1, |h| h.version);
        let history = self
            .preview_history(&state, current, current_version, std::iter::once(draft))
            .map_err(|_| anyhow::anyhow!("正式记忆的版本记录无法读取，请检查本地记录"))?;
        let proposal = self
            .read_proposal(current, current_version, &history, proposal_id, draft)
            .map_err(|_| anyhow::anyhow!("此方案或其起草版本无法读取，请检查本地记录"))?;
        Ok(ProposalView {
            current: current.clone(),
            current_version,
            proposals: vec![proposal],
        })
    }

    // Both the inbox and the single-item view can use the official catalog
    // value directly for current bases. Mutations still verify the full log.
    pub(super) fn preview_history<'a>(
        &self,
        state: &Catalog,
        current: &Entry,
        version: u64,
        drafts: impl Iterator<Item = &'a DraftHead>,
    ) -> Result<Vec<Revision>> {
        let bases: HashSet<_> = drafts
            .map(|h| h.base_version)
            .filter(|&base| base != version)
            .collect();
        if bases.is_empty() {
            return Ok(Vec::new());
        }
        self.selected_revisions(
            &current.id,
            state.heads.get(&current.id),
            Some(current),
            |row| bases.contains(&row.version),
        )
    }

    fn proposal_view(&self, state: &Catalog, id: &str) -> Result<ProposalView> {
        let current = state
            .entries
            .iter()
            .find(|x| x.id == id)
            .context("当前项目未找到有效记忆，请刷新")?
            .clone();
        let current_version = state.heads.get(id).map_or(1, |head| head.version);
        let mut proposals = vec![];
        if let Some(heads) = state.drafts.get(id) {
            let history = self.revisions(id, state)?;
            for (key, head) in heads {
                proposals.push(self.read_proposal(
                    &current,
                    current_version,
                    &history,
                    key,
                    head,
                )?);
            }
            proposals.sort_by_key(|p| std::cmp::Reverse(p.versions[0].updated_at));
        }
        Ok(ProposalView {
            current,
            current_version,
            proposals,
        })
    }

    pub(super) fn read_proposal(
        &self,
        current: &Entry,
        current_version: u64,
        history: &[Revision],
        key: &str,
        head: &DraftHead,
    ) -> Result<Proposal> {
        let original = if head.base_version == current_version {
            current
        } else {
            &history
                .iter()
                .find(|r| r.version == head.base_version && r.action != "deleted")
                .context("起草时的记忆版本不存在")?
                .entry
        };
        let base = ProposalText {
            title: original.title.clone(),
            content: original.content.clone(),
        };
        let versions = self.read_draft(&current.id, key, head)?;
        let preview = ProposalPreview::compare(&base, current, &versions[0]);
        Ok(Proposal {
            id: key.into(),
            name: head.name.clone(),
            base_version: head.base_version,
            base,
            versions,
            preview,
        })
    }

    pub fn propose(&self, input: ProposalInput, actor: Actor) -> Result<ProposalView> {
        let ProposalInput {
            id,
            updated_at,
            name,
            title,
            content,
            proposal_id,
            version,
        } = input;
        let user = actor.kind == "user";
        ensure!(
            user || (actor.kind == "agent"
                && actor
                    .session_id
                    .as_ref()
                    .is_some_and(|s| !s.trim().is_empty())),
            "起草需要有效的会话身份"
        );
        let name = name.trim();
        let title = title.trim();
        validate(name, &content)?;
        validate(title, &content)?;
        let (_lock, mut state) = self.locked_catalog()?;
        let note = &state.entries[current(&state.entries, &id, &updated_at)?];
        ensure!(
            note.title != title || note.content != content,
            "方案与正式记忆相同，无需提交"
        );
        let heads = state.drafts.get(&id);
        let (key, base_version, offset, number, last) = match (proposal_id, version) {
            (Some(key), Some(expected)) => {
                let head = heads
                    .and_then(|rows| rows.get(&key))
                    .context("此方案已关闭或不存在，请刷新")?;
                ensure!(
                    head.version == expected,
                    "其他会话已修改这个方案，请刷新后再提交"
                );
                ensure!(head.name == name, "方案名称与原记录不符，请刷新");
                let previous = self.read_draft(&id, &key, head)?;
                let latest = &previous[0];
                ensure!(
                    user || previous.iter().all(|v| same_author(&v.actor, &actor)),
                    "只能续写自己的方案，其他方案请另起草案"
                );
                if latest.title == title
                    && latest.content == content
                    && same_author(&latest.actor, &actor)
                {
                    return self.proposal_view(&state, &id);
                }
                (
                    key,
                    head.base_version,
                    head.bytes,
                    expected.checked_add(1).context("方案版本号超出范围")?,
                    latest.updated_at,
                )
            }
            (None, None) => {
                let base = state.heads.get(&id).map_or(1, |h| h.version);
                if let Some((key, head)) = heads.and_then(|m| {
                    m.iter()
                        .find(|(_, h)| h.name.to_lowercase() == name.to_lowercase())
                }) {
                    let versions = self.read_draft(&id, key, head)?;
                    let first = &versions[0];
                    ensure!(
                        base == head.base_version
                            && head.version == 1
                            && same_author(&actor, &first.actor)
                            && first.title == title
                            && first.content == content,
                        "当前记忆已有同名方案，请修改原方案或换一个名称"
                    );
                    return self.proposal_view(&state, &id);
                }
                (
                    uuid::Uuid::new_v4().to_string(),
                    base,
                    0,
                    1,
                    note.updated_at,
                )
            }
            _ => anyhow::bail!("修改备选方案需要同时提供方案 ID 和当前方案版本"),
        };
        let edit = ProposalVersion {
            version: number,
            title: title.into(),
            content,
            actor,
            updated_at: next_time(Some(last))?,
        };
        self.append_draft(
            &mut state,
            &id,
            &key,
            DraftHead {
                name: name.into(),
                base_version,
                version: number,
                bytes: offset,
            },
            edit,
        )
    }

    pub fn discard_proposal(
        &self,
        id: &str,
        proposal_id: &str,
        version: u64,
        actor: Actor,
    ) -> Result<ProposalView> {
        ensure!(actor.kind == "user", "只有用户可以放弃方案");
        let (_lock, mut state) = self.locked_catalog()?;
        retire(&mut state, id, proposal_id, version)?;
        let view = self.proposal_view(&state, id)?;
        self.publish(&state)?;
        self.cleanup_after_commit(&mut state);
        Ok(view)
    }

    pub fn merge_proposal(&self, request: MergeInput, actor: Actor) -> Result<Entry> {
        ensure!(actor.kind == "user", "只有用户可以合并方案");
        let MergeInput {
            id,
            updated_at,
            proposal_id,
            version,
            title,
            content,
        } = request;
        let title = title.trim();
        validate(title, &content)?;
        let (_lock, mut state) = self.locked_catalog()?;
        let mut note = state.entries[current(&state.entries, &id, &updated_at)?].clone();
        ensure!(
            note.title != title || note.content != content,
            "合并结果与当前正式记忆相同，可选择放弃方案"
        );
        ensure!(
            state
                .entries
                .iter()
                .all(|e| e.id == id || e.title.to_lowercase() != title.to_lowercase()),
            "已有同名记忆，请更改标题"
        );
        let head = retire(&mut state, &id, &proposal_id, version)?;
        // Check the whole committed prefix before changing it. File length
        // alone cannot detect corruption, and sibling drafts are irrelevant.
        let history = self
            .selected_revisions(&id, state.heads.get(&id), Some(&note), |row| {
                row.version == head.base_version
            })
            .map_err(|_| anyhow::anyhow!("正式记忆的版本记录无法读取，已停止合并"))?;
        ensure!(
            history
                .iter()
                .any(|r| r.version == head.base_version && r.action != "deleted"),
            "起草时的记忆版本不存在，已停止合并"
        );
        let versions = self.read_draft(&id, &proposal_id, &head)?;
        let latest = &versions[0];
        let origin = ProposalOrigin {
            id: proposal_id,
            name: head.name,
            base_version: head.base_version,
            version,
            creator: versions.last().unwrap().actor.clone(),
            author: latest.actor.clone(),
            adjusted: latest.title != title || latest.content != content,
            versions,
        };
        note.title = title.into();
        note.content = content;
        note.source = "user".into();
        // Removing the draft and publishing the new official revision share
        // the same rename. Crash recovery can only see one of the two states.
        let result = self.commit_revision(&mut state, note, actor, "edited", None, Some(origin))?;
        self.cleanup_after_commit(&mut state);
        Ok(result)
    }
}

fn retire(state: &mut Catalog, id: &str, key: &str, version: u64) -> Result<DraftHead> {
    let rows = state
        .drafts
        .get_mut(id)
        .context("当前记忆没有待处理的方案")?;
    let head = rows.remove(key).context("此方案已关闭或不存在，请刷新")?;
    ensure!(head.version == version, "方案已更新，请刷新后重新核对");
    if rows.is_empty() {
        state.drafts.remove(id);
    }
    state.retired_drafts.push(key.into());
    Ok(head)
}
