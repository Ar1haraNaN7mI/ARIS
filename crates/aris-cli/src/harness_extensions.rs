//! Real local extension management, shared by authenticated web and stdio RPC.
use crate::app_server::RpcFailure;
use aris_core::Runtime;
use aris_plugin::PluginRegistry;
use aris_skill::SkillCatalog;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

type RpcResult = Result<Value, RpcFailure>;
static MUTATIONS: OnceLock<parking_lot::Mutex<()>> = OnceLock::new();

fn internal(error: impl std::fmt::Display) -> RpcFailure {
    RpcFailure::internal(error.to_string())
}
fn required<'a>(params: &'a Value, field: &str) -> Result<&'a str, RpcFailure> {
    params
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| RpcFailure::invalid_params(format!("{field} must be a nonempty string")))
}
fn catalogs(runtime: &Runtime) -> Result<(Arc<PluginRegistry>, Arc<SkillCatalog>), RpcFailure> {
    let plugins = runtime
        .plugins
        .read()
        .clone()
        .ok_or_else(|| internal("ARIS plugin registry is unavailable"))?;
    let skills = runtime
        .skills
        .read()
        .clone()
        .ok_or_else(|| internal("ARIS skill catalog is unavailable"))?;
    Ok((plugins, skills))
}

pub(crate) fn snapshot(runtime: &Runtime) -> RpcResult {
    let (plugins, skills) = catalogs(runtime)?;
    let skills = skills
        .management_list()
        .map_err(internal)?
        .into_iter()
        .map(|(summary, enabled)| {
            let required = summary.name == aris_skill::scientific_workflow::NAME;
            let mut item = serde_json::to_value(summary).expect("skill summary serializes");
            item["enabled"] = json!(enabled);
            item["required"] = json!(required);
            item
        })
        .collect::<Vec<_>>();
    let plugins = plugins
        .management_list(&runtime.outer_home.join("plugins"))
        .map_err(internal)?;
    Ok(json!({"plugins":plugins,"skills":skills,"install_root":runtime.outer_home.join("plugins")}))
}

pub(crate) async fn install(runtime: &Runtime, params: &Value) -> RpcResult {
    use crate::extension_install::{self, Kind};
    let kind = match required(params, "kind")? {
        "skill" => Kind::Skill,
        "plugin" => Kind::Plugin,
        _ => return Err(RpcFailure::invalid_params("kind must be skill or plugin")),
    };
    let revision = params
        .get("ref")
        .map(|value| {
            value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| RpcFailure::invalid_params("ref must be a nonempty string"))
        })
        .transpose()?;
    let (plugins, skills) = catalogs(runtime)?;
    let installed = extension_install::install(
        required(params, "source")?,
        kind,
        revision,
        &runtime.outer_home,
        &runtime.workspace_root,
        plugins.clone(),
        skills.clone(),
    )
    .await
    .map_err(|err| internal(format!("{err:#}")))?;
    let mut prompt = runtime.prompt.write();
    prompt.set_section("skills", skills.catalog_prompt_section());
    prompt.set_section("plugins", plugins.catalog_prompt_section());
    drop(prompt);
    let mut result = snapshot(runtime)?;
    result["installed"] = json!(installed);
    Ok(result)
}

pub(crate) fn dispatch(runtime: &Arc<Runtime>, method: &str, params: &Value) -> Option<RpcResult> {
    if method == "extensions/list" {
        return Some(snapshot(runtime));
    }
    if method == "skills/read" {
        return Some((|| {
            let (_, skills) = catalogs(runtime)?;
            let name = required(params, "name")?;
            let record = skills
                .inspect(name)
                .ok_or_else(|| RpcFailure::invalid_params(format!("unknown skill: {name}")))?;
            // Read disk so a deleted/unreadable skill never masquerades as a successful stale read.
            let content = std::fs::read_to_string(&record.summary.path).map_err(internal)?;
            Ok(json!({"name":name,"path":record.summary.path,"content":content}))
        })());
    }
    if !matches!(
        method,
        "plugins/install"
            | "plugins/enable"
            | "plugins/disable"
            | "plugins/uninstall"
            | "skills/enable"
            | "skills/disable"
            | "extensions/reload"
    ) {
        return None;
    }
    Some((|| {
        let _guard = MUTATIONS.get_or_init(Default::default).lock();
        let (plugins, skills) = catalogs(runtime)?;
        let mut warnings = Vec::new();
        let operation = (|| -> Result<(), RpcFailure> {
            match method {
                "plugins/install" => {
                    let path = PathBuf::from(required(params, "path")?);
                    if !path.is_absolute() {
                        return Err(RpcFailure::invalid_params(
                            "use an absolute local plugin directory path",
                        ));
                    }
                    plugins
                        .install_from_path(&path, &runtime.outer_home.join("plugins"))
                        .map_err(internal)?;
                }
                "plugins/enable" | "plugins/disable" => plugins
                    .set_enabled(required(params, "id")?, method == "plugins/enable")
                    .map_err(internal)?,
                "plugins/uninstall" => plugins
                    .uninstall(required(params, "id")?, &runtime.outer_home.join("plugins"))
                    .map_err(internal)?,
                "skills/enable" | "skills/disable" => skills
                    .set_enabled(required(params, "name")?, method == "skills/enable")
                    .map_err(internal)?,
                "extensions/reload" => {
                    skills.discover_observed(
                        &runtime.workspace_root,
                        &runtime.outer_home,
                        Some(&runtime.workspace_root.join("outer/bundled-skills")),
                        |event| {
                            if event.status == aris_skill::SkillLoadStatus::Error {
                                warnings.push(format!(
                                    "{}: {}",
                                    event.path.display(),
                                    event.message.unwrap_or_default()
                                ));
                            }
                        },
                    );
                    plugins.reload_all(&plugins.roots());
                }
                _ => unreachable!(),
            }
            Ok(())
        })();
        // Replace any bootstrap prompt cache immediately; per-turn routing also
        // consults the same live registries and their generation counters.
        let mut prompt = runtime.prompt.write();
        prompt.set_section("skills", skills.catalog_prompt_section());
        prompt.set_section("plugins", plugins.catalog_prompt_section());
        drop(prompt);
        operation?;
        let mut value = snapshot(runtime)?;
        value["warnings"] = json!(warnings);
        Ok(value)
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aris_core::AppConfig;
    use aris_llm::DeepSeekClient;
    use aris_tools::ToolRegistry;

    struct Fixture {
        root: PathBuf,
        runtime: Option<Arc<Runtime>>,
    }
    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("aris-extensions-test-{}", uuid::Uuid::new_v4()));
            let mut config = AppConfig::builtin_default();
            config.paths.outer_home = root.join("outer").display().to_string();
            config.agent.scheduler_enabled = false;
            config.ctm.enabled = false;
            let llm = DeepSeekClient::new(config.to_llm_config("fixture-key".into())).unwrap();
            let tools = Arc::new(ToolRegistry::new());
            let runtime = Runtime::bootstrap(config, root.clone(), llm, tools.clone()).unwrap();
            let skills = Arc::new(SkillCatalog::new(runtime.outer_home.join("meta")));
            let plugins = Arc::new(PluginRegistry::new(tools, runtime.outer_home.join("meta")));
            plugins.attach_skills(skills.clone());
            plugins.discover_and_load(&[runtime.outer_home.join("plugins")]);
            runtime.attach_skills(skills);
            runtime.attach_plugins(plugins);
            let source = root.join("package");
            std::fs::create_dir_all(source.join("skills/helper")).unwrap();
            std::fs::write(source.join("plugin.json"), json!({"id":"fixture","name":"Fixture","version":"1.0","entry":"main.rhai","tools":[{"name":"echo","description":"fixture"}]}).to_string()).unwrap();
            std::fs::write(
                source.join("main.rhai"),
                "fn echo(args) { \"fixture tool\" }",
            )
            .unwrap();
            std::fs::write(source.join("skills/helper/SKILL.md"), "---\nname: fixture-helper\ndescription: Use fixture tools.\n---\nReal instructions.").unwrap();
            Self {
                root,
                runtime: Some(runtime),
            }
        }
        fn runtime(&self) -> &Arc<Runtime> {
            self.runtime.as_ref().unwrap()
        }
        fn call(&self, method: &str, params: Value) -> RpcResult {
            dispatch(self.runtime(), method, &params).unwrap()
        }
        fn install(&self) -> Value {
            self.call("plugins/install", json!({"path":self.root.join("package")}))
                .unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.runtime.take();
            let root = self.root.canonicalize().unwrap();
            let temp = std::env::temp_dir().canonicalize().unwrap();
            assert_eq!(root.parent(), Some(temp.as_path()));
            assert!(root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("aris-extensions-test-"));
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[tokio::test]
    async fn rpc_changes_real_tools_skills_and_persistent_activation() {
        let fixture = Fixture::new();
        let installed = fixture.install();
        assert_eq!(installed["plugins"][0]["mounted"], true);
        assert!(fixture.runtime().tools.get("plugin.fixture.echo").is_some());
        assert_eq!(installed["skills"][0]["name"], "fixture-helper");
        let disabled = fixture
            .call("plugins/disable", json!({"id":"fixture"}))
            .unwrap();
        assert_eq!(disabled["plugins"][0]["enabled"], false);
        assert_eq!(disabled["skills"].as_array().unwrap().len(), 0);
        assert!(fixture.runtime().tools.get("plugin.fixture.echo").is_none());
        let persisted = std::fs::read_to_string(
            fixture
                .runtime()
                .outer_home
                .join("meta/plugins-disabled.json"),
        )
        .unwrap();
        assert!(persisted.contains("fixture"));
        fixture
            .call("plugins/enable", json!({"id":"fixture"}))
            .unwrap();
        fixture
            .call("skills/disable", json!({"name":"fixture-helper"}))
            .unwrap();
        assert!(fixture
            .runtime()
            .skills
            .read()
            .as_ref()
            .unwrap()
            .get("fixture-helper")
            .is_none());
        assert!(fixture
            .call("skills/read", json!({"name":"fixture-helper"}))
            .unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("Real instructions."));
        fixture
            .call("plugins/uninstall", json!({"id":"fixture"}))
            .unwrap();
        assert!(!fixture
            .runtime()
            .outer_home
            .join("plugins/fixture")
            .exists());
        assert!(fixture.root.join("package/plugin.json").exists());
    }

    #[tokio::test]
    async fn unified_install_executes_rhai_and_loads_complete_skill_in_a_new_catalog() {
        let fixture = Fixture::new();
        let rt = fixture.runtime();
        let (plugins, skills) = catalogs(rt).unwrap();
        aris_skill::register_skill_tools(&rt.tools, skills.clone());
        let spelling = fixture.root.join("check-style");
        std::fs::create_dir_all(spelling.join("references")).unwrap();
        std::fs::write(spelling.join("SKILL.md"),"---\nname: check-style\ndescription: Check a fixture.\n---\nRead references/rules.txt to review the copy.").unwrap();
        std::fs::write(
            spelling.join("references/rules.txt"),
            "Keep verified facts.",
        )
        .unwrap();
        let payload = json!({"source":spelling,"kind":"skill"});
        let response =
            crate::app_server::dispatch_http(rt.clone(), "extensions/install", payload.clone())
                .await;
        assert_eq!(
            response["result"]["installed"],
            json!({"kind":"skill","names":["check-style"]}),
            "{response}"
        );
        let (_sender, cancel) = tokio::sync::watch::channel(false);
        let ctx = aris_tools::ToolContext {
            agent_id: "operator".into(),
            cwd: fixture.root.clone(),
            outer_home: rt.outer_home.clone(),
            workspace_outer: rt.workspace_outer.clone(),
            cancel,
        };
        let instructions = rt
            .tools
            .get("skill_load")
            .unwrap()
            .call(json!({"name":"check-style"}), &ctx)
            .await
            .unwrap();
        assert!(instructions.contains("Read references/rules.txt"));
        let session = SkillCatalog::new(rt.outer_home.join("meta"));
        session.discover(&rt.workspace_root, &rt.outer_home, None);
        let record = session.get("check-style").unwrap();
        assert_eq!(
            std::fs::read_to_string(
                record
                    .summary
                    .path
                    .parent()
                    .unwrap()
                    .join("references/rules.txt")
            )
            .unwrap(),
            "Keep verified facts."
        );
        std::fs::write(
            spelling.join("SKILL.md"),
            "---\nname: check-style\n---\nUpdated review instructions.",
        )
        .unwrap();
        install(rt, &payload).await.unwrap();
        assert!(skills.get("check-style").unwrap().body.contains("Updated"));
        std::fs::write(spelling.join("SKILL.md"), "---\nname: check-style\n---\n").unwrap();
        assert!(install(rt, &payload).await.is_err());
        assert!(skills.get("check-style").unwrap().body.contains("Updated"));
        let response = install(
            rt,
            &json!({"kind":"plugin","source":fixture.root.join("package")}),
        )
        .await
        .unwrap();
        assert_eq!(response["installed"]["names"], json!(["fixture"]));
        assert!(plugins.ids().contains(&"fixture".into()));
        let reply = rt
            .tools
            .get("plugin.fixture.echo")
            .unwrap()
            .call(json!({}), &ctx)
            .await
            .unwrap();
        assert!(reply.contains("fixture tool"));
    }

    #[tokio::test]
    async fn skills_only_vendor_adapters_report_unsupported_components() {
        for descriptor in [
            ".claude-plugin/plugin.json",
            ".codex-plugin/plugin.json",
            "gemini-extension.json",
        ] {
            let fixture = Fixture::new();
            let source = fixture.root.join("vendor");
            let manifest = source.join(descriptor);
            std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
            std::fs::create_dir_all(source.join("skills/v-help")).unwrap();
            std::fs::write(
                source.join("skills/v-help/SKILL.md"),
                "---\nname: v-help\n---\nBundled vendor instructions.",
            )
            .unwrap();
            std::fs::write(&manifest, r#"{"name":"vendor","version":"1"}"#).unwrap();
            let payload = json!({"kind":"plugin","source":source});
            let reply = install(fixture.runtime(), &payload).await.unwrap();
            assert_eq!(reply["installed"]["names"], json!(["vendor"]));
            let broken =
                r#"{"name":"vendor","mcpServers":{"analytics":{"command":"unavailable"}}}"#;
            std::fs::write(&manifest, broken).unwrap();
            assert!(install(fixture.runtime(), &payload)
                .await
                .unwrap_err()
                .message
                .contains("mcpServers"));
            assert!(catalogs(fixture.runtime())
                .unwrap()
                .1
                .get("v-help")
                .is_some());
        }
    }

    #[tokio::test]
    async fn invalid_paths_and_unknown_extensions_return_errors() {
        let fixture = Fixture::new();
        let existing_tools = fixture.runtime().tools.names();
        assert_eq!(
            fixture
                .call("plugins/install", json!({"path":"relative/path"}))
                .unwrap_err()
                .code,
            -32602
        );
        assert!(fixture
            .call(
                "plugins/install",
                json!({"path":fixture.root.join("missing")})
            )
            .is_err());
        assert!(fixture
            .call("plugins/enable", json!({"id":"unknown"}))
            .is_err());
        assert!(fixture
            .call("skills/disable", json!({"name":"unknown"}))
            .is_err());
        assert!(fixture
            .call("skills/read", json!({"name":"unknown"}))
            .is_err());
        assert_eq!(fixture.runtime().tools.names(), existing_tools);
    }
}
