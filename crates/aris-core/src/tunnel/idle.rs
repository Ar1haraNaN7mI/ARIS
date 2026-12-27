//! A worker may use one offered spare lane in its current turn. The offer
//! is a hint, not a reservation. Recheck the live team under the write lock.
use super::{matches_body, optional_text, Actor, Team, TeamAgent};
use crate::{
    harness::{admin_workers, capacity, capacity_offer},
    Runtime,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;

const EXPIRED: &str =
    "The idle offer is unavailable. Continue this part yourself without another invitation.";

pub(super) fn validate(action: &str, args: &Value) -> Result<()> {
    let flag = &args["idle_only"];
    ensure!(
        flag.is_null() || flag.is_boolean() || flag == "",
        "idle_only must be boolean"
    );
    ensure!(
        flag != true || (action == "invite" && optional_text(args, "tunnel_id").is_none()),
        "idle_only requires a new invite via to and topic. Otherwise continue yourself."
    );
    Ok(())
}

struct Binding {
    id: String,
    session: String,
    profile: String,
    worker: String,
    vision: bool,
}

impl Binding {
    fn matches(&self, role: &TeamAgent) -> bool {
        role.id == self.id
            && role.session_id == self.session
            && role.profile_id == self.profile
            && role.subagent_id.as_ref() == Some(&self.worker)
            && role.requires_vision == self.vision
    }
}

pub(super) struct Snapshot(Vec<Binding>);

impl Snapshot {
    /// Keep only identities and capabilities past the unlocked checks.
    pub(super) fn capture(rt: &Runtime, team: &Team, actor: &Actor, requested: &str) -> Self {
        let ids = capacity::available(rt, team, &actor.agent_id);
        let vision = admin_workers(team).any(|a| a.id == requested && a.requires_vision);
        let gateway = vision
            .then(|| crate::kei::load_kei_config(&rt.outer_home, &rt.config.kei).ok())
            .flatten();
        Self(
            admin_workers(team)
                .filter(|peer| ids.contains(&peer.id))
                .filter(|peer| {
                    !vision
                        || gateway
                            .as_ref()
                            .is_some_and(|g| g.profile(&peer.profile_id).is_ok_and(|p| p.vision))
                })
                .filter_map(|peer| {
                    Some(Binding {
                        id: peer.id.clone(),
                        session: peer.session_id.clone(),
                        profile: peer.profile_id.clone(),
                        worker: peer.subagent_id.clone()?,
                        vision: peer.requires_vision,
                    })
                })
                .collect(),
        )
    }

    /// Replay before inspecting capacity. A successful send may have woken
    /// the peer, consumed the final spare slot or already been settled.
    pub(super) fn replay(
        team: &Team,
        actor: &Actor,
        args: &Value,
        requested: &str,
        topic: &str,
        alternatives: &[&str],
    ) -> Result<Option<(String, usize)>> {
        let previous = team.tunnels.iter().find_map(|channel| {
            let (index, message) = channel.messages.iter().enumerate().find(|(_, m)| {
                m.idle_only && m.from == actor.agent_id && m.turn_id == actor.turn_id
            })?;
            Some((channel, index, message))
        });
        let Some((channel, index, m)) = previous else {
            return Ok(None);
        };
        ensure!(
            m.kind == "cowork_invite" && m.session_id == actor.session_id
                && m.task_id == actor.task_id && m.run_id == actor.run_id
                && channel.topic == topic && channel.participants.contains(&actor.agent_id)
                && channel.participants.contains(&m.to)
                && m.idle_requested.as_deref() == Some(requested)
                && (m.to == requested || alternatives.contains(&m.to.as_str()))
                && m.resume_on_reply == args["resume_on_reply"].as_bool().unwrap_or_default()
                && matches_body(args, m),
            "This turn already sent its idle invitation. Continue independently without another invitation."
        );
        Ok(Some((channel.id.clone(), index)))
    }

    pub(super) fn eligible(
        self,
        team: &Team,
        actor: &Actor,
        requested: &str,
        topic: &str,
        alternatives: &[&str],
    ) -> Result<Vec<String>> {
        let offered = capacity_offer::allowed(team, &actor.agent_id, &actor.turn_id);
        ensure!(offered.iter().any(|id| id == requested), "{EXPIRED}");
        let sender = admin_workers(team)
            .find(|a| a.id == actor.agent_id)
            .context(EXPIRED)?;
        ensure!(
            sender.session_id == actor.session_id
                && sender.task_id.as_ref() == Some(&actor.task_id),
            "{EXPIRED}"
        );
        let occupied = |id: &str| {
            team.tunnels.iter().any(|t| {
                t.status == "open"
                    && t.topic == topic
                    && t.participants.contains(&actor.agent_id)
                    && t.participants.iter().any(|p| p == id)
            })
        };
        ensure!(
            !occupied(requested),
            "This topic is already in use. Continue in the original tunnel."
        );
        let now = capacity::candidates(team, &actor.agent_id);
        let valid = std::iter::once(requested)
            .chain(alternatives.iter().copied())
            .filter_map(|id| super::cowork::eligible(team, actor, id))
            .filter(|peer| {
                offered.contains(&peer.id)
                    && now.contains(&peer.id)
                    && !occupied(&peer.id)
                    && self.0.iter().any(|checked| checked.matches(peer))
            })
            .map(|peer| peer.id.clone())
            .collect::<Vec<_>>();
        ensure!(!valid.is_empty(), "{EXPIRED}");
        Ok(valid)
    }
}
