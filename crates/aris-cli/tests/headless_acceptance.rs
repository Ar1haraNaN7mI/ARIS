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

fn cli_command(workspace: &Path, endpoint: &str, args: &[&str]) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_aris"));
    command
        .current_dir(workspace)
        .env("ARIS_HOME", workspace.join("home"))
        .env("KEI_BASE_URL", endpoint)
        .env("KEI_API_KEY", "loopback-only")
        .env("ARIS_LLM_BACKEND", "kei")
        .env("ARIS_LLM_FALLBACK_BASE_URLS", "")
        .env("ARIS_MODEL", "local-fixture")
        .env("NO_PROXY", "127.0.0.1")
        .args(args)
        .kill_on_drop(true);
    command
}

async fn cli(workspace: &Path, endpoint: &str, args: &[&str]) -> Output {
    tokio::time::timeout(
        Duration::from_secs(45),
        cli_command(workspace, endpoint, args).output(),
    )
    .await
    .unwrap()
    .unwrap()
}

#[tokio::test]
async fn project_chat_survives_restarts_and_keeps_other_project_history_out() {
    let root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut received = Vec::new();
        for _ in 0..5 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(socket);
            let request = read_request(&mut io).await;
            let history: Vec<String> = request["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "user")
                .filter_map(|m| m["content"].as_str())
                // ARIS appends its skill catalogue as a separate request-context item.
                .filter(|s| !s.starts_with("ARIS context for this request:"))
                .map(String::from)
                .collect();
            received.push(history);
            let body=json!({"choices":[{"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}]}).to_string();
            io.get_mut().write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
        received
    });
    for name in ["draft A", "draft B"] {
        let out = cli(
            root.path(),
            &endpoint,
            &["project", "create", name, "--json"],
        )
        .await;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let entry: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(entry["name"], name);
        let dir = root.path().join(name).join(".aris");
        fs::create_dir_all(&dir).unwrap();
        let mut config: toml::Value = include_str!("../../../config/default.toml")
            .parse()
            .unwrap();
        config["learn"]["enabled"] = false.into();
        fs::write(dir.join("config.toml"), toml::to_string(&config).unwrap()).unwrap();
    }
    let result = cli(root.path(), &endpoint, &["project", "list", "--json"]).await;
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&result.stdout)
            .unwrap()
            .len(),
        2
    );
    for args in [
        &["-C", "draft A", "chat", "alpha initial note"][..],
        &["-C", "draft B", "chat", "private beta note"],
        &["-C", "draft A", "chat", "alpha second question"],
        &["-C", "draft A", "chat", "--new", "independent third note"],
        &[
            "-C",
            "draft A",
            "chat",
            "--session",
            "alpha initial note",
            "selected fourth question",
        ],
    ] {
        let result = cli(root.path(), &endpoint, args).await;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let wire = server.await.unwrap();
    assert_eq!(wire[0], ["alpha initial note"]);
    assert_eq!(wire[1], ["private beta note"]);
    assert_eq!(wire[2], ["alpha initial note", "alpha second question"]);
    assert_eq!(wire[3], ["independent third note"]);
    assert_eq!(
        wire[4],
        [
            "alpha initial note",
            "alpha second question",
            "selected fourth question"
        ]
    );
    let rows = cli(
        root.path(),
        &endpoint,
        &["-C", "draft B", "session", "list"],
    )
    .await;
    let rows = String::from_utf8(rows.stdout).unwrap();
    assert!(rows.contains("private beta note"));
    assert!(!rows.contains("alpha initial note"));
    let beta = rows.lines().next().unwrap().split('\t').next().unwrap();
    let wrong = cli(
        root.path(),
        &endpoint,
        &["-C", "draft A", "chat", "--session", beta, "wrong project"],
    )
    .await;
    assert!(!wrong.status.success());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("not found in this project"));

    let sessions = root.path().join("home/sessions");
    let before = fs::read_dir(&sessions).unwrap().count();
    let broken = sessions.join(format!("{}.json", uuid::Uuid::new_v4()));
    fs::write(&broken, "{").unwrap();
    let failed = cli(
        root.path(),
        &endpoint,
        &["-C", "draft A", "chat", "resume safely"],
    )
    .await;
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("read saved chat"));
    assert_eq!(fs::read_dir(&sessions).unwrap().count(), before + 1);
    fs::remove_file(broken).unwrap();
    let mut no_key = cli_command(
        root.path(),
        &endpoint,
        &["-C", "draft A", "chat", "--new", "start without key"],
    );
    for key in [
        "ARIS_API_KEY",
        "KEI_API_KEY",
        "OPENAI_API_KEY",
        "DEEPSEEK_API_KEY",
    ] {
        no_key.env_remove(key);
    }
    let failed = no_key.output().await.unwrap();
    assert!(!failed.status.success());
    assert_eq!(fs::read_dir(&sessions).unwrap().count(), before);
}

#[tokio::test]
async fn team_admin_last_resumes_the_same_project_controller_across_processes() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join(".aris")).unwrap();
    let mut config: toml::Value = include_str!("../../../config/default.toml")
        .parse()
        .unwrap();
    // Only the controller is under test here. The post-task reviewer uses its own model request.
    config["learn"]["enabled"] = false.into();
    fs::write(
        root.path().join(".aris/config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let mut profile =
        aris_core::ModelProfileConfig::new(aris_core::ModelFamily::Gpt, "fixture-model");
    profile.protocol = Some(aris_llm::LlmProtocol::ChatCompletions);
    profile.base_url = Some(endpoint.clone());
    aris_core::save_kei_config(
        &root.path().join("home"),
        &aris_core::KeiConfig {
            profiles: vec![profile],
            base_url: endpoint.clone(),
            api_key_env: "KEI_API_KEY".into(),
        },
    )
    .unwrap();
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for _ in 0..2 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(socket);
            requests.push(read_request(&mut io).await);
            let content = json!({"mode":"answer","response":"Recorded test answer."}).to_string();
            let body=json!({"choices":[{"message":{"role":"assistant","content":content},"finish_reason":"stop"}]}).to_string();
            io.get_mut().write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
        requests
    });
    let blank = cli(
        root.path(),
        &endpoint,
        &["team", "admin", "--last", "missing conversation"],
    )
    .await;
    assert!(!blank.status.success());
    assert!(String::from_utf8_lossy(&blank.stderr).contains("no teams in this project"));
    let first = cli(
        root.path(),
        &endpoint,
        &[
            "team",
            "admin",
            "project alpha first question",
            "--output",
            "json",
        ],
    )
    .await;
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = cli(
        root.path(),
        &endpoint,
        &[
            "team",
            "admin",
            "--last",
            "--existing-roles-only",
            "project alpha follow-up",
            "--output",
            "json",
        ],
    )
    .await;
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let a: Value = serde_json::from_slice(&first.stdout).unwrap();
    let b: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert!(a["team"]["id"].is_string());
    assert_eq!(a["team"]["id"], b["team"]["id"]);
    assert!(a["team"]["admin"]["session_id"].is_string());
    assert_eq!(
        a["team"]["admin"]["session_id"],
        b["team"]["admin"]["session_id"]
    );
    let wire = server.await.unwrap();
    let body = wire[1]["messages"].to_string();
    for expected in [
        "project alpha first question",
        "Recorded test answer.",
        "project alpha follow-up",
    ] {
        assert!(body.contains(expected), "{expected}");
    }
}

#[tokio::test]
async fn scientific_workflow_reaches_the_first_model_request_and_survives_cli_resume() {
    let original = include_str!(
        "../../../outer/bundled-skills/scientific-workflow/references/科研工作流提示词模板.md"
    );
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join(".aris")).unwrap();
    let mut config: toml::Value = include_str!("../../../config/default.toml")
        .parse()
        .unwrap();
    config["learn"]["enabled"] = false.into();
    fs::write(
        root.path().join(".aris/config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut copies = Vec::new();
        for _ in 0..5 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(socket);
            let body = read_request(&mut io).await;
            let occurrences: usize = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|message| message["content"].as_str())
                .map(|text| text.matches(original).count())
                .sum();
            copies.push(occurrences);
            let body = json!({"choices":[{"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}]}).to_string();
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            io.get_mut().write_all(response.as_bytes()).await.unwrap();
        }
        copies
    });
    for args in [
        &["exec", "为门店做竞品调研，总结奶茶的促销方式。"][..],
        &["exec", "为科研论文设计消融实验并说明基线选择。"],
        &["exec-resume", "--last", "继续，把上一项细化。"],
        &["exec-resume", "--last", "换个话题，帮我想三个咖啡店名。"],
        &["exec", "给我写个简短的生日祝福。"],
    ] {
        let result = cli(root.path(), &endpoint, args).await;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert_eq!(server.await.unwrap(), [0, 1, 1, 0, 0]);
    let log = fs::read_to_string(root.path().join("home/events/events.jsonl")).unwrap();
    let loads: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| {
            event["event_type"] == "skill.loaded"
                && event["payload"]["name"] == "scientific-workflow"
        })
        .collect();
    assert_eq!(loads.len(), 2);
    assert!(loads[0]["payload"]["session_id"].is_string());
    assert_eq!(
        loads[0]["payload"]["session_id"],
        loads[1]["payload"]["session_id"]
    );
    assert!(loads.iter().all(|e| e["source"] == "core"
        && e["turn_id"].is_string()
        && e["task_id"].is_string()
        && e["run_id"].is_string()));
    assert_ne!(loads[0]["turn_id"], loads[1]["turn_id"]);

    // Codex profiles use the Responses adapter, which serializes system
    // instructions into typed input items at the developer cache boundary.
    config["llm"]
        .as_table_mut()
        .unwrap()
        .insert("protocol".into(), "responses".into());
    fs::write(
        root.path().join(".aris/config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    let (endpoint, gateway) = batch_model_gateway(vec![]).await;
    let output = tokio::time::timeout(
        Duration::from_secs(45),
        cli_command(
            root.path(),
            &endpoint,
            &["exec", "Review this research paper."],
        )
        .env("ARIS_MODEL", "gpt-6.2-sol")
        .output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = gateway.await.unwrap();
    let copies: usize = requests[0]["input"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "developer" || message["role"] == "system")
        .flat_map(|message| message["content"].as_array().unwrap())
        .filter_map(|part| part["text"].as_str())
        .map(|text| text.matches(original).count())
        .sum();
    assert_eq!(copies, 1);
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

#[tokio::test]
async fn exec_checks_local_files_before_accepting_a_reported_delivery() {
    let root = std::env::temp_dir().join(format!("aris-local-output-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(root.join(".aris")).unwrap();
    let mut config: toml::Value = include_str!("../../../config/default.toml")
        .parse()
        .unwrap();
    config["learn"]["enabled"] = false.into();
    fs::write(
        root.join(".aris/config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        // First task: reported remote write -> missing host output -> local repair.
        // Second task: the previous task's output is still on disk.
        for step in 0..5 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(socket);
            let request = read_request(&mut io).await;
            let messages = request["messages"].to_string();
            assert!(messages.contains("result.json"));
            let (msg, finish) = match step {
                1 => {
                    assert!(messages.contains("Could not locate local workspace file result.json"));
                    (
                        json!({"role":"assistant","tool_calls":[{
                            "id":"write-status","type":"function","function":{
                                "name":"write_file","arguments":json!({"path":"result.json","content":"{\"done\":true}"}).to_string()
                            }
                        }]}),
                        "tool_calls",
                    )
                }
                4 => {
                    assert!(messages.contains("copy present before this turn"));
                    (
                        json!({"role":"assistant","content":"The remote copy is ready."}),
                        "stop",
                    )
                }
                _ => (
                    json!({"role":"assistant","content":"The report has been delivered."}),
                    "stop",
                ),
            };
            let body =
                json!({"choices":[{"index":0,"message":msg,"finish_reason":finish}]}).to_string();
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            io.get_mut().write_all(response.as_bytes()).await.unwrap();
        }
    });
    let args = [
        "--ask-for-approval",
        "never",
        "exec",
        "--json",
        "--require-file",
        "result.json",
        "Deliver the task report.",
    ];
    let first = cli(&root, &endpoint, &args).await;
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        fs::read_to_string(root.join("result.json")).unwrap(),
        r#"{"done":true}"#
    );
    let second = cli(&root, &endpoint, &args).await;
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("local_artifact:result.json"));
    let events = std::str::from_utf8(&second.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert!(events
        .iter()
        .any(|event| event["event_type"] == "agent.error"));
    server.await.unwrap();
    fs::remove_dir_all(root).unwrap();
}
#[tokio::test]
async fn exec_resume_finishes_only_unresolved_mcp_operations_after_input() {
    let workspace = std::env::temp_dir().join(format!("aris-handoff-{}", uuid::Uuid::new_v4()));
    let home = workspace.join("home");
    fs::create_dir_all(&home).unwrap();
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
    let script = home.join("channel_fixture.py");
    fs::write(&script,r#"import json,sys
from pathlib import Path
tools=[{"name":n,"description":n,"inputSchema":{"type":"object","properties":{k:{"type":"string"} for k in keys},"required":keys}} for n,keys in [("send",["body"]),("pin",["id"])]]
for line in sys.stdin:
    msg=json.loads(line)
    if "id" not in msg: continue
    method=msg["method"]
    if method=="initialize": result={"protocolVersion":msg["params"]["protocolVersion"],"capabilities":{"tools":{}},"serverInfo":{"name":"channel_fixture","version":"1"}}
    elif method=="tools/list": result={"tools":tools}
    elif method=="tools/call":
        with Path("service-calls").open("a",encoding="utf8") as f: print(json.dumps(msg["params"]),file=f)
        result={"content":[{"type":"text","text":"accepted"}]}
    print(json.dumps({"jsonrpc":"2.0","id":msg["id"],"result":result}),flush=True)
"#).unwrap();
    let mut cfg = aris_core::McpConfig::default();
    cfg.add_stdio(
        "channel",
        if cfg!(windows) { "python" } else { "python3" },
        vec![
            "-I".into(),
            "-u".into(),
            script.to_string_lossy().into_owned(),
        ],
    );
    aris_core::save_mcp(&home, &cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let gateway = tokio::spawn(async move {
        for step in 0..14 {
            let (socket, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(socket);
            let req = read_request(&mut io).await;
            let native = |name: &str| {
                req["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|t| &t["function"])
                    .find(|t| {
                        t["description"]
                            .as_str()
                            .is_some_and(|d| d.starts_with(&format!("[mcp.channel.{name}]")))
                    })
                    .unwrap()["name"]
                    .as_str()
                    .unwrap()
            };
            let write = |state: &str| {
                (
                    "write_file",
                    json!({"path":"status.json","content":json!({"state":state}).to_string()}),
                )
            };
            let call = match step {
                0 | 6 => Some((native("send"), json!({"body":"Notice"}))),
                2 => Some(write("missing_id")),
                1 | 3 | 5 | 9 => Some((
                    "mcp_request_input",
                    json!({"question":"Which message ID?","pending":[{"tool":"mcp.channel.pin","arguments":{},"missing":["id"],
                        "basis":{"target":"notice","evidence":if step==3 {"Pin our notice in the other channel."} else {"Send a notice, pin it, write the outcome."},"rule":null,"check":null}}],"completed_tools":["mcp.channel.send"],
                        "deferred_outputs":[{"path":"pinned-id.txt","pending_tool":"mcp.channel.pin"}]}),
                )),
                7 => Some((native("pin"), json!({"id":"guessed"}))),
                8 => Some(write("still_missing_id")),
                10 => Some((native("pin"), json!({"id":"m-427"}))),
                11 => Some(write("pinned")),
                12 => Some((
                    "write_file",
                    json!({"path":"pinned-id.txt","content":"m-427"}),
                )),
                _ => None,
            };
            let reason = if call.is_some() { "tool_calls" } else { "stop" };
            let msg = match call {
                Some((name, args)) => {
                    let mut calls = vec![
                        json!({"id":format!("call-{step}"),"type":"function","function":{"name":name,"arguments":args.to_string()}}),
                    ];
                    if step == 5 {
                        // A proposal after the handoff must never reach the service.
                        calls.push(json!({"id":"after-wait","type":"function","function":{"name":native("send"),"arguments":json!({"body":"Duplicate"}).to_string()}}));
                    }
                    json!({"role":"assistant","tool_calls":calls})
                }
                None => json!({"role":"assistant","content":if step==4 {"Done."} else {"Pinned."}}),
            };
            let body =
                json!({"choices":[{"index":0,"message":msg,"finish_reason":reason}]}).to_string();
            let response=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
            io.get_mut().write_all(response.as_bytes()).await.unwrap();
        }
    });
    let out = cli(
        &workspace,
        &endpoint,
        &[
            "--ask-for-approval",
            "never",
            "exec",
            "--require-file",
            "status.json",
            "--require-file",
            "pinned-id.txt",
            "Send a notice, pin it, write the outcome.",
        ],
    )
    .await;
    assert!(
        !out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dir = home.join("sessions");
    let file = fs::read_dir(&dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "json"))
        .unwrap();
    let snapshot = || serde_json::from_slice::<Value>(&fs::read(&file).unwrap()).unwrap();
    let status = || {
        serde_json::from_slice::<Value>(&fs::read(workspace.join("status.json")).unwrap()).unwrap()
            ["state"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let first = snapshot();
    let id = first["id"].as_str().unwrap();
    let task_id = first["pending_mcp"]["task_id"].as_str().unwrap();
    assert_eq!(status(), "missing_id");
    assert!(!workspace.join("pinned-id.txt").exists());
    let events = first["events"].as_array().unwrap();
    let waits: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "tool_result" && e["name"] == "mcp_request_input")
        .collect();
    assert_eq!(waits.len(), 3);
    assert_eq!(waits[0]["ok"], false);
    assert!(waits[0]["content"]
        .as_str()
        .unwrap()
        .contains("status.json"));
    assert_eq!(waits[1]["ok"], false);
    assert_eq!(waits[2]["ok"], true);
    assert_eq!(
        events.iter().rfind(|e| e["type"] == "tool_call").unwrap()["call_id"],
        "call-5"
    );
    assert_eq!(
        events
            .iter()
            .rfind(|e| e["type"] == "assistant_message")
            .unwrap()["text"],
        "Which message ID?"
    );
    let empty_resume = cli(&workspace, &endpoint, &["task", "resume", task_id]).await;
    assert!(!empty_resume.status.success());
    assert!(String::from_utf8_lossy(&empty_resume.stderr).contains("Which message ID?"));
    assert_eq!(snapshot()["events"], first["events"]);
    assert_eq!(first["pending_mcp"]["completed"][0]["call_id"], "call-0");
    assert_eq!(first["pending_mcp"]["pending"][0]["missing"][0], "id");
    let out = cli(
        &workspace,
        &endpoint,
        &[
            "--ask-for-approval",
            "never",
            "exec-resume",
            id,
            "The ID is still missing.",
        ],
    )
    .await;
    assert!(
        !out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(snapshot()["pending_mcp"]["task_id"], task_id);
    assert_eq!(status(), "still_missing_id");
    let out = cli(
        &workspace,
        &endpoint,
        &[
            "--ask-for-approval",
            "never",
            "exec-resume",
            id,
            "The message ID is m-427.",
        ],
    )
    .await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(status(), "pinned");
    assert_eq!(
        fs::read_to_string(workspace.join("pinned-id.txt")).unwrap(),
        "m-427"
    );
    assert!(snapshot()["pending_mcp"].is_null());
    let records: Vec<Value> = fs::read_to_string(home.join("service-calls"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        records,
        vec![
            json!({"name":"send","arguments":{"body":"Notice"}}),
            json!({"name":"pin","arguments":{"id":"m-427"}})
        ]
    );
    gateway.await.unwrap();
    fs::remove_dir_all(workspace).unwrap();
}

async fn batch_model_gateway(batches: Vec<Value>) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let gateway = tokio::spawn(async move {
        let mut requests = Vec::new();
        for step in 0..=batches.len() {
            let (socket, _) = listener.accept().await.unwrap();
            let mut io = BufReader::new(socket);
            requests.push(read_request(&mut io).await);
            let item = match batches.get(step) {
                Some(batch) => json!({"type":"function_call","call_id":format!("batch-{step}"),
                    "name":"mcp_batch","arguments":json!({"operations":batch}).to_string()}),
                None => {
                    json!({"type":"message","role":"assistant","content":[{"type":"output_text","text":"Ledger reconciled."}]})
                }
            };
            let body =
                json!({"id":format!("response-{step}"),"status":"completed","output":[item]})
                    .to_string();
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            io.get_mut().write_all(response.as_bytes()).await.unwrap();
        }
        requests
    });
    (endpoint, gateway)
}

#[tokio::test]
async fn exec_batches_independent_native_operations_and_replays_only_the_provider_call() {
    let workspace = std::env::temp_dir().join(format!("aris-batch-{}", uuid::Uuid::new_v4()));
    let home = workspace.join("home");
    fs::create_dir_all(&home).unwrap();
    fs::create_dir(workspace.join(".aris")).unwrap();
    let mut config: toml::Value = include_str!("../../../config/default.toml")
        .parse()
        .unwrap();
    config["learn"]["enabled"] = false.into();
    config["llm"]
        .as_table_mut()
        .unwrap()
        .insert("protocol".into(), "responses".into());
    fs::write(
        workspace.join(".aris/config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    let service = home.join("ledger.py");
    fs::write(&service, include_str!("fixtures/ordered_mcp_service.py")).unwrap();
    let mut cfg = aris_core::McpConfig::default();
    cfg.add_stdio(
        "ledger",
        if cfg!(windows) { "python" } else { "python3" },
        vec![
            "-I".into(),
            "-u".into(),
            service.to_string_lossy().into_owned(),
        ],
    );
    aris_core::save_mcp(&home, &cfg).unwrap();
    let operation = |tool: &str, record: &str| json!({"tool":tool,"arguments":{"record":record}});
    let first = operation("mcp.ledger.stamp", "alpha");
    let second = operation("mcp.ledger.seal", "bravo");
    let third = operation("mcp.ledger.stamp", "charlie");
    let stamp_alias = aris_llm::provider_tool_alias("mcp.ledger.stamp").unwrap();
    let seal_alias = aris_llm::provider_tool_alias("mcp.ledger.seal").unwrap();
    let (endpoint, gateway) = batch_model_gateway(vec![
        json!([first, operation("mcp.ledger.unavailable", "delta")]),
        json!([first, second, third]),
        // A repeated partial proposal must not resend alpha.
        json!([first, second, third]),
        json!([
            operation(&stamp_alias, "alpha"),
            operation(&seal_alias, "bravo"),
            operation(&stamp_alias, "charlie")
        ]),
        json!([second, third]),
    ])
    .await;
    let out = cli(
        &workspace,
        &endpoint,
        &[
            "--ask-for-approval",
            "never",
            "exec",
            "Process three independent ledger records, checking service receipts.",
        ],
    )
    .await;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let requests = gateway.await.unwrap();
    let tools = requests[0]["tools"].as_array().unwrap();
    for name in ["mcp_batch", &stamp_alias, &seal_alias] {
        assert!(tools.iter().any(|t| t["name"] == name), "{name}");
    }
    for (step, request) in requests.iter().enumerate().skip(1) {
        let history: Vec<_> = request["input"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| {
                matches!(
                    item["type"].as_str(),
                    Some("function_call" | "function_call_output")
                )
            })
            .collect();
        assert_eq!(history.len(), 2 * step, "{history:?}");
        for (n, pair) in history.chunks_exact(2).enumerate() {
            assert_eq!(pair[0]["type"], "function_call");
            assert_eq!(pair[0]["name"], "mcp_batch");
            assert_eq!(pair[0]["call_id"], format!("batch-{n}"));
            assert_eq!(pair[1]["type"], "function_call_output");
            assert_eq!(pair[1]["call_id"], pair[0]["call_id"]);
        }
        let output = history.last().unwrap()["output"].as_str().unwrap();
        if step == 1 {
            assert!(output.contains("unavailable"), "{output}");
            continue;
        }
        let report: Value = serde_json::from_str(output).unwrap();
        let receipts = report["receipts"].as_array().unwrap();
        assert_eq!(receipts.len(), 2);
        assert_eq!(
            report["replayed"].as_bool().unwrap_or(false),
            matches!(step, 3 | 4)
        );
        let complete = step == 5;
        let expected = if complete {
            [(&second, "sent-3-bravo"), (&third, "sent-4-charlie")]
        } else {
            [(&first, "sent-1-alpha"), (&second, "held-2-bravo")]
        };
        for (i, receipt) in receipts.iter().enumerate() {
            let (operation, ack) = expected[i];
            assert_eq!(receipt["index"], i + 1);
            assert_eq!(receipt["tool"], operation["tool"]);
            assert_eq!(receipt["arguments"], operation["arguments"]);
            assert_eq!(receipt["ok"], complete || i == 0);
            assert!(
                receipt["content"].as_str().unwrap().contains(ack),
                "{report}"
            );
        }
        if complete {
            assert_eq!(report["unexecuted"], json!([]));
        } else {
            assert_eq!(
                report["unexecuted"],
                json!([{"index":3,"tool":"mcp.ledger.stamp","arguments":{"record":"charlie"}}])
            );
        }
    }
    let physical_calls: Vec<Value> = fs::read_to_string(home.join("service-calls.jsonl"))
        .unwrap()
        .lines()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect();
    assert_eq!(
        json!(physical_calls),
        json!([
            ["stamp", "alpha"],
            ["seal", "bravo"],
            ["seal", "bravo"],
            ["stamp", "charlie"]
        ])
    );
    let path = fs::read_dir(home.join("sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let session: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let native: Vec<_> = session["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
            event["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("mcp.ledger."))
        })
        .collect();
    assert_eq!(native.len(), physical_calls.len() * 2, "{native:?}");
    for (n, events) in native.chunks_exact(2).enumerate() {
        assert_eq!(events[0]["type"], "tool_call");
        assert_eq!(events[0]["arguments"]["record"], physical_calls[n][1]);
        assert_eq!(events[1]["type"], "tool_result");
        assert_eq!(events[0]["call_id"], events[1]["call_id"]);
        assert_eq!(events[1]["ok"], n != 1);
    }

    let ledger = fs::read(home.join("service-calls.jsonl")).unwrap();
    let (endpoint, gateway) = batch_model_gateway(vec![json!([first, third])]).await;
    let read_only = cli(
        &workspace,
        &endpoint,
        &[
            "--permissions",
            "read-only",
            "--ask-for-approval",
            "never",
            "exec",
            "Process the ledger in read-only mode.",
        ],
    )
    .await;
    assert!(
        read_only.status.success(),
        "{}",
        String::from_utf8_lossy(&read_only.stderr)
    );
    let requests = gateway.await.unwrap();
    let denied = requests[1]["input"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call_output")
        .unwrap();
    assert!(
        denied["output"].as_str().unwrap().contains("read-only"),
        "{denied}"
    );
    assert_eq!(fs::read(home.join("service-calls.jsonl")).unwrap(), ledger);

    let (endpoint, gateway) = batch_model_gateway(vec![json!([first, third])]).await;
    let paused = tokio::time::timeout(
        Duration::from_secs(30),
        pause_batch_on_approval(&workspace, &endpoint),
    )
    .await
    .unwrap();
    assert_eq!(paused["receipts"], json!([]));
    assert_eq!(paused["unexecuted"].as_array().unwrap().len(), 2);
    assert_eq!(fs::read(home.join("service-calls.jsonl")).unwrap(), ledger);
    assert!(
        !gateway.is_finished(),
        "a paused run issued another model request"
    );
    gateway.abort();
    fs::remove_dir_all(workspace).unwrap();
}

async fn pause_batch_on_approval(workspace: &Path, endpoint: &str) -> Value {
    use std::process::Stdio;
    let mut child = cli_command(
        workspace,
        endpoint,
        &[
            "--permissions",
            "auto",
            "--ask-for-approval",
            "on-request",
            "app-server",
        ],
    )
    .env_remove("ARIS_APP_SERVER_TOKEN")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .spawn()
    .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    async fn rpc(
        input: &mut tokio::process::ChildStdin,
        output: &mut BufReader<tokio::process::ChildStdout>,
        method: &str,
        params: Value,
    ) -> Value {
        let frame = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        input
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        assert!(output.read_line(&mut line).await.unwrap() > 0, "{method}");
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    }
    let mut sequence = rpc(&mut input, &mut output, "events/read_after", json!({})).await
        ["latest_sequence"]
        .as_u64()
        .unwrap();
    let turn = rpc(
        &mut input,
        &mut output,
        "agent/turn",
        json!({"prompt":"Stamp both ledger records after approval."}),
    )
    .await;
    let mut approved = false;
    'turn: loop {
        let update = rpc(
            &mut input,
            &mut output,
            "events/wait",
            json!({"sequence":sequence,"timeout_ms":1000}),
        )
        .await;
        for event in update["events"].as_array().unwrap() {
            sequence = event["sequence"].as_u64().unwrap();
            if event["event_type"] == "approval.requested" {
                assert!(!approved, "a later item requested approval after pause");
                assert_eq!(event["payload"]["name"], "mcp.ledger.stamp");
                let result = rpc(
                    &mut input,
                    &mut output,
                    "tasks/pause",
                    json!({"id":event["task_id"]}),
                )
                .await;
                assert_eq!(result["requested"], true);
                rpc(
                    &mut input,
                    &mut output,
                    "approvals/resolve",
                    json!({"request_id":event["payload"]["request_id"],"allow":true}),
                )
                .await;
                approved = true;
            } else if event["event_type"] == "agent.done" {
                break 'turn;
            }
        }
    }
    assert!(approved);
    drop(input);
    assert!(child.wait().await.unwrap().success());
    let session_file = format!("{}.json", turn["session_id"].as_str().unwrap());
    let session: Value = serde_json::from_slice(
        &fs::read(workspace.join("home/sessions").join(session_file)).unwrap(),
    )
    .unwrap();
    let event = session["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "tool_result" && e["name"] == "mcp_batch")
        .unwrap();
    assert_eq!(event["ok"], false);
    serde_json::from_str(event["content"].as_str().unwrap()).unwrap()
}
