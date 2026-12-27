use super::{protocol_tests::receive_json_with_auth, DeepSeekClient};
use crate::{
    AttemptRoute, AttemptStatus, ChatMessage, LlmBackend, LlmConfig, LlmEndpoint, LlmError,
    LlmProtocol, LlmRequestOptions, ModelFamily, ToolFunctionSpec, ToolSpec,
};
use parking_lot::Mutex;
use serde_json::json;
use std::time::Duration;
use tokio::{
    io::AsyncWriteExt,
    net::TcpListener,
    sync::{mpsc, watch},
    time::timeout,
};

mod attempt_gate;

const CHAT: &str = "chat/completions";
const SUCCESS: &str = r#"{"model":"reported-alt","choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":3}}"#;

fn profiles(base: &str, protocol: Option<LlmProtocol>) -> LlmConfig {
    let mut primary = LlmConfig {
        base_url: base.into(),
        backend: LlmBackend::Kei,
        model_family: Some(ModelFamily::Gpt),
        api_key: "fixture-main".into(),
        model: "opaque-first".into(),
        extra_body: Some(json!({"metadata":{"owner":"primary-only"}})),
        ..Default::default()
    }
    .with_protocol(protocol);
    let alternate = LlmConfig {
        api_key: "fixture-backup".into(),
        model: "opaque-next".into(),
        thinking: false,
        temperature: 0.5,
        max_tokens: 1024,
        extra_body: Some(json!({"metadata":{"owner":"backup-only"}})),
        fallbacks: vec![LlmEndpoint::new(base)],
        ..primary.clone()
    };
    primary
        .fallbacks
        .push(LlmEndpoint::from_kei_profile(alternate));
    primary
}

async fn fixture(protocol: Option<LlmProtocol>) -> (DeepSeekClient, TcpListener) {
    fixture_with_timeout(protocol, Duration::from_secs(10)).await
}

async fn fixture_with_timeout(
    protocol: Option<LlmProtocol>,
    read_timeout: Duration,
) -> (DeepSeekClient, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let client = DeepSeekClient::with_timeouts(
        profiles(&base, protocol),
        read_timeout,
        Duration::from_secs(3),
    )
    .unwrap();
    client.set_send_local_api_key(true);
    (client, listener)
}

async fn reply(mut stream: impl AsyncWriteExt + Unpin, status: u16, id: &str, body: &str) {
    let response = format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nX-Oneapi-Request-Id: {id}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    stream.write_all(response.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn both_profiles_probe_locally_and_only_share_portable_turn_state() {
    let (client, listener) = fixture(None).await;
    let mut config = client.config();
    config.cap_output_tokens(512);
    assert_eq!(config.max_tokens, 512);
    assert!(config.fallbacks[0]
        .resolved_kei()
        .unwrap()
        .fallbacks
        .is_empty());
    client.replace_config(config);
    let server = tokio::spawn(async move {
        for (i, (path, status)) in [
            ("responses", 404),
            (CHAT, 503),
            ("responses", 405),
            (CHAT, 200),
        ]
        .into_iter()
        .enumerate()
        {
            let (socket, body, auth) = receive_json_with_auth(&listener, path).await;
            if i < 2 {
                assert_eq!(auth.as_deref(), Some("Bearer fixture-main"));
                assert_eq!(body["model"], "opaque-first");
            } else {
                assert_eq!(auth.as_deref(), Some("Bearer fixture-backup"));
                assert_eq!(body["model"], "opaque-next");
                assert_eq!(body["metadata"]["owner"], "backup-only");
                assert_eq!(body["temperature"], 0.5);
                assert_eq!(body["parallel_tool_calls"], false);
                let key = if path == CHAT {
                    "max_tokens"
                } else {
                    "max_output_tokens"
                };
                assert_eq!(body[key], 512);
                let wire = body.to_string();
                for private in [
                    "primary-only",
                    "override-only",
                    "hidden-history",
                    "fixture-main",
                ] {
                    assert!(!wire.contains(private));
                }
                assert!(wire.contains("portable text"));
                assert!(wire.contains(&crate::provider_tool_alias("mcp.fixture.read").unwrap()));
            }
            reply(
                socket,
                status,
                &format!("id-{i}"),
                if status == 200 { SUCCESS } else { "{}" },
            )
            .await;
        }
    });
    let mut previous = ChatMessage::assistant("portable text");
    previous.reasoning_content = Some("hidden-history".into());
    previous.provider_items = Some(vec![
        json!({"type":"reasoning","encrypted_content":"hidden-history"}),
    ]);
    let tool = ToolSpec {
        kind: "function".into(),
        function: ToolFunctionSpec {
            name: "mcp.fixture.read".into(),
            description: "read".into(),
            parameters: json!({"type":"object"}),
        },
    };
    let options = LlmRequestOptions {
        thinking: Some(true),
        max_tokens: Some(8),
        temperature: Some(0.25),
        parallel_tool_calls: Some(false),
        extra_body: Some(json!({"metadata":{"owner":"override-only"}})),
        ..Default::default()
    };
    let receipts = Mutex::new(vec![]);
    let (tx, _rx) = mpsc::channel(16);
    let result = client
        .stream_chat_cancellable_with_receipts(
            &[previous, ChatMessage::user("inspect")],
            &[tool],
            tx,
            None,
            Some(options),
            |r| receipts.lock().push(r),
        )
        .await
        .unwrap();
    timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.text, "ok");
    assert_eq!(result.usage.reported_model.as_deref(), Some("reported-alt"));
    let rows = receipts.into_inner();
    assert_eq!(rows.len(), 4);
    for (i, route) in [
        AttemptRoute::Primary,
        AttemptRoute::ProtocolRetry,
        AttemptRoute::Fallback,
        AttemptRoute::ProtocolRetry,
    ]
    .into_iter()
    .enumerate()
    {
        let r = &rows[i];
        assert_eq!(r.route, route);
        assert_eq!(r.attempt, i as u32 + 1);
        assert_eq!(r.http_status, Some([404, 503, 405, 200][i]));
        assert_eq!(
            r.usage.request_id.as_deref(),
            Some(format!("id-{i}").as_str())
        );
        assert_eq!(
            r.usage.requested_model.as_deref(),
            Some(if i < 2 { "opaque-first" } else { "opaque-next" })
        );
        assert_eq!(
            r.status,
            if i == 3 {
                AttemptStatus::Success
            } else {
                AttemptStatus::Failed
            }
        );
    }
}

#[tokio::test]
async fn hard_errors_and_broken_success_responses_never_replay() {
    for (status, body) in [
        (400, "{}"),
        (401, "{}"),
        (403, "{}"),
        (501, "{}"),
        (429, r#"{"error":{"code":"insufficient_user_quota"}}"#),
        (429, r#"{"error":{"type":"insufficient_quota"}}"#),
        (503, r#"{"error":{"retryable":false}}"#),
        (500, "余额不足"),
        (200, "{incomplete"),
    ] {
        let (client, listener) = fixture(Some(LlmProtocol::ChatCompletions)).await;
        let home = tempfile::tempdir().unwrap();
        client.replace_config(client.config().with_kei_health_home(home.path()));
        let server = tokio::spawn(async move {
            let (socket, _, _) = receive_json_with_auth(&listener, CHAT).await;
            reply(socket, status, "first", body).await;
        });
        let (tx, _rx) = mpsc::channel(8);
        let receipts = Mutex::new(vec![]);
        let result = client
            .stream_chat_cancellable_with_receipts(
                &[ChatMessage::user("test")],
                &[],
                tx,
                None,
                None,
                |r| receipts.lock().push(r),
            )
            .await;
        server.await.unwrap();
        let rows = receipts.into_inner();
        assert!(result.is_err());
        assert_eq!(rows.len(), 1, "{status}: {body}");
        assert_eq!(rows[0].http_status, Some(status));
        assert_eq!(rows[0].usage.request_id.as_deref(), Some("first"));
        assert_eq!(rows[0].status, AttemptStatus::Failed);
        assert!(crate::health::acquire(home.path(), &client.config()).is_ok());
    }
}

#[tokio::test]
async fn timeout_rate_limit_and_connection_failure_fail_over_but_cancellation_does_not() {
    for cause in ["timeout", "cancel", "connect", "408", "429", "502", "504"] {
        // Windows retries a refused loopback connection for about two
        // seconds. Only the intentionally silent endpoint uses a short timer.
        let protocol = Some(LlmProtocol::ChatCompletions);
        let (client, listener) = if cause == "timeout" {
            fixture_with_timeout(protocol, Duration::from_secs(1)).await
        } else {
            fixture(protocol).await
        };
        let (signal, cancel) = watch::channel(false);
        if cause == "connect" {
            let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut config = client.config();
            config.base_url = format!("http://{}/v1", closed.local_addr().unwrap());
            client.replace_config(config);
        }
        let home = tempfile::tempdir().unwrap();
        client.replace_config(client.config().with_kei_health_home(home.path()));
        let server = tokio::spawn(async move {
            let mut held = None;
            if cause != "connect" {
                let (socket, _, _) = receive_json_with_auth(&listener, CHAT).await;
                match cause {
                    "timeout" => held = Some(socket),
                    "cancel" => {
                        signal.send(true).unwrap();
                        return;
                    }
                    status => reply(socket, status.parse().unwrap(), "failed", "{}").await,
                }
            }
            let (socket, body, auth) = receive_json_with_auth(&listener, CHAT).await;
            assert_eq!(auth.as_deref(), Some("Bearer fixture-backup"));
            assert_eq!(body["model"], "opaque-next");
            reply(socket, 200, "backup", SUCCESS).await;
            drop(held);
        });
        let (tx, _rx) = mpsc::channel(8);
        let receipts = Mutex::new(vec![]);
        let result = client
            .stream_chat_cancellable_with_receipts(
                &[ChatMessage::user("test")],
                &[],
                tx,
                Some(cancel),
                None,
                |r| receipts.lock().push(r),
            )
            .await;
        timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
        let rows = receipts.into_inner();
        assert_eq!(
            crate::health::acquire(home.path(), &client.config()).is_ok(),
            cause == "cancel",
            "{cause}"
        );
        if cause == "cancel" {
            assert!(matches!(result, Err(LlmError::Api(reason)) if reason == "cancelled"));
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].status, AttemptStatus::Cancelled);
        } else {
            assert_eq!(result.unwrap().text, "ok");
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0].http_status, cause.parse::<u16>().ok(), "{cause}");
            assert_eq!(
                rows[0].status,
                if matches!(cause, "timeout" | "408" | "504") {
                    AttemptStatus::Timeout
                } else {
                    AttemptStatus::Failed
                },
                "{cause}"
            );
            assert_eq!(rows[1].route, AttemptRoute::Fallback);
            assert_eq!(rows[1].status, AttemptStatus::Success);
        }
    }
}

async fn observed_call(
    client: &DeepSeekClient,
) -> (
    Result<crate::AssembledResponse, LlmError>,
    Vec<crate::AttemptReceipt>,
) {
    let (tx, _rx) = mpsc::channel(8);
    let receipts = Mutex::new(vec![]);
    let result = client
        .stream_chat_cancellable_with_receipts(
            &[ChatMessage::user("test")],
            &[],
            tx,
            None,
            None,
            |r| receipts.lock().push(r),
        )
        .await;
    (result, receipts.into_inner())
}

async fn limited(mut socket: impl AsyncWriteExt + Unpin, seconds: u64) {
    let response = format!("HTTP/1.1 429 Limited\r\nRetry-After: {seconds}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
    socket.write_all(response.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn cooldown_survives_reopening_and_reset_restores_the_primary() {
    let home = tempfile::tempdir().unwrap();
    let (client, listener) = fixture(Some(LlmProtocol::ChatCompletions)).await;
    let config = client.config().with_kei_health_home(home.path());
    client.replace_config(config.clone());
    let server = tokio::spawn(async move {
        let (socket, body, _) = receive_json_with_auth(&listener, CHAT).await;
        assert_eq!(body["model"], "opaque-first");
        limited(socket, 120).await;
        for (model, id) in [
            ("opaque-next", "fallback"),
            ("opaque-next", "reopened"),
            ("opaque-first", "reset"),
        ] {
            let (socket, body, _) = receive_json_with_auth(&listener, CHAT).await;
            assert_eq!(body["model"], model);
            reply(socket, 200, id, SUCCESS).await;
        }
    });
    let (result, rows) = observed_call(&client).await;
    assert!(result.is_ok());
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.skipped_routes.is_empty()));
    assert!(serde_json::to_value(&rows[0])
        .unwrap()
        .get("skipped_routes")
        .is_none());
    drop(client);
    let reopened = DeepSeekClient::new(config.clone()).unwrap();
    let (result, rows) = observed_call(&reopened).await;
    assert!(result.is_ok());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].attempt, 1);
    assert_eq!(rows[0].route, AttemptRoute::Fallback);
    assert_eq!(rows[0].usage.request_id.as_deref(), Some("reopened"));
    assert_eq!(rows[0].skipped_routes.len(), 1);
    let skip = &rows[0].skipped_routes[0];
    assert_eq!(skip.model, "opaque-first");
    assert!(skip.health.retry_after_secs > 30);
    let wire = serde_json::to_string(&rows[0]).unwrap();
    assert!(!wire.contains("fixture-main") && !wire.contains("fixture-backup"));

    crate::reset_kei_health(home.path(), &config).unwrap();
    let (result, rows) = observed_call(&reopened).await;
    assert!(result.is_ok());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].route, AttemptRoute::Primary);
    assert_eq!(rows[0].usage.request_id.as_deref(), Some("reset"));
    assert!(rows[0].skipped_routes.is_empty());
    server.await.unwrap();
}

#[tokio::test]
async fn every_route_limited_reports_shortest_wait_without_counting_an_http_attempt() {
    let home = tempfile::tempdir().unwrap();
    let (client, listener) = fixture(Some(LlmProtocol::ChatCompletions)).await;
    let mut config = client.config().with_kei_health_home(home.path());
    client.replace_config(config.clone());
    let server = tokio::spawn(async move {
        for (model, delay) in [("opaque-first", 120), ("opaque-next", 45)] {
            let (socket, body, _) = receive_json_with_auth(&listener, CHAT).await;
            assert_eq!(body["model"], model);
            limited(socket, delay).await;
        }
        listener
    });
    let (result, rows) = observed_call(&client).await;
    assert!(result.is_err());
    assert_eq!(rows.len(), 2);
    let listener = server.await.unwrap();
    let (result, rows) = timeout(Duration::from_secs(2), observed_call(&client))
        .await
        .unwrap();
    let message = result.err().unwrap().to_string();
    let seconds: u64 = message
        .split_whitespace()
        .find_map(|word| word.parse().ok())
        .unwrap();
    assert!((1..=45).contains(&seconds), "{message}");
    assert!(message.contains("冷却") && message.contains("手动解除"));
    assert!(rows.is_empty());

    // Pinning one profile explicitly must still allow a direct call.
    config.fallbacks.clear();
    client.replace_config(config);
    let server = tokio::spawn(async move {
        let (socket, body, _) = receive_json_with_auth(&listener, CHAT).await;
        assert_eq!(body["model"], "opaque-first");
        reply(socket, 200, "fixed", SUCCESS).await;
    });
    let (result, rows) = observed_call(&client).await;
    assert!(result.is_ok());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].usage.request_id.as_deref(), Some("fixed"));
    server.await.unwrap();
}

#[tokio::test]
async fn a_protocol_probe_shares_route_health_and_consumes_skips_only_once() {
    let home = tempfile::tempdir().unwrap();
    let (client, listener) = fixture(None).await;
    client.replace_config(client.config().with_kei_health_home(home.path()));
    let server = tokio::spawn(async move {
        for (path, model, code) in [
            ("responses", "opaque-first", 404),
            (CHAT, "opaque-first", 503),
            ("responses", "opaque-next", 404),
            (CHAT, "opaque-next", 200),
            ("responses", "opaque-next", 404),
            (CHAT, "opaque-next", 200),
        ] {
            let (socket, body, _) = receive_json_with_auth(&listener, path).await;
            assert_eq!(body["model"], model);
            reply(
                socket,
                code,
                model,
                if code == 200 { SUCCESS } else { "{}" },
            )
            .await;
        }
    });
    let (result, first) = observed_call(&client).await;
    assert!(result.is_ok());
    assert_eq!(first.len(), 4);
    let (result, second) = observed_call(&client).await;
    assert!(result.is_ok());
    assert_eq!(second.len(), 2);
    assert_eq!(
        (second[0].attempt, second[0].route),
        (1, AttemptRoute::Fallback)
    );
    assert_eq!(second[0].skipped_routes.len(), 1);
    assert_eq!(second[0].skipped_routes[0].model, "opaque-first");
    assert_eq!(
        (second[1].attempt, second[1].route),
        (2, AttemptRoute::ProtocolRetry)
    );
    assert!(second[1].skipped_routes.is_empty());
    server.await.unwrap();
}

#[tokio::test]
async fn missing_primary_key_is_not_a_failover_and_identity_changes_remove_only_kei_routes() {
    let (client, _listener) = fixture(None).await;
    let mut config = client.config();
    let mut limited = config.clone();
    limited.cap_output_tokens(0);
    assert_eq!(limited.max_tokens, 1);
    assert_eq!(limited.fallbacks[0].resolved_kei().unwrap().max_tokens, 1);
    let serialized = serde_json::to_string(&config.fallbacks).unwrap();
    assert!(!serialized.contains("fixture-backup") && !serialized.contains("backup-only"));
    config.api_key.clear();
    client.replace_config(config.clone());
    assert!(!client.is_ready());
    assert!(matches!(
        client.complete_once(&[ChatMessage::user("x")], &[]).await,
        Err(LlmError::MissingApiKey)
    ));
    config.api_key = "fixture-main".into();
    config
        .fallbacks
        .push(LlmEndpoint::new("http://127.0.0.1:11434/v1"));
    for change in 0..4 {
        client.replace_config(config.clone());
        client.set_model(&config.model);
        client.set_backend(config.backend);
        client.set_base_url(&config.base_url);
        assert_eq!(client.config().fallbacks.len(), 2);
        match change {
            0 => client.set_model("different"),
            1 => client.set_backend(LlmBackend::OpenAiCompatible),
            2 => client.set_base_url("http://127.0.0.1:2/v1"),
            _ => client.clear_api_key(),
        }
        let routes = client.config().fallbacks;
        assert_eq!(routes.len(), 1);
        assert!(routes[0].kei_profile.is_none());
    }
}
