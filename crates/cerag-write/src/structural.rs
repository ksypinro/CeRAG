//! Structural edits (CHG-091): renames through a language server where one is available, and a
//! syntax-tree rewrite otherwise.
//!
//! - **Rust:** `rust-analyzer`'s rename over the Language Server Protocol. It runs with build
//!   scripts, procedural macros and `cargo check` disabled, offline, and with Cargo's compiler
//!   wrappers cleared, so no code from the repository runs.
//! - **Elsewhere** (Python, JavaScript, Go, Java), or when `rust-analyzer` is absent: every
//!   identifier node with the old name, in files of the same language, is renamed. Strings and
//!   comments are not identifiers, so they are untouched. This is syntactic: a different symbol
//!   with the same name is renamed too. The result lists every place changed, and `check` (build
//!   and tests) confirms it, as CHG-057 asks.
//!
//! Either way the new texts go through [`crate::edit::apply`], so the guards and the syntax check
//! still apply.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// New texts by path, and how they were made.
pub struct Renamed {
    /// Path to new text.
    pub texts: BTreeMap<String, String>,
    /// `rust-analyzer` or `syntax tree`.
    pub method: String,
    /// `path:line` of each change.
    pub places: Vec<String>,
}

fn family(path: &str) -> Option<&'static str> {
    match path.rsplit('.').next()? {
        "py" => Some("py"),
        "rs" => Some("rs"),
        "js" | "mjs" | "cjs" | "jsx" => Some("js"),
        "go" => Some("go"),
        "java" => Some("java"),
        _ => None,
    }
}

fn files(root: &Path, fam: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(root.join(&rel)) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "target" | "node_modules" | "vendor" | "third_party" | "__pycache__" | "dist" | "build"
                )
            {
                continue;
            }
            let r = rel.join(&name);
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(r);
            } else if ft.is_file() && family(&name) == Some(fam) {
                out.push(r.display().to_string());
            }
        }
    }
    out.sort();
    out
}

fn identifier_at(tree: &tree_sitter::Tree, text: &str, line: usize, column: usize) -> Option<String> {
    let point = tree_sitter::Point {
        row: line.checked_sub(1)?,
        column: column.checked_sub(1)?,
    };
    let node = tree.root_node().descendant_for_point_range(point, point)?;
    node.kind()
        .contains("identifier")
        .then(|| node.utf8_text(text.as_bytes()).ok().map(String::from))
        .flatten()
}

fn ident_ok(s: &str) -> bool {
    !s.is_empty()
        && s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// A syntax-tree rename of the identifier at `line:column` of `path` (both 1-based).
pub fn rename_syntactic(
    root: &Path,
    path: &str,
    line: usize,
    column: usize,
    new_name: &str,
) -> Result<Renamed, String> {
    let fam = family(path).ok_or_else(|| format!("{path}: no syntax tree for this language"))?;
    if !ident_ok(new_name) {
        return Err(format!("`{new_name}` is not an identifier"));
    }
    let src = std::fs::read_to_string(root.join(path)).map_err(|e| format!("{path}: {e}"))?;
    let tree = cerag_verify::tamper::parse(path, &src).ok_or_else(|| format!("{path}: could not parse"))?;
    let old = identifier_at(&tree, &src, line, column)
        .ok_or_else(|| format!("{path}:{line}:{column} is not on an identifier"))?;
    let mut texts = BTreeMap::new();
    let mut places = Vec::new();
    for f in files(root, fam) {
        let Ok(t) = std::fs::read_to_string(root.join(&f)) else {
            continue;
        };
        if !t.contains(&old) {
            continue;
        }
        let Some(tree) = cerag_verify::tamper::parse(&f, &t) else {
            continue;
        };
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        let mut stack = vec![tree.root_node()];
        while let Some(n) = stack.pop() {
            if n.kind().contains("identifier") && n.utf8_text(t.as_bytes()).ok() == Some(old.as_str()) {
                spans.push((n.start_byte(), n.end_byte(), n.start_position().row + 1));
                continue;
            }
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
        }
        if spans.is_empty() {
            continue;
        }
        spans.sort();
        let mut out = t.clone();
        for (a, b, row) in spans.iter().rev() {
            out.replace_range(*a..*b, new_name);
            places.push(format!("{f}:{row}"));
        }
        texts.insert(f, out);
    }
    places.sort();
    Ok(Renamed {
        texts,
        method: format!(
            "syntax tree: every `{old}` identifier in {fam} files (strings and comments untouched); same-named symbols are renamed too, so confirm with `check`"
        ),
        places,
    })
}

/// A minimal Language Server Protocol client over a child's standard streams.
struct Lsp {
    child: Child,
    out: BufReader<std::process::ChildStdout>,
    next: u64,
}

impl Lsp {
    fn send(&mut self, v: &Value) -> Result<(), String> {
        let body = v.to_string();
        let stdin = self.child.stdin.as_mut().ok_or("no stdin")?;
        write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).map_err(|e| e.to_string())?;
        stdin.flush().map_err(|e| e.to_string())
    }

    fn read(&mut self) -> Result<Value, String> {
        let mut len = 0usize;
        loop {
            let mut h = String::new();
            if self.out.read_line(&mut h).map_err(|e| e.to_string())? == 0 {
                return Err("the language server exited".into());
            }
            let h = h.trim();
            if h.is_empty() {
                break;
            }
            if let Some(v) = h.strip_prefix("Content-Length:") {
                len = v.trim().parse().map_err(|_| "bad Content-Length")?;
            }
        }
        let mut buf = vec![0; len];
        self.out.read_exact(&mut buf).map_err(|e| e.to_string())?;
        serde_json::from_slice(&buf).map_err(|e| e.to_string())
    }

    /// Sends a request and waits for its response, answering the server's own requests.
    fn request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let m = self.read()?;
            if m["id"] == json!(id) && m.get("method").is_none() {
                return Ok(m);
            }
            // A request from the server (configuration, progress): answer it with null.
            if m.get("method").is_some() && m.get("id").is_some() {
                self.send(&json!({"jsonrpc": "2.0", "id": m["id"], "result": Value::Null}))?;
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }
}

impl Drop for Lsp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn uri(p: &Path) -> String {
    format!("file://{}", p.display())
}

/// The `rust-analyzer` binary for a workspace. A rustup proxy on the path resolves the toolchain of
/// the directory it runs in, and recurses when that toolchain lacks the component, so the real
/// binary is resolved with `rustup which`: for the workspace's toolchain first, then this process's.
pub fn rust_analyzer(root: &Path) -> Option<PathBuf> {
    let works = |f: &Path| {
        Command::new(f)
            .arg("--version")
            .current_dir(root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    for dir in [Some(root.to_path_buf()), std::env::current_dir().ok()]
        .into_iter()
        .flatten()
    {
        if let Ok(o) = Command::new("rustup")
            .args(["which", "rust-analyzer"])
            .current_dir(&dir)
            .stderr(Stdio::null())
            .output()
            && o.status.success()
        {
            let f = PathBuf::from(String::from_utf8_lossy(&o.stdout).trim());
            if f.is_file() && works(&f) {
                return Some(f);
            }
        }
    }
    std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join("rust-analyzer"))
            .find(|f| f.is_file() && works(f))
    })
}

/// A text edit: start line and character, end line and character, new text.
type TextEdit = (usize, usize, usize, usize, String);

/// A rename through `rust-analyzer`.
pub fn rename_rust_analyzer(
    root: &Path,
    path: &str,
    line: usize,
    column: usize,
    new_name: &str,
    timeout: Duration,
) -> Result<Renamed, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let ra = rust_analyzer(&root).ok_or("rust-analyzer is not installed")?;
    let file = root.join(path);
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{path}: {e}"))?;
    let child = Command::new(ra)
        .current_dir(&root)
        .env("CARGO_NET_OFFLINE", "true")
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env("CARGO_BUILD_RUSTC_WRAPPER", "")
        .env("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "")
        .env("CARGO_BUILD_RUSTC", "rustc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        // `CERAG_RA_LOG=FILE` keeps the server's own log, for diagnosis.
        .stderr(
            std::env::var_os("CERAG_RA_LOG")
                .and_then(|f| std::fs::File::create(f).ok())
                .map_or(Stdio::null(), Stdio::from),
        )
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut child = child;
    let out = BufReader::new(child.stdout.take().ok_or("no stdout")?);
    let mut lsp = Lsp { child, out, next: 0 };
    let init = lsp.request(
        "initialize",
        json!({
            "processId": std::process::id(),
            "rootUri": uri(&root),
            "capabilities": {"general": {"positionEncodings": ["utf-8"]}, "workspace": {"workspaceEdit": {"documentChanges": true}}},
            "initializationOptions": {
                "cargo": {"buildScripts": {"enable": false}},
                "procMacro": {"enable": false},
                "checkOnSave": false,
                "cachePriming": {"enable": false},
            },
        }),
    )?;
    let utf8 = init["result"]["capabilities"]["positionEncoding"] == "utf-8";
    lsp.notify("initialized", json!({}))?;
    lsp.notify(
        "textDocument/didOpen",
        json!({"textDocument": {"uri": uri(&file), "languageId": "rust", "version": 1, "text": text}}),
    )?;
    let start = Instant::now();
    let edit = loop {
        let src_line = text.lines().nth(line.saturating_sub(1)).unwrap_or("");
        let col = column.saturating_sub(1);
        let character = if utf8 {
            col
        } else {
            src_line.get(..col).map_or(col, |s| s.encode_utf16().count())
        };
        let r = lsp.request("textDocument/rename", json!({"textDocument": {"uri": uri(&file)}, "position": {"line": line - 1, "character": character}, "newName": new_name}))?;
        if r["result"].is_object() {
            break r["result"].clone();
        }
        // Still loading the crate graph, or the position is not renamable yet.
        let msg = r["error"]["message"]
            .as_str()
            .unwrap_or("no rename result")
            .to_string();
        if start.elapsed() > timeout {
            return Err(format!("rust-analyzer: {msg}"));
        }
        if !(r["error"]["code"] == json!(-32801)
            || msg.contains("waiting")
            || msg.contains("loading")
            || r["result"].is_null())
        {
            return Err(format!("rust-analyzer: {msg}"));
        }
        std::thread::sleep(Duration::from_millis(400));
    };
    let _ = lsp.request("shutdown", Value::Null);
    let _ = lsp.notify("exit", Value::Null);
    // Collect text edits per file.
    let mut per: BTreeMap<String, Vec<TextEdit>> = BTreeMap::new();
    let mut add = |u: &str, edits: &Value| {
        let p = u.strip_prefix("file://").unwrap_or(u);
        let rel = Path::new(p)
            .strip_prefix(&root)
            .map(|r| r.display().to_string())
            .unwrap_or_else(|_| p.to_string());
        for e in edits.as_array().into_iter().flatten() {
            let r = &e["range"];
            let g = |k: &str, f: &str| r[k][f].as_u64().unwrap_or(0) as usize;
            per.entry(rel.clone()).or_default().push((
                g("start", "line"),
                g("start", "character"),
                g("end", "line"),
                g("end", "character"),
                e["newText"].as_str().unwrap_or("").to_string(),
            ));
        }
    };
    if let Some(dc) = edit["documentChanges"].as_array() {
        for d in dc {
            if d.get("kind").is_some() {
                return Err("rust-analyzer proposed file operations (a module rename); not applied".into());
            }
            add(d["textDocument"]["uri"].as_str().unwrap_or(""), &d["edits"]);
        }
    } else if let Some(ch) = edit["changes"].as_object() {
        for (u, edits) in ch {
            add(u, edits);
        }
    }
    let mut texts = BTreeMap::new();
    let mut places = Vec::new();
    for (rel, mut edits) in per {
        if rel.starts_with('/') {
            return Err(format!(
                "rust-analyzer wants to edit {rel}, outside the workspace (a dependency); not applied"
            ));
        }
        let t = std::fs::read_to_string(root.join(&rel)).map_err(|e| format!("{rel}: {e}"))?;
        let starts: Vec<usize> = std::iter::once(0)
            .chain(t.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        let offset = |l: usize, c: usize| -> usize {
            let s = starts.get(l).copied().unwrap_or(t.len());
            if utf8 {
                return (s + c).min(t.len());
            }
            let line = &t[s..starts.get(l + 1).copied().unwrap_or(t.len())];
            let mut u = 0;
            for (i, ch) in line.char_indices() {
                if u >= c {
                    return s + i;
                }
                u += ch.len_utf16();
            }
            s + line.len()
        };
        edits.sort_by_key(|e| std::cmp::Reverse((e.0, e.1)));
        let mut out = t.clone();
        for (sl, sc, el, ec, nt) in &edits {
            out.replace_range(offset(*sl, *sc)..offset(*el, *ec), nt);
            places.push(format!("{rel}:{}", sl + 1));
        }
        texts.insert(rel, out);
    }
    places.sort();
    Ok(Renamed {
        texts,
        method: "rust-analyzer (build scripts and procedural macros disabled)".into(),
        places,
    })
}

/// A rename: `rust-analyzer` for Rust when installed, the syntax tree otherwise.
pub fn rename(
    root: &Path,
    path: &str,
    line: usize,
    column: usize,
    new_name: &str,
) -> Result<Renamed, String> {
    if !ident_ok(new_name) {
        return Err(format!("`{new_name}` is not an identifier"));
    }
    if path.ends_with(".rs") && root.join("Cargo.toml").exists() && rust_analyzer(root).is_some() {
        match rename_rust_analyzer(root, path, line, column, new_name, Duration::from_secs(90)) {
            Ok(r) => return Ok(r),
            Err(e) => {
                let mut r = rename_syntactic(root, path, line, column, new_name)?;
                r.method = format!("{} (rust-analyzer failed: {e})", r.method);
                return Ok(r);
            }
        }
    }
    rename_syntactic(root, path, line, column, new_name)
}
