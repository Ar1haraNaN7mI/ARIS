//! Evidence for the local delivery checklist stays with this review. No
//! additional model call, shared memory entry, file edit or agent wakeup.
mod discussions;
pub(super) mod figures;
#[cfg(test)]
mod tests;

use super::{Evidence, Subject};
use crate::{
    harness::{admin_workers, Team, TeamEvent},
    project_results,
    synthesis::{self, DeliveryKind, DeliverySource, ReviewTurn},
    Runtime,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Scope {
    authors: Vec<Author>,
    discussions: Vec<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) fix_rechecks: Vec<Value>,
}

impl Scope {
    pub(super) fn publication_turn(&self, agent_id: &str) -> Option<&ReviewTurn> {
        let mut matches = self.authors.iter().filter(|a| a.id == agent_id);
        let turn = matches.next()?.turn.as_ref()?;
        matches.next().is_none().then_some(turn)
    }

    pub(super) fn figure_prefix(&self, name: &str) -> String {
        if self.authors.len() > 1 && project_results::shareable(name) {
            format!("{name} · ")
        } else {
            String::new()
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Author {
    id: String,
    turn: Option<ReviewTurn>,
    request: Option<String>,
    resumed: bool,
}

pub(super) fn capture(
    runtime: &Runtime,
    team: &Team,
    prior: &[TeamEvent],
    span: &[TeamEvent],
    facts: &BTreeMap<String, Value>,
    in_round: impl Fn(&str) -> bool,
) -> Option<Scope> {
    let mut authors = Vec::new();
    for agent in admin_workers(team) {
        let owns = |e: &&TeamEvent| e.agent_id.as_ref() == Some(&agent.id);
        let request = span
            .iter()
            .rev()
            .filter(owns)
            .find(|e| e.kind == "edition_revision");
        let finished = facts
            .get(&format!("lane/{}", agent.id))
            .is_some_and(|lane| lane["completed_in_run"] == true)
            && agent.status == "completed";
        if request.is_none() && (!finished || agent.delivery == Some(DeliveryKind::Supporting)) {
            continue;
        }
        // A resumed worker can finish a request sent before an interruption.
        // Never report that earlier request unless this turn proves receipt.
        let resumed = request.is_none();
        let request = request.or_else(|| {
            prior
                .iter()
                .rev()
                .filter(owns)
                .find(|e| {
                    e.kind == "edition_revision"
                        || (e.kind == "agent_finished" && e.message.ends_with(": completed"))
                })
                .filter(|e| e.kind == "edition_revision")
        });
        let published = match agent.delivery {
            Some(DeliveryKind::Final) => facts.get("delivery").is_some_and(|d| {
                d["scope"] == "published_in_run" && d["owner"] == agent.id && d["stale"] == false
            }),
            Some(DeliveryKind::Independent) => true,
            None => !team.agents.iter().any(|a| a.depends_on.contains(&agent.id)),
            Some(DeliveryKind::Supporting) => false,
        };
        if !published && (resumed || request.is_none()) {
            continue;
        }
        let turn = if published && finished && project_results::enabled(runtime) {
            synthesis::review_turn(runtime, team, agent)
                .ok()
                .flatten()
                .filter(|t| in_round(&t.at))
        } else {
            None
        };
        if turn.is_some() || (!resumed && request.is_some()) {
            authors.push(Author {
                id: agent.id.clone(),
                turn,
                request: request.map(|e| e.message.clone()),
                resumed,
            });
        }
    }
    let fix_rechecks = super::repairs::capture(runtime, team, span, &in_round);
    let discussions = discussions::inspect(team, in_round);
    (!authors.is_empty() || !discussions.is_empty() || !fix_rechecks.is_empty()).then_some(Scope {
        authors,
        discussions,
        fix_rechecks,
    })
}

fn revision(
    runtime: &Runtime,
    team: &Team,
    author: &Author,
    agent: &crate::harness::TeamAgent,
    turn: Option<&str>,
) -> Option<Value> {
    let request = author.request.as_deref()?;
    let mut row = json!({"agent_id":agent.id,"session_id":agent.session_id,"request_id":request,
        "delivered_turn":turn,"result_id":null,"published_turn":null,
        "state":if agent.status=="completed" {"unavailable"} else {"undelivered"},"entries":[]});
    let pair = turn.and_then(|id| {
        project_results::revision_pair(runtime, &team.id, &agent.id, &agent.session_id, request, id)
            .ok()
    });
    let Some(pair) = pair else {
        return (!author.resumed).then_some(row);
    };
    if let Ok(index) = project_results::revision_index(&pair) {
        row["state"] = json!("checked");
        row["result_id"] = pair["plan"]["result_id"].clone();
        row["published_turn"] = pair["plan"]["published_turn"].clone();
        // Keep only locations. The original notes and any quoted passages
        // are read through the access-checked edition dialog on demand.
        row["entries"] = Value::Array(index["entries"].as_array()?.iter().map(|e| {
            let path = e["path"].as_str().filter(|s| project_results::shareable(s));
            json!({"number":e["number"],"state":e["state"],"path":path,"line":e["line"],"side":e["side"]})
        }).collect());
    }
    Some(row)
}

#[derive(Default)]
struct Report {
    documents: usize,
    skipped_files: usize,
    figures: Vec<Value>,
    revisions: Vec<Value>,
}

impl Report {
    fn publication(&mut self, source: &DeliverySource, files: &[String], prefix: &str) {
        let mut docs = vec![];
        let add = |path: &str, text: &str| {
            if !text.trim().is_empty()
                && project_results::shareable(path)
                && project_results::shareable(text)
            {
                Some(format!("{prefix}{path}"))
            } else {
                None
            }
        };
        self.skipped_files += files
            .iter()
            .filter(|path| !source.artifacts.iter().any(|a| a.path == **path))
            .count();
        if source.artifacts.is_empty() {
            // An editorial appendix can repeat old values as examples.
            let body = project_results::revision_body(&source.text).0;
            if let Some(path) = add("正文", body) {
                docs.push((path, body));
            }
        } else {
            for file in &source.artifacts {
                if let Some(path) = add(&file.path, &file.text) {
                    docs.push((path, file.text.as_str()));
                } else {
                    self.skipped_files += 1;
                }
            }
        }
        self.documents += docs.len();
        // Independently published reports need not describe the same market,
        // time period or product. Only compare files from one publication.
        let mut findings = figures::inspect(
            &docs
                .iter()
                .map(|(p, t)| (p.as_str(), *t))
                .collect::<Vec<_>>(),
        );
        for finding in &mut findings {
            finding["agent_id"] = json!(source.agent_id);
            finding["turn_id"] = json!(source.turn_id);
        }
        self.figures.extend(findings);
    }
}

// Older reports predate explicit author IDs. Recover those IDs only when
// the complete sequence is reproducible from the frozen publications.
pub(super) fn attributed_figures(
    runtime: &Runtime,
    sub: &Subject,
    input: &Evidence,
    audit: &Value,
) -> Option<Vec<Value>> {
    let rows = audit["figures"].as_array()?;
    if rows
        .iter()
        .all(|r| r["agent_id"].is_string() && r["turn_id"].is_string())
    {
        return Some(rows.clone());
    }
    let mut fresh = inspect(runtime, sub, input, input.audit.as_ref()?)?;
    let restored = fresh["figures"].take();
    let mut legacy = restored.clone();
    for row in legacy.as_array_mut()? {
        row.as_object_mut()?.remove("agent_id");
        row.as_object_mut()?.remove("turn_id");
    }
    (legacy == audit["figures"]).then(|| restored.as_array().unwrap().clone())
}

pub(super) fn still_unanswered(team: &Team) -> Vec<Value> {
    discussions::inspect(team, |_| true)
}

pub(super) fn inspect(
    runtime: &Runtime,
    subject: &Subject,
    input: &Evidence,
    scope: &Scope,
) -> Option<Value> {
    let team = input.team.as_ref()?;
    if subject.subject_kind != "team" || team.id != subject.subject_id {
        return None;
    }
    let mut report = Report::default();
    for author in &scope.authors {
        let mut matches = admin_workers(team).filter(|a| a.id == author.id);
        let Some(agent) = matches.next() else {
            continue;
        };
        if matches.next().is_some() || agent.session_id.is_empty() {
            continue;
        }
        let source = author
            .turn
            .as_ref()
            .filter(|_| {
                project_results::enabled(runtime)
                    && runtime.session_id_in_project(&agent.session_id)
            })
            .and_then(|t| t.publication(runtime, team, agent).ok());
        if let Some(r) = revision(
            runtime,
            team,
            author,
            agent,
            source.as_ref().map(|s| s.turn_id.as_str()),
        ) {
            report.revisions.push(r);
        }
        if let Some(source) = source {
            let prefix = scope.figure_prefix(&agent.name);
            report.publication(&source, &agent.files, &prefix);
        } else if author.turn.is_some() {
            report.skipped_files += agent.files.len();
        }
    }
    if report.documents == 0
        && report.skipped_files == 0
        && scope.discussions.is_empty()
        && report.revisions.is_empty()
    {
        return None;
    }
    Some(
        json!({"version":1,"documents":report.documents,"skipped_files":report.skipped_files,
        "figures":report.figures,"discussions":scope.discussions,"revisions":report.revisions}),
    )
}
