use super::*;
use crate::tests::RuntimeFixture;
use aris_llm::{ChatMessage, DeepSeekClient, LlmBackend, LlmProtocol};

fn route() -> LlmConfig {
    LlmConfig {
        base_url: "https://kei-code.com/v1".into(),
        backend: LlmBackend::Kei,
        api_key: "private-fixture-key".into(),
        model: "private-model".into(),
        ..Default::default()
    }
}

#[test]
fn aliases_share_keys_without_merging_models_gateways_or_workspaces() {
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    let primary = route();
    let alias = LlmConfig {
        protocol: LlmProtocol::Responses,
        base_url: "https://KEI-CODE.COM:443/v1/responses/".into(),
        ..primary.clone()
    };
    let other_model = LlmConfig {
        model: "second".into(),
        ..primary.clone()
    };
    let other_key = LlmConfig {
        api_key: "unrelated-key".into(),
        ..primary.clone()
    };
    let other_gateway = LlmConfig {
        base_url: "https://mirror.invalid/v1".into(),
        ..primary.clone()
    };
    let candidates = [&primary, &alias, &other_model, &other_key, &other_gateway];
    let idle = rt.route_load(&candidates);
    assert_eq!(
        idle.iter().map(|s| s.key_group).collect::<Vec<_>>(),
        [0, 0, 0, 3, 4]
    );
    assert!(!directory(rt).exists());
    let gate = rt.project_attempt_gate(None).unwrap();
    let mut first = gate.acquire(&primary.model, true).unwrap();
    let mut second = gate.acquire(&other_model.model, true).unwrap();
    first.dispatched(&RouteIdentity::for_config(&alias).unwrap());
    second.dispatched(&RouteIdentity::for_config(&other_model).unwrap());
    let active = rt.route_load(&candidates);
    assert_eq!(
        active
            .iter()
            .map(|s| (s.active_key, s.active_model))
            .collect::<Vec<_>>(),
        [(2, 1), (2, 1), (2, 1), (0, 0), (0, 0)]
    );
    for marker in fs::read_dir(directory(rt)).unwrap().flatten() {
        let body = fs::read(marker.path()).unwrap();
        assert_eq!(body.len(), 64);
        assert!(!marker
            .file_name()
            .to_string_lossy()
            .contains(&primary.api_key));
        for private in [&primary.model, &primary.api_key, &primary.base_url] {
            assert!(!String::from_utf8_lossy(&body).contains(private.as_str()));
        }
    }
    let other_dir = rt.workspace_root.join("nested");
    fs::create_dir_all(&other_dir).unwrap();
    let other = Runtime::open_for_inspection(rt.config.clone(), other_dir).unwrap();
    assert_eq!(other.route_load(&candidates), idle);
    first.not_dispatched();
    assert_eq!(rt.route_load(&candidates)[0].active_model, 0);
    assert_eq!(rt.route_load(&candidates)[0].active_key, 1);
    drop(second);
    assert_eq!(rt.route_load(&candidates), idle);
    assert_eq!(fs::read_dir(directory(rt)).unwrap().count(), 0);
    assert_eq!(rt.project_budget().unwrap().requests, 0);
}

#[test]
fn live_child_exit_releases_only_its_own_marker() {
    const ID: &str = "ARIS_INTERNAL_LOAD_FIXTURE_ID";
    let config = route();
    if let Ok(id) = std::env::var(ID) {
        let id = Uuid::parse_str(&id).unwrap();
        let root = std::env::temp_dir().join(format!("aris-personalization-{id}"));
        let mut settings = crate::AppConfig::builtin_default();
        settings.paths.outer_home = root.join("outer").display().to_string();
        let rt = Runtime::open_for_inspection(settings, root.join("workspace")).unwrap();
        assert_eq!(rt.route_load(&[&config])[0].active_key, 1);
        let me = Request::start(
            &directory(&rt),
            &RouteIdentity::for_config(&config).unwrap(),
        )
        .unwrap();
        assert_eq!(rt.route_load(&[&config])[0].active_key, 2);
        std::mem::forget(me);
        return;
    }
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    let name = rt
        .outer_home
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let id = name.strip_prefix("aris-personalization-").unwrap();
    let me = Request::start(&directory(rt), &RouteIdentity::for_config(&config).unwrap()).unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!(
                "{}::live_child_exit_releases_only_its_own_marker",
                module_path!().split_once("::").unwrap().1
            ),
        ])
        .env(ID, id)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(fs::read_dir(directory(rt)).unwrap().count(), 2);
    assert_eq!(rt.route_load(&[&config])[0].active_key, 1);
    drop(me);
    assert_eq!(fs::read_dir(directory(rt)).unwrap().count(), 0);
}

#[tokio::test]
async fn sees_a_physical_request_until_abandoned_and_marker_errors_do_not_block() {
    let f = RuntimeFixture::new(Default::default(), false);
    let rt = &f.runtime;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = LlmConfig {
        base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        protocol: LlmProtocol::ChatCompletions,
        ..route()
    };
    let client = DeepSeekClient::new(config.clone())
        .unwrap()
        .with_attempt_gate(rt.project_attempt_gate(None));
    client.set_send_local_api_key(true);
    let messages = [ChatMessage::user("local probe")];
    {
        let call = client.complete_once(&messages, &[]);
        tokio::pin!(call);
        tokio::select! {
            socket = listener.accept() => { let _ = socket.unwrap(); },
            _ = &mut call => panic!("ended before socket opened"),
            _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => panic!("loopback unavailable"),
        }
        assert_eq!(rt.route_load(&[&config])[0].active_model, 1);
    }
    assert_eq!(rt.route_load(&[&config])[0].active_model, 0);
    fs::remove_dir(directory(rt)).unwrap();
    fs::write(directory(rt), b"unavailable").unwrap();
    let mut permit = rt
        .project_attempt_gate(None)
        .unwrap()
        .acquire(&config.model, false)
        .unwrap();
    permit.dispatched(&RouteIdentity::for_config(&config).unwrap());
    permit.not_dispatched();
    assert_eq!(rt.route_load(&[&config])[0].active_key, 0);
    assert_eq!(fs::read(directory(rt)).unwrap(), b"unavailable");
}
