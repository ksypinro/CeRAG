//! MCP over Streamable HTTP (server mode, BP-22; TOOL-040, TOOL-041): stateless requests for revision
//! 2026-07-28, DNS-rebinding protection on the Host header, and loopback-only binding without
//! authentication (BP-24 adds it: `tests/http_auth.rs`).

use cerag_api::Api;
use cerag_catalog::{Index, IngestOptions, ingest};
use cerag_tools::cursor::CursorKey;
use cerag_tools::{Engine, Profile, RepoTarget};
use serde_json::{Value, json};
use std::process::Command;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn git(dir: &std::path::Path, args: &[&str]) {
    let ok = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok);
}

fn api() -> (tempfile::TempDir, Api) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir_all(src.join("app")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(
        src.join("app/server.py"),
        "class HttpServer:\n    def handle_request(self, req):\n        return req\n",
    )
    .unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = cerag_git::Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let opts = IngestOptions {
        repo_name: "t".into(),
        rev: "HEAD".into(),
        ref_name: "HEAD".into(),
        config_hash: "c".into(),
        isolation: Default::default(),
    };
    ingest(&repo, &idx.store, &idx.catalog, &opts).unwrap();
    let engine = Engine::new(
        idx,
        CursorKey::from_bytes([1; 32]),
        vec![RepoTarget {
            root: std::fs::canonicalize(&src).unwrap(),
            name: "t".into(),
        }],
    );
    (tmp, Api::new(engine, Profile::Core))
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "http-test", "version": "1"},
    })
}

/// One HTTP/1.0 exchange: (status, body). The connection closes after the response.
async fn post(port: u16, host: &str, version: &str, body: &Value) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    // 2026-07-28 mirrors the method, and a tool call's name, in headers for routing.
    let mut routing = String::new();
    if version == "2026-07-28" {
        routing = format!("Mcp-Method: {}\r\n", body["method"].as_str().unwrap());
        if let Some(name) = body["params"]["name"].as_str() {
            routing.push_str(&format!("Mcp-Name: {name}\r\n"));
        }
    }
    let body = serde_json::to_vec(body).unwrap();
    let head = format!(
        "POST /mcp HTTP/1.0\r\nHost: {host}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nMCP-Protocol-Version: {version}\r\n\
         {routing}Content-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes()).await.unwrap();
    s.write_all(&body).await.unwrap();
    let mut out = Vec::new();
    let read = tokio::time::timeout(std::time::Duration::from_secs(30), s.read_to_end(&mut out))
        .await
        .expect("response in time");
    // A server that refuses a request before reading its body may reset the connection.
    if let Err(e) = read
        && out.is_empty()
    {
        assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset, "{e}");
        return (0, "connection reset".into());
    }
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, body.to_string())
}

/// The JSON-RPC message in a body: plain JSON, or the `data:` line of an event stream.
fn message(body: &str) -> Value {
    if let Ok(v) = serde_json::from_str(body) {
        return v;
    }
    let data = body
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(str::trim)
        .find(|d| !d.is_empty())
        .unwrap_or_else(|| panic!("no message in {body}"));
    serde_json::from_str(data).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn both_revisions_use_the_same_stateless_http_server() {
    let (_tmp, api) = api();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let hosts = vec![format!("127.0.0.1:{port}")];
    let server = tokio::spawn(cerag_mcp::serve_http(api, listener, hosts, None, async {
        let _ = stopped.await;
    }));
    let host = format!("127.0.0.1:{port}");

    let (status, body) = post(
        port,
        &host,
        "2025-11-25",
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                "protocolVersion": "2025-11-25", "capabilities": {},
                "clientInfo": {"name": "legacy-drill", "version": "1"}
            }
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(message(&body)["result"]["protocolVersion"], "2025-11-25");
    let (status, body) = post(
        port,
        &host,
        "2025-11-25",
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": "cerag_symbol", "arguments": {"name": "handle_request"}
            }
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let legacy = message(&body);
    assert_eq!(legacy["result"]["isError"], false, "{legacy}");

    // Each request stands alone: no initialize, no session (TOOL-041).
    let (status, body) = post(
        port,
        &host,
        "2026-07-28",
        &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"_meta": meta()}}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let list = message(&body);
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{list}"))
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"cerag_search"), "{names:?}");

    let (status, body) = post(
        port,
        &host,
        "2026-07-28",
        &json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
            "_meta": meta(), "name": "cerag_symbol", "arguments": {"name": "handle_request"}}}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let call = message(&body);
    assert_eq!(call["result"]["isError"], false, "{call}");
    assert_eq!(
        legacy["result"]["structuredContent"]["results"][0]["citation"],
        call["result"]["structuredContent"]["results"][0]["citation"]
    );
    assert!(
        call["result"]["structuredContent"]["results"][0]["citation"]
            .as_str()
            .unwrap()
            .contains("app/server.py"),
        "{call}"
    );

    // DNS rebinding: a request naming another host is refused (an error status, or a reset).
    let (status, _) = post(
        port,
        "attacker.example:80",
        "2026-07-28",
        &json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list", "params": {"_meta": meta()}}),
    )
    .await;
    assert!(status == 0 || status >= 400, "status {status}");

    let _ = stop.send(());
    server.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn only_loopback_addresses_are_served_without_authentication() {
    let (_tmp, api) = api();
    // Any non-loopback local address: binding 0.0.0.0 listens on every interface.
    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let err = cerag_mcp::serve_http(api, listener, vec![], None, async {})
        .await
        .unwrap_err();
    assert!(err.to_string().contains("loopback"), "{err}");
}
