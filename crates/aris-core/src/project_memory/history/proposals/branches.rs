//! A branch is the set of pending drafts carrying an explicit, exact name.
//! Draft heads and live heads already share one catalog, so joining, moving,
//! deleting and publishing never require a second index or copying note bodies.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[cfg(test)]
mod tests;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct MemoryBranch {
    pub name: String,
    pub count: usize,
    pub proposals: usize,
    pub deleted: usize,
}

#[derive(Debug, Serialize)]
pub struct BranchPreview {
    pub name: String,
    pub guard: String,
    pub items: Vec<JointPreview>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BranchResolution {
    pub id: String,
    pub title: String,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct BranchCommit {
    pub name: String,
    pub batch: String,
    pub entries: Vec<Entry>,
}

pub(in crate::project_memory) fn checked_name(value: &str) -> Result<&str> {
    let name = value.trim();
    ensure!(
        !name.is_empty()
            && !name
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            && !crate::project_memory::sensitive(name),
        "请填写单行分支名，并移除密钥或密码"
    );
    Ok(name)
}

const STALE: &str = "分支成员、投稿或正式记忆已变化，请重新预览后再合并";

impl ProjectMemory {
    /// The navigation list reads only catalog metadata. Each note counts
    /// once, even when several collaborators proposed competing changes.
    pub fn branches(&self) -> Result<Vec<MemoryBranch>> {
        let state = self.catalog()?;
        let mut index = BTreeMap::new();
        for (id, drafts) in &state.drafts {
            let deleted = state.heads.get(id).is_some_and(|h| h.deleted);
            let mut seen = HashSet::new();
            for name in drafts.values().filter_map(|d| d.branch.as_deref()) {
                ensure!(checked_name(name)? == name, "分支名异常，请检查备选方案");
                let row = index.entry(name).or_insert_with(|| MemoryBranch {
                    name: name.into(),
                    count: 0,
                    proposals: 0,
                    deleted: 0,
                });
                row.proposals += 1;
                if seen.insert(name) {
                    row.count += 1;
                    row.deleted += usize::from(deleted);
                }
            }
        }
        Ok(index.into_values().collect())
    }

    /// Agent discovery exposes only exact version pointers for the writer's
    /// session/team. A separate, full read produces the peer review proof.
    pub(in crate::project_memory) fn branch_receipts(
        &self,
        actor: &Actor,
        branch: &str,
    ) -> Result<serde_json::Value> {
        let branch = checked_name(branch)?;
        let _lock = self.lock_notes()?;
        let state = self.catalog()?;
        let active: HashSet<_> = state.entries.iter().map(|e| &e.id).collect();
        let mut drafts = vec![];
        for (id, members) in &state.drafts {
            if !active.contains(id) {
                continue;
            }
            for (key, head) in members {
                if head.branch.as_deref() != Some(branch) {
                    continue;
                }
                let Ok(versions) = self.read_draft(id, key, head) else {
                    continue;
                };
                if !visible_to(actor, &versions) {
                    continue;
                }
                drafts.push(serde_json::json!({
                    "id": id, "proposal_id": key, "version": head.version, "name": head.name,
                    "base_version": head.base_version
                }));
            }
        }
        Ok(serde_json::json!({
            "status": "pending_user_review", "branch": branch, "drafts": drafts,
            "scope": "your_session_or_team"
        }))
    }

    pub fn preview_branch(&self, name: &str) -> Result<BranchPreview> {
        let _lock = self.lock_notes()?;
        self.preview_branch_locked(&self.catalog()?, name)
    }

    fn preview_branch_locked(&self, state: &Catalog, name: &str) -> Result<BranchPreview> {
        let name = checked_name(name)?;
        let live: HashMap<_, _> = state.entries.iter().map(|e| (&e.id, e)).collect();
        let mut items = vec![];
        // Both maps are BTreeMaps. The preview and digest have a stable
        // order across independent processes, regardless of submission time.
        for (id, members) in &state.drafts {
            let picks: Vec<_> = members
                .iter()
                .filter(|(_, d)| d.branch.as_deref() == Some(name))
                .map(|(key, d)| ProposalPick {
                    proposal_id: key.clone(),
                    version: d.version,
                })
                .collect();
            if picks.is_empty() {
                continue;
            }
            let entry = live
                .get(id)
                .context("分支包含已删除的记忆，请先从时间线恢复")?;
            let selection = JointSelection {
                id: id.clone(),
                updated_at: entry.updated_at.to_rfc3339(),
                picks,
            };
            let view = self.selected_proposals(state, &selection)?;
            items.push(JointPreview::from_view(view));
        }
        ensure!(
            !items.is_empty(),
            "当前项目找不到此分支，可能已合并或移出全部方案"
        );
        let mut hash = Sha256::new();
        let project = Sha256::digest(self.workspace.as_os_str().as_encoded_bytes());
        serde_json::to_writer(
            &mut hash,
            &("aris-project-memory-branch-v1", &project[..], name, &items),
        )?;
        Ok(BranchPreview {
            name: name.into(),
            guard: format!("{:x}", hash.finalize()),
            items,
        })
    }

    pub fn merge_branch(
        &self,
        name: &str,
        guard: &str,
        entries: Vec<BranchResolution>,
        actor: Actor,
    ) -> Result<BranchCommit> {
        ensure!(actor.kind == "user", "只有用户可以合并记忆分支");
        let (_lock, mut state) = self.locked_catalog()?;
        let preview = self.preview_branch_locked(&state, name)?;
        ensure!(guard == preview.guard, STALE);
        let commit = self.stage_branch(&mut state, preview, entries, actor)?;
        // Only this publication makes the formal versions and the retirement
        // of *all* selected drafts visible. Uncommitted tails stay invisible.
        self.publish(&state)?;
        self.cleanup_after_commit(&mut state);
        Ok(commit)
    }

    fn stage_branch(
        &self,
        state: &mut Catalog,
        preview: BranchPreview,
        entries: Vec<BranchResolution>,
        actor: Actor,
    ) -> Result<BranchCommit> {
        ensure!(
            preview.items.len() == entries.len(),
            "请核对并提交分支内每条记忆的合并结果"
        );
        let mut choices = HashMap::new();
        for entry in entries {
            ensure!(
                choices.insert(entry.id.clone(), entry).is_none(),
                "同一条记忆只能提交一次"
            );
        }
        // Check final titles as a set so two notes may swap names safely.
        let mut titles: HashSet<_> = state
            .entries
            .iter()
            .filter(|e| !choices.contains_key(&e.id))
            .map(|e| e.title.to_lowercase())
            .collect();
        let mut resolved = Vec::new();
        for item in preview.items {
            let mut note = item.current;
            let entry = choices
                .remove(&note.id)
                .context("所选记忆与分支预览不匹配")?;
            let title = entry.title.trim();
            validate(title, &entry.content)?;
            ensure!(
                note.title != title || note.content != entry.content,
                "合并结果与正式记忆相同，请编辑内容或将对应方案移出分支"
            );
            ensure!(
                titles.insert(title.to_lowercase()),
                "合并后存在同名记忆，请修改标题"
            );
            note.title = title.into();
            note.content = entry.content;
            note.source = "user".into();
            resolved.push((note, item.proposals));
        }
        let batch = uuid::Uuid::new_v4().to_string();
        let mut committed = Vec::with_capacity(resolved.len());
        for (note, drafts) in resolved {
            let origins = joint::close_proposals(state, &note, drafts, Some(&batch))?;
            let (entry, _, _) =
                self.stage_revision(state, note, actor.clone(), "edited", None, origins, None)?;
            committed.push(entry);
        }
        Ok(BranchCommit {
            name: preview.name,
            batch,
            entries: committed,
        })
    }
}
