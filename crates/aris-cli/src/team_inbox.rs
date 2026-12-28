//! Changes to a reminder are scoped to one immutable incoming message.
//! Use inspection mode so even writes cannot resume a team or contact KEI.
use crate::team_service;
use anyhow::{ensure, Context, Result};
use aris_core::Runtime;
use chrono::{DateTime, Duration, Local, Utc};
use serde_json::{json, Value};
use std::{path::Path, sync::Arc};

#[derive(clap::Args, Debug, Clone)]
pub(crate) struct List {
    /// 只看轮到指定团队处理的协商
    #[arg(long, value_name = "TEAM_ID")]
    team: Option<String>,
    /// 仅看当前要处理的待办，包含已到期的提醒
    #[arg(long, conflicts_with = "later")]
    active: bool,
    /// 仅看还没到提醒时间的待办，按提醒时间排序
    #[arg(long)]
    later: bool,
    /// 同一优先级中等待最久的排在前面
    #[arg(long)]
    oldest: bool,
    /// 输出角色、稿次、末条消息和提醒的定位信息
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(clap::Args, Debug, Clone)]
#[command(group(clap::ArgGroup::new("operation").required(true)
    .args(["prioritize", "unprioritize", "snooze", "resume"])))]
pub(crate) struct Change {
    /// 收件箱中的通道 ID
    tunnel_id: String,
    /// 收件箱中的末条消息 ID
    message_id: String,
    /// 标为优先，保留既有提醒时间
    #[arg(long)]
    prioritize: bool,
    /// 取消优先，保留既有提醒时间
    #[arg(long)]
    unprioritize: bool,
    /// 稍后提醒。支持 15m、1h、tomorrow（本地明早九点）或带时区的 RFC3339 时间
    #[arg(long, value_name = "WHEN")]
    snooze: Option<String>,
    /// 提前恢复或清除已到期的提醒
    #[arg(long)]
    resume: bool,
    /// 已整理过的消息需传入收件箱中的 reminder_revision
    #[arg(long)]
    revision: Option<String>,
    /// 输出新提醒状态及修订号
    #[arg(long)]
    json: bool,
}

fn deadline(value: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    let at = match value {
        "15m" => now + Duration::minutes(15),
        "1h" => now + Duration::hours(1),
        "tomorrow" => now
            .with_timezone(&Local)
            .date_naive()
            .succ_opt()
            .and_then(|day| day.and_hms_opt(9, 0, 0))
            .and_then(|dt| dt.and_local_timezone(Local).single())
            .context("本地时间无法确定，请用带时区的日期和时间")?
            .to_utc(),
        other => DateTime::parse_from_rfc3339(other)
            .context("请填写 15m、1h、tomorrow 或带时区的 RFC3339 时间")?
            .to_utc(),
    };
    ensure!(at > now, "请选择未来的提醒时间");
    Ok(at)
}

impl Change {
    fn params(&self, workspace: &Path, now: DateTime<Utc>) -> Result<Value> {
        let action = if self.prioritize {
            "prioritize"
        } else if self.unprioritize {
            "unprioritize"
        } else if self.resume {
            "resume"
        } else {
            "snooze"
        };
        let mut value = json!({"workspace": workspace,"tunnel_id": self.tunnel_id,
            "message_id": self.message_id, "expected_revision": self.revision.as_deref().unwrap_or(""),
            "action":action});
        if let Some(when) = &self.snooze {
            value["remind_at"] = json!(deadline(when, now)?);
        }
        Ok(value)
    }
}

fn instant(row: &Value, key: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(row.get(key)?.as_str()?)
        .ok()
        .map(|at| at.to_utc())
}
pub(crate) fn later(row: &Value, now: DateTime<Utc>) -> bool {
    instant(row, "remind_at").is_some_and(|at| at > now)
}
fn group(row: &Value, now: DateTime<Utc>) -> u8 {
    if later(row, now) {
        3
    } else if row["priority"] == true {
        0
    } else if instant(row, "remind_at").is_some() {
        1
    } else {
        2
    }
}
fn filter(report: &mut Value, options: &List, now: DateTime<Utc>) -> Result<()> {
    let rows = report["items"]
        .as_array_mut()
        .context("缺少协商收件箱记录")?;
    rows.retain(|row| {
        let owner = if row["kind"] == "reply" {
            "reader"
        } else {
            "publisher"
        };
        options
            .team
            .as_ref()
            .is_none_or(|id| row[owner]["team_id"].as_str() == Some(id))
            && (!options.active || !later(row, now))
            && (!options.later || later(row, now))
    });
    if options.oldest {
        rows.sort_by_cached_key(|row| {
            let g = group(row, now);
            (g, instant(row, if g == 3 { "remind_at" } else { "at" }))
        });
    }
    Ok(())
}
pub(crate) fn labels(row: &Value, now: DateTime<Utc>) -> String {
    let mut out = String::new();
    if row["priority"] == true {
        out.push_str(" · 优先");
    }
    if let Some(at) = instant(row, "remind_at") {
        out.push_str(if at > now {
            " · 稍后 "
        } else {
            " · 提醒已到 "
        });
        out.push_str(
            &at.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M:%S %:z")
                .to_string(),
        );
    }
    out
}
pub(crate) fn suggestion(row: &Value) -> Option<String> {
    fn safe(id: &str) -> Option<&str> {
        (!id.is_empty()
            && !id.starts_with('-')
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c)))
        .then_some(id)
    }
    let thread = safe(row["tunnel_id"].as_str()?)?;
    let message = safe(row["message_id"].as_str()?)?;
    let rev = match row.get("reminder_revision") {
        None => String::new(),
        Some(v) => format!(" --revision {}", safe(v.as_str()?)?),
    };
    let action = if !row["remind_at"].is_null() {
        "--resume"
    } else if row["priority"] == true {
        "--unprioritize"
    } else {
        "--prioritize"
    };
    Some(format!(
        "aris team result-reminder {thread} {message}{rev} {action}"
    ))
}

pub(crate) async fn list(rt: Arc<Runtime>, args: List) -> Result<()> {
    let params = json!({"workspace":rt.workspace_root});
    let mut report = team_service::dispatch(rt, "teams/resultInbox", &params)
        .await
        .unwrap()?;
    filter(&mut report, &args, Utc::now())?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", crate::team_result_diff::render_inbox(&report)?);
    }
    Ok(())
}

pub(crate) async fn change(rt: Arc<Runtime>, args: Change) -> Result<()> {
    let params = args.params(&rt.workspace_root, Utc::now())?;
    let result = team_service::dispatch(rt, "teams/organizeInbox", &params)
        .await
        .unwrap()?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        let status = labels(&result, Utc::now());
        println!(
            "已更新待办{}\n修订号 {}",
            if status.is_empty() {
                " · 正常显示"
            } else {
                &status
            },
            result["reminder_revision"]
                .as_str()
                .context("缺少提醒修订号")?
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cli, Commands, TeamCmd};
    use clap::Parser;

    fn parse(parts: &[&str]) -> Option<TeamCmd> {
        let Commands::Team { action } =
            Cli::try_parse_from(["aris", "team"].into_iter().chain(parts.iter().copied()))
                .ok()?
                .command?
        else {
            return None;
        };
        assert!(action.inspection_only());
        Some(action)
    }

    #[test]
    fn reminder_requires_one_action_and_passes_the_exact_head_and_revision() {
        let now: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
        let cmd = |more: &[&str]| parse(&[&["result-reminder", "t", "msg"][..], more].concat());
        assert!(cmd(&[]).is_none());
        assert!(cmd(&["--snooze", "1h", "--resume"]).is_none());
        assert!(cmd(&["--prioritize", "--unprioritize"]).is_none());
        let Some(TeamCmd::ResultReminder(first)) = cmd(&["--prioritize"]) else {
            panic!()
        };
        assert_eq!(
            first.params(Path::new("project"), now).unwrap(),
            json!({
                "workspace":"project", "tunnel_id":"t", "message_id":"msg", "expected_revision":"", "action":"prioritize"
            })
        );
        let Some(TeamCmd::ResultReminder(edit)) =
            cmd(&["--revision", "rev", "--snooze", "15m", "--json"])
        else {
            panic!()
        };
        assert_eq!(
            edit.params(Path::new("project"), now).unwrap(),
            json!({
                "workspace":"project", "tunnel_id":"t", "message_id":"msg", "expected_revision":"rev",
                "action":"snooze", "remind_at":"2026-01-01T00:15:00Z"
            })
        );
        let in_hour = now + Duration::hours(1);
        assert_eq!(deadline("1h", now).unwrap(), in_hour);
        assert_eq!(deadline("2026-01-01T09:00:00+08:00", now).unwrap(), in_hour);
        assert_eq!(
            deadline("tomorrow", now)
                .unwrap()
                .with_timezone(&Local)
                .format("%H:%M")
                .to_string(),
            "09:00"
        );
        for bad in [
            "",
            "yesterday",
            "0m",
            "2026-01-01T00:00:00Z",
            "2026-01-02T09:00:00",
        ] {
            assert!(deadline(bad, now).is_err());
        }
    }

    #[test]
    fn views_filter_the_current_recipient_and_distinguish_due_and_deferred() {
        assert!(parse(&["result-inbox", "--active", "--later"]).is_none());
        let now: DateTime<Utc> = "2026-01-01T00:00:00Z".parse().unwrap();
        let item = |id: &str, kind: &str, at: i64, priority: bool, due: Option<i64>| {
            json!({
                "tunnel_id":"thread","message_id":id,"kind":kind,"at":now+Duration::seconds(at),
                "publisher":{"team_id":"author"},"reader":{"team_id":"reader"},"priority":priority,
                "remind_at":due.map(|secs| now+Duration::seconds(secs)), "reminder_revision":"rev"
            })
        };
        let report = json!({"items":[item("later","reply",-1,true,Some(300)),
            item("ready","reply",-10,false,None),item("old","reply",-20,false,None),
            item("answer","followup",-30,false,None),item("due","question",-2,false,Some(0)),
            item("first","question",-3,true,None),item("soon","question",-60,false,Some(60))]});
        let ids = |options: &[&str]| {
            let Some(TeamCmd::ResultInbox(list)) =
                parse(&[&["result-inbox", "--oldest"][..], options].concat())
            else {
                panic!()
            };
            let mut view = report.clone();
            filter(&mut view, &list, now).unwrap();
            view["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["message_id"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(&["--active"]),
            ["first", "due", "answer", "old", "ready"]
        );
        assert_eq!(
            ids(&["--active", "--team", "author"]),
            ["first", "due", "answer"]
        );
        assert_eq!(ids(&["--team", "reader"]), ["old", "ready", "later"]);
        assert_eq!(ids(&["--later"]), ["soon", "later"]);
        assert!(labels(&report["items"][4], now).contains("提醒已到"));
        assert_eq!(
            suggestion(&report["items"][0]).unwrap(),
            "aris team result-reminder thread later --revision rev --resume"
        );
        assert!(suggestion(
            &json!({"message_id":"test","tunnel_id":"thread","reminder_revision":"rev;$PSHOME"})
        )
        .is_none());
    }
}
