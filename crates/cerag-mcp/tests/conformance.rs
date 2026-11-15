//! MCP conformance over the stdio wire format (newline-delimited JSON-RPC 2.0) for revisions 2025-11-25
//! and 2026-07-28 (TOOL-040 to TOOL-047, TOOL-060, INC-095).

use cerag_api::Api;
use cerag_catalog::{Index, IngestOptions, ingest};
use cerag_tools::cursor::CursorKey;
use cerag_tools::{Engine, Profile, RepoTarget};
use serde_json::{Value, json};
use std::process::Command;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct Client {
    write: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    read: BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    next: u64,
}

impl Client {
    async fn send(&mut self, v: Value) {
        let mut line = serde_json::to_vec(&v).unwrap();
        line.push(b'\n');
        self.write.write_all(&line).await.unwrap();
        self.write.flush().await.unwrap();
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        loop {
            let mut line = String::new();
            let n = tokio::time::timeout(std::time::Duration::from_secs(30), self.read.read_line(&mut line))
                .await
                .expect("response in time")
                .unwrap();
            assert!(n > 0, "server closed the connection");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == json!(id) {
                assert_eq!(v["jsonrpc"], "2.0");
                return v;
            }
        }
    }
}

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

fn api(profile: Profile) -> (tempfile::TempDir, Api) {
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
    (tmp, Api::new(engine, profile))
}

fn connect(api: Api) -> Client {
    let (client, server) = tokio::io::duplex(1 << 20);
    let (sr, sw) = tokio::io::split(server);
    tokio::spawn(async move {
        let _ = cerag_mcp::serve(api, sr, sw).await;
    });
    let (cr, cw) = tokio::io::split(client);
    Client {
        write: cw,
        read: BufReader::new(cr),
        next: 0,
    }
}

fn meta(version: &str) -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": version,
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "conformance", "version": "1"},
    })
}

fn check_tools(list: &Value, expected: usize) {
    let tools = list["tools"].as_array().unwrap();
    assert_eq!(tools.len(), expected);
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    let mut sorted = names.clone();
    sorted.sort_by_key(|n| {
        cerag_tools::definitions(Profile::Full)
            .iter()
            .position(|d| format!("cerag_{}", d.name) == *n)
    });
    assert_eq!(names, sorted, "fixed order");
    for t in tools {
        assert!(t["name"].as_str().unwrap().starts_with("cerag_"));
        assert_eq!(t["annotations"]["readOnlyHint"], true);
        assert_eq!(t["annotations"]["idempotentHint"], true);
        assert_eq!(t["annotations"]["destructiveHint"], false);
        assert_eq!(t["annotations"]["openWorldHint"], false);
        assert_eq!(t["inputSchema"]["type"], "object");
        assert_eq!(t["outputSchema"]["type"], "object");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn revision_2025_11_25_handshake_and_tools() {
    let (_tmp, api) = api(Profile::Core);
    let mut c = connect(api);
    let init = c
        .request(
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "old", "version": "1"}}),
        )
        .await;
    let r = &init["result"];
    assert_eq!(r["protocolVersion"], "2025-11-25", "{init}");
    assert_eq!(r["serverInfo"]["name"], "cerag");
    assert!(r["capabilities"]["tools"].is_object());
    assert!(
        r["instructions"].as_str().unwrap().len() < 300,
        "short instructions"
    );
    c.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
        .await;

    let list = c.request("tools/list", json!({})).await;
    check_tools(&list["result"], 8);

    let call = c
        .request(
            "tools/call",
            json!({"name": "cerag_search", "arguments": {"query": "handle_request"}}),
        )
        .await;
    let r = &call["result"];
    assert_eq!(r["isError"], false, "{call}");
    assert!(
        r.get("resultType").is_none(),
        "no resultType for 2025-11-25 peers: {call}"
    );
    assert_eq!(r["content"][0]["type"], "text");
    assert!(
        r["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("app/server.py:2-3@")
    );
    assert_eq!(r["content"][1]["type"], "resource_link");
    assert!(r["structuredContent"]["scope"]["generation"].is_string());
    assert!(r["structuredContent"]["results"][0]["trust"].is_string());

    // Invalid input is a tool execution error the model can read, not a protocol error (TOOL-046).
    let bad = c
        .request(
            "tools/call",
            json!({"name": "cerag_search", "arguments": {"query": "x", "mode": "fuzzy"}}),
        )
        .await;
    assert!(bad.get("error").is_none(), "{bad}");
    assert_eq!(bad["result"]["isError"], true);
    assert_eq!(bad["result"]["structuredContent"]["parameter"], "mode");
    assert!(
        bad["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("accepted: auto")
    );

    // Full-profile tools are not in the core profile.
    let missing = c
        .request(
            "tools/call",
            json!({"name": "cerag_index_status", "arguments": {}}),
        )
        .await;
    assert_eq!(missing["result"]["isError"], true, "{missing}");
}

#[tokio::test(flavor = "multi_thread")]
async fn revision_2026_07_28_is_stateless() {
    let (_tmp, api) = api(Profile::Full);
    let mut c = connect(api);
    let d = c
        .request("server/discover", json!({"_meta": meta("2026-07-28")}))
        .await;
    let r = &d["result"];
    let versions: Vec<&str> = r["supportedVersions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(versions, ["2025-11-25", "2026-07-28"], "{d}");
    assert_eq!(r["resultType"], "complete");
    assert!(r["ttlMs"].as_u64().unwrap() > 0);
    assert_eq!(r["cacheScope"], "public");
    assert_eq!(r["_meta"]["cerag/tools"]["version"], cerag_tools::TOOLS_VERSION);
    assert_eq!(r["_meta"]["cerag/tools"]["hash"], cerag_tools::manifest_hash());
    assert_eq!(r["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "cerag");

    // No initialize: every request carries its own version and capabilities.
    let list = c
        .request("tools/list", json!({"_meta": meta("2026-07-28")}))
        .await;
    let r = &list["result"];
    assert_eq!(r["resultType"], "complete", "{list}");
    assert_eq!(r["ttlMs"], cerag_mcp::LIST_TTL_MS);
    assert_eq!(r["cacheScope"], "public");
    check_tools(r, 14);

    // Trace context in `_meta` reaches the result (INC-095).
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    let mut m = meta("2026-07-28");
    m["traceparent"] = json!(format!("00-{trace}-00f067aa0ba902b7-01"));
    let call = c
        .request(
            "tools/call",
            json!({"_meta": m, "name": "cerag_open", "arguments": {"target": "app/server.py"}}),
        )
        .await;
    let r = &call["result"];
    assert_eq!(r["resultType"], "complete", "{call}");
    assert_eq!(r["isError"], false);
    assert_eq!(r["structuredContent"]["trace_id"], trace);

    // Cross-call state travels in explicit handles: a symbol id from one call works in the next.
    let s = c
        .request("tools/call", json!({"_meta": meta("2026-07-28"), "name": "cerag_symbol", "arguments": {"name": "handle_request"}}))
        .await;
    let id = s["result"]["structuredContent"]["results"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let o = c
        .request(
            "tools/call",
            json!({"_meta": meta("2026-07-28"), "name": "cerag_open", "arguments": {"target": id}}),
        )
        .await;
    assert_eq!(
        o["result"]["structuredContent"]["results"][0]["citation"]
            .as_str()
            .unwrap()
            .split('@')
            .next(),
        Some("app/server.py:2-3")
    );

    // A 2026-07-28 request without its required `_meta` is refused.
    let bare = c
        .request(
            "tools/list",
            json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
        )
        .await;
    assert!(bare.get("error").is_some(), "{bare}");
}

#[tokio::test(flavor = "multi_thread")]
async fn unsupported_versions_are_refused() {
    let (_tmp, api) = api(Profile::Core);
    let mut c = connect(api);
    let r = c
        .request("tools/list", json!({"_meta": meta("2099-01-01")}))
        .await;
    assert!(r.get("error").is_some(), "{r}");
}
