//! A worker's model-facing assignment. Durable team records keep their full audit metadata.
use super::{Team, TeamAgent, TeamMessage};
use crate::model_evidence;
use serde_json::{json, Value};

mod recall;
pub use recall::{chat_memory_query, worker_memory_query};
pub(super) use recall::{consultation_memory_query, cowork_memory_query};

pub(crate) const WORKER_GUIDANCE: &str = "Use this brief. Later instructions take precedence. A text_ref names a brief field; summary_from names the source delivery. Use your own browser session and edit your owned paths. Coordinate via agent_tunnel. Once you have your findings, send the handoff and return them in this turn. Replies arrive automatically. A downstream owner's primary assignment starts after you finish. Return findings, sources and delivered paths in the user's language; honor requested artifact formats.";

pub(crate) fn assignment(team: &Team, agent: &TeamAgent) -> Value {
    let mut packet = json!({
        "type": "aris.brief", "agent_id": agent.id, "name": agent.name,
        "role": agent.role, "goal": team.goal,
    });
    let assignment_key = if agent.prompt == team.goal {
        packet["assignment_ref"] = json!("goal");
        "goal"
    } else {
        packet["assignment"] = json!(agent.prompt);
        "assignment"
    };
    if !agent.files.is_empty() {
        packet["owned_output_files"] = json!(agent.files);
    }
    // source_deliveries may also contain indirect ancestors. Freeze the
    // worker's direct edges before the roster can be edited.
    if !agent.depends_on.is_empty() {
        packet["depends_on"] = json!(agent.depends_on);
    }
    // Only this dispatch's first primary turn gets the targeted revision brief.
    // Keep it out of user messages and of subsequent ordinary conversations.
    if let Some(refresh) = team
        .events
        .iter()
        .rev()
        .take_while(|e| e.kind != "started")
        .find(|e| {
            e.agent_id.as_ref() == Some(&agent.id)
                && matches!(e.kind.as_str(), "dependency_refresh" | "agent_finished")
        })
        .filter(|e| e.kind == "dependency_refresh")
    {
        packet["dependency_refresh"] = json!(refresh.message);
    }
    let shared: Vec<_> = team
        .files
        .iter()
        .filter(|path| !agent.files.contains(path))
        .collect();
    if !shared.is_empty() {
        packet["other_shared_files"] = json!(shared);
    }
    let peers: Vec<_> = team
        .agents
        .iter()
        .filter(|peer| {
            peer.id != agent.id
                && super::selected_for_run(team, peer)
                && team
                    .admin
                    .as_ref()
                    .is_none_or(|admin| peer.session_id != admin.session_id)
                && (agent.delivery.is_some() || peer.subagent_id.is_some())
        })
        .map(|peer| {
            let mut entry = json!({"agent_id":peer.id, "name":peer.name, "role":peer.role});
            if !peer.depends_on.is_empty() {
                entry["depends_on"] = json!(peer.depends_on);
            }
            entry
        })
        .collect();
    if !peers.is_empty() {
        packet["available_peers"] = Value::Array(peers);
    }
    let mut current = None;
    let instructions: Vec<_> = active_instructions(team, agent)
        .map(|m| {
            current = Some(m);
            let source = m.source.as_deref().unwrap_or(if team.admin.is_some() {
                "unknown"
            } else {
                "user"
            });
            let mut row = json!({"id": m.id, "source": source, "at": m.at});
            if let Some(target) = &m.agent_id {
                row["to"] = json!(target);
            }
            if m.text == agent.prompt {
                row["text_ref"] = json!(assignment_key);
            } else if m.text == team.goal {
                row["text_ref"] = json!("goal");
            } else {
                row["text"] = json!(m.text);
            }
            row
        })
        .collect();
    if let Some(kind) = directed_category(agent, current) {
        packet["assignment_category"] = json!(kind);
    }
    if !instructions.is_empty() {
        packet["instructions"] = Value::Array(instructions);
    }
    packet
}

// A newer broadcast supersedes old targeted instructions but must not
// classify every lane as having the same job. Peer output stays out too.
fn directed_category(agent: &TeamAgent, current: Option<&TeamMessage>) -> Option<&'static str> {
    let message = current?;
    (message.agent_id.as_deref() == Some(&agent.id)
        && matches!(message.source.as_deref(), Some("admin" | "user")))
    .then(|| model_evidence::assignment_category(&agent.role, &agent.prompt, Some(&message.text)))
}

pub(super) fn worker_category(team: &Team, agent: &TeamAgent) -> &'static str {
    directed_category(agent, active_instructions(team, agent).next_back())
        .unwrap_or_else(|| model_evidence::category(&agent.role, &agent.prompt))
}

/// The brief and recall must agree on which instructions were actually dispatched.
fn active_instructions<'a>(
    team: &'a Team,
    agent: &'a TeamAgent,
) -> impl DoubleEndedIterator<Item = &'a TeamMessage> {
    // Keep the discussion in the original chat, without replaying its actions
    // (such as accepting an answer) on a later edit or dependency refresh.
    let settled: std::collections::HashSet<String> = team
        .events
        .iter()
        .filter(|e| {
            matches!(
                e.kind.as_str(),
                "consultation_preserved" | "proposal_followup"
            ) && e.agent_id.as_ref() == Some(&agent.id)
        })
        .filter_map(|e| {
            // A dedicated proposal consultation builds its own single-use
            // brief. Even an interrupted request must stay out of normal runs.
            if e.kind == "proposal_followup" {
                return Some(e.message.clone());
            }
            let proof = serde_json::from_str::<Value>(&e.message).ok()?;
            if proof["session_id"] != agent.session_id {
                return None;
            }
            proof["message_id"].as_str().map(str::to_owned)
        })
        .collect();
    let retired = super::edition_revision::retired(team, &agent.id);
    team.messages.iter().filter(move |m| {
        !m.queued
            && m.agent_id.as_deref().is_none_or(|id| id == agent.id)
            && !settled.contains(&m.id)
            && !retired.contains(m.id.as_str())
    })
}

#[test]
fn forecast_and_frozen_brief_share_only_the_latest_active_directive() {
    use super::tests::{agent, team};
    let mut worker = agent("worker", &[], &[]);
    worker.role = "调研员".into();
    worker.prompt = "搜集资料".into();
    let mut t = team(vec![worker.clone()]);
    t.goal = "修复网关".into();
    let message = |id, to: Option<&str>, text: &str, queued| {
        serde_json::from_value(json!({
            "id": id, "agent_id":to, "source":"admin", "text":text,
            "at":"now", "queued":queued
        }))
        .unwrap()
    };
    t.messages = vec![
        message("old", Some("worker"), "校对文案", false),
        message("now", Some("worker"), &t.goal, false),
        message("other", Some("peer"), "剪辑视频", false),
        message("next", Some("worker"), "审查代码", true),
    ];
    let job = assignment(&t, &worker);
    assert_eq!(job["instructions"][1]["text_ref"], "goal");
    assert_eq!(job["assignment_category"], "coding");
    assert_eq!(worker_category(&t, &worker), "coding");
    t.messages[3].queued = false;
    assert_eq!(worker_category(&t, &worker), "review");
    assert_eq!(assignment(&t, &worker)["assignment_category"], "review");
    t.messages.push(message("all", None, "汇总文案", false));
    assert_eq!(worker_category(&t, &worker), "research");
    assert!(assignment(&t, &worker).get("assignment_category").is_none());
}

/// A handoff often repeats the sender's entire published answer. Reference it
/// only when this exact content is also available in the recipient's packet.
pub(crate) fn add_handoffs(
    packet: &mut Value,
    team: &Team,
    recipient: &str,
    has_source_text: impl Fn(&str, &str) -> bool,
) {
    let rows: Vec<_> = team
        .handoffs
        .iter()
        .filter(|h| h.to == recipient)
        .map(|h| {
            let mut row =
                json!({"id": h.id, "from": h.from, "at": h.at, "instruction": h.instruction});
            if !h.summary.is_empty() {
                if has_source_text(&h.from, &h.summary) {
                    row["summary_from"] = json!(h.from);
                } else {
                    row["summary"] = json!(h.summary);
                }
            }
            row
        })
        .collect();
    if !rows.is_empty() {
        packet["handoffs"] = Value::Array(rows);
    }
}

pub(crate) fn worker_prompt(team: &Team, agent: &TeamAgent) -> String {
    let mut packet = assignment(team, agent);
    let dependencies: Vec<_> = team
        .agents
        .iter()
        .filter(|source| agent.depends_on.contains(&source.id))
        .collect();
    add_handoffs(&mut packet, team, &agent.id, |id, text| {
        dependencies
            .iter()
            .any(|src| src.id == id && src.output == text)
    });
    if !dependencies.is_empty() {
        packet["source_deliveries"] = Value::Array(dependencies.iter().map(|source| {
            json!({"agent_id": source.id, "name": source.name, "profile_id": source.profile_id, "text": source.output})
        }).collect());
    }
    format!("{WORKER_GUIDANCE}\n{packet}")
}

pub(super) fn cowork_prompt(agent: &TeamAgent, invitations: &[String], idle_only: bool) -> String {
    let mut packet = json!({"type":"aris.brief","agent_id":agent.id,"invitations":invitations});
    if idle_only {
        packet["read_only"] = json!(true);
        return format!("Temporary read-only assistance. Inspect the invitation, accept_work, perform the independent check and complete_work with the result and sources, or decline_work if missing inputs or other actions are required. Use agent_tunnel with the exact tunnel_id and reply_to invitation ID. Return after delivery. Your primary assignment and output files come later.\n{packet}");
    }
    if !agent.files.is_empty() {
        packet["owned_output_files"] = json!(agent.files);
    }
    format!("Handle the listed peer requests in your lane. Read the transcript. Answer a question with send and reply_to set to the question ID. For a co-work invitation, accept and perform the contribution, then complete_work or decline_work with its invitation ID. Ask for missing inputs with resume_on_reply when needed. Return after delivering your reply. Your primary assignment starts separately.\n{packet}")
}
