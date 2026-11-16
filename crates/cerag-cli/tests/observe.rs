//! `cerag observe` and `cerag cost` from the real binary (BP-27): recorded tool calls report against
//! their objectives, with the quality proxies counted; explanation records are kept and found by trace;
//! the scrape endpoint serves them; showback, budget alerts and invoice reconciliation from a ledger.

use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;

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

fn cerag(home: &Path, env: &[(&str, &Path)], args: &[&str]) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cerag"));
    cmd.args(args)
        .env("CERAG_HOME", home)
        .env("CERAG_NO_DAEMON", "1")
        .env_remove("CERAG_LOG")
        .env_remove("CERAG_RECORD")
        .env_remove("CERAG_EXPLAIN_DIR")
        .env_remove("CERAG_COST_LEDGER");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn recorded_calls_report_against_their_objectives_and_explain_themselves() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home, bundle, explain) = (
        tmp.path().join("src"),
        tmp.path().join("home"),
        tmp.path().join("bundle"),
        tmp.path().join("explain"),
    );
    std::fs::create_dir_all(src.join("pkg")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(
        src.join("pkg/server.py"),
        "class HttpServer:\n    def handle_request(self, req):\n        return req\n",
    )
    .unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = src.to_str().unwrap();
    assert_eq!(cerag(&home, &[], &["index", repo]).0, 0);
    let env = [
        ("CERAG_RECORD", bundle.as_path()),
        ("CERAG_EXPLAIN_DIR", explain.as_path()),
    ];
    for args in [
        vec!["search", "handle_request", "--repo", repo, "--mode", "symbol"],
        vec!["search", "request", "--repo", repo],
        vec![
            "search",
            "zzzz_nothing_matches",
            "--repo",
            repo,
            "--mode",
            "literal",
        ],
        vec!["open", "pkg/server.py", "--repo", repo],
        vec!["outline", "pkg/server.py", "--repo", repo],
    ] {
        // A search with no results exits 1; anything above is an error.
        let (code, _, err) = cerag(&home, &env, &args);
        assert!(code <= 1, "{args:?}: {err}");
    }
    assert_eq!(
        cerag(&home, &[], &["debug", "metrics", bundle.to_str().unwrap()]).0,
        0
    );
    let merged: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(bundle.join("metrics.json")).unwrap()).unwrap();
    let h = &merged["histograms"];
    for op in ["search.symbol", "search.lexical", "open", "outline"] {
        assert!(
            h[format!("objective.duration_ms{{op={op}}}")]["count"].as_u64() >= Some(1),
            "{op}: {h}"
        );
    }
    assert_eq!(
        merged["counters"]["tool.empty{tool=search}"], 1,
        "the literal search found nothing"
    );

    // Objective status from the bundle. Verdicts depend on the machine and build (each CLI call is a
    // cold process), so this checks what was counted; exit 1 means some objective was missed.
    let (code, out, err) = cerag(&home, &[], &["observe", "slo", bundle.to_str().unwrap()]);
    assert!(code <= 1, "{out}{err}");
    for (line, events) in [
        ("search.symbol.p95", "1"),
        ("search.lexical.p95", "2"),
        ("open.p95", "1"),
        ("outline.p95", "1"),
    ] {
        let row = out
            .lines()
            .find(|l| l.starts_with(line))
            .unwrap_or_else(|| panic!("{line}: {out}"));
        let cols: Vec<&str> = row.split_whitespace().collect();
        assert_eq!(cols[4], events, "{row}");
        assert!(matches!(cols[5], "met" | "missed"), "{row}");
    }
    let avail = out.lines().find(|l| l.starts_with("read.availability")).unwrap();
    assert!(avail.ends_with("met"), "no server errors: {avail}");
    assert!(
        out.lines()
            .any(|l| l.starts_with("impact.p95") && l.ends_with("no data"))
    );

    // Decision records were kept in the explanation store and are found by trace.
    let decisions = std::fs::read_to_string(bundle.join("decisions.jsonl")).unwrap();
    let first: serde_json::Value = serde_json::from_str(decisions.lines().next().unwrap()).unwrap();
    let trace = first["trace_id"]
        .as_str()
        .expect("decision records carry a trace");
    let (code, out, _) = cerag(
        &home,
        &[],
        &["observe", "explain", trace, "--dir", explain.to_str().unwrap()],
    );
    assert_eq!(code, 0);
    assert!(out.lines().count() >= 1 && out.contains(trace), "{out}");
    assert_eq!(
        cerag(
            &home,
            &[],
            &["observe", "explain", "0000", "--dir", explain.to_str().unwrap()]
        )
        .0,
        1
    );

    // The checked-in rules and dashboards are what `observe rules` writes.
    let generated = tmp.path().join("gen");
    assert_eq!(
        cerag(
            &home,
            &[],
            &["observe", "rules", "--out", generated.to_str().unwrap()]
        )
        .0,
        0
    );
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/observability");
    for f in [
        "prometheus/cerag-rules.yaml",
        "grafana/cerag-objectives.json",
        "grafana/cerag-operations.json",
    ] {
        assert_eq!(
            std::fs::read_to_string(generated.join(f)).unwrap(),
            std::fs::read_to_string(repo_root.join(f)).unwrap(),
            "{f}"
        );
    }
}

#[test]
fn a_running_process_serves_its_metrics() {
    let tmp = tempfile::tempdir().unwrap();
    // A port chosen by the OS for a moment, then given to the process.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut child = Command::new(env!("CARGO_BIN_EXE_cerag"))
        .args(["mcp"])
        .env("CERAG_HOME", tmp.path())
        .env("CERAG_NO_DAEMON", "1")
        .env("CERAG_METRICS_LISTEN", format!("127.0.0.1:{port}"))
        .current_dir(tmp.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut body = String::new();
    for _ in 0..100 {
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            write!(s, "GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            s.read_to_string(&mut body).unwrap();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(body.starts_with("HTTP/1.1 200"), "{body}");
}

#[test]
fn showback_budgets_and_reconciliation_from_a_ledger() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger = tmp.path().join("ledger");
    std::fs::create_dir_all(&ledger).unwrap();
    // 2026-11-10: three tasks for acme, one unpriced sandbox run for globex.
    let t = 1_794_268_800u64;
    let line = |ts: u64,
                tenant: &str,
                repo: &str,
                class: &str,
                task: &str,
                kind: &str,
                units: f64,
                price: &str,
                per: Option<f64>| {
        serde_json::json!({
            "ts": ts, "kind": kind, "units": units,
            "price": {"id": price, "usd_per_unit": per},
            "attribution": {"tenant": tenant, "repo": repo, "task_class": class, "task_id": task},
            "usd": per.map(|p| p * units),
        })
        .to_string()
    };
    let mut f = std::fs::File::create(ledger.join("1-1.jsonl")).unwrap();
    for l in [
        line(
            t,
            "acme",
            "shop",
            "T1",
            "a",
            "model_input_tokens",
            2e6,
            "anthropic/m/in",
            Some(3e-6),
        ),
        line(
            t + 60,
            "acme",
            "shop",
            "T1",
            "b",
            "model_output_tokens",
            1e5,
            "anthropic/m/out",
            Some(15e-6),
        ),
        line(
            t + 120,
            "acme",
            "web",
            "T2",
            "c",
            "model_input_tokens",
            4e6,
            "anthropic/m/in",
            Some(3e-6),
        ),
        line(
            t + 180,
            "globex",
            "x",
            "T6",
            "d",
            "sandbox_seconds",
            600.0,
            "sandbox/cpu",
            None,
        ),
    ] {
        writeln!(f, "{l}").unwrap();
    }
    let home = tmp.path().join("home");
    let l = ledger.to_str().unwrap();
    let (code, out, err) = cerag(
        &home,
        &[],
        &["cost", "showback", "--ledger", l, "--month", "2026-11"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("## acme") && out.contains("Total: $19.50"), "{out}");
    assert!(out.contains("| T1 | $7.50 | 2 | $3.7500 |"), "{out}");
    assert!(out.contains("≥ $0.00 (1 unpriced)"), "{out}");
    let (_, csv, _) = cerag(
        &home,
        &[],
        &[
            "cost", "showback", "--ledger", l, "--month", "2026-11", "--format", "csv",
        ],
    );
    assert!(
        csv.contains("2026-11,acme,web,T2,model_input_tokens,4000000,12.000000,0"),
        "{csv}"
    );

    let budgets = tmp.path().join("budgets.toml");
    std::fs::write(
        &budgets,
        "[tenants.acme]\nmonthly_usd = 25.0\n[tenants.acme.repos]\nweb = 10.0\n",
    )
    .unwrap();
    let (code, out, _) = cerag(
        &home,
        &[],
        &[
            "cost",
            "budgets",
            "--ledger",
            l,
            "--budgets",
            budgets.to_str().unwrap(),
            "--at",
            &(t + 3600).to_string(),
        ],
    );
    assert_eq!(code, 1, "web's budget is spent: {out}");
    let alerts: serde_json::Value = serde_json::from_str(&out).unwrap();
    let web = alerts
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["repo"] == "web")
        .unwrap();
    assert_eq!(web["reached"], 1.0);
    let tenant = alerts
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["repo"].is_null())
        .unwrap();
    assert_eq!(tenant["reached"], 0.5, "$19.50 of $25");

    let invoice = tmp.path().join("invoice.csv");
    std::fs::write(
        &invoice,
        "provider,prefix,month,usd\nAnthropic,anthropic/,2026-11,19.60\n",
    )
    .unwrap();
    let inv = invoice.to_str().unwrap();
    let (code, out, _) = cerag(
        &home,
        &[],
        &["cost", "reconcile", "--ledger", l, "--invoice", inv],
    );
    assert_eq!(
        code, 0,
        "19.50 metered against 19.60 invoiced is within 2%: {out}"
    );
    let (code, _, _) = cerag(
        &home,
        &[],
        &[
            "cost",
            "reconcile",
            "--ledger",
            l,
            "--invoice",
            inv,
            "--tolerance",
            "0.1",
            "--absolute",
            "0.01",
        ],
    );
    assert_eq!(code, 1, "but not within 0.1%");
}
