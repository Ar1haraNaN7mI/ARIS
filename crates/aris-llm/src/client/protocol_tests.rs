use super::{fallback_config, DeepSeekClient};
use crate::{ChatMessage, LlmBackend, LlmConfig, LlmEndpoint, LlmProtocol};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

fn kei(base: &str, protocol: Option<LlmProtocol>) -> LlmConfig {
    LlmConfig {
        base_url: base.into(),
        backend: LlmBackend::Kei,
        model: "gpt-6.2-sol".into(),
        api_key: "fixture".into(),
        ..Default::default()
    }
    .with_protocol(protocol)
}

#[test]
fn model_overrides_profiles_and_fallbacks_honor_explicit_protocols() {
    let primary = kei("https://kei-code.com/v1", None);
    let client = DeepSeekClient::new(primary.clone()).unwrap();
    assert_eq!(client.config().protocol, LlmProtocol::Responses);
    client.set_model("gemini-3.8-flash");
    assert_eq!(client.config().protocol, LlmProtocol::ChatCompletions);
    client.set_model("gpt-6.2-astra");
    assert_eq!(client.config().protocol, LlmProtocol::Responses);
    let pinned = kei(
        "https://kei-code.com/v1",
        Some(LlmProtocol::ChatCompletions),
    );
    client.replace_config(pinned.clone());
    client.set_model("gpt-6.2-astra");
    assert_eq!(client.config().protocol, LlmProtocol::ChatCompletions);
    let mut route = LlmEndpoint::new("https://kei-code.com/v1");
    route.model = Some("gpt-6.2-sol".into());
    assert_eq!(
        fallback_config(&pinned, &route).0.protocol,
        LlmProtocol::Responses
    );
    route.protocol = Some(LlmProtocol::ChatCompletions);
    assert_eq!(
        fallback_config(&primary, &route).0.protocol,
        LlmProtocol::ChatCompletions
    );
    route.protocol = None;
    route.base_url.push_str("/chat/completions");
    assert_eq!(
        fallback_config(&primary, &route).0.protocol,
        LlmProtocol::ChatCompletions
    );
    route.base_url = "https://other.example/v1".into();
    assert_eq!(
        fallback_config(&primary, &route).0.protocol,
        LlmProtocol::ChatCompletions
    );
}

#[test]
fn kei_session_headers_match_the_routing_key_and_stay_on_the_intended_origin() {
    let client = reqwest::Client::new();
    let collect = |config: &LlmConfig, scope: Option<&str>| {
        crate::cache::add_session_headers(client.post(&config.base_url), config, scope)
            .build()
            .unwrap()
            .headers()
            .clone()
    };
    let config = kei("https://kei-code.com/v1", None);
    let headers = collect(&config, Some("lane"));
    let id = headers["session-id"].to_str().unwrap();
    assert_eq!(headers["session_id"], id);
    assert!(uuid::Uuid::parse_str(id).is_ok());
    let body = crate::responses::request_body(
        &config,
        &[],
        &[],
        Some(&crate::LlmRequestOptions {
            cache_scope: Some("lane".into()),
            ..Default::default()
        }),
    );
    assert_eq!(body["prompt_cache_key"], id);
    assert_ne!(collect(&config, Some("other"))["session-id"], id);
    assert!(!collect(&config, None).contains_key("session-id"));
    for (url, protocol, model) in [
        (
            "https://kei-code.com/v1",
            LlmProtocol::ChatCompletions,
            "gpt-6.2-sol",
        ),
        (
            "https://kei-code.com/v1",
            LlmProtocol::Responses,
            "gemini-3-flash",
        ),
        (
            "https://kei-code.com.other/v1",
            LlmProtocol::Responses,
            "gpt-6.2-sol",
        ),
        (
            "http://kei-code.com/v1",
            LlmProtocol::Responses,
            "gpt-6.2-sol",
        ),
        (
            "https://api.openai.com/v1",
            LlmProtocol::Responses,
            "gpt-6.2-sol",
        ),
    ] {
        let mut config = kei(url, Some(protocol));
        config.model = model.into();
        let headers = collect(&config, Some("lane"));
        assert!(
            !headers.contains_key("session-id") && !headers.contains_key("session_id"),
            "{url}"
        );
    }
}

#[tokio::test]
async fn only_automatic_unsupported_responses_retry_chat() {
    for (status, protocol, expected_paths) in [
        (404, None, vec!["responses", "chat/completions"]),
        (405, None, vec!["responses", "chat/completions"]),
        (501, None, vec!["responses", "chat/completions"]),
        (404, Some(LlmProtocol::Responses), vec!["responses"]),
        (
            404,
            Some(LlmProtocol::ChatCompletions),
            vec!["chat/completions"],
        ),
        (429, None, vec!["responses"]),
        (200, None, vec!["responses"]), // A semantic stream failure cannot be replayed.
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let recovered = expected_paths.len() == 2;
        let server = tokio::spawn(async move {
            for (index, path) in expected_paths.iter().enumerate() {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut request_line = String::new();
                stream.read_line(&mut request_line).await.unwrap();
                assert!(
                    request_line.starts_with(&format!("POST /v1/{path} ")),
                    "{request_line}"
                );
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    assert!(stream.read_line(&mut header).await.unwrap() > 0);
                    if header == "\r\n" {
                        break;
                    }
                    if let Some(n) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                }
                let mut bytes = vec![0; length];
                stream.read_exact(&mut bytes).await.unwrap();
                let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                if protocol.is_none() && *path == "responses" {
                    assert_eq!(request["reasoning"]["effort"], "high");
                    assert!(request.get("reasoning_effort").is_none());
                }
                if index == 1 {
                    assert_eq!(request["reasoning_effort"], "high");
                    assert!(request.get("reasoning").is_none());
                }
                let (status, content_type, body) = if index == 1 {
                    (
                        200,
                        "application/json",
                        r#"{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}]}"#,
                    )
                } else if status == 200 {
                    (200, "text/event-stream", "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"failed after processing\"}}}\n\n")
                } else {
                    (status, "application/json", "{}")
                };
                stream.write_all(format!("HTTP/1.1 {status} Test\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            }
        });
        let mut config = kei(&base, protocol);
        config.extra_body = Some(serde_json::json!({"reasoning_effort":"high"}));
        let result = DeepSeekClient::new(config)
            .unwrap()
            .complete_once(&[ChatMessage::user("answer")], &[])
            .await;
        if recovered {
            assert_eq!(result.unwrap().usage.protocol, LlmProtocol::ChatCompletions);
        } else {
            assert!(result.is_err());
        }
        server.await.unwrap();
    }
}
