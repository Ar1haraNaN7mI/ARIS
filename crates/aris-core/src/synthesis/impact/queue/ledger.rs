//! One project-wide owner lease, plus short transactions shared with readers
//! and the stop command. Disk state is only a progress view and a stop flag.
//! Never reconstruct a dispatch request from a file in a project directory.
use super::{Queue, Runtime};
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub(super) struct Ledger {
    root: PathBuf,
    workspace: String,
}

pub(super) struct Transaction<'a> {
    ledger: &'a Ledger,
    _guard: File,
}

fn plain(path: &Path, directory: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
        Ok(meta) => {
            ensure!(
                if directory {
                    meta.is_dir()
                } else {
                    meta.is_file()
                },
                "更新队列存储路径不可用"
            );
            Ok(true)
        }
    }
}

impl Ledger {
    pub fn new(rt: &Runtime) -> Self {
        Self {
            root: rt.workspace_outer.join("refresh-queue"),
            workspace: rt.workspace_root.to_string_lossy().into_owned(),
        }
    }

    fn file(&self, name: &str) -> Result<File> {
        let path = self.root.join(name);
        plain(&path, false)?;
        Ok(OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?)
    }

    pub fn transaction(&self) -> Result<Transaction<'_>> {
        if !plain(&self.root, true)? {
            fs::create_dir_all(&self.root)?;
            ensure!(plain(&self.root, true)?, "更新队列目录不可用");
        }
        let file = self.file("state.lock")?;
        file.lock_exclusive()?;
        Ok(Transaction {
            ledger: self,
            _guard: file,
        })
    }

    // Claim the project before checking public prices, without holding the
    // progress lock during HTTP. A previous process may have died mid-queue.
    pub fn acquire(&self) -> Result<File> {
        let tx = self.transaction()?;
        let owner = tx
            .try_owner()?
            .context("本项目已有更新队列在运行，请等待它收尾")?;
        if let Some(mut old) = tx.read()? {
            if old.live() {
                old.interrupt();
                tx.write(&mut old)?;
            }
        }
        Ok(owner)
    }

    pub fn query(&self, stop: Option<&str>) -> Result<Option<Queue>> {
        if !plain(&self.root, true)? {
            return Ok(None);
        }
        let tx = self.transaction()?;
        let Some(mut queue) = tx.read()? else {
            return Ok(None);
        };
        if let Some(id) = stop {
            ensure!(id == queue.id, "队列已变化，请重新打开当前更新队列");
        }
        if queue.live() {
            if let Some(_owner) = tx.try_owner()? {
                queue.interrupt();
                tx.write(&mut queue)?;
            } else if stop.is_some() && queue.status == "running" {
                queue.stop_pending();
                tx.write(&mut queue)?;
            }
        }
        Ok(Some(queue))
    }
}

impl Transaction<'_> {
    fn try_owner(&self) -> Result<Option<File>> {
        let file = self.ledger.file("owner.lock")?;
        match file.try_lock_exclusive() {
            Ok(()) => Ok(Some(file)),
            Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn read(&self) -> Result<Option<Queue>> {
        let path = self.ledger.root.join("current.json");
        if !plain(&path, false)? {
            return Ok(None);
        }
        let queue: Queue =
            serde_json::from_slice(&fs::read(path)?).context("无法读取本项目的更新队列")?;
        // Copying a project folder must not expose the old project's queue.
        Ok((queue.workspace == self.ledger.workspace).then_some(queue))
    }

    pub fn write(&self, queue: &mut Queue) -> Result<()> {
        let path = self.ledger.root.join("current.json");
        plain(&path, false)?;
        queue.updated_at = super::now();
        crate::settings::atomic_write(&path, &serde_json::to_vec(queue)?)
    }
}
