//! A durable, session-scoped handoff when a connected service cannot supply a required value.
use crate::{mcp_catalog::is_native, Runtime, Session, SessionEvent};
use anyhow::{bail, ensure, Context, Result};
use aris_tools::{
    ToolCall, ToolContext, ToolDefinition, ToolError, ToolHandler, ToolMetadata, ToolRegistry,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs::{File, OpenOptions};
use std::sync::{Arc, Weak};

pub(crate) const REQUEST: &str = "mcp_request_input";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingOperation {
    pub tool: String,
    pub arguments: Map<String, Value>,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Receipt {
    pub call_id: String,
    pub tool: String,
    pub arguments: Value,
    pub content: String,
    #[serde(default)]
    pub operator_confirmed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Intent {
    pub call_id: String,
    pub tool: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Continuation {
    pub task_id: String,
    pub question: String,
    pub pending: Vec<PendingOperation>,
    pub completed: Vec<Receipt>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_flight: Option<Intent>,
}

#[derive(Deserialize)]
struct InputRequest {
    question: String,
    pending: Vec<RequestedOperation>,
    #[serde(default)]
    completed_tools: Vec<String>,
    #[serde(default)]
    deferred_outputs: Vec<DeferredOutput>,
}

#[derive(Deserialize)]
struct DeferredOutput {
    path: String,
    pending_tool: String,
}

#[derive(Deserialize)]
struct RequestedOperation {
    #[serde(flatten)]
    operation: PendingOperation,
    basis: WaitBasis,
}

mod basis;
use basis::WaitBasis;

struct RequestInput(Weak<Runtime>);

/// A rejected handoff is unfinished until a checkpoint succeeds, the cited targets
/// are shown not to qualify, or the service actually acknowledges the work.
#[derive(Default)]
pub(crate) struct RejectedWait {
    pending: Vec<PendingOperation>,
    error: Option<String>,
    pub(crate) reminded: bool,
}

impl RejectedWait {
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn observe(&mut self, name: &str, args: &Value, ok: bool, content: &str) {
        if name == REQUEST {
            let proposed = serde_json::from_value::<Vec<PendingOperation>>(args["pending"].clone())
                .unwrap_or_default();
            if !ok {
                self.error = Some(content.to_owned());
                for op in proposed {
                    if !self.pending.contains(&op) {
                        self.pending.push(op);
                    }
                }
            } else if self.error.is_some() {
                let reply: Value = serde_json::from_str(content).unwrap_or_default();
                let accounted: Vec<PendingOperation> = if reply["state"] == "no_matching_targets" {
                    proposed
                } else if reply["state"] == "waiting_for_input" {
                    serde_json::from_value(reply["pending"].clone()).unwrap_or_default()
                } else {
                    return;
                };
                self.pending.retain(|previous| {
                    !accounted.iter().any(|updated| {
                        updated.tool == previous.tool
                            && previous
                                .arguments
                                .iter()
                                .all(|(key, v)| updated.arguments.get(key) == Some(v))
                            && previous.missing.iter().all(|key| {
                                updated.missing.contains(key) || updated.arguments.contains_key(key)
                            })
                    })
                });
                if self.pending.is_empty() {
                    *self = Self::default();
                } else {
                    self.error=Some(format!("These earlier operations still need successful receipts, a verified nonmatch or a saved checkpoint: {}",json!(self.pending)));
                }
            }
        } else if self.error.is_some() && ok && is_native(name) {
            if let Some(index) = self.pending.iter().position(|op| {
                op.tool == name
                    && op.arguments.iter().all(|(k, v)| args.get(k) == Some(v))
                    && op
                        .missing
                        .iter()
                        .all(|k| args.get(k).is_some_and(|v| !v.is_null()))
            }) {
                self.pending.remove(index);
                if self.pending.is_empty() {
                    *self = Self::default();
                }
            }
        }
    }
}

pub(crate) fn register(runtime: &Arc<Runtime>) {
    runtime
        .tools
        .register(Arc::new(RequestInput(Arc::downgrade(runtime))));
}

pub(crate) fn lock_resume(
    runtime: &Runtime,
    session: &Arc<RwLock<Session>>,
    task_id: &str,
) -> Result<File> {
    let session_id = session.read().id.clone();
    // Session IDs may be named. Hash the identity instead of using it as a lock filename.
    use sha2::{Digest, Sha256};
    let dir = runtime.outer_home.join("sessions");
    std::fs::create_dir_all(&dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(format!(
            "mcp-resume-{:x}.lock",
            Sha256::digest(session_id.as_bytes())
        )))?;
    fs2::FileExt::try_lock_exclusive(&lock)
        .context("Another process is resuming this MCP workflow")?;
    if let Some(fresh) = runtime.sessions.durable_snapshot(&session_id)? {
        let active = fresh
            .pending_mcp
            .as_ref()
            .is_some_and(|c| c.task_id == task_id);
        *session.write() = fresh;
        ensure!(active, "This MCP workflow has already been settled");
    }
    if let Some(task) = runtime.tasks.task(task_id) {
        if matches!(
            task.state,
            crate::TaskState::Completed | crate::TaskState::Cancelled
        ) {
            session.write().pending_mcp = None;
            runtime.sessions.persist_now_result(session)?;
            bail!("This MCP workflow has already been settled");
        } else if task.state == crate::TaskState::Running {
            ensure!(
                !runtime
                    .tasks
                    .latest_run_for_task(task_id)
                    .is_some_and(|r| r.worker_id.is_some()),
                "The prior run still holds the workflow lease"
            );
        }
    }
    Ok(lock)
}

#[async_trait]
impl ToolHandler for RequestInput {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::builtin(REQUEST,
            "Ask for missing fields of specific outstanding work. For a direct assignment, cite the full instruction naming its target. For an action conditional on rules, cite both its rule and a separate observed record that triggers it. A rule with no matching records is settled. When a required input collection is unavailable, ask for access to that collection instead of guessing matches. Save successful changes in completed_tools and write requested partial deliverables before waiting.",
            json!({"type":"object","properties":{
                "question":{"type":"string","minLength":1},
                "pending":{"type":"array","minItems":1,"items":{"type":"object","properties":{
                    "tool":{"type":"string","description":"Canonical mcp.server.operation name"},"arguments":{"type":"object"},"missing":{"type":"array","minItems":1,"items":{"type":"string"}},
                    "basis":{"type":"object","properties":{
                        "target":{"type":"string","description":"Copy the specific subject or record identifier from evidence."},
                        "evidence":{"type":"string","description":"Direct work: quote the full instruction, or quote its target from a relevant local task input and give the original assignment in instruction. Conditional work: quote the observed matching record including its identifier and triggering fact."},
                        "instruction":{"type":["string","null"],"description":"When evidence comes from a local task input, quote the full user instruction assigning the work. If the user delegated to a named work order, quote the user sentence naming that path here and copy the applicable full sentence from the file into evidence, with its qualifications. Otherwise omit."},
                        "rule":{"type":["string","null"],"description":"Use null for a direct assignment. For conditional work quote the applicable rule separately from the record."},
                        "check":{"type":["object","null"],"description":"Use null for direct work. For a rule, compare the observed record field with a literal from the rule. For a qualitative condition use semantic and quote the criterion.",
                            "properties":{"field":{"type":"string","description":"JSON Pointer into the cited record, or empty string for the entire record/text."},
                                "operator":{"type":"string","enum":["equals","not_equals","less","at_most","greater","at_least","contains","absent","semantic"]},
                                "value":{"description":"Comparison value from the rule. Use null for absent."}},
                            "required":["field","operator","value"],"additionalProperties":false}},
                        "required":["target","evidence","rule","check"],"additionalProperties":false}},
                    "required":["tool","arguments","missing","basis"],"additionalProperties":false}},
                "deferred_outputs":{"type":"array","description":"Only final artifacts whose contents require the result of a pending operation. Keep requested progress reports in the local workspace before waiting. Omit or use an empty list otherwise.","items":{"type":"object","properties":{"path":{"type":"string","description":"Declared workspace-relative output path"},"pending_tool":{"type":"string","description":"Pending native MCP operation whose result is needed"}},"required":["path","pending_tool"],"additionalProperties":false}},
                "completed_tools":{"type":"array","description":"Only canonical mcp.server.operation names of successful changes whose receipts must be preserved. Omit read-only queries, arguments and explanatory text.","items":{"type":"string"}}},
                "required":["question","pending","completed_tools"],"additionalProperties":false}))
            .with_metadata(ToolMetadata::read_only())
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let rt = self.0.upgrade().context("MCP runtime closed")?;
        let session = rt.sessions.get_or_load(&ctx.agent_id)?;
        let task_id = {
            let active = rt.active_agents.lock();
            let mut tasks = active
                .iter()
                .filter(|(_, handle)| Arc::ptr_eq(&session, &handle.session));
            let (id, _) = tasks.next().context("No active task for this session")?;
            if tasks.next().is_some() {
                return Err(ToolError::Message(
                    "Multiple tasks are active in the same session".into(),
                ));
            }
            id.to_owned()
        };
        let request: InputRequest =
            serde_json::from_value(args).context("Invalid MCP input request")?;
        let task = rt.tasks.task(&task_id).context("Active task not found")?;
        let checkpoint = {
            let s = session.read();
            let checkpoint = prepare(
                &rt.tools,
                &s,
                &task_id,
                &task.goal.outcome,
                request,
                &rt.workspace_root,
            )?;
            if !checkpoint.waiting() {
                return Ok(json!({"state":"no_matching_targets","detail":"The cited records do not meet the supplied rules. Finish these branches without asking for parameters."}).to_string());
            }
            checkpoint
        };
        let result = json!({"state":"waiting_for_input","pending":checkpoint.pending,"question":checkpoint.question_for_user()});
        rt.sessions.save_mcp_checkpoint(&session, checkpoint)?;
        Ok(result.to_string())
    }
}

fn prepare(
    registry: &ToolRegistry,
    session: &Session,
    task_id: &str,
    goal: &str,
    request: InputRequest,
    workspace: &std::path::Path,
) -> Result<Continuation> {
    ensure!(
        !request.question.trim().is_empty() && !request.pending.is_empty(),
        "Provide the question and unfinished operations"
    );
    let mut checkpoint = session.pending_mcp.clone().unwrap_or_else(|| Continuation {
        task_id: task_id.into(),
        question: String::new(),
        pending: vec![],
        completed: vec![],
        created_at: Utc::now(),
        in_flight: None,
    });
    ensure!(
        checkpoint.task_id == task_id,
        "Checkpoint belongs to another task"
    );
    let start = session
        .events
        .iter()
        .rposition(|event| matches!(event, SessionEvent::TurnStart { .. }))
        .unwrap_or(0);
    let mut skipped = Vec::new();
    for RequestedOperation { operation, basis } in request.pending {
        ensure!(
            is_native(&operation.tool),
            "Use the native MCP operation name"
        );
        let tool = registry
            .definition(&operation.tool)
            .context("Unknown native MCP operation")?;
        let props = tool.parameters.get("properties").and_then(Value::as_object);
        ensure!(
            !operation.missing.is_empty()
                && operation.missing.iter().all(|key| !key.trim().is_empty()
                    && !operation.arguments.contains_key(key)
                    && props.is_some_and(|p| p.contains_key(key))),
            "Each missing field must be a declared parameter omitted from known arguments"
        );
        if let Some(previous) = checkpoint.pending.iter_mut().find(|op| {
            op.tool == operation.tool
                && op
                    .arguments
                    .iter()
                    .all(|(k, v)| operation.arguments.get(k) == Some(v))
                && op
                    .missing
                    .iter()
                    .all(|k| operation.missing.contains(k) || operation.arguments.contains_key(k))
                && operation.missing.iter().all(|k| op.missing.contains(k))
        }) {
            for k in &previous.missing {
                if let Some(v) = operation.arguments.get(k) {
                    ensure!(
                        grounded(v, &session.events, checkpoint.created_at),
                        "No supplied or returned value for {k}"
                    );
                }
            }
            *previous = operation;
        } else {
            if basis.validate(goal, &session.events[start..], &operation, workspace)? {
                checkpoint.pending.push(operation);
            } else {
                skipped.push(operation.tool);
            }
        }
    }
    ensure!(skipped.is_empty() || !checkpoint.waiting(), "The cited records do not qualify for {}. Resubmit a question covering only the remaining applicable operations.", skipped.join(", "));
    for tool in request.completed_tools {
        ensure!(
            is_native(&tool),
            "completed_tools requires canonical MCP names"
        );
        let mut found = checkpoint.completed.iter().any(|r| r.tool == tool);
        for (offset, event) in session.events[start..].iter().enumerate() {
            let SessionEvent::ToolResult {
                name,
                call_id,
                ok: true,
                content,
                ..
            } = event
            else {
                continue;
            };
            if name != &tool {
                continue;
            }
            if let Some(args) = session.events[start..start + offset]
                .iter()
                .rev()
                .find_map(|e| match e {
                    SessionEvent::ToolCall {
                        call_id: id,
                        name: n,
                        arguments,
                        ..
                    } if id == call_id && n == name => Some(arguments),
                    _ => None,
                })
            {
                checkpoint.remember(call_id, name, args, content);
                found = true;
            }
        }
        ensure!(
            found,
            "No successful receipt for {tool}. Only include completed changes with a real result"
        );
    }
    checkpoint.question = request.question;
    for output in request.deferred_outputs {
        ensure!(
            checkpoint
                .pending
                .iter()
                .any(|op| op.tool == output.pending_tool),
            "Deferred output {} requires a matching pending service operation",
            output.path
        );
    }
    if checkpoint.waiting() {
        ensure_prior_requests_accounted(&session.events[start..], &checkpoint)?;
    }
    Ok(checkpoint)
}

// A positive save ends this turn. Account for every previously rejected action
// before publishing it, including actions resolved by a later service receipt.
fn ensure_prior_requests_accounted(turn: &[SessionEvent], checkpoint: &Continuation) -> Result<()> {
    if !turn
        .iter()
        .any(|event| matches!(event, SessionEvent::ToolResult{name,ok:false,..} if name == REQUEST))
    {
        return Ok(());
    }
    let mut calls = std::collections::HashMap::new();
    let mut rejected = RejectedWait::default();
    for event in turn {
        match event {
            SessionEvent::ToolCall {
                call_id, arguments, ..
            } => {
                calls.insert(call_id, arguments);
            }
            SessionEvent::ToolResult {
                call_id,
                name,
                ok,
                content,
                ..
            } => {
                if let Some(args) = calls.remove(call_id) {
                    rejected.observe(name, args, *ok, content);
                }
            }
            _ => {}
        }
    }
    let proposed = json!({"state":"waiting_for_input","pending":checkpoint.pending});
    rejected.observe(REQUEST, &proposed, true, &proposed.to_string());
    if let Some(reason) = rejected.error() {
        bail!("{reason}");
    }
    Ok(())
}

fn observed(value: &Value, evidence: &str) -> bool {
    let literal = match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => return false,
    };
    if literal.trim().is_empty() {
        return false;
    }
    let in_word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '@');
    evidence.match_indices(&literal).any(|(offset, _)| {
        let mut left = evidence[..offset].chars().rev();
        let mut right = evidence[offset + literal.len()..].chars();
        let starts_inside = left
            .next()
            .is_some_and(|c| in_word(c) || (c == '.' && left.next().is_some_and(in_word)));
        let ends_inside = right
            .next()
            .is_some_and(|c| in_word(c) || (c == '.' && right.next().is_some_and(in_word)));
        !starts_inside && !ends_inside
    })
}

fn response_has(value: &Value, data: &Value) -> bool {
    match data {
        Value::Object(map) => map.iter().any(|(key, field)| {
            !matches!(
                key.as_str(),
                "status" | "ok" | "success" | "isError" | "type" | "mimeType" | "_meta" | "jsonrpc"
            ) && response_has(value, field)
        }),
        Value::Array(items) => items.iter().any(|item| response_has(value, item)),
        field => field == value && !field.is_null(),
    }
}

fn returned(value: &Value, content: &str) -> bool {
    let Ok(envelope) = serde_json::from_str::<Value>(content) else {
        return false;
    };
    response_has(value, &envelope["structuredContent"])
        || envelope["content"].as_array().is_some_and(|blocks| {
            blocks
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .any(|text| {
                    serde_json::from_str::<Value>(text).map_or_else(
                        |_| {
                            let text = text.trim();
                            value.as_str() == Some(text)
                                && !matches!(
                                    text.to_ascii_lowercase().as_str(),
                                    "ok" | "success"
                                        | "accepted"
                                        | "acknowledged"
                                        | "done"
                                        | "completed"
                                )
                        },
                        |v| response_has(value, &v),
                    )
                })
        })
}

fn grounded(value: &Value, events: &[SessionEvent], since: DateTime<Utc>) -> bool {
    events.iter().enumerate().any(|(index, event)| match event {
        SessionEvent::UserMessage { text, at, .. } if *at >= since => observed(value, text),
        SessionEvent::ToolResult {
            name,
            call_id,
            ok: true,
            content,
            at,
            ..
        } if *at >= since && is_native(name) => {
            // Correlate the reply before accepting newly discovered data. A query that echoes
            // the model's own proposed identifier does not establish its provenance.
            events[..index]
                .iter()
                .rev()
                .find_map(|e| match e {
                    SessionEvent::ToolCall {
                        call_id: id,
                        name: n,
                        arguments,
                        ..
                    } if id == call_id && n == name => Some(arguments),
                    _ => None,
                })
                .is_some_and(|args| !observed(value, &args.to_string()) && returned(value, content))
        }
        _ => false,
    })
}

impl Continuation {
    pub fn waiting(&self) -> bool {
        !self.pending.is_empty() || self.in_flight.is_some()
    }

    fn remember(&mut self, id: &str, name: &str, args: &Value, content: &str) {
        if !self.completed.iter().any(|r| r.call_id == id) {
            self.completed.push(Receipt {
                call_id: id.into(),
                tool: name.into(),
                arguments: args.clone(),
                content: content.into(),
                operator_confirmed: false,
            });
        }
    }

    fn matched(&self, call: &ToolCall) -> Option<usize> {
        self.pending.iter().position(|op| {
            op.tool == call.name
                && op
                    .arguments
                    .iter()
                    .all(|(k, v)| call.arguments.get(k) == Some(v))
        })
    }

    // Only completed changes explicitly designated by the agent and actual pending operations
    // are protected. Fresh independent reads retain their normal service semantics.
    fn before(&mut self, call: &ToolCall, events: &[SessionEvent]) -> Result<bool> {
        let index = self.matched(call);
        if let Some(receipt) = self
            .completed
            .iter()
            .find(|r| r.tool == call.name && r.arguments == call.arguments)
        {
            bail!("Operation already acknowledged in call {}. Use the saved receipt; this request was not sent again: {}", receipt.call_id,receipt.content);
        }
        if self.pending.iter().any(|op| op.tool == call.name) && index.is_none() {
            bail!("Pending operation arguments differ from the saved request. Reuse the known arguments in the checkpoint");
        }
        let Some(index) = index else { return Ok(false) };
        let op = &self.pending[index];
        for key in &op.missing {
            let value = call
                .arguments
                .get(key)
                .with_context(|| format!("Waiting for {key}"))?;
            ensure!(
                grounded(value, events, self.created_at),
                "Waiting for a supplied or service-returned value for {}.{}",
                op.tool,
                key
            );
        }
        if let Some(intent) = &self.in_flight {
            // Submitting an action interrupted between remote execution and local acknowledgement
            // is ambiguous. An operator can reconcile it and explicitly authorize re-dispatch.
            let retry = format!("retry {}", intent.call_id);
            ensure!(intent.tool==call.name && intent.arguments==call.arguments && events.iter().rev().find_map(|event| match event {
                SessionEvent::UserMessage{text,..}=>Some(text.lines().any(|l|l.trim()==retry)),_=>None,
            })==Some(true), "Call {} to {} has an unknown outcome. Verify it with the service. If it was not applied, resume with a separate line containing '{}'.",intent.call_id,intent.tool,retry);
        }
        self.in_flight = Some(Intent {
            call_id: call.id.clone(),
            tool: call.name.clone(),
            arguments: call.arguments.clone(),
        });
        Ok(true)
    }

    fn acknowledge(&mut self, call: &ToolCall, content: &str) {
        if self
            .in_flight
            .as_ref()
            .is_some_and(|intent| intent.call_id == call.id)
        {
            if let Some(index) = self.matched(call) {
                self.pending.remove(index);
            }
            self.remember(&call.id, &call.name, &call.arguments, content);
            self.in_flight = None;
        }
    }
    pub fn question_for_user(&self) -> String {
        if let Some(action) = &self.in_flight {
            return format!("{}\nVerify the outcome of {} (call {}). On a separate line, reply 'applied {}' if confirmed or 'retry {}' if it was not applied.",self.question,action.tool,action.call_id,action.call_id,action.call_id);
        }
        self.question.clone()
    }

    pub(crate) fn reconcile(&mut self, reply: &str) -> bool {
        let Some(intent) = &self.in_flight else {
            return false;
        };
        let confirmation = format!("applied {}", intent.call_id);
        if !reply.lines().any(|line| line.trim() == confirmation) {
            return false;
        }
        let call = ToolCall {
            id: intent.call_id.clone(),
            name: intent.tool.clone(),
            arguments: intent.arguments.clone(),
        };
        self.acknowledge(
            &call,
            "Operator confirmed the prior call was applied; no repeat was sent.",
        );
        if let Some(receipt) = self.completed.iter_mut().find(|r| r.call_id == call.id) {
            receipt.operator_confirmed = true;
        }
        true
    }
}

pub(crate) fn guard_call(runtime: &Runtime, call: &ToolCall, session_id: &str) -> Result<bool> {
    if !is_native(&call.name) {
        return Ok(false);
    }
    let session = runtime.sessions.get_or_load(session_id)?;
    let tracked = {
        let mut s = session.write();
        let Session {
            pending_mcp,
            events,
            ..
        } = &mut *s;
        let Some(checkpoint) = pending_mcp else {
            return Ok(false);
        };
        checkpoint.before(call, events)?
    };
    if tracked {
        runtime.sessions.persist_now_result(&session)?
    }
    Ok(tracked)
}

pub(crate) fn acknowledge(
    runtime: &Runtime,
    call: &ToolCall,
    session_id: &str,
    content: &str,
) -> Result<()> {
    let session = runtime.sessions.get_or_load(session_id)?;
    if let Some(c) = &mut session.write().pending_mcp {
        c.acknowledge(call, content);
    }
    runtime.sessions.persist_now_result(&session)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_checkpoint_only_settles_the_matching_operation() {
        let first =
            json!({"tool":"mcp.support.open","arguments":{"title":"Billing"},"missing":["repo"]});
        let second =
            json!({"tool":"mcp.channel.pin","arguments":{"channel":"ops"},"missing":["id"]});
        let args = json!({"pending":[first,second]});
        let mut rejected = RejectedWait::default();
        rejected.observe(
            REQUEST,
            &args,
            false,
            "Quote did not identify the requested action",
        );
        assert!(rejected.error().is_some());
        rejected.observe(
            REQUEST,
            &json!({"pending":[first]}),
            true,
            &json!({"state":"waiting_for_input","pending":[first]}).to_string(),
        );
        assert!(rejected.error().unwrap().contains("mcp.channel.pin"));
        rejected.observe(
            "mcp.channel.pin",
            &json!({"channel":"different","id":"m-1"}),
            true,
            "ok",
        );
        assert!(rejected.error().is_some());
        rejected.observe(
            "mcp.channel.pin",
            &json!({"channel":"ops","id":"m-1"}),
            true,
            "ok",
        );
        assert!(rejected.error().is_none());
        rejected.observe(
            REQUEST,
            &json!({"pending":[second]}),
            false,
            "Record was not supplied",
        );
        rejected.observe(
            REQUEST,
            &json!({"pending":[second]}),
            true,
            r#"{"state":"no_matching_targets"}"#,
        );
        assert!(rejected.error().is_none());
    }
    #[test]
    fn failed_disk_commit_keeps_previous_wait_in_memory_and_on_disk() {
        let dir = std::env::temp_dir().join(format!("aris-checkpoint-{}", uuid::Uuid::new_v4()));
        let storage = dir.join("sessions");
        let store = crate::SessionStore::with_dir(storage.clone());
        let session = store.create();
        let mut wait = Continuation {
            task_id: "task".into(),
            question: "Which item?".into(),
            pending: vec![PendingOperation {
                tool: "mcp.items.move".into(),
                arguments: Map::new(),
                missing: vec!["id".into()],
            }],
            completed: vec![],
            created_at: Utc::now(),
            in_flight: None,
        };
        store.save_mcp_checkpoint(&session, wait.clone()).unwrap();
        let held = dir.join("held");
        std::fs::rename(&storage, &held).unwrap();
        std::fs::write(&storage, "fixture: unwritable session directory").unwrap();
        wait.question = "Which other item?".into();
        assert!(store.save_mcp_checkpoint(&session, wait).is_err());
        assert_eq!(
            session.read().pending_mcp.as_ref().unwrap().question,
            "Which item?"
        );
        std::fs::remove_file(&storage).unwrap();
        std::fs::rename(&held, &storage).unwrap();
        let saved = store.durable_snapshot(&session.read().id).unwrap().unwrap();
        assert_eq!(saved.pending_mcp.unwrap().question, "Which item?");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn checkpoint_stays_with_original_task_across_forks_and_stale_resumes() {
        use crate::{AgentEvent, AgentLoop, GoalSpec, TaskRecord, TaskState};
        let fixture = crate::tests::RuntimeFixture::new(crate::SessionSettings::default(), false);
        let runtime = &fixture.runtime;
        let session = runtime.sessions.insert(Session::new());
        let task_for = |goal| {
            let mut task = TaskRecord::new(GoalSpec::new(goal)).unwrap();
            task.session_id = Some(session.read().id.clone());
            runtime.tasks.create_task(task).unwrap()
        };
        let original = task_for("Handle an external request");
        let other = task_for("Write a note");
        runtime
            .tasks
            .transition_task(&original.id, TaskState::Running)
            .unwrap();
        runtime
            .tasks
            .transition_task(&original.id, TaskState::WaitingEvent)
            .unwrap();
        {
            let mut s = session.write();
            s.append(SessionEvent::UserMessage {
                id: "request".into(),
                text: "Pin the response.".into(),
                at: Utc::now(),
            });
            s.pending_mcp = Some(Continuation {
                task_id: original.id.clone(),
                question: "Message ID?".into(),
                pending: vec![PendingOperation {
                    tool: "mcp.notes.pin".into(),
                    arguments: Map::new(),
                    missing: vec!["id".into()],
                }],
                completed: vec![],
                created_at: Utc::now(),
                in_flight: None,
            });
            assert!(s.fork_clone().pending_mcp.is_none());
            assert!(s.fork_from_last_user().unwrap().0.pending_mcp.is_none());
        }
        runtime.sessions.persist_now_result(&session).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        let _handle = AgentLoop::new(runtime.clone())
            .run_task(other.id.clone(), session.clone(), "m-1".into(), tx)
            .await
            .unwrap();
        let mut rejected = false;
        while let Some(event) = rx.recv().await {
            match event {
                AgentEvent::Error(message) => rejected = message.contains(&original.id),
                AgentEvent::Done => break,
                _ => {}
            }
        }
        assert!(rejected);
        assert!(runtime.tasks.latest_run_for_task(&other.id).is_none());
        assert_eq!(
            session.read().pending_mcp.as_ref().unwrap().task_id,
            original.id
        );
        runtime
            .tasks
            .transition_task(&original.id, TaskState::Running)
            .unwrap();
        runtime
            .tasks
            .transition_task(&original.id, TaskState::Completed)
            .unwrap();
        assert!(lock_resume(runtime, &session, &original.id)
            .unwrap_err()
            .to_string()
            .contains("already been settled"));
        assert!(session.read().pending_mcp.is_none());
        assert!(runtime
            .sessions
            .durable_snapshot(&session.read().id)
            .unwrap()
            .unwrap()
            .pending_mcp
            .is_none());
    }

    fn lookup(args: Value, data: Value) -> Vec<SessionEvent> {
        let at = Utc::now();
        vec![
            SessionEvent::ToolCall {
                id: "ev".into(),
                call_id: "lookup".into(),
                name: "mcp.data.find".into(),
                arguments: args,
                at,
            },
            SessionEvent::ToolResult {
                id: "res".into(),
                call_id: "lookup".into(),
                name: "mcp.data.find".into(),
                ok: true,
                content: json!({"content":[{"type":"text","text":data.to_string()}]}).to_string(),
                at,
            },
        ]
    }
    #[test]
    fn only_new_observed_values_can_supply_missing_parameters() {
        let since = Utc::now();
        let echoed = lookup(
            json!({"search":"123.45"}),
            json!({"status":"ok","data":{"search":"123.45"}}),
        );
        assert!(!grounded(&json!("123.45"), &echoed, since));
        assert!(!grounded(&json!("status"), &echoed, since));
        assert!(!grounded(&json!("ok"), &echoed, since));
        let discovered = lookup(
            json!({"channel":"support"}),
            json!({"messages":[{"timestamp":"123.45"}]}),
        );
        assert!(grounded(&json!("123.45"), &discovered, since));
        assert!(!grounded(&json!("123"), &discovered, since));
        assert!(!grounded(&json!("timestamp"), &discovered, since));
        let text = vec![SessionEvent::UserMessage {
            id: "u".into(),
            text: "Use org/product and message 123.45.".into(),
            at: Utc::now(),
        }];
        assert!(grounded(&json!("org/product"), &text, since));
        assert!(!grounded(&json!("product"), &text, since));
        assert!(grounded(&json!("123.45"), &text, since));
        assert!(!grounded(&json!("123"), &text, since));
        assert!(!grounded(&json!("45"), &text, since));
        let opaque = json!({"content":[{"type":"text","text":"accepted"}]}).to_string();
        assert!(!returned(&json!("accepted"), &opaque));
    }
    #[test]
    fn interrupted_call_requires_reconciliation_and_distinguishes_new_requests() {
        let mut c = Continuation {
            task_id: "task".into(),
            question: "Message ID?".into(),
            pending: vec![PendingOperation {
                tool: "mcp.notes.pin".into(),
                arguments: Map::new(),
                missing: vec!["id".into()],
            }],
            completed: vec![],
            created_at: Utc::now(),
            in_flight: None,
        };
        let call = ToolCall {
            id: "original".into(),
            name: "mcp.notes.pin".into(),
            arguments: json!({"id":"m-123"}),
        };
        let user = |text: &str| SessionEvent::UserMessage {
            id: "u".into(),
            text: text.into(),
            at: Utc::now(),
        };
        assert!(c.before(&call, &[user("Still missing.")]).is_err());
        let mut supplied = vec![user("m-123")];
        assert!(c.before(&call, &supplied).unwrap());
        let serialized = serde_json::to_string(&c).unwrap();
        let mut resumed: Continuation = serde_json::from_str(&serialized).unwrap();
        assert!(resumed.before(&call, &supplied).is_err());
        assert!(!resumed.reconcile("unsure"));
        assert!(resumed.reconcile("applied original"));
        assert!(!resumed.waiting());
        assert!(resumed.completed[0].operator_confirmed);
        assert!(resumed.before(&call, &supplied).is_err());
        let different = ToolCall {
            id: "other".into(),
            name: call.name.clone(),
            arguments: json!({"id":"m-456"}),
        };
        assert!(!resumed.before(&different, &supplied).unwrap());
        supplied.push(user("retry original"));
        let retry = ToolCall {
            id: "retry".into(),
            ..call
        };
        assert!(c.before(&retry, &supplied).unwrap());
        c.acknowledge(&retry, "accepted");
        assert!(!c.waiting());
        assert!(!c.completed[0].operator_confirmed);
    }
}
