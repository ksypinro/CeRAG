//! Code mode (TOOL-061, BP-32): `cerag codemode serve` answers the generated Python and TypeScript
//! libraries over a local socket with the tools' envelopes, citations and trust labels included; tools
//! that are not served, and malformed requests, are refused. Scripts run as plain processes, and on
//! macOS also through `cerag codemode run`, in BP-36's sandbox.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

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

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn raw(socket: &Path, line: &str) -> serde_json::Value {
    let mut s = UnixStream::connect(socket).unwrap();
    writeln!(s, "{line}").unwrap();
    let mut out = String::new();
    BufReader::new(&s).read_line(&mut out).unwrap();
    serde_json::from_str(&out).unwrap()
}

#[test]
fn scripts_call_the_read_tools_through_the_libraries() {
    let tmp = tempfile::tempdir().unwrap();
    let (home, src) = (tmp.path().join("home"), tmp.path().join("src"));
    std::fs::create_dir_all(src.join("net")).unwrap();
    std::fs::write(
        src.join("net/retry.py"),
        "def retry_with_backoff(call, attempts=5):\n    \"\"\"Calls again after a growing delay.\"\"\"\n    return call()\n",
    )
    .unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let bin = env!("CARGO_BIN_EXE_cerag");
    let ok = Command::new(bin)
        .args(["index", src.to_str().unwrap()])
        .env("CERAG_HOME", &home)
        .status()
        .unwrap();
    assert!(ok.success());
    let socket = tmp.path().join("cm.sock");
    let _server = Server(
        Command::new(bin)
            .args([
                "codemode",
                "serve",
                "--socket",
                socket.to_str().unwrap(),
                "--repo",
                src.to_str().unwrap(),
            ])
            .env("CERAG_HOME", &home)
            .env_remove("CERAG_LOG")
            .spawn()
            .unwrap(),
    );
    let t = Instant::now();
    while UnixStream::connect(&socket).is_err() {
        assert!(t.elapsed() < Duration::from_secs(20), "the server did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Refusals: a tool that is not served, and a line that is not JSON.
    let r = raw(&socket, r#"{"tool": "find_tools", "args": {}}"#);
    assert_eq!(r["error"]["code"], "not_found", "{r}");
    let r = raw(&socket, "not json");
    assert_eq!(r["error"]["code"], "invalid_params");
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk");
    // Python: a loop over search results, opening each, returning only citations.
    let py = r#"
import json, cerag_codemode as c
found = c.search("retry_with_backoff", limit=3)
out = [{"citation": i["citation"], "trust": i["trust"]} for i in found["results"]]
opened = c.open(out[0]["citation"])
out.append({"opened": c.citations(opened)})
try:
    c.open("no/such/file.py")
except c.CeragError as e:
    out.append({"error": e.code})
print(json.dumps(out))
"#;
    let o = Command::new("python3")
        .args([
            "-I",
            "-c",
            &format!(
                "import sys; sys.path.insert(0, {:?}); {py}",
                root.join("py").display().to_string()
            ),
        ])
        .env("CERAG_CODEMODE_SOCKET", &socket)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(
        v[0]["citation"].as_str().unwrap().starts_with("net/retry.py:"),
        "{v}"
    );
    assert_eq!(v[0]["trust"], "R2");
    assert!(
        v[1]["opened"][0].as_str().unwrap().starts_with("net/retry.py"),
        "{v}"
    );
    assert_eq!(v[2]["error"], "not_found", "{v}");
    // The same script in the sandbox (SEC-086, BP-36): the socket works, the network does not.
    if cfg!(target_os = "macos") {
        let script = tmp.path().join("sandboxed.py");
        std::fs::write(
            &script,
            "import cerag_codemode as c, socket\nprint(c.search(\"retry_with_backoff\", limit=1)[\"results\"][0][\"citation\"])\ntry:\n    socket.create_connection((\"example.com\", 443), timeout=3)\n    print(\"network open\")\nexcept OSError:\n    print(\"network closed\")\n",
        )
        .unwrap();
        let o = Command::new(bin)
            .args([
                "codemode",
                "run",
                "--socket",
                socket.to_str().unwrap(),
                "--sdk",
                root.to_str().unwrap(),
                "--timeout",
                "60",
            ])
            .arg(&script)
            .env("CERAG_HOME", &home)
            .output()
            .unwrap();
        let r: serde_json::Value = serde_json::from_slice(&o.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&o.stderr)));
        let out = r["stdout"]["text"].as_str().unwrap();
        assert!(o.status.success(), "{r}");
        assert!(
            out.starts_with("net/retry.py:") && out.ends_with("network closed\n"),
            "{r}"
        );
        assert_eq!(r["stdout"]["trust"], "X", "script output is untrusted");
    }
    // TypeScript, when Node is installed (it runs .ts files without a build step).
    if Command::new("node").arg("--version").output().is_ok() {
        let script = tmp.path().join("script.ts");
        std::fs::write(
            &script,
            format!(
                "import * as c from {:?};\nconst found = await c.search({{ query: \"retry_with_backoff\", limit: 3 }});\nconsole.log(JSON.stringify(c.citations(found)));\n",
                root.join("ts/cerag_codemode.ts").display().to_string()
            ),
        )
        .unwrap();
        let o = Command::new("node")
            .arg(&script)
            .env("CERAG_CODEMODE_SOCKET", &socket)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert!(v[0].as_str().unwrap().starts_with("net/retry.py:"), "{v}");
    }
}
