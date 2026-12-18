//! `cerag daemon run|start|stop|status|service` and `cerag update` (BP-12).

use crate::index_cmd::fail;
use cerag_daemon::client;
use cerag_daemon::paths::Layout;
use cerag_daemon::protocol::{Reply, Request};
use cerag_daemon::server::{self, DaemonOptions};
use cerag_daemon::update;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cerag daemon run|start|stop|status [--json]|service";

fn exe() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("cannot find the cerag executable: {e}"))
}

fn mb(b: Option<u64>) -> String {
    b.map_or("unknown".into(), |b| format!("{:.0} MB", b as f64 / 1048576.0))
}

/// `cerag daemon ...`
pub fn daemon(args: &[&str]) -> ExitCode {
    let layout = Layout::from_env();
    match args {
        ["run"] => {
            if client::running(&layout).is_some() {
                eprintln!("cerag: the daemon is already running");
                return ExitCode::SUCCESS;
            }
            match server::run(DaemonOptions::from_env()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            }
        }
        ["start"] => {
            let program = match exe() {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            match client::ensure(&layout, &program).and_then(|mut c| c.hello().map_err(|e| e.to_string())) {
                Ok(h) => {
                    println!("daemon {} running (pid {})", h.version, h.pid);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        ["stop"] => match client::stop(&layout) {
            Ok(true) => {
                println!("daemon stopped");
                ExitCode::SUCCESS
            }
            Ok(false) => {
                println!("no daemon is running");
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        ["status", rest @ ..] => status(&layout, rest == ["--json"]),
        ["service"] => service(&layout),
        _ => {
            eprintln!("cerag: {USAGE}");
            ExitCode::from(2)
        }
    }
}

fn status(layout: &Layout, json: bool) -> ExitCode {
    let reply = client::Client::connect(layout).and_then(|mut c| c.request(&Request::Status));
    let s = match reply {
        Ok(Reply::Status(s)) => s,
        Ok(other) => return fail(format!("unexpected reply {other:?}")),
        Err(_) => {
            if json {
                println!("{{\"running\":false}}");
            } else {
                println!(
                    "daemon      not running (starts on demand with `cerag mcp`, or `cerag daemon start`)"
                );
            }
            return ExitCode::from(1);
        }
    };
    if json {
        println!("{}", serde_json::to_string(&s).unwrap_or_default());
        return ExitCode::SUCCESS;
    }
    let compat = if s.hello.compatible() {
        ""
    } else {
        " (a different build: restarted on next `cerag mcp`)"
    };
    println!(
        "daemon      {} pid {} · up {} s · {} calls{compat}",
        s.hello.version, s.hello.pid, s.uptime_secs, s.calls
    );
    match cerag_daemon::transport::kind() {
        cerag_daemon::transport::Kind::Unix => println!("socket      {}", layout.socket().display()),
        cerag_daemon::transport::Kind::Tcp => println!(
            "endpoint    loopback TCP; address and token in {}",
            layout.endpoint().display()
        ),
    }
    println!(
        "memory      daemon {} · indexer {} · cap {}",
        mb(s.rss_bytes),
        mb(s.indexer_rss_bytes),
        mb(Some(s.memory_cap_bytes))
    );
    println!(
        "indexer     {} · restarts {} · {}",
        s.indexer_pid.map_or("not running".into(), |p| format!("pid {p}")),
        s.indexer_restarts,
        s.governance
    );
    println!(
        "power       {}",
        match s.on_battery {
            Some(true) => "battery: overlays update at most every 10 s",
            Some(false) => "mains",
            None => "unknown",
        }
    );
    for r in &s.repositories {
        println!("watching    {} ({})", r.root.display(), r.name);
    }
    ExitCode::SUCCESS
}

/// Prints a launchd agent (macOS) or systemd user unit (Linux) that keeps the daemon running.
fn service(layout: &Layout) -> ExitCode {
    let program = match exe() {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let home = layout.home.display();
    let log = layout.log_file();
    if cfg!(target_os = "macos") {
        print!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- Save as ~/Library/LaunchAgents/dev.cerag.daemon.plist, then:
     launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.cerag.daemon.plist -->
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dev.cerag.daemon</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>daemon</string><string>run</string></array>
  <key>EnvironmentVariables</key>
  <dict><key>CERAG_HOME</key><string>{home}</string></dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>StandardErrorPath</key><string>{}</string>
</dict>
</plist>
"#,
            program.display(),
            log.display()
        );
    } else {
        print!(
            "# Save as ~/.config/systemd/user/cerag.service, then:\n\
             #   systemctl --user daemon-reload && systemctl --user enable --now cerag\n\
             [Unit]\n\
             Description=CERAG local daemon\n\n\
             [Service]\n\
             ExecStart={} daemon run\n\
             Environment=CERAG_HOME={home}\n\
             Restart=on-failure\n\n\
             [Install]\n\
             WantedBy=default.target\n",
            program.display()
        );
    }
    ExitCode::SUCCESS
}

/// `cerag update BINARY [--sig FILE] [--allow-downgrade] [--to PATH]`
pub fn update_cmd(args: &[&str]) -> ExitCode {
    let mut file = None;
    let mut sig = None;
    let mut to = None;
    let mut allow_downgrade = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--sig" => sig = it.next().map(PathBuf::from),
            "--to" => to = it.next().map(PathBuf::from),
            "--allow-downgrade" => allow_downgrade = true,
            s if s.starts_with("--") => return fail(format!("unknown option `{s}`")),
            s if file.is_none() => file = Some(PathBuf::from(s)),
            s => return fail(format!("unexpected argument `{s}`")),
        }
    }
    let Some(file) = file else {
        eprintln!(
            "cerag: usage: cerag update BINARY [--sig BINARY.minisig] [--allow-downgrade] [--to PATH]\n\
             BINARY is the release asset for {} from a release download or an air-gapped bundle.",
            update::platform()
        );
        return ExitCode::from(2);
    };
    let sig = sig.unwrap_or_else(|| PathBuf::from(format!("{}.minisig", file.display())));
    let binary = match std::fs::read(&file) {
        Ok(b) => b,
        Err(e) => return fail(format!("{}: {e}", file.display())),
    };
    let signature = match std::fs::read_to_string(&sig) {
        Ok(s) => s,
        Err(e) => return fail(format!("{}: {e} (the signature is required)", sig.display())),
    };
    let verified = match update::verify(
        &binary,
        &signature,
        update::RELEASE_KEYS,
        &update::platform(),
        env!("CARGO_PKG_VERSION"),
        allow_downgrade,
    ) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let dest = match to
        .map(Ok)
        .unwrap_or_else(|| exe().and_then(|p| p.canonicalize().map_err(|e| e.to_string())))
    {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    match update::install(&binary, &verified, &dest) {
        Ok(old) => {
            println!(
                "installed cerag {} at {} (previous binary kept at {})",
                verified.version,
                dest.display(),
                old.display()
            );
            let layout = Layout::from_env();
            if let Ok(true) = client::stop(&layout) {
                println!("stopped the running daemon; the next `cerag mcp` starts the new one");
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}
