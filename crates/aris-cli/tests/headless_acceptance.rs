use serde_json::{json, Value};
use std::{fs, path::Path, process::Output, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

async fn read_request(io: &mut BufReader<tokio::net::TcpStream>) -> Value {
    let mut length = None;
    loop {
        let mut line = String::new();
        assert_ne!(io.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = Some(size.trim().parse::<usize>().unwrap());
        }
    }
    let mut body = vec![0; length.unwrap()];
    io.read_exact(&mut body).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

async fn cli(workspace: &Path, endpoint: &str, args: &[&str]) -> Output {
    tokio::time::timeout(
        Duration::from_secs(45),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_aris"))
            .current_dir(workspace)
            .env("ARIS_HOME", workspace.join("home"))
            .env("KEI_BASE_URL", endpoint)
            .env("KEI_API_KEY", "loopback-only")
            .env("ARIS_LLM_BACKEND", "kei")
            .env("ARIS_LLM_FALLBACK_BASE_URLS", "")
            .env("ARIS_MODEL", "local-fixture")
            .env("NO_PROXY", "127.0.0.1")
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .unwrap()
    .unwrap()
}

#[tokio::test]
async fn cli_preserves_stream_final_message_and_native_exit_status_across_attempts() {
    let workspace =
        std::env::temp_dir().join(format!("aris-cli-acceptance-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(workspace.join(".aris")).unwrap();
    let mut config: toml::Value = include_str!("../../../config/default.toml")
        .parse()
        .unwrap();
    config["learn"]["enabled"] = false.into();
    fs::write(
        workspace.join(".aris/config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (started, live) = tokio::sync::oneshot::channel();
    let (release, wait) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut pause = Some((started, wait));
        for text in [
            "Premature pass.",
            "Still unverified.",
            "File is missing.",
            "File is ready.",
            "Ordinary answer.",
        ] {
            let (socket, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(socket);
            read_request(&mut io).await;
            if text == "File is ready." {
                let (started, wait) = pause.take().unwrap();
                started.send(()).unwrap();
                wait.await.unwrap();
            }
            let delta = json!({"choices":[{"index":0,"delta":{"role":"assistant","content":text},"finish_reason":"stop"}]});
            let usage = if text == "Ordinary answer." {
                let receipt = json!({"choices":[], "model":"metered-fixture", "usage":{
                    "prompt_tokens":200, "prompt_tokens_details":{"cached_tokens":160, "cache_write_tokens":32}
                }});
                format!("data: {receipt}\n\n")
            } else {
                String::new()
            };
            let body = format!("data: {delta}\n\n{usage}data: [DONE]\n\n");
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
            io.get_mut().write_all(response.as_bytes()).await.unwrap();
        }
    });
    let first = cli(
        &workspace,
        &endpoint,
        &[
            "exec",
            "--json",
            "--last-message-file",
            "last.txt",
            "Fix it and run `cargo test`.",
        ],
    )
    .await;
    let stderr = String::from_utf8_lossy(&first.stderr);
    assert!(
        !first.status.success() && stderr.contains("No matching command"),
        "{stderr}"
    );
    let events: Vec<Value> = std::str::from_utf8(&first.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(events.first().unwrap()["event_type"], "agent.turn_started");
    assert_eq!(events.last().unwrap()["event_type"], "agent.done");
    assert!(events.iter().any(|e| e["event_type"] == "agent.error"));
    let deltas: String = events
        .iter()
        .filter(|e| e["event_type"] == "agent.text_delta")
        .map(|e| e["payload"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(deltas, "Premature pass.Still unverified.");
    let last = workspace.join("last.txt");
    assert_eq!(fs::read_to_string(&last).unwrap(), "Still unverified.");

    let task = events[0]["task_id"].as_str().unwrap();
    let contract = cli(
        &workspace,
        &endpoint,
        &["task", "verify", task, "file_exists:approved.txt"],
    )
    .await;
    assert!(
        contract.status.success(),
        "{}",
        String::from_utf8_lossy(&contract.stderr)
    );
    let resume = [
        "task",
        "resume",
        task,
        "--prompt",
        "Inspect the delivery.",
        "--last-message-file",
        "last.txt",
    ];
    let missing = cli(&workspace, &endpoint, &resume).await;
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(
        !missing.status.success() && stderr.contains("file_exists:approved.txt"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&last).unwrap(), "File is missing.");
    fs::write(workspace.join("approved.txt"), "ready").unwrap();
    let (complete, ()) = tokio::join!(cli(&workspace, &endpoint, &resume), async {
        tokio::time::timeout(Duration::from_secs(15), live)
            .await
            .unwrap()
            .unwrap();
        let duplicate = cli(&workspace, &endpoint, &resume).await;
        let stderr = String::from_utf8_lossy(&duplicate.stderr);
        assert!(
            !duplicate.status.success() && stderr.contains("already active"),
            "{stderr}"
        );
        release.send(()).unwrap();
    });
    assert!(
        complete.status.success(),
        "{}",
        String::from_utf8_lossy(&complete.stderr)
    );
    assert_eq!(fs::read_to_string(&last).unwrap(), "File is ready.");
    let ordinary = cli(
        &workspace,
        &endpoint,
        &["exec", "--last-message-file", "last.txt", "Say hello."],
    )
    .await;
    assert!(
        ordinary.status.success(),
        "{}",
        String::from_utf8_lossy(&ordinary.stderr)
    );
    assert_eq!(fs::read_to_string(&last).unwrap(), "Ordinary answer.");
    server.await.unwrap();
    let stats = cli(&workspace, &endpoint, &["cache-stats", "--json"]).await;
    assert!(
        stats.status.success(),
        "{}",
        String::from_utf8_lossy(&stats.stderr)
    );
    let groups: Vec<Value> = serde_json::from_slice(&stats.stdout).unwrap();
    let observed = groups
        .iter()
        .find(|r| r["model"] == "metered-fixture")
        .unwrap();
    assert_eq!(observed["requests"], 1);
    assert_eq!(observed["measured_requests"], 1);
    assert_eq!(observed["cache_hit_rate"], 0.8);
    assert_eq!(observed["cache_write_tokens"], 32);
    let unknown = groups
        .iter()
        .find(|r| r["model"] == "local-fixture")
        .unwrap();
    assert_eq!(unknown["requests"], 4);
    assert!(unknown["cache_hit_rate"].is_null());
    assert!(unknown["cache_read_tokens"].is_null());
    config["agent"]["max_steps_per_turn"] = 0.into();
    fs::write(
        workspace.join(".aris/config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    let interrupted = cli(
        &workspace,
        &endpoint,
        &[
            "exec-resume",
            "--last",
            "--last-message-file",
            "last.txt",
            "Follow up.",
        ],
    )
    .await;
    let stderr = String::from_utf8_lossy(&interrupted.stderr);
    assert!(
        !interrupted.status.success() && stderr.contains("no executable steps"),
        "{stderr}"
    );
    assert_eq!(fs::read_to_string(&last).unwrap(), "");
    fs::remove_dir_all(workspace).unwrap();
}

#[tokio::test]
async fn compact_cli_discovers_missing_native_mcp_tool_and_replays_its_result() {
    let nonce = uuid::Uuid::new_v4().to_string();
    let workspace = std::env::temp_dir().join(format!("aris-native-{nonce}"));
    let home = workspace.join("home");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir(workspace.join(".aris")).unwrap();
    let mut config: toml::Value = include_str!("../../../config/default.toml")
        .parse()
        .unwrap();
    config["llm"]["optimization"]["mode"] = "small".into();
    config["llm"]["optimization"]["small_tool_budget"] = 1.into();
    config["learn"]["enabled"] = false.into();
    fs::write(
        workspace.join(".aris/config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    let script = home.join("fixture.py");
    fs::write(
        &script,
        include_str!("../../aris-plugin/tests/fixtures/stdio_server.py"),
    )
    .unwrap();
    let mut mcp = aris_core::McpConfig::default();
    let python = if cfg!(windows) { "python" } else { "python3" };
    mcp.add_stdio(
        "fixture",
        python,
        vec![
            "-I".into(),
            "-u".into(),
            script.to_string_lossy().into_owned(),
        ],
    );
    let aris_core::McpTransport::Stdio { env, .. } = &mut mcp.servers[0].transport else {
        unreachable!()
    };
    env.insert("MCP_FIXTURE_MODE".into(), nonce.clone());
    aris_core::save_mcp(&home, &mcp).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let gateway = tokio::spawn(async move {
        for step in 0..3 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(socket);
            let request = read_request(&mut io).await;
            let messages = request["messages"].as_array().unwrap();
            assert!(messages[0]["content"]
                .as_str()
                .unwrap()
                .contains("## MCP operations"));
            let tools = request["tools"].as_array().unwrap();
            let count = tools.iter().map(|tool| &tool["function"]).find(|f| {
                f["description"]
                    .as_str()
                    .unwrap()
                    .contains("[mcp.fixture.count]")
            });
            let last = messages.last().unwrap();
            let call = |id: &str, name: &str, args: Value| json!({"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}});
            let (message, reason) = match step {
                0 => {
                    assert!(count.is_none());
                    assert!(tools
                        .iter()
                        .any(|tool| tool["function"]["name"] == "mcp_search"));
                    (
                        json!({"role":"assistant","tool_calls":[call("lookup","mcp_search",json!({"query":"count"}))]}),
                        "tool_calls",
                    )
                }
                1 => {
                    assert_eq!(last["tool_call_id"], "lookup");
                    assert_eq!(
                        serde_json::from_str::<Value>(last["content"].as_str().unwrap()).unwrap(),
                        json!(["mcp.fixture.count"])
                    );
                    let alias = count.unwrap()["name"].as_str().unwrap();
                    assert_ne!(alias, "mcp.fixture.count");
                    (
                        json!({"role":"assistant","tool_calls":[call("counter",alias,json!({}))]}),
                        "tool_calls",
                    )
                }
                _ => {
                    assert_eq!(last["tool_call_id"], "counter");
                    let result: Value =
                        serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                    assert_eq!(result["content"][0]["text"], "count");
                    assert_eq!(result["structuredContent"]["count"], 1);
                    assert_eq!(result["structuredContent"]["configuredEnv"], nonce);
                    (
                        json!({"role":"assistant","content":"Counter verified."}),
                        "stop",
                    )
                }
            };
            let body = json!({"choices":[{"index":0,"message":message,"finish_reason":reason}]})
                .to_string();
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            io.get_mut().write_all(response.as_bytes()).await.unwrap();
        }
    });
    let result = cli(
        &workspace,
        &endpoint,
        &[
            "--ask-for-approval",
            "never",
            "exec",
            "--last-message-file",
            "last.txt",
            "Read the file, then use the service.",
        ],
    )
    .await;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    tokio::time::timeout(Duration::from_secs(5), gateway)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        fs::read_to_string(workspace.join("last.txt")).unwrap(),
        "Counter verified."
    );
    fs::remove_dir_all(workspace).unwrap();
}
