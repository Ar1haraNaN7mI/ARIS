use super::*;
use aris_core::{credentials::load_named_api_key, AppConfig, KeiConfig};

fn fixture() -> (tempfile::TempDir, Arc<Runtime>, KeiConfig, Value) {
    let root = tempfile::tempdir().unwrap();
    let mut app = AppConfig::builtin_default();
    let workspace = root.path().join("workspace");
    let home = root.path().join("home");
    fs::create_dir_all(&workspace).unwrap();
    app.paths.outer_home = home.display().to_string();
    app.agent.scheduler_enabled = false;
    let rt = Runtime::open_for_inspection(app, workspace).unwrap();
    let mut config = KeiConfig::default();
    config.api_key_env = new_credential_name();
    save_named_api_key(&home, &config.api_key_env, "shared-secret").unwrap();
    config.profiles = serde_json::from_value(json!([
        {"id":"gpt","family":"gpt","model":"selected-model","name":"原档案",
         "base_url":"https://kei-code.com","protocol":"responses",
         "api_key_env":new_credential_name(),"vision":true,"max_tokens":32768,"thinking":true,
         "temperature":0.2,"extra_body":{"mode":"private-extra"},"instructions":"private-role",
         "fallback_profile_ids":["backup-b","backup-a"]},
        {"id":"backup-a","family":"glm","model":"backup-a","vision":true,"base_url":"https://kei-code.com/v1"},
        {"id":"backup-b","family":"kimi","model":"backup-b","vision":true,"base_url":"https://kei-code.com/v1"},
        {"id":"custom","family":"gpt","model":"other","base_url":"https://kei-code.com.example/v1"}
    ])).unwrap();
    save_kei_config(&home, &config).unwrap();
    let revision = config_snapshot(&rt, &config).unwrap()["revision"].clone();
    let request = json!({"workspace":rt.workspace_root.display().to_string(),
        "revision":revision,"profile_id":"codex","api_key":"recovery-secret"});
    (root, rt, config, request)
}

#[test]
fn clones_missing_key_profile_without_mutating_the_gateway_or_losing_private_settings() {
    let (_root, rt, before, request) = fixture();
    let chat = rt.llm.config();
    let response = create(&rt, &request).unwrap();
    let id = response["profile_id"].as_str().unwrap();
    let config = load_kei_config(&rt.outer_home, &rt.config.kei).unwrap();
    assert_eq!(config.api_key_env, before.api_key_env);
    assert_eq!(config.base_url, before.base_url);
    assert_eq!(config.key(&rt.outer_home).as_deref(), Some("shared-secret"));
    assert_eq!(rt.llm.config().api_key, chat.api_key);
    assert_eq!(rt.llm.config().model, chat.model);
    assert_eq!(config.profiles.len(), before.profiles.len() + 1);
    assert_eq!(
        json!(&config.profiles[..before.profiles.len()]),
        json!(before.profiles)
    );
    let copy = config.profile(id).unwrap();
    let mut expected = before.profile("gpt").unwrap();
    expected.id = copy.id.clone();
    expected.name = copy.name.clone();
    expected.api_key_env = copy.api_key_env.clone();
    expected.base_url = Some("https://kei-code.com/v1".into());
    assert_eq!(json!(copy), json!(expected));
    let route = copy.resolve(&config, &chat, &rt.outer_home).unwrap();
    assert_eq!(route.api_key, "recovery-secret");
    assert_eq!(route.fallbacks.len(), 2);
    assert_eq!(response["workspace"], request["workspace"]);
    assert_ne!(response["config"]["revision"], request["revision"]);
    assert_eq!(
        response["config"]["profile_status"]["gpt"]["state"],
        "missing_key"
    );
    assert_eq!(response["config"]["profile_status"][id]["state"], "ready");
    assert_eq!(
        response["config"]["profile_status"][id]["key_source"],
        "profile"
    );
    for private in [
        "private-extra",
        "private-role",
        "recovery-secret",
        "shared-secret",
    ] {
        assert!(!response.to_string().contains(private));
    }
    assert!(!fs::read_to_string(rt.outer_home.join("kei.json"))
        .unwrap()
        .contains("recovery-secret"));
    assert!(create(&rt, &request).is_err(), "stale revision");
    assert_eq!(
        fs::read_dir(rt.outer_home.join("credentials.d"))
            .unwrap()
            .count(),
        2
    );
}

#[test]
fn rejects_wrong_workspace_custom_gateways_duplicate_key_and_malformed_payloads_before_writing() {
    let (_root, rt, _, request) = fixture();
    let path = rt.outer_home.join("kei.json");
    let initial = fs::read(&path).unwrap();
    for patch in [
        json!({"workspace":"stale"}),
        json!({"profile_id":"custom"}),
        json!({"profile_id":"missing"}),
        json!({"profile_id":"backup-a","api_key":"shared-secret"}),
        json!({"profile_id":"recovery-secret"}),
        json!({"api_key":"recovery-secret\n"}),
        json!({"api_key":" "}),
        json!({"api_key":{"value":"recovery-secret"}}),
        json!({"revision":null}),
        json!({"base_url":"https://evil.invalid"}),
        json!({"api_key_env":"CUSTOM_API_KEY"}),
    ] {
        let mut params = request.clone();
        params
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let error = create(&rt, &params).unwrap_err();
        assert!(!format!("{error:#}").contains("recovery-secret"));
    }
    assert_eq!(fs::read(&path).unwrap(), initial);
    assert_eq!(
        fs::read_dir(rt.outer_home.join("credentials.d"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn failed_publication_removes_only_the_fresh_reference() {
    let root = tempfile::tempdir().unwrap();
    let name = new_credential_name();
    assert!(with_credential(root.path(), &name, "new-secret", || {
        assert!(load_named_api_key(root.path(), &name).is_some());
        Err(anyhow!("simulated publish failure"))
    })
    .is_err());
    assert!(load_named_api_key(root.path(), &name).is_none());
    save_named_api_key(root.path(), &name, "preexisting").unwrap();
    assert!(with_credential(root.path(), &name, "replacement", || Ok(())).is_err());
    assert_eq!(
        load_named_api_key(root.path(), &name).as_deref(),
        Some("preexisting")
    );
}
