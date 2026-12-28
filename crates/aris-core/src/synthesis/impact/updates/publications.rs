//! Publication evidence is independent of the reader's last chat and of the
//! live file on disk. The list contains identities and deltas, never prose.
use super::super::{memory, preview_with, Impact};
use crate::{
    harness::{admin_workers, Team, TeamAgent},
    project_memory::{impact::ImpactRow, InboxNote, MemoryReference},
    synthesis::{self, DeliverySource, Snapshot},
    Runtime, TaskState,
};
use anyhow::{ensure, Context, Result};
use aris_protocol::RunState;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::BufReader,
};

#[cfg(test)]
mod tests;

const STALE: &str = "记忆版本或交付回执已变化，请刷新更新中心。";

#[derive(Debug, Serialize)]
pub struct Publication {
    pub team_id: String,
    pub name: String,
    pub archived: bool,
    pub agent_id: String,
    pub agent_name: String,
    pub session_id: String,
    pub note_id: String,
    pub version: u64,
    pub updated_at: DateTime<Utc>,
    pub relation: String,
    pub turn_id: String,
    pub at: String,
    pub files: Vec<String>,
    pub status: String,
    pub previous: Option<Previous>,
    pub revision: String,
}

#[derive(Debug, Serialize)]
pub struct Previous {
    pub version: u64,
    pub turn_id: String,
    pub at: String,
    pub text_changed: bool,
    pub changed_files: Vec<String>,
    pub added_files: Vec<String>,
    pub removed_files: Vec<String>,
}

// Ignore upstream bodies and tunnel records even on the detail path.
#[derive(Deserialize)]
struct Earlier {
    team_id: String,
    owner: DeliverySource,
    at: String,
    #[serde(default)]
    memory_references: Vec<MemoryReference>,
}

fn files(source: &DeliverySource) -> BTreeMap<&str, &str> {
    source
        .artifacts
        .iter()
        .map(|a| (a.path.as_str(), a.sha256.as_str()))
        .collect()
}

impl Earlier {
    fn difference(&self, version: u64, now: &DeliverySource) -> Previous {
        let mut before = files(&self.owner);
        let mut diff = Previous {
            version,
            turn_id: self.owner.turn_id.clone(),
            at: self.at.clone(),
            text_changed: self.owner.text != now.text,
            changed_files: vec![],
            added_files: vec![],
            removed_files: vec![],
        };
        for (path, sha) in files(now) {
            match before.remove(path) {
                None => diff.added_files.push(path.into()),
                Some(old) if old != sha => diff.changed_files.push(path.into()),
                _ => {}
            }
        }
        diff.removed_files = before.into_keys().map(str::to_owned).collect();
        diff
    }
}

// Hash a publication once per turn even when several notes are referenced.
// The digest covers the actual local answer, its frozen artifacts and trace.
fn digest(value: &impl Serialize) -> String {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, value).expect("serializable publication metadata");
    format!("{:x}", hash.finalize())
}

struct Latest<'a> {
    team: &'a Team,
    agent: &'a TeamAgent,
    snapshot: &'a Snapshot,
    status: &'a str,
    digest: String,
}

impl Latest<'_> {
    fn earlier(&self, rt: &Runtime, turn: &str) -> Result<Earlier> {
        let agent = self.agent;
        let root = synthesis::directory(&rt.workspace_outer, &self.team.id)?;
        let path = root.join(synthesis::publication_name(&agent.id, turn));
        ensure!(
            fs::symlink_metadata(&path)?.is_file()
                && root
                    .canonicalize()?
                    .starts_with(rt.workspace_outer.canonicalize()?),
            STALE
        );
        let old: Earlier = serde_json::from_reader(BufReader::new(fs::File::open(path)?))?;
        let owner = &old.owner;
        ensure!(
            old.team_id == self.team.id
                && owner.agent_id == agent.id
                && owner.session_id == agent.session_id
                && owner.turn_id == turn
                && owner.turn_id != self.snapshot.owner.turn_id
                && owner.run_id != agent.run_id
                && !owner.event_id.is_empty()
                && !owner.text.trim().is_empty()
                && old.at.parse::<DateTime<Utc>>()? <= self.snapshot.at.parse::<DateTime<Utc>>()?,
            STALE
        );
        let task = rt
            .tasks
            .task(owner.task_id.as_deref().context(STALE)?)
            .context(STALE)?;
        let run = rt
            .tasks
            .run(owner.run_id.as_deref().context(STALE)?)
            .context(STALE)?;
        ensure!(
            task.state == TaskState::Completed
                && run.state == RunState::Completed
                && run.task_id == task.id
                && rt.task_in_project(&task)
                && task.session_id.as_ref() == Some(&agent.session_id)
                && task
                    .owner
                    .as_ref()
                    .is_some_and(|o| o.team_id == self.team.id
                        && o.agent_id == agent.id
                        && Some(&o.subagent_id) == agent.subagent_id.as_ref()),
            STALE
        );
        // The role's *current* file contract may have added or retired paths.
        // Check the original write receipts rather than applying today's list.
        let mut paths = HashSet::new();
        ensure!(
            owner.artifacts.iter().all(|f| !f.path.trim().is_empty()
                && paths.insert(&f.path)
                && !f.event_id.is_empty()
                && f.size_bytes == f.text.len()
                && synthesis::hash(f.text.as_bytes()) == f.sha256
                && (f.reused || (f.task_id == owner.task_id && f.run_id == owner.run_id))),
            STALE
        );
        Ok(old)
    }

    fn publication(
        &self,
        note: &InboxNote,
        relation: &str,
        old: Option<(Previous, &str)>,
    ) -> Publication {
        let now = &self.snapshot.owner;
        let revision = digest(&(
            "publication-v1",
            &self.digest,
            &note.id,
            note.version,
            note.updated_at,
            relation,
            old.as_ref().map(|(p, d)| (p.version, *d)),
        ));
        Publication {
            team_id: self.team.id.clone(),
            name: self.team.name.clone(),
            archived: self.team.archived,
            agent_id: self.agent.id.clone(),
            agent_name: self.agent.name.clone(),
            session_id: self.agent.session_id.clone(),
            note_id: note.id.clone(),
            version: note.version,
            updated_at: note.updated_at,
            relation: relation.into(),
            turn_id: now.turn_id.clone(),
            at: self.snapshot.at.clone(),
            files: now.artifacts.iter().map(|f| f.path.clone()).collect(),
            status: self.status.into(),
            previous: old.map(|(diff, _)| diff),
            revision,
        }
    }
}

type Prior<'a> = (&'a str, &'a ImpactRow);

fn visit(
    rt: &Runtime,
    team: &Team,
    preview: &Impact,
    snapshots: &HashMap<&str, Snapshot>,
    notes: &[InboxNote],
    prior: &[Prior<'_>],
    mut emit: impl FnMut(Publication, &Snapshot, Option<&Earlier>),
) {
    let heads: HashMap<_, _> = notes
        .iter()
        .filter(|n| !n.deleted && n.version > 1)
        .map(|n| (n.id.as_str(), n))
        .collect();
    if heads.is_empty() {
        return;
    }
    for (agent, lane) in admin_workers(team).zip(&preview.lanes) {
        let Some(snapshot) = snapshots.get(agent.id.as_str()) else {
            continue;
        };
        let now = &snapshot.owner;
        if lane.agent_id != agent.id
            || lane.session_id != agent.session_id
            || lane.published_turn.as_ref() != Some(&now.turn_id)
        {
            continue;
        }
        let mut pending = BTreeMap::new();
        for (key, relation) in memory::baseline(&snapshot.memory_references) {
            if let Some(&note) = heads.get(key.id.as_str()) {
                if note.updated_at == key.updated_at && relation != "provided" {
                    pending.insert(note.id.as_str(), (note, relation));
                }
            }
        }
        if pending.is_empty() {
            continue;
        }
        let latest = Latest {
            team,
            agent,
            snapshot,
            status: &lane.status,
            digest: digest(&(
                rt.workspace_root.as_os_str().as_encoded_bytes(),
                &team.id,
                now,
                &snapshot.at,
                &snapshot.memory_references,
            )),
        };

        // An ordinary recheck in the same session can follow the last real
        // publication. Walk only indexed candidate turns, newest first. Group
        // notes by turn so each historical document is opened at most once.
        let mut turns = HashMap::<_, Vec<_>>::new();
        for &(id, row) in prior {
            let Some((note, _)) = pending.get(id) else {
                continue;
            };
            if row.source.kind == "team"
                && row.source.id == team.id
                && row.source.agent_id.as_ref() == Some(&agent.id)
                && row.source.session_id == agent.session_id
                && !row.active
                && (row.cited || row.searched || !row.via_results.is_empty())
                && row.version < note.version
                && row.updated_at < note.updated_at
                && !row.turn_id.is_empty()
                && row.turn_id != now.turn_id
            {
                turns
                    .entry(row.turn_id.as_str())
                    .or_default()
                    .push((id, row));
            }
        }
        let mut candidates: Vec<_> = turns.into_iter().collect();
        candidates.sort_by_key(|(turn, rows)| std::cmp::Reverse((rows[0].1.at, *turn)));
        for (turn, rows) in candidates {
            if pending.is_empty() {
                break;
            }
            if !rows.iter().any(|(id, _)| pending.contains_key(id)) {
                continue;
            }
            let Ok(old) = latest.earlier(rt, turn) else {
                continue;
            };
            let baseline = memory::baseline(&old.memory_references);
            let mut proof = None;
            for (id, row) in rows {
                if row.assistant_id.as_ref() != Some(&old.owner.event_id)
                    || !baseline.iter().any(|(key, relation)| {
                        key.id == id && key.updated_at == row.updated_at && *relation != "provided"
                    })
                {
                    continue;
                }
                let Some((note, relation)) = pending.remove(id) else {
                    continue;
                };
                let hash = proof
                    .get_or_insert_with(|| digest(&(&old.owner, &old.at, &old.memory_references)));
                let diff = old.difference(row.version, now);
                emit(
                    latest.publication(note, relation, Some((diff, hash))),
                    snapshot,
                    Some(&old),
                );
            }
        }
        for (note, relation) in pending.into_values() {
            emit(latest.publication(note, relation, None), snapshot, None);
        }
    }
}

pub(in crate::synthesis::impact) fn collect(
    rt: &Runtime,
    team: &Team,
    preview: &Impact,
    snapshots: &HashMap<&str, Snapshot>,
    notes: &[InboxNote],
    prior: &[(&str, &ImpactRow)],
) -> Vec<Publication> {
    let mut result = vec![];
    visit(rt, team, preview, snapshots, notes, prior, |p, _, _| {
        result.push(p)
    });
    result
}

#[derive(Deserialize)]
struct Request {
    workspace: String,
    team_id: String,
    agent_id: String,
    session_id: String,
    note_id: String,
    version: u64,
    updated_at: DateTime<Utc>,
    turn_id: String,
    revision: String,
    previous_turn_id: Option<String>,
}

fn document(owner: &DeliverySource, at: &str) -> Value {
    let files: Vec<_> = owner.artifacts.iter().map(|f| &f.path).collect();
    let mut document = json!({"text":owner.text,"files":files,"at":at});
    document["artifacts"] = Value::Array(
        owner
            .artifacts
            .iter()
            .map(|f| {
                json!({
                    "path": f.path, "text": f.text, "sha256": f.sha256, "size_bytes": f.size_bytes
                })
            })
            .collect(),
    );
    document
}

/// Rebuild the projection from the selected team's completed runs. Request
/// fields are locators only, never paths or a source of document text.
pub fn compare(rt: &Runtime, params: &Value) -> Result<Value> {
    let q = Request::deserialize(params).context(STALE)?;
    ensure!(
        q.workspace == rt.workspace_root.to_string_lossy() && q.version > 1,
        STALE
    );
    let team = rt.teams.project_ledger(&q.team_id)?.context(STALE)?;
    ensure!(
        team.id == q.team_id
            && admin_workers(&team).any(|a| a.id == q.agent_id
                && a.session_id == q.session_id
                && a.status == "completed"),
        STALE
    );
    let head = (q.version, q.updated_at, false);
    ensure!(rt.project_memory.delivery_head(&q.note_id)? == head, STALE);
    let note = InboxNote {
        id: q.note_id.clone(),
        title: String::new(),
        version: q.version,
        updated_at: q.updated_at,
        deleted: false,
    };
    let impact = if q.previous_turn_id.is_some() {
        Some(
            rt.project_memory
                .impact(&q.note_id, &rt.sessions, &rt.workspace_outer)?,
        )
    } else {
        None
    };
    let prior: Vec<_> = impact
        .iter()
        .flat_map(|report| &report.rows)
        .filter(|row| row.source.session_id == q.session_id)
        .map(|row| (q.note_id.as_str(), row))
        .collect();
    let mut result = None;
    preview_with(
        rt,
        &team,
        Some(&q.note_id),
        &mut |team, preview, snapshots| {
            visit(
                rt,
                team,
                preview,
                snapshots,
                std::slice::from_ref(&note),
                &prior,
                |p, new, old| {
                    if p.agent_id == q.agent_id
                        && p.session_id == q.session_id
                        && p.turn_id == q.turn_id
                        && p.revision == q.revision
                        && p.previous.as_ref().map(|d| &d.turn_id) == q.previous_turn_id.as_ref()
                    {
                        let mut view = json!({"workspace":rt.workspace_root, "publication":p});
                        view["before"] = old.map_or(Value::Null, |v| document(&v.owner, &v.at));
                        view["after"] = document(&new.owner, &new.at);
                        result = Some(view);
                    }
                },
            );
        },
    )?;
    ensure!(rt.project_memory.delivery_head(&q.note_id)? == head, STALE);
    let latest = rt.teams.project_ledger(&q.team_id)?.context(STALE)?;
    ensure!(
        admin_workers(&latest).any(|a| a.id == q.agent_id
            && a.session_id == q.session_id
            && a.status == "completed"
            && team
                .agents
                .iter()
                .any(|old| old.id == a.id && old.task_id == a.task_id && old.run_id == a.run_id)),
        STALE
    );
    result.context(STALE)
}
