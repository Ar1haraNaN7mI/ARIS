//! Reverse lookup of verified project_results reads, independent of memory
//! citations and of whether the receiving turn produced a final answer.
use super::*;
use crate::{projects, Session, SessionEvent};
use chrono::{DateTime, Utc};
use std::{collections::HashMap, path::Path};

#[cfg(test)]
mod tests;

const CHANGED: &str = "原作者或交付已变化，请刷新团队后再查看。";

#[derive(Serialize)]
struct Owner {
    kind: &'static str,
    id: String,
    title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent_name: Option<String>,
}

fn label(name: &str, fallback: &str) -> String {
    let name = name.trim();
    if !name.is_empty() && !name.chars().any(char::is_control) && shareable(name) {
        name.to_owned()
    } else {
        fallback.to_owned()
    }
}

// Reserve archived, foreign and ambiguous memberships too. A worker must
// never become a stand-alone chat when its team cannot be identified.
fn roster(runtime: &Runtime) -> Result<(HashMap<String, Option<Owner>>, bool)> {
    let mut owners = HashMap::new();
    let mut ambiguous = false;
    let partial = projects::visit_teams(&runtime.workspace_outer, |team| {
        let members = || team.agents.iter().chain(&team.admin);
        let foreign = members().any(|a| {
            crate::harness::foreign_team_session(
                &runtime.sessions,
                &runtime.workspace_root,
                &a.session_id,
            )
        });
        let admin = team.admin.as_ref().map(|a| &a.session_id);
        let separate = team
            .admin
            .as_ref()
            .filter(|a| !team.agents.iter().any(|m| m.session_id == a.session_id));
        let mut ids = HashSet::new();
        let duplicate = team
            .agents
            .iter()
            .filter_map(|a| a.id.as_ref())
            .any(|id| !ids.insert(id));
        ambiguous |= duplicate;
        for actor in team.agents.iter().chain(separate) {
            let sid = &actor.session_id;
            if sid.is_empty() {
                continue;
            }
            let controller = admin == Some(sid);
            let owner = if foreign || duplicate || team.archived || team.status == "archived" {
                None
            } else if !controller
                && actor
                    .id
                    .as_deref()
                    .is_none_or(|id| label(id, "").is_empty())
            {
                ambiguous = true;
                None
            } else {
                Some(Owner {
                    kind: "team",
                    id: team.id.clone(),
                    title: label(&team.name, "协作会话"),
                    agent_id: if controller { None } else { actor.id.clone() },
                    agent_name: Some(if controller {
                        "Admin".into()
                    } else {
                        label(actor.name.as_deref().unwrap_or_default(), "智能体")
                    }),
                })
            };
            if owners.insert(sid.clone(), owner).is_some() {
                owners.insert(sid.clone(), None);
                ambiguous = true;
            }
        }
    })?;
    Ok((owners, partial || ambiguous))
}

fn publisher(
    runtime: &Runtime,
    team_id: &str,
    agent_id: &str,
    session_id: &str,
    run_id: &str,
) -> Result<Publication> {
    ensure!(enabled(runtime), "项目成果读取已关闭");
    ensure!(
        uuid::Uuid::parse_str(team_id).is_ok() && !run_id.trim().is_empty(),
        CHANGED
    );
    let team = runtime
        .teams
        .read(team_id)
        .map_err(|_| anyhow::anyhow!(CHANGED))?;
    let mut matches =
        admin_workers(&team).filter(|a| a.id == agent_id || a.session_id == session_id);
    let agent = matches.next().context(CHANGED)?;
    ensure!(
        team.id == team_id
            && matches.next().is_none()
            && agent.id == agent_id
            && agent.session_id == session_id
            && agent.run_id.as_deref() == Some(run_id),
        CHANGED
    );
    let latest = publication(runtime, &team, agent, false).context(CHANGED)?;
    ensure!(
        latest.source.agent_id == agent_id
            && latest.source.session_id == session_id
            && latest.source.run_id.as_deref() == Some(run_id),
        CHANGED
    );
    Ok(latest)
}

struct Round {
    turn: String,
    reads: Vec<(Value, DateTime<Utc>)>,
    uncertain: bool,
}

// No filesystem or ledger work while holding a live session read guard.
// ModelReceipt is local provenance: forks copy tool calls and results, but
// never the model attempts which produced them.
fn collect(chat: &Session, team_id: &str, source: &DeliverySource, stage: &str) -> Vec<Round> {
    let mut seen = HashSet::new();
    let mut repeated = HashSet::new();
    for (turn, _) in comparison::turns(&chat.events) {
        if !seen.insert(turn) {
            repeated.insert(turn);
        }
    }
    let mut rounds = Vec::new();
    // /compact may preserve a tool pair while dropping its turn boundary.
    // Report the gap without attributing the orphan to the next round.
    if chat.events.iter().take_while(|event| !matches!(event, SessionEvent::TurnStart { .. }))
        .any(|event| matches!(event, SessionEvent::ToolCall { name, arguments, .. }
            if action(name, arguments) == Some("read") &&
                arguments["result_id"].as_str().and_then(|id| id.split_once('.')).is_some_and(|(id, _)| id == team_id))) {
        rounds.push(Round { turn: String::new(), reads: Vec::new(), uncertain: true });
    }
    for (turn, events) in comparison::turns(&chat.events) {
        let mut ids = HashSet::new();
        let mut reads = Vec::new();
        let mut uncertain = false;
        for event in events {
            let SessionEvent::ToolCall {
                name, arguments, ..
            } = event
            else {
                continue;
            };
            if action(name, arguments) != Some("read") {
                continue;
            }
            let Some(id) = arguments["result_id"].as_str() else {
                continue;
            };
            if id.split_once('.').is_none_or(|(team, _)| team != team_id) || !ids.insert(id) {
                continue;
            }
            match comparison::receipt(events, id) {
                Ok(Some((value, at))) => {
                    let author = &value["result"];
                    if result_team(id).is_err()
                        || author["team_id"] != team_id
                        || author["agent_id"].as_str().is_none()
                        || author["session_id"].as_str().is_none()
                    {
                        uncertain = true;
                    } else if author["agent_id"] == source.agent_id
                        && author["session_id"] == source.session_id
                    {
                        reads.push((value, at));
                    }
                }
                Ok(None) => {} // failed calls never delivered a result
                Err(_) => uncertain = true,
            }
        }
        if reads.is_empty() && !uncertain {
            continue;
        }
        let native = comparison::native(events, turn, stage);
        if !native && rounds.is_empty() {
            continue;
        }
        uncertain |= !native || turn.trim().is_empty() || repeated.contains(turn);
        rounds.push(Round {
            turn: turn.into(),
            reads,
            uncertain,
        });
    }
    rounds
}

#[derive(Serialize)]
struct Reader {
    #[serde(flatten)]
    owner: Owner,
    session_id: String,
    turn_id: String,
    result_id: String,
    at: DateTime<Utc>,
    current: bool,
    reads: usize,
}

// The same immutable document can occur in many sessions. Cache only the
// fingerprint of a fully verified payload, never trust a result ID alone.
fn version(
    runtime: &Runtime,
    team_id: &str,
    source: &Publication,
    value: &Value,
    checked: &mut HashMap<[u8; 32], bool>,
) -> Option<bool> {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, value).ok()?;
    let digest = hash.finalize().into();
    if let Some(&current) = checked.get(&digest) {
        return Some(current);
    }
    if !comparison::verify(runtime, value, team_id).ok()? {
        return None;
    }
    let meta = &value["result"];
    let current = meta["turn_id"] == source.source.turn_id;
    if current {
        // Team and role labels contribute to result_id. Reconstruct the
        // current publication under the names in effect when it was read.
        let expected = publication_meta(
            runtime,
            team_id,
            meta["team_name"].as_str()?,
            meta["agent_name"].as_str()?,
            &source.source,
            source.meta["saved_at"].as_str()?,
        )?;
        if &expected != meta {
            return None;
        }
    }
    checked.insert(digest, current);
    Some(current)
}

/// One row per receiving session, counting distinct verified reading turns.
/// A later uncertain read suppresses the stale row until fresh evidence arrives.
pub fn readers(
    runtime: &Runtime,
    team_id: &str,
    agent_id: &str,
    session_id: &str,
    run_id: &str,
) -> Result<Value> {
    let source = publisher(runtime, team_id, agent_id, session_id, run_id)?;
    let (mut owners, mut incomplete) = roster(runtime)?;
    let mut checked = HashMap::new();
    let mut readers = Vec::new();
    for sid in runtime.sessions.try_list_ids()? {
        if sid == session_id {
            continue;
        }
        let owner = match owners.remove(&sid) {
            Some(None) => continue,
            Some(Some(team)) => Some(team),
            None => None,
        };
        let stage = match &owner {
            None => "chat",
            Some(team) if team.agent_id.is_none() => "admin",
            Some(_) => "worker",
        };
        let candidate = runtime.sessions.result_reader(
            &sid,
            team_id,
            |cwd| {
                projects::in_project(cwd, &runtime.workspace_root)
                    || (owner.is_some() && !cwd.is_some_and(|p| Path::new(p).is_absolute()))
            },
            |chat| {
                (
                    chat.name.clone(),
                    collect(chat, team_id, &source.source, stage),
                )
            },
        );
        let (name, rounds) = match candidate {
            Ok(Some(value)) => value,
            Ok(None) => continue,
            Err(_) => {
                incomplete = true;
                continue;
            }
        };
        if rounds.is_empty() {
            continue;
        }
        if owner.is_none() && runtime.tasks.is_team_session(&sid) {
            incomplete = true;
            continue;
        }
        let mut reads = 0;
        let mut latest = None;
        for round in rounds {
            let mut uncertain = round.uncertain;
            let mut last = None;
            for (document, at) in round.reads {
                if let Some(current) = version(runtime, team_id, &source, &document, &mut checked) {
                    let id = document["result"]["result_id"]
                        .as_str()
                        .expect("checked result ID");
                    if last.as_ref().is_none_or(|(stamp, _, _)| at >= *stamp) {
                        last = Some((at, id.to_owned(), current));
                    }
                } else {
                    uncertain = true;
                }
            }
            if uncertain {
                incomplete = true;
                latest = None;
            } else if let Some(hit) = last {
                reads += 1;
                latest = Some((round.turn, hit));
            }
        }
        if let Some((turn_id, (at, result_id, current))) = latest {
            let owner = owner.unwrap_or_else(|| Owner {
                kind: "chat",
                id: sid.clone(),
                title: label(name.as_deref().unwrap_or_default(), "普通聊天"),
                agent_id: None,
                agent_name: None,
            });
            readers.push(Reader {
                owner,
                session_id: sid,
                turn_id,
                result_id,
                at,
                current,
                reads,
            });
        }
    }
    readers.sort_by(|a, b| {
        b.at.cmp(&a.at)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    let fresh = publisher(runtime, team_id, agent_id, session_id, run_id)?;
    ensure!(fresh.meta == source.meta && enabled(runtime), CHANGED);
    Ok(
        json!({"workspace":runtime.workspace_root,"publisher":source.meta,"run_id":run_id,
        "incomplete":incomplete,"readers":readers}),
    )
}
