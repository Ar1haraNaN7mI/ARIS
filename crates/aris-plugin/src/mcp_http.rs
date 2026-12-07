//! Public, credential-free MCP tools using the handshake-based Streamable HTTP revisions.
use crate::{PluginManifest, PluginToolDecl};
use anyhow::{bail, ensure, Context, Result};
use eventsource_stream::Eventsource;
use futures::StreamExt;
use reqwest::{header, Client, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::time::Duration;

const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const ACCEPT: &str = "application/json, text/event-stream";
const MAX_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpServerConfig {
    pub url: String,
    #[serde(rename = "type", default = "http_transport")]
    pub transport: String,
}
fn http_transport() -> String {
    "http".into()
}

#[derive(Clone, Copy)]
enum Network {
    Public,
    #[cfg(test)]
    LoopbackFixture,
}
impl Network {
    fn permits_loopback(self) -> bool {
        match self {
            Self::Public => false,
            #[cfg(test)]
            Self::LoopbackFixture => true,
        }
    }
}

impl McpServerConfig {
    fn endpoint(&self, network: Network) -> Result<Url> {
        ensure!(
            self.transport == "http",
            "MCP server must use Streamable HTTP"
        );
        let url = Url::parse(&self.url).map_err(|_| anyhow::anyhow!("invalid MCP endpoint URL"))?;
        let host = url
            .host_str()
            .context("MCP URL requires a host")?
            .trim_matches(['[', ']']);
        let ip = host.parse::<IpAddr>().ok();
        let fixture = network.permits_loopback() && ip.is_some_and(|ip| ip.is_loopback());
        ensure!(
            url.scheme() == "https" || fixture && url.scheme() == "http",
            "MCP endpoint requires HTTPS"
        );
        ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "MCP requires a public endpoint without credentials, query or fragment"
        );
        ensure!(
            fixture || ip.map_or(true, public_address),
            "MCP endpoint must be a public address"
        );
        Ok(url)
    }
}

fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || a == 100 && (64..128).contains(&b)
                || a == 169 && b == 254
                || a == 172 && (16..32).contains(&b)
                || a == 192 && (b == 168 || b == 0 && (c == 0 || c == 2) || b == 88 && c == 99)
                || a == 198 && (b == 18 || b == 19 || b == 51 && c == 100)
                || a == 203 && b == 0 && c == 113)
        }
        IpAddr::V6(ip) => {
            if let Some(v4) = ip.to_ipv4_mapped() {
                return public_address(IpAddr::V4(v4));
            }
            let s = ip.segments();
            (s[0] & 0xe000) == 0x2000
                && s[0] != 0x2002
                && !(s[0] == 0x2001 && (s[1] <= 0x1ff || s[1] == 0xdb8))
                && !(s[0] == 0x3fff && s[1] < 0x1000)
        }
    }
}

fn valid_server_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
}
pub(crate) fn validate_declarations(manifest: &PluginManifest) -> Result<()> {
    for (id, server) in &manifest.mcp_servers {
        ensure!(valid_server_key(id), "invalid MCP server name");
        server.endpoint(Network::Public)?;
    }
    for tool in &manifest.tools {
        match (&tool.mcp_server, &tool.mcp_tool) {
            (None, None) => {}
            (Some(server), Some(remote))
                if manifest.mcp_servers.contains_key(server)
                    && !remote.trim().is_empty()
                    && !remote.chars().any(char::is_control)
                    && tool.rhai_fn.is_none()
                    && tool.name == format!("{server}.{remote}") => {}
            _ => bail!("invalid MCP tool binding for {}", tool.name),
        }
    }
    Ok(())
}

struct Session {
    client: Client,
    url: Url,
    version: Option<String>,
    session_id: Option<header::HeaderValue>,
    id: u64,
}

impl Session {
    async fn open(config: &McpServerConfig, network: Network) -> Result<Self> {
        let url = config.endpoint(network)?;
        let host = url.host_str().unwrap().trim_matches(['[', ']']);
        let addresses: Vec<_> =
            tokio::net::lookup_host((host, url.port_or_known_default().unwrap()))
                .await?
                .collect();
        ensure!(
            !addresses.is_empty()
                && addresses.iter().all(|a| public_address(a.ip())
                    || network.permits_loopback() && a.ip().is_loopback()),
            "MCP host must resolve exclusively to public addresses"
        );
        let client = Client::builder()
            .no_proxy()
            .https_only(!network.permits_loopback())
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(host, &addresses)
            .connect_timeout(Duration::from_secs(12))
            .read_timeout(Duration::from_secs(60))
            .user_agent(concat!("ARIS-MCP/", env!("CARGO_PKG_VERSION")))
            .build()?;
        let mut session = Self {
            client,
            url,
            version: None,
            session_id: None,
            id: 0,
        };
        let init = session
            .rpc(
                "initialize",
                Some(json!({"protocolVersion":VERSIONS[0],"capabilities":{},
            "clientInfo":{"name":"ARIS","version":env!("CARGO_PKG_VERSION")}})),
            )
            .await?;
        let version = init["protocolVersion"]
            .as_str()
            .context("MCP initialize missing protocolVersion")?;
        ensure!(
            VERSIONS.contains(&version),
            "unsupported MCP protocol revision: {version}"
        );
        ensure!(
            init["capabilities"]["tools"].is_object(),
            "MCP server does not advertise tools"
        );
        session.version = Some(version.to_owned());
        session
            .ack(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        Ok(session)
    }
    fn request(&self, method: reqwest::Method) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .request(method, self.url.clone())
            .header(header::ACCEPT, ACCEPT);
        if let Some(id) = &self.session_id {
            request = request.header("mcp-session-id", id.clone());
        }
        if let Some(version) = &self.version {
            request = request.header("mcp-protocol-version", version);
        }
        request
    }
    async fn ack(&self, message: &Value) -> Result<()> {
        let response = self
            .request(reqwest::Method::POST)
            .json(message)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status() == reqwest::StatusCode::ACCEPTED,
            "MCP notification returned HTTP {}",
            response.status()
        );
        Ok(())
    }
    async fn close(&self) {
        if self.session_id.is_some() {
            // 405 is permitted for servers that manage their own expiry.
            let _ = self
                .request(reqwest::Method::DELETE)
                .timeout(Duration::from_secs(4))
                .send()
                .await;
        }
    }
    async fn rpc(&mut self, method: &str, params: Option<Value>) -> Result<Value> {
        self.id += 1;
        let mut message = json!({"jsonrpc":"2.0","id":self.id,"method":method});
        if let Some(params) = params {
            message["params"] = params;
        }
        let response = self
            .request(reqwest::Method::POST)
            .json(&message)
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status().is_success(),
            "MCP {method} returned HTTP {}",
            response.status()
        );
        if method == "initialize" {
            if let Some(id) = response.headers().get("mcp-session-id") {
                ensure!(
                    !id.is_empty() && id.as_bytes().iter().all(u8::is_ascii_graphic),
                    "invalid MCP session identifier"
                );
                self.session_id = Some(id.clone());
            }
        }
        self.read_reply(response).await
    }
    async fn read_reply(&self, response: Response) -> Result<Value> {
        let mime = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let mut received = 0;
        let mut chunks = response.bytes_stream().map(move |chunk| -> Result<_> {
            let chunk = chunk.map_err(reqwest::Error::without_url)?;
            received += chunk.len();
            ensure!(
                received <= MAX_RESPONSE_BYTES,
                "MCP response exceeds the transport byte budget"
            );
            Ok(chunk)
        });
        let response: Value = match mime.as_str() {
            "application/json" => {
                let mut bytes = Vec::new();
                while let Some(chunk) = chunks.next().await {
                    bytes.extend_from_slice(&chunk?);
                }
                serde_json::from_slice(&bytes)?
            }
            "text/event-stream" => {
                let mut events = chunks.eventsource();
                loop {
                    let event = events
                        .next()
                        .await
                        .context("MCP stream ended before its response")?
                        .map_err(|e| anyhow::anyhow!("invalid MCP event stream: {e}"))?;
                    if event.data.trim().is_empty() {
                        continue;
                    }
                    let msg: Value = serde_json::from_str(&event.data)?;
                    if let Some(method) = msg["method"].as_str() {
                        if msg.get("id").is_some() {
                            let reply = if method == "ping" {
                                json!({"result":{}})
                            } else {
                                json!({"error":{"code":-32601,"message":"Unsupported client method"}})
                            };
                            let mut reply = reply;
                            reply["id"] = msg["id"].clone();
                            reply["jsonrpc"] = json!("2.0");
                            self.ack(&reply).await?;
                        }
                        continue;
                    }
                    break msg;
                }
            }
            _ => bail!("unsupported MCP response media type"),
        };
        ensure!(
            response["jsonrpc"] == "2.0" && response["id"] == self.id,
            "MCP response ID/version mismatch"
        );
        if let Some(error) = response.get("error") {
            bail!(
                "MCP RPC error {}: {}",
                error["code"],
                error["message"].as_str().unwrap_or("unspecified")
            );
        }
        response
            .get("result")
            .cloned()
            .context("MCP response has no result")
    }
    async fn list(&mut self, server: &str) -> Result<Vec<PluginToolDecl>> {
        let mut tools = Vec::new();
        let mut names = HashSet::new();
        let mut cursors = HashSet::new();
        let mut params = None;
        loop {
            let page = self.rpc("tools/list", params.take()).await?;
            for item in page["tools"].as_array().context("invalid MCP tools list")? {
                let name = item["name"].as_str().context("missing MCP tool name")?;
                ensure!(
                    !name.trim().is_empty()
                        && !name.chars().any(char::is_control)
                        && names.insert(name.to_owned()),
                    "empty or duplicate MCP tool name"
                );
                ensure!(
                    item["inputSchema"].is_object() && item["inputSchema"]["type"] == "object",
                    "invalid MCP input schema for {name}"
                );
                tools.push(PluginToolDecl {
                    name: format!("{server}.{name}"),
                    description: item["description"].as_str().unwrap_or(name).to_owned(),
                    parameters: item["inputSchema"].clone(),
                    rhai_fn: None,
                    mcp_server: Some(server.to_owned()),
                    mcp_tool: Some(name.to_owned()),
                });
            }
            if page["nextCursor"].is_null() {
                break;
            }
            let cursor = page["nextCursor"]
                .as_str()
                .context("invalid MCP tools cursor")?;
            ensure!(
                cursors.insert(cursor.to_owned()),
                "MCP tools/list returned a repeated cursor"
            );
            params = Some(json!({"cursor":cursor}));
        }
        Ok(tools)
    }
    async fn call(&mut self, tool: &str, args: Value) -> Result<String> {
        let result = self
            .rpc("tools/call", Some(json!({"name":tool,"arguments":args})))
            .await?;
        ensure!(
            result["content"].is_array(),
            "MCP tool returned no content array"
        );
        if result["isError"] == true {
            bail!("MCP tool reported an error: {}", result["content"]);
        }
        Ok(serde_json::to_string(&result)?)
    }
}

/// Fetch and validate tool schemas during installation. Mounts use this saved
/// catalog without opening network connections or invoking remote tools.
pub async fn discover_mcp_tools(
    servers: &BTreeMap<String, McpServerConfig>,
) -> Result<Vec<PluginToolDecl>> {
    let mut tools = Vec::new();
    for (name, server) in servers {
        ensure!(valid_server_key(name), "invalid MCP server name");
        let discovered = tokio::time::timeout(Duration::from_secs(120), async {
            let mut session = Session::open(server, Network::Public).await?;
            let result = session.list(name).await;
            session.close().await;
            result
        })
        .await
        .context("MCP discovery timed out")??;
        tools.extend(discovered);
    }
    Ok(tools)
}

pub(crate) async fn call_tool(server: &McpServerConfig, tool: &str, args: Value) -> Result<String> {
    tokio::time::timeout(Duration::from_secs(180), async {
        let mut session = Session::open(server, Network::Public).await?;
        let result = session.call(tool, args).await;
        session.close().await;
        result
    })
    .await
    .context("MCP tool call timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    fn config(url: &str) -> McpServerConfig {
        McpServerConfig {
            url: url.to_owned(),
            transport: "http".into(),
        }
    }

    #[test]
    fn public_policy_rejects_credentials_private_networks_and_non_http_manifests() {
        for url in [
            "http://example.org/tool",
            "https://key@example.org/mcp",
            "https://example.org/mcp?key=test",
            "https://example.org/mcp#test",
            "https://127.1/mcp",
            "https://[::ffff:192.168.1.2]/mcp",
            "https://169.254.169.254/mcp",
            "https://[2002:7f00:1::1]/mcp",
            "https://192.0.2.1/mcp",
        ] {
            assert!(config(url).endpoint(Network::Public).is_err(), "{url}");
        }
        assert!(config("https://learn.microsoft.com/api/mcp")
            .endpoint(Network::Public)
            .is_ok());
        assert!(serde_json::from_value::<McpServerConfig>(
            json!({"url":"https://example.com/mcp","headers":{"Authorization":"secret"}})
        )
        .is_err());
        let mut bad = config("https://example.org/mcp");
        bad.transport = "stdio".into();
        assert!(bad.endpoint(Network::Public).is_err());
    }

    #[tokio::test]
    async fn does_not_forward_handshake_or_arguments_to_redirects() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = config(&format!("http://{}/mcp", listener.local_addr().unwrap()));
        let target = format!("http://{}/forward", destination.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 8192];
            socket.read(&mut request).await.unwrap();
            socket.write_all(format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        });
        let result = Session::open(&endpoint, Network::LoopbackFixture).await;
        assert!(matches!(result,Err(e) if e.to_string().contains("307")));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), destination.accept())
                .await
                .is_err()
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn three_handshake_revisions_page_tools_and_call_over_json_and_sse() {
        for version in VERSIONS {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = config(&format!("http://{}/mcp", listener.local_addr().unwrap()));
            let server = tokio::spawn(async move {
                for step in 0..7 {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut stream = BufReader::new(stream);
                    let mut line = String::new();
                    stream.read_line(&mut line).await.unwrap();
                    assert!(line.starts_with(if step == 6 {
                        "DELETE /mcp "
                    } else {
                        "POST /mcp "
                    }));
                    let mut headers = BTreeMap::new();
                    loop {
                        line.clear();
                        assert!(stream.read_line(&mut line).await.unwrap() > 0);
                        if line == "\r\n" {
                            break;
                        }
                        let (k, v) = line.split_once(':').unwrap();
                        headers.insert(k.to_ascii_lowercase(), v.trim().to_owned());
                    }
                    assert!(
                        headers["accept"].contains("application/json")
                            && headers["accept"].contains("text/event-stream")
                    );
                    if step > 0 {
                        assert_eq!(headers["mcp-protocol-version"], version);
                        assert_eq!(headers["mcp-session-id"], "fixture-session");
                    }
                    if step == 6 {
                        stream
                            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                            .await
                            .unwrap();
                        continue;
                    }
                    let mut input = vec![0; headers["content-length"].parse().unwrap()];
                    stream.read_exact(&mut input).await.unwrap();
                    let message: Value = serde_json::from_slice(&input).unwrap();
                    assert_eq!(message["jsonrpc"], "2.0");
                    if step == 1 {
                        assert_eq!(message["method"], "notifications/initialized");
                        assert!(message.get("id").is_none());
                        stream.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                        continue;
                    }
                    let result = match step {
                        0 => {
                            assert_eq!(message["method"], "initialize");
                            assert_eq!(message["params"]["protocolVersion"], VERSIONS[0]);
                            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}})
                        }
                        2 | 3 => {
                            assert_eq!(message["method"], "tools/list");
                            let name = if step == 2 {
                                "read"
                            } else {
                                assert_eq!(message["params"]["cursor"], "page-2");
                                "find"
                            };
                            let mut page = json!({"tools":[{"name":name,"description":"fixture tool","inputSchema":{"type":"object","properties":{"q":{"type":"string"}}}}]});
                            if step == 2 {
                                page["nextCursor"] = json!("page-2");
                            }
                            page
                        }
                        _ => {
                            assert_eq!(message["method"], "tools/call");
                            assert_eq!(
                                message["params"],
                                json!({"name":"find","arguments":{"q":"fixture"}})
                            );
                            json!({"content":[{"type":"text","text":"remote receipt"}],"isError":step == 5})
                        }
                    };
                    let response = json!({"jsonrpc":"2.0","id":message["id"],"result":result});
                    let (mime, body) = if step == 2 || step == 4 {
                        ("text/event-stream", format!("id: fixture\ndata: \n\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}}\n\ndata: {response}\n\n"))
                    } else {
                        ("application/json", response.to_string())
                    };
                    let session_header = if step == 0 {
                        "Mcp-Session-Id: fixture-session\r\n"
                    } else {
                        ""
                    };
                    stream.write_all(format!("HTTP/1.1 200 OK\r\n{session_header}Content-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                }
            });
            let mut session = Session::open(&endpoint, Network::LoopbackFixture)
                .await
                .unwrap();
            let tools = session.list("docs").await.unwrap();
            assert_eq!(
                tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
                ["docs.read", "docs.find"]
            );
            assert_eq!(tools[1].parameters["properties"]["q"]["type"], "string");
            let result = session.call("find", json!({"q":"fixture"})).await.unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&result).unwrap()["content"][0]["text"],
                "remote receipt"
            );
            assert!(session
                .call("find", json!({"q":"fixture"}))
                .await
                .unwrap_err()
                .to_string()
                .contains("remote receipt"));
            session.close().await;
            server.await.unwrap();
        }
    }
}
