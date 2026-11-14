//! Counters and histograms for the flight recorder (NFR-041, BP-57).
//!
//! A metric is a name plus labels, written `name{key=value,…}` with labels in the order given. Values
//! are identifiers, counts, sizes and durations only. A snapshot is plain JSON, and snapshots from
//! several processes merge by addition ([`merge`]).

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// Upper bounds of histogram buckets. The last bucket is unbounded.
pub const BUCKETS: [f64; 15] = [
    0.5, 1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 50000.0,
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
        json!({ "bucket_bounds": BUCKETS.to_vec(), "counters": counters, "histograms": histograms })
    }
}

/// Merges snapshots from several processes: counters and bucket counts add, minima and maxima combine.
pub fn merge(snapshots: &[Value]) -> Value {
    let mut counters: BTreeMap<String, u64> = BTreeMap::new();
    let mut histograms: BTreeMap<String, Histogram> = BTreeMap::new();
    for s in snapshots {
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
                    for (i, n) in b.iter().enumerate().take(h.buckets.len()) {
                        h.buckets[i] += n.as_u64().unwrap_or(0);
                    }
                }
            }
        }
    }
    json!({
        "bucket_bounds": BUCKETS.to_vec(),
        "counters": counters,
        "histograms": histograms.iter().map(|(k, h)| (k.clone(), h.to_json())).collect::<Map<String, Value>>(),
    })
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
    }
}
