use aris_plugin::register_stdio_mcp_server;
use aris_tools::{ToolContext, ToolRegistry};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

struct Fixture {
    root: PathBuf,
    registry: ToolRegistry,
    ctx: ToolContext,
    cancel: watch::Sender<bool>,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("aris-mcp-{label}-{}-{stamp}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let (cancel, receiver) = watch::channel(false);
        let ctx = ToolContext {
            agent_id: "fixture".into(),
            cwd: root.clone(),
            outer_home: root.clone(),
            workspace_outer: root.clone(),
            cancel: receiver,
        };
        Self {
            root,
            registry: ToolRegistry::new(),
            ctx,
            cancel,
        }
    }

    async fn mount(&self, mode: &str) -> anyhow::Result<Vec<String>> {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stdio_server.py");
        register_stdio_mcp_server(
            &self.registry,
            "local",
            if cfg!(windows) { "python" } else { "python3" },
            &["-I".into(), "-u".into(), script.to_str().unwrap().into()],
            &BTreeMap::from([
                ("MCP_FIXTURE_MODE".into(), mode.into()),
                ("ARIS_MCP_CHILD".into(), "ignored".into()),
            ]),
            &self.root,
        )
        .await
    }

    async fn call(&self, tool: &str, args: Value) -> Result<Value, String> {
        let handler = self.registry.get(&format!("mcp.local.{tool}")).unwrap();
        let output = handler
            .call(args, &self.ctx)
            .await
            .map_err(|e| e.to_string())?;
        Ok(serde_json::from_str(&output).unwrap())
    }

    async fn marker(&self, name: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.root.join(name).is_file() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[tokio::test]
async fn discovered_tools_share_one_session_and_preserve_results_errors_and_response_ids() {
    let f = Fixture::new("normal");
    let secret = "ARIS_MCP_TEST_SECRET";
    let previous = std::env::var_os(secret);
    std::env::set_var(secret, "should stay in the test process");
    let mounted = f.mount("normal").await;
    if let Some(value) = previous {
        std::env::set_var(secret, value);
    } else {
        std::env::remove_var(secret);
    }
    let names = mounted.unwrap();
    assert_eq!(names.len(), 6);
    assert!(names.contains(&"mcp.local.pair".to_owned()));
    let first = f.call("count", json!({})).await.unwrap();
    let second = f.call("count", json!({})).await.unwrap();
    let first = &first["structuredContent"];
    let second = &second["structuredContent"];
    assert_eq!(first["count"], 1);
    assert_eq!(second["count"], 2);
    assert_eq!(first["pid"], second["pid"]);
    assert_eq!(first["configuredEnv"], "normal");
    assert_eq!(first["childMarker"], "1");
    assert_eq!(first["secretInherited"], false);
    assert_eq!(
        Path::new(first["cwd"].as_str().unwrap())
            .canonicalize()
            .unwrap(),
        f.root.canonicalize().unwrap()
    );

    let (a, b) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            f.call("pair", json!({"label":"first"})),
            f.call("pair", json!({"label":"second"}))
        )
    })
    .await
    .unwrap();
    assert_eq!(a.unwrap()["content"][0]["text"], "first");
    assert_eq!(b.unwrap()["content"][0]["text"], "second");
    let large = "x".repeat(500_000);
    let (a, b) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(
            f.call("payload", json!({"data":""})),
            f.call("payload", json!({"data":large})),
        )
    })
    .await
    .unwrap();
    assert_eq!(
        a.unwrap()["content"][0]["text"].as_str().unwrap().len(),
        500_000
    );
    assert_eq!(b.unwrap()["content"][0]["text"], large);
    let error = f.call("error", json!({})).await.unwrap_err();
    assert!(
        error.contains("bad range") && error.contains("image/png") && error.contains("YWJj"),
        "{error}"
    );
    let error = f.call("rpc_error", json!({})).await.unwrap_err();
    assert!(
        error.contains("-32602") && error.contains("bad input") && error.contains("field"),
        "{error}"
    );

    for name in names {
        assert!(f.registry.unregister(&name));
    }
    f.marker("closed").await;
}

#[tokio::test]
async fn cancellation_with_a_late_reply_keeps_other_calls_usable() {
    let f = Fixture::new("cancel");
    let names = f.mount("normal").await.unwrap();
    let cancel = async {
        f.marker("holding").await;
        f.cancel.send(true).unwrap();
    };
    let (reply, _) = tokio::join!(f.call("hold", json!({})), cancel);
    assert!(reply.unwrap_err().contains("cancelled"));
    f.marker("cancelled").await;
    f.cancel.send(false).unwrap();
    assert_eq!(
        f.call("count", json!({})).await.unwrap()["structuredContent"]["count"],
        2
    );
    for name in names {
        assert!(f.registry.unregister(&name));
    }
    f.marker("closed").await;
}

#[tokio::test]
async fn discovery_failure_registers_no_partial_tools_and_closes_the_child() {
    let f = Fixture::new("broken");
    assert!(f
        .mount("broken")
        .await
        .unwrap_err()
        .to_string()
        .contains("repeated cursor"));
    assert!(f.registry.names().is_empty());
    f.marker("closed").await;
}

#[tokio::test]
async fn an_outer_deadline_cancels_the_call_and_shutdown_reaps_an_unresponsive_child() {
    let f = Fixture::new("timeout");
    let names = f.mount("ignore-eof").await.unwrap();
    let mut call = Box::pin(f.call("hold", json!({})));
    // Poll the request until the peer has received it, then expire its caller.
    tokio::select! {
        result = &mut call => panic!("unexpected response: {result:?}"),
        () = f.marker("holding") => {}
    }
    assert!(tokio::time::timeout(Duration::from_millis(10), call)
        .await
        .is_err());
    f.marker("cancelled").await;
    let port = fs::read_to_string(f.root.join("port"))
        .unwrap()
        .parse::<u16>()
        .unwrap();
    let addr = (std::net::Ipv4Addr::LOCALHOST, port);
    assert!(std::net::TcpListener::bind(addr).is_err());
    for name in names {
        assert!(f.registry.unregister(&name));
    }
    f.marker("closed").await;
    tokio::time::timeout(Duration::from_secs(8), async {
        while std::net::TcpListener::bind(addr).is_err() {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .expect("child still owns its listening port");
}
