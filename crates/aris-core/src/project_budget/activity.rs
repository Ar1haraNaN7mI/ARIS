//! Best-effort project-local pressure at HTTP attempt granularity. A marker
//! contains two project-scoped digests and is live only while its OS lease
//! is held. Never use this snapshot to admit or reject a request.
use crate::Runtime;
use aris_llm::{LlmConfig, RouteIdentity};
use fs2::FileExt;
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[cfg(test)]
mod tests;

/// Group indices only have meaning within the returned snapshot. Neither
/// these indices nor route digests belong in a plan, a prompt or a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteLoad {
    pub key_group: usize,
    pub active_key: usize,
    pub active_model: usize,
}

pub(super) fn directory(rt: &Runtime) -> PathBuf {
    rt.project_memory.home().join("route-load")
}

// ProjectMemory names its project directory after the canonical workspace
// digest. The parent of that directory may have different Windows prefixes
// in a CLI and a desktop process, even when both open the same file.
fn project_scope(dir: &Path) -> &[u8] {
    dir.parent()
        .and_then(Path::file_name)
        .unwrap_or_else(|| dir.as_os_str())
        .as_encoded_bytes()
}

pub(super) struct Request {
    path: PathBuf,
    file: Option<File>,
}

impl Request {
    pub(super) fn start(dir: &Path, route: &RouteIdentity) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}.tmp", Uuid::new_v4().simple()));
        let mut file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)?;
        let (key, model) = route.scoped(project_scope(dir));
        // Windows prohibits writing even through one's own shared lock.
        // Publish the complete marker while holding its read lease.
        let published = file
            .write_all(&key)
            .and_then(|()| file.write_all(&model))
            .and_then(|()| FileExt::try_lock_shared(&file));
        let mut request = Self {
            path,
            file: Some(file),
        };
        published?;
        let live = request.path.with_extension("live");
        fs::rename(&request.path, &live)?;
        request.path = live;
        Ok(request)
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.path);
    }
}

type Bucket = [u8; 32];

fn read_live(entry: fs::DirEntry) -> Option<(Bucket, Bucket)> {
    if !entry.file_type().ok()?.is_file() {
        return None;
    }
    let path = entry.path();
    let stem = path.file_name()?.to_str()?.strip_suffix(".live")?;
    if stem.len() != 32 || Uuid::parse_str(stem).is_err() {
        return None;
    }
    let mut file = OpenOptions::new().read(true).write(true).open(&path).ok()?;
    if file.metadata().ok()?.len() != 64 {
        return None;
    }
    match FileExt::try_lock_exclusive(&file) {
        Ok(()) => {
            // The owning process exited. A new request never reuses a name.
            drop(file);
            let _ = fs::remove_file(path);
            return None;
        }
        Err(e) if e.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {}
        Err(_) => return None,
    }
    // A competing cleanup probe uses an exclusive lock. Never count it.
    FileExt::try_lock_shared(&file).ok()?;
    let (mut key, mut model) = ([0; 32], [0; 32]);
    file.read_exact(&mut key).ok()?;
    file.read_exact(&mut model).ok()?;
    Some((key, model))
}

impl Runtime {
    /// One local pass over this project's live requests. A failed read gives
    /// no pressure signal; grouping aliases remains independent of the scan.
    pub fn route_load(&self, configs: &[&LlmConfig]) -> Vec<RouteLoad> {
        if configs.is_empty() {
            return vec![];
        }
        let dir = directory(self);
        let mut keys = HashMap::<Bucket, usize>::new();
        let mut models = HashMap::<Bucket, usize>::new();
        if let Ok(entries) = fs::read_dir(&dir) {
            for (key, model) in entries.flatten().filter_map(read_live) {
                *keys.entry(key).or_default() += 1;
                *models.entry(model).or_default() += 1;
            }
        }
        let mut groups = HashMap::new();
        configs
            .iter()
            .enumerate()
            .map(|(index, config)| {
                let Some(route) = RouteIdentity::for_config(config) else {
                    return RouteLoad {
                        key_group: index,
                        active_key: 0,
                        active_model: 0,
                    };
                };
                let (key, model) = route.scoped(project_scope(&dir));
                RouteLoad {
                    key_group: *groups.entry(key).or_insert(index),
                    active_key: keys.get(&key).copied().unwrap_or_default(),
                    active_model: models.get(&model).copied().unwrap_or_default(),
                }
            })
            .collect()
    }
}
