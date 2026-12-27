//! Keep active and archived sessions out of the scheduler. Normal reads use
//! the in-memory transcript or a cold snapshot. Recover compacted prefixes in
//! one log pass for the entire team, deduplicating any overlapping tail.
use super::super::usage::{Counter, Usage};
use super::{Lane, Summary, Target};
use crate::{
    model_usage::{visit_receipts, Transport},
    Runtime, Session, SessionEvent,
};
use anyhow::{ensure, Result};
use aris_llm::ModelUsage;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

pub(super) struct Row {
    pub lane: Lane,
    pub turns: Vec<(Option<String>, Usage)>,
    pub attempts: Vec<ModelUsage>,
}

#[derive(Default)]
struct Turn {
    profile: Option<String>,
    conflict: bool,
    counter: Counter,
    missing_prefix: usize,
}

impl Turn {
    fn bind(&mut self, profile: Option<&str>) {
        if let Some(profile) = profile.filter(|p| !p.is_empty()) {
            if self.profile.as_deref().is_some_and(|prev| prev != profile) {
                self.conflict = true;
            } else if self.profile.is_none() {
                self.profile = Some(profile.to_owned());
            }
        }
    }
}

struct Scan {
    lane: Lane,
    turns: BTreeMap<String, Turn>,
    attempts: Vec<ModelUsage>,
    recover: bool,
    recovered: bool,
    // Old compactions did not record how many attempts were removed.
    unknown_prefix: bool,
    unfinished: bool,
}

impl Scan {
    fn new(id: &str, agent: Option<String>, name: String, stage: &'static str) -> Self {
        Self {
            lane: Lane {
                session_id: id.into(),
                agent_id: agent,
                name,
                stage,
                models: vec![],
                totals: Summary::default(),
            },
            turns: BTreeMap::new(),
            attempts: Vec::new(),
            recover: false,
            recovered: false,
            unknown_prefix: false,
            unfinished: false,
        }
    }

    fn observe(
        &mut self,
        id: &str,
        stage: &str,
        transport: &Transport,
        usage: &ModelUsage,
        profile: Option<&str>,
    ) -> bool {
        // A controller may continue working in its own native worker session.
        match stage {
            "admin" => self.lane.stage = "admin",
            "worker" if self.lane.stage == "chat" => self.lane.stage = "worker",
            "worker" | "chat" => (),
            _ => return false,
        }
        if id.is_empty() {
            self.lane.totals.incomplete = true;
            return false;
        }
        let turn = self.turns.entry(id.to_owned()).or_default();
        turn.bind(profile);
        if !turn.counter.add(transport, usage) {
            return false;
        }
        if transport.kei_gateway && transport.metered {
            // Only retain the fields needed for public pricing across network I/O.
            let mut local = usage.clone();
            local.request_id = None;
            local.gateway_request_id = None;
            local.upstream_request_id = None;
            local.response_id = None;
            self.attempts.push(local);
        }
        true
    }

    fn read(
        &mut self,
        rt: &Runtime,
        chat: &Session,
        target: Option<&str>,
        standalone: bool,
    ) -> Result<()> {
        ensure!(chat.id == self.lane.session_id, "会话编号不一致");
        if chat
            .cwd
            .as_deref()
            .is_some_and(|cwd| Path::new(cwd).is_absolute())
        {
            ensure!(rt.session_in_project(chat), "该会话属于其他项目");
        }
        if standalone {
            self.lane.name = chat
                .name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| "普通会话".into());
        }
        let mut compacted = false;
        let mut open = HashSet::new();
        for event in &chat.events {
            match event {
                SessionEvent::SystemNote { text, .. }
                    if text.starts_with("[compact] retained last ") =>
                {
                    compacted = true
                }
                SessionEvent::TurnStart { id, profile_id, .. }
                    if target.is_none_or(|t| t == id) =>
                {
                    open.insert(id);
                    self.turns
                        .entry(id.clone())
                        .or_default()
                        .bind(profile_id.as_deref());
                }
                SessionEvent::TurnEnd { id, .. } => {
                    open.remove(id);
                }
                SessionEvent::ModelReceipt {
                    turn_id, receipt, ..
                } if target.is_none_or(|t| t == turn_id)
                    && matches!(receipt.stage.as_str(), "chat" | "admin" | "worker") =>
                {
                    self.recover |= !self.turns.contains_key(turn_id);
                    self.observe(
                        turn_id,
                        &receipt.stage,
                        &receipt.transport,
                        &receipt.usage,
                        None,
                    );
                }
                _ => (),
            }
        }
        self.unfinished = !open.is_empty();
        self.recover |= target.is_some_and(|t| !self.turns.contains_key(t));
        if let Some(removed) = &chat.compacted_attempts {
            for (id, count) in removed
                .iter()
                .filter(|(id, _)| target.is_none_or(|t| t == *id))
            {
                self.turns.entry(id.clone()).or_default().missing_prefix = *count;
                self.recover = true;
            }
            self.recover |= compacted && target.is_none();
        } else {
            self.unknown_prefix = self.recover || (compacted && target.is_none());
            self.recover |= self.unknown_prefix;
        }
        Ok(())
    }

    fn finish(mut self) -> Row {
        self.lane.totals.incomplete |= self.unknown_prefix && !self.recovered;
        let mut turns = vec![];
        for turn in self.turns.into_values() {
            self.lane.totals.incomplete |= turn.missing_prefix > 0;
            let usage = turn.counter.finish();
            if usage.attempts == 0 {
                continue;
            }
            self.lane.totals.incomplete |= turn.conflict;
            turns.push((if turn.conflict { None } else { turn.profile }, usage));
        }
        Row {
            lane: self.lane,
            turns,
            attempts: self.attempts,
        }
    }
}

fn valid(id: &str) -> bool {
    !id.trim().is_empty()
        && !id.contains(['/', '\\', ':'])
        && !id.contains("..")
        && !id.chars().any(char::is_control)
}

fn lanes(rt: &Runtime, target: &Target) -> Result<Vec<Scan>> {
    match target {
        Target::Session {
            session_id,
            turn_id,
        } => {
            ensure!(
                valid(session_id) && turn_id.as_deref().is_none_or(valid),
                "请指定有效的会话和轮次编号"
            );
            ensure!(rt.session_id_in_project(session_id), "该会话不在当前项目中");
            Ok(vec![Scan::new(session_id, None, String::new(), "chat")])
        }
        Target::Team(id) => {
            let team = rt.teams.read(id)?;
            let admin = team
                .admin
                .as_ref()
                .map(|a| a.session_id.as_str())
                .filter(|s| !s.is_empty());
            let mut sessions = HashSet::new();
            let mut agents = HashSet::new();
            let mut rows = vec![];
            for agent in &team.agents {
                let sid = agent.session_id.as_str();
                ensure!(
                    agents.insert(&agent.id)
                        && (sid.is_empty() || valid(sid) && sessions.insert(sid)),
                    "团队角色与会话绑定重复或无效"
                );
                rows.push(Scan::new(
                    sid,
                    Some(agent.id.clone()),
                    agent.name.clone(),
                    if Some(sid) == admin {
                        "admin"
                    } else {
                        "worker"
                    },
                ));
            }
            if let Some(sid) = admin.filter(|id| !sessions.contains(id)) {
                ensure!(valid(sid), "Admin 会话编号无效");
                rows.insert(0, Scan::new(sid, None, "Admin".into(), "admin"));
            }
            Ok(rows)
        }
    }
}

pub(super) fn collect(rt: &Runtime, target: &Target, billing: bool) -> Result<Vec<Row>> {
    let mut scans = lanes(rt, target)?;
    let standalone = matches!(target, Target::Session { .. });
    let turn = match target {
        Target::Session { turn_id, .. } => turn_id.as_deref(),
        _ => None,
    };
    let mut pending = HashMap::new();
    for (index, scan) in scans.iter_mut().enumerate() {
        let sid = scan.lane.session_id.clone();
        if sid.is_empty() {
            continue;
        }
        if let Some(chat) = rt.sessions.get(&sid) {
            scan.read(rt, &chat.read(), turn, standalone)?;
        } else if let Ok(Some(chat)) = rt.sessions.durable_snapshot(&sid) {
            scan.read(rt, &chat, turn, standalone)?;
            // Another process may have already appended attempts to its
            // journal without flushing its open transcript to disk yet.
            scan.recover |= scan.unfinished;
        } else {
            scan.recover = true;
            scan.unknown_prefix = true;
        }
        // Before an explicit account check also pick up cross-process turns.
        if scan.recover || billing {
            pending.insert(sid, index);
        }
    }
    if !pending.is_empty() {
        let result = visit_receipts(&rt.outer_home, &rt.workspace_root, None, true, |row| {
            let data = row.payload;
            let (Some(id), Some(index), Some(transport), Some(stage)) = (
                row.turn_id,
                data.session_id.as_ref().and_then(|sid| pending.get(sid)),
                data.transport,
                data.stage.as_deref(),
            ) else {
                return;
            };
            if turn.is_some_and(|t| t != id) || !matches!(stage, "chat" | "admin" | "worker") {
                return;
            }
            let scan = &mut scans[*index];
            if scan.observe(
                &id,
                stage,
                &transport,
                &data.usage,
                data.profile_id.as_deref(),
            ) {
                // A duplicate of the retained tail proves nothing about
                // whether the removed prefix was actually found.
                scan.recovered = true;
                let turn = scan.turns.get_mut(&id).expect("observed turn");
                turn.missing_prefix = turn.missing_prefix.saturating_sub(1);
            }
        });
        if result.is_err() {
            for &index in pending.values() {
                scans[index].lane.totals.incomplete = true;
            }
        }
    }
    if let Some(id) = turn {
        ensure!(
            scans[0].turns.contains_key(id),
            "当前会话中没有该轮次的记录"
        );
    }
    Ok(scans.into_iter().map(Scan::finish).collect())
}
