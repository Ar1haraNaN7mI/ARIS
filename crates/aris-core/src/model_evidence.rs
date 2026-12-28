//! Recent, project-local evidence for routing worker assignments. A completed
//! run and a passed runtime check are distinct signals. Neither scores prose.
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

mod category;
mod cowork;
pub use category::{assignment_category, category};
mod delivery;
pub mod feedback;
mod scope;
mod workflow;
use crate::synthesis::impact::estimate::{ReceiptCounts, ReceiptPrices};
pub(crate) use delivery::requested_model;
pub use feedback::{quality, Quality};
pub use scope::WorkflowScope;
pub use workflow::{Workflow, WorkflowGroup, WorkflowMode, WorkflowNode, WorkflowTask};
#[cfg(test)]
mod tests;

const WINDOW: u64 = 8 * 1024 * 1024;
const MAX_TURNS: usize = 128;

/// One direct upstream role. Repeated items mean distinct roles used the
/// same requested model in the same category. No project identifiers here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Partner {
    pub model: String,
    pub category: String,
}

/// User decisions on the downstream delivery, conditioned on its complete
/// set of direct inputs. The downstream model is the containing profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Collaboration {
    pub category: String,
    pub inputs: Vec<Partner>,
    pub adopted: usize,
    pub revise: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efficiency: Option<PartnerEfficiency>,
}

/// One explicit judgement on one accepted co-work result. Keep its
/// attribution distinct from a publication made in the same worker turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoworkOrigin {
    pub tunnel_id: String,
    pub invite_id: String,
    pub message_id: String,
    pub requester_id: String,
    pub requester_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ms: Option<u64>,
}

/// Aggregated project-local observations. The helper's requested model
/// is the key. A busy worker can respond without starting another turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CoworkGroup {
    pub requester_model: String,
    pub category: String,
    pub adopted: usize,
    pub revise: usize,
    pub started: usize,
    pub timed: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_start_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_result_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub efficiency: Option<PartnerEfficiency>,
}

/// Completion of one downstream turn, not the duration or spend of the
/// whole graph. The cost is an upper public quote, never an account charge.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PartnerEfficiency {
    pub samples: usize,
    pub median_ms: u64,
    pub median_requests: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_cost_microusd: Option<u64>,
}

/// Project-local, stripped of identifiers. Re-price the receipt mix with
/// one current catalog for all candidates, even after a provider change.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct DeliveryEffort {
    pub elapsed_ms: u64,
    pub requests: u64,
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kei: Vec<ReceiptCounts>,
}

/// Observed from one complete dispatch at the time of the first rating.
/// Every worker appears once. The last lane is the verified publisher.
/// Prices and identifiers of the original tasks are deliberately absent.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct WorkflowRun {
    pub parallel: bool,
    pub elapsed_ms: u64,
    pub lanes: Vec<(String, DeliveryEffort)>,
}

/// One proven contribution, independent of user ratings. Model names are
/// taken from the requests that invited the helper and returned the result.
pub(crate) struct AssistEvidence {
    pub requester_model: String,
    pub model: String,
    pub category: String,
    pub requests: Option<u64>,
    pub tokens: Option<u64>,
    pub cost_microusd: Option<u64>,
}

/// Resolve against the coordinator's terminal snapshot. A result can be
/// attributed even if a shared turn or a missing receipt prevents metering.
pub(crate) fn verified_assist(
    rt: &crate::Runtime,
    team: &crate::harness::Team,
    agent_id: &str,
    tunnel_id: &str,
    message_id: &str,
) -> Option<AssistEvidence> {
    let result = cowork::resolve(rt, team, agent_id, tunnel_id, message_id).ok()??;
    let origin = result.cowork?;
    let effort = result.effort.as_ref();
    // Read the local catalog only for a full set of official KEI receipts.
    // This is an upper estimate at review time, never a billed amount.
    let cost_microusd = effort
        .filter(|e| !e.kei.is_empty() && e.kei.len() as u64 == e.requests)
        .and_then(|e| ReceiptPrices::cached(&rt.outer_home)?.high_microusd(&result.model, &e.kei));
    Some(AssistEvidence {
        requester_model: origin.requester_model,
        model: result.model,
        category: result.category,
        requests: effort.map(|e| e.requests),
        tokens: effort.and_then(|e| e.tokens),
        cost_microusd,
    })
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Evidence {
    pub turns: usize,
    pub completed: usize,
    pub verified: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_ms: Option<u64>,
    /// Total input and output for a completed role turn, including retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_tokens: Option<u64>,
    /// Physical HTTP requests for a completed role turn, including retries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_requests: Option<u64>,
}

pub fn enabled(runtime: &crate::Runtime) -> bool {
    runtime.memory_access() == (true, true) && runtime.learn.generation_enabled()
}

/// A controller can retry after the user has cleared the project or
/// withdrawn learning access. Do not resubmit an obsolete summary.
pub fn still_current(runtime: &crate::Runtime, since: DateTime<Utc>) -> bool {
    enabled(runtime)
        && crate::workflow_reviewer::last_clear(runtime)
            .is_ok_and(|cutoff| cutoff.is_none_or(|time| time < since))
}

pub fn collect(runtime: &crate::Runtime) -> BTreeMap<(String, String), Evidence> {
    if !enabled(runtime) {
        return BTreeMap::new();
    }
    let Ok(cutoff) = crate::workflow_reviewer::last_clear(runtime) else {
        return BTreeMap::new();
    };
    // The shared event store is append-only. Snapshot its length, avoid the
    // full replay API and never open teams (which can initiate recovery).
    let path = runtime.outer_home.join("events/events.jsonl");
    let Ok(bytes) = File::open(path).and_then(|file| tail(file, WINDOW)) else {
        return BTreeMap::new();
    };
    let result = summarize(&bytes, &runtime.workspace_root, cutoff);
    if enabled(runtime)
        && crate::workflow_reviewer::last_clear(runtime).is_ok_and(|time| time == cutoff)
    {
        result
    } else {
        BTreeMap::new()
    }
}

fn tail(mut file: impl Read + Seek, window: u64) -> std::io::Result<Vec<u8>> {
    let len = file.seek(SeekFrom::End(0))?;
    let offset = len.saturating_sub(window);
    let start = offset.saturating_sub(1);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity((len - start) as usize);
    file.take(len - start).read_to_end(&mut bytes)?;
    if offset > 0 {
        let skip = bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| i + 1);
        bytes.drain(..skip);
    }
    Ok(bytes)
}

// Require recorded identities. EventEnvelope also accepts legacy records
// with default sources and freshly generated IDs, unsuitable for attribution.
#[derive(Deserialize)]
struct Event<'a> {
    event_id: &'a str,
    occurred_at: Option<&'a str>,
    event_type: Kind,
    source: &'a str,
    task_id: Option<&'a str>,
    run_id: Option<&'a str>,
    turn_id: Option<&'a str>,
    payload: Value,
}

// The store writes event_type before payload. Reject irrelevant events here
// so large tool results and chat messages need not be materialized.
#[derive(Deserialize)]
enum Kind {
    #[serde(rename = "turn.started")]
    Start,
    #[serde(rename = "model.usage")]
    Usage,
    #[serde(rename = "model.attempt")]
    Attempt,
    #[serde(rename = "verification.passed")]
    Passed,
    #[serde(rename = "verification.failed")]
    Failed,
    #[serde(rename = "verification.skipped")]
    Skipped,
    #[serde(rename = "run.finished")]
    Finish,
    #[serde(rename = "turn.ended")]
    End,
}

#[derive(PartialEq, Eq)]
struct Attempt {
    model: String,
    success: bool,
    ms: Option<u64>,
    tokens: Option<u64>,
}

struct Turn<'a> {
    task: &'a str,
    run: &'a str,
    session: String,
    attempts: HashMap<(String, u64), Attempt>,
    verified: Option<bool>,
    finished: Option<(usize, &'static str, bool)>,
    ended: bool,
    invalid: bool,
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

fn matches_project(value: &Value, root: &Path) -> bool {
    // std::canonicalize on the transport may include a Windows verbatim
    // prefix. Compare stored paths without resolving arbitrary disk paths.
    nonempty(value).is_some_and(|s| dunce::simplified(Path::new(s)) == dunce::simplified(root))
}

impl Turn<'_> {
    fn receipt(&mut self, p: &Value, root: &Path, usage_event: bool) -> Option<()> {
        if !matches_project(&p["workspace"], root)
            || p["session_id"] != self.session
            || self.finished.is_some()
        {
            return None;
        }
        let t = &p["transport"];
        let id = nonempty(&t["call_id"])?;
        let n = t["attempt"].as_u64().filter(|n| *n > 0)?;
        let success = match t["status"].as_str()? {
            "success" => true,
            "failed" | "timeout" | "truncated" => false,
            _ => return None, // cancellation or unknown status
        };
        // The configured profile, assigned primary and provider's response
        // label may all differ from the model actually sent on this attempt.
        let usage = &p["usage"];
        let model = nonempty(&usage["requested_model"])?;
        if model.contains("://")
            || model.chars().any(|c| c.is_control() || c.is_whitespace())
            || crate::project_memory::sensitive(model)
        {
            return None;
        }
        let sample = Attempt {
            model: model.into(),
            success,
            ms: t["elapsed_ms"].as_u64(),
            tokens: if usage_event && t["metered"] == true {
                usage["input_tokens"]
                    .as_u64()
                    .zip(usage["output_tokens"].as_u64())
                    .and_then(|(input, output)| input.checked_add(output))
            } else {
                None
            },
        };
        match self.attempts.entry((id.into(), n)) {
            std::collections::hash_map::Entry::Occupied(existing) => {
                (existing.get() == &sample).then_some(())
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(sample);
                Some(())
            }
        }
    }

    // Every logical call has one-based, consecutive physical attempts.
    // After deduplication their count must equal the sum of the last indices.
    // Unmetered attempts still cost a request, but invalidate the token total.
    fn usage(&self) -> Option<(u64, Option<u64>)> {
        let mut last = HashMap::<&str, u64>::new();
        let mut tokens = Some(0_u64);
        for ((call, n), attempt) in &self.attempts {
            let index = last.entry(call.as_str()).or_default();
            *index = (*index).max(*n);
            tokens = tokens.and_then(|sum| sum.checked_add(attempt.tokens?));
        }
        let requests = u64::try_from(self.attempts.len()).ok()?;
        let expected = last.into_values().try_fold(0_u64, u64::checked_add)?;
        (requests == expected).then_some((requests, tokens))
    }

    fn finish(&self, p: &Value, root: &Path) -> Option<(&'static str, bool)> {
        let task = &p["task"];
        let run = &p["run"];
        let owner = &task["owner"];
        if task["id"] != self.task
            || run["task_id"] != self.task
            || run["id"] != self.run
            || task["session_id"] != self.session
            || owner["parent_session_id"] == self.session
            || !matches_project(&owner["workspace"], root)
            || self.finished.is_some()
        {
            return None;
        }
        nonempty(&owner["team_id"])?;
        nonempty(&owner["subagent_id"])?;
        let agent = nonempty(&owner["agent_id"])?;
        let completed = match (task["state"].as_str()?, run["state"].as_str()?) {
            ("completed", "completed") => true,
            ("failed", "failed") => false,
            _ => return None,
        };
        // The frozen brief identifies this assignment even after a user edits
        // an agent. Never classify on copied tool output or peer transcripts.
        let kind = brief_category(task["goal"]["outcome"].as_str()?, agent)?;
        Some((kind, completed))
    }
}

fn brief_category(outcome: &str, agent: &str) -> Option<&'static str> {
    let brief: Value = serde_json::from_str(outcome.lines().last()?).ok()?;
    if brief["type"] != "aris.brief" || brief["agent_id"] != agent {
        return None;
    }
    let role = &brief["role"];
    let prompt = if brief["assignment_ref"] == "goal" {
        &brief["goal"]
    } else {
        &brief["assignment"]
    };
    // Ratings include the category in their publication digest. Keep older
    // briefs on the original role-first rule instead of reclassifying them
    // after an upgrade. Only the core's targeted assignment carries this key.
    if let Some(saved) = brief.get("assignment_category") {
        let kind = category::canonical(saved.as_str()?)?;
        // Synthesis can page a long instruction, a whole list, or the
        // original role/goal. The category was frozen before pagination.
        if (!role.is_string() && !indexed_field(role))
            || (nonempty(prompt).is_none() && !indexed_field(prompt))
        {
            return None;
        }
        let instructions = &brief["instructions"];
        if !indexed_field(instructions) {
            let last = instructions.as_array()?.last()?;
            let directed = last["to"] == agent
                && matches!(last["source"].as_str(), Some("user" | "admin"));
            let paged = indexed_field(last)
                && nonempty(&last["id"]).is_some()
                && last.get("to").is_none()
                && last.get("source").is_none();
            if !directed && !paged {
                return None;
            }
        }
        return Some(kind);
    }
    Some(category(role.as_str()?, nonempty(prompt)?))
}

// Only recognize ARIS's reference envelope. Never open paths from a log.
fn indexed_field(value: &Value) -> bool {
    value.is_object()
        && value["encoding"] == "jsonl-utf8-parts"
        && nonempty(&value["content_path"]).is_some()
        && value["part_count"].as_u64().is_some_and(|n| n > 0)
        && value["size_bytes"].as_u64().is_some_and(|n| n > 0)
        && value["sha256"]
            .as_str()
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn summarize(
    bytes: &[u8],
    root: &Path,
    cutoff: Option<DateTime<Utc>>,
) -> BTreeMap<(String, String), Evidence> {
    let mut seen = HashSet::new();
    let mut turns = HashMap::<&str, Turn>::new();
    let mut runs = HashMap::new();
    for (index, line) in bytes.split_inclusive(|b| *b == b'\n').enumerate() {
        if !line.ends_with(b"\n") {
            break; // a concurrent append has not finished
        }
        let Ok(e) = serde_json::from_slice::<Event>(line) else {
            continue;
        };
        if e.event_id.is_empty() || !seen.insert(e.event_id) {
            continue;
        }
        let p = &e.payload;
        if e.source == "model" && matches!(e.event_type, Kind::Usage | Kind::Attempt) {
            if p["stage"] == "worker" {
                if let Some(turn) = e.turn_id.and_then(|id| turns.get_mut(id)) {
                    if turn
                        .receipt(p, root, matches!(e.event_type, Kind::Usage))
                        .is_none()
                    {
                        turn.invalid = true;
                    }
                }
            }
            continue;
        }
        let (Some(task), Some(run)) = (e.task_id, e.run_id) else {
            continue;
        };
        if e.source == "core" && matches!(e.event_type, Kind::Start) {
            if cutoff.is_some_and(|limit| {
                e.occurred_at
                    .and_then(|raw| raw.parse::<DateTime<Utc>>().ok())
                    .is_none_or(|time| time <= limit)
            }) {
                continue;
            }
            let (Some(id), Some(session)) = (e.turn_id, nonempty(&p["session_id"])) else {
                continue;
            };
            if id.is_empty() || task.is_empty() || run.is_empty() {
                continue;
            }
            if let Some(previous) = runs.insert(run, id) {
                if let Some(old) = turns.get_mut(previous) {
                    old.invalid = true;
                }
                continue;
            }
            turns
                .entry(id)
                .and_modify(|t| t.invalid = true)
                .or_insert_with(|| Turn {
                    task,
                    run,
                    session: session.into(),
                    attempts: HashMap::new(),
                    verified: None,
                    finished: None,
                    ended: false,
                    invalid: false,
                });
            continue;
        }
        let Some(&id) = runs.get(run) else { continue };
        let Some(turn) = turns.get_mut(id) else {
            continue;
        };
        if turn.task != task || turn.run != run || turn.invalid {
            continue;
        }
        match (e.source, e.event_type) {
            ("core", Kind::Finish) => {
                if let Some((kind, done)) = turn.finish(p, root) {
                    turn.finished = Some((index, kind, done));
                } else {
                    turn.invalid = true;
                }
            }
            ("core", Kind::End) if e.turn_id == Some(id) => {
                turn.ended = p["session_id"] == turn.session && turn.finished.is_some();
            }
            ("core", Kind::Passed) if e.turn_id == Some(id) && turn.finished.is_none() => {
                let pass = p["passed"] == true
                    && p["checks"].as_array().is_some_and(|checks| {
                        !checks.is_empty()
                            && checks.iter().all(|check| {
                                check["passed"] == true && nonempty(&check["criterion"]).is_some()
                            })
                    });
                turn.verified = Some(pass && turn.verified != Some(false));
            }
            ("system", Kind::Failed) | ("core", Kind::Skipped) if e.turn_id == Some(id) => {
                turn.verified = Some(false)
            }
            _ => {}
        }
    }
    aggregate(turns.into_values())
}

#[derive(Default)]
struct Samples {
    counts: Evidence,
    times: Vec<u64>,
    tokens: Vec<u64>,
    requests: Vec<u64>,
}

// Do not let a handful of fully recorded, cheap turns stand in for a
// mostly incomplete history. Round half units up for budget planning.
fn typical(values: &mut [u64], completed: usize) -> Option<u64> {
    if values.len() < 3 || values.len() <= completed / 2 {
        return None;
    }
    median(values)
}

fn median(values: &mut [u64]) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let lo = values[(values.len() - 1) / 2];
    let hi = values[values.len() / 2];
    Some(lo + (hi - lo).div_ceil(2))
}

fn aggregate<'a>(turns: impl Iterator<Item = Turn<'a>>) -> BTreeMap<(String, String), Evidence> {
    let mut recent: Vec<_> = turns
        .filter_map(|turn| {
            let (index, kind, done) = turn.finished?;
            // Failures exit before turn.ended. A success requires that marker.
            if turn.invalid || turn.attempts.is_empty() || (done && !turn.ended) {
                return None;
            }
            if done {
                let mut successes = turn.attempts.values().filter(|a| a.success);
                let first = successes.next()?;
                // Several successful models jointly contributed. There is no
                // reliable way to credit the entire result to just one of them.
                if successes.any(|a| a.model != first.model) {
                    return None;
                }
            }
            Some((index, kind, done, turn))
        })
        .collect();
    recent.sort_unstable_by_key(|row| std::cmp::Reverse(row.0));
    let mut groups = BTreeMap::<(String, String), Samples>::new();
    for (_, kind, done, turn) in recent.into_iter().take(MAX_TURNS) {
        let usage = if done { turn.usage() } else { None };
        let mut outcomes = HashMap::new();
        for attempt in turn.attempts.into_values() {
            let key = (attempt.model, kind.to_owned());
            if let Some(ms) = attempt.ms {
                groups.entry(key.clone()).or_default().times.push(ms);
            }
            *outcomes.entry(key).or_insert(false) |= done && attempt.success;
        }
        for (key, completed) in outcomes {
            let group = groups.entry(key).or_default();
            let counts = &mut group.counts;
            counts.turns += 1;
            counts.completed += usize::from(completed);
            counts.verified += usize::from(completed && turn.verified == Some(true));
            // Attribute the whole cost of a successful turn to its sole
            // completing model. A failed primary keeps its own failure mark.
            if completed {
                if let Some((requests, tokens)) = usage {
                    group.requests.push(requests);
                    group.tokens.extend(tokens);
                }
            }
        }
    }
    groups
        .into_iter()
        .map(|(key, mut group)| {
            let mut counts = group.counts;
            counts.median_requests = typical(&mut group.requests, counts.completed);
            counts.median_tokens = typical(&mut group.tokens, counts.completed);
            if !group.times.is_empty() {
                group.times.sort_unstable();
                let lo = group.times[(group.times.len() - 1) / 2];
                let hi = group.times[group.times.len() / 2];
                counts.median_ms = Some(lo + (hi - lo) / 2);
            }
            (key, counts)
        })
        .collect()
}
