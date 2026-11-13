//! The indexer process: `cerag daemon __indexer`, started and supervised by the daemon.
//!
//! It lowers its own priority before starting any thread ([`governance::background`]), then reads the
//! repositories to watch from standard input, one JSON [`Watched`] per line. For each it builds the
//! working-tree overlay (indexing `HEAD` first if nothing is indexed) and keeps it current from file
//! events. When standard input closes, the daemon has gone, and the indexer exits.
//!
//! Over the memory cap it exits with [`RESTART_EXIT`] after the current update, and the daemon starts a
//! fresh one. On battery power it updates each overlay at most every 10 seconds.

use crate::governance;
use crate::paths::Layout;
use crate::protocol::Watched;
use std::collections::HashSet;
use std::io::BufRead;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Exit code asking the daemon for a restart (over the memory cap).
pub const RESTART_EXIT: i32 = 75;

/// Battery state, read at most once a minute.
struct Power(Mutex<Option<(Instant, Option<bool>)>>);

impl Power {
    fn on_battery(&self) -> bool {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match *g {
            Some((at, v)) if at.elapsed() < Duration::from_secs(60) => v == Some(true),
            _ => {
                let v = governance::on_battery();
                *g = Some((Instant::now(), v));
                v == Some(true)
            }
        }
    }
}

fn log(msg: &str) {
    eprintln!(
        "{} indexer[{}]: {msg}",
        cerag_catalog::catalog::now(),
        std::process::id()
    );
}

/// Runs the indexer until standard input closes. Returns the process exit code.
pub fn main() -> i32 {
    let priority = governance::background();
    log(&format!("started at {priority}"));
    let layout = Layout::from_env();
    let power: &'static Power = Box::leak(Box::new(Power(Mutex::new(None))));
    let mut started = HashSet::new();
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let w: Watched = match serde_json::from_str(&line) {
            Ok(w) => w,
            Err(e) => {
                log(&format!("ignoring bad request: {e}"));
                continue;
            }
        };
        if !started.insert(w.root.clone()) {
            continue;
        }
        let layout = layout.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("watch-{}", started.len()))
            .spawn(move || {
                if let Err(e) = watch_repo(&layout, &w, power) {
                    log(&format!("{}: {e}", w.name));
                }
            });
        if let Err(e) = spawned {
            log(&format!("cannot start a watcher thread: {e}"));
        }
    }
    log("daemon closed the channel; exiting");
    0
}

fn watch_repo(layout: &Layout, w: &Watched, power: &Power) -> Result<(), String> {
    let repo = cerag_git::Repo::open(&w.root).map_err(|e| e.to_string())?;
    let idx = cerag_catalog::Index::open(layout.index_dir()).map_err(|e| e.to_string())?;
    let cap = governance::memory_cap();
    let last: std::cell::Cell<Option<Instant>> = std::cell::Cell::new(None);
    let run = || {
        if power.on_battery()
            && let Some(t) = last.get()
            && t.elapsed() < governance::BATTERY_INTERVAL
        {
            // Events keep queueing meanwhile and coalesce into the next batch.
            std::thread::sleep(governance::BATTERY_INTERVAL - t.elapsed());
        }
        match crate::overlay::update(&repo, &idx, &w.name, "default") {
            Ok(r) => log(&format!("{}: {}", w.name, crate::overlay::describe(&r))),
            Err(e) => log(&format!("{}: overlay update failed: {e}", w.name)),
        }
        last.set(Some(Instant::now()));
        if governance::rss_bytes(std::process::id()).is_some_and(|rss| rss > cap) {
            log("over the memory cap; restarting");
            std::process::exit(RESTART_EXIT);
        }
    };
    crate::watch(&w.root, crate::WatchOptions::default(), run, |_batch| {
        run();
        true
    })
}
