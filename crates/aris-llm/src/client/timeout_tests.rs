use super::DeepSeekClient;
use crate::{ChatMessage, LlmBackend, LlmConfig, LlmEndpoint, LlmProtocol};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
};

async fn fixture(protocol: LlmProtocol, idle: Duration) -> (DeepSeekClient, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = LlmConfig {
        protocol,
        base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        backend: LlmBackend::OpenAiCompatible,
        ..Default::default()
    };
    (
        DeepSeekClient::with_timeouts(config, idle, idle * 3).unwrap(),
        listener,
    )
}

#[tokio::test]
async fn keepalive_traffic_cannot_extend_a_stuck_model_forever() {
    for protocol in [LlmProtocol::ChatCompletions, LlmProtocol::Responses] {
        for json in [false, true] {
            let (client, listener) = fixture(protocol, Duration::from_millis(200)).await;
            let server = tokio::spawn(async move {
                let mut socket = accept_request(listener).await;
                let (kind, prefix, keepalive) = if json {
                    ("application/json", "{", " \r\n")
                } else {
                    (
                        "text/event-stream",
                        "",
                        ": keep alive\n\nevent: ping\ndata: {}\n\n",
                    )
                };
                let headers = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nConnection: close\r\n\r\n{prefix}"
                );
                socket.write_all(headers.as_bytes()).await.unwrap();
                while socket.write_all(keepalive.as_bytes()).await.is_ok() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
            let (tx, _rx) = mpsc::channel(8);
            let err = tokio::time::timeout(
                Duration::from_secs(3),
                client.stream_chat(&[ChatMessage::user("test")], &[], tx),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(
                err.to_string().contains("waiting for model progress"),
                "{err}"
            );
            server.abort();
        }
    }
}

#[tokio::test]
async fn chat_finish_with_usage_followed_only_by_keepalives_returns_the_completed_answer() {
    let (client, listener) =
        fixture(LlmProtocol::ChatCompletions, Duration::from_millis(200)).await;
    let server = tokio::spawn(async move {
        let mut socket = accept_request(listener).await;
        socket.write_all(concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":30,\"prompt_tokens_details\":{\"cached_tokens\":20}}}\n\n"
        ).as_bytes()).await.unwrap();
        while socket.write_all(b": keepalive\n\n").await.is_ok() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    });
    let (tx, _rx) = mpsc::channel(8);
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        client.stream_chat(&[ChatMessage::user("test")], &[], tx),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.text, "answer");
    assert_eq!(result.usage.cache_read_tokens, Some(20));
    server.abort();
}

#[tokio::test]
async fn progressing_json_can_outlive_all_idle_windows_including_spaces_in_a_string() {
    for protocol in [LlmProtocol::ChatCompletions, LlmProtocol::Responses] {
        let (client, listener) = fixture(protocol, Duration::from_millis(220)).await;
        let server = tokio::spawn(async move {
            let mut socket = accept_request(listener).await;
            let (prefix, suffix) = match protocol {
                LlmProtocol::ChatCompletions => (
                    r#"{"choices":[{"message":{"content":"test"#,
                    r#""},"finish_reason":"stop"}]}"#,
                ),
                LlmProtocol::Responses => (
                    r#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"test"#,
                    r#""}]}]}"#,
                ),
            };
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n").await.unwrap();
            socket.write_all(prefix.as_bytes()).await.unwrap();
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_millis(85)).await;
                socket.write_all(b" ").await.unwrap();
            }
            socket.write_all(suffix.as_bytes()).await.unwrap();
        });
        let (tx, _rx) = mpsc::channel(8);
        let result = client
            .stream_chat(&[ChatMessage::user("test")], &[], tx)
            .await
            .unwrap();
        assert_eq!(result.text, "test          ");
        server.await.unwrap();
    }
}

async fn accept_request(listener: TcpListener) -> TcpStream {
    let (mut stream, _) = listener.accept().await.unwrap();
    let mut buf = [0; 4096];
    stream.read(&mut buf).await.unwrap();
    stream
}

#[tokio::test]
async fn cancel_interrupts_headers_and_partial_json_without_waiting_for_transport_timeout() {
    for protocol in [LlmProtocol::ChatCompletions, LlmProtocol::Responses] {
        for headers in [false, true] {
            let (client, listener) = fixture(protocol, Duration::from_secs(10)).await;
            let (ready, waiting) = oneshot::channel();
            let server = tokio::spawn(async move {
                let mut socket = accept_request(listener).await;
                if headers {
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 999\r\n\r\n{").await.unwrap();
                }
                ready.send(()).unwrap();
                std::future::pending::<()>().await;
            });
            let (signal, cancel) = watch::channel(false);
            let (tx, _rx) = mpsc::channel(8);
            let request = tokio::spawn(async move {
                client
                    .stream_chat_cancellable(&[ChatMessage::user("test")], &[], tx, Some(cancel))
                    .await
            });
            waiting.await.unwrap();
            signal.send(true).unwrap();
            let error = tokio::time::timeout(Duration::from_secs(2), request)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(error.to_string().contains("cancelled"));
            server.abort();
        }
    }
}

#[tokio::test]
async fn slow_stream_is_allowed_to_progress_and_idle_stream_reports_the_stage() {
    for protocol in [LlmProtocol::ChatCompletions, LlmProtocol::Responses] {
        for stalls in [false, true] {
            let (client, listener) = fixture(protocol, Duration::from_millis(450)).await;
            let fallback = TcpListener::bind("127.0.0.1:0").await.unwrap();
            client.set_fallbacks(vec![LlmEndpoint::new(format!(
                "http://{}/v1",
                fallback.local_addr().unwrap()
            ))]);
            let server = tokio::spawn(async move {
                let mut socket = accept_request(listener).await;
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n").await.unwrap();
                let delta = match protocol {
                    LlmProtocol::ChatCompletions => r#"{"choices":[{"delta":{"content":"x"}}]}"#,
                    LlmProtocol::Responses => {
                        r#"{"type":"response.output_text.delta","delta":"x"}"#
                    }
                };
                for _ in 0..4 {
                    socket
                        .write_all(format!("data: {delta}\n\n").as_bytes())
                        .await
                        .unwrap();
                    if stalls {
                        std::future::pending::<()>().await;
                    }
                    tokio::time::sleep(Duration::from_millis(160)).await;
                }
                let terminal = match protocol {
                    LlmProtocol::ChatCompletions => "[DONE]",
                    LlmProtocol::Responses => {
                        r#"{"type":"response.completed","response":{"status":"completed","output":[]}}"#
                    }
                };
                socket
                    .write_all(format!("data: {terminal}\n\n").as_bytes())
                    .await
                    .unwrap();
            });
            let (tx, _rx) = mpsc::channel(16);
            let result = tokio::time::timeout(
                Duration::from_secs(5),
                client.stream_chat(&[ChatMessage::user("test")], &[], tx),
            )
            .await
            .unwrap();
            if stalls {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("waiting for the next stream bytes"));
                server.abort();
            } else {
                assert_eq!(result.unwrap().text, "xxxx");
                server.await.unwrap();
            }
            assert!(
                tokio::time::timeout(Duration::from_millis(20), fallback.accept())
                    .await
                    .is_err(),
                "The client repeated the request after model output"
            );
        }
    }
}

#[tokio::test]
async fn silent_endpoint_reports_header_or_body_timeout() {
    for protocol in [LlmProtocol::ChatCompletions, LlmProtocol::Responses] {
        for (headers, phase) in [(false, "response headers"), (true, "response body")] {
            let (client, listener) = fixture(protocol, Duration::from_millis(350)).await;
            let server = tokio::spawn(async move {
                let mut socket = accept_request(listener).await;
                if headers {
                    socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 999\r\n\r\n").await.unwrap();
                }
                std::future::pending::<()>().await;
            });
            let (tx, _rx) = mpsc::channel(8);
            let result = tokio::time::timeout(
                Duration::from_secs(3),
                client.stream_chat(&[ChatMessage::user("test")], &[], tx),
            )
            .await
            .unwrap();
            let message = result.unwrap_err().to_string();
            assert!(
                message.contains("timed out") && message.contains(phase),
                "{message}"
            );
            server.abort();
        }
    }
}
