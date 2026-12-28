use super::{Catalog, DraftHead, ProjectMemory, ProposalVersion, ProposalView};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::PathBuf,
};

#[derive(Serialize, Deserialize)]
struct Record {
    id: String,
    proposal_id: String,
    base_version: u64,
    edit: ProposalVersion,
}

impl ProjectMemory {
    pub(super) fn draft_path(&self, key: &str) -> PathBuf {
        let digest = Sha256::digest(key.as_bytes());
        self.home
            .join("proposals")
            .join(format!("{digest:x}.jsonl"))
    }

    pub(super) fn read_draft(
        &self,
        id: &str,
        key: &str,
        head: &DraftHead,
    ) -> Result<Vec<ProposalVersion>> {
        let path = self.draft_path(key);
        ensure!(fs::symlink_metadata(&path)?.is_file(), "方案文件异常");
        let file = File::open(&path).context("无法打开备选方案文件")?;
        ensure!(file.metadata()?.len() >= head.bytes, "备选方案记录不完整");
        let mut versions = Vec::new();
        for row in BufReader::new(file.take(head.bytes)).lines() {
            let record: Record = serde_json::from_str(&row?).context("备选方案格式异常")?;
            ensure!(
                record.id == id
                    && record.proposal_id == key
                    && record.base_version == head.base_version
                    && record.edit.version == versions.len() as u64 + 1,
                "方案版本与当前记忆不符"
            );
            versions.push(record.edit);
        }
        ensure!(
            !versions.is_empty()
                && head.version == versions.len() as u64
                && versions.last().is_some_and(|v| v.branch == head.branch),
            "方案版本与索引不符"
        );
        versions.reverse();
        Ok(versions)
    }

    pub(super) fn append_draft(
        &self,
        state: &mut Catalog,
        id: &str,
        key: &str,
        mut head: DraftHead,
        edit: ProposalVersion,
    ) -> Result<ProposalView> {
        let path = self.draft_path(key);
        let offset = head.bytes;
        let mut bytes = serde_json::to_vec(&Record {
            id: id.into(),
            proposal_id: key.into(),
            base_version: head.base_version,
            edit,
        })?;
        bytes.push(b'\n');
        fs::create_dir_all(self.home.join("proposals"))?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(offset == 0)
            .open(&path)?;
        ensure!(
            file.metadata()?.len() >= offset,
            "备选方案记录不完整，已停止写入"
        );
        let result = (|| {
            file.seek(SeekFrom::Start(offset))?;
            file.write_all(&bytes)?;
            head.bytes = file.stream_position()?;
            file.set_len(head.bytes)?;
            file.sync_all()?;
            state
                .drafts
                .entry(id.into())
                .or_default()
                .insert(key.into(), head);
            // Validate the entire response before publication so a read error
            // cannot report a failed edit which has already become visible.
            let view = self.proposal_view(state, id)?;
            self.publish(state)?;
            Ok(view)
        })();
        if result.is_err() {
            let _ = file.set_len(offset);
            drop(file);
            if offset == 0 {
                let _ = fs::remove_file(path);
            }
        }
        result
    }

    pub(in crate::project_memory::history) fn cleanup_drafts(
        &self,
        state: &mut Catalog,
    ) -> Result<()> {
        if state.retired_drafts.is_empty() {
            return Ok(());
        }
        for key in &state.retired_drafts {
            ensure!(
                !state.drafts.values().any(|rows| rows.contains_key(key)),
                "仍在使用的方案无法清除"
            );
            match fs::remove_file(self.draft_path(key)) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error).context("已关闭方案清理失败，请刷新重试"),
            }
        }
        state.retired_drafts.clear();
        self.publish(state)
    }

    pub(super) fn cleanup_after_commit(&self, state: &mut Catalog) {
        // The close has already committed; retry the persisted retirement
        // markers under the next note lock instead of asking for a second merge.
        if let Err(error) = self.cleanup_drafts(state) {
            tracing::warn!(%error,"Deferred project proposal cleanup");
        }
    }
}
