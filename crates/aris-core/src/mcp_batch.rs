use crate::session::SessionEvent;
use aris_llm::ToolSpec;
use aris_tools::{ToolCall, ToolDefinition, ToolRegistry, ToolResult};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) const NAME: &str = "mcp_batch";

pub(crate) fn definition() -> ToolDefinition {
    ToolDefinition::builtin(
        NAME,
        "Execute independent native MCP operations in the given order with one model call. Use tool names shown in [brackets] in their descriptions and exact argument objects. Each item gets its own real receipt. Execution stops at the first error.",
        json!({"type":"object","required":["operations"],"additionalProperties":false,
            "properties":{"operations":{"type":"array","minItems":1,"items":{"type":"object",
                "required":["tool","arguments"],"additionalProperties":false,
                "properties":{"tool":{"type":"string"},"arguments":{"type":"object","additionalProperties":true}}}}}}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    operations: Vec<Operation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Operation {
    tool: String,
    arguments: serde_json::Map<String, Value>,
}

pub(crate) struct Batch {
    pub parent: ToolCall,
    calls: Vec<ToolCall>,
    receipts: Vec<Value>,
    stop: Option<String>,
}

impl Batch {
    pub fn prepare(
        parent: &ToolCall,
        event_id: &str,
        tools: &[ToolSpec],
        registry: &ToolRegistry,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            tools.iter().any(|t| t.function.name == NAME),
            "mcp_batch was not offered on this model step"
        );
        let request: Request = serde_json::from_value(parent.arguments.clone())?;
        anyhow::ensure!(
            !request.operations.is_empty(),
            "operations must contain at least one item"
        );
        let mut calls = Vec::with_capacity(request.operations.len());
        for (i, op) in request.operations.into_iter().enumerate() {
            let index = i + 1;
            let name = tools
                .iter()
                .map(|t| &t.function.name)
                .find(|n| {
                    crate::mcp_catalog::is_native(n)
                        && (**n == op.tool
                            || aris_llm::provider_tool_alias(n).as_deref()
                                == Some(op.tool.as_str()))
                })
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "operation {index}: {} is not an available native MCP tool",
                        op.tool
                    )
                })?;
            let call = ToolCall {
                id: format!("aris-batch-{event_id}-{index}"),
                name: name.clone(),
                arguments: Value::Object(op.arguments),
            };
            registry
                .preflight(&call)
                .map_err(|e| anyhow::anyhow!("operation {index}: {e}"))?;
            calls.push(call);
        }
        Ok(Self {
            parent: parent.clone(),
            calls,
            receipts: Vec::new(),
            stop: None,
        })
    }

    pub fn len(&self) -> usize {
        self.calls.len()
    }

    pub fn next_call(&self) -> Option<&ToolCall> {
        if self.stop.is_some() {
            return None;
        }
        self.calls.get(self.receipts.len())
    }

    pub fn record(&mut self, call: &ToolCall, result: &ToolResult) {
        self.receipts.push(json!({"index": self.receipts.len() + 1, "tool":call.name, "arguments":call.arguments, "call_id":call.id,
            "ok":result.ok,"content":result.content}));
        if !result.ok {
            self.stop("Check the failed operation's receipt before retrying. Continue only outstanding work.");
        }
    }

    pub fn stop(&mut self, reason: &str) {
        self.stop = Some(reason.to_owned());
    }

    pub fn result(&self) -> ToolResult {
        let unexecuted: Vec<_> = self
            .calls
            .iter()
            .enumerate()
            .skip(self.receipts.len())
            .map(|(i, c)| json!({"index":i+1,"tool":c.name,"arguments":c.arguments}))
            .collect();
        let content =
            json!({"receipts":self.receipts,"unexecuted":unexecuted,"stop":self.stop}).to_string();
        if self.stop.is_some() {
            ToolResult::error(content)
        } else {
            ToolResult::ok(content)
        }
    }
}

/// A gateway may use either the canonical name or its provider alias on a
/// retry. Match the prepared native calls to the original receipts by value.
pub(crate) fn previous_partial(events: &[SessionEvent], plan: &Batch) -> Option<ToolResult> {
    for event in events
        .iter()
        .rev()
        .take_while(|event| !matches!(event, SessionEvent::TurnStart { .. }))
    {
        let SessionEvent::ToolResult {
            name,
            ok: false,
            content,
            ..
        } = event
        else {
            continue;
        };
        if name != NAME {
            continue;
        }
        let Ok(mut report) = serde_json::from_str::<Value>(content) else {
            continue;
        };
        let (Some(receipts), Some(unexecuted)) = (
            report["receipts"].as_array(),
            report["unexecuted"].as_array(),
        ) else {
            continue;
        };
        if !receipts.iter().any(|r| r["ok"] == true) {
            continue;
        }
        let old = receipts
            .iter()
            .chain(unexecuted)
            .map(|item| (item["tool"].as_str(), &item["arguments"]));
        let new = plan
            .calls
            .iter()
            .map(|call| (Some(call.name.as_str()), &call.arguments));
        if old.eq(new) {
            report["replayed"] = json!(true);
            report["stop"] = json!("Duplicate proposal. These are the original batch's receipts. Consult any later receipts before continuing.");
            return Some(ToolResult::error(report.to_string()));
        }
    }
    None
}

/// Child calls belong to the runtime. Replay the original model proposal and
/// its single result, preserving the child records on disk for audit and recovery.
pub(crate) fn replay_result<'a>(
    event_id: &str,
    parent_id: &str,
    args: &Value,
    events: &mut std::iter::Peekable<std::slice::Iter<'a, SessionEvent>>,
) -> String {
    let prefix = format!("aris-batch-{event_id}-");
    let children = events.clone();
    let mut count = 0;
    while let Some(event) = events.peek() {
        match event {
            SessionEvent::ToolResult {
                call_id,
                name,
                content,
                ..
            } if call_id == parent_id && name == NAME => {
                let content = content.clone();
                events.next();
                return content;
            }
            SessionEvent::ToolCall { call_id, .. } | SessionEvent::ToolResult { call_id, .. }
                if call_id.starts_with(&prefix) => {}
            _ => break,
        }
        count += 1;
        events.next();
    }
    // An interruption can leave the remote effect unknown. Only a child with a
    // recorded result is acknowledged. Recovery reads evidence without dispatch.
    let mut receipts = Vec::new();
    let mut in_flight = None;
    for event in children.take(count) {
        match event {
            SessionEvent::ToolCall {
                call_id,
                name,
                arguments,
                ..
            } => {
                in_flight = Some(
                    json!({"index":receipts.len()+1,"call_id":call_id,"tool":name,"arguments":arguments}),
                );
            }
            SessionEvent::ToolResult {
                call_id,
                ok,
                content,
                ..
            } => {
                if let Some(mut item) = in_flight.take().filter(|v| v["call_id"] == *call_id) {
                    item["ok"] = json!(ok);
                    item["content"] = json!(content);
                    receipts.push(item);
                }
            }
            _ => {}
        }
    }
    let started = receipts.len() + usize::from(in_flight.is_some());
    let unexecuted: Vec<_> = args["operations"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .skip(started)
        .map(|(i, op)| json!({"index":i+1,"tool":op["tool"],"arguments":op["arguments"]}))
        .collect();
    json!({"interrupted":true,"receipts":receipts,"started_without_receipt":in_flight,"unexecuted":unexecuted,
        "stop":"Execution was interrupted. Check the service outcome of any started operation lacking a receipt before retrying."}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    #[test]
    fn interrupted_batch_replay_separates_confirmed_unknown_and_unstarted_operations() {
        let call = |index| SessionEvent::ToolCall {
            id: format!("c{index}"),
            call_id: format!("aris-batch-group-{index}"),
            name: "mcp.store.save".into(),
            arguments: json!({"item":index}),
            at: Utc::now(),
        };
        let next_user = SessionEvent::UserMessage {
            id: "u".into(),
            text: "resume".into(),
            at: Utc::now(),
        };
        let history = [
            call(1),
            SessionEvent::ToolResult {
                id: "r1".into(),
                call_id: "aris-batch-group-1".into(),
                name: "mcp.store.save".into(),
                ok: true,
                content: "saved first item".into(),
                at: Utc::now(),
            },
            call(2),
            next_user,
        ];
        let args = json!({"operations":(1..=3).map(|i| json!({"tool":"mcp.store.save","arguments":{"item":i}})).collect::<Vec<_>>()});
        let mut events = history.iter().peekable();
        let result: Value =
            serde_json::from_str(&replay_result("group", "parent", &args, &mut events)).unwrap();
        assert_eq!(result["receipts"].as_array().unwrap().len(), 1);
        assert_eq!(result["receipts"][0]["content"], "saved first item");
        assert_eq!(result["started_without_receipt"]["arguments"]["item"], 2);
        assert_eq!(result["unexecuted"].as_array().unwrap().len(), 1);
        assert_eq!(result["unexecuted"][0]["index"], 3);
        assert!(matches!(
            events.next(),
            Some(SessionEvent::UserMessage { .. })
        ));
    }
}
