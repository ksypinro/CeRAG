//! Objectives, error budgets and burn-rate alerts (BP-27: NFR-041, NFR-044).
//!
//! [`catalogue`] lists every objective: each row of `requirement.md` Section 19.1, cold starts
//! (NFR-093), freshness (INC-050) and read-path availability (NFR-030). Each has an indicator over
//! the metrics the processes record, and a target.
//!
//! **Alerts are on error-budget burn, not on single thresholds** (the plan's answer to alert fatigue).
//! The burn rate is the share of bad events over a window divided by the budget (`1 - target`):
//! - **page**: burning at 14.4 times the budget over both the last hour and the last 5 minutes
//!   (2% of a 30-day budget in an hour);
//! - **ticket**: 6 times over both the last 6 hours and the last 30 minutes.
//!
//! The short window makes an alert stop soon after the problem does. Objectives with a large budget
//! (a p50) cannot burn that fast; they open a ticket when they burn over 1x for an hour and 5 minutes.
//! Gauges (memory, idle CPU, lag now) and saturation (queries per node) open a ticket after 5
//! minutes over their limit.
//!
//! The same catalogue drives the in-process [`Engine`] (local mode, tests, `cerag debug slo`), the
//! Prometheus rules ([`prometheus_rules`]) and the Grafana dashboards ([`grafana_dashboards`]), so an
//! objective cannot have a dashboard without its alert or the reverse.

use crate::metrics::{parse_key, within};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

/// What an objective measures.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Indicator {
    /// The share of a histogram's observations at most `threshold` (a bucket bound).
    Latency {
        /// Histogram name.
        metric: &'static str,
        /// Label selecting the series (`op=open`).
        label: (&'static str, &'static str),
        /// Threshold, in the histogram's unit.
        threshold: f64,
    },
    /// The share of calls without a server-side error.
    Availability,
    /// A gauge at most `max`.
    GaugeBelow {
        /// Gauge name.
        metric: &'static str,
        /// Label selecting the series.
        label: (&'static str, &'static str),
        /// Limit.
        max: f64,
    },
    /// A counter's rate per second, per process, at most `max` (saturation).
    RateBelow {
        /// Counter name.
        metric: &'static str,
        /// Limit per second.
        max: f64,
    },
}

/// Where an objective is evaluated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Servers, scraped by Prometheus.
    Server,
    /// Local mode: the daemon's own snapshots (`cerag debug slo`).
    Local,
}

/// One objective.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Objective {
    /// Stable identifier, also the alert's label.
    pub id: String,
    /// The requirement it comes from.
    pub requirement: &'static str,
    /// What it says.
    pub title: String,
    /// The dashboard row it belongs to.
    pub group: &'static str,
    /// The indicator.
    pub indicator: Indicator,
    /// The share of good events wanted (ignored for gauges and rates).
    pub target: f64,
    /// Where it is evaluated.
    pub scope: Scope,
}

impl Objective {
    /// The error budget: the share of bad events allowed.
    pub fn budget(&self) -> f64 {
        (1.0 - self.target).max(1e-6)
    }

    /// Whether multi-window burn-rate alerting applies (a budget small enough to burn 14.4x).
    pub fn burns(&self) -> bool {
        matches!(
            self.indicator,
            Indicator::Latency { .. } | Indicator::Availability
        ) && self.budget() <= 0.1
    }
}

/// The operations of NFR-001 with their p50 and p95 thresholds in milliseconds; `None` where the
/// requirement sets no p50.
pub const LATENCY: [(&str, &str, Option<f64>, f64); 13] = [
    ("search.lexical", "`search`, literal or regex", Some(50.0), 300.0),
    ("search.symbol", "`search`, symbol", Some(20.0), 100.0),
    (
        "search.hybrid",
        "`search`, hybrid without reranking",
        Some(150.0),
        500.0,
    ),
    (
        "search.hybrid_rerank",
        "`search`, hybrid with reranking",
        Some(400.0),
        1500.0,
    ),
    ("open", "`open`", Some(10.0), 50.0),
    ("outline", "`outline`", Some(15.0), 80.0),
    (
        "references",
        "`references`, up to 1,000 results",
        Some(50.0),
        300.0,
    ),
    ("graph", "`graph`, depth 2", Some(80.0), 500.0),
    ("impact", "`impact`", Some(500.0), 3000.0),
    ("repo_map", "`repo_map`, 8,000 tokens", Some(200.0), 1000.0),
    (
        "context_pack",
        "`context_pack`, 16,000 tokens",
        Some(800.0),
        2000.0,
    ),
    ("history", "`history`, log or blame", Some(100.0), 800.0),
    ("cold_start", "First query on a cold repository", None, 5000.0),
];

/// Every objective.
pub fn catalogue() -> Vec<Objective> {
    let mut out = Vec::new();
    for scope in [Scope::Server, Scope::Local] {
        let (req, prefix) = match scope {
            Scope::Server => ("NFR-001", ""),
            Scope::Local => ("NFR-002", "local."),
        };
        for (op, title, p50, p95) in LATENCY {
            // A cold start on a node is a node call that read object storage (NFR-093); locally it is
            // the daemon's first query on a repository it has not loaded.
            let (metric, label) = if op == "cold_start" && scope == Scope::Server {
                ("fleet.call_ms", ("tier", "origin"))
            } else {
                ("objective.duration_ms", ("op", op))
            };
            out.push(Objective {
                id: format!("{prefix}{op}.p95"),
                requirement: req,
                title: format!("{title}: p95 within {p95} ms"),
                group: "latency",
                indicator: Indicator::Latency {
                    metric,
                    label,
                    threshold: p95,
                },
                target: 0.95,
                scope,
            });
            if let Some(p50) = p50 {
                out.push(Objective {
                    id: format!("{prefix}{op}.p50"),
                    requirement: req,
                    title: format!("{title}: p50 within {p50} ms"),
                    group: "latency",
                    indicator: Indicator::Latency {
                        metric,
                        label,
                        threshold: p50,
                    },
                    target: 0.5,
                    scope,
                });
            }
        }
    }
    out.push(Objective {
        id: "cold_start.class_s.p95".into(),
        requirement: "NFR-093",
        title: "First query on a cold namespace (class S): p95 within 2 s".into(),
        group: "latency",
        indicator: Indicator::Latency {
            metric: "fleet.call_ms",
            label: ("tier", "origin"),
            threshold: 2000.0,
        },
        target: 0.95,
        scope: Scope::Server,
    });
    out.push(Objective {
        id: "node.throughput".into(),
        requirement: "NFR-003",
        title:
            "A query node within its measured capacity (100 mixed queries per second); above it, scale out"
                .into(),
        group: "capacity",
        indicator: Indicator::RateBelow {
            metric: "fleet.calls",
            max: 100.0,
        },
        target: 1.0,
        scope: Scope::Server,
    });
    out.push(Objective {
        id: "daemon.memory".into(),
        requirement: "NFR-004",
        title: "Daemon memory at most 1.5 GB".into(),
        group: "resources",
        indicator: Indicator::GaugeBelow {
            metric: "process.rss_bytes",
            label: ("process", "daemon"),
            max: 1.5e9,
        },
        target: 1.0,
        scope: Scope::Local,
    });
    out.push(Objective {
        id: "daemon.idle_cpu".into(),
        requirement: "NFR-004",
        title: "Daemon CPU under 1% when idle".into(),
        group: "resources",
        indicator: Indicator::GaugeBelow {
            metric: "process.idle_cpu_percent",
            label: ("process", "daemon"),
            max: 1.0,
        },
        target: 1.0,
        scope: Scope::Local,
    });
    out.push(Objective {
        id: "freshness.calls".into(),
        requirement: "INC-050",
        title: "Calls answered from an index at most 2 minutes behind: 95%".into(),
        group: "freshness",
        indicator: Indicator::Latency {
            metric: "index.lag_seconds",
            label: ("", ""),
            threshold: 120.0,
        },
        target: 0.95,
        scope: Scope::Server,
    });
    out.push(Objective {
        id: "freshness.stale".into(),
        requirement: "INC-050",
        title: "No default branch stale: lag at most 15 minutes".into(),
        group: "freshness",
        indicator: Indicator::GaugeBelow {
            metric: "index.lag_now_seconds",
            label: ("layer", "lexical"),
            max: 900.0,
        },
        target: 1.0,
        scope: Scope::Server,
    });
    out.push(Objective {
        id: "read.availability".into(),
        requirement: "NFR-030",
        title: "Read path: 99.9% of tool calls without a server-side error".into(),
        group: "availability",
        indicator: Indicator::Availability,
        target: 0.999,
        scope: Scope::Server,
    });
    out
}

/// The objectives evaluated in one place: servers (Prometheus, or the engine over merged snapshots)
/// or local mode (the daemon's engine).
pub fn objectives(scope: Scope) -> Vec<Objective> {
    catalogue().into_iter().filter(|o| o.scope == scope).collect()
}

/// Error classes that count against availability: the server's fault, not the caller's.
pub const SERVER_ERRORS: [&str; 3] = ["internal", "unavailable", "not_fresh"];

/// Alert severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Wake someone.
    Page,
    /// Fix in working hours.
    Ticket,
}

/// An alert opening or closing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Alert {
    /// Objective.
    pub objective: String,
    /// Requirement.
    pub requirement: &'static str,
    /// Severity.
    pub severity: Severity,
    /// Opening (true) or resolving (false).
    pub firing: bool,
    /// When (Unix seconds).
    pub at: u64,
    /// Burn rates over the windows that decided it, or the gauge or rate value.
    pub detail: Value,
}

/// Window lengths in seconds.
pub const WINDOWS: [(u64, &str); 4] = [(300, "5m"), (1800, "30m"), (3600, "1h"), (21600, "6h")];

/// Fewer events than this in a window make no decision (a quiet minute is not an incident).
const MIN_EVENTS: u64 = 10;

/// Evaluates objectives over a series of cumulative snapshots from one process (or merged ones).
#[derive(Debug)]
pub struct Engine {
    objectives: Vec<Objective>,
    samples: VecDeque<(u64, Value)>,
    firing: BTreeMap<(String, Severity), bool>,
}

fn histogram<'a>(snap: &'a Value, metric: &str, label: (&str, &str)) -> Vec<&'a Value> {
    snap["histograms"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| {
                    let (name, labels) = parse_key(k);
                    name == metric && (label.0.is_empty() || labels.contains(&label))
                })
                .map(|(_, v)| v)
                .collect()
        })
        .unwrap_or_default()
}

fn counter_sum(snap: &Value, metric: &str, keep: impl Fn(&[(&str, &str)]) -> bool) -> u64 {
    snap["counters"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| {
                    let (name, labels) = parse_key(k);
                    name == metric && keep(&labels)
                })
                .map(|(_, v)| v.as_u64().unwrap_or(0))
                .sum()
        })
        .unwrap_or(0)
}

/// (bad, total) events of an objective in a snapshot, cumulative.
fn events(o: &Objective, snap: &Value) -> Option<(u64, u64)> {
    match &o.indicator {
        Indicator::Latency {
            metric,
            label,
            threshold,
        } => {
            let (mut good, mut total) = (0, 0);
            for h in histogram(snap, metric, *label) {
                let (g, t) = within(h, *threshold)?;
                good += g;
                total += t;
            }
            Some((total - good, total))
        }
        Indicator::Availability => {
            let total = counter_sum(snap, "tool.calls", |_| true);
            let bad = counter_sum(snap, "tool.errors", |l| {
                l.iter().any(|(k, v)| *k == "class" && SERVER_ERRORS.contains(v))
            });
            Some((bad, total))
        }
        _ => None,
    }
}

fn gauge(snap: &Value, metric: &str, label: (&str, &str)) -> Option<f64> {
    snap["gauges"].as_object().and_then(|m| {
        m.iter()
            .filter(|(k, _)| {
                let (name, labels) = parse_key(k);
                name == metric && (label.0.is_empty() || labels.contains(&label))
            })
            .filter_map(|(_, v)| v.as_f64())
            .reduce(f64::max)
    })
}

impl Engine {
    /// An engine over `objectives`.
    pub fn new(objectives: Vec<Objective>) -> Self {
        Self {
            objectives,
            samples: VecDeque::new(),
            firing: BTreeMap::new(),
        }
    }

    /// The objectives.
    pub fn objectives(&self) -> &[Objective] {
        &self.objectives
    }

    /// The (bad, total) events of an objective over the last `secs`, from the oldest sample at least
    /// that old (or the oldest there is).
    fn window(&self, o: &Objective, secs: u64) -> Option<(u64, u64)> {
        let (now, last) = self.samples.back()?;
        let start = now.saturating_sub(secs);
        let base = self
            .samples
            .iter()
            .rev()
            .find(|(t, _)| *t <= start)
            .or_else(|| self.samples.front())?;
        let (b1, t1) = events(o, last)?;
        if std::ptr::eq(base, self.samples.back()?) {
            return Some((b1, t1));
        }
        let (b0, t0) = events(o, &base.1).unwrap_or((0, 0));
        Some((b1.saturating_sub(b0), t1.saturating_sub(t0)))
    }

    /// The burn rate over the last `secs`, when there were enough events.
    pub fn burn(&self, o: &Objective, secs: u64) -> Option<f64> {
        let (bad, total) = self.window(o, secs)?;
        (total >= MIN_EVENTS).then(|| (bad as f64 / total as f64) / o.budget())
    }

    /// Whether a gauge objective has been over its limit in every sample of the last 5 minutes (and
    /// there are samples spanning them), with the latest value.
    fn gauge_over(&self, o: &Objective) -> (bool, Option<f64>) {
        let Indicator::GaugeBelow { metric, label, max } = &o.indicator else {
            return (false, None);
        };
        let Some((now, last)) = self.samples.back() else {
            return (false, None);
        };
        let latest = gauge(last, metric, *label);
        let recent: Vec<Option<f64>> = self
            .samples
            .iter()
            .filter(|(t, _)| *t + 300 >= *now)
            .map(|(_, s)| gauge(s, metric, *label))
            .collect();
        let spans = self.samples.iter().any(|(t, _)| *t + 300 <= *now);
        let over = spans && !recent.is_empty() && recent.iter().all(|v| v.is_some_and(|v| v > *max));
        (over, latest)
    }

    /// A rate objective's worst per-process rate over the last 5 minutes.
    fn rate(&self, o: &Objective) -> Option<f64> {
        let Indicator::RateBelow { metric, .. } = &o.indicator else {
            return None;
        };
        let (now, last) = self.samples.back()?;
        let base = self.samples.iter().rev().find(|(t, _)| *t + 300 <= *now)?;
        let secs = (now - base.0).max(1) as f64;
        let n1 = counter_sum(last, metric, |_| true);
        let n0 = counter_sum(&base.1, metric, |_| true);
        Some(n1.saturating_sub(n0) as f64 / secs)
    }

    /// Adds a snapshot taken at `ts` (Unix seconds) and returns the alerts that opened or closed.
    pub fn observe(&mut self, ts: u64, snapshot: Value) -> Vec<Alert> {
        self.samples.push_back((ts, snapshot));
        while self
            .samples
            .front()
            .is_some_and(|(t, _)| *t + WINDOWS[3].0 + 600 < ts)
        {
            self.samples.pop_front();
        }
        let mut out = Vec::new();
        for o in self.objectives.clone() {
            let decisions: Vec<(Severity, bool, Value)> = match &o.indicator {
                Indicator::Latency { .. } | Indicator::Availability if o.burns() => {
                    let b = |w: u64| self.burn(&o, w);
                    let (b5, b30, b1h, b6h) = (b(300), b(1800), b(3600), b(21600));
                    let over = |a: Option<f64>, c: Option<f64>, f: f64| {
                        a.is_some_and(|x| x >= f) && c.is_some_and(|x| x >= f)
                    };
                    let detail = json!({"burn_5m": b5, "burn_30m": b30, "burn_1h": b1h, "burn_6h": b6h,
                        "budget": o.budget()});
                    vec![
                        (Severity::Page, over(b1h, b5, 14.4), detail.clone()),
                        (Severity::Ticket, over(b6h, b30, 6.0), detail),
                    ]
                }
                Indicator::Latency { .. } | Indicator::Availability => {
                    let (b5, b1h) = (self.burn(&o, 300), self.burn(&o, 3600));
                    let over = b5.is_some_and(|x| x > 1.0) && b1h.is_some_and(|x| x > 1.0);
                    vec![(
                        Severity::Ticket,
                        over,
                        json!({"burn_5m": b5, "burn_1h": b1h, "budget": o.budget()}),
                    )]
                }
                Indicator::GaugeBelow { max, .. } => {
                    let (over, v) = self.gauge_over(&o);
                    vec![(Severity::Ticket, over, json!({"value": v, "max": max}))]
                }
                Indicator::RateBelow { max, .. } => {
                    let r = self.rate(&o);
                    vec![(
                        Severity::Ticket,
                        r.is_some_and(|r| r > *max),
                        json!({"per_sec": r, "max": max}),
                    )]
                }
            };
            for (sev, now_firing, detail) in decisions {
                let key = (o.id.clone(), sev);
                let was = self.firing.get(&key).copied().unwrap_or(false);
                if was != now_firing {
                    self.firing.insert(key, now_firing);
                    out.push(Alert {
                        objective: o.id.clone(),
                        requirement: o.requirement,
                        severity: sev,
                        firing: now_firing,
                        at: ts,
                        detail,
                    });
                }
            }
        }
        out
    }

    /// Alerts open now.
    pub fn open(&self) -> Vec<(String, Severity)> {
        self.firing
            .iter()
            .filter(|(_, f)| **f)
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// Each objective's state at the latest sample: its event share and burn rates, or its value.
    pub fn status(&self) -> Vec<Value> {
        self.objectives
            .iter()
            .map(|o| {
                let state = match &o.indicator {
                    Indicator::GaugeBelow { .. } => json!({"value": self.gauge_over(o).1}),
                    Indicator::RateBelow { .. } => json!({"per_sec": self.rate(o)}),
                    _ => {
                        let all = self.samples.back().and_then(|(_, s)| events(o, s));
                        json!({
                            "good_share": all.and_then(|(b, t)| (t > 0).then(|| 1.0 - b as f64 / t as f64)),
                            "events": all.map(|(_, t)| t),
                            "burn_1h": self.burn(o, 3600),
                            "burn_6h": self.burn(o, 21600),
                        })
                    }
                };
                json!({"id": o.id, "requirement": o.requirement, "title": o.title, "target": o.target,
                    "state": state,
                    "alerts": self.open().iter().filter(|(id, _)| *id == o.id).map(|(_, s)| *s).collect::<Vec<_>>()})
            })
            .collect()
    }
}

// --- Prometheus rules and Grafana dashboards ----------------------------------------------------

fn prom(name: &str) -> String {
    let mut out = String::from("cerag_");
    out.extend(
        name.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }),
    );
    out
}

fn selector(label: (&str, &str), extra: &str) -> String {
    let mut parts = Vec::new();
    if !label.0.is_empty() {
        parts.push(format!("{}=\"{}\"", label.0, label.1));
    }
    if !extra.is_empty() {
        parts.push(extra.to_string());
    }
    format!("{{{}}}", parts.join(","))
}

fn fmt_num(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e15 {
        format!("{}", x as i64)
    } else {
        // Budgets like 1 - 0.95 carry float noise: six decimals are plenty.
        let t = format!("{x:.6}");
        t.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// The PromQL for an objective's bad-event ratio over `window` (`5m`), or its value for gauges and
/// rates.
pub fn promql(o: &Objective, window: &str) -> String {
    match &o.indicator {
        Indicator::Latency {
            metric,
            label,
            threshold,
        } => {
            let m = prom(metric);
            format!(
                "1 - (sum(rate({m}_bucket{}[{window}])) / clamp_min(sum(rate({m}_count{}[{window}])), 1e-9))",
                selector(*label, &format!("le=\"{}\"", fmt_num(*threshold))),
                selector(*label, "")
            )
        }
        Indicator::Availability => format!(
            "sum(rate(cerag_tool_errors_total{{class=~\"{}\"}}[{window}])) / clamp_min(sum(rate(cerag_tool_calls_total[{window}])), 1e-9)",
            SERVER_ERRORS.join("|")
        ),
        Indicator::GaugeBelow { metric, label, .. } => {
            format!("max({}{})", prom(metric), selector(*label, ""))
        }
        Indicator::RateBelow { metric, .. } => {
            format!("max by (instance) (rate({}_total[{window}]))", prom(metric))
        }
    }
}

fn yaml_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Prometheus recording and alerting rules for the server objectives, as YAML.
pub fn prometheus_rules(objectives: &[Objective]) -> String {
    let mut rec = String::new();
    let mut alerts = String::new();
    for o in objectives.iter().filter(|o| o.scope == Scope::Server) {
        let id = &o.id;
        let labels = format!(
            "        labels:\n          objective: {}\n          requirement: {}\n",
            yaml_str(id),
            yaml_str(o.requirement)
        );
        match &o.indicator {
            Indicator::Latency { .. } | Indicator::Availability => {
                for (_, w) in WINDOWS {
                    rec.push_str(&format!(
                        "      - record: cerag:objective_bad_ratio:rate{w}\n        expr: {}\n{labels}",
                        yaml_str(&promql(o, w))
                    ));
                }
                let r = |w: &str| {
                    format!(
                        "cerag:objective_bad_ratio:rate{w}{{objective={}}}",
                        yaml_str_q(id)
                    )
                };
                let budget = fmt_num(o.budget());
                let rules: Vec<(&str, String, &str)> = if o.burns() {
                    vec![
                        (
                            "page",
                            format!(
                                "{} > (14.4 * {budget}) and {} > (14.4 * {budget})",
                                r("1h"),
                                r("5m")
                            ),
                            "2m",
                        ),
                        (
                            "ticket",
                            format!("{} > (6 * {budget}) and {} > (6 * {budget})", r("6h"), r("30m")),
                            "15m",
                        ),
                    ]
                } else {
                    vec![(
                        "ticket",
                        format!("{} > {budget} and {} > {budget}", r("1h"), r("5m")),
                        "15m",
                    )]
                };
                for (sev, expr, for_) in rules {
                    alerts.push_str(&format!(
                        "      - alert: CeragObjectiveBurn\n        expr: {}\n        for: {for_}\n        labels:\n          severity: {sev}\n          objective: {}\n          requirement: {}\n        annotations:\n          summary: {}\n",
                        yaml_str(&expr),
                        yaml_str(id),
                        yaml_str(o.requirement),
                        yaml_str(&format!("{} is burning its error budget", o.title))
                    ));
                }
            }
            Indicator::GaugeBelow { max, .. } | Indicator::RateBelow { max, .. } => {
                alerts.push_str(&format!(
                    "      - alert: CeragObjectiveLimit\n        expr: {}\n        for: 5m\n        labels:\n          severity: ticket\n          objective: {}\n          requirement: {}\n        annotations:\n          summary: {}\n",
                    yaml_str(&format!("{} > {}", promql(o, "5m"), fmt_num(*max))),
                    yaml_str(id),
                    yaml_str(o.requirement),
                    yaml_str(&format!("{} is over its limit", o.title))
                ));
            }
        }
    }
    format!(
        "# Generated by `cerag server observe rules` from cerag_telemetry::slo::catalogue (BP-27). Do not edit.\ngroups:\n  - name: cerag-objectives-recording\n    rules:\n{rec}  - name: cerag-objectives-alerts\n    rules:\n{alerts}"
    )
}

fn yaml_str_q(s: &str) -> String {
    format!("\"{s}\"")
}

/// The panels of the operations dashboard beyond the objectives: (row, title, PromQL).
pub const OPERATIONS: &[(&str, &str, &str)] = &[
    (
        "Freshness",
        "Index lag now, per layer (s)",
        "max by (layer) (cerag_index_lag_now_seconds)",
    ),
    (
        "Freshness",
        "Lag seen by calls, p95 (s)",
        "histogram_quantile(0.95, sum by (le) (rate(cerag_index_lag_seconds_bucket[5m])))",
    ),
    ("Freshness", "Work queue depth", "sum(cerag_pipeline_queue_depth)"),
    (
        "Freshness",
        "Backpressure level",
        "max(cerag_pipeline_backpressure_level)",
    ),
    (
        "Traffic",
        "Tool calls per second, by tool",
        "sum by (tool) (rate(cerag_tool_calls_total[5m]))",
    ),
    (
        "Traffic",
        "Tool errors per second, by class",
        "sum by (class) (rate(cerag_tool_errors_total[5m]))",
    ),
    (
        "Traffic",
        "Node calls per second, by node",
        "sum by (instance) (rate(cerag_fleet_calls_total[5m]))",
    ),
    (
        "Traffic",
        "Partial federated results per second",
        "sum(rate(cerag_fleet_partial_total[5m]))",
    ),
    (
        "Caches",
        "Segment cache hit rate",
        "sum(rate(cerag_cache_segments_total{result=\"hit\"}[5m])) / clamp_min(sum(rate(cerag_cache_segments_total[5m])), 1e-9)",
    ),
    (
        "Caches",
        "Shard cache hit rate",
        "sum(rate(cerag_cache_shards_total{result=\"hit\"}[5m])) / clamp_min(sum(rate(cerag_cache_shards_total[5m])), 1e-9)",
    ),
    (
        "Caches",
        "Cold-tier reads by level",
        "sum by (tier) (rate(cerag_fleet_call_ms_count[5m]))",
    ),
    (
        "Caches",
        "Embedding cache hit rate",
        "sum(rate(cerag_cache_embeddings_total{result=\"hit\"}[5m])) / clamp_min(sum(rate(cerag_cache_embeddings_total[5m])), 1e-9)",
    ),
    (
        "Sandbox",
        "Sandbox runs per second, by outcome",
        "sum by (outcome) (rate(cerag_sandbox_runs_total[5m]))",
    ),
    (
        "Sandbox",
        "Sandbox run time, p95 (ms)",
        "histogram_quantile(0.95, sum by (le) (rate(cerag_sandbox_run_ms_bucket[5m])))",
    ),
    (
        "Quality proxies",
        "Canary pass rate",
        "sum(rate(cerag_canary_runs_total{result=\"pass\"}[1h])) / clamp_min(sum(rate(cerag_canary_runs_total[1h])), 1e-9)",
    ),
    (
        "Quality proxies",
        "Citation validity rate",
        "sum(rate(cerag_citations_checked_total{result=\"valid\"}[1h])) / clamp_min(sum(rate(cerag_citations_checked_total[1h])), 1e-9)",
    ),
    (
        "Quality proxies",
        "Empty-result rate",
        "sum(rate(cerag_tool_empty_total[1h])) / clamp_min(sum(rate(cerag_tool_calls_total{status=\"ok\"}[1h])), 1e-9)",
    ),
    (
        "Quality proxies",
        "Stale-answer rate",
        "sum(rate(cerag_tool_stale_total[1h])) / clamp_min(sum(rate(cerag_tool_calls_total{status=\"ok\"}[1h])), 1e-9)",
    ),
    (
        "Security",
        "Access refusals per second",
        "sum by (where) (rate(cerag_authz_denied_total[5m]))",
    ),
    (
        "Security",
        "Break-glass grants used",
        "sum(increase(cerag_authz_break_glass_total[1h]))",
    ),
    (
        "Security",
        "Quota refusals per second, by quota",
        "sum by (quota) (rate(cerag_quota_refused_total[5m]))",
    ),
    (
        "Cost",
        "Spend per hour by tenant (USD)",
        "sum by (tenant) (increase(cerag_cost_micro_usd_total[1h])) / 1e6",
    ),
    (
        "Cost",
        "Spend per hour by task class (USD)",
        "sum by (task_class) (increase(cerag_cost_micro_usd_total[1h])) / 1e6",
    ),
    (
        "Cost",
        "Spend per hour by kind (USD)",
        "sum by (kind) (increase(cerag_cost_micro_usd_total[1h])) / 1e6",
    ),
    (
        "Efficiency",
        "Prompt-cache hit rate, by client",
        "sum by (client) (rate(cerag_model_input_tokens_total{source=\"cache_read\"}[1h])) / clamp_min(sum by (client) (rate(cerag_model_input_tokens_total[1h])), 1e-9)",
    ),
    (
        "Efficiency",
        "Tool tokens per successful task",
        "(sum(rate(cerag_tool_tokens_returned_sum[1h])) + sum(rate(cerag_tool_definition_tokens_total[1h]))) / clamp_min(sum(rate(cerag_task_completed_total{result=\"success\"}[1h])), 1e-9)",
    ),
    (
        "Efficiency",
        "Cost per successful task, by task class (USD)",
        "sum by (task_class) (increase(cerag_cost_micro_usd_total[1d])) / 1e6 / clamp_min(sum by (task_class) (increase(cerag_task_completed_total{result=\"success\"}[1d])), 1)",
    ),
];

fn panel(id: usize, title: &str, exprs: &[(String, String)], y: usize, x: usize, unit: &str) -> Value {
    json!({
        "id": id, "type": "timeseries", "title": title,
        "datasource": {"type": "prometheus", "uid": "${datasource}"},
        "gridPos": {"h": 8, "w": 12, "x": x, "y": y},
        "fieldConfig": {"defaults": {"unit": unit}, "overrides": []},
        "targets": exprs.iter().enumerate().map(|(i, (e, legend))| json!({
            "refId": ((b'A' + i as u8) as char).to_string(), "expr": e, "legendFormat": legend,
        })).collect::<Vec<_>>(),
    })
}

fn row(id: usize, title: &str, y: usize) -> Value {
    json!({"id": id, "type": "row", "title": title, "collapsed": false,
        "gridPos": {"h": 1, "w": 24, "x": 0, "y": y}, "panels": []})
}

fn dashboard(uid: &str, title: &str, panels: Vec<Value>) -> Value {
    json!({
        "uid": uid, "title": title, "schemaVersion": 39, "editable": false, "tags": ["cerag"],
        "time": {"from": "now-6h", "to": "now"}, "refresh": "1m",
        "templating": {"list": [{"name": "datasource", "type": "datasource", "query": "prometheus"}]},
        "panels": panels,
    })
}

/// The Grafana dashboards: `cerag-objectives` (one panel per server objective: its bad-event ratio
/// against the budget, and its burn rates) and `cerag-operations` (freshness, traffic, caches,
/// sandbox, quality proxies, security, cost, efficiency). Each objective panel's description names its
/// objective, so the check that every objective has one is exact.
pub fn grafana_dashboards(objectives: &[Objective]) -> Vec<(&'static str, Value)> {
    let mut panels = Vec::new();
    let (mut id, mut y) = (1, 0);
    let mut groups: Vec<&str> = objectives.iter().map(|o| o.group).collect();
    groups.dedup();
    let mut seen = std::collections::BTreeSet::new();
    groups.retain(|g| seen.insert(*g));
    for g in groups {
        panels.push(row(id, g, y));
        id += 1;
        y += 1;
        for (i, o) in objectives
            .iter()
            .filter(|o| o.group == g && o.scope == Scope::Server)
            .enumerate()
        {
            let exprs = match &o.indicator {
                Indicator::Latency { .. } | Indicator::Availability => vec![
                    (promql(o, "5m"), "bad ratio (5m)".to_string()),
                    (promql(o, "1h"), "bad ratio (1h)".to_string()),
                    (fmt_num(o.budget()), "budget".to_string()),
                ],
                Indicator::GaugeBelow { max, .. } | Indicator::RateBelow { max, .. } => vec![
                    (promql(o, "5m"), "value".to_string()),
                    (fmt_num(*max), "limit".to_string()),
                ],
            };
            let mut p = panel(
                id,
                &format!("{} ({})", o.title, o.requirement),
                &exprs,
                y + (i / 2) * 8,
                (i % 2) * 12,
                "",
            );
            p["description"] = json!(format!("objective {}", o.id));
            panels.push(p);
            id += 1;
        }
        let n = objectives
            .iter()
            .filter(|o| o.group == g && o.scope == Scope::Server)
            .count();
        y += n.div_ceil(2) * 8;
    }
    let objectives_board = dashboard("cerag-objectives", "CERAG objectives", panels);
    let mut panels = Vec::new();
    let (mut id, mut y) = (1, 0);
    let mut current = "";
    let mut col = 0;
    for (r, title, expr) in OPERATIONS {
        if *r != current {
            if col == 1 {
                y += 8;
            }
            panels.push(row(id, r, y));
            id += 1;
            y += 1;
            current = r;
            col = 0;
        }
        panels.push(panel(
            id,
            title,
            &[(expr.to_string(), String::new())],
            y,
            col * 12,
            "",
        ));
        id += 1;
        if col == 1 {
            y += 8;
            col = 0;
        } else {
            col = 1;
        }
    }
    vec![
        ("cerag-objectives", objectives_board),
        (
            "cerag-operations",
            dashboard("cerag-operations", "CERAG operations", panels),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::Metrics;

    #[test]
    fn every_section_19_1_objective_is_catalogued() {
        let c = catalogue();
        for (op, ..) in LATENCY {
            assert!(
                c.iter()
                    .any(|o| o.id == format!("{op}.p95") && o.requirement == "NFR-001")
            );
            assert!(
                c.iter()
                    .any(|o| o.id == format!("local.{op}.p95") && o.requirement == "NFR-002")
            );
        }
        for req in ["NFR-001", "NFR-002", "NFR-003", "NFR-004", "NFR-093", "NFR-030"] {
            assert!(c.iter().any(|o| o.requirement == req), "{req}");
        }
        let mut ids: Vec<&str> = c.iter().map(|o| o.id.as_str()).collect();
        ids.sort();
        assert!(ids.windows(2).all(|w| w[0] != w[1]), "unique ids");
        // Every threshold is a bucket bound, so the indicator is exact.
        for o in &c {
            if let Indicator::Latency { threshold, .. } = o.indicator {
                assert!(crate::metrics::BUCKETS.contains(&threshold), "{}", o.id);
            }
        }
    }

    fn engine() -> Engine {
        Engine::new(objectives(Scope::Server))
    }

    #[test]
    fn steady_good_traffic_raises_nothing() {
        let (mut e, m) = (engine(), Metrics::default());
        for minute in 0..120u64 {
            for i in 0..100 {
                m.observe("objective.duration_ms", &[("op", "open")], 3.0 + f64::from(i % 5));
                m.count("tool.calls", &[("tool", "open"), ("status", "ok")], 1);
            }
            assert!(e.observe(minute * 60, m.snapshot()).is_empty(), "minute {minute}");
        }
    }
}
