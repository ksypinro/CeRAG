//! `cerag doctor [PATH] [--json]` (BP-12, NFR-060): checks permissions, watcher limits, disk space,
//! index health, the daemon and protocol versions, and says how to fix what fails.

use cerag_cas::SegmentStore;
use cerag_daemon::paths::Layout;
use cerag_daemon::{client, governance, update};
use serde::Serialize;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Serialize)]
struct Check {
    check: &'static str,
    level: Level,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<String>,
}

fn check(check: &'static str, level: Level, detail: impl Into<String>, fix: Option<&str>) -> Check {
    Check {
        check,
        level,
        detail: detail.into(),
        fix: fix.map(str::to_string),
    }
}

/// `cerag doctor`
pub fn doctor(args: &[&str]) -> ExitCode {
    let json = args.contains(&"--json");
    let repo = args
        .iter()
        .find(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let layout = Layout::from_env();
    let mut out = vec![
        versions(),
        platform(),
        home(&layout),
        disk(&layout.home),
        git(),
        open_files(),
        watcher(&repo),
    ];
    out.extend(daemon(&layout));
    out.extend(index(&layout, &repo));
    out.push(offline());
    out.push(updates());
    out.push(power());
    let failed = out.iter().any(|c| c.level == Level::Fail);
    if json {
        println!("{}", serde_json::to_string_pretty(&out).unwrap_or_default());
    } else {
        for c in &out {
            let tag = match c.level {
                Level::Ok => "ok  ",
                Level::Warn => "warn",
                Level::Fail => "FAIL",
            };
            println!("{tag}  {:<10} {}", c.check, c.detail);
            if let Some(f) = &c.fix {
                println!("      {:<10} fix: {f}", "");
            }
        }
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn versions() -> Check {
    let mcp: Vec<String> = cerag_mcp::versions().iter().map(|v| v.to_string()).collect();
    check(
        "versions",
        Level::Ok,
        format!(
            "cerag {} · tools {} (manifest {}) · MCP {}",
            env!("CARGO_PKG_VERSION"),
            cerag_tools::TOOLS_VERSION,
            &cerag_tools::manifest_hash()[..16.min(cerag_tools::manifest_hash().len())],
            mcp.join(", ")
        ),
        None,
    )
}

fn platform() -> Check {
    let p = update::platform();
    let wsl = std::fs::read_to_string("/proc/version")
        .map(|v| v.to_lowercase().contains("microsoft"))
        .unwrap_or(false);
    let supported = matches!(
        p.as_str(),
        "aarch64-macos" | "x86_64-macos" | "aarch64-linux" | "x86_64-linux"
    );
    if supported {
        check(
            "platform",
            Level::Ok,
            format!("{p}{}", if wsl { " (WSL 2)" } else { "" }),
            None,
        )
    } else {
        check(
            "platform",
            Level::Warn,
            format!("{p} is not a supported platform"),
            Some("use macOS or Linux on arm64 or x64, or WSL 2 on Windows"),
        )
    }
}

fn home(layout: &Layout) -> Check {
    let h = &layout.home;
    if let Err(e) = std::fs::create_dir_all(h) {
        return check(
            "home",
            Level::Fail,
            format!("{}: {e}", h.display()),
            Some("set CERAG_HOME to a writable directory"),
        );
    }
    let probe = h.join(".doctor-probe");
    if let Err(e) = std::fs::write(&probe, b"") {
        return check(
            "home",
            Level::Fail,
            format!("{} is not writable: {e}", h.display()),
            Some("fix the directory's permissions or set CERAG_HOME"),
        );
    }
    let _ = std::fs::remove_file(probe);
    let key = layout.cursor_key();
    if let Ok(m) = std::fs::metadata(&key)
        && m.mode() & 0o077 != 0
    {
        return check(
            "home",
            Level::Fail,
            format!(
                "{} is readable by others (mode {:o})",
                key.display(),
                m.mode() & 0o777
            ),
            Some(&format!("chmod 600 {}", key.display())),
        );
    }
    let run = layout.run_dir();
    if let Ok(m) = std::fs::symlink_metadata(&run)
        && (m.mode() & 0o077 != 0 || m.uid() != rustix::process::getuid().as_raw())
    {
        return check(
            "home",
            Level::Fail,
            format!("{} is not private to you", run.display()),
            Some(&format!("chmod 700 {} (or remove it)", run.display())),
        );
    }
    check(
        "home",
        Level::Ok,
        format!("{} writable; keys and socket private", h.display()),
        None,
    )
}

/// Free space on the file system holding `dir`, in bytes (`df -Pk`).
fn free_bytes(dir: &Path) -> Option<u64> {
    let out = Command::new("df").arg("-Pk").arg(dir).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(kb * 1024)
}

fn disk(home: &Path) -> Check {
    match free_bytes(home) {
        Some(b) if b < 200 << 20 => check(
            "disk",
            Level::Fail,
            format!("{:.0} MB free", b as f64 / 1048576.0),
            Some("free space, or run `cerag gc`"),
        ),
        Some(b) if b < 2 << 30 => check(
            "disk",
            Level::Warn,
            format!(
                "{:.1} GB free; an index takes up to 3× the source size",
                b as f64 / 1073741824.0
            ),
            Some("free space, or run `cerag gc`"),
        ),
        Some(b) => check(
            "disk",
            Level::Ok,
            format!("{:.1} GB free", b as f64 / 1073741824.0),
            None,
        ),
        None => check("disk", Level::Warn, "could not read free space", None),
    }
}

fn git() -> Check {
    match Command::new("git").arg("--version").output() {
        Ok(o) if o.status.success() => {
            let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
            let minor = v.split_whitespace().nth(2).and_then(|x| {
                let mut p = x.split('.');
                Some((p.next()?.parse::<u32>().ok()?, p.next()?.parse::<u32>().ok()?))
            });
            match minor {
                Some(m) if m >= (2, 31) => check("git", Level::Ok, v, None),
                _ => check(
                    "git",
                    Level::Warn,
                    format!("{v}; 2.31 or later is tested"),
                    Some("update git"),
                ),
            }
        }
        _ => check(
            "git",
            Level::Fail,
            "git not found",
            Some("install git; CERAG reads repositories through it"),
        ),
    }
}

fn open_files() -> Check {
    let lim = rustix::process::getrlimit(rustix::process::Resource::Nofile);
    match lim.current {
        Some(n) if n < 1024 => check(
            "files",
            Level::Warn,
            format!("open-file limit {n}"),
            Some("raise it with `ulimit -n 4096` in your shell profile"),
        ),
        Some(n) => check("files", Level::Ok, format!("open-file limit {n}"), None),
        None => check("files", Level::Ok, "open-file limit unlimited", None),
    }
}

/// Directories under `root`, skipping `.git`, up to `cap`.
fn count_dirs(root: &Path, cap: usize) -> usize {
    let mut n = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) && e.file_name() != ".git" {
                n += 1;
                if n >= cap {
                    return n;
                }
                stack.push(e.path());
            }
        }
    }
    n
}

fn watcher(repo: &Path) -> Check {
    if cfg!(target_os = "macos") {
        return check("watcher", Level::Ok, "FSEvents (no per-directory limit)", None);
    }
    let Ok(limit) = std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
        .map(|s| s.trim().parse::<usize>().unwrap_or(0))
    else {
        return check(
            "watcher",
            Level::Warn,
            "could not read the inotify watch limit",
            None,
        );
    };
    let dirs = count_dirs(repo, limit + 1);
    if dirs * 10 > limit * 8 {
        check(
            "watcher",
            Level::Warn,
            format!(
                "{dirs} directories in {} against an inotify limit of {limit}",
                repo.display()
            ),
            Some("sudo sysctl fs.inotify.max_user_watches=524288 (persist it in /etc/sysctl.d)"),
        )
    } else {
        check(
            "watcher",
            Level::Ok,
            format!("inotify limit {limit}; {dirs} directories here"),
            None,
        )
    }
}

fn daemon(layout: &Layout) -> Vec<Check> {
    let Ok(mut c) = client::Client::connect(layout) else {
        return vec![check(
            "daemon",
            Level::Ok,
            "not running; `cerag mcp` starts it on demand",
            None,
        )];
    };
    let h = match c.hello() {
        Ok(h) => h,
        Err(e) => {
            return vec![check(
                "daemon",
                Level::Fail,
                format!("the socket answers but not as expected: {e}"),
                Some("cerag daemon stop, then cerag daemon start"),
            )];
        }
    };
    if !h.compatible() {
        return vec![check(
            "daemon",
            Level::Warn,
            format!(
                "running {} with tools {}, not this build",
                h.version, h.tools_version
            ),
            Some("cerag daemon stop (the next `cerag mcp` starts this build)"),
        )];
    }
    let mut out = Vec::new();
    match c.request(&cerag_daemon::protocol::Request::Status) {
        Ok(cerag_daemon::protocol::Reply::Status(s)) => {
            let total = s.rss_bytes.unwrap_or(0) + s.indexer_rss_bytes.unwrap_or(0);
            out.push(check(
                "daemon",
                Level::Ok,
                format!(
                    "pid {} · {} repositories · {} calls · indexer {}",
                    h.pid,
                    s.repositories.len(),
                    s.calls,
                    s.indexer_pid.map_or("not running".into(), |p| format!("pid {p}"))
                ),
                None,
            ));
            out.push(if total > s.memory_cap_bytes {
                check(
                    "memory",
                    Level::Warn,
                    format!(
                        "{} MB in use, over the {} MB cap",
                        total >> 20,
                        s.memory_cap_bytes >> 20
                    ),
                    Some("the daemon drops caches and restarts the indexer; check `cerag daemon status`"),
                )
            } else {
                check(
                    "memory",
                    Level::Ok,
                    format!("{} MB of the {} MB cap", total >> 20, s.memory_cap_bytes >> 20),
                    None,
                )
            });
        }
        _ => out.push(check("daemon", Level::Warn, "running but status failed", None)),
    }
    out
}

fn index(layout: &Layout, repo: &Path) -> Vec<Check> {
    let idx = match cerag_catalog::Index::open(layout.index_dir()) {
        Ok(i) => i,
        Err(e) => {
            return vec![check(
                "index",
                Level::Fail,
                format!("cannot open {}: {e}", layout.index_dir().display()),
                Some("move the index directory aside and run `cerag index`"),
            )];
        }
    };
    let mut out = Vec::new();
    match idx.catalog.integrity_check() {
        Ok(s) if s == "ok" => {}
        Ok(s) => out.push(check(
            "index",
            Level::Fail,
            format!("catalogue integrity: {s}"),
            Some("move the index directory aside and run `cerag index`"),
        )),
        Err(e) => out.push(check("index", Level::Fail, e.to_string(), None)),
    }
    // Spot-check stored objects: every one carries a checksum.
    let objects = idx.store.list().unwrap_or_default();
    let step = (objects.len() / 200).max(1);
    let mut bad = 0;
    for (k, _) in objects.iter().step_by(step) {
        if let Ok(Some(raw)) = idx.store.get_raw(k)
            && cerag_cas::open(&raw).is_err()
        {
            bad += 1;
        }
    }
    if bad > 0 {
        out.push(check(
            "index",
            Level::Fail,
            format!("{bad} corrupt objects in a sample of the store"),
            Some("run `cerag gc`, then `cerag index` to rewrite them"),
        ));
    }
    let gens = idx.catalog.all_generation_ids().map(|g| g.len()).unwrap_or(0);
    if out.is_empty() {
        out.push(check(
            "index",
            Level::Ok,
            format!(
                "{gens} generations, {} objects; catalogue and sampled objects intact",
                objects.len()
            ),
            None,
        ));
    }
    if let (Ok(root), Ok(r)) = (std::fs::canonicalize(repo), cerag_git::Repo::open(repo)) {
        let name = format!("local:{}", root.display());
        let head = cerag_git::worktree::head(&r);
        let base = head
            .as_deref()
            .and_then(|h| idx.catalog.base_for_commit(&name, h).ok().flatten());
        out.push(match (head, base) {
            (None, _) => check(
                "repository",
                Level::Ok,
                format!("{}: no commits yet", root.display()),
                None,
            ),
            (Some(h), Some(b)) if b.commit == h => check(
                "repository",
                Level::Ok,
                format!("{}: HEAD indexed ({})", root.display(), b.id),
                None,
            ),
            (Some(_), Some(b)) => check(
                "repository",
                Level::Ok,
                format!(
                    "{}: an ancestor of HEAD is indexed ({}); the overlay covers the rest",
                    root.display(),
                    b.id
                ),
                Some("cerag index (optional: makes HEAD exact)"),
            ),
            (Some(_), None) => check(
                "repository",
                Level::Warn,
                format!("{}: not indexed; answers come from a live scan", root.display()),
                Some("cerag index, or let the daemon index it on first use"),
            ),
        });
    }
    out
}

fn offline() -> Check {
    match std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT") {
        Ok(e) if !e.is_empty() => check(
            "network",
            Level::Warn,
            format!("traces are exported to {e}; everything else is local"),
            Some("unset OTEL_EXPORTER_OTLP_ENDPOINT to run fully offline"),
        ),
        _ => check(
            "network",
            Level::Ok,
            "no outbound connections configured (fully offline)",
            None,
        ),
    }
}

fn updates() -> Check {
    if update::RELEASE_KEYS.is_empty() {
        check(
            "updates",
            Level::Warn,
            "this build pins no release signing key, so `cerag update` refuses to install",
            Some("install new versions from the release page; see docs/install.md"),
        )
    } else {
        check(
            "updates",
            Level::Ok,
            format!("{} release key(s) pinned", update::RELEASE_KEYS.len()),
            None,
        )
    }
}

fn power() -> Check {
    match governance::on_battery() {
        Some(true) => check(
            "power",
            Level::Ok,
            "on battery: overlays update at most every 10 s",
            None,
        ),
        Some(false) => check("power", Level::Ok, "on mains power", None),
        None => check("power", Level::Ok, "power source unknown", None),
    }
}
