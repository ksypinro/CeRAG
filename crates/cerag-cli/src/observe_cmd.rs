//! `cerag observe …` and `cerag cost …` (BP-27): the objectives' rules and dashboards, objective status
//! from recorded metrics, explanation records, and the cost pipeline (showback, budgets,
//! reconciliation, storage attribution).

use crate::index_cmd::fail;
use cerag_telemetry::showback::{self, Budgets};
use cerag_telemetry::slo::{self, Indicator, Scope};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: cerag observe rules --out DIR
       cerag observe slo METRICS.json|BUNDLE [--local]
       cerag observe explain TRACE_ID [--dir DIR]
       cerag cost showback --ledger DIR [--month YYYY-MM] [--budgets FILE] [--format md|csv|json]
       cerag cost budgets --ledger DIR --budgets FILE [--at UNIX_SECONDS]
       cerag cost reconcile --ledger DIR --invoice FILE [--tolerance PERCENT] [--absolute USD]
       cerag cost storage --config FILE [--price USD_PER_GB_MONTH] [--months N] [--keep N]";

type Values = BTreeMap<String, Vec<String>>;

fn parse(args: &[&str], flags: &[&str]) -> Result<(Values, Vec<String>, Vec<String>), String> {
    let (mut values, mut set, mut pos) = (Values::new(), Vec::new(), Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(name) = a.strip_prefix("--") {
            if flags.contains(&name) {
                set.push(name.to_string());
                continue;
            }
            let v = it
                .next()
                .ok_or_else(|| format!("--{name} needs a value\n{USAGE}"))?;
            values.entry(name.to_string()).or_default().push(v.to_string());
        } else {
            pos.push(a.to_string());
        }
    }
    Ok((values, set, pos))
}

fn one<'a>(v: &'a Values, k: &str) -> Option<&'a str> {
    v.get(k).and_then(|x| x.last()).map(String::as_str)
}

fn need<'a>(v: &'a Values, k: &str) -> Result<&'a str, String> {
    one(v, k).ok_or_else(|| format!("--{k} is required\n{USAGE}"))
}

fn num<T: std::str::FromStr>(v: &Values, k: &str, d: T) -> Result<T, String> {
    one(v, k).map_or(Ok(d), |x| x.parse().map_err(|_| format!("--{k} takes a number")))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn done(r: Result<bool, String>) -> ExitCode {
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => fail(e),
    }
}

/// `cerag observe …`.
pub fn observe(args: &[&str]) -> ExitCode {
    done(match args {
        ["rules", rest @ ..] => rules(rest),
        ["slo", rest @ ..] => status(rest),
        ["explain", rest @ ..] => explain(rest),
        _ => Err(USAGE.to_string()),
    })
}

/// `cerag cost …`.
pub fn cost(args: &[&str]) -> ExitCode {
    done(match args {
        ["showback", rest @ ..] => showback_cmd(rest),
        ["budgets", rest @ ..] => budgets(rest),
        ["reconcile", rest @ ..] => reconcile(rest),
        ["storage", rest @ ..] => storage(rest),
        _ => Err(USAGE.to_string()),
    })
}

/// Writes the Prometheus rules and Grafana dashboards generated from the objectives.
fn rules(args: &[&str]) -> Result<bool, String> {
    let (v, _, _) = parse(args, &[])?;
    let out = PathBuf::from(need(&v, "out")?);
    let c = slo::catalogue();
    let write = |p: PathBuf, text: String| -> Result<(), String> {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
        println!("{}", p.display());
        Ok(())
    };
    write(out.join("prometheus/cerag-rules.yaml"), slo::prometheus_rules(&c))?;
    for (name, board) in slo::grafana_dashboards(&c) {
        write(
            out.join(format!("grafana/{name}.json")),
            serde_json::to_string_pretty(&board).map_err(|e| e.to_string())? + "\n",
        )?;
    }
    Ok(true)
}

/// Reads a metrics snapshot: a file, or a bundle's merged `metrics.json` (or its per-process files).
fn snapshot(path: &Path) -> Result<Value, String> {
    let read = |p: &Path| -> Result<Value, String> {
        serde_json::from_str(&std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?)
            .map_err(|e| format!("{}: {e}", p.display()))
    };
    if path.is_file() {
        return read(path);
    }
    if path.join("metrics.json").is_file() {
        return read(&path.join("metrics.json"));
    }
    let mut parts = Vec::new();
    for e in std::fs::read_dir(path.join("metrics")).map_err(|e| format!("{}: {e}", path.display()))? {
        parts.push(read(&e.map_err(|e| e.to_string())?.path())?);
    }
    Ok(cerag_telemetry::metrics::merge(&parts))
}

/// Objective status from one snapshot: each objective's share of good events against its target (a
/// single snapshot has no windows, so this is the whole recorded period: a report, not an alert).
fn status(args: &[&str]) -> Result<bool, String> {
    let (_, flags, pos) = parse(args, &["local"])?;
    let [path] = pos.as_slice() else {
        return Err(USAGE.to_string());
    };
    let snap = snapshot(Path::new(path))?;
    let scope = if flags.iter().any(|f| f == "local") {
        Scope::Local
    } else {
        Scope::Server
    };
    let mut engine = slo::Engine::new(slo::objectives(scope));
    engine.observe(now(), snap);
    let mut all_met = true;
    println!(
        "{:<34} {:<9} {:>8} {:>8} {:>9}  VERDICT",
        "OBJECTIVE", "REQ", "TARGET", "ACTUAL", "EVENTS"
    );
    for (o, s) in engine.objectives().iter().zip(engine.status()) {
        let st = &s["state"];
        let (actual, events, verdict) = match &o.indicator {
            Indicator::GaugeBelow { max, .. } => {
                let v = st["value"].as_f64();
                (
                    v.map_or("-".into(), |v| format!("{v:.3}")),
                    "-".to_string(),
                    match v {
                        None => "no data",
                        Some(v) if v <= *max => "met",
                        _ => "missed",
                    },
                )
            }
            Indicator::RateBelow { .. } => ("-".into(), "-".into(), "needs a series"),
            _ => {
                let g = st["good_share"].as_f64();
                let n = st["events"].as_u64().unwrap_or(0);
                (
                    g.map_or("-".into(), |g| format!("{:.2}%", g * 100.0)),
                    n.to_string(),
                    match g {
                        None => "no data",
                        Some(g) if g >= o.target => "met",
                        _ => "missed",
                    },
                )
            }
        };
        all_met &= verdict != "missed";
        let target = match o.indicator {
            Indicator::GaugeBelow { max, .. } | Indicator::RateBelow { max, .. } => format!("≤{max}"),
            _ => format!("{:.1}%", o.target * 100.0),
        };
        println!(
            "{:<34} {:<9} {:>8} {:>8} {:>9}  {verdict}",
            o.id, o.requirement, target, actual, events
        );
    }
    Ok(all_met)
}

/// A query's explanation records.
fn explain(args: &[&str]) -> Result<bool, String> {
    let (v, _, pos) = parse(args, &[])?;
    let [trace] = pos.as_slice() else {
        return Err(USAGE.to_string());
    };
    let dir = one(&v, "dir")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CERAG_EXPLAIN_DIR").map(PathBuf::from))
        .ok_or("--dir DIR (or CERAG_EXPLAIN_DIR) names the explanation store")?;
    let found = cerag_telemetry::explain::ExplainStore::new(dir, 1)
        .find(trace)
        .map_err(|e| e.to_string())?;
    for r in &found {
        println!("{r}");
    }
    Ok(!found.is_empty())
}

fn ledger(v: &Values) -> Result<Vec<showback::Entry>, String> {
    let dir = need(v, "ledger")?;
    let (entries, bad) = showback::read(Path::new(dir)).map_err(|e| format!("{dir}: {e}"))?;
    if bad > 0 {
        eprintln!("cerag: skipped {bad} unreadable ledger lines");
    }
    Ok(entries)
}

fn read_budgets(path: &str) -> Result<Budgets, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let b: Budgets = if path.ends_with(".json") {
        serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?
    } else {
        toml::from_str(&text).map_err(|e| format!("{path}: {e}"))?
    };
    b.validate().map_err(|e| format!("{path}: {e}"))?;
    Ok(b)
}

fn showback_cmd(args: &[&str]) -> Result<bool, String> {
    let (v, _, _) = parse(args, &[])?;
    let entries = ledger(&v)?;
    let month = one(&v, "month")
        .map(String::from)
        .unwrap_or_else(|| showback::month(now()));
    let mut rows = showback::showback(&entries, &month);
    if let Some(b) = one(&v, "budgets") {
        let b = read_budgets(b)?;
        for r in &mut rows {
            r.budget_usd = b.tenants.get(&r.tenant).map(|t| t.monthly_usd);
        }
    }
    match one(&v, "format").unwrap_or("md") {
        "md" => print!("{}", showback::markdown(&month, &rows)),
        "csv" => print!("{}", showback::csv(&entries, &month)),
        "json" => println!(
            "{}",
            serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?
        ),
        f => return Err(format!("unknown format {f}")),
    }
    Ok(true)
}

/// Prints budget alerts; exits 1 when any budget is spent.
fn budgets(args: &[&str]) -> Result<bool, String> {
    let (v, _, _) = parse(args, &[])?;
    let entries = ledger(&v)?;
    let b = read_budgets(need(&v, "budgets")?)?;
    let at = num(&v, "at", now())?;
    let alerts = showback::budget_alerts(&entries, &b, at);
    println!(
        "{}",
        serde_json::to_string_pretty(&alerts).map_err(|e| e.to_string())?
    );
    Ok(!alerts.iter().any(|a| a.reached.is_some_and(|r| r >= 1.0)))
}

/// Compares the ledger with invoice lines; exits 1 on any mismatch.
fn reconcile(args: &[&str]) -> Result<bool, String> {
    let (v, _, _) = parse(args, &[])?;
    let entries = ledger(&v)?;
    let path = need(&v, "invoice")?;
    let lines = showback::parse_invoice(&std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?)?;
    let pct: f64 = num(&v, "tolerance", 2.0)?;
    let abs: f64 = num(&v, "absolute", 0.05)?;
    let r = showback::reconcile(&entries, &lines, pct / 100.0, abs);
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({"tolerance_percent": pct, "absolute_usd": abs, "lines": r}))
            .map_err(|e| e.to_string())?
    );
    Ok(r.iter().all(|l| l.ok))
}

/// Attributes the tenant's object storage to its repositories and prints it, with the period's cost.
fn storage(args: &[&str]) -> Result<bool, String> {
    let (v, _, _) = parse(args, &[])?;
    let cfg = cerag_server::config::ServerConfig::load(Path::new(need(&v, "config")?))?;
    let catalog = cfg.catalog()?;
    let store = cfg.store(catalog.tenant_id())?;
    let keep = num(&v, "keep", cfg.gc.keep)?;
    let usage = cerag_server::showback::storage_usage(&catalog, &store, keep).map_err(|e| e.to_string())?;
    let price: f64 = num(&v, "price", 0.023)?;
    let months: f64 = num(&v, "months", 1.0)?;
    let meter = cerag_telemetry::CostMeter::new();
    cerag_server::showback::record_storage(
        &meter,
        &cfg.tenant.name,
        &usage,
        &cerag_telemetry::PriceRef::known("objects/storage/gb-month", price),
        months,
    );
    let out = json!({
        "tenant": cfg.tenant.name,
        "repos": usage,
        "total_bytes": usage.iter().map(|u| u.bytes).sum::<f64>(),
        "usd": meter.totals(cerag_telemetry::GroupBy::Tenant).values().map(|t| t.usd).sum::<f64>(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(true)
}
