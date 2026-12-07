use super::package;
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

pub(super) struct Vendor {
    pub(super) name: String,
    pub(super) version: String,
    pub(super) description: String,
    pub(super) skill_roots: Vec<PathBuf>,
    pub(super) servers: BTreeMap<String, Value>,
}
impl Vendor {
    pub(super) fn read(root: &Path) -> Result<Option<Self>> {
        let list = [
            ".claude-plugin/plugin.json",
            ".codex-plugin/plugin.json",
            "gemini-extension.json",
        ];
        let manifests = list
            .iter()
            .filter(|p| root.join(p).is_file())
            .collect::<Vec<_>>();
        if manifests.is_empty() {
            return Ok(None);
        }
        let mut result = None;
        for manifest in manifests {
            let doc: Value = serde_json::from_slice(&fs::read(root.join(manifest))?)
                .with_context(|| format!("invalid {manifest}"))?;
            let fields = doc
                .as_object()
                .context("extension manifest must be an object")?;
            for (key, value) in fields {
                let metadata = matches!(
                    key.as_str(),
                    "name"
                        | "version"
                        | "description"
                        | "author"
                        | "authors"
                        | "repository"
                        | "homepage"
                        | "license"
                        | "keywords"
                        | "category"
                        | "displayName"
                        | "interface"
                        | "skills"
                        | "mcpServers"
                        | "$schema"
                );
                if !metadata
                    && !value.is_null()
                    && !value.as_object().is_some_and(|o| o.is_empty())
                    && !value.as_array().is_some_and(|a| a.is_empty())
                {
                    bail!("unsupported {manifest} component: {key}");
                }
            }
            for other in [
                "commands",
                "agents",
                "hooks",
                "policies",
                "themes",
                "output-styles",
                "monitors",
                "GEMINI.md",
                "CLAUDE.md",
                ".lsp.json",
                ".app.json",
            ] {
                let p = root.join(other);
                if p.is_file() || (p.is_dir() && fs::read_dir(p)?.next().is_some()) {
                    bail!("unsupported extension component: {other}")
                }
            }
            let name = doc["name"]
                .as_str()
                .context("extension manifest requires a name")?
                .to_owned();
            package::component(&name)?;
            let gemini = *manifest == "gemini-extension.json";
            let mut servers = BTreeMap::new();
            if let Some(config) = doc.get("mcpServers") {
                read_servers(root, config, gemini, &mut servers)?;
            }
            for file in [".mcp.json", "mcp.json"] {
                if root.join(file).is_file() {
                    read_server_file(root, file, gemini, &mut servers)?;
                }
            }
            let locations = match doc.get("skills") {
                None if !root.join("skills").is_dir() => Vec::new(),
                None => vec!["skills"],
                Some(Value::String(s)) => vec![s.as_str()],
                Some(Value::Array(a)) => a
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .context("skills must list package-relative directories")
                    })
                    .collect::<Result<Vec<_>>>()?,
                _ => bail!("skills must list package-relative directories"),
            };
            let mut skill_roots = Vec::new();
            for loc in locations {
                let path = relative(root, loc)?;
                ensure!(path.is_dir(), "declared skills directory does not exist");
                skill_roots.push(path);
            }
            if let Some(prior) = &result {
                let prior: &Vendor = prior;
                ensure!(
                    prior.name == name
                        && prior.skill_roots == skill_roots
                        && prior.servers == servers,
                    "extension manifests disagree about package identity, skills or MCP servers"
                );
            } else {
                result = Some(Self {
                    name,
                    version: doc["version"].as_str().unwrap_or("0.0.0").to_owned(),
                    description: doc["description"].as_str().unwrap_or("").to_owned(),
                    skill_roots,
                    servers,
                });
            }
        }
        Ok(result)
    }
}

fn relative(root: &Path, value: &str) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in value.trim_end_matches('/').split('/') {
        if part != "." {
            package::component(part)?;
            path.push(part);
        }
    }
    Ok(path)
}

fn read_servers(
    root: &Path,
    decl: &Value,
    gemini: bool,
    out: &mut BTreeMap<String, Value>,
) -> Result<()> {
    match decl {
        Value::String(file) => read_server_file(root, file, gemini, out),
        Value::Array(files) => {
            for file in files {
                read_server_file(
                    root,
                    file.as_str()
                        .context("mcpServers must list package-relative JSON files")?,
                    gemini,
                    out,
                )?;
            }
            Ok(())
        }
        Value::Object(_) => add_servers(decl, gemini, out),
        _ => bail!("mcpServers must contain server declarations or package-relative JSON files"),
    }
}

fn read_server_file(
    root: &Path,
    file: &str,
    gemini: bool,
    out: &mut BTreeMap<String, Value>,
) -> Result<()> {
    let path = relative(root, file)?;
    ensure!(
        path.extension().is_some_and(|s| s == "json"),
        "mcpServers must point to a JSON configuration"
    );
    let config: Value =
        serde_json::from_slice(&fs::read(path).context("read package MCP configuration")?)
            .context("invalid MCP configuration JSON")?;
    add_servers(config.get("mcpServers").unwrap_or(&config), gemini, out)
}

fn add_servers(decl: &Value, gemini: bool, out: &mut BTreeMap<String, Value>) -> Result<()> {
    for (name, server) in decl
        .as_object()
        .context("mcpServers must map names to servers")?
    {
        package::component(name)?;
        let fields = server
            .as_object()
            .context("mcpServers entry must be a server configuration")?;
        for key in fields.keys() {
            ensure!(matches!(key.as_str(),"url"|"httpUrl"|"type"), "unsupported mcpServers component {name}.{key}; use a public Streamable HTTP server without credentials");
        }
        let transport = fields
            .get("type")
            .map(|v| v.as_str().context("MCP transport must be a string"))
            .transpose()?;
        ensure!(
            matches!(
                transport,
                None | Some("http" | "streamable-http" | "streamable_http")
            ),
            "unsupported mcpServers transport for {name}; use Streamable HTTP"
        );
        if gemini && transport.is_none() && !fields.contains_key("httpUrl") {
            bail!("unsupported Gemini mcpServers transport for {name}; Gemini uses httpUrl for Streamable HTTP");
        }
        ensure!(
            !(fields.contains_key("url") && fields.contains_key("httpUrl")),
            "mcpServers {name} declares two endpoints"
        );
        let address = fields
            .get("httpUrl")
            .or_else(|| fields.get("url"))
            .and_then(Value::as_str)
            .context("mcpServers requires an HTTPS endpoint")?;
        let url = reqwest::Url::parse(address).context("invalid MCP endpoint")?;
        ensure!(url.scheme()=="https" && url.has_host() && url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none(),
            "mcpServers {name} requires a public HTTPS endpoint without credentials or a query string");
        let normalized = json!({"url":url.as_str(),"type":"http"});
        if let Some(prior) = out.insert(name.clone(), normalized.clone()) {
            ensure!(
                prior == normalized,
                "conflicting mcpServers definitions for {name}"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_manifests_share_one_http_mcp_and_the_same_skill_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".claude-plugin")).unwrap();
        fs::create_dir_all(root.join(".codex-plugin")).unwrap();
        fs::create_dir_all(root.join("skills")).unwrap();
        fs::write(
            root.join(".claude-plugin/plugin.json"),
            r#"{"name":"docs"}"#,
        )
        .unwrap();
        fs::write(
            root.join(".codex-plugin/plugin.json"),
            r#"{"name":"docs","skills":"./skills/","mcpServers":"./.mcp.json"}"#,
        )
        .unwrap();
        fs::write(root.join(".mcp.json"),r#"{"mcpServers":{"learn":{"type":"http","url":"https://learn.microsoft.com/api/mcp"}}}"#).unwrap();
        let v = Vendor::read(root).unwrap().unwrap();
        assert_eq!(v.servers.len(), 1);
        assert_eq!(v.skill_roots, vec![root.join("skills")]);
        assert_eq!(
            v.servers["learn"]["url"],
            "https://learn.microsoft.com/api/mcp"
        );
    }

    #[test]
    fn gemini_streamable_transport_can_install_without_skills() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let manifest = root.join("gemini-extension.json");
        fs::write(&manifest,r#"{"name":"docs","mcpServers":{"learn":{"httpUrl":"https://learn.microsoft.com/api/mcp"}}}"#).unwrap();
        let v = Vendor::read(root).unwrap().unwrap();
        assert!(v.skill_roots.is_empty());
        assert_eq!(v.servers["learn"]["type"], "http");
        for (bad, reason) in [
            (json!({"command":"node"}), "command"),
            (
                json!({"url":"https://learn.microsoft.com/api/mcp"}),
                "httpUrl",
            ),
            (
                json!({"httpUrl":"https://learn.microsoft.com/api/mcp","headers":{"Authorization":"sensitive"}}),
                "headers",
            ),
            (
                json!({"httpUrl":"https://learn.microsoft.com/api/mcp","oauth":{}}),
                "oauth",
            ),
        ] {
            fs::write(
                &manifest,
                json!({"name":"docs","mcpServers":{"learn":bad}}).to_string(),
            )
            .unwrap();
            let message = Vendor::read(root).err().unwrap().to_string();
            assert!(message.contains(reason));
            assert!(!message.contains("sensitive"));
        }
    }
}
