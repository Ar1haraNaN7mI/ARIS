//! Rhai sandbox with compiled-AST cache and safe host bridges.

use parking_lot::Mutex;
use rhai::{CallFnOptions, Dynamic, Engine, Map, NativeCallContext, Scope, AST};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RhaiError {
    #[error("rhai: {0}")]
    Script(String),
}

/// Host context exposed to plugin scripts (outer-safe proxies only).
#[derive(Debug, Clone)]
pub struct HostBridge {
    pub cwd: PathBuf,
    pub outer_home: PathBuf,
    pub plugin_root: PathBuf,
}

impl Default for HostBridge {
    fn default() -> Self {
        Self {
            cwd: PathBuf::from("."),
            outer_home: PathBuf::from("."),
            plugin_root: PathBuf::from("."),
        }
    }
}

pub struct PluginSandbox {
    engine: Engine,
    cache: Mutex<HashMap<u64, Arc<AST>>>,
}

impl PluginSandbox {
    pub fn new() -> Self {
        let mut engine = Engine::new();
        engine.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
        engine.set_max_operations(200_000);
        engine.set_max_string_size(256 * 1024);
        engine.set_max_array_size(10_000);
        engine.set_max_map_size(10_000);
        register_host_api(&mut engine);
        Self {
            engine,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Compile-check a script without executing plugin tools (used on mount).
    pub fn validate_script(&self, script: &str) -> Result<(), RhaiError> {
        if script.trim().is_empty() {
            return Ok(());
        }
        self.compile_cached(script)?;
        Ok(())
    }

    pub fn invalidate_cache(&self) {
        self.cache.lock().clear();
    }

    pub fn validate_exports(
        &self,
        script: &str,
        tools: &[crate::loader::PluginToolDecl],
    ) -> Result<(), RhaiError> {
        let ast = self.compile_cached(script)?;
        for tool in tools {
            let name = tool.rhai_fn.as_deref().unwrap_or(&tool.name);
            if !ast.iter_functions().any(|f| {
                f.name == name && f.params.len() == 1 && f.access == rhai::FnAccess::Public
            }) {
                return Err(RhaiError::Script(format!(
                    "tool {} requires a public function {name}(args)",
                    tool.name
                )));
            }
        }
        Ok(())
    }

    fn compile_cached(&self, script: &str) -> Result<Arc<AST>, RhaiError> {
        let hash = fxhash(script);
        if let Some(ast) = self.cache.lock().get(&hash).cloned() {
            return Ok(ast);
        }
        let ast = self
            .engine
            .compile(script)
            .map_err(|e| RhaiError::Script(e.to_string()))?;
        let ast = Arc::new(ast);
        self.cache.lock().insert(hash, ast.clone());
        Ok(ast)
    }

    pub fn call_fn_with_host(
        &self,
        script: &str,
        fn_name: &str,
        args_json: &Value,
        host: &HostBridge,
    ) -> Result<String, RhaiError> {
        let ast = self.compile_cached(script)?;
        let mut scope = Scope::new();
        scope.push("HOST_CWD", host.cwd.to_string_lossy().to_string());
        scope.push("HOST_OUTER", host.outer_home.to_string_lossy().to_string());
        scope.push(
            "HOST_PLUGIN_ROOT",
            host.plugin_root.to_string_lossy().to_string(),
        );

        let options = || CallFnOptions::new().with_tag(host.clone());
        let dyn_arg = json_to_dynamic(args_json);
        let result = self
            .engine
            .call_fn_with_options::<Dynamic>(
                options(),
                &mut scope,
                ast.as_ref(),
                fn_name,
                (dyn_arg,),
            )
            .or_else(|error| {
                if !matches!(
                    error.as_ref(),
                    rhai::EvalAltResult::ErrorMismatchDataType(..)
                        | rhai::EvalAltResult::ErrorFunctionNotFound(..)
                ) {
                    return Err(error);
                }
                let s = args_json.to_string();
                self.engine
                    .call_fn_with_options::<Dynamic>(
                        options(),
                        &mut scope,
                        ast.as_ref(),
                        fn_name,
                        (s,),
                    )
                    .or_else(|_| {
                        let input = args_json
                            .get("input")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        self.engine.call_fn_with_options::<Dynamic>(
                            options(),
                            &mut scope,
                            ast.as_ref(),
                            fn_name,
                            (input,),
                        )
                    })
            })
            .map_err(|e| RhaiError::Script(e.to_string()))?;
        Ok(dynamic_to_string(result))
    }
}

impl Default for PluginSandbox {
    fn default() -> Self {
        Self::new()
    }
}

fn register_host_api(engine: &mut Engine) {
    // host_log(msg) — debug aid (no filesystem side effects)
    engine.register_fn("host_log", |msg: &str| {
        tracing::info!(target: "aris_plugin", "plugin host_log: {msg}");
        Dynamic::UNIT
    });

    // host_cwd() — current working directory string
    engine.register_fn("host_cwd", |ctx: NativeCallContext| {
        ctx.tag()
            .and_then(|tag| tag.read_lock::<HostBridge>())
            .map(|host| host.cwd.to_string_lossy().into_owned())
            .unwrap_or_default()
    });

    // host_read_text(path) — read text only under plugin root / outer / cwd (size capped)
    engine.register_fn(
        "host_read_text",
        |ctx: NativeCallContext, path: &str| -> String {
            match resolve_read(&ctx, path).and_then(|p| safe_read_text(&p)) {
                Ok(s) => s,
                Err(e) => format!("host_read_text error: {e}"),
            }
        },
    );

    // host_list_dir(path) — list entries (capped) under allowed roots
    engine.register_fn(
        "host_list_dir",
        |ctx: NativeCallContext, path: &str| -> rhai::Array {
            match resolve_read(&ctx, path).and_then(|p| safe_list_dir(&p)) {
                Ok(items) => items.into_iter().map(Dynamic::from).collect(),
                Err(e) => vec![Dynamic::from(format!("error: {e}"))],
            }
        },
    );
}

fn resolve_read(ctx: &NativeCallContext, path: &str) -> Result<PathBuf, String> {
    let host = ctx
        .tag()
        .and_then(|v| v.read_lock::<HostBridge>())
        .ok_or("missing host context")?;
    let path = host
        .cwd
        .join(path)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let inside = |root: &Path| root.canonicalize().is_ok_and(|root| path.starts_with(root));
    if inside(&host.plugin_root) || (inside(&host.cwd) && !inside(&host.outer_home)) {
        Ok(path)
    } else {
        Err("path outside plugin or workspace".into())
    }
}

fn safe_read_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > 256 * 1024 {
        return Err("file too large (>256KiB)".into());
    }
    std::fs::read_to_string(path).map_err(|e| e.to_string())
}

fn safe_list_dir(path: &Path) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        out.push(entry.file_name().to_string_lossy().to_string());
        if out.len() >= 200 {
            out.push("…".into());
            break;
        }
    }
    out.sort();
    Ok(out)
}

fn fxhash(s: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn json_to_dynamic(value: &Value) -> Dynamic {
    match value {
        Value::Null => Dynamic::UNIT,
        Value::Bool(b) => Dynamic::from(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Dynamic::from(i)
            } else if let Some(f) = n.as_f64() {
                Dynamic::from(f)
            } else {
                Dynamic::from(n.to_string())
            }
        }
        Value::String(s) => Dynamic::from(s.clone()),
        Value::Array(arr) => {
            let list: rhai::Array = arr.iter().map(json_to_dynamic).collect();
            Dynamic::from(list)
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                out.insert(k.clone().into(), json_to_dynamic(v));
            }
            Dynamic::from(out)
        }
    }
}

fn dynamic_to_string(value: Dynamic) -> String {
    if value.is_unit() {
        return String::new();
    }
    if let Ok(s) = value.clone().into_string() {
        return s;
    }
    if let Some(map) = value.clone().try_cast::<Map>() {
        return format!("{map:?}");
    }
    format!("{value}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_read_resolves_against_the_invoking_workspace_and_plugin() {
        let root = std::env::temp_dir().join(format!(
            "aris-plugin-host-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let host = HostBridge {
            cwd: root.join("project"),
            outer_home: root.join("project/aris-home"),
            plugin_root: root.join("project/aris-home/plugins/one"),
        };
        std::fs::create_dir_all(&host.plugin_root).unwrap();
        for (directory, name, value) in [
            (&host.cwd, "report", "workspace"),
            (&host.plugin_root, "format", "plugin"),
            (&host.outer_home, "settings", "private"),
        ] {
            std::fs::write(directory.join(name), value).unwrap();
        }
        let sandbox = PluginSandbox::new();
        let read = |path: &str| {
            sandbox
                .call_fn_with_host(
                    "fn inspect(args) { host_read_text(args.path) }",
                    "inspect",
                    &serde_json::json!({"path":path}),
                    &host,
                )
                .unwrap()
        };
        assert_eq!(read("report"), "workspace");
        assert_eq!(read("aris-home/plugins/one/format"), "plugin");
        assert!(read("aris-home/settings").contains("outside plugin or workspace"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn downloadable_campaign_plugin_returns_numeric_metrics_and_undefined_denominators() {
        let source = include_str!("../../../examples/extensions/campaign-metrics/main.rhai");
        let sandbox = PluginSandbox::new();
        let calculate = |input| -> Value {
            let result = sandbox
                .call_fn_with_host(source, "calculate", &input, &HostBridge::default())
                .unwrap();
            serde_json::from_str(&result).unwrap()
        };
        let result = calculate(
            serde_json::json!({"ad_spend":1200, "leads":60, "customers":12, "revenue":3600}),
        );
        for (name, expected) in [
            ("cpl", 20.0),
            ("cpa", 100.0),
            ("roas", 3.0),
            ("lead_conversion_percent", 20.0),
        ] {
            assert_eq!(result[name].as_f64(), Some(expected));
        }
        let zero =
            calculate(serde_json::json!({"ad_spend":0, "leads":0, "customers":0, "revenue":0}));
        assert!(zero.as_object().unwrap().values().all(Value::is_null));
    }
}
