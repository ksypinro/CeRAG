//! Objectives and alerts (BP-27): synthetic incidents raise the expected alerts, at the expected
//! severity and time, and resolve when the incident ends; every objective has a dashboard panel and an
//! alert; the rules and dashboards in `deploy/observability` are the generator's output.
//!
//! Regenerate the files with `CERAG_UPDATE_OBSERVABILITY=1 cargo test -p cerag-telemetry --test objectives`.

use cerag_telemetry::metrics::Metrics;
use cerag_telemetry::slo::{
    Alert, Engine, Scope, Severity, catalogue, grafana_dashboards, objectives, prometheus_rules,
};
use std::path::PathBuf;

/// One minute of traffic: `n` calls of `op`, the first `slow` of them taking `slow_ms`, the rest 5 ms.
fn minute(m: &Metrics, op: &str, n: u32, slow: u32, slow_ms: f64) {
    for i in 0..n {
        let ms = if i < slow { slow_ms } else { 5.0 };
        m.observe("objective.duration_ms", &[("op", op)], ms);
        m.count("tool.calls", &[("tool", op), ("status", "ok")], 1);
    }
}

/// Runs `minutes` of traffic produced by `f(minute)` and returns the alerts with their minute.
fn run(e: &mut Engine, m: &Metrics, from: u64, minutes: u64, f: impl Fn(u64)) -> Vec<(u64, Alert)> {
    let mut out = Vec::new();
    for t in from..from + minutes {
        f(t);
        for a in e.observe(t * 60, m.snapshot()) {
            out.push((t, a));
        }
    }
    out
}

fn ids(alerts: &[(u64, Alert)]) -> Vec<(u64, String, Severity, bool)> {
    alerts
        .iter()
        .map(|(t, a)| (*t, a.objective.clone(), a.severity, a.firing))
        .collect()
}

#[test]
fn a_symbol_search_outage_tickets_then_pages_then_resolves() {
    let (mut e, m) = (Engine::new(objectives(Scope::Server)), Metrics::default());
    // An hour of normal traffic: nothing.
    assert!(run(&mut e, &m, 0, 60, |_| minute(&m, "search.symbol", 200, 2, 150.0)).is_empty());
    // Every symbol search slower than its 100 ms p95 objective.
    let got = ids(&run(&mut e, &m, 60, 50, |_| {
        minute(&m, "search.symbol", 200, 200, 150.0)
    }));
    let p95: Vec<_> = got.iter().filter(|a| a.1 == "search.symbol.p95").collect();
    assert_eq!(p95.len(), 2, "{got:?}");
    let ticket = p95.iter().find(|a| a.2 == Severity::Ticket).unwrap();
    let page = p95.iter().find(|a| a.2 == Severity::Page).unwrap();
    assert!(ticket.3 && page.3);
    // 6 times the budget (30% slow) over 6 hours, of which one is good history, takes about 25
    // minutes; 14.4 times (72% slow) over the hour takes about 43.
    assert!((60 + 23..=60 + 26).contains(&ticket.0), "{ticket:?}");
    assert!((60 + 41..=60 + 44).contains(&page.0), "{page:?}");
    // The p50 objective (20 ms) is breached too: a ticket.
    assert!(
        got.iter()
            .any(|a| a.1 == "search.symbol.p50" && a.2 == Severity::Ticket && a.3)
    );
    // Nothing unrelated fires.
    assert!(got.iter().all(|a| a.1.starts_with("search.symbol")), "{got:?}");
    // Recovery: the page closes within 5 minutes (its short window), the ticket within 30.
    let rec = ids(&run(&mut e, &m, 110, 40, |_| {
        minute(&m, "search.symbol", 200, 0, 0.0)
    }));
    let closed_page = rec
        .iter()
        .find(|a| a.1 == "search.symbol.p95" && a.2 == Severity::Page)
        .unwrap();
    assert!(!closed_page.3 && closed_page.0 <= 110 + 5, "{closed_page:?}");
    let closed_ticket = rec
        .iter()
        .find(|a| a.1 == "search.symbol.p95" && a.2 == Severity::Ticket)
        .unwrap();
    assert!(
        !closed_ticket.3 && closed_ticket.0 <= 110 + 30,
        "{closed_ticket:?}"
    );
    assert!(e.open().is_empty(), "{:?}", e.open());
}

#[test]
fn server_errors_page_quickly_against_a_tight_budget() {
    let (mut e, m) = (Engine::new(objectives(Scope::Server)), Metrics::default());
    let traffic = |errors: u64| {
        m.count(
            "tool.calls",
            &[("tool", "search"), ("status", "ok")],
            1_000 - errors,
        );
        m.count("tool.calls", &[("tool", "search"), ("status", "error")], errors);
        m.count(
            "tool.errors",
            &[("tool", "search"), ("class", "internal")],
            errors,
        );
        // Callers' mistakes do not spend the budget.
        m.count(
            "tool.errors",
            &[("tool", "search"), ("class", "invalid_params")],
            50,
        );
    };
    assert!(run(&mut e, &m, 0, 60, |_| traffic(0)).is_empty());
    // 10% of calls fail: 100 times the 0.1% budget.
    let got = ids(&run(&mut e, &m, 60, 15, |_| traffic(100)));
    let page = got
        .iter()
        .find(|a| a.1 == "read.availability" && a.2 == Severity::Page)
        .unwrap();
    // 14.4 times the budget over the last hour needs about 9 minutes of it.
    assert!((60 + 8..=60 + 10).contains(&page.0), "{page:?}");
}

#[test]
fn gauges_rates_and_cold_starts_open_tickets() {
    let (mut e, m) = (Engine::new(objectives(Scope::Server)), Metrics::default());
    let steady = |t: u64, lag: f64, rss: f64, calls: u64| {
        m.set("index.lag_now_seconds", &[("layer", "lexical")], lag);
        m.set("process.rss_bytes", &[("process", "daemon")], rss);
        m.count("fleet.calls", &[("op", "search")], calls * 60);
        let _ = t;
    };
    assert!(run(&mut e, &m, 0, 10, |t| steady(t, 10.0, 4e8, 50)).is_empty());
    // The default branch falls 20 minutes behind: a ticket after five minutes over the limit.
    let got = ids(&run(&mut e, &m, 10, 8, |t| steady(t, 1_200.0, 4e8, 50)));
    let stale = got.iter().find(|a| a.1 == "freshness.stale").unwrap();
    assert!(stale.3 && (10 + 4..=10 + 6).contains(&stale.0), "{got:?}");
    // The lag recovers.
    let got = ids(&run(&mut e, &m, 18, 8, |t| steady(t, 10.0, 4e8, 50)));
    assert!(
        got.iter().any(|a| a.1 == "freshness.stale" && !a.3),
        "recovered: {got:?}"
    );
    // A node driven past its measured capacity (NFR-003): scale out.
    let got = ids(&run(&mut e, &m, 26, 8, |t| steady(t, 10.0, 4e8, 150)));
    assert!(got.iter().any(|a| a.1 == "node.throughput" && a.3), "{got:?}");
    // The daemon grows past 1.5 GB (local mode, NFR-004): its own engine opens a ticket.
    let mut local = Engine::new(objectives(Scope::Local));
    let lm = Metrics::default();
    let got = ids(&run(&mut local, &lm, 0, 12, |t| {
        lm.set(
            "process.rss_bytes",
            &[("process", "daemon")],
            if t < 4 { 4e8 } else { 2e9 },
        );
        lm.set("process.idle_cpu_percent", &[("process", "daemon")], 0.2);
    }));
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(
        got[0].1 == "daemon.memory" && got[0].3 && (9..=10).contains(&got[0].0),
        "{got:?}"
    );
    // Cold first queries over 2 s on class S namespaces (NFR-093).
    let mut e = Engine::new(objectives(Scope::Server));
    let m = Metrics::default();
    let got = ids(&run(&mut e, &m, 0, 30, |_| {
        for i in 0..40 {
            m.observe(
                "fleet.call_ms",
                &[("tier", "origin")],
                if i < 30 { 3_000.0 } else { 300.0 },
            );
        }
    }));
    assert!(
        got.iter()
            .any(|a| a.1 == "cold_start.class_s.p95" && a.2 == Severity::Page && a.3),
        "{got:?}"
    );
    assert!(
        !got.iter().any(|a| a.1 == "cold_start.p95"),
        "5 s is not breached: {got:?}"
    );
}

#[test]
fn quiet_periods_decide_nothing() {
    let (mut e, m) = (Engine::new(objectives(Scope::Server)), Metrics::default());
    // Two slow calls an hour are not an incident.
    let got = run(&mut e, &m, 0, 120, |t| {
        if t % 30 == 0 {
            minute(&m, "impact", 1, 1, 10_000.0);
        }
    });
    assert!(got.is_empty(), "{got:?}");
}

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn every_objective_has_a_dashboard_panel_and_an_alert() {
    let c = catalogue();
    let rules = prometheus_rules(&c);
    let boards = grafana_dashboards(&c);
    let objectives_board = serde_json::to_string(&boards[0].1).unwrap();
    for o in c.iter().filter(|o| o.scope == Scope::Server) {
        assert!(
            rules.contains(&format!("objective: '{}'", o.id)) && rules.contains("alert: CeragObjective"),
            "no alert for {}",
            o.id
        );
        assert!(
            objectives_board.contains(&format!("objective {}", o.id)),
            "no panel for {}",
            o.id
        );
    }
    // Local objectives (NFR-002, NFR-004) are evaluated by the daemon's own engine (`cerag debug slo`):
    // the same catalogue, so each has its alert there.
    let local: Vec<_> = c.iter().filter(|o| o.scope == Scope::Local).collect();
    assert!(local.iter().any(|o| o.requirement == "NFR-002"));
    assert!(local.iter().any(|o| o.requirement == "NFR-004"));
}

#[test]
fn the_checked_in_rules_and_dashboards_are_current() {
    let c = catalogue();
    let dir = repo().join("deploy/observability");
    let mut files = vec![(dir.join("prometheus/cerag-rules.yaml"), prometheus_rules(&c))];
    for (name, board) in grafana_dashboards(&c) {
        files.push((
            dir.join(format!("grafana/{name}.json")),
            serde_json::to_string_pretty(&board).unwrap() + "\n",
        ));
    }
    let update = std::env::var_os("CERAG_UPDATE_OBSERVABILITY").is_some();
    for (path, want) in files {
        if update {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &want).unwrap();
            continue;
        }
        let have = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            have == want,
            "{} is out of date: run CERAG_UPDATE_OBSERVABILITY=1 cargo test -p cerag-telemetry --test objectives",
            path.display()
        );
    }
}
