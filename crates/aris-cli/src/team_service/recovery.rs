//! The desktop and CLI both use a local preview and one guarded submission.
//! Keys are provisioned separately. Only opaque profile ids enter the team.
use super::{check_revision, load_kei_config, local_snapshot, lock_kei_write};
use anyhow::{ensure, Context, Result};
use aris_core::{
    harness::recovery::{Change, Preview},
    Runtime,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, sync::Arc};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    workspace: String,
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    workspace: String,
    id: String,
    revision: String,
    config_revision: String,
    changes: Vec<Change>,
}

fn workspace(rt: &Runtime, value: &str) -> Result<()> {
    ensure!(
        rt.workspace_root.to_string_lossy() == value,
        "当前项目已切换，请重新打开恢复面板"
    );
    Ok(())
}

pub(super) fn preview(rt: &Runtime, params: &Value) -> Result<Value> {
    let target =
        Target::deserialize(params).map_err(|_| anyhow::anyhow!("请指定恢复的项目和会话"))?;
    workspace(rt, &target.workspace)?;
    Ok(serde_json::to_value(
        rt.teams.recovery_preview(rt, &target.id)?,
    )?)
}

pub(super) async fn resume(rt: Arc<Runtime>, params: &Value) -> Result<Value> {
    let req = Submission::deserialize(params)
        .map_err(|_| anyhow::anyhow!("请重新确认本轮恢复范围和模型档案"))?;
    workspace(&rt, &req.workspace)?;
    let plan = rt.teams.recovery_preview(&rt, &req.id)?;
    ensure!(
        req.revision == plan.revision,
        "分工或执行记录已改变，请重新查看恢复范围"
    );
    if let Some(reason) = plan.blocked {
        anyhow::bail!("{reason}")
    }
    let mut ids = HashSet::new();
    for edit in &req.changes {
        ensure!(
            !edit.profile_id.trim().is_empty()
                && ids.insert(&edit.agent_id)
                && plan.lanes.iter().any(|a| a.agent_id == edit.agent_id),
            "只能为本轮未完成的角色各指定一次模型"
        );
    }
    // Reject a stale request before any optional KEI lookup. Never hold
    // the filesystem lock while waiting on the network.
    let home = &rt.outer_home;
    let config = load_kei_config(home, &rt.config.kei)?;
    check_revision(home, &config, &req.config_revision)?;
    let checks = rt.kei_preflight().await;
    let _guard = lock_kei_write(&rt)?;
    let config = load_kei_config(home, &rt.config.kei)?;
    check_revision(home, &config, &req.config_revision)?;
    if !checks.is_empty() {
        let defaults = rt.llm.config();
        for lane in &plan.lanes {
            let profile = req
                .changes
                .iter()
                .find(|c| c.agent_id == lane.agent_id)
                .map_or(lane.profile_id.as_str(), |c| c.profile_id.as_str());
            let route = config.profile(profile)?.resolve(&config, &defaults, home)?;
            if let Some(reason) = checks.blocked(&route) {
                anyhow::bail!(
                    "{} 的档案 {} 当前不可用（{}），请更换档案或刷新 KEI 余额",
                    lane.agent_id,
                    profile,
                    reason
                );
            }
        }
    }
    let team = rt
        .teams
        .recover(rt.clone(), &req.id, &req.revision, &req.changes)?;
    Ok(json!({"accepted":true, "team":team}))
}

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "预览  aris team recover <团队ID>\n继续  aris team recover <团队ID> --apply <预览版本> --profile writer=gpt\n可重复 --profile 为多条泳道换档案，省略时沿用原绑定。"
)]
pub(crate) struct Args {
    id: String,
    /// 执行预览中的分工，传入上一次预览的确认版本
    #[arg(long, value_name = "VERSION")]
    pub apply: Option<String>,
    /// 只修改本轮未完成角色的绑定
    #[arg(long="profile",value_name="AGENT=PROFILE",requires="apply",value_parser=parse_change)]
    changes: Vec<Change>,
    #[arg(long, value_enum)]
    pub output: Option<crate::team_output::Format>,
}

fn parse_change(value: &str) -> Result<Change> {
    let (worker, profile) = value
        .split_once('=')
        .context("请按 角色ID=模型档案ID 填写")?;
    ensure!(
        !worker.trim().is_empty() && !profile.trim().is_empty() && !profile.contains('='),
        "请按 角色ID=模型档案ID 填写"
    );
    Ok(Change {
        agent_id: worker.trim().into(),
        profile_id: profile.trim().into(),
    })
}

fn version(plan: &Preview, config_revision: &str) -> String {
    hex::encode(Sha256::digest(format!(
        "{}:{}",
        plan.revision, config_revision
    )))
}

impl Args {
    pub(crate) fn prepare(self, rt: &Runtime, text: bool) -> Result<Option<Value>> {
        let plan = rt.teams.recovery_preview(rt, &self.id)?;
        let _guard = lock_kei_write(rt)?;
        let config = load_kei_config(&rt.outer_home, &rt.config.kei)?;
        let local = local_snapshot(&rt.outer_home, &config)?;
        let config_revision = local["revision"]
            .as_str()
            .context("无法读取 KEI 配置版本")?;
        let token = version(&plan, config_revision);
        if let Some(expected) = self.apply {
            ensure!(expected == token, "执行范围或 KEI 设置已改变，请重新预览");
            return Ok(Some(json!({
                "workspace":plan.workspace, "id":plan.id, "revision":plan.revision,
                "config_revision":config_revision, "changes":self.changes
            })));
        }
        if !text {
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &json!({"preview":plan,"version":token,"profiles":local["profile_status"]})
                )?
            );
            return Ok(None);
        }
        println!("任务 {} · 恢复预览", plan.id);
        if let Some(message) = &plan.blocked {
            println!("暂时无法恢复  {message}");
            return Ok(None);
        }
        if !plan.retained.is_empty() {
            println!("保留成果  {}", plan.retained.join("、"));
        }
        for lane in &plan.lanes {
            println!(
                "继续  {} → {}{}",
                lane.agent_id,
                lane.profile_id,
                if lane.requires_vision {
                    " · 需要视觉输入"
                } else {
                    ""
                }
            );
        }
        let ready = config
            .profiles
            .iter()
            .filter(|p| local["profile_status"][&p.id]["state"] == "ready")
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>();
        println!("本机已配置  {}", ready.join("、"));
        println!(
            "按原档案继续  aris team recover {} --apply {token}",
            plan.id
        );
        println!("需要替换时，追加 --profile 角色ID=档案ID。支持同时指定多个角色。");
        Ok(None)
    }
}
