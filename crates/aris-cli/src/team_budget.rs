//! Per-team limits start at activation. Reading or editing them never runs a team.
use anyhow::{ensure, Context, Result};
use aris_core::{
    harness::{
        budget::{Limits, TeamBudget},
        TeamSpec,
    },
    Runtime,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::task::spawn_blocking;

#[cfg(test)]
mod tests;

// The budget is also editable in the browser. Keep all counts exactly representable.
const MAX_COUNT: u64 = (1 << f64::MANTISSA_DIGITS) - 1;

#[derive(clap::Args, Clone, Debug)]
#[group(id = "team_limits", multiple = true)]
pub(crate) struct LimitFlags {
    /// 团队累计模型请求次数，包含 Admin、重试和备用模型
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..=MAX_COUNT))]
    max_requests: Option<u64>,
    /// 累计输入和输出 Token 到达上限后停止新请求
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..=MAX_COUNT))]
    max_tokens: Option<u64>,
    /// 按本地 KEI 公开价上界估算，到达上限后停止新请求
    #[arg(long, value_name = "USD", value_parser = crate::team_queue::budget)]
    max_usd: Option<f64>,
}

impl LimitFlags {
    fn limits(&self) -> Result<Option<Limits>> {
        if self.max_requests.is_none() && self.max_tokens.is_none() && self.max_usd.is_none() {
            return Ok(None);
        }
        let limits = Limits {
            max_requests: self.max_requests,
            max_tokens: self.max_tokens,
            max_usd: self.max_usd,
        };
        limits.validate()?;
        Ok(Some(limits))
    }

    pub(crate) fn attach(&self, mut params: Value) -> Result<Value> {
        if let Some(limits) = self.limits()? {
            let fields = params.as_object_mut().context("团队配置应为 JSON 对象")?;
            ensure!(
                !fields.contains_key("budget"),
                "文件已有 budget，请只在文件或命令行一处设置团队上限"
            );
            fields.insert("budget".into(), serde_json::to_value(limits)?);
        }
        Ok(params)
    }
}

#[derive(clap::Args, Clone, Debug)]
#[command(
    after_help = "省略上限时仅查看。修改时请写出要保留的全部上限，未指定的上限会移除，已累计用量保留。仅可在团队空闲时调整，修改后请手动继续。"
)]
pub(crate) struct Args {
    /// 当前项目的完整团队编号
    #[arg(value_name = "TEAM_ID", value_parser = team_id)]
    id: String,
    #[command(flatten)]
    budget: LimitFlags,
    /// 关闭全部上限并结束本期累计，保留历史用量
    #[arg(long, conflicts_with = "team_limits")]
    clear: bool,
    #[arg(long)]
    json: bool,
}

fn team_id(value: &str) -> Result<String, String> {
    uuid::Uuid::parse_str(value)
        .map(|id| id.to_string())
        .map_err(|_| "请提供完整团队 ID".into())
}

impl Args {
    async fn apply(&self, runtime: Arc<Runtime>) -> Result<Option<TeamBudget>> {
        let limits = self.budget.limits()?;
        let clear = self.clear;
        let id = self.id.clone();
        spawn_blocking(move || {
            let previous = runtime.teams.budget(&id)?;
            if !clear && limits.is_none() {
                return Ok(previous);
            }
            let expected = previous.as_ref().map(|budget| budget.revision.as_str());
            Ok(runtime
                .teams
                .set_budget(&id, expected, limits)?
                .usage_budget)
        })
        .await?
    }

    pub(crate) async fn run(self, runtime: Arc<Runtime>) -> Result<()> {
        let budget = self.apply(runtime.clone()).await?;
        if self.json {
            let value =
                json!({"workspace":runtime.workspace_root, "id":self.id, "usage_budget":budget});
            println!("{}", serde_json::to_string_pretty(&value)?);
        } else {
            println!("{}", render(&self.id, budget.as_ref()));
        }
        Ok(())
    }
}

fn render(id: &str, budget: Option<&TeamBudget>) -> String {
    let Some(budget) = budget else {
        return format!("团队 {id} · 未启用预算\n查看历史用量  aris usage --team {id}");
    };
    let limit = |n: Option<u64>| n.map_or_else(|| "不限".into(), |n| n.to_string());
    let settled = budget.requests.saturating_sub(budget.in_flight);
    let measured = |value: String, missing: u64| {
        if missing > 0 && missing >= settled {
            "未知".to_owned()
        } else if budget.requests > 0 && settled == 0 {
            "待结算".to_owned()
        } else if missing > 0 || budget.in_flight > 0 {
            format!("已知 {value}")
        } else {
            value
        }
    };
    let mut lines = vec![
        format!("团队 {id} · 本期自 {} 起", budget.started_at),
        format!(
            "请求 {} / {} · 进行中 {}",
            budget.requests,
            limit(budget.limits.max_requests),
            budget.in_flight
        ),
        format!(
            "输入与输出 Token {} / {} · {} 次缺用量",
            measured(budget.tokens.to_string(), budget.unknown_tokens),
            limit(budget.limits.max_tokens),
            budget.unknown_tokens
        ),
        format!(
            "KEI 公开价上界 {} / {} · {} 次未计价",
            measured(format!("${}", budget.usd_high), budget.unpriced),
            budget
                .limits
                .max_usd
                .map_or_else(|| "不限".into(), |v| format!("${v}")),
            budget.unpriced
        ),
    ];
    if let Some(reason) = &budget.blocked {
        lines.push(format!("已暂停新请求 · {reason}"));
        lines.push("核对上限后手动继续，已发出的请求仍会计入。".into());
    }
    lines.push(format!(
        "核对实际费用  aris usage --team {id} --with-billing"
    ));
    lines.join("\n")
}

fn check_workspace(runtime: &Runtime, workspace: &Value) -> Result<()> {
    ensure!(
        workspace.as_str() == Some(runtime.workspace_root.to_string_lossy().as_ref()),
        "当前项目已切换，请回到原项目设置团队预算"
    );
    Ok(())
}

fn parse_limits(value: &Value) -> Result<Limits> {
    ensure!(value.is_object(), "团队上限应为 JSON 对象");
    let limits: Limits = serde_json::from_value(value.clone())
        .context("请检查 max_requests、max_tokens 和 max_usd 的名称与数值")?;
    limits.validate()?;
    Ok(limits)
}

pub(crate) async fn create(runtime: Arc<Runtime>, params: &Value) -> Result<Value> {
    ensure!(params.is_object(), "团队配置应为 JSON 对象");
    if let Some(workspace) = params.get("workspace") {
        check_workspace(&runtime, workspace)?;
    }
    ensure!(
        [
            "usage_budget",
            "limits",
            "max_requests",
            "max_tokens",
            "max_usd"
        ]
        .iter()
        .all(|key| params.get(*key).is_none()),
        "创建团队的上限请放在 budget 对象中"
    );
    let limits = params.get("budget").map(parse_limits).transpose()?;
    let spec: TeamSpec = serde_json::from_value(params.clone())?;
    let team =
        spawn_blocking(move || runtime.teams.create_with_budget(&runtime, spec, limits)).await??;
    Ok(json!({"team":team}))
}

pub(crate) async fn set(runtime: Arc<Runtime>, params: &Value) -> Result<Value> {
    // Missing fields must never be interpreted as explicit nulls: null limits
    // disable accounting for the current period.
    let fields = params.as_object().context("请提供团队预算设置")?;
    ensure!(
        fields.len() == 4,
        "请仅提供 workspace、id、expected_revision 和 limits"
    );
    check_workspace(&runtime, &params["workspace"])?;
    let id =
        team_id(params["id"].as_str().context("请提供团队 ID")?).map_err(anyhow::Error::msg)?;
    let expected = match fields.get("expected_revision") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        _ => anyhow::bail!("请提供当前预算版本。首次设置时传入 null"),
    };
    let limits = match fields
        .get("limits")
        .context("请提供团队上限，关闭时传入 null")?
    {
        Value::Null => None,
        value => Some(parse_limits(value)?),
    };
    let team = spawn_blocking(move || runtime.teams.set_budget(&id, expected.as_deref(), limits))
        .await??;
    Ok(json!({"team":team}))
}
