//! CLI parity with the tool API (TOOL-023): the same operations and schemas, `--json`, stable exit codes,
//! and the MCP server on stdio from the real binary.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};

fn git(dir: &Path, args: &[&str]) {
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
    assert!(ok, "git {args:?}");
}

fn cerag(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .args(args)
        .env("CERAG_HOME", home)
        .env_remove("CERAG_LOG")
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn setup() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home) = (tmp.path().join("src"), tmp.path().join("home"));
    std::fs::create_dir_all(src.join("pkg")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(
        src.join("pkg/server.py"),
        "class HttpServer:\n    \"\"\"Serves HTTP.\"\"\"\n\n    def handle_request(self, req):\n        return req\n",
    )
    .unwrap();
    std::fs::write(
        src.join("pyproject.toml"),
        "[project]\nname = \"srv\"\nversion = \"1.0\"\ndependencies = [\"flask==3.0.2\"]\n",
    )
    .unwrap();
    std::fs::create_dir_all(src.join("tests")).unwrap();
    std::fs::write(
        src.join("tests/test_server.py"),
        "from pkg.server import HttpServer\n\n\ndef test_handle():\n    HttpServer().handle_request(1)\n",
    )
    .unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let (code, _, err) = cerag(&home, &["index", src.to_str().unwrap(), "--name", "t"]);
    assert_eq!(code, 0, "{err}");
    (tmp, src, home)
}

#[test]
fn cli_and_call_return_the_same_structured_result() {
    let (_t, src, home) = setup();
    let repo = src.to_str().unwrap();
    let (code, a, _) = cerag(
        &home,
        &[
            "search",
            "handle_request",
            "--exclude",
            "test",
            "--json",
            "--repo",
            repo,
            "--name",
            "t",
        ],
    );
    assert_eq!(code, 0);
    let (_, b, _) = cerag(
        &home,
        &[
            "call",
            "search",
            r#"{"query": "handle_request", "exclude": ["test"]}"#,
            "--json",
            "--repo",
            repo,
            "--name",
            "t",
        ],
    );
    let (_, c, _) = cerag(
        &home,
        &[
            "call",
            "cerag_search",
            r#"{"query": "handle_request", "exclude": ["test"]}"#,
            "--json",
            "--repo",
            repo,
            "--name",
            "t",
        ],
    );
    let strip = |s: &str| {
        let mut v: serde_json::Value = serde_json::from_str(s).unwrap();
        // Cursor expiry depends on the clock; everything else must match.
        v["next_cursor"] = serde_json::Value::Null;
        v
    };
    assert_eq!(strip(&a), strip(&b));
    assert_eq!(strip(&a), strip(&c));
    assert_eq!(
        strip(&a)["results"][0]["id"],
        "pkg/server.py#HttpServer.handle_request"
    );

    // The id from one command works verbatim in the next.
    let (code, out, _) = cerag(
        &home,
        &[
            "open",
            "pkg/server.py#HttpServer.handle_request",
            "--repo",
            repo,
            "--name",
            "t",
        ],
    );
    assert_eq!(code, 0);
    assert!(out.contains("    4 |     def handle_request"), "{out}");
    let (code, out, _) = cerag(&home, &["symbol", "HttpServer", "--repo", repo, "--name", "t"]);
    assert!(code == 0 && out.contains("// Serves HTTP."), "{out}");
    let (code, out, _) = cerag(
        &home,
        &[
            "history",
            "pkg/server.py:4-5",
            "--blame",
            "--repo",
            repo,
            "--name",
            "t",
        ],
    );
    assert!(code == 0 && out.contains("▸ [X] pkg/server.py:4-5@"), "{out}");
    let (code, out, _) = cerag(&home, &["tests", "handle_request", "--repo", repo, "--name", "t"]);
    assert!(
        code == 0
            && out.contains("tests/test_server.py#test_handle")
            && out.contains("run: pytest tests/test_server.py::test_handle"),
        "{out}"
    );
    let (code, out, _) = cerag(
        &home,
        &[
            "impact",
            "pkg/server.py#HttpServer.handle_request",
            "--repo",
            repo,
            "--name",
            "t",
        ],
    );
    assert!(code == 0 && out.contains("test · pytest"), "{out}");
    let (code, out, _) = cerag(
        &home,
        &[
            "history",
            "pkg/server.py",
            "--mode",
            "diff",
            "--repo",
            repo,
            "--name",
            "t",
        ],
    );
    assert!(code == 0 && out.contains("added ·"), "{out}");
    let (code, out, _) = cerag(&home, &["graph", "projects", "--repo", repo, "--name", "t"]);
    assert!(code == 0 && out.contains("srv") && out.contains("pip"), "{out}");
    let (code, out, _) = cerag(&home, &["dependencies", "srv", "--repo", repo, "--name", "t"]);
    assert!(code == 0 && out.contains("flask 3.0.2"), "{out}");
    let (code, out, _) = cerag(&home, &["tree", "--repo", repo, "--name", "t"]);
    assert!(
        code == 0 && out.contains("pkg@") && out.contains("dir · 1 files"),
        "{out}"
    );
    let (code, out, _) = cerag(&home, &["index-status", "--json", "--repo", repo, "--name", "t"]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["results"][0]["data"]["status"]["tools"]["version"],
        cerag_tools_version()
    );
}

fn cerag_tools_version() -> String {
    let (_, out, _) = cerag(Path::new("/nonexistent-home"), &["tools"]);
    out.split_whitespace().nth(1).unwrap().to_string()
}

#[test]
fn exit_codes_are_stable() {
    let (_t, src, home) = setup();
    let repo = src.to_str().unwrap();
    let run = |args: &[&str]| {
        let mut v = args.to_vec();
        v.extend(["--repo", repo, "--name", "t"]);
        cerag(&home, &v).0
    };
    assert_eq!(run(&["search", "handle_request"]), 0);
    assert_eq!(run(&["search", "nothing_matches_zzz"]), 1);
    assert_eq!(run(&["search", "x", "--mode", "bogus"]), 2);
    assert_eq!(run(&["search", "x", "--bogus-flag"]), 2);
    assert_eq!(run(&["open", "pkg/missing.py"]), 3);
    assert_eq!(run(&["search", "x", "--ref", "refs/heads/none"]), 2);
    let (code, _, err) = cerag(
        &home,
        &[
            "search",
            "x",
            "--repo",
            repo,
            "--name",
            "t",
            "--max-tokens",
            "99999",
        ],
    );
    assert!(code == 2 && err.contains("max_tokens"), "{err}");
}

#[test]
fn mcp_over_stdio_from_the_binary() {
    let (_t, src, home) = setup();
    let mut child = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .args([
            "mcp",
            "--repo",
            src.to_str().unwrap(),
            "--name",
            "t",
            "--profile",
            "core",
            // The in-process server; tests/daemon.rs covers the daemon path.
            "--no-daemon",
        ])
        .env("CERAG_HOME", &home)
        .env_remove("CERAG_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let meta = serde_json::json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let mut ask = |id: u64, method: &str, params: serde_json::Value| -> serde_json::Value {
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON-RPC on stdout: {line:?}: {e}"))
    };
    let list = ask(1, "tools/list", serde_json::json!({"_meta": meta}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 8, "{list}");
    let call = ask(
        2,
        "tools/call",
        serde_json::json!({"_meta": meta, "name": "cerag_search", "arguments": {"query": "HttpServer"}}),
    );
    assert_eq!(call["result"]["isError"], false, "{call}");
    assert!(
        call["result"]["structuredContent"]["results"][0]["citation"]
            .as_str()
            .unwrap()
            .starts_with("pkg/server.py:")
    );
    drop(stdin);
    assert!(
        child.wait().unwrap().success(),
        "clean exit when the client closes stdin"
    );
}
