//! Counters and histograms for the flight recorder (NFR-041, BP-57).
//!
//! A metric is a name plus labels, written `name{key=value,…}` with labels in the order given. Values
//! are identifiers, counts, sizes and durations only. A snapshot is plain JSON, and snapshots from
//! several processes merge by addition ([`merge`]). Gauges (current values: queue depth, memory) are
//! kept beside counters and histograms (BP-27).
//!
//! Every latency objective's threshold is a bucket bound, so "requests within the objective" is an
//! exact count ([`within`]), and [`prometheus`] writes a snapshot in the Prometheus text format.

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Upper bounds of histogram buckets. The last bucket is unbounded.
/// They include every threshold of `requirement.md` Section 19.1 and NFR-093 (BP-27).
/// 120 and 900 are the freshness thresholds, in seconds (INC-050).
pub const BUCKETS: [f64; 26] = [
    0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 20.0, 50.0, 80.0, 100.0, 120.0, 150.0, 200.0, 300.0, 400.0, 500.0, 800.0,
    900.0, 1000.0, 1500.0, 2000.0, 3000.0, 5000.0, 10000.0, 50000.0, 120000.0,
];

#[derive(Debug, Clone, PartialEq)]
struct Histogram {
    count: u64,
    sum: f64,
    min: f64,
    max: f64,
    buckets: [u64; BUCKETS.len() + 1],
}

impl Default for Histogram {
    fn default() -> Self {
        Self {
            count: 0,
            sum: 0.0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            buckets: [0; BUCKETS.len() + 1],
        }
    }
}

impl Histogram {
    fn observe(&mut self, v: f64) {
        self.count += 1;
        self.sum += v;
        self.min = self.min.min(v);
        self.max = self.max.max(v);
        let i = BUCKETS.iter().position(|b| v <= *b).unwrap_or(BUCKETS.len());
        self.buckets[i] += 1;
    }

    fn to_json(&self) -> Value {
        json!({
            "count": self.count, "sum": self.sum, "min": self.min, "max": self.max,
            "buckets": self.buckets.to_vec(),
        })
    }
}

/// A metrics registry.
#[derive(Debug, Default)]
pub struct Metrics {
    counters: Mutex<BTreeMap<String, u64>>,
    histograms: Mutex<BTreeMap<String, Histogram>>,
    gauges: Mutex<BTreeMap<String, f64>>,
}

fn key(name: &str, labels: &[(&str, &str)]) -> String {
    if labels.is_empty() {
        return name.to_string();
    }
    let l: Vec<String> = labels.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{name}{{{}}}", l.join(","))
}

impl Metrics {
    /// Adds `n` to a counter.
    pub fn count(&self, name: &str, labels: &[(&str, &str)], n: u64) {
        *self
            .counters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key(name, labels))
            .or_default() += n;
    }

    /// Adds an observation to a histogram.
    pub fn observe(&self, name: &str, labels: &[(&str, &str)], value: f64) {
        self.histograms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key(name, labels))
            .or_default()
            .observe(value);
    }

    /// Sets a gauge.
    pub fn set(&self, name: &str, labels: &[(&str, &str)], value: f64) {
        self.gauges
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key(name, labels), value);
    }

    /// The current value of a gauge.
    pub fn gauge(&self, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
        self.gauges
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key(name, labels))
            .copied()
    }

    /// The current value of a counter.
    pub fn counter(&self, name: &str, labels: &[(&str, &str)]) -> u64 {
        self.counters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key(name, labels))
            .copied()
            .unwrap_or(0)
    }

    /// Everything recorded so far: `{"bucket_bounds": […], "counters": {…}, "histograms": {…}}`.
    pub fn snapshot(&self) -> Value {
        let counters: Map<String, Value> = self
            .counters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        let histograms: Map<String, Value> = self
            .histograms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, h)| (k.clone(), h.to_json()))
            .collect();
        let gauges: Map<String, Value> = self
            .gauges
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        json!({ "bucket_bounds": BUCKETS.to_vec(), "counters": counters, "histograms": histograms,
            "gauges": gauges })
    }
}

/// The index in [`BUCKETS`] of the bucket holding values up to `bound`: the smallest bound at or above
/// it. Used to read snapshots written with other bounds.
fn bucket_for(bound: f64) -> usize {
    BUCKETS.iter().position(|b| *b >= bound).unwrap_or(BUCKETS.len())
}

/// Merges snapshots from several processes: counters and bucket counts add, minima and maxima combine.
pub fn merge(snapshots: &[Value]) -> Value {
    let mut counters: BTreeMap<String, u64> = BTreeMap::new();
    let mut histograms: BTreeMap<String, Histogram> = BTreeMap::new();
    let mut gauges: BTreeMap<String, f64> = BTreeMap::new();
    for s in snapshots {
        // Gauges from several processes add (queue depth across workers); per-process gauges carry
        // a label that keeps them apart.
        if let Some(g) = s["gauges"].as_object() {
            for (k, v) in g {
                *gauges.entry(k.clone()).or_default() += v.as_f64().unwrap_or(0.0);
            }
        }
        // Snapshots written with other bucket bounds are mapped onto these (each old bucket to the
        // smallest bound at or above its own; the open bucket stays open).
        let bounds: Vec<f64> = s["bucket_bounds"]
            .as_array()
            .map(|b| b.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_else(|| BUCKETS.to_vec());
        if let Some(c) = s["counters"].as_object() {
            for (k, v) in c {
                *counters.entry(k.clone()).or_default() += v.as_u64().unwrap_or(0);
            }
        }
        if let Some(hs) = s["histograms"].as_object() {
            for (k, v) in hs {
                let h = histograms.entry(k.clone()).or_default();
                h.count += v["count"].as_u64().unwrap_or(0);
                h.sum += v["sum"].as_f64().unwrap_or(0.0);
                h.min = h.min.min(v["min"].as_f64().unwrap_or(f64::INFINITY));
                h.max = h.max.max(v["max"].as_f64().unwrap_or(f64::NEG_INFINITY));
                if let Some(b) = v["buckets"].as_array() {
                    for (i, n) in b.iter().enumerate() {
                        let j = bounds.get(i).map_or(BUCKETS.len(), |bound| bucket_for(*bound));
                        h.buckets[j] += n.as_u64().unwrap_or(0);
                    }
                }
            }
        }
    }
    json!({
        "bucket_bounds": BUCKETS.to_vec(),
        "counters": counters,
        "histograms": histograms.iter().map(|(k, h)| (k.clone(), h.to_json())).collect::<Map<String, Value>>(),
        "gauges": gauges,
    })
}

/// How many observations of a histogram in a snapshot are at most `threshold`, which must be a bucket
/// bound (every objective's threshold is), and how many there are in all.
pub fn within(histogram: &Value, threshold: f64) -> Option<(u64, u64)> {
    let i = BUCKETS.iter().position(|b| (*b - threshold).abs() < 1e-9)?;
    let count = histogram["count"].as_u64().unwrap_or(0);
    let good = histogram["buckets"]
        .as_array()?
        .iter()
        .take(i + 1)
        .map(|n| n.as_u64().unwrap_or(0))
        .sum();
    Some((good, count))
}

/// Splits `name{a=b,c=d}` into the name and its labels.
pub fn parse_key(k: &str) -> (&str, Vec<(&str, &str)>) {
    match k.split_once('{') {
        None => (k, Vec::new()),
        Some((name, rest)) => (
            name,
            rest.trim_end_matches('}')
                .split(',')
                .filter_map(|kv| kv.split_once('='))
                .collect(),
        ),
    }
}

fn prom_name(name: &str) -> String {
    let mut out = String::from("cerag_");
    out.extend(
        name.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }),
    );
    out
}

fn prom_labels(labels: &[(&str, &str)], extra: Option<(&str, String)>) -> String {
    let mut parts: Vec<String> = labels
        .iter()
        .map(|(k, v)| format!("{k}=\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect();
    if let Some((k, v)) = extra {
        parts.push(format!("{k}=\"{v}\""));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("{{{}}}", parts.join(","))
    }
}

/// A snapshot in the Prometheus text exposition format: `cerag_<name>_total` for counters,
/// `cerag_<name>` for gauges, and `_bucket`, `_sum`, `_count` series for histograms, with cumulative
/// `le` buckets. Dots in names become underscores.
pub fn prometheus(snapshot: &Value) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let mut typed = std::collections::BTreeSet::new();
    let mut header = |out: &mut String, name: &str, kind: &str| {
        if typed.insert(name.to_string()) {
            let _ = writeln!(out, "# TYPE {name} {kind}");
        }
    };
    if let Some(c) = snapshot["counters"].as_object() {
        for (k, v) in c {
            let (name, labels) = parse_key(k);
            let n = format!("{}_total", prom_name(name));
            header(&mut out, &n, "counter");
            let _ = writeln!(
                out,
                "{n}{} {}",
                prom_labels(&labels, None),
                v.as_u64().unwrap_or(0)
            );
        }
    }
    if let Some(g) = snapshot["gauges"].as_object() {
        for (k, v) in g {
            let (name, labels) = parse_key(k);
            let n = prom_name(name);
            header(&mut out, &n, "gauge");
            let _ = writeln!(
                out,
                "{n}{} {}",
                prom_labels(&labels, None),
                v.as_f64().unwrap_or(0.0)
            );
        }
    }
    if let Some(hs) = snapshot["histograms"].as_object() {
        for (k, h) in hs {
            let (name, labels) = parse_key(k);
            let n = prom_name(name);
            header(&mut out, &n, "histogram");
            let mut cum = 0;
            let buckets = h["buckets"].as_array().cloned().unwrap_or_default();
            for (i, b) in buckets.iter().enumerate() {
                cum += b.as_u64().unwrap_or(0);
                let le = BUCKETS.get(i).map_or("+Inf".to_string(), |b| b.to_string());
                let _ = writeln!(out, "{n}_bucket{} {cum}", prom_labels(&labels, Some(("le", le))));
            }
            let _ = writeln!(
                out,
                "{n}_sum{} {}",
                prom_labels(&labels, None),
                h["sum"].as_f64().unwrap_or(0.0)
            );
            let _ = writeln!(
                out,
                "{n}_count{} {}",
                prom_labels(&labels, None),
                h["count"].as_u64().unwrap_or(0)
            );
        }
    }
    out
}

/// An estimate of a quantile (0 to 1) from a histogram in a snapshot: the upper bound of the bucket
/// that holds it, kept within the observed minimum and maximum.
pub fn quantile(histogram: &Value, q: f64) -> Option<f64> {
    let count = histogram["count"].as_u64()?;
    if count == 0 {
        return None;
    }
    let target = (q * count as f64).ceil().max(1.0) as u64;
    let (min, max) = (histogram["min"].as_f64()?, histogram["max"].as_f64()?);
    let mut seen = 0;
    for (i, n) in histogram["buckets"].as_array()?.iter().enumerate() {
        seen += n.as_u64().unwrap_or(0);
        if seen >= target {
            return Some(BUCKETS.get(i).copied().unwrap_or(max).clamp(min, max));
        }
    }
    Some(max)
}

/// The process's metrics in the Prometheus text format.
pub fn exposition() -> String {
    prometheus(&crate::recorder::global().metrics.snapshot())
}

/// Serves `GET /metrics` on `addr` from a thread: the scrape endpoint of any long-running process
/// (`CERAG_METRICS_LISTEN`, BP-27). Anything else gets 404. Metrics hold identifiers and numbers only,
/// so the endpoint carries no content; bind it to an internal address.
pub fn serve(addr: &str) -> std::io::Result<std::net::SocketAddr> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind(addr)?;
    let bound = listener.local_addr()?;
    std::thread::Builder::new()
        .name("cerag-metrics".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                // Read until the request line is complete (it may arrive in pieces).
                let mut got = Vec::new();
                let mut buf = [0u8; 1024];
                while !got.windows(2).any(|w| w == b"\r\n") && got.len() < 8192 {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => got.extend_from_slice(&buf[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&got);
                let (status, body) = if head.starts_with("GET /metrics ") || head.starts_with("GET /metrics?") {
                    ("200 OK", exposition())
                } else {
                    ("404 Not Found", String::new())
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: text/plain; version=0.0.4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        })?;
    Ok(bound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_observes_and_merges() {
        let a = Metrics::default();
        a.count("tool.calls", &[("tool", "search"), ("status", "ok")], 2);
        a.observe("tool.duration_ms", &[("tool", "search")], 3.0);
        a.observe("tool.duration_ms", &[("tool", "search")], 40.0);
        let b = Metrics::default();
        b.count("tool.calls", &[("tool", "search"), ("status", "ok")], 1);
        b.observe("tool.duration_ms", &[("tool", "search")], 700.0);

        assert_eq!(
            a.counter("tool.calls", &[("tool", "search"), ("status", "ok")]),
            2
        );
        let m = merge(&[a.snapshot(), b.snapshot()]);
        assert_eq!(m["counters"]["tool.calls{tool=search,status=ok}"], 3);
        let h = &m["histograms"]["tool.duration_ms{tool=search}"];
        assert_eq!(h["count"], 3);
        assert_eq!(h["min"], 3.0);
        assert_eq!(h["max"], 700.0);
        assert_eq!(quantile(h, 0.5), Some(50.0));
        assert_eq!(quantile(h, 0.95), Some(700.0));
        assert_eq!(within(h, 300.0), Some((2, 3)));
        assert_eq!(within(h, 299.0), None, "only bucket bounds");
    }

    #[test]
    fn gauges_and_old_bucket_bounds_merge() {
        let a = Metrics::default();
        a.set("pipeline.queue_depth", &[], 12.0);
        assert_eq!(a.gauge("pipeline.queue_depth", &[]), Some(12.0));
        // A snapshot from before BP-27: 15 buckets, 300 ms fell in the 500 bucket.
        let old = json!({
            "bucket_bounds": [0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 50000.0],
            "counters": {}, "histograms": {"tool.duration_ms{tool=open}": {
                "count": 2, "sum": 310.0, "min": 10.0, "max": 300.0,
                "buckets": [0,0,0,0,1,0,0,0,0,1,0,0,0,0,0,0]}},
        });
        let m = merge(&[a.snapshot(), old]);
        assert_eq!(m["gauges"]["pipeline.queue_depth"], 12.0);
        let h = &m["histograms"]["tool.duration_ms{tool=open}"];
        assert_eq!(within(h, 10.0), Some((1, 2)));
        assert_eq!(within(h, 500.0), Some((2, 2)));
    }

    #[test]
    fn prometheus_exposition() {
        let a = Metrics::default();
        a.count("tool.calls", &[("tool", "search"), ("status", "ok")], 3);
        a.set("index.lag_seconds_now", &[("layer", "lexical")], 4.0);
        a.observe("tool.duration_ms", &[("tool", "search")], 12.0);
        let text = prometheus(&a.snapshot());
        assert!(text.contains("# TYPE cerag_tool_calls_total counter"), "{text}");
        assert!(text.contains("cerag_tool_calls_total{tool=\"search\",status=\"ok\"} 3"));
        assert!(text.contains("cerag_index_lag_seconds_now{layer=\"lexical\"} 4"));
        assert!(text.contains("cerag_tool_duration_ms_bucket{tool=\"search\",le=\"10\"} 0"));
        assert!(text.contains("cerag_tool_duration_ms_bucket{tool=\"search\",le=\"15\"} 1"));
        assert!(text.contains("cerag_tool_duration_ms_bucket{tool=\"search\",le=\"+Inf\"} 1"));
        assert!(text.contains("cerag_tool_duration_ms_count{tool=\"search\"} 1"));
    }

    #[test]
    fn the_scrape_endpoint_serves_the_exposition() {
        use std::io::{Read, Write};
        crate::recorder::count("scrape.test", &[], 1);
        let addr = serve("127.0.0.1:0").unwrap();
        let get = |path: &str| {
            let mut s = std::net::TcpStream::connect(addr).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        let ok = get("/metrics");
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        assert!(ok.contains("cerag_scrape_test_total 1"), "{ok}");
        assert!(get("/other").starts_with("HTTP/1.1 404"));
    }
}
