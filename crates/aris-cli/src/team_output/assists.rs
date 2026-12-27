//! Read only the team's recorded evidence. A suggestion alone never counts as a dispatch.
use super::Team;
use aris_core::{
    harness::admin_workers,
    tunnel::{AgentTunnel, TunnelMessage},
};
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

#[derive(Deserialize, Serialize)]
struct Snapshot {
    session_id: String,
    task_id: String,
    turn_id: String,
    available: Vec<String>,
    blocked: Vec<String>,
    progress: usize,
}

#[derive(Serialize)]
struct Offer<'a> {
    at: &'a str,
    agent_id: &'a str,
    #[serde(flatten)]
    snapshot: Snapshot,
    tunnel_id: Option<&'a str>,
    invite_id: Option<&'a str>,
    ambiguous: bool,
}

#[derive(Serialize)]
struct Invitation<'a> {
    tunnel_id: &'a str,
    invite_id: &'a str,
    at: &'a str,
    from: &'a str,
    to: &'a str,
    turn_id: &'a str,
    requested: Option<&'a str>,
    idle_only: bool,
    status: &'static str,
    accepted: bool,
    start_ms: Option<i64>,
    result_ms: Option<i64>,
}

fn elapsed(start: &str, end: &str) -> Option<i64> {
    let start = DateTime::parse_from_rfc3339(start).ok()?;
    let end = DateTime::parse_from_rfc3339(end).ok()?;
    (end >= start).then(|| (end - start).num_milliseconds())
}

fn invitation<'a>(team: &Team, t: &'a AgentTunnel, m: &'a TunnelMessage) -> Invitation<'a> {
    let start_ms = m
        .started_at
        .as_deref()
        .filter(|at| {
            team.events.iter().any(|e| {
                e.kind == "agent_started" && e.agent_id.as_ref() == Some(&m.to) && e.at == *at
            })
        })
        .and_then(|at| elapsed(&m.at, at));
    let mut accepted = false;
    let mut result_ms = None;
    let mut status = if t.status != "open" || m.followup_closed_reason.is_some() {
        "closed"
    } else {
        "pending"
    };
    for r in t.messages.iter().filter(|r| {
        r.seq > m.seq && r.from == m.to && r.to == m.from && r.reply_to.as_ref() == Some(&m.id)
    }) {
        match r.kind.as_str() {
            "cowork_accept" => {
                accepted = true;
                if status == "pending" {
                    status = "accepted";
                }
            }
            "cowork_result" => {
                status = "delivered";
                result_ms = elapsed(&m.at, &r.at);
                break;
            }
            "cowork_decline" => {
                status = "declined";
                break;
            }
            _ => {}
        }
    }
    Invitation {
        tunnel_id: &t.id,
        invite_id: &m.id,
        at: &m.at,
        from: &m.from,
        to: &m.to,
        turn_id: &m.turn_id,
        requested: m
            .idle_requested
            .as_deref()
            .or_else(|| m.cowork_choice.as_ref().map(|c| c.requested.as_str())),
        idle_only: m.idle_only,
        status,
        accepted,
        start_ms,
        result_ms,
    }
}

pub(crate) fn render(team: &Team, json: bool) -> anyhow::Result<String> {
    let mut workers = HashMap::new();
    for a in admin_workers(team) {
        anyhow::ensure!(
            workers.insert(a.id.as_str(), a).is_none(),
            "团队角色 ID 重复，无法核对协作记录"
        );
    }
    let mut pairs = Vec::new();
    let mut ids = HashSet::new();
    for t in &team.tunnels {
        for m in &t.messages {
            if m.kind == "cowork_invite"
                && !t.id.trim().is_empty()
                && !m.id.trim().is_empty()
                && m.from != m.to
                && t.participants.contains(&m.from)
                && t.participants.contains(&m.to)
                && ids.insert((&t.id, &m.id))
            {
                pairs.push((t, m));
            }
        }
    }
    pairs.sort_by_key(|(_, m)| DateTime::parse_from_rfc3339(&m.at).ok());
    let invitations: Vec<_> = pairs.iter().map(|&(t, m)| invitation(team, t, m)).collect();
    let mut offers = Vec::new();
    let mut seen = HashSet::new();
    for e in team.events.iter().filter(|e| e.kind == "capacity_offer") {
        let Some(agent_id) = e.agent_id.as_deref() else {
            continue;
        };
        let Ok(snapshot) = serde_json::from_str::<Snapshot>(&e.message) else {
            continue;
        };
        let valid = |ids: &[String]| {
            !ids.is_empty()
                && ids
                    .iter()
                    .all(|id| id != agent_id && workers.contains_key(id.as_str()))
                && ids.iter().collect::<HashSet<_>>().len() == ids.len()
        };
        if snapshot.progress == 0
            || !valid(&snapshot.available)
            || !valid(&snapshot.blocked)
            || snapshot.turn_id.trim().is_empty()
            || snapshot.task_id.trim().is_empty()
            || snapshot.session_id.trim().is_empty()
            || workers
                .get(agent_id)
                .is_none_or(|w| w.session_id != snapshot.session_id)
            || !seen.insert((agent_id, snapshot.task_id.clone(), snapshot.turn_id.clone()))
        {
            continue;
        }
        let mut matches = pairs.iter().copied().filter(|(_, m)| {
            m.idle_only
                && m.from == agent_id
                && m.turn_id == snapshot.turn_id
                && m.session_id == snapshot.session_id
                && m.task_id == snapshot.task_id
                && snapshot.available.contains(&m.to)
                && elapsed(&e.at, &m.at).is_some()
        });
        let first = matches.next();
        let ambiguous = matches.next().is_some();
        let linked = first.filter(|_| !ambiguous);
        offers.push(Offer {
            at: &e.at,
            agent_id,
            snapshot,
            tunnel_id: linked.map(|(t, _)| t.id.as_str()),
            invite_id: linked.map(|(_, m)| m.id.as_str()),
            ambiguous,
        });
    }
    if json {
        return Ok(serde_json::to_string_pretty(
            &serde_json::json!({"team_id":team.id,"offers":offers,"invitations":invitations}),
        )?);
    }
    let name = |id: &str| {
        workers
            .get(id)
            .map(|a| {
                if a.name == id {
                    id.to_owned()
                } else {
                    format!("{}（{id}）", a.name)
                }
            })
            .unwrap_or_else(|| id.to_owned())
    };
    let list = |ids: &[String]| ids.iter().map(|id| name(id)).collect::<Vec<_>>().join("、");
    let mut out = format!("动态分担建议 · {} 次\n", offers.len());
    for o in offers {
        let link = if o.ambiguous {
            "关联邀请不明确".into()
        } else if let Some(id) = o.invite_id {
            format!("已发邀请 {id}")
        } else {
            "仅建议，未找到对应邀请".into()
        };
        writeln!(
            out,
            "{}  {} · 已完成 {} 项操作 · {link}\n  可分担 {} · 等待交付 {}",
            o.at,
            name(o.agent_id),
            o.snapshot.progress,
            list(&o.snapshot.available),
            list(&o.snapshot.blocked)
        )?;
    }
    write!(out, "协作邀请 · {} 次", invitations.len())?;
    for i in invitations {
        let mode = if i.idle_only {
            "动态分担"
        } else {
            "普通协作"
        };
        let status = match i.status {
            "delivered" => "已交付",
            "declined" => "已婉拒",
            "closed" => "已结束，未交付",
            "accepted" => "已接单",
            _ => "待接单",
        };
        write!(
            out,
            "\n{}  {mode} · {} → {}",
            i.at,
            name(i.from),
            name(i.to)
        )?;
        if let Some(id) = i.requested.filter(|id| *id != i.to) {
            write!(out, "（首选 {}）", name(id))?;
        }
        if i.accepted && i.status != "accepted" {
            write!(out, " · 已接单")?;
        }
        write!(
            out,
            " · {status} · {}\n  邀请到开工 {} · 邀请到交付 {}",
            i.invite_id,
            timing(i.start_ms),
            timing(i.result_ms)
        )?;
    }
    Ok(out)
}

fn timing(ms: Option<i64>) -> String {
    ms.map(|n| format!("{n} ms")).unwrap_or_else(|| "—".into())
}
