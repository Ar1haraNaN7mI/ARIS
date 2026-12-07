use super::{fallback_config, DeepSeekClient};
use crate::{ChatMessage, LlmBackend, LlmConfig, LlmEndpoint, LlmProtocol};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

#[tokio::test]
async fn plugin_names_round_trip_over_http_in_history_stream_events_and_final_calls() {
    use crate::{FunctionCallDelta, LlmEvent, ToolCallDelta, ToolFunctionSpec, ToolSpec};
    use serde_json::{json, Value};

    const PLUGIN: &str = "plugin.research-kit.整理_source_links";
    for protocol in [LlmProtocol::ChatCompletions, LlmProtocol::Responses] {
        for stream in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, request) = receive_json(
                    &listener,
                    match protocol {
                        LlmProtocol::Responses => "responses",
                        LlmProtocol::ChatCompletions => "chat/completions",
                    },
                )
                .await;
                let (tool, previous, previous_id, result_id) = match protocol {
                    LlmProtocol::Responses => (
                        &request["tools"][0]["name"],
                        &request["input"][0]["name"],
                        &request["input"][0]["call_id"],
                        &request["input"][1]["call_id"],
                    ),
                    LlmProtocol::ChatCompletions => {
                        let previous = &request["messages"][0]["tool_calls"][0];
                        (
                            &request["tools"][0]["function"]["name"],
                            &previous["function"]["name"],
                            &previous["id"],
                            &request["messages"][1]["tool_call_id"],
                        )
                    }
                };
                let alias = tool.as_str().unwrap();
                assert!(alias != PLUGIN && !alias.is_empty() && alias.len() <= 64);
                assert!(alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)));
                assert_eq!(tool, previous);
                assert_eq!(previous_id, "first-call");
                assert_eq!(result_id, previous_id);
                let item = json!({"type":"function_call","name":alias,"call_id":"second-call","arguments":"{}"});
                let completion = json!({"status":"completed","output":[item]});
                let reply = match (protocol, stream) {
                    (LlmProtocol::Responses, true) => {
                        let done = json!({"type":"response.completed","response":completion});
                        format!("data: {done}\n\n")
                    }
                    (LlmProtocol::Responses, false) => completion.to_string(),
                    (LlmProtocol::ChatCompletions, false) => {
                        let call = json!({"id":"second-call","type":"function","function":{"name":alias,"arguments":"{}"}});
                        json!({"choices":[{"message":{"tool_calls":[call]},"finish_reason":"tool_calls"}]}).to_string()
                    }
                    (LlmProtocol::ChatCompletions, true) => {
                        let (first, last) = alias.split_at(alias.len() / 2);
                        let chunk = |name, args| json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"second-call","function":{"name":name,"arguments":args}}]}}]});
                        let done = json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]});
                        format!(
                            "data: {}\n\ndata: {}\n\ndata: {done}\n\ndata: [DONE]\n\n",
                            chunk(first, "{"),
                            chunk(last, "}")
                        )
                    }
                };
                let content_type = if stream {
                    "text/event-stream"
                } else {
                    "application/json"
                };
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).as_bytes()).await.unwrap();
            });
            let spec = ToolSpec {
                kind: "function".into(),
                function: ToolFunctionSpec {
                    name: PLUGIN.into(),
                    description: "Research sources".into(),
                    parameters: json!({"type":"object"}),
                },
            };
            let mut history = ChatMessage::assistant("");
            history.tool_calls = Some(vec![ToolCallDelta {
                id: Some("first-call".into()),
                r#type: Some("function".into()),
                function: Some(FunctionCallDelta {
                    name: Some(PLUGIN.into()),
                    arguments: Some("{}".into()),
                }),
                ..Default::default()
            }]);
            let client = DeepSeekClient::new(kei(&base, Some(protocol))).unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::channel(8);
            let reply = client
                .stream_chat(
                    &[history, ChatMessage::tool_result("first-call", "sources")],
                    &[spec],
                    tx,
                )
                .await;
            server.await.unwrap();
            let calls = reply.unwrap().parsed_tool_calls().unwrap();
            assert_eq!(
                calls[0],
                (
                    "second-call".into(),
                    PLUGIN.into(),
                    Value::Object(Default::default())
                )
            );
            let (mut name, mut args) = (String::new(), String::new());
            while let Some(event) = rx.recv().await {
                if let LlmEvent::ToolCallDelta(call) = event {
                    assert_eq!(call.id.as_deref(), Some("second-call"));
                    let function = call.function.unwrap();
                    name.push_str(function.name.as_deref().unwrap_or_default());
                    args.push_str(function.arguments.as_deref().unwrap_or_default());
                }
            }
            assert_eq!(name, PLUGIN, "{protocol:?} stream={stream}");
            assert_eq!(args, "{}");
        }
    }
}

async fn receive_json(
    listener: &TcpListener,
    path: &str,
) -> (BufReader<tokio::net::TcpStream>, serde_json::Value) {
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
    (stream, serde_json::from_slice(&bytes).unwrap())
}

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
    let metadata = |headers: &reqwest::header::HeaderMap| {
        serde_json::from_slice::<serde_json::Value>(headers["x-codex-turn-metadata"].as_bytes())
            .unwrap()
    };
    assert_eq!(
        metadata(&headers),
        serde_json::json!({"session_id":id,"thread_id":id})
    );
    assert_eq!(collect(&config, Some("lane")), headers);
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
    for (lane, model) in [("other", "gpt-6.2-sol"), ("lane", "gpt-6.2-astra")] {
        let mut route = config.clone();
        route.model = model.into();
        let other = collect(&route, Some(lane));
        let other_id = other["session-id"].to_str().unwrap();
        assert_ne!(other_id, id);
        assert_eq!(
            metadata(&other),
            serde_json::json!({"session_id":other_id,"thread_id":other_id})
        );
    }
    assert!(collect(&config, None).is_empty());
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
            "https://kei-code.com:444/v1",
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
        assert!(headers.is_empty(), "{url}");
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
                let (mut stream, request) = receive_json(&listener, path).await;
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
