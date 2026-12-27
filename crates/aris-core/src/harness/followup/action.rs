//! Keep the cause of admission separate from messages that happen to be
//! delivered to a worker while its ordinary assignment is starting.
use super::{Action, Link, Team, TeamAgent};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

impl Action {
    pub(super) fn plain(kind: &str) -> Self {
        Self {
            kind: kind.into(),
            links: Vec::new(),
        }
    }
}

/// Scoped to a single coordinator. A worker awakened by a peer can spend
/// several waves waiting for a slot or for a file claim to clear.
pub(crate) struct Scheduled {
    enabled: bool,
    pending: HashMap<String, Vec<String>>,
}

impl Scheduled {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            pending: HashMap::new(),
        }
    }

    pub(crate) fn supersede(&mut self, reassigned: &HashSet<String>) {
        for id in reassigned {
            self.pending.remove(id);
        }
    }

    pub(crate) fn schedule(&mut self, team: &mut Team) {
        if !self.enabled || !team.tunnels.iter().any(|t| t.status == "open") {
            crate::tunnel::schedule(team);
            return;
        }
        // schedule() marks only messages that actually moved a completed
        // worker to pending. Capture that transition under the same team
        // transaction instead of matching events by timestamps.
        let waiting: HashSet<_> = team
            .tunnels
            .iter()
            .filter(|t| t.status == "open")
            .flat_map(|t| &t.messages)
            .filter(|m| m.resumed_at.is_none())
            .map(|m| m.id.clone())
            .collect();
        crate::tunnel::schedule(team);
        for message in team
            .tunnels
            .iter()
            .filter(|t| t.status == "open")
            .flat_map(|t| &t.messages)
        {
            if message.resumed_at.is_some() && waiting.contains(&message.id) {
                self.pending
                    .entry(message.to.clone())
                    .or_default()
                    .push(message.id.clone());
            }
        }
    }

    pub(crate) fn take(&mut self, worker: &str, final_review: bool) -> Launch {
        Launch {
            final_review,
            messages: self.pending.remove(worker).unwrap_or_default(),
        }
    }
}

pub(crate) struct Launch {
    pub(crate) final_review: bool,
    messages: Vec<String>,
}

impl Launch {
    pub(crate) fn action(
        &self,
        team: &Team,
        agent: &TeamAgent,
        side: &[String],
        mcp: Option<bool>,
    ) -> Action {
        if let Some(supplied) = mcp {
            return Action::plain(if supplied { "resume" } else { "unknown" });
        }
        if self.final_review {
            return Action::plain("final_review");
        }
        if side.is_empty() && self.messages.is_empty() {
            return Action::plain("work");
        }
        let Some(plan) = team.followups.last() else {
            return Action::plain("unknown");
        };
        let Some(owner) = plan
            .roles
            .iter()
            .find(|role| role.agent_id == agent.id && role.session_id == agent.session_id)
        else {
            return Action::plain("unknown");
        };
        let mut seen = HashSet::new();
        let mut links = vec![];
        let (mut cowork, mut consult, mut other) = (false, false, false);
        // begin_side_turn supplies the exact IDs even if the worker was
        // pending already. A reserved invitation may occur in both lists.
        for id in self.messages.iter().chain(side) {
            if !seen.insert(id) {
                continue;
            }
            let mut matches = team.tunnels.iter().flat_map(|t| {
                t.messages
                    .iter()
                    .filter(move |m| &m.id == id)
                    .map(move |m| (t, m))
            });
            let Some((t, m)) = matches.next() else {
                return Action::plain("unknown");
            };
            if matches.next().is_some()
                || id.is_empty()
                || t.id.is_empty()
                || m.to != agent.id
                || m.from == agent.id
                || !t.participants.contains(&m.to)
                || !t.participants.contains(&m.from)
                || m.resumed_at.is_none()
                || !plan.roles.iter().any(|role| {
                    role.agent_id == m.from
                        && role.session_id == m.session_id
                        && role.turns.contains(&m.turn_id)
                })
            {
                return Action::plain("unknown");
            }
            let link = Link {
                tunnel_id: t.id.clone(),
                message_id: m.id.clone(),
            };
            if !m.expects_reply || owner.actions.values().any(|a| a.links.contains(&link)) {
                // A subscribed answer can resume the same side task. Attribute
                // the new turn to peer activity without billing the invite twice.
                other = true;
                continue;
            }
            match m.kind.as_str() {
                "cowork_invite" => cowork = true,
                "question" => consult = true,
                _ => {
                    other = true;
                    continue;
                }
            }
            links.push(link);
        }
        let kind = match (cowork, consult, other) {
            (true, false, false) => "cowork",
            (false, true, false) => "consult",
            _ => "peer",
        };
        Action {
            kind: kind.into(),
            links,
        }
    }
}
