//! One project-wide owner lease, plus short transactions shared with readers
//! and the stop command. Disk state is only a progress view and a stop flag.
//! Never reconstruct a dispatch request from a file in a project directory.
use super::{Queue, Runtime};
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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

// Commit the quote and the precise turn identities atomically with progress.
// A pre-accounting queue remains readable but has no attributable spend.
#[derive(Deserialize)]
struct Saved {
    #[serde(flatten)]
    queue: Queue,
    #[serde(default)]
    accounting: BTreeMap<String, super::Scope>,
    #[serde(default)]
    reviews: Vec<super::reviews::Binding>,
}

fn decode(bytes: &[u8]) -> Result<Queue> {
    let Saved {
        mut queue,
        accounting,
        reviews,
    } = serde_json::from_slice(bytes)?;
    queue.accounting = accounting;
    queue.reviews = reviews;
    Ok(queue)
}

fn encode(queue: &Queue) -> Result<Vec<u8>> {
    #[derive(Serialize)]
    struct Record<'a> {
        #[serde(flatten)]
        queue: &'a Queue,
        accounting: &'a BTreeMap<String, super::Scope>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        reviews: &'a Vec<super::reviews::Binding>,
    }
    Ok(serde_json::to_vec(&Record {
        queue,
        accounting: &queue.accounting,
        reviews: &queue.reviews,
    })?)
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

    pub fn query(&self, id: Option<&str>, stop: bool) -> Result<Option<Queue>> {
        if !plain(&self.root, true)? {
            return Ok(None);
        }
        let tx = self.transaction()?;
        let current = tx.read()?;
        if let Some(id) = id {
            if current.as_ref().is_none_or(|q| q.id != id) {
                ensure!(!stop, "队列已变化，请重新打开当前更新队列");
                return tx.receipt(id);
            }
        }
        let Some(mut queue) = current else {
            return Ok(None);
        };
        if queue.live() {
            if let Some(_owner) = tx.try_owner()? {
                queue.interrupt();
                tx.write(&mut queue)?;
            } else if stop && queue.status == "running" {
                queue.stop_pending();
                tx.write(&mut queue)?;
            }
        }
        Ok(Some(queue))
    }

    // A history disclosure must never acquire the controller lease, recover
    // an interrupted run, create a directory or republish a queue. The owner
    // archives the old current record before replacing it. Read current first.
    pub(super) fn inspect(
        &self,
        only: Option<&str>,
        mut visit: impl FnMut(Queue) -> Result<()>,
    ) -> Result<bool> {
        if !plain(&self.root, true)? {
            return Ok(false);
        }
        let mut incomplete = false;
        let mut current = None;
        let read = |path: &Path| -> Result<Queue> {
            ensure!(plain(path, false)?, "找不到批次");
            let queue = decode(&fs::read(path)?)?;
            ensure!(queue.workspace == self.workspace, "批次属于其他项目");
            ensure!(
                uuid::Uuid::parse_str(&queue.id)?.to_string() == queue.id,
                "批次编号无效"
            );
            Ok(queue)
        };
        let file = self.root.join("current.json");
        if file.try_exists()? {
            match read(&file) {
                Ok(queue) => {
                    current = Some(queue.id.clone());
                    if only.is_none_or(|id| id == queue.id) {
                        incomplete |= visit(queue).is_err();
                        if only.is_some() {
                            return Ok(incomplete);
                        }
                    }
                }
                Err(_) => incomplete = true,
            }
        }
        for entry in fs::read_dir(&self.root)? {
            let Ok(entry) = entry else {
                incomplete = true;
                continue;
            };
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_prefix("receipt-"))
                .and_then(|s| s.strip_suffix(".json"))
            else {
                continue;
            };
            if only.is_some_and(|o| o != id) || current.as_deref() == Some(id) {
                continue;
            }
            match read(&entry.path()) {
                Ok(queue) if queue.id == id && !queue.live() => incomplete |= visit(queue).is_err(),
                _ => incomplete = true,
            }
        }
        Ok(incomplete)
    }
}

impl Transaction<'_> {
    fn receipt_path(&self, id: &str) -> Result<PathBuf> {
        let key = uuid::Uuid::parse_str(id).context("更新队列编号无效")?;
        Ok(self.ledger.root.join(format!("receipt-{key}.json")))
    }

    fn receipt(&self, id: &str) -> Result<Option<Queue>> {
        let path = self.receipt_path(id)?;
        if !plain(&path, false)? {
            return Ok(None);
        }
        let saved = decode(&fs::read(path)?).context("无法读取更新队列回执")?;
        Ok(
            (saved.id == id && saved.workspace == self.ledger.workspace && !saved.live())
                .then_some(saved),
        )
    }

    // A second window can replace current.json before the first owner
    // observes its final poll. Preserve that terminal result atomically
    // under the same project transaction, before installing the new queue.
    pub fn begin(&self, next: &mut Queue) -> Result<()> {
        if let Some(previous) = self.read()? {
            ensure!(
                !previous.live() && previous.id != next.id,
                "上一批更新尚未收尾"
            );
            let path = self.receipt_path(&previous.id)?;
            plain(&path, false)?;
            crate::settings::atomic_write(&path, &encode(&previous)?)?;
        }
        self.write(next)
    }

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
        let queue = decode(&fs::read(path)?).context("无法读取本项目的更新队列")?;
        // Copying a project folder must not expose the old project's queue.
        Ok((queue.workspace == self.ledger.workspace).then_some(queue))
    }

    pub fn write(&self, queue: &mut Queue) -> Result<()> {
        let path = self.ledger.root.join("current.json");
        plain(&path, false)?;
        queue.updated_at = super::now();
        crate::settings::atomic_write(&path, &encode(queue)?)
    }
}
