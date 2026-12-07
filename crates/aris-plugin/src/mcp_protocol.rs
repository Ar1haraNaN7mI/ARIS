//! Tool schemas and results common to the two MCP transports.
use crate::PluginToolDecl;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;

pub(crate) const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
pub(crate) const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn initialize_params() -> Value {
    json!({
        "protocolVersion": VERSIONS[0],
        "capabilities": {},
        "clientInfo": {"name":"ARIS", "version": env!("CARGO_PKG_VERSION")}
    })
}

pub(crate) fn valid_server_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}

#[derive(Default)]
pub(crate) struct ToolPages {
    pub tools: Vec<PluginToolDecl>,
    names: HashSet<String>,
    cursors: HashSet<String>,
}

impl ToolPages {
    pub fn append(&mut self, server: &str, page: Value) -> Result<Option<Value>> {
        for item in page["tools"].as_array().context("invalid MCP tools list")? {
            let name = item["name"].as_str().context("missing MCP tool name")?;
            ensure!(
                !name.trim().is_empty()
                    && !name.chars().any(char::is_control)
                    && self.names.insert(name.to_owned()),
                "invalid or duplicate MCP tool name"
            );
            ensure!(
                item["inputSchema"].is_object() && item["inputSchema"]["type"] == "object",
                "invalid MCP input schema for {name}"
            );
            self.tools.push(PluginToolDecl {
                name: format!("{server}.{name}"),
                description: item["description"].as_str().unwrap_or(name).to_owned(),
                parameters: item["inputSchema"].clone(),
                rhai_fn: None,
                mcp_server: Some(server.to_owned()),
                mcp_tool: Some(name.to_owned()),
            });
        }
        if page["nextCursor"].is_null() {
            return Ok(None);
        }
        let cursor = page["nextCursor"]
            .as_str()
            .context("invalid MCP tools cursor")?;
        ensure!(
            self.cursors.insert(cursor.to_owned()),
            "MCP tools/list returned a repeated cursor"
        );
        Ok(Some(json!({"cursor":cursor})))
    }
}

pub(crate) fn tool_result(result: Value) -> Result<String> {
    ensure!(
        result["content"].is_array(),
        "MCP tool returned no content array"
    );
    if result["isError"] == true {
        bail!("MCP tool reported an error: {result}");
    }
    Ok(serde_json::to_string(&result)?)
}
