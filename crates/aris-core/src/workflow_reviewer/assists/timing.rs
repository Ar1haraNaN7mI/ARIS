//! Elapsed spans of recorded work. The sender may start another turn to
//! integrate the result, so its last end time cannot stand in for this one.
use crate::{
    harness::{admin_workers, Team, TeamEvent},
    tunnel::TunnelMessage,
};
use chrono::{DateTime, Utc};

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Timing {
    pub(super) start_ms: Option<u64>,
    pub(super) result_ms: Option<u64>,
    pub(super) overlap_ms: Option<u64>,
    pub(super) tail_ms: Option<u64>,
}

type Stamp = DateTime<Utc>;

fn elapsed(from: Stamp, to: Stamp) -> Option<u64> {
    (to - from).num_milliseconds().try_into().ok()
}

fn session<'a>(team: &'a Team, id: &str) -> Option<&'a str> {
    let mut matches = admin_workers(team).filter(|a| a.id == id);
    let key = matches.next()?.session_id.as_str();
    (!key.is_empty() && matches.next().is_none()).then_some(key)
}

// A review can span more than one dispatch after a pause for user input.
// Do not bridge that pause or complete a partial interval with the next run.
fn dispatch(span: &[TeamEvent], sent: Stamp, through: Stamp) -> Option<&[TeamEvent]> {
    let mut first = 0;
    for (i, e) in span.iter().enumerate() {
        if matches!(e.kind.as_str(), "started" | "admin_started") {
            let at = e.at.parse::<Stamp>().ok()?;
            if at > sent {
                return (at > through).then_some(&span[first..i]);
            }
            first = i + 1;
        } else if crate::review_intents::is_team_end(e) {
            let at = e.at.parse::<Stamp>().ok()?;
            return (at >= through).then_some(&span[first..i]);
        }
    }
    Some(&span[first..])
}

// Team events carry role IDs, not model turn IDs. Pair consecutive lifecycle
// edges in persisted order and require exactly one interval around the message.
fn interval(span: &[TeamEvent], id: &str, at: Stamp) -> Option<(Stamp, Option<Stamp>)> {
    let mut found = None;
    let mut active = None;
    let mut previous = None;
    for e in span.iter().filter(|e| {
        e.agent_id.as_deref() == Some(id)
            && matches!(
                e.kind.as_str(),
                "agent_started" | "agent_finished" | "agent_error"
            )
    }) {
        let time = e.at.parse::<Stamp>().ok()?;
        if previous.replace(time).is_some_and(|last| last > time) {
            return None;
        }
        if e.kind == "agent_started" {
            if active.replace(time).is_some() {
                return None;
            }
        } else {
            let start = active.take()?;
            if start <= at && at <= time {
                if e.kind != "agent_finished" || found.is_some() {
                    return None;
                }
                found = Some((start, Some(time)));
            }
        }
    }
    if let Some(start) = active.filter(|start| *start <= at) {
        return found.is_none().then_some((start, None));
    }
    found
}

pub(super) fn measure(
    team: &Team,
    span: &[TeamEvent],
    invite: &TunnelMessage,
    result: Option<&TunnelMessage>,
) -> Timing {
    recorded(team, span, invite, result).unwrap_or_default()
}

fn recorded(
    team: &Team,
    span: &[TeamEvent],
    invite: &TunnelMessage,
    result: Option<&TunnelMessage>,
) -> Option<Timing> {
    let sender = session(team, &invite.from)?;
    let helper = session(team, &invite.to)?;
    if invite.kind != "cowork_invite" || invite.session_id != sender || sender == helper {
        return None;
    }
    let sent = invite.at.parse::<Stamp>().ok()?;
    let admitted = invite
        .started_at
        .as_deref()
        .map(str::parse::<Stamp>)
        .transpose()
        .ok()?;
    let done = if let Some(r) = result {
        if r.kind != "cowork_result"
            || r.reply_to.as_ref() != Some(&invite.id)
            || r.seq <= invite.seq
            || r.session_id != helper
            || r.from != invite.to
            || r.to != invite.from
        {
            return None;
        }
        Some(r.at.parse::<Stamp>().ok()?)
    } else {
        None
    };
    let through = done.or(admitted).unwrap_or(sent);
    if through < sent || through > Utc::now() || admitted.is_some_and(|s| s < sent || s > through) {
        return None;
    }
    let span = dispatch(span, sent, through)?;
    // mark_started writes both timestamps in one TeamStore transaction.
    // An in-flight helper who reads its inbox has no separate start receipt.
    let start = admitted.filter(|_| {
        span.iter()
            .filter(|e| {
                e.kind == "agent_started"
                    && e.agent_id.as_ref() == Some(&invite.to)
                    && Some(&e.at) == invite.started_at.as_ref()
            })
            .count()
            == 1
    });
    let mut timing = Timing {
        start_ms: start.and_then(|s| elapsed(sent, s)),
        result_ms: done.and_then(|d| elapsed(sent, d)),
        ..Timing::default()
    };
    if let (Some(end), Some((_, Some(finish)))) = (done, interval(span, &invite.from, sent)) {
        timing.tail_ms = elapsed(finish.min(end), end);
        // A question can split the helper's work across multiple turns.
        // In that case the intervening gap is not evidence of parallel work.
        if let Some(s) =
            start.filter(|s| interval(span, &invite.to, end).is_some_and(|(begin, _)| begin == *s))
        {
            timing.overlap_ms = elapsed(s, finish.min(end).max(s));
        }
    }
    Some(timing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn at(ms: i64) -> String {
        Stamp::from_timestamp_millis(ms).unwrap().to_rfc3339()
    }

    fn event(id: &str, kind: &str, ms: i64) -> TeamEvent {
        TeamEvent {
            agent_id: (!id.is_empty()).then(|| id.to_owned()),
            edition_names: None,
            kind: kind.to_owned(),
            at: at(ms),
            message: String::new(),
        }
    }

    fn fixture() -> (Team, TunnelMessage, TunnelMessage) {
        let team = serde_json::from_value(json!({
            "id":"team","name":"test","status":"completed","goal":"review","created_at":at(0),
            "agents":[
                {"id":"a","name":"A","profile_id":"one","session_id":"alpha"},
                {"id":"b","name":"B","profile_id":"two","session_id":"beta"}
            ],
            "events":[
                event("", "started", 1),
                event("a","agent_started",10),
                event("b","agent_started",30),
                event("a","agent_finished",50),
                event("b","agent_finished",80),
                event("", "finished",100)
            ],
            "files":[],"handoffs":[],"checkpoints":[]
        }))
        .unwrap();
        let invite = serde_json::from_value(json!({
            "id":"i","seq":1,"kind":"cowork_invite","from":"a","to":"b","text":"check",
            "session_id":"alpha","task_id":"t","run_id":"r","turn_id":"u","expects_reply":true,
            "at":at(20),"started_at":at(30),"started_as":"co_work"
        }))
        .unwrap();
        let reply = serde_json::from_value(json!({
            "id":"r","seq":3,"kind":"cowork_result","from":"b","to":"a","text":"done",
            "session_id":"beta","task_id":"t2","run_id":"r2","turn_id":"u2","expects_reply":false,
            "at":at(70),"reply_to":"i"
        }))
        .unwrap();
        (team, invite, reply)
    }

    #[test]
    fn overlap_stops_at_the_inviting_turn_even_when_the_sender_restarts() {
        let (mut team, invite, reply) = fixture();
        team.events.insert(4, event("a", "agent_started", 55));
        team.events.insert(6, event("a", "agent_finished", 90));
        let timing = measure(&team, &team.events, &invite, Some(&reply));
        assert_eq!(
            timing,
            Timing {
                start_ms: Some(10),
                result_ms: Some(50),
                overlap_ms: Some(20),
                tail_ms: Some(20)
            }
        );
        // Finishing before admission means no overlap. Tail includes the
        // intervening admission delay, not just the helper's running time.
        team.events[3].at = at(25);
        team.events.swap(2, 3);
        let timing = measure(&team, &team.events, &invite, Some(&reply));
        assert_eq!((timing.overlap_ms, timing.tail_ms), (Some(0), Some(45)));
    }

    #[test]
    fn a_busy_helper_has_no_invented_start_and_a_pending_invite_has_no_result() {
        let (team, mut invite, mut reply) = fixture();
        let pending = measure(&team, &team.events, &invite, None);
        assert_eq!(
            pending,
            Timing {
                start_ms: Some(10),
                ..Timing::default()
            }
        );
        reply.at = at(43);
        let timely = measure(&team, &team.events, &invite, Some(&reply));
        assert_eq!((timely.overlap_ms, timely.tail_ms), (Some(13), Some(0)));
        invite.started_at = None;
        invite.started_as = None;
        let busy = measure(&team, &team.events, &invite, Some(&reply));
        assert_eq!(
            busy,
            Timing {
                result_ms: Some(23),
                tail_ms: Some(0),
                ..Timing::default()
            }
        );
    }

    #[test]
    fn broken_identity_time_and_dispatch_boundaries_do_not_cross_join_turns() {
        let (mut team, invite, mut reply) = fixture();
        reply.at = at(29);
        assert_eq!(
            measure(&team, &team.events, &invite, Some(&reply)),
            Timing::default()
        );
        reply.at = at(70);
        reply.session_id = "another".into();
        assert_eq!(
            measure(&team, &team.events, &invite, Some(&reply)),
            Timing::default()
        );
        reply.session_id = "beta".into();
        team.events.insert(3, event("", "started", 35));
        assert_eq!(
            measure(&team, &team.events, &invite, Some(&reply)),
            Timing::default()
        );
        team.events[3] = event("a", "agent_started", 35);
        let timing = measure(&team, &team.events, &invite, Some(&reply));
        assert_eq!((timing.overlap_ms, timing.tail_ms), (None, None));
        team.events[3] = event("b", "agent_finished", 35);
        team.events.insert(5, event("b", "agent_started", 60));
        let resumed = measure(&team, &team.events, &invite, Some(&reply));
        assert_eq!(resumed.result_ms, Some(50));
        assert_eq!(resumed.overlap_ms, None);
    }
}
