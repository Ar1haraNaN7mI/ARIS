//! Keep active and archived sessions out of the scheduler. Normal reads use
//! the in-memory transcript or a cold snapshot. Recover compacted prefixes in
//! one log pass for the entire team, deduplicating any overlapping tail.
use super::super::usage::{Counter, Usage};
use super::{Lane, Summary, Target};
use crate::{
    harness::followup::Plan,
    model_usage::{visit_receipts, Transport},
    Runtime, Session, SessionEvent,
};
use anyhow::{ensure, Result};
use aris_llm::ModelUsage;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

#[cfg(test)]
mod tests;

pub(super) struct Row {
    pub lane: Lane,
    pub turns: BTreeMap<String, Evidence>,
}

// Local only. Keep exactly one copy of pricing and account evidence for
// both the historical lane total and any individual dispatch comparisons.
pub(super) struct Evidence {
    pub profile: Option<String>,
    pub stage: Option<&'static str>,
    pub usage: Usage,
    pub attempts: Vec<ModelUsage>,
    pub requests: Vec<Request>,
    pub incomplete: bool,
    // An active turn can have valid receipts so far, even before TurnEnd.
    pub unfinished: bool,
}

// A physical HTTP request can have an invoice reference, token counters,
// both or neither. Keep indices into this turn's original evidence only.
pub(super) struct Request {
    pub route: aris_llm::AttemptRoute,
    pub status: aris_llm::AttemptStatus,
    pub attempt: u32,
    pub model: Option<String>,
    pub skipped: usize,
    pub metered_index: Option<usize>,
    pub id_index: Option<usize>,
}

fn requested_model(usage: &ModelUsage) -> Option<String> {
    // Apply the live transport's identifier rules to historical records too.
    // Neither the assigned profile nor a provider response names this route.
    super::super::accounts::model_label(usage.requested_model.as_deref())
}

#[derive(Default)]
struct Turn {
    profile: Option<String>,
    conflict: bool,
    stage: Option<&'static str>,
    mixed: bool,
    counter: Counter,
    attempts: Vec<ModelUsage>,
    requests: Vec<Request>,
    prefix: Vec<Request>,
    missing_prefix: usize,
    unknown_prefix: bool,
    recovered: bool,
    unfinished: bool,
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

    fn finish(self, journal_failed: bool) -> Evidence {
        let usage = self.counter.finish();
        // A missing prefix or corrupt journal for an earlier turn should not
        // invalidate a different, fully retained delivery in this session.
        let incomplete = usage.missing_attempts
            || (self.conflict && usage.attempts != 0)
            || self.missing_prefix > 0
            || (self.unknown_prefix && !self.recovered)
            || (journal_failed && (self.recovered || self.unfinished));
        // The retained transcript is read first. Restore known earlier
        // requests in front of it without rearranging either backing array.
        let requests = if self.prefix.is_empty() {
            self.requests
        } else {
            let mut prefix = self.prefix;
            prefix.extend(self.requests);
            prefix
        };
        Evidence {
            profile: if self.conflict { None } else { self.profile },
            stage: if self.mixed { None } else { self.stage },
            usage,
            attempts: self.attempts,
            requests,
            incomplete,
            unfinished: self.unfinished,
        }
    }
}

#[derive(Clone, Copy)]
enum Origin<'a> {
    Transcript { known_counts: bool },
    Journal { profile: Option<&'a str> },
}

struct Scan {
    lane: Lane,
    turns: BTreeMap<String, Turn>,
    recover: bool,
    // Old compactions did not record how many attempts were removed.
    unknown_prefix: bool,
    journal_failed: bool,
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
            recover: false,
            unknown_prefix: false,
            journal_failed: false,
        }
    }

    fn observe(
        &mut self,
        id: &str,
        stage: &str,
        transport: &Transport,
        usage: &ModelUsage,
        origin: Origin<'_>,
    ) {
        // A controller may continue working in its own native worker session.
        let stage = match stage {
            "admin" => "admin",
            "worker" => "worker",
            "chat" => "chat",
            _ => return,
        };
        if stage == "admin" || self.lane.stage == "chat" {
            self.lane.stage = stage;
        }
        if id.is_empty() {
            self.lane.totals.incomplete = true;
            return;
        }
        let turn = self.turns.entry(id.to_owned()).or_insert_with(|| {
            let mut turn = Turn::default();
            if let Origin::Transcript { known_counts } = origin {
                // The start fell outside the retained tail. Its own journal
                // records alone can establish recovery of the missing prefix.
                self.recover = true;
                turn.unfinished = true;
                turn.unknown_prefix = !known_counts;
            }
            turn
        });
        if let Origin::Journal { profile } = origin {
            turn.bind(profile);
        }
        turn.mixed |= *turn.stage.get_or_insert(stage) != stage;
        let ids = turn.counter.request_count();
        if !turn.counter.add(transport, usage) {
            return;
        }
        let metered_index = (transport.kei_gateway && transport.metered).then(|| {
            // Only retain the fields needed for public pricing across network I/O.
            let index = turn.attempts.len();
            let mut local = usage.clone();
            local.request_id = None;
            local.gateway_request_id = None;
            local.upstream_request_id = None;
            local.response_id = None;
            turn.attempts.push(local);
            index
        });
        let request = Request {
            route: transport.route,
            status: transport.status,
            attempt: transport.attempt,
            model: requested_model(usage),
            skipped: transport.skipped_routes.len(),
            metered_index,
            id_index: (turn.counter.request_count() > ids).then_some(ids),
        };
        if matches!(origin, Origin::Journal { .. }) {
            // Replaying the retained tail must not repair a missing prefix.
            turn.recovered = true;
            if turn.missing_prefix > 0 {
                turn.missing_prefix -= 1;
                turn.prefix.push(request);
                return;
            }
        }
        turn.requests.push(request);
    }

    fn read(
        &mut self,
        rt: &Runtime,
        chat: &Session,
        targets: Option<&HashSet<&str>>,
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
        let selected = |id: &str| targets.is_none_or(|ids| ids.contains(id));
        let mut compacted = false;
        for event in &chat.events {
            match event {
                SessionEvent::SystemNote { text, .. }
                    if text.starts_with("[compact] retained last ") =>
                {
                    compacted = true
                }
                SessionEvent::TurnStart { id, profile_id, .. } if selected(id) => {
                    let turn = self.turns.entry(id.clone()).or_default();
                    turn.unfinished = true;
                    turn.bind(profile_id.as_deref());
                }
                SessionEvent::TurnEnd { id, .. } => {
                    if let Some(turn) = self.turns.get_mut(id) {
                        turn.unfinished = false;
                    }
                }
                SessionEvent::ModelReceipt {
                    turn_id, receipt, ..
                } if selected(turn_id) => {
                    self.observe(
                        turn_id,
                        &receipt.stage,
                        &receipt.transport,
                        &receipt.usage,
                        Origin::Transcript {
                            known_counts: chat.compacted_attempts.is_some(),
                        },
                    );
                }
                _ => (),
            }
        }
        self.recover |=
            targets.is_some_and(|ids| ids.iter().any(|id| !self.turns.contains_key(*id)));
        if let Some(removed) = &chat.compacted_attempts {
            for (id, count) in removed.iter().filter(|(id, _)| selected(id)) {
                self.turns.entry(id.clone()).or_default().missing_prefix = *count;
                self.recover = true;
            }
            self.recover |= compacted && targets.is_none();
        } else {
            self.unknown_prefix = self.recover || (compacted && targets.is_none());
            self.recover |= self.unknown_prefix;
        }
        Ok(())
    }

    fn finish(mut self) -> Row {
        self.lane.totals.incomplete |= self.journal_failed
            || (self.unknown_prefix && !self.turns.values().any(|turn| turn.recovered));
        let turns = self
            .turns
            .into_iter()
            .map(|(id, turn)| {
                let evidence = turn.finish(self.journal_failed);
                self.lane.totals.incomplete |= evidence.incomplete;
                (id, evidence)
            })
            .collect();
        Row {
            lane: self.lane,
            turns,
        }
    }
}

fn valid(id: &str) -> bool {
    !id.trim().is_empty()
        && !id.contains(['/', '\\', ':'])
        && !id.contains("..")
        && !id.chars().any(char::is_control)
}

fn lanes(rt: &Runtime, target: &Target) -> Result<(Vec<Scan>, Vec<Plan>)> {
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
            Ok((
                vec![Scan::new(session_id, None, String::new(), "chat")],
                vec![],
            ))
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
            Ok((rows, team.followups))
        }
    }
}

pub(super) fn collect(
    rt: &Runtime,
    target: &Target,
    billing: bool,
) -> Result<(Vec<Row>, Vec<Plan>)> {
    let (scans, plans) = lanes(rt, target)?;
    let standalone = matches!(target, Target::Session { .. });
    let turn = match target {
        Target::Session { turn_id, .. } => turn_id.as_deref(),
        _ => None,
    };
    let filter = turn.map(|id| [HashSet::from([id])]);
    let rows = read_scans(
        rt,
        scans,
        filter.as_ref().map(|items| items.as_slice()),
        standalone,
        billing,
    )?;
    if let Some(id) = turn {
        ensure!(rows[0].turns.contains_key(id), "当前会话中没有该轮次的记录");
    }
    Ok((rows, plans))
}

/// Keep one journal pass for all roles, even for multi-turn recoveries. Never
/// load receipts from retained workers or earlier runs into the billing set.
pub(super) fn recovery_rows(
    rt: &Runtime,
    records: &[crate::harness::recovery::Record],
    billing: bool,
) -> Result<Vec<Row>> {
    let mut scans = Vec::new();
    let mut filters = Vec::new();
    for record in records {
        ensure!(
            valid(&record.session_id) && record.turns.iter().all(|id| valid(id)),
            "续办会话或轮次编号无效"
        );
        scans.push(Scan::new(
            &record.session_id,
            Some(record.agent_id.clone()),
            record.name.clone(),
            "worker",
        ));
        filters.push(record.turns.iter().map(String::as_str).collect());
    }
    read_scans(rt, scans, Some(&filters), false, billing)
}

fn read_scans(
    rt: &Runtime,
    mut scans: Vec<Scan>,
    filters: Option<&[HashSet<&str>]>,
    standalone: bool,
    billing: bool,
) -> Result<Vec<Row>> {
    let mut pending = HashMap::new();
    for (index, scan) in scans.iter_mut().enumerate() {
        let sid = scan.lane.session_id.clone();
        let turns = filters.map(|sets| &sets[index]);
        if sid.is_empty() || turns.is_some_and(HashSet::is_empty) {
            continue;
        }
        if let Some(chat) = rt.sessions.get(&sid) {
            scan.read(rt, &chat.read(), turns, standalone)?;
        } else if let Ok(Some(chat)) = rt.sessions.durable_snapshot(&sid) {
            scan.read(rt, &chat, turns, standalone)?;
            // Another process may have already appended attempts to its
            // journal without flushing its open transcript to disk yet.
            scan.recover |= scan.turns.values().any(|t| t.unfinished);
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
            if filters.is_some_and(|sets| !sets[*index].contains(id.as_str())) {
                return;
            }
            scans[*index].observe(
                &id,
                stage,
                &transport,
                &data.usage,
                Origin::Journal {
                    profile: data.profile_id.as_deref(),
                },
            );
        });
        if result.is_err() {
            for &index in pending.values() {
                scans[index].journal_failed = true;
            }
        }
    }
    Ok(scans.into_iter().map(Scan::finish).collect())
}
