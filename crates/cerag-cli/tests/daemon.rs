//! The local daemon from the real binary (BP-12): one shared daemon behind every `cerag mcp`, the same
//! results as in-process calls, background indexing, idle CPU, the memory cap, private sockets,
//! `cerag doctor` and the update channel's refusals.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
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

fn command(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_cerag"));
    c.env("CERAG_HOME", home)
        // A safety net: a daemon a failed test leaves behind exits on its own.
        .env("CERAG_DAEMON_IDLE_EXIT_SECS", "60")
        .env_remove("CERAG_LOG")
        .env_remove("CERAG_NO_DAEMON")
        .env_remove("CERAG_DAEMON_MEMORY_MB");
    c
}

fn cerag(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = command(home).args(args).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// A repository and a CERAG home; stops the home's daemon when dropped.
struct Fixture {
    _tmp: tempfile::TempDir,
    src: PathBuf,
    home: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = cerag(&self.home, &["daemon", "stop"]);
    }
}

fn setup() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home) = (tmp.path().join("src"), tmp.path().join("h"));
    std::fs::create_dir_all(src.join("pkg")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(
        src.join("pkg/server.py"),
        "class HttpServer:\n    \"\"\"Serves HTTP.\"\"\"\n\n    def handle_request(self, req):\n        return req\n",
    )
    .unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    Fixture {
        src: src.canonicalize().unwrap(),
        home,
        _tmp: tmp,
    }
}

fn status(home: &Path) -> serde_json::Value {
    let (code, out, err) = cerag(home, &["daemon", "status", "--json"]);
    assert_eq!(code, 0, "{err}");
    serde_json::from_str(&out).unwrap()
}

fn wait_for(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// An MCP client on a `cerag mcp` child.
struct Mcp {
    child: Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl Mcp {
    fn start(f: &Fixture) -> Self {
        let mut child = command(&f.home)
            .args(["mcp", "--repo", f.src.to_str().unwrap(), "--profile", "core"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self {
            stdin: child.stdin.take().unwrap(),
            stdout: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    fn ask(&mut self, id: u64, method: &str, mut params: serde_json::Value) -> serde_json::Value {
        params["_meta"] = serde_json::json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let msg = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
        let mut line = String::new();
        self.stdout.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("not JSON-RPC: {line:?}: {e}"))
    }

    fn search(&mut self, id: u64, q: &str) -> serde_json::Value {
        self.ask(
            id,
            "tools/call",
            serde_json::json!({"name": "cerag_search", "arguments": {"query": q}}),
        )
    }

    fn close(self) {
        let Self { mut child, stdin, .. } = self;
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn agents_share_one_daemon_and_unsaved_work_becomes_searchable() {
    let f = setup();
    // Two agents, each starting `cerag mcp`: the first starts the daemon, both use it.
    let mut a = Mcp::start(&f);
    let mut b = Mcp::start(&f);
    let list = a.ask(1, "tools/list", serde_json::json!({}));
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 8);
    for (i, m) in [&mut a, &mut b].into_iter().enumerate() {
        let r = m.search(2 + i as u64, "HttpServer");
        assert_eq!(r["result"]["isError"], false, "{r}");
        assert!(
            r["result"]["structuredContent"]["results"][0]["citation"]
                .as_str()
                .unwrap()
                .starts_with("pkg/server.py:")
        );
    }
    let s = status(&f.home);
    assert_eq!(s["calls"], 2, "both agents' calls went to one daemon: {s}");
    let pid = s["hello"]["pid"].as_u64().unwrap();
    assert!(s["indexer_pid"].as_u64().is_some(), "{s}");
    // The indexer indexes HEAD and keeps an overlay: a save becomes searchable without `cerag watch`.
    wait_for("the first overlay", Duration::from_secs(30), || {
        a.search(10, "HttpServer")["result"]["structuredContent"]["scope"]["served_by"] == "overlay"
    });
    std::fs::write(
        f.src.join("pkg/fresh.py"),
        "def saved_by_the_agent():\n    pass\n",
    )
    .unwrap();
    let saved = Instant::now();
    let mut id = 20;
    wait_for("the save to be searchable", Duration::from_secs(30), || {
        id += 1;
        let r = b.search(id, "saved_by_the_agent");
        r["result"]["structuredContent"]["results"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
    });
    println!("save to searchable through the daemon: {:?}", saved.elapsed());
    // The flight recorder keeps the daemon's recent calls in memory; `debug bundle` writes them out (BP-57).
    let dump = f.home.join("dump");
    let (code, out, err) = cerag(&f.home, &["debug", "bundle", "--out", dump.to_str().unwrap()]);
    assert_eq!(code, 0, "{out}{err}");
    let events = std::fs::read_to_string(dump.join("events.jsonl")).unwrap();
    assert!(events.lines().count() >= 4, "{events}");
    assert!(events.contains("\"tool\":\"search\"") && events.contains("\"served_by\":\"overlay\""));
    let decisions = std::fs::read_to_string(dump.join("decisions.jsonl")).unwrap();
    assert!(
        decisions.contains("saved_by_the_agent"),
        "decision records carry the query"
    );
    assert!(!dump.join("cassette").exists(), "the ring holds no tool results");
    // Closing the agents leaves the shared daemon running.
    a.close();
    b.close();
    assert_eq!(status(&f.home)["hello"]["pid"].as_u64(), Some(pid));
}

#[test]
fn daemon_results_equal_in_process_results() {
    let f = setup();
    let repo = f.src.to_str().unwrap();
    let (code, _, err) = cerag(&f.home, &["index", repo]);
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = cerag(&f.home, &["daemon", "start"]);
    assert_eq!(code, 0, "{err}");
    // Wait until the indexer's overlay exists, so both paths resolve the same scope.
    wait_for("the overlay", Duration::from_secs(30), || {
        cerag(&f.home, &["watch", repo, "--once"]).0 == 0
            && cerag(&f.home, &["search", "HttpServer", "--repo", repo, "--json"])
                .1
                .contains("\"overlay\"")
    });
    for args in [
        vec!["search", "handle_request", "--json"],
        vec!["outline", "pkg/server.py", "--json"],
        vec!["open", "pkg/server.py:1-3", "--json"],
        vec!["symbol", "HttpServer", "--json"],
    ] {
        let mut via_daemon = args.clone();
        via_daemon.extend(["--repo", repo]);
        let mut local = via_daemon.clone();
        local.push("--no-daemon");
        let calls_before = status(&f.home)["calls"].as_u64().unwrap();
        let (c1, d, _) = cerag(&f.home, &via_daemon);
        assert_eq!(
            status(&f.home)["calls"].as_u64().unwrap(),
            calls_before + 1,
            "{args:?} went through the daemon"
        );
        let (c2, l, _) = cerag(&f.home, &local);
        assert_eq!(c1, c2, "{args:?}");
        let (mut d, mut l): (serde_json::Value, serde_json::Value) = (
            serde_json::from_str(&d).unwrap(),
            serde_json::from_str(&l).unwrap(),
        );
        // Notes carry the overlay's age in seconds, and a cursor its expiry time, both of which can tick
        // between the two calls.
        for v in [&mut d, &mut l] {
            v["notes"] = serde_json::Value::Null;
            if v["next_cursor"].is_string() {
                v["next_cursor"] = serde_json::json!("<cursor>");
            }
        }
        assert_eq!(d, l, "{args:?}");
    }
}

/// CPU ticks per thread, keyed `pid/tid name` (Linux only; empty elsewhere).
fn threads(pids: &[u32]) -> std::collections::BTreeMap<String, u64> {
    let mut out = std::collections::BTreeMap::new();
    for pid in pids {
        let Ok(rd) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        for t in rd.flatten() {
            let Ok(stat) = std::fs::read_to_string(t.path().join("stat")) else {
                continue;
            };
            let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
                continue;
            };
            let name = &stat[open + 1..close];
            let f: Vec<&str> = stat[close + 2..].split_whitespace().collect();
            let ticks = f.get(11).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
                + f.get(12).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            out.insert(format!("{pid}/{} {name}", t.file_name().to_string_lossy()), ticks);
        }
    }
    out
}

#[test]
fn an_idle_daemon_uses_under_one_percent_cpu() {
    let f = setup();
    let mut a = Mcp::start(&f);
    a.search(1, "HttpServer");
    let s = status(&f.home);
    let pids = [
        s["hello"]["pid"].as_u64().unwrap() as u32,
        s["indexer_pid"].as_u64().unwrap() as u32,
    ];
    wait_for("the first overlay", Duration::from_secs(30), || {
        a.search(2, "HttpServer")["result"]["structuredContent"]["scope"]["served_by"] == "overlay"
    });
    std::thread::sleep(Duration::from_secs(1));
    let cpu = || -> Duration {
        pids.iter()
            .map(|p| cerag_daemon::governance::cpu_time(*p).unwrap())
            .sum()
    };
    let per_pid = || -> Vec<Duration> {
        pids.iter()
            .map(|p| cerag_daemon::governance::cpu_time(*p).unwrap())
            .collect()
    };
    let (c0, p0, th0, t0) = (cpu(), per_pid(), threads(&pids), Instant::now());
    std::thread::sleep(Duration::from_secs(10));
    let (used, wall) = (cpu() - c0, t0.elapsed());
    let share = used.as_secs_f64() / wall.as_secs_f64();
    println!("idle CPU over {wall:?}: {used:?} ({:.3}%)", share * 100.0);
    if share >= 0.01 {
        // Say where the time went: per process, per thread (Linux), and what the daemon logged.
        for ((pid, a), b) in pids.iter().zip(p0).zip(per_pid()) {
            println!("pid {pid}: {:?}", b - a);
        }
        for (key, after) in threads(&pids) {
            let before = th0.get(&key).copied().unwrap_or(0);
            if after > before {
                println!("thread {key}: {} ticks", after - before);
            }
        }
        let log = std::fs::read_to_string(f.home.join("logs/daemon.log")).unwrap_or_default();
        println!("daemon log:\n{log}");
    }
    assert!(share < 0.01, "idle CPU {:.3}%", share * 100.0);
    a.close();
}

#[test]
fn the_indexer_runs_at_background_priority_and_restarts_over_the_memory_cap() {
    let f = setup();
    let (code, _, err) = cerag(&f.home, &["daemon", "start"]);
    assert_eq!(code, 0, "{err}");
    let s = status(&f.home);
    let indexer = s["indexer_pid"].as_u64().unwrap();
    let out = Command::new("ps")
        .args(["-o", "nice=", "-p", &indexer.to_string()])
        .output()
        .unwrap();
    let nice: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
    assert!(nice >= 10, "indexer nice {nice}");
    let out = Command::new("ps")
        .args(["-o", "nice=", "-p", &s["hello"]["pid"].to_string()])
        .output()
        .unwrap();
    let daemon_nice: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
    assert!(daemon_nice < 10, "queries keep normal priority ({daemon_nice})");
    cerag(&f.home, &["daemon", "stop"]);
    // A 1 MB cap: the indexer exits after its first update and the daemon restarts it.
    let out = command(&f.home)
        .args(["daemon", "start"])
        .env("CERAG_DAEMON_MEMORY_MB", "1")
        .output()
        .unwrap();
    assert!(out.status.success());
    let (code, _, _) = cerag(
        &f.home,
        &["search", "HttpServer", "--repo", f.src.to_str().unwrap()],
    );
    assert_eq!(code, 0);
    wait_for("an indexer restart", Duration::from_secs(60), || {
        status(&f.home)["indexer_restarts"].as_u64().unwrap_or(0) >= 1
    });
    let log = std::fs::read_to_string(f.home.join("logs/daemon.log")).unwrap();
    assert!(log.contains("over the memory cap"), "{log}");
}

#[test]
fn one_daemon_per_home_with_a_private_socket() {
    let f = setup();
    let (code, out, err) = cerag(&f.home, &["daemon", "start"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("running"));
    let pid = status(&f.home)["hello"]["pid"].as_u64();
    // A second `run` sees the first and leaves it alone.
    let (code, _, err) = cerag(&f.home, &["daemon", "run"]);
    assert_eq!(code, 0);
    assert!(err.contains("already running"), "{err}");
    assert_eq!(status(&f.home)["hello"]["pid"].as_u64(), pid);
    let run = f.home.join("run");
    assert_eq!(std::fs::metadata(&run).unwrap().mode() & 0o777, 0o700);
    assert_eq!(
        std::fs::metadata(run.join("daemon.sock")).unwrap().mode() & 0o777,
        0o600
    );
    let (code, out, _) = cerag(&f.home, &["daemon", "stop"]);
    assert_eq!(code, 0);
    assert!(out.contains("stopped"));
    assert!(!run.join("daemon.sock").exists());
    let (code, _, _) = cerag(&f.home, &["daemon", "status"]);
    assert_eq!(code, 1, "not running");
    // A stop that reports success never leaves the socket behind (the shutdown once raced with the
    // accept loop, which could end the process before the socket was removed).
    for i in 0..8 {
        let (code, _, err) = cerag(&f.home, &["daemon", "start"]);
        assert_eq!(code, 0, "{err}");
        let (code, out, _) = cerag(&f.home, &["daemon", "stop"]);
        assert!(code == 0 && out.contains("stopped"), "{out}");
        assert!(!run.join("daemon.sock").exists(), "stale socket after stop {i}");
    }
}

#[test]
fn doctor_reports_health_and_says_how_to_fix_problems() {
    let f = setup();
    let repo = f.src.to_str().unwrap();
    let (code, out, err) = cerag(&f.home, &["doctor", repo]);
    assert_eq!(code, 0, "{out}{err}");
    for check in [
        "versions", "platform", "home", "disk", "git", "watcher", "daemon", "index", "network",
    ] {
        assert!(out.contains(check), "{check} missing:\n{out}");
    }
    assert!(out.contains("not indexed"), "{out}");
    cerag(&f.home, &["index", repo]);
    let (code, out, _) = cerag(&f.home, &["doctor", repo, "--json"]);
    assert_eq!(code, 0);
    let checks: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap();
    let repo_check = checks.iter().find(|c| c["check"] == "repository").unwrap();
    assert_eq!(repo_check["level"], "ok", "{repo_check}");
    // A cursor key others can read fails, with the fix.
    let key = f.home.join("keys/cursor.key");
    std::fs::create_dir_all(key.parent().unwrap()).unwrap();
    std::fs::write(&key, [0u8; 32]).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (code, out, _) = cerag(&f.home, &["doctor", repo]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("FAIL") && out.contains("chmod 600"), "{out}");
}

#[test]
fn update_refuses_unverifiable_binaries() {
    let f = setup();
    let bin = f.home.join("cerag-new");
    std::fs::create_dir_all(&f.home).unwrap();
    std::fs::write(&bin, "#!/bin/sh\necho cerag 9.9.9\n").unwrap();
    let dest = f.home.join("installed");
    std::fs::write(&dest, "old").unwrap();
    // No signature file.
    let (code, _, err) = cerag(
        &f.home,
        &["update", bin.to_str().unwrap(), "--to", dest.to_str().unwrap()],
    );
    assert_eq!(code, 1);
    assert!(err.contains("signature is required"), "{err}");
    // A signature, but this build pins no release key yet.
    std::fs::write(
        format!("{}.minisig", bin.display()),
        "untrusted comment: x\nRWQAAAAAAAAAAA==\ntrusted comment: cerag 9.9.9 x\nAAAA==\n",
    )
    .unwrap();
    let (code, _, err) = cerag(
        &f.home,
        &["update", bin.to_str().unwrap(), "--to", dest.to_str().unwrap()],
    );
    assert_eq!(code, 1);
    assert!(err.contains("pins no release signing key"), "{err}");
    assert_eq!(
        std::fs::read_to_string(&dest).unwrap(),
        "old",
        "nothing was installed"
    );
}

/// The loopback TCP transport native Windows uses (BP-55), exercised here through
/// `CERAG_DAEMON_TRANSPORT=tcp`: agents reach the daemon with the token from the owner-only endpoint
/// file, a connection without it gets nothing, and stopping removes the endpoint.
#[test]
fn the_tcp_transport_serves_agents_and_refuses_connections_without_the_token() {
    let f = setup();
    let tcp = |args: &[&str]| -> (i32, String, String) {
        let out = command(&f.home)
            .env("CERAG_DAEMON_TRANSPORT", "tcp")
            .args(args)
            .output()
            .unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let repo = f.src.to_str().unwrap();
    let (code, _, err) = tcp(&["index", repo]);
    assert_eq!(code, 0, "{err}");
    let (code, _, err) = tcp(&["daemon", "start"]);
    assert_eq!(code, 0, "{err}");
    let run = f.home.join("run");
    let endpoint = run.join("daemon.endpoint");
    assert!(
        !run.join("daemon.sock").exists(),
        "no Unix socket with the TCP transport"
    );
    assert_eq!(std::fs::metadata(&endpoint).unwrap().mode() & 0o777, 0o600);
    let text = std::fs::read_to_string(&endpoint).unwrap();
    let (addr, token) = text.trim().split_once(' ').unwrap();
    assert!(addr.starts_with("127.0.0.1:") && token.len() == 64, "{text}");
    let (_, out, _) = tcp(&["daemon", "status"]);
    assert!(out.contains("loopback TCP"), "{out}");
    // A read command goes through the daemon and answers as in process.
    let (c1, via, err) = tcp(&["symbol", "HttpServer", "--json", "--repo", repo]);
    assert_eq!(c1, 0, "{err}");
    let calls: u64 = {
        let (_, s, _) = tcp(&["daemon", "status", "--json"]);
        serde_json::from_str::<serde_json::Value>(&s).unwrap()["calls"]
            .as_u64()
            .unwrap()
    };
    assert!(calls >= 1, "the call went through the daemon");
    let (_, local, _) = tcp(&["symbol", "HttpServer", "--json", "--repo", repo, "--no-daemon"]);
    let strip = |t: &str| {
        let mut v: serde_json::Value = serde_json::from_str(t).unwrap();
        v["notes"] = serde_json::Value::Null;
        v
    };
    assert_eq!(strip(&via), strip(&local));
    // Without the token, or with a wrong one, the daemon closes the connection unanswered.
    for first in [
        "",
        "0000000000000000000000000000000000000000000000000000000000000000\n",
    ] {
        let mut s = std::net::TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(first.as_bytes()).unwrap();
        s.write_all(b"{\"hello\":null}\n").unwrap();
        let mut buf = String::new();
        let n = BufReader::new(&s).read_line(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "refused: got {buf:?}");
    }
    let (code, out, _) = tcp(&["daemon", "stop"]);
    assert!(code == 0 && out.contains("stopped"), "{out}");
    assert!(!endpoint.exists(), "the endpoint goes with the daemon");
}
