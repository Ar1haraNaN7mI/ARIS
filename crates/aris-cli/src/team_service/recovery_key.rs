//! A separate, reusable KEI profile for a user-requested key change.
//! Creating it neither binds a team nor starts a run.
use super::{check_revision, config_snapshot, lock_kei_write, new_credential_name};
use anyhow::{anyhow, ensure, Result};
use aris_core::{
    credentials::save_named_api_key, load_kei_config, save_kei_config,
    synthesis::impact::estimate::official, Runtime,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{fs, io::ErrorKind, path::Path, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    workspace: &'a str,
    revision: &'a str,
    profile_id: &'a str,
    api_key: &'a str,
}

// Only clean up a fresh reference. Never remove a file we failed to create
// because it was already present, including a conflicting symlink.
fn with_credential(
    home: &Path,
    name: &str,
    key: &str,
    commit: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let path = home.join("credentials.d").join(name);
    ensure!(
        matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == ErrorKind::NotFound),
        "独立 Key 保存位置不可用，请重试"
    );
    if let Err(err) = save_named_api_key(home, name, key) {
        if err
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() != ErrorKind::AlreadyExists)
        {
            let _ = fs::remove_file(&path);
        }
        return Err(anyhow!("无法保存独立 Key，请检查本机存储权限"));
    }
    if let Err(err) = commit() {
        fs::remove_file(&path).map_err(|_| anyhow!("档案保存失败，未能清理本机独立 Key"))?;
        return Err(err);
    }
    Ok(())
}

pub(super) fn create(rt: &Arc<Runtime>, params: &Value) -> Result<Value> {
    // Never echo JSON parse errors, which may contain user-entered credentials.
    let req = Request::deserialize(params)
        .map_err(|_| anyhow!("请提供项目路径、配置版本、原档案和独立 Key"))?;
    ensure!(
        req.workspace == rt.workspace_root.to_string_lossy().as_ref(),
        "当前项目已切换，请重新打开恢复面板"
    );
    let key = req.api_key.trim();
    ensure!(
        !key.is_empty()
            && !req.api_key.chars().any(char::is_control)
            && key.bytes().all(|b| b.is_ascii_graphic()),
        "请填写有效的 KEI API Key"
    );
    let _guard = lock_kei_write(rt).map_err(|_| anyhow!("无法锁定 KEI 配置，请重试"))?;
    let home = &rt.outer_home;
    let mut config =
        load_kei_config(home, &rt.config.kei).map_err(|_| anyhow!("无法读取 KEI 模型配置"))?;
    check_revision(home, &config, req.revision)
        .map_err(|_| anyhow!("KEI 配置已变更，请刷新后重试"))?;
    ensure!(
        config.profiles.len() < 128,
        "模型档案已满，请先整理 KEI 模型档案"
    );
    let mut copy = config
        .profile(req.profile_id)
        .map_err(|_| anyhow!("原模型档案不存在，请刷新后重试"))?;
    let base = config.resolved_base_url();
    ensure!(
        official(copy.base_url.as_deref().unwrap_or(&base).trim()),
        "仅支持为 kei-code.com 官方模型创建独立 Key 档案"
    );
    let defaults = rt.llm.config();
    if let Ok(route) = copy.resolve(&config, &defaults, home) {
        ensure!(
            route.api_key != key,
            "与原档案使用的 Key 相同，请换一把 Key"
        );
    }
    // Resolve the model without requiring the old Key to be available.
    if copy.model.trim().is_empty() {
        copy.model = std::env::var(format!(
            "KEI_MODEL_{}",
            copy.family.id().to_ascii_uppercase()
        ))
        .unwrap_or_default();
    }
    copy.model = copy.model.trim().to_owned();
    ensure!(!copy.model.is_empty(), "原档案缺少模型 ID，请先配置模型");
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let id = format!("recovery-{tag}");
    let reference = new_credential_name();
    copy.id = id.clone();
    let label = if copy.name.trim().is_empty() {
        &copy.model
    } else {
        &copy.name
    };
    copy.name = format!("{label} · 独立 Key {}", &tag[..6]);
    copy.api_key_env = Some(reference.clone());
    // Freeze the destination so a later change to the shared gateway cannot
    // reroute this credential. Keep the original's private settings and order.
    copy.base_url = Some("https://kei-code.com/v1".into());
    config.profiles.push(copy);
    config
        .validate()
        .map_err(|_| anyhow!("独立档案与现有配置不兼容，请检查备用模型和网关"))?;
    with_credential(home, &reference, key, || {
        let route = config
            .profile(&id)
            .and_then(|p| p.resolve(&config, &defaults, home))
            .map_err(|_| anyhow!("无法解析独立档案，请检查本机 KEI 配置"))?;
        ensure!(
            official(&route.base_url) && route.api_key == key,
            "无法确认独立档案的 KEI 绑定"
        );
        save_kei_config(home, &config).map_err(|_| anyhow!("无法保存 KEI 模型档案"))
    })?;
    // Do not run the shared-gateway refresh hook here: a chat whose original
    // key is missing must not be rebound as a side effect of profile creation.
    let snapshot =
        config_snapshot(rt, &config).map_err(|_| anyhow!("已保存独立档案，请刷新 KEI 模型列表"))?;
    Ok(json!({"workspace":req.workspace,"profile_id":id,"config":snapshot}))
}

#[cfg(test)]
mod tests;
