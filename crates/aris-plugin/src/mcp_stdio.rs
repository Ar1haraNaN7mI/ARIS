//! Persistent stdio connections for servers explicitly configured by the local user.
use crate::mcp_protocol::{
    initialize_params, tool_result, valid_server_key, ToolPages, MAX_RESPONSE_BYTES, VERSIONS,
};
use anyhow::{bail, ensure, Context, Result};
use aris_tools::{ToolContext, ToolDefinition, ToolError, ToolHandler, ToolMetadata, ToolRegistry};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(120);
const CALL_TIMEOUT: Duration = Duration::from_secs(180);
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Start one process in the supplied working directory, discover its tools, and bind their
/// schemas and handlers to the same live session. Only call for trusted user
/// configuration. Downloaded plugin manifests use the HTTP-only config type.
pub async fn register_stdio_mcp_server(
    registry: &ToolRegistry,
    server: &str,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: &Path,
) -> Result<Vec<String>> {
    ensure!(valid_server_key(server), "invalid MCP server name");
    let client = Arc::new(Client::start(command, args, env, cwd)?);
    let catalog = timeout(DISCOVERY_TIMEOUT, client.discover(server))
        .await
        .context("MCP stdio discovery timed out")??;
    let mut handlers = Vec::with_capacity(catalog.tools.len());
    for tool in catalog.tools {
        let name = format!("mcp.{}", tool.name);
        ensure!(
            registry.get(&name).is_none(),
            "MCP tool already registered: {name}"
        );
        handlers.push(NativeTool {
            definition: ToolDefinition {
                name,
                description: tool.description,
                parameters: tool.parameters,
                plugin_id: None,
                tags: vec!["mcp".into(), server.to_owned()],
                metadata: ToolMetadata::plugin_default(),
            },
            remote_name: tool.mcp_tool.context("missing discovered MCP tool name")?,
            client: client.clone(),
        });
    }
    let names = handlers.iter().map(|h| h.definition.name.clone()).collect();
    for handler in handlers {
        registry.register(Arc::new(handler));
    }
    Ok(names)
}

struct NativeTool {
    definition: ToolDefinition,
    remote_name: String,
    client: Arc<Client>,
}

#[async_trait]
impl ToolHandler for NativeTool {
    fn definition(&self) -> ToolDefinition {
        self.definition.clone()
    }

    async fn call(&self, args: Value, ctx: &ToolContext) -> Result<String, ToolError> {
        let mut cancel = ctx.cancel.clone();
        let params = json!({"name":self.remote_name, "arguments":args});
        let response = tokio::select! {
            biased;
            Ok(_) = cancel.wait_for(|c| *c) => return Err(ToolError::Message("MCP stdio call cancelled locally".into())),
            result = timeout(CALL_TIMEOUT, self.client.rpc("tools/call", Some(params))) =>
                result.context("MCP stdio tool call timed out")?,
        }?;
        Ok(tool_result(response)?)
    }
}

// Resolve a bare executable using absolute PATH entries only. In particular,
// Windows must never search the current project before the configured PATH.
fn resolve_executable(command: &str, cwd: &Path, path: &OsStr) -> Result<PathBuf> {
    ensure!(!command.trim().is_empty(), "MCP command is empty");
    let requested = Path::new(command);
    let paths: Vec<_> = if requested.is_absolute() {
        vec![requested.to_owned()]
    } else if requested.components().count() > 1 {
        vec![cwd.canonicalize()?.join(requested)]
    } else {
        std::env::split_paths(path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(requested))
            .collect()
    };
    for p in paths {
        #[cfg(windows)]
        let candidates = if p.extension().is_none() {
            vec![
                p.with_extension("exe"),
                p.with_extension("com"),
                p.with_extension("cmd"),
                p.with_extension("bat"),
            ]
        } else {
            vec![p]
        };
        #[cfg(not(windows))]
        let candidates = [p];
        for candidate in candidates {
            if candidate.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if candidate.metadata()?.permissions().mode() & 0o111 == 0 {
                        continue;
                    }
                }
                return Ok(candidate);
            }
        }
    }
    bail!("MCP executable not found: {command}")
}

type Reply = oneshot::Sender<Result<Value>>;
enum Outbound {
    Request {
        id: u64,
        message: Value,
        reply: Reply,
    },
    Notification(Value),
    Cancel(u64),
}

struct Client {
    tx: mpsc::UnboundedSender<Outbound>,
    next_id: AtomicU64,
}

impl Client {
    fn start(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        cwd: &Path,
    ) -> Result<Self> {
        let path = env
            .iter()
            .find(|(k, _)| {
                #[cfg(windows)]
                {
                    k.eq_ignore_ascii_case("PATH")
                }
                #[cfg(not(windows))]
                {
                    k.as_str() == "PATH"
                }
            })
            .map(|(_, v)| OsString::from(v))
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        let executable = resolve_executable(command, cwd, &path)?;
        let mut process = Command::new(executable);
        process.current_dir(cwd).args(args).env_clear();
        for key in [
            "HOME",
            "USERPROFILE",
            "HOMEDRIVE",
            "HOMEPATH",
            "SYSTEMROOT",
            "WINDIR",
            "COMSPEC",
            "PATHEXT",
            "TEMP",
            "TMP",
            "TMPDIR",
            "APPDATA",
            "LOCALAPPDATA",
            "LANG",
            "LC_ALL",
        ] {
            if let Some(value) = std::env::var_os(key) {
                process.env(key, value);
            }
        }
        process
            .env("PATH", path)
            .envs(env)
            .env("ARIS_MCP_CHILD", "1");
        #[cfg(windows)]
        process.creation_flags(0x08000000);
        let mut child = process
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("start MCP executable {command}"))?;
        let stdin = child.stdin.take().context("MCP child stdin unavailable")?;
        let stdout = child
            .stdout
            .take()
            .context("MCP child stdout unavailable")?;
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(serve(child, stdin, stdout, rx));
        Ok(Self {
            tx,
            next_id: AtomicU64::new(1),
        })
    }

    async fn discover(&self, server: &str) -> Result<ToolPages> {
        let init = self.rpc("initialize", Some(initialize_params())).await?;
        let version = init["protocolVersion"]
            .as_str()
            .context("MCP initialize missing protocolVersion")?;
        // The pre-Streamable-HTTP revision also speaks newline-framed stdio.
        ensure!(
            VERSIONS.contains(&version) || version == "2024-11-05",
            "unsupported MCP protocol revision: {version}"
        );
        ensure!(
            init["capabilities"]["tools"].is_object(),
            "MCP server does not advertise tools"
        );
        self.send(Outbound::Notification(
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        ))?;
        let mut pages = ToolPages::default();
        let mut params = None;
        loop {
            let page = self.rpc("tools/list", params).await?;
            params = pages.append(server, page)?;
            if params.is_none() {
                return Ok(pages);
            }
        }
    }

    fn send(&self, message: Outbound) -> Result<()> {
        self.tx
            .send(message)
            .map_err(|_| anyhow::anyhow!("MCP stdio session is closed"))
    }

    async fn rpc(&self, method: &'static str, params: Option<Value>) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut message = json!({"jsonrpc":"2.0","id":id,"method":method});
        if let Some(params) = params {
            message["params"] = params;
        }
        let (reply, result) = oneshot::channel();
        self.send(Outbound::Request { id, message, reply })?;
        let mut cancel = CancelOnDrop {
            client: self,
            id: (method != "initialize").then_some(id),
        };
        let result = result
            .await
            .context("MCP stdio session closed before reply")?;
        cancel.id = None;
        result
    }
}

// A dropped caller (including an outer pipeline timeout) must not leave
// a pending response or retry a tool that may already have run.
struct CancelOnDrop<'a> {
    client: &'a Client,
    id: Option<u64>,
}
impl Drop for CancelOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            let _ = self.client.send(Outbound::Cancel(id));
        }
    }
}

async fn write_messages(
    mut stdin: ChildStdin,
    mut messages: mpsc::UnboundedReceiver<Value>,
) -> Result<()> {
    while let Some(message) = messages.recv().await {
        let mut bytes = serde_json::to_vec(&message)?;
        ensure!(
            bytes.len() <= MAX_RESPONSE_BYTES,
            "MCP message exceeds the transport byte budget"
        );
        bytes.push(b'\n');
        timeout(WRITE_TIMEOUT, stdin.write_all(&bytes))
            .await
            .context("MCP stdio write timed out")??;
    }
    Ok(())
}

// read_until is cancellation-safe. If an outbound message wins select!, the
// partial frame lives in the caller's buffer until its newline arrives.
async fn read_message(
    reader: &mut (impl AsyncBufRead + Unpin),
    buffer: &mut Vec<u8>,
) -> Result<Value> {
    let remaining = (MAX_RESPONSE_BYTES + 1 - buffer.len()) as u64;
    let n = reader.take(remaining).read_until(b'\n', buffer).await?;
    ensure!(
        buffer.len() <= MAX_RESPONSE_BYTES,
        "MCP message exceeds the transport byte budget"
    );
    ensure!(
        n != 0 && buffer.last() == Some(&b'\n'),
        "MCP child closed stdout before a complete message"
    );
    let message = serde_json::from_slice(buffer).context("invalid MCP stdio JSON")?;
    buffer.clear();
    Ok(message)
}

async fn serve(
    mut child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    mut rx: mpsc::UnboundedReceiver<Outbound>,
) {
    let mut pending = HashMap::<u64, Reply>::new();
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    let mut max_id = 0;
    // Keep reading replies even when a large concurrent request fills the stdin
    // pipe and the server is itself blocked trying to flush a large response.
    let (output, messages) = mpsc::unbounded_channel();
    let mut writer = tokio::spawn(write_messages(stdin, messages));
    let send = |message| {
        output
            .send(message)
            .map_err(|_| anyhow::anyhow!("MCP stdio writer stopped"))
    };
    let result: Result<()> = async {
        loop {
            tokio::select! {
                stopped = &mut writer => return stopped.context("MCP stdio writer stopped")?,
                outbound = rx.recv() => match outbound {
                    None => return Ok(()),
                    Some(Outbound::Request { id, message, reply }) => {
                        if reply.is_closed() { continue; }
                        max_id = max_id.max(id);
                        pending.insert(id, reply);
                        send(message)?;
                    }
                    Some(Outbound::Notification(message)) => send(message)?,
                    Some(Outbound::Cancel(id)) => {
                        if pending.remove(&id).is_some() {
                            send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}}))?;
                        }
                    }
                },
                incoming = read_message(&mut reader, &mut buffer) => {
                    let message = incoming?;
                    ensure!(message["jsonrpc"] == "2.0", "invalid MCP JSON-RPC version");
                    if let Some(method) = message["method"].as_str() {
                        if let Some(id) = message.get("id") {
                            let reply = if method == "ping" {
                                json!({"jsonrpc":"2.0","id":id,"result":{}})
                            } else {
                                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported client method"}})
                            };
                            send(reply)?;
                        }
                        continue;
                    }
                    let id = message["id"].as_u64().filter(|id| *id > 0 && *id <= max_id)
                        .context("MCP response ID mismatch")?;
                    if let Some(waiter) = pending.remove(&id) {
                        let reply = if let Some(error) = message.get("error") {
                            Err(anyhow::anyhow!("MCP RPC error: {error}"))
                        } else {
                            message.get("result").cloned().context("MCP response has no result")
                        };
                        let _ = waiter.send(reply);
                    }
                }
            }
        }
    }.await;
    drop(rx);
    writer.abort();
    drop(output);
    if let Err(error) = result {
        for (_, waiter) in pending {
            let _ = waiter.send(Err(anyhow::anyhow!("{error:#}")));
        }
    }
    if timeout(SHUTDOWN_GRACE, child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
}
