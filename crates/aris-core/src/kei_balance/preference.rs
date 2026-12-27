use crate::{settings::atomic_write, Runtime};
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::ErrorKind,
    path::PathBuf,
};
use uuid::Uuid;

#[derive(PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Preference {
    pub enabled: bool,
    revision: Option<Uuid>,
}

impl Preference {
    fn directory(rt: &Runtime) -> PathBuf {
        rt.project_memory.home().join("budget")
    }

    pub fn revision(&self) -> Option<String> {
        self.revision.map(|id| id.to_string())
    }

    pub fn read(rt: &Runtime) -> Result<Self> {
        let bytes = match fs::read(Self::directory(rt).join("kei-preflight.json")) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let pref: Self = serde_json::from_slice(&bytes).context("无法读取项目 KEI 派工设置")?;
        ensure!(pref.revision.is_some(), "缺少项目 KEI 派工设置版本");
        Ok(pref)
    }

    pub fn save(rt: &Runtime, expected: Option<&str>, enabled: bool) -> Result<Self> {
        let dir = Self::directory(rt);
        fs::create_dir_all(&dir)?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("kei-preflight.lock"))?;
        lock.lock_exclusive()?;
        ensure!(
            Self::read(rt)?.revision().as_deref() == expected,
            "其他窗口已修改派工检查，请刷新后重试"
        );
        let next = Self {
            enabled,
            revision: Some(Uuid::new_v4()),
        };
        atomic_write(&dir.join("kei-preflight.json"), &serde_json::to_vec(&next)?)?;
        Ok(next)
    }
}
