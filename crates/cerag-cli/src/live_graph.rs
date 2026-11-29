//! On-demand compiler navigation in a private snapshot of a dirty worktree.

use crate::{index_cmd, sandbox_cmd};
use cerag_catalog::{manifest, precise};
use cerag_git::Repo;
use cerag_sandbox::{Command, Limits, Sandbox, SandboxSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ExitCode, Stdio};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

const MAX_MESSAGE: usize = 1 << 20;
const IDLE: Duration = Duration::from_secs(12);
const STARTUP: Duration = Duration::from_secs(35);
const WALL: Duration = Duration::from_secs(60);
const MEMORY: u64 = 2 << 30;
const SCRATCH_CAP: u64 = 128 << 20;

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Operation {
    Definition,
    References,
    Hover,
    Incoming,
    Outgoing,
}

impl Operation {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "definition" => Self::Definition,
            "references" => Self::References,
            "hover" => Self::Hover,
            "incoming" => Self::Incoming,
            "outgoing" => Self::Outgoing,
            _ => return None,
        })
    }
}

#[derive(Deserialize, Serialize)]
struct Request {
    executable: PathBuf,
    clangd: bool,
    path: String,
    line: u32,
    column: u32,
    op: Operation,
}

fn invalid(why: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, why)
}

fn read_frame(stream: &mut impl BufRead) -> std::io::Result<Value> {
    let mut length = None;
    let mut budget = 4096;
    loop {
        let mut header = Vec::new();
        let bytes = stream.take(budget).read_until(b'\n', &mut header)?;
        if bytes == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        budget -= bytes as u64;
        if budget == 0 || !header.ends_with(b"\r\n") {
            return Err(invalid("invalid JSON-RPC headers"));
        }
        if header == b"\r\n" {
            break;
        }
        let header = std::str::from_utf8(&header).map_err(|_| invalid("invalid JSON-RPC header"))?;
        let (name, value) = header
            .split_once(':')
            .ok_or_else(|| invalid("invalid JSON-RPC header"))?;
        if name.eq_ignore_ascii_case("content-length") {
            let size = value
                .trim()
                .parse::<usize>()
                .map_err(|_| invalid("invalid content length"))?;
            if length.replace(size).is_some() || size > MAX_MESSAGE {
                return Err(invalid("invalid content length"));
            }
        }
    }
    let mut contents = vec![0; length.ok_or_else(|| invalid("no content length"))?];
    stream.read_exact(&mut contents)?;
    serde_json::from_slice(&contents).map_err(std::io::Error::other)
}

fn write_frame(mut dest: impl Write, message: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(message)?;
    if bytes.len() > MAX_MESSAGE {
        return Err(invalid("request exceeds the JSON-RPC message limit"));
    }
    write!(dest, "Content-Length: {}\r\n\r\n", bytes.len())?;
    dest.write_all(&bytes)?;
    dest.flush()
}

struct Session {
    child: Child,
    input: ChildStdin,
    output: Receiver<std::io::Result<Value>>,
    id: u64,
}

impl Session {
    fn start(request: &Request, root: &Path) -> Result<Self, String> {
        let mut cmd = std::process::Command::new(&request.executable);
        cmd.current_dir(root).env("CARGO_NET_OFFLINE", "true");
        if request.clangd {
            cmd.arg("--background-index=false");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let input = child.stdin.take().expect("piped stdin");
        let output = child.stdout.take().expect("piped stdout");
        let (tx, rx) = sync_channel(4);
        std::thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                let message = read_frame(&mut output);
                let end = message.is_err();
                if tx.send(message).is_err() || end {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input,
            output: rx,
            id: 0,
        })
    }

    fn call(&mut self, method: &str, params: Value, idle: Duration) -> Result<Value, String> {
        self.id += 1;
        write_frame(
            &mut self.input,
            &json!({
                "jsonrpc": "2.0", "id": self.id, "method": method, "params": params
            }),
        )
        .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + idle;
        loop {
            let reply = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|e| format!("language server {method}: {e}"))?
                .map_err(|e| format!("language server {method}: {e}"))?;
            if reply.get("method").is_some() {
                if let Some(id) = reply.get("id") {
                    write_frame(
                        &mut self.input,
                        &json!({
                            "jsonrpc": "2.0", "id": id, "error": {
                                "code": -32601, "message": "client request unsupported"
                            }
                        }),
                    )
                    .map_err(|e| e.to_string())?;
                }
            } else if reply["id"] == self.id {
                if let Some(result) = reply.get("result") {
                    return Ok(result.clone());
                }
                let code = reply["error"]["code"].as_i64().unwrap_or_default();
                return Err(format!(
                    "language server {method} failed with JSON-RPC code {code}"
                ));
            }
            if Instant::now() >= deadline {
                return Err(format!("language server {method} exceeded its idle budget"));
            }
        }
    }

    fn wait_for_rust_workspace(&mut self) -> Result<(), String> {
        let deadline = Instant::now() + STARTUP;
        while Instant::now() < deadline {
            let notice = self
                .output
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| "rust-analyzer did not finish loading the workspace in time")?
                .map_err(|e| e.to_string())?;
            if notice["method"] == "experimental/serverStatus" && notice["params"]["quiescent"] == true {
                return Ok(());
            }
            if notice.get("method").is_some()
                && let Some(id) = notice.get("id")
            {
                write_frame(
                    &mut self.input,
                    &json!({
                        "jsonrpc": "2.0", "id": id, "error": {
                            "code": -32601, "message": "client request unsupported"
                        }
                    }),
                )
                .map_err(|e| e.to_string())?;
            }
        }
        Err("rust-analyzer did not finish loading the workspace in time".into())
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        write_frame(
            &mut self.input,
            &json!({
                "jsonrpc": "2.0", "method": method, "params": params
            }),
        )
        .map_err(|e| e.to_string())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for b in path.as_os_str().as_encoded_bytes() {
        match b {
            b'/' | b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(*b as char)
            }
            other => {
                use std::fmt::Write;
                let _ = write!(uri, "%{other:02X}");
            }
        }
    }
    uri
}

fn ask(request: &Request, root: &Path, text: &str) -> Result<Value, String> {
    let root_uri = uri(root);
    let document = uri(&root.join(&request.path));
    let mut session = Session::start(request, root)?;
    let init = session.call("initialize", json!({
        "processId": std::process::id(),
        "rootUri": root_uri,
        "capabilities": {"general": {"positionEncodings": ["utf-16"]}, "offsetEncoding": ["utf-16"], "experimental": {"serverStatusNotification": true}},
        "workspaceFolders": [{"uri": root_uri, "name": "worktree"}],
        "initializationOptions": {"cargo": {"buildScripts": {"enable": false}}, "procMacro": {"enable": false},
                "cachePriming": {"enable": false}, "files": {"watcher": "client"}}
    }), IDLE)?;
    if init["capabilities"]["positionEncoding"]
        .as_str()
        .is_some_and(|enc| enc != "utf-16")
        || init["offsetEncoding"].as_str().is_some_and(|enc| enc != "utf-16")
    {
        return Err("language server selected an unsupported position encoding".into());
    }
    session.notify("initialized", json!({}))?;
    session.notify(
        "textDocument/didOpen",
        json!({
            "textDocument": {"uri": document, "version": 1, "text": text,
                "languageId": if request.clangd {
                    if request.path.ends_with(".c") { "c" } else { "cpp" }
                } else { "rust" }}
        }),
    )?;
    if !request.clangd {
        session.wait_for_rust_workspace()?;
    }
    let mut location = json!({
        "textDocument": {"uri": document},
        "position": {"line": request.line, "character": request.column},
    });
    let result = match request.op {
        Operation::Definition => session.call("textDocument/definition", location, IDLE)?,
        Operation::References => {
            location["context"] = json!({"includeDeclaration": true});
            session.call("textDocument/references", location, IDLE)?
        }
        Operation::Hover => session.call("textDocument/hover", location, IDLE)?,
        Operation::Incoming | Operation::Outgoing => {
            let items = session.call("textDocument/prepareCallHierarchy", location, IDLE)?;
            let method = if matches!(request.op, Operation::Incoming) {
                "callHierarchy/incomingCalls"
            } else {
                "callHierarchy/outgoingCalls"
            };
            let mut calls = Vec::new();
            for item in items.as_array().into_iter().flatten().take(4) {
                calls
                    .push(json!({"item": item, "calls": session.call(method, json!({"item": item}), IDLE)?}));
            }
            json!(calls)
        }
    };
    if session
        .call("shutdown", Value::Null, Duration::from_secs(1))
        .is_ok()
    {
        let _ = session.notify("exit", Value::Null);
    }
    Ok(result)
}

fn server_for(file: &str) -> Option<&'static str> {
    match file.rsplit_once('.')?.1 {
        "rs" => Some("rust-analyzer"),
        "c" | "h" | "cc" | "hh" | "cpp" | "hpp" | "cxx" | "hxx" => Some("clangd"),
        _ => None,
    }
}

/// Invoked inside the existing local sandbox to exchange a bounded sequence of LSP messages.
pub fn session() -> ExitCode {
    let result = (|| {
        if std::env::var("CERAG_SANDBOX").as_deref() != Ok("1") {
            return Err("the language server supervisor needs the local sandbox".into());
        }
        let request: Request =
            serde_json::from_reader(std::io::stdin().take(64 << 10)).map_err(|e| e.to_string())?;
        if !request.executable.is_absolute() || server_for(&request.path).is_none() {
            return Err("invalid language server request".into());
        }
        cerag_git::check_path(&request.path).map_err(|_| "invalid language server path")?;
        let root = std::env::current_dir().map_err(|e| e.to_string())?;
        let mut text = String::new();
        let source = root.join(&request.path);
        let file = std::fs::File::open(source).map_err(|e| e.to_string())?;
        file.take(MAX_MESSAGE as u64)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        if text.len() >= MAX_MESSAGE {
            return Err("file exceeds the language server message limit".into());
        }
        ask(&request, &root, &text)
    })();
    match result {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(e) => index_cmd::fail(e),
    }
}

fn lock(path: &Path) -> Result<std::fs::File, String> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.try_lock()
        .map_err(|_| "a language server session is already running".to_string())?;
    Ok(file)
}

fn rebase(result: &mut Value, scratch: &Path) -> bool {
    match result {
        Value::Object(fields) => {
            for name in ["uri", "targetUri"] {
                if let Some(uri) = fields.get_mut(name) {
                    let Some(path) = uri.as_str().and_then(cerag_link::scip::file_uri_path) else {
                        return false;
                    };
                    let Some(relative) = path.strip_prefix(scratch).ok().and_then(Path::to_str) else {
                        return false;
                    };
                    if cerag_git::check_path(relative).is_err() {
                        return false;
                    }
                    *uri = json!(relative);
                }
            }
            for value in fields.values_mut() {
                if !rebase(value, scratch) {
                    return false;
                }
            }
        }
        Value::Array(values) => {
            values.retain_mut(|v| rebase(v, scratch));
        }
        _ => {}
    }
    true
}

fn run(repo: &Repo, request: &Request) -> Result<(), String> {
    let home = cerag_daemon::paths::home();
    std::fs::create_dir_all(&home).map_err(|e| e.to_string())?;
    let _slot = lock(&home.join("live-language-server.lock"))?;
    let index = index_cmd::open()?;
    let name = format!("local:{}", repo.path().display());
    let overlay = cerag_daemon::overlay::update(repo, &index, &name, "default")?;
    if !overlay.exact_base {
        return Err("index HEAD first to distinguish dirty files from committed changes".into());
    }
    if overlay.changed == 0 && overlay.deleted == 0 {
        return Err("the working-tree overlay is clean".into());
    }
    let root = overlay.generation.root().ok_or("overlay has no manifest")?;
    let files = manifest::files(&index.store, &root).map_err(|e| e.to_string())?;
    if !files
        .iter()
        .any(|(path, rec)| path == &request.path && precise::eligible(rec) && rec.size < MAX_MESSAGE as u64)
    {
        return Err("the source file is unavailable to the language server".into());
    }
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let scratch = temp.path().canonicalize().map_err(|e| e.to_string())?;
    let mut size = 0u64;
    for (path, rec) in files.into_iter().filter(|(_, rec)| precise::eligible(rec)) {
        size = size.saturating_add(rec.size);
        if size > SCRATCH_CAP {
            return Err("working-tree snapshot exceeds 128 MiB".into());
        }
        let dest = scratch.join(&path);
        std::fs::create_dir_all(dest.parent().expect("relative path")).map_err(|e| e.to_string())?;
        let bytes = repo
            .read_blob(&rec.blob_oid, rec.size)
            .map_err(|e| e.to_string())?;
        std::fs::write(dest, bytes).map_err(|e| e.to_string())?;
    }
    let host = cerag_buildenv::host::detect();
    let mut spec = SandboxSpec::new(&scratch);
    spec.read_allow = host.read_allow.clone();
    spec.read_allow.push(request.executable.clone());
    let limits = Limits {
        wall: WALL,
        memory_bytes: MEMORY,
        output_bytes: MAX_MESSAGE,
        output_kill_bytes: MAX_MESSAGE as u64,
        processes: 64,
        ..Default::default()
    };
    let launcher = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut sandbox = sandbox_cmd::open(&spec, false)?;
    let mut cmd = Command::new([launcher.display().to_string(), "__lsp-session".into()])
        .env("CARGO_NET_OFFLINE", "true");
    let mut opts = cerag_buildenv::validate::Options::new(&scratch);
    opts.host = host;
    cmd = cmd.env("PATH", opts.path(&Default::default()));
    for (key, value) in opts.host.env {
        cmd = cmd.env(key, value);
    }
    cmd.stdin = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    let result = sandbox.exec(&cmd, &limits).map_err(|e| e.to_string())?;
    if !result.ok() || !result.alerts.is_empty() {
        return Err(format!(
            "language server session failed ({:?}, code {:?})",
            result.killed, result.code
        ));
    }
    let mut answer: Value = serde_json::from_str(&result.stdout.text).map_err(|e| e.to_string())?;
    if !rebase(&mut answer, &scratch) {
        answer = Value::Null;
    }
    println!(
        "{}",
        json!({"tier": "exact", "generation": overlay.generation.id,
        "server": server_for(&request.path), "position_encoding": "utf-16", "answer": answer})
    );
    Ok(())
}

pub fn graph(args: &[&str]) -> ExitCode {
    let result = (|| {
        const USAGE: &str = "usage: cerag graph live definition|references|hover|incoming|outgoing FILE LINE COLUMN --server FILE [--repo DIR]";
        let [method, file, line, column, options @ ..] = args else {
            return Err(USAGE.into());
        };
        let op = Operation::parse(method).ok_or(USAGE)?;
        cerag_git::check_path(file).map_err(|_| "invalid working-tree file path")?;
        let server = server_for(file).ok_or("language server unavailable for this file type")?;
        let number = |n: &str| {
            n.parse::<u32>()
                .map_err(|_| "line and column are 0-based integers")
        };
        let mut repo = PathBuf::from(".");
        let mut executable = None;
        let (options, remainder) = options.as_chunks::<2>();
        for opt in options {
            match opt[0] {
                "--repo" => repo = opt[1].into(),
                "--server" => executable = Some(PathBuf::from(opt[1])),
                _ => return Err(USAGE.into()),
            }
        }
        if !remainder.is_empty() {
            return Err(USAGE.into());
        }
        let executable = executable
            .filter(|p| p.is_absolute() && p.is_file())
            .ok_or("language server unavailable. Pass its absolute executable path with --server")?;
        let repo = Repo::open(repo.canonicalize().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        run(
            &repo,
            &Request {
                executable,
                clangd: server == "clangd",
                path: (*file).into(),
                line: number(line)?,
                column: number(column)?,
                op,
            },
        )
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => index_cmd::fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_rpc_frames_are_bounded_and_bytes_are_counted() {
        let mut bytes = Vec::new();
        let expected = json!({"jsonrpc": "2.0", "result": "猫"});
        write_frame(&mut bytes, &expected).unwrap();
        assert_eq!(read_frame(&mut &bytes[..]).unwrap(), expected);
        assert!(read_frame(&mut &b"Content-Length: 99999999\r\n\r\n"[..]).is_err());
        assert!(read_frame(&mut &b"Content-Length: 1\r\nContent-Length: 2\r\n\r\n"[..]).is_err());
    }

    #[test]
    fn live_locations_stay_in_the_worktree() {
        let mut locations = json!([
            {"uri": "file:///ws/a%20b.rs"},
            {"uri": "file:///ws/%2E%2E/outside"},
            {"uri": "file:///other/a.rs"}
        ]);
        assert!(rebase(&mut locations, Path::new("/ws")));
        assert_eq!(locations, json!([{"uri": "a b.rs"}]));
    }

    #[test]
    fn only_one_session_can_hold_a_slot() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("slot");
        let first = lock(&path).unwrap();
        assert!(lock(&path).is_err());
        drop(first);
        assert!(lock(&path).is_ok());
    }

    #[test]
    fn an_idle_server_cannot_keep_a_request_open() {
        let mut cmd = std::process::Command::new("/bin/sleep");
        let mut child = cmd.arg("10").stdin(Stdio::piped()).spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let (_silent, output) = sync_channel(1);
        let mut session = Session {
            child,
            input,
            output,
            id: 0,
        };
        let start = Instant::now();
        assert!(
            session
                .call("initialize", Value::Null, Duration::from_millis(20))
                .is_err()
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        let pid = session.child.id();
        drop(session);
        assert!(
            rustix::process::test_kill_process(rustix::process::Pid::from_raw(pid as i32).unwrap()).is_err()
        );
    }

    #[test]
    #[ignore = "requires the pinned rust-analyzer and Apple clangd on the host"]
    fn local_language_servers_answer_fixture_requests() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/eval/bp46/fixtures/rust");
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let rust = home.join(".rustup/toolchains/1.99.0-aarch64-apple-darwin/bin/rust-analyzer");
        if rust.is_file() {
            let scratch = tempfile::tempdir().unwrap();
            let dir = scratch.path().canonicalize().unwrap();
            std::fs::create_dir(dir.join("src")).unwrap();
            for file in ["Cargo.toml", "Cargo.lock", "src/lib.rs"] {
                std::fs::copy(fixture.join(file), dir.join(file)).unwrap();
            }
            let text = std::fs::read_to_string(dir.join("src/lib.rs")).unwrap();
            let request = Request {
                executable: rust,
                clangd: false,
                path: "src/lib.rs".into(),
                line: 5,
                column: 4,
                op: Operation::Definition,
            };
            let raw = cerag_link::scip::decode(&std::fs::read(fixture.join("index.scip")).unwrap()).unwrap();
            let document = &raw.documents[0];
            let occurrence = document
                .occurrences
                .iter()
                .find(|o| o.line == request.line && o.start == request.column)
                .unwrap();
            let expected = document
                .occurrences
                .iter()
                .find(|o| o.is_definition() && o.symbol == occurrence.symbol)
                .unwrap();
            let definition = ask(&request, &dir, &text).unwrap();
            let mut matched = false;
            for loc in definition.as_array().cloned().unwrap_or_else(|| vec![definition]) {
                let range = loc.get("targetSelectionRange").unwrap_or(&loc["range"]);
                let path = loc.get("targetUri").unwrap_or(&loc["uri"]);
                matched |= range["start"]["line"] == expected.line
                    && range["start"]["character"] == expected.start
                    && *path == uri(&dir.join("src/lib.rs"));
            }
            assert!(matched, "rust-analyzer definition agrees with SCIP");
            println!("Rust LSP compared with raw SCIP: 1/1 definitions");
        } else {
            eprintln!("skipping Rust LSP: pinned rust-analyzer absent");
        }
        if Path::new("/usr/bin/clangd").is_file() {
            let scratch = tempfile::tempdir().unwrap();
            let dir = scratch.path().canonicalize().unwrap();
            let text = "int add(int a) { return a + 1; }\nint run(void) { return add(1); }\n";
            std::fs::write(dir.join("sample.c"), text).unwrap();
            let request = Request {
                executable: "/usr/bin/clangd".into(),
                clangd: true,
                path: "sample.c".into(),
                line: 1,
                column: 23,
                op: Operation::Definition,
            };
            let result = ask(&request, &dir, text).unwrap();
            assert_eq!(result[0]["range"]["start"]["line"], 0, "{result}");
            let result = ask(
                &Request {
                    op: Operation::Hover,
                    ..request
                },
                &dir,
                text,
            )
            .unwrap();
            assert!(result["contents"].to_string().contains("add"), "{result}");
            println!("clangd fixture: definition and hover passed");
        } else {
            eprintln!("skipping clangd LSP: /usr/bin/clangd absent");
        }
    }
}
