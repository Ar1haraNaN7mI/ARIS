//! Read and edit project recall preferences without starting the harness.
//! Always submit both the policy revision and the selected note's timestamp.
use anyhow::{Context, Result};
use aris_core::project_memory::{
    Entry, ProjectMemory, RecallChange, RecallMode, RecallPolicy, RecallState,
};
use chrono::{DateTime, Utc};
use clap::{ArgGroup, Args, ValueEnum};
use serde::Serialize;
use std::{collections::HashMap, io::Write};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Mode {
    /// 按当前任务和会话背景自动选择
    Auto,
    /// 常驻当前版本。修改正文后需重新设置
    Pinned,
    /// 保留主动检索和指定复核，更新正文后仍然生效
    #[value(alias = "search_only")]
    SearchOnly,
}

#[derive(Debug, Clone, Args)]
#[command(
    group = ArgGroup::new("edit").args(["mode", "fade_days"]),
    after_help = "查看全部设置  aris memory policy --json
常驻当前版本  aris memory policy <ID> --mode pinned
改为仅检索    aris memory policy <ID> --mode search-only
恢复自动选择  aris memory policy <ID> --mode auto
永不淡出      aris memory policy --fade-days 0

过期、冲突或已合并的记忆无法常驻。淡出只影响自动带入的智能体记忆，当前消息直接命中时仍可使用。
脚本可从 JSON 读取 revision 和条目的 updated_at，修改时分别传入 --revision 和 --updated-at。"
)]
pub struct Options {
    /// 完整记忆 ID。使用 aris memory policy 查看
    #[arg(requires = "mode")]
    id: Option<String>,
    /// 设置该条记忆的使用方式
    #[arg(long, value_enum, requires = "id")]
    mode: Option<Mode>,
    /// 项目中智能体记忆的淡出天数，默认 90，0 表示永不淡出
    #[arg(long, value_name = "DAYS")]
    fade_days: Option<u32>,
    /// 只在策略版本仍与上次查看时一致的情况下修改
    #[arg(long, requires = "edit", value_name = "REV")]
    revision: Option<String>,
    /// 只修改这个保存时间对应的记忆版本
    #[arg(long, requires = "mode", value_name = "RFC3339")]
    updated_at: Option<DateTime<Utc>>,
    /// 输出策略、标题、来源和使用状态的 JSON，省略记忆正文
    #[arg(long)]
    json: bool,
}

impl Options {
    fn change(&self, policy: &RecallPolicy) -> Result<Option<RecallChange>> {
        if let Some(fade_days) = self.fade_days {
            return Ok(Some(RecallChange::Fade { fade_days }));
        }
        let Some(mode) = self.mode else {
            return Ok(None);
        };
        let id = self.id.as_deref().context("请指定完整记忆 ID")?;
        let row = policy
            .items
            .iter()
            .find(|row| row.id == id)
            .context("当前项目中找不到这条记忆，请用 aris memory policy 查看完整 ID")?;
        Ok(Some(RecallChange::Mode {
            id: row.id.clone(),
            updated_at: self.updated_at.unwrap_or(row.updated_at),
            mode: match mode {
                Mode::Auto => RecallMode::Auto,
                Mode::Pinned => RecallMode::Pinned,
                Mode::SearchOnly => RecallMode::SearchOnly,
            },
        }))
    }

    pub(crate) fn run(self, store: &ProjectMemory, out: impl Write) -> Result<()> {
        let (entries, _, policy) = store.policy_snapshot()?;
        let Some(change) = self.change(&policy)? else {
            return render(out, &entries, &policy, self.json);
        };
        let expected = self.revision.as_deref().unwrap_or(&policy.revision);
        store.set_recall_policy(expected, change)?;
        // An output or snapshot error must not encourage repeating the write.
        store
            .policy_snapshot()
            .and_then(|(entries, _, policy)| render(out, &entries, &policy, self.json))
            .context("设置已保存，读取最新状态失败。请用 aris memory policy 重新查看")
    }
}

#[derive(Serialize)]
struct Row<'a> {
    title: &'a str,
    source: &'a str,
    #[serde(flatten)]
    state: &'a RecallState,
}

#[derive(Serialize)]
struct Listing<'a> {
    revision: &'a str,
    fade_days: u32,
    items: Vec<Row<'a>>,
}

fn render(mut out: impl Write, entries: &[Entry], policy: &RecallPolicy, json: bool) -> Result<()> {
    let notes: HashMap<_, _> = entries
        .iter()
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    let items = policy
        .items
        .iter()
        .map(|state| {
            let entry = notes
                .get(state.id.as_str())
                .filter(|entry| entry.updated_at == state.updated_at)
                .context("记忆与使用设置的版本不一致，请重新查看")?;
            Ok(Row {
                title: &entry.title,
                source: &entry.source,
                state,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    if json {
        serde_json::to_writer_pretty(
            &mut out,
            &Listing {
                revision: &policy.revision,
                fade_days: policy.fade_days,
                items,
            },
        )?;
        writeln!(out)?;
        return Ok(());
    }

    if policy.fade_days == 0 {
        writeln!(out, "智能体记忆永不淡出")?;
    } else {
        writeln!(out, "智能体记忆在 {} 天未使用后淡出", policy.fade_days)?;
    }
    writeln!(
        out,
        "策略版本  {}  ·  共 {} 条记忆",
        policy.revision,
        items.len()
    )?;
    for Row {
        title,
        source,
        state,
    } in items
    {
        let mode = match state.mode {
            RecallMode::Auto => "自动",
            RecallMode::Pinned if state.blocked => "常驻已暂停",
            RecallMode::Pinned => "当前版本常驻",
            RecallMode::SearchOnly => "仅检索",
        };
        let author = if source == "user" {
            "用户"
        } else {
            "智能体"
        };
        let faded = if state.faded { " · 已淡出" } else { "" };
        let blocked = if state.blocked {
            " · 请核对整理提醒"
        } else {
            ""
        };
        let last = state
            .last_used_at
            .as_ref()
            .map(DateTime::to_rfc3339)
            .unwrap_or_else(|| "暂无记录".into());
        writeln!(out, "\n{title} · {author} · {mode}{faded}{blocked}")?;
        writeln!(out, "  ID  {}", state.id)?;
        writeln!(
            out,
            "  保存  {}  ·  最近使用  {last}",
            state.updated_at.to_rfc3339()
        )?;
    }
    Ok(())
}
