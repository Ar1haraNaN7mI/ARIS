//! Browser-mediated KEI import. Only an expiring authorization code crosses the URL.
use anyhow::{ensure, Context, Result};
use aris_core::{
    kei::{load_kei_config, ModelFamily, ModelProfileConfig},
    Runtime,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::OnceLock,
    time::{Duration, Instant},
};

const VALID_FOR: Duration = Duration::from_secs(600);
const FAILED: &str = "导入失败，请重新发起导入并检查 KEI 服务状态。";

struct Pending {
    state: String,
    verifier: String,
    redirect_uri: String,
    origin: String,
    url: String,
    deadline: Instant,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Pending(Pending),
    Exchanging(String),
    Completed(usize),
    Error(&'static str),
}

#[derive(Default)]
struct ImportState {
    authority: String,
    phase: Phase,
}

impl ImportState {
    fn current(&mut self) -> &Phase {
        if matches!(&self.phase, Phase::Pending(p) if p.deadline <= Instant::now()) {
            self.phase = Phase::Error("登录导入已超时，请重新发起。");
        }
        &self.phase
    }

    fn snapshot(&mut self) -> Value {
        match self.current() {
            Phase::Idle => json!({"status":"idle","message":"","imported_count":0}),
            Phase::Pending(p) => {
                let remaining = p.deadline.saturating_duration_since(Instant::now());
                let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
                json!({"status":"pending","message":"","imported_count":0,"url":p.url,
                       "remaining_secs":seconds.max(1),"import_id":p.state})
            }
            Phase::Exchanging(id) => {
                json!({"status":"exchanging","message":"正在导入模型…","imported_count":0,"import_id":id})
            }
            Phase::Completed(count) => {
                json!({"status":"completed","message":format!("已导入 {count} 个模型"),"imported_count":count})
            }
            Phase::Error(message) => json!({"status":"error","message":message,"imported_count":0}),
        }
    }
}

type ProjectKey = (PathBuf, PathBuf);
fn states() -> &'static Mutex<HashMap<ProjectKey, ImportState>> {
    static STATES: OnceLock<Mutex<HashMap<ProjectKey, ImportState>>> = OnceLock::new();
    STATES.get_or_init(|| Mutex::new(HashMap::new()))
}
fn key(runtime: &Runtime) -> ProjectKey {
    (runtime.outer_home.clone(), runtime.workspace_root.clone())
}
pub fn attach(runtime: &Runtime, authority: &str) {
    let mut all = states().lock();
    let entry = all.entry(key(runtime)).or_default();
    // A listener replacement invalidates redirects to a different loopback port.
    if entry.authority != authority {
        entry.authority = authority.into();
        entry.phase = Phase::Idle;
    }
}

pub fn start(runtime: &Runtime) -> Result<Value> {
    let mut all = states().lock();
    let entry = all
        .get_mut(&key(runtime))
        .context("Open ARIS web/app before importing models")?;
    match entry.current() {
        Phase::Pending(_) => return Ok(entry.snapshot()),
        Phase::Exchanging(_) => anyhow::bail!("正在导入模型，请稍候。"),
        _ => {}
    }
    ensure!(
        !entry.authority.is_empty(),
        "ARIS callback listener is unavailable"
    );
    let config = load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
    let base = reqwest::Url::parse(&config.resolved_base_url())?;
    ensure!(
        base.scheme() == "https"
            || (base.scheme() == "http"
                && matches!(base.host_str(), Some("127.0.0.1" | "localhost"))),
        "KEI import requires HTTPS or a local development server"
    );
    let origin = base.origin().ascii_serialization();
    let verifier = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let state = uuid::Uuid::new_v4().simple().to_string();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let redirect_uri = format!("http://{}/api/kei/import/callback", entry.authority);
    let mut url = reqwest::Url::parse(&format!("{origin}/integrations/aris"))?;
    url.query_pairs_mut()
        .append_pair("redirect_uri", &redirect_uri)
        .append_pair("state", &state)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    entry.phase = Phase::Pending(Pending {
        state,
        verifier,
        redirect_uri,
        origin,
        url: url.to_string(),
        deadline: Instant::now() + VALID_FOR,
    });
    Ok(entry.snapshot())
}

pub fn status(runtime: &Runtime) -> Value {
    states().lock().entry(key(runtime)).or_default().snapshot()
}

pub fn cancel(runtime: &Runtime, import_id: &str) -> Result<Value> {
    let mut all = states().lock();
    let entry = all
        .get_mut(&key(runtime))
        .context("此项目没有正在等待的导入。")?;
    match entry.current() {
        Phase::Pending(p) if p.state == import_id => entry.phase = Phase::Idle,
        Phase::Exchanging(_) => anyhow::bail!("正在导入模型，请稍候。"),
        _ => anyhow::bail!("导入请求已变更或过期，请刷新状态。"),
    }
    Ok(entry.snapshot())
}

#[derive(Deserialize)]
struct ImportedModel {
    id: String,
    family: ModelFamily,
    protocol: aris_llm::LlmProtocol,
    #[serde(default)]
    vision: bool,
}
#[derive(Deserialize)]
struct ImportBundle {
    base_url: String,
    api_key: String,
    models: Vec<ImportedModel>,
}

fn callback_query(raw_path: &str) -> Result<HashMap<String, String>> {
    let parsed = reqwest::Url::parse(&format!("http://127.0.0.1{raw_path}"))?;
    let mut query = HashMap::new();
    // Routing and consumption must never disagree on which project owns a callback.
    for (key, value) in parsed.query_pairs().into_owned() {
        if matches!(key.as_str(), "state" | "code" | "error") {
            ensure!(query.insert(key, value).is_none(), "Ambiguous KEI callback");
        }
    }
    Ok(query)
}

pub fn pending_for(runtime: &Runtime, raw_path: &str) -> bool {
    let Ok(query) = callback_query(raw_path) else {
        return false;
    };
    let mut all = states().lock();
    matches!(all.get_mut(&key(runtime)).map(ImportState::current),
        Some(Phase::Pending(p)) if query.get("state") == Some(&p.state))
}

struct Exchange {
    project: ProjectKey,
    request: Pending,
}

impl Exchange {
    fn claim(runtime: &Runtime, state: &str) -> Result<Self> {
        let project = key(runtime);
        let mut all = states().lock();
        let entry = all.get_mut(&project).context("No active import request")?;
        ensure!(
            matches!(entry.current(), Phase::Pending(p) if p.state == state),
            "Invalid or expired import state"
        );
        let Phase::Pending(request) =
            std::mem::replace(&mut entry.phase, Phase::Exchanging(state.into()))
        else {
            unreachable!("pending state checked while locked")
        };
        Ok(Self { project, request })
    }

    // No lock is held during HTTP. Re-check ownership before any credential
    // or settings write and serialize local commits to the shared KEI file.
    fn finish(&self, runtime: &Runtime, response: Result<ImportBundle>) -> Result<usize> {
        ensure!(self.project == key(runtime), "KEI import project changed");
        let mut all = states().lock();
        let entry = all
            .get_mut(&self.project)
            .context("No active import request")?;
        ensure!(
            matches!(&entry.phase, Phase::Exchanging(id) if id == &self.request.state),
            "KEI import replaced"
        );
        let result = response.and_then(|bundle| save_bundle(runtime, &self.request, bundle));
        entry.phase = match &result {
            Ok(count) => Phase::Completed(*count),
            Err(_) => Phase::Error(FAILED),
        };
        result
    }
}

impl Drop for Exchange {
    fn drop(&mut self) {
        // A cancelled callback future cannot strand the project in "exchanging".
        if let Some(entry) = states().lock().get_mut(&self.project) {
            if matches!(&entry.phase, Phase::Exchanging(id) if id == &self.request.state) {
                entry.phase = Phase::Error(FAILED);
            }
        }
    }
}

pub async fn callback(runtime: &Runtime, raw_path: &str) -> Result<usize> {
    let query = callback_query(raw_path)?;
    let state = query.get("state").context("Missing import state")?;
    let exchange = Exchange::claim(runtime, state)?;
    let result = redeem(&exchange.request, &query).await;
    exchange.finish(runtime, result)
}

async fn redeem(pending: &Pending, query: &HashMap<String, String>) -> Result<ImportBundle> {
    ensure!(!query.contains_key("error"), "KEI import was cancelled");
    let code = query
        .get("code")
        .filter(|v| !v.is_empty() && v.len() <= 512)
        .context("Missing authorization code")?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut response = client
        .post(format!("{}/api/aris/import/redeem",pending.origin))
        .json(&json!({"code":code,"code_verifier":pending.verifier,"redirect_uri":pending.redirect_uri}))
        .send().await?;
    ensure!(
        response.status().is_success(),
        "KEI import redemption returned HTTP {}",
        response.status()
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= 1024 * 1024,
            "KEI import response exceeds 1 MiB"
        );
        bytes.extend_from_slice(&chunk);
    }
    let raw: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        raw.get("success") != Some(&Value::Bool(false)),
        "KEI rejected the import code; restart import"
    );
    Ok(serde_json::from_value(
        raw.get("data").cloned().unwrap_or(raw),
    )?)
}

fn imported_key(reference: &str) -> bool {
    reference.strip_prefix("ARIS_KEY_").is_some_and(|suffix| {
        suffix.len() == 32
            && suffix
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
    })
}

fn upsert_profile(
    profiles: &mut Vec<ModelProfileConfig>,
    model: ImportedModel,
    base_url: &str,
    credential_name: &str,
) {
    let hash = hex::encode(Sha256::digest(
        format!("{base_url}|{}", model.id).as_bytes(),
    ));
    let family = model.family.id();
    let base_id = format!("kei-{family}-{}", &hash[..16]);
    let same_model = |p: &ModelProfileConfig| {
        p.family == model.family && p.model == model.id && p.base_url.as_deref() == Some(base_url)
    };
    // A user may have repurposed a generated ID. Rebinding that ID would
    // silently change both its own backups and any routes pointing at it.
    let mut stable_id = base_id.clone();
    let mut suffix = 1;
    while profiles.iter().any(|p| p.id == stable_id && !same_model(p)) {
        suffix += 1;
        stable_id = format!("{base_id}-{suffix}");
    }
    // The shortcut belongs to the previous import only while it still points
    // at the very same model, endpoint and automatically generated credential.
    let old_key = profiles
        .iter()
        .find(|p| p.id == stable_id && same_model(p))
        .and_then(|p| p.api_key_env.as_deref())
        .filter(|name| imported_key(name))
        .map(str::to_owned);
    let refresh = |p: &mut ModelProfileConfig| {
        if p.model.is_empty() && (p.name.is_empty() || p.name == family) {
            p.name = model.id.clone();
        }
        p.family = model.family;
        p.model = model.id.clone();
        p.base_url = Some(base_url.into());
        p.api_key_env = Some(credential_name.into());
        p.protocol = Some(model.protocol);
        p.vision = model.vision;
    };
    if let Some(alias) = profiles
        .iter_mut()
        .find(|p| p.id == family && p.family == model.family)
    {
        let unbound =
            alias.model.is_empty() && alias.api_key_env.is_none() && alias.base_url.is_none();
        if unbound || (old_key.is_some() && same_model(alias) && alias.api_key_env == old_key) {
            refresh(alias);
        }
    }
    if let Some(profile) = profiles.iter_mut().find(|p| p.id == stable_id) {
        refresh(profile);
    } else {
        let mut profile = ModelProfileConfig::new(model.family, "");
        profile.id = stable_id;
        refresh(&mut profile);
        profiles.push(profile);
    }
}

fn save_bundle(runtime: &Runtime, pending: &Pending, bundle: ImportBundle) -> Result<usize> {
    let returned = reqwest::Url::parse(&bundle.base_url)?;
    ensure!(
        returned.origin().ascii_serialization() == pending.origin,
        "Imported gateway origin does not match the selected KEI server"
    );
    ensure!(
        !bundle.models.is_empty() && bundle.models.len() <= 128,
        "Import must contain 1–128 models"
    );
    ensure!(
        !bundle.api_key.trim().is_empty()
            && !bundle.api_key.contains(['\n', '\r'])
            && bundle.api_key.len() <= 4096,
        "Invalid imported API key"
    );
    let _guard = crate::team_service::lock_kei_write(runtime)?;
    let mut config = load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
    config.base_url = bundle.base_url.clone();
    let credential_name = crate::team_service::new_credential_name();
    config.api_key_env = credential_name.clone();
    let count = bundle.models.len();
    for model in bundle.models {
        ensure!(
            !model.id.trim().is_empty()
                && model.id.len() <= 256
                && !model.id.chars().any(char::is_control),
            "Invalid imported model ID"
        );
        upsert_profile(
            &mut config.profiles,
            model,
            &bundle.base_url,
            &credential_name,
        );
    }
    crate::team_service::publish_kei(runtime, &config, Some(&bundle.api_key))?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aris_core::{kei::save_kei_config, AppConfig};
    use aris_llm::DeepSeekClient;
    use aris_tools::ToolRegistry;
    use std::sync::Arc;

    fn project(root: &tempfile::TempDir, folder: &str, owner: Option<&Runtime>) -> Arc<Runtime> {
        let mut config = AppConfig::builtin_default();
        config.paths.outer_home = root.path().join("home").display().to_string();
        assert_eq!(
            config.resolve_outer_home().unwrap(),
            root.path().join("home")
        );
        config.agent.scheduler_enabled = false;
        config.ctm.enabled = false;
        config.kei.base_url = "https://import.invalid/v1".into();
        let client = DeepSeekClient::new(config.to_llm_config(String::new())).unwrap();
        let tools = Arc::new(ToolRegistry::new());
        let path = root.path().join(folder);
        let runtime = match owner {
            Some(host) => Runtime::bootstrap_project(config, path, client, tools, host),
            None => Runtime::bootstrap(config, path, client, tools),
        }
        .unwrap();
        attach(&runtime, "127.0.0.1:12345");
        runtime
    }

    fn bundle(exchange: &Exchange) -> ImportBundle {
        ImportBundle {
            base_url: format!("{}/v1", exchange.request.origin),
            api_key: "offline-test-key".into(),
            models: vec![ImportedModel {
                id: "offline-model".into(),
                family: ModelFamily::Gpt,
                protocol: aris_llm::LlmProtocol::Responses,
                vision: false,
            }],
        }
    }

    #[tokio::test]
    async fn pending_import_resumes_without_resetting_the_link_or_expiry() {
        let root = tempfile::tempdir().unwrap();
        let rt = project(&root, "first", None);
        let first = start(&rt).unwrap();
        assert_eq!(first["status"], "pending");
        let url = reqwest::Url::parse(first["url"].as_str().unwrap()).unwrap();
        let query: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(query["state"], first["import_id"].as_str().unwrap());
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(
            query["redirect_uri"],
            "http://127.0.0.1:12345/api/kei/import/callback"
        );
        assert_eq!(query.len(), 4);
        let verifier = {
            let mut all = states().lock();
            let Phase::Pending(p) = &mut all.get_mut(&key(&rt)).unwrap().phase else {
                panic!()
            };
            p.deadline = Instant::now() + Duration::from_secs(95);
            p.verifier.clone()
        };
        assert_eq!(
            query["code_challenge"],
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
        );
        attach(&rt, "127.0.0.1:12345");
        for resumed in [status(&rt), start(&rt).unwrap()] {
            assert_eq!(resumed["url"], first["url"]);
            assert_eq!(resumed["import_id"], first["import_id"]);
            assert!((1..=95).contains(&resumed["remaining_secs"].as_u64().unwrap()));
            assert!(!resumed.to_string().contains(&verifier));
        }
    }

    #[tokio::test]
    async fn cancel_and_expiry_reject_old_callbacks_and_do_not_touch_other_projects() {
        let root = tempfile::tempdir().unwrap();
        let a = project(&root, "first", None);
        let b = project(&root, "second", Some(&a));
        let first = start(&a).unwrap();
        let other = start(&b).unwrap();
        let id = first["import_id"].as_str().unwrap();
        let redirect = format!("/api/kei/import/callback?state={id}&error=access_denied");
        assert!(pending_for(&a, &redirect));
        assert!(!pending_for(&b, &redirect));
        assert!(!pending_for(&a, &format!("{redirect}&state=again")));
        assert!(cancel(&b, id).is_err());
        assert_eq!(cancel(&a, id).unwrap()["status"], "idle");
        assert!(!pending_for(&a, &redirect));
        let next = start(&a).unwrap();
        assert_ne!(next["import_id"], first["import_id"]);
        assert!(callback(&a, &redirect).await.is_err());
        assert!(cancel(&a, id).is_err());
        assert_eq!(status(&a)["import_id"], next["import_id"]);
        assert_eq!(status(&b)["url"], other["url"]);
        {
            let mut all = states().lock();
            let Phase::Pending(p) = &mut all.get_mut(&key(&a)).unwrap().phase else {
                panic!()
            };
            p.deadline = Instant::now();
        }
        let expired = next["import_id"].as_str().unwrap();
        assert!(cancel(&a, expired).is_err());
        assert!(Exchange::claim(&a, expired).is_err());
        let result = status(&a);
        assert_eq!(result["status"], "error");
        assert!(result.get("url").is_none());
        assert_ne!(start(&a).unwrap()["import_id"], next["import_id"]);
    }

    #[tokio::test]
    async fn claimed_import_has_one_owner_and_a_stale_exchange_cannot_publish() {
        let root = tempfile::tempdir().unwrap();
        let rt = project(&root, "first", None);
        let initial = start(&rt).unwrap();
        let id = initial["import_id"].as_str().unwrap();
        let exchange = Exchange::claim(&rt, id).unwrap();
        let waiting = status(&rt);
        assert_eq!(waiting["status"], "exchanging");
        assert!(waiting.get("url").is_none());
        assert!(start(&rt).is_err());
        assert!(Exchange::claim(&rt, id).is_err());
        assert!(cancel(&rt, id).is_err());
        attach(&rt, "127.0.0.1:23456");
        let next = start(&rt).unwrap();
        assert!(exchange.finish(&rt, Ok(bundle(&exchange))).is_err());
        assert!(exchange
            .finish(&rt, Err(anyhow::anyhow!("stale response")))
            .is_err());
        drop(exchange);
        assert_eq!(status(&rt)["import_id"], next["import_id"]);
        assert!(!rt.outer_home.join("kei.json").exists());
        let current = Exchange::claim(&rt, next["import_id"].as_str().unwrap()).unwrap();
        assert_eq!(current.finish(&rt, Ok(bundle(&current))).unwrap(), 1);
        drop(current);
        let result = status(&rt);
        assert_eq!(result["status"], "completed");
        assert_eq!(result["imported_count"], 1);
        assert!(result.get("url").is_none());
        assert!(!result.to_string().contains("offline-test-key"));
        assert_eq!(
            load_kei_config(&rt.outer_home, &rt.config.kei)
                .unwrap()
                .profile("gpt")
                .unwrap()
                .model,
            "offline-model"
        );
    }

    #[tokio::test]
    async fn reimport_rotates_the_automatic_alias_and_keeps_both_sets_of_tuning() {
        let root = tempfile::tempdir().unwrap();
        let rt = project(&root, "first", None);
        let sibling = project(&root, "second", Some(&rt));
        let local = project(&root, "local", Some(&rt));
        local.llm.set_backend(aris_llm::LlmBackend::Ollama);
        local.llm.set_model("local-model");
        local.llm.set_api_key("local-credential");
        rt.start_scheduler();
        sibling.start_scheduler();
        local.start_scheduler();
        let import = || {
            let first = start(&rt).unwrap();
            Exchange::claim(&rt, first["import_id"].as_str().unwrap()).unwrap()
        };
        let old = import();
        old.finish(&rt, Ok(bundle(&old))).unwrap();
        let active_turn = sibling.llm.config();
        assert_eq!(active_turn.model, "offline-model");
        assert_eq!(active_turn.protocol, aris_llm::LlmProtocol::Responses);
        let mut config = load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
        let mut backup = ModelProfileConfig::new(ModelFamily::Gpt, "backup-model");
        backup.id = "backup".into();
        backup.base_url = Some(config.base_url.clone());
        backup.vision = true;
        config.profiles.push(backup);
        for p in config
            .profiles
            .iter_mut()
            .filter(|p| p.model == "offline-model")
        {
            p.name = format!("定制-{}", p.id);
            p.temperature = Some(if p.id == "gpt" { 0.2 } else { 0.8 });
            p.extra_body = Some(json!({"tag":p.id}));
            p.instructions = "报告要求".into();
            p.fallback_profile_ids = vec!["backup".into()];
            p.max_tokens = Some(8192);
            p.thinking = Some(true);
        }
        save_kei_config(&rt.outer_home, &config).unwrap();
        let new = import();
        let mut incoming = bundle(&new);
        incoming.models[0].vision = true;
        incoming.models[0].protocol = aris_llm::LlmProtocol::ChatCompletions;
        incoming.api_key = "rotated-offline-key".into();
        new.finish(&rt, Ok(incoming)).unwrap();
        let after = load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
        assert_ne!(after.api_key_env, config.api_key_env);
        assert_eq!(after.profiles.len(), config.profiles.len());
        assert_eq!(rt.llm.config().api_key, "rotated-offline-key");
        assert_eq!(active_turn.api_key, "offline-test-key");
        assert_eq!(sibling.llm.config().api_key, "rotated-offline-key");
        assert_eq!(
            sibling.llm.config().protocol,
            aris_llm::LlmProtocol::ChatCompletions
        );
        assert_eq!(local.llm.config().model, "local-model");
        assert_eq!(local.llm.config().api_key, "local-credential");
        let imported: Vec<_> = after
            .profiles
            .iter()
            .filter(|p| p.model == "offline-model")
            .collect();
        assert_eq!(imported.len(), 2);
        let snapshot = kei(&rt, "kei/config", json!({})).await.unwrap();
        for p in imported {
            assert_eq!(
                snapshot["profile_status"][p.id.as_str()],
                json!({"state":"ready", "key_source":"profile", "model":"offline-model",
                    "protocol":"chat_completions"})
            );
            let mut expected = config.profile(&p.id).unwrap();
            expected.api_key_env = Some(after.api_key_env.clone());
            expected.protocol = Some(aris_llm::LlmProtocol::ChatCompletions);
            expected.vision = true;
            assert_eq!(json!(p), json!(expected));
        }
    }

    async fn kei(rt: &Arc<Runtime>, method: &str, params: Value) -> Result<Value> {
        crate::team_service::dispatch(rt.clone(), method, &params)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn failover_order_survives_legacy_edits_and_rejects_stale_or_invalid_writes() {
        let root = tempfile::tempdir().unwrap();
        let rt = project(&root, "routes", None);
        kei(&rt, "kei/credential", json!({"api_key":"fixture-only-key"}))
            .await
            .unwrap();
        let initial = kei(&rt,"kei/update",json!({"profiles":[
            {"id":"gpt","family":"gpt","model":"main","instructions":"private-note","extra_body":{"tag":"private-field"}},
            {"id":"a","family":"gpt","model":"first"},
            {"id":"b","family":"gpt","model":"second"},
            {"id":"unbound","family":"gpt","model":"unbound","api_key_env":"ARIS_KEY_UNAVAILABLE_TEST_ONLY"}
        ]})).await.unwrap();
        let edited = kei(&rt,"kei/failover",json!({
            "profile_id":"codex","revision":initial["revision"],"fallback_profile_ids":["b","unbound","a"]
        })).await.unwrap();
        assert_ne!(initial["revision"], edited["revision"]);
        assert_eq!(
            edited["profiles"][0]["fallback_profile_ids"],
            json!(["b", "unbound", "a"])
        );
        assert_eq!(edited["profile_status"]["unbound"]["state"], "missing_key");
        for secret in ["fixture-only-key", "private-note", "private-field"] {
            assert!(!edited.to_string().contains(secret));
        }
        let config = crate::team_planner::optimizer_config(&rt).unwrap();
        assert_eq!(config.model, "main");
        assert_eq!(
            config
                .fallbacks
                .iter()
                .map(|ep| ep.model.as_deref().unwrap())
                .collect::<Vec<_>>(),
            ["second", "first"]
        );
        for params in [
            json!({"profile_id":"gpt","revision":initial["revision"],"fallback_profile_ids":[]}),
            json!({"profile_id":"gpt","fallback_profile_ids":["gpt"]}),
            json!({"profile_id":"gpt","fallback_profile_ids":["a","a"]}),
            json!({"profile_id":"gpt","fallback_profile_ids":["missing"]}),
            json!({"profile_id":"gpt","fallback_profile_ids":null}),
            json!({"profile_id":"gpt"}),
        ] {
            assert!(kei(&rt, "kei/failover", params).await.is_err());
        }
        assert_eq!(
            kei(&rt, "kei/config", json!({})).await.unwrap()["revision"],
            edited["revision"]
        );
        let mut legacy = edited["profiles"].clone();
        legacy[0]
            .as_object_mut()
            .unwrap()
            .remove("fallback_profile_ids");
        legacy[0]["name"] = json!("主模型");
        let saved = kei(
            &rt,
            "kei/update",
            json!({"revision":edited["revision"],"profiles":legacy}),
        )
        .await
        .unwrap();
        assert_eq!(
            saved["profiles"][0]["fallback_profile_ids"],
            json!(["b", "unbound", "a"])
        );
        let reordered = kei(
            &rt,
            "kei/failover",
            json!({
                "profile_id":"gpt","revision":saved["revision"],"fallback_profile_ids":["a","b"]
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            reordered["profiles"][0]["fallback_profile_ids"],
            json!(["a", "b"])
        );
        let mut current = reordered["profiles"].clone();
        current[0]["fallback_profile_ids"] = json!([]);
        let cleared = kei(
            &rt,
            "kei/update",
            json!({"revision":reordered["revision"],"profiles":current}),
        )
        .await
        .unwrap();
        assert_eq!(cleared["profiles"][0]["fallback_profile_ids"], json!([]));
        assert!(crate::team_planner::optimizer_config(&rt)
            .unwrap()
            .fallbacks
            .is_empty());
        let config = load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
        assert_eq!(config.profiles[0].instructions, "private-note");
        assert_eq!(
            config.profiles[0].extra_body.as_ref().unwrap()["tag"],
            "private-field"
        );
    }

    #[tokio::test]
    async fn profile_readiness_separates_gateway_and_independent_keys() {
        let root = tempfile::tempdir().unwrap();
        let rt = project(&root, "first", None);
        let mut config = rt.config.kei.clone();
        config.api_key_env = crate::team_service::new_credential_name();
        save_kei_config(&rt.outer_home, &config).unwrap();
        let own = crate::team_service::new_credential_name();
        let missing = crate::team_service::new_credential_name();
        aris_core::credentials::save_named_api_key(&rt.outer_home, &own, "local-only-secret")
            .unwrap();
        let profiles = json!([
            {"id":"main","family":"gpt","model":"gateway-opaque"},
            {"id":"own","family":"gemini","model":" custom-name ","api_key_env":own,
                "base_url":"https://personal.invalid/v1","extra_body":{"token":"private-field"}},
            {"id":"shared","family":"gemini","model":"second-name","api_key_env":own,
                "base_url":"https://personal.invalid/v1/responses"},
            {"id":"missing","family":"gpt","model":"custom-name","api_key_env":missing}
        ]);
        let before = kei(&rt, "kei/update", json!({"profiles":profiles}))
            .await
            .unwrap();
        assert_eq!(before["configured"], false);
        assert_eq!(before["profiles"][1]["model"], " custom-name ");
        let status = &before["profile_status"];
        assert_eq!(
            status["main"],
            json!({"state":"missing_key","key_source":"gateway"})
        );
        assert_eq!(
            status["own"],
            json!({"state":"ready","key_source":"profile",
            "model":"custom-name","protocol":"chat_completions"})
        );
        assert_eq!(status["shared"]["protocol"], "responses");
        assert_eq!(
            status["missing"],
            json!({"state":"missing_key","key_source":"profile"})
        );

        let after = kei(
            &rt,
            "kei/credential",
            json!({"api_key":"gateway-only-secret","revision":before["revision"]}),
        )
        .await
        .unwrap();
        assert_eq!(after["configured"], true);
        assert_eq!(
            after["profile_status"]["main"],
            json!({"state":"ready","key_source":"gateway",
            "model":"gateway-opaque","protocol":"responses"})
        );
        for id in ["own", "shared", "missing"] {
            assert_eq!(after["profile_status"][id], status[id]);
        }
        assert_eq!(rt.llm.config().api_key, "local-only-secret");
        let text = after.to_string();
        assert!(!text.contains("only-secret") && !text.contains("private-field"));
        std::fs::remove_file(rt.outer_home.join("credentials.d").join(own)).unwrap();
        let lost = kei(&rt, "kei/config", json!({})).await.unwrap();
        assert_ne!(lost["revision"], after["revision"]);
        assert_eq!(lost["profile_status"]["main"]["state"], "ready");
        for id in ["own", "shared"] {
            assert_eq!(lost["profile_status"][id]["state"], "missing_key");
        }
        assert!(rt.llm.config().api_key.is_empty());
    }

    #[tokio::test]
    async fn profile_readiness_respects_environment_without_editing_the_catalog() {
        // Isolate process-wide overrides from all other test runtimes.
        const CHILD: &str = "ARIS_TEST_KEI_PROFILE_KEY";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "kei_import::tests::profile_readiness_respects_environment_without_editing_the_catalog",
                ])
                .env(CHILD, "env-only-secret")
                .env("KEI_MODEL_GLM", "env-model")
                .env_remove("KEI_MODEL_KIMI")
                .env_remove("KEI_BASE_URL")
                .env_remove("ARIS_BASE_URL")
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let rt = project(&root, "first", None);
        let mut config = rt.config.kei.clone();
        config.base_url.clear();
        config.api_key_env = CHILD.to_owned();
        config.profiles = serde_json::from_value(json!([
            {"id":"env","family":"glm","model":"","base_url":"https://local.invalid/v1"},
            {"id":"empty","family":"kimi","model":"","base_url":"https://local.invalid/v1"},
            {"id":"no_url","family":"glm","model":"known"},
            {"id":"pinned","family":"glm","model":"fixed","protocol":"responses",
                "base_url":"https://local.invalid/v1","api_key_env":CHILD}
        ]))
        .unwrap();
        save_kei_config(&rt.outer_home, &config).unwrap();
        let snapshot = kei(&rt, "kei/config", json!({})).await.unwrap();
        let status = &snapshot["profile_status"];
        assert_eq!(
            status["env"],
            json!({"state":"ready","key_source":"gateway",
            "model":"env-model","protocol":"chat_completions"})
        );
        assert_eq!(status["empty"]["state"], "missing_model");
        assert_eq!(status["no_url"]["state"], "invalid");
        assert_eq!(
            status["pinned"],
            json!({"state":"ready","key_source":"profile",
            "model":"fixed","protocol":"responses"})
        );
        assert_eq!(snapshot["profiles"][0]["model"], "");
        assert!(!snapshot.to_string().contains("env-only-secret"));
        let stored = std::fs::read_to_string(rt.outer_home.join("kei.json")).unwrap();
        assert!(!stored.contains("env-model"));
    }

    #[tokio::test]
    async fn shared_settings_and_key_rotation_refresh_chat_and_reject_stale_updates() {
        let root = tempfile::tempdir().unwrap();
        let a = project(&root, "first", None);
        let b = project(&root, "second", Some(&a));
        a.start_scheduler();
        b.start_scheduler();
        let key = kei(&a, "kei/credential", json!({"api_key":"offline-a"}))
            .await
            .unwrap();
        let first = kei(
            &a,
            "kei/update",
            json!({
                "revision":key["revision"],
                "profiles":[{"id":"gpt","family":"gpt","model":"first","protocol":"responses",
                    "extra_body":{"private":"server-only-value"},"instructions":"server-only-text"}]
            }),
        )
        .await
        .unwrap();
        assert!(first["revision"].is_string());
        assert_ne!(key["revision"], first["revision"]);
        assert!(!first.to_string().contains("offline-a"));
        assert!(!first.to_string().contains("server-only"));
        assert_eq!(first["effective_model"]["name"], "first");
        assert_eq!(first["effective_model"]["ready"], true);
        assert_eq!(b.llm.config().api_key, "offline-a");
        assert_eq!(b.llm.config().model, "first");
        assert_eq!(
            crate::team_service::kei_status(&b).unwrap()["revision"],
            first["revision"]
        );

        let mut profiles = first["profiles"].clone();
        profiles[0]["model"] = json!("second");
        let next = kei(
            &b,
            "kei/update",
            json!({"revision":first["revision"],"profiles":profiles}),
        )
        .await
        .unwrap();
        assert_eq!(a.llm.config().model, "second");
        let private = load_kei_config(&a.outer_home, &a.config.kei)
            .unwrap()
            .profile("gpt")
            .unwrap();
        assert_eq!(private.instructions, "server-only-text");
        assert_eq!(private.extra_body.unwrap()["private"], "server-only-value");
        let rotated = kei(
            &b,
            "kei/credential",
            json!({"api_key":"offline-b","revision":next["revision"]}),
        )
        .await
        .unwrap();
        assert_ne!(rotated["revision"], next["revision"]);
        assert_eq!(a.llm.config().api_key, "offline-b");
        assert!(!rotated.to_string().contains("offline-b"));
        assert!(kei(
            &a,
            "kei/update",
            json!({"profiles":[],"revision":next["revision"]})
        )
        .await
        .is_err());
        assert!(kei(&a, "kei/credential", json!({"api_key":"invalid\nkey"}))
            .await
            .is_err());
        assert!(kei(
            &a,
            "kei/update",
            json!({"base_url":"https://user:secret@invalid.test/v1"})
        )
        .await
        .is_err());
        assert_eq!(a.llm.config().api_key, "offline-b");
        assert_eq!(
            crate::team_service::kei_status(&a).unwrap()["revision"],
            rotated["revision"]
        );

        // Missing named references must not silently use an unrelated global key.
        std::fs::write(
            a.outer_home.join("credentials.env"),
            "KEI_API_KEY=unrelated\n",
        )
        .unwrap();
        let config = load_kei_config(&a.outer_home, &a.config.kei).unwrap();
        std::fs::remove_file(a.outer_home.join("credentials.d").join(&config.api_key_env)).unwrap();
        let missing = crate::team_service::kei_status(&a).unwrap();
        assert_ne!(missing["revision"], rotated["revision"]);
        assert_eq!(missing["configured"], false);
        assert_eq!(missing["effective_model"]["ready"], false);
        assert!(a.llm.config().api_key.is_empty());
        assert_eq!(a.llm.config().model, "second");
    }

    #[tokio::test]
    async fn pinned_chat_preserves_the_selected_profile_and_its_own_credentials() {
        let root = tempfile::tempdir().unwrap();
        let a = project(&root, "first", None);
        let b = project(&root, "second", Some(&a));
        a.start_scheduler();
        b.start_scheduler();
        b.llm.set_model("pinned");
        let name = crate::team_service::new_credential_name();
        aris_core::credentials::save_named_api_key(&a.outer_home, &name, "private-key").unwrap();
        kei(&a, "kei/credential", json!({"api_key":"default-key"}))
            .await
            .unwrap();
        let profiles = json!([
            {"id":"gpt","family":"gpt","model":"default"},
            {"id":"mine","family":"gemini","model":"pinned","api_key_env":name,
             "base_url":"https://personal.invalid/v1"}
        ]);
        kei(&a, "kei/update", json!({"profiles":profiles}))
            .await
            .unwrap();
        assert_eq!(a.llm.config().model, "default");
        assert_eq!(b.llm.config().model, "pinned");
        assert_eq!(b.llm.config().api_key, "private-key");
        kei(&a, "kei/credential", json!({"api_key":"next-default"}))
            .await
            .unwrap();
        assert_eq!(a.llm.config().api_key, "next-default");
        assert_eq!(b.llm.config().api_key, "private-key");
        // Another account offers the same upstream model ID. Do not take it.
        kei(
            &a,
            "kei/update",
            json!({"profiles":[profiles[0],
            {"id":"other","family":"gemini","model":"pinned"}]}),
        )
        .await
        .unwrap();
        assert_eq!(b.llm.config().model, "pinned");
        assert!(!b.llm.is_ready());
        kei(&a, "kei/update", json!({"profiles":profiles}))
            .await
            .unwrap();
        assert_eq!(b.llm.config().api_key, "private-key");
    }

    #[tokio::test]
    async fn switching_services_drops_imported_secrets_and_keeps_direct_credentials() {
        let root = tempfile::tempdir().unwrap();
        let a = project(&root, "first", None);
        let b = project(&root, "second", Some(&a));
        let c = project(&root, "third", Some(&a));
        a.start_scheduler();
        b.start_scheduler();
        c.start_scheduler();
        c.llm.set_model("offline-model");
        c.llm.set_api_key("independent-key");
        a.rotate_shared_kei_key("", "shared-key");
        assert_eq!(b.llm.config().api_key, "shared-key");
        assert_eq!(c.llm.config().api_key, "independent-key");
        a.rotate_shared_kei_key("shared-key", "");

        let first = start(&a).unwrap();
        let claim = Exchange::claim(&a, first["import_id"].as_str().unwrap()).unwrap();
        claim.finish(&a, Ok(bundle(&claim))).unwrap();
        assert_eq!(b.llm.config().api_key, "offline-test-key");
        assert_eq!(c.llm.config().api_key, "independent-key");
        let params = json!({"backend":"ollama","base_url":"http://127.0.0.1:11434/v1",
            "model":"local-model","temperature":0.4,"max_tokens":2048,"thinking":false});
        crate::model_service::dispatch(&a, "model/update", &params)
            .await
            .unwrap()
            .unwrap();
        for rt in [&a, &b] {
            assert!(rt.llm.config().api_key.is_empty());
            assert!(rt.llm.config().model_family.is_none());
            assert_eq!(rt.llm.config().model, "local-model");
        }
        assert_eq!(c.llm.config().api_key, "independent-key");
    }

    #[test]
    fn reimport_keeps_a_repurposed_id_and_allocates_an_independent_clean_route() {
        let mut profiles = vec![];
        let add = |profiles: &mut Vec<ModelProfileConfig>| {
            upsert_profile(
                profiles,
                ImportedModel {
                    id: "original".into(),
                    family: ModelFamily::Gpt,
                    protocol: aris_llm::LlmProtocol::Responses,
                    vision: false,
                },
                "https://import.invalid/v1",
                "ARIS_KEY_00000000000000000000000000000001",
            )
        };
        add(&mut profiles);
        profiles[0].model = "changed".into();
        profiles[0].fallback_profile_ids = vec!["other".into()];
        let custom = json!(profiles[0]);
        add(&mut profiles);
        add(&mut profiles);
        assert_eq!(profiles.len(), 2);
        assert_eq!(json!(profiles[0]), custom);
        assert_ne!(profiles[0].id, profiles[1].id);
        assert_eq!(profiles[1].model, "original");
        assert!(profiles[1].fallback_profile_ids.is_empty());
    }

    #[test]
    fn reimport_does_not_rebind_custom_aliases_or_different_models() {
        let seed = || ImportedModel {
            id: "offline-model".into(),
            family: ModelFamily::Gpt,
            protocol: aris_llm::LlmProtocol::Responses,
            vision: false,
        };
        let base = "https://import.invalid/v1";
        let mut original = vec![ModelProfileConfig::new(ModelFamily::Gpt, "")];
        upsert_profile(
            &mut original,
            seed(),
            base,
            "ARIS_KEY_00000000000000000000000000000001",
        );
        for case in [
            "different_model",
            "different_origin",
            "custom_key",
            "same_manual_binding",
            "no_stable_id",
            "default_key",
        ] {
            let mut profiles = original.clone();
            match case {
                "different_model" => profiles[0].model = "unrelated".into(),
                "different_origin" => {
                    profiles[0].base_url = Some("https://other.invalid/v1".into())
                }
                "custom_key" => profiles[0].api_key_env = Some("CUSTOM_KEY".into()),
                "same_manual_binding" => profiles
                    .iter_mut()
                    .for_each(|p| p.api_key_env = Some("ARIS_KEY_CUSTOM".into())),
                "no_stable_id" => profiles.truncate(1),
                "default_key" => profiles[0].api_key_env = None,
                _ => unreachable!(),
            }
            let alias = json!(profiles[0]);
            upsert_profile(
                &mut profiles,
                seed(),
                base,
                "ARIS_KEY_00000000000000000000000000000002",
            );
            assert_eq!(json!(profiles[0]), alias, "{case}");
        }
    }

    #[tokio::test]
    async fn rejected_or_interrupted_callback_allows_immediate_restart() {
        let root = tempfile::tempdir().unwrap();
        let rt = project(&root, "first", None);
        let first = start(&rt).unwrap();
        let id = first["import_id"].as_str().unwrap();
        let path = format!("/api/kei/import/callback?state={id}&error=access_denied");
        assert!(callback(&rt, &path).await.is_err());
        assert_eq!(status(&rt)["status"], "error");
        let next = start(&rt).unwrap();
        drop(Exchange::claim(&rt, next["import_id"].as_str().unwrap()).unwrap());
        assert_eq!(status(&rt)["status"], "error");
        assert_eq!(start(&rt).unwrap()["status"], "pending");
    }

    #[test]
    fn pkce_uses_url_safe_sha256() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }
}
