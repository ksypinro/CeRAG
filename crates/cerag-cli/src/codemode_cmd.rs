//! `cerag codemode generate|serve` (TOOL-061, TOOL-064, BP-32): the code-mode libraries and skill, and
//! the read-only tool interface over a local socket that scripts call.
//!
//! The interface takes one JSON line per connection, `{"tool": NAME, "args": {...}}`, and answers one
//! line: `{"ok": envelope}` or `{"error": error}`. Only the read tools are served (`codemode::tools`);
//! a request over 1 MiB is refused. `cerag codemode run` runs a script in BP-36's sandbox (SEC-086):
//! no network, that socket only, CPU, memory and time limits, output capped and labelled.

use crate::index_cmd::fail;
use cerag_tools::codemode;
use cerag_tools::tools::Profile;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "usage: cerag codemode generate [--out DIR]
       cerag codemode serve --socket PATH [--repo DIR]
       cerag codemode run --socket PATH [--sdk DIR] [--timeout SECS] SCRIPT";

/// Largest request accepted.
const MAX_REQUEST: u64 = 1 << 20;

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

/// `cerag codemode …`.
pub fn codemode(args: &[&str]) -> ExitCode {
    let r = match args {
        ["generate", rest @ ..] => generate(Path::new(value(rest, "--out").unwrap_or("sdk"))),
        ["serve", rest @ ..] => match value(rest, "--socket") {
            Some(s) => serve(Path::new(s), Path::new(value(rest, "--repo").unwrap_or("."))),
            None => Err(USAGE.to_string()),
        },
        ["run", rest @ ..] => {
            let (Some(socket), Some(script)) = (value(rest, "--socket"), rest.last()) else {
                return fail(USAGE.to_string());
            };
            let timeout = value(rest, "--timeout")
                .and_then(|t| t.parse().ok())
                .unwrap_or(60);
            let sdk = Path::new(value(rest, "--sdk").unwrap_or("sdk"));
            return match crate::sandbox_cmd::codemode_run(
                Path::new(script),
                Path::new(socket),
                sdk,
                std::time::Duration::from_secs(timeout),
            ) {
                Ok(code) => code,
                Err(e) => fail(e),
            };
        }
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// Writes `py/cerag_codemode.py`, `ts/cerag_codemode.ts` and `skill/SKILL.md` under `out`.
pub fn generate(out: &Path) -> Result<(), String> {
    for (rel, text) in [
        ("py/cerag_codemode.py", codemode::python()),
        ("ts/cerag_codemode.ts", codemode::typescript()),
        ("skill/SKILL.md", codemode::skill()),
    ] {
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().expect("has a parent")).map_err(|e| e.to_string())?;
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
        println!("wrote {}", p.display());
    }
    Ok(())
}

fn handle(api: &cerag_api::Api, allowed: &[&str], line: &str) -> Value {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return json!({"error": {"code": "invalid_params", "message": format!("not JSON: {e}")}}),
    };
    let Some(tool) = req["tool"].as_str() else {
        return json!({"error": {"code": "invalid_params", "message": "`tool` is required"}});
    };
    if !allowed.contains(&tool) {
        return json!({"error": {"code": "not_found", "message": format!("`{tool}` is not a read tool served to scripts"),
            "accepted": allowed}});
    }
    let args = if req["args"].is_null() {
        json!({})
    } else {
        req["args"].clone()
    };
    let r = api.call(tool, &args, &cerag_tools::CallContext::default(), None);
    if r.is_error {
        json!({"error": r.structured})
    } else {
        json!({"ok": r.structured})
    }
}

/// Serves the read tools for the repository at `repo` on the socket at `socket`, until killed.
pub fn serve(socket: &Path, repo: &Path) -> Result<(), String> {
    let api = Arc::new(crate::tools_cmd::local_api(
        repo,
        None,
        Profile::Progressive,
        false,
    )?);
    if socket.exists() {
        std::fs::remove_file(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    }
    let listener = UnixListener::bind(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    // Only this user may connect.
    std::fs::set_permissions(socket, std::os::unix::fs::PermissionsExt::from_mode(0o600))
        .map_err(|e| e.to_string())?;
    let names: Vec<&'static str> = codemode::tools().iter().map(|d| d.name).collect();
    let names: Arc<Vec<&'static str>> = Arc::new(names);
    eprintln!(
        "cerag codemode: serving {} read tools on {}",
        names.len(),
        PathBuf::from(socket).display()
    );
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let (api, names) = (api.clone(), names.clone());
        std::thread::spawn(move || {
            let mut reader = BufReader::new((&stream).take(MAX_REQUEST));
            let mut line = String::new();
            let reply = match reader.read_line(&mut line) {
                Ok(_) if line.ends_with('\n') => handle(&api, &names, line.trim_end()),
                _ => {
                    json!({"error": {"code": "invalid_params", "message": "one JSON line of at most 1 MiB"}})
                }
            };
            let mut w = &stream;
            let _ = writeln!(w, "{reply}");
        });
    }
    Ok(())
}
