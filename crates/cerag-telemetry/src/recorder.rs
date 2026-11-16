//! The flight recorder (BP-57): structured events, metrics, decision records and cassettes.
//!
//! Every tool call goes through [`begin`] and [`CallGuard::finish`]. Between the two, the code that
//! serves the call reports stage timings with [`stage`] and explanations with [`decide`]. What happens
//! to them depends on the recorder's mode:
//!
//! - **Bundle mode** (`CERAG_RECORD=<dir>`, or [`Recorder::set_dir`]): everything is appended to a run
//!   bundle on disk. See `docs/recorder.md` for the layout.
//! - **Ring mode** (the default): the most recent events and decisions are kept in memory, and are
//!   written out by [`Recorder::dump_ring`], on request or when a call fails with an internal error.
//!
//! Logs and spans never carry content (NFR-042). The bundle is the trace store: it holds queries,
//! paths and tool results, and tool results reach it only after `ContentView` redaction, because the
//! recorder stores the envelope the agent was given and nothing else.

use crate::metrics::Metrics;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Version of the event, decision and cassette record shapes.
pub const SCHEMA_VERSION: u32 = 1;

/// Events and decisions kept in memory in ring mode.
const RING_CAPACITY: usize = 4096;

/// Decision records kept per call. More are counted in `decisions_dropped`.
pub const MAX_DECISIONS_PER_CALL: usize = 64;

/// Minimum time between metrics snapshots written during a run.
const METRICS_FLUSH_INTERVAL: Duration = Duration::from_secs(1);

/// Minimum time between automatic ring dumps after internal errors.
const ERROR_DUMP_INTERVAL: Duration = Duration::from_secs(60);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Serialises a value with object keys sorted at every level, so equal requests hash equally.
pub fn canonical(value: &Value) -> String {
    fn sorted(v: &Value) -> Value {
        match v {
            Value::Object(o) => {
                let mut keys: Vec<&String> = o.keys().collect();
                keys.sort();
                let mut out = Map::new();
                for k in keys {
                    out.insert(k.clone(), sorted(&o[k]));
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    sorted(value).to_string()
}

/// The cassette key of a tool request: a hash of the tool name and its canonical arguments. Null
/// arguments and absent arguments hash equally.
pub fn request_hash(tool: &str, args: &Value) -> String {
    let args = match args {
        Value::Null => json!({}),
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        other => other.clone(),
    };
    let mut h = blake3::Hasher::new();
    h.update(tool.as_bytes());
    h.update(b"\n");
    h.update(canonical(&args).as_bytes());
    h.finalize().to_hex()[..32].to_string()
}

#[derive(Debug, Clone)]
struct Line {
    file: &'static str,
    json: String,
}

/// The recorder. One per process: [`global`].
#[derive(Debug)]
pub struct Recorder {
    dir: Mutex<Option<PathBuf>>,
    error_dump_dir: Mutex<Option<PathBuf>>,
    last_error_dump: Mutex<Option<Instant>>,
    ring: Mutex<VecDeque<Line>>,
    seq: AtomicU64,
    enabled: AtomicBool,
    tag: Mutex<Option<String>>,
    process: Mutex<Value>,
    announced: Mutex<Option<PathBuf>>,
    files: Mutex<BTreeMap<PathBuf, std::fs::File>>,
    cassette_seen: Mutex<BTreeSet<PathBuf>>,
    last_metrics_flush: Mutex<Option<Instant>>,
    /// Counters and histograms.
    pub metrics: Metrics,
}

/// The process-wide recorder. Its bundle directory comes from `CERAG_RECORD` and its tag from
/// `CERAG_RECORD_TAG`, both read once. `CERAG_RECORD=off` turns the recorder off, ring included.
pub fn global() -> &'static Recorder {
    static GLOBAL: OnceLock<Recorder> = OnceLock::new();
    GLOBAL.get_or_init(|| {
        let var = std::env::var_os("CERAG_RECORD").filter(|d| !d.is_empty());
        let off = var.as_deref() == Some(std::ffi::OsStr::new("off"));
        let tag = std::env::var("CERAG_RECORD_TAG").ok().filter(|t| !t.is_empty());
        let recorder = Recorder::new(var.filter(|_| !off).map(PathBuf::from), tag);
        recorder.set_enabled(!off);
        recorder
    })
}

impl Recorder {
    /// A recorder writing to `dir`, or keeping a ring when `dir` is `None`.
    pub fn new(dir: Option<PathBuf>, tag: Option<String>) -> Self {
        Self {
            dir: Mutex::new(dir),
            error_dump_dir: Mutex::new(None),
            last_error_dump: Mutex::new(None),
            ring: Mutex::new(VecDeque::new()),
            seq: AtomicU64::new(0),
            enabled: AtomicBool::new(true),
            tag: Mutex::new(tag),
            process: Mutex::new(json!({})),
            announced: Mutex::new(None),
            files: Mutex::new(BTreeMap::new()),
            cassette_seen: Mutex::new(BTreeSet::new()),
            last_metrics_flush: Mutex::new(None),
            metrics: Metrics::default(),
        }
    }

    /// The bundle directory, when recording to disk.
    pub fn dir(&self) -> Option<PathBuf> {
        lock(&self.dir).clone()
    }

    /// Turns the recorder on or off. Off, calls are neither timed nor kept, in a bundle or in the ring.
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::SeqCst);
    }

    /// Whether calls are recorded.
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// The number of records in the ring.
    pub fn ring_len(&self) -> usize {
        lock(&self.ring).len()
    }

    /// Starts or stops recording to a bundle directory.
    pub fn set_dir(&self, dir: Option<PathBuf>) {
        self.flush_metrics();
        lock(&self.files).clear();
        *lock(&self.dir) = dir;
    }

    /// Appends one line to a bundle file. The file stays open in append mode, and each record is one
    /// write, so records from several processes do not interleave.
    fn append(&self, path: &Path, line: &str) -> std::io::Result<()> {
        let mut files = lock(&self.files);
        if !files.contains_key(path) {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
            files.insert(path.to_path_buf(), f);
        }
        let f = files.get_mut(path).expect("just inserted");
        f.write_all(format!("{line}\n").as_bytes())
    }

    /// Labels every record from this process, for example with the task and seed of an evaluation run.
    pub fn set_tag(&self, tag: Option<String>) {
        *lock(&self.tag) = tag;
    }

    /// Where the ring is written when a call fails with an internal error. Off when unset.
    pub fn set_error_dump_dir(&self, dir: Option<PathBuf>) {
        *lock(&self.error_dump_dir) = dir;
    }

    /// Facts about this process for `processes.jsonl`: version, tool-manifest hash and so on.
    pub fn set_process_info(&self, info: Value) {
        *lock(&self.process) = info;
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::SeqCst)
    }

    fn base(&self, seq: u64) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("v".into(), json!(SCHEMA_VERSION));
        m.insert("ts_ms".into(), json!(now_ms()));
        m.insert("pid".into(), json!(std::process::id()));
        m.insert("seq".into(), json!(seq));
        if let Some(t) = lock(&self.tag).as_ref() {
            m.insert("tag".into(), json!(t));
        }
        m
    }

    /// Writes one record: to the bundle when one is set, and always to the ring.
    fn write(&self, file: &'static str, record: &Value) {
        let json = record.to_string();
        if let Some(dir) = self.dir() {
            self.announce(&dir);
            let _ = self.append(&dir.join(format!("{file}.jsonl")), &json);
        }
        let mut ring = lock(&self.ring);
        if ring.len() >= RING_CAPACITY {
            ring.pop_front();
        }
        ring.push_back(Line { file, json });
    }

    /// Adds this process to `processes.jsonl`, once per bundle directory.
    fn announce(&self, dir: &Path) {
        let mut announced = lock(&self.announced);
        if announced.as_deref() == Some(dir) {
            return;
        }
        *announced = Some(dir.to_path_buf());
        let _ = std::fs::create_dir_all(dir);
        let mut rec = self.base(0);
        rec.remove("seq");
        rec.insert("process".into(), lock(&self.process).clone());
        let _ = self.append(&dir.join("processes.jsonl"), &Value::Object(rec).to_string());
    }

    /// Records an event that is not a tool call, for example `generation_published`.
    pub fn event(&self, component: &str, name: &str, fields: Value) {
        let mut rec = self.base(self.next_seq());
        rec.insert("component".into(), json!(component));
        rec.insert("event".into(), json!(name));
        if let Some(t) = crate::context::current_trace_id() {
            rec.insert("trace_id".into(), json!(t));
        }
        if let Value::Object(o) = fields {
            rec.extend(o);
        }
        self.write("events", &Value::Object(rec));
    }

    /// Writes the metrics snapshot of this process into the bundle (`metrics/<pid>.json`). Call it
    /// before the process exits; during a run it is written at most once a second.
    pub fn flush_metrics(&self) {
        if let Some(dir) = self.dir() {
            *lock(&self.last_metrics_flush) = Some(Instant::now());
            let _ = write_atomic(
                &dir.join("metrics").join(format!("{}.json", std::process::id())),
                &self.metrics.snapshot().to_string(),
            );
        }
    }

    /// Writes the ring to `out` as a bundle: `events.jsonl`, `decisions.jsonl`, the metrics snapshot
    /// and `processes.jsonl`. Returns the number of records written.
    pub fn dump_ring(&self, out: &Path) -> std::io::Result<usize> {
        std::fs::create_dir_all(out)?;
        let lines: Vec<Line> = lock(&self.ring).iter().cloned().collect();
        for file in ["events", "decisions"] {
            let mut body = String::new();
            for l in lines.iter().filter(|l| l.file == file) {
                body.push_str(&l.json);
                body.push('\n');
            }
            std::fs::write(out.join(format!("{file}.jsonl")), body)?;
        }
        write_atomic(
            &out.join("metrics").join(format!("{}.json", std::process::id())),
            &self.metrics.snapshot().to_string(),
        )?;
        let mut rec = self.base(0);
        rec.remove("seq");
        rec.insert("process".into(), lock(&self.process).clone());
        rec.insert("source".into(), json!("ring"));
        std::fs::write(out.join("processes.jsonl"), format!("{}\n", Value::Object(rec)))?;
        Ok(lines.len())
    }

    /// After an internal error in ring mode: dumps the ring, at most once a minute.
    fn dump_after_error(&self) {
        if self.dir().is_some() {
            return;
        }
        let Some(base) = lock(&self.error_dump_dir).clone() else {
            return;
        };
        let mut last = lock(&self.last_error_dump);
        if last.is_some_and(|t| t.elapsed() < ERROR_DUMP_INTERVAL) {
            return;
        }
        *last = Some(Instant::now());
        drop(last);
        let _ = self.dump_ring(&base.join(format!("error-{}", now_ms())));
    }
}

fn write_atomic(path: &Path, body: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

struct Active {
    tool: String,
    args: Value,
    hash: String,
    seq: u64,
    started: Instant,
    stages: Vec<(&'static str, f64)>,
    decisions: Vec<(&'static str, Value)>,
    decisions_dropped: u32,
}

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

/// A tool call being recorded. Dropping it without [`CallGuard::finish`] discards the call.
#[must_use = "call finish, or the call is not recorded"]
pub struct CallGuard {
    owner: bool,
}

/// Starts recording a tool call on this thread. A call started while another is active on the same
/// thread is not recorded separately.
pub fn begin(tool: &str, args: &Value) -> CallGuard {
    if !global().enabled() {
        return CallGuard { owner: false };
    }
    let owner = ACTIVE.with(|a| {
        let mut a = a.borrow_mut();
        if a.is_some() {
            return false;
        }
        *a = Some(Active {
            tool: tool.to_string(),
            args: args.clone(),
            hash: request_hash(tool, args),
            seq: global().next_seq(),
            started: Instant::now(),
            stages: Vec::new(),
            decisions: Vec::new(),
            decisions_dropped: 0,
        });
        true
    });
    CallGuard { owner }
}

/// Runs `f` with decision records captured for this thread, whether or not recording is on, and
/// returns them: `explain` uses this to say why a result ranked where it did (TOOL-021). Tool calls
/// inside `f` add their decisions here instead of starting their own record.
pub fn capture<R>(f: impl FnOnce() -> R) -> (R, Vec<(&'static str, Value)>) {
    let previous = ACTIVE.with(|a| {
        a.borrow_mut().replace(Active {
            tool: "explain".into(),
            args: Value::Null,
            hash: String::new(),
            seq: 0,
            started: Instant::now(),
            stages: Vec::new(),
            decisions: Vec::new(),
            decisions_dropped: 0,
        })
    });
    let out = f();
    let captured = ACTIVE.with(|a| {
        let mut a = a.borrow_mut();
        let mine = a.take().map(|c| c.decisions).unwrap_or_default();
        *a = previous;
        mine
    });
    (out, captured)
}

/// Times one stage of the current call. Without a current call it only runs `f`.
pub fn stage<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    let start = Instant::now();
    let out = f();
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    ACTIVE.with(|a| {
        if let Some(a) = a.borrow_mut().as_mut() {
            a.stages.push((name, ms));
        }
    });
    out
}

/// Adds a decision record to the current call: why a route, a ranking or a cut came out as it did.
/// `data` runs only when a call is being recorded.
pub fn decide(kind: &'static str, data: impl FnOnce() -> Value) {
    ACTIVE.with(|a| {
        if let Some(a) = a.borrow_mut().as_mut() {
            if a.decisions.len() >= MAX_DECISIONS_PER_CALL {
                a.decisions_dropped += 1;
            } else {
                a.decisions.push((kind, data()));
            }
        }
    });
}

/// How a call ended.
#[derive(Debug, Default)]
pub struct Outcome {
    /// Whether the call succeeded.
    pub ok: bool,
    /// Error class for a failed call, for example `invalid_params` or `internal`.
    pub error_class: Option<String>,
    /// Trace ID reported to the caller.
    pub trace_id: Option<String>,
    /// Extra event fields: identifiers, counts and sizes only.
    pub fields: Value,
}

impl CallGuard {
    /// Ends the call: one event, its decision records, its metrics, and in bundle mode the cassette
    /// entry. `response` is the value given to the caller; it runs only in bundle mode.
    pub fn finish(mut self, outcome: Outcome, response: impl FnOnce() -> Value) {
        if !self.owner {
            return;
        }
        self.owner = false;
        let Some(call) = ACTIVE.with(|a| a.borrow_mut().take()) else {
            return;
        };
        let rec = global();
        let duration_ms = call.started.elapsed().as_secs_f64() * 1000.0;
        let status = if outcome.ok { "ok" } else { "error" };
        let trace_id = outcome.trace_id.or_else(crate::context::current_trace_id);

        let m = &rec.metrics;
        m.count("tool.calls", &[("tool", &call.tool), ("status", status)], 1);
        m.observe("tool.duration_ms", &[("tool", &call.tool)], duration_ms);
        for (name, ms) in &call.stages {
            m.observe("tool.stage_ms", &[("tool", &call.tool), ("stage", name)], *ms);
        }
        if let Some(class) = &outcome.error_class {
            m.count("tool.errors", &[("tool", &call.tool), ("class", class)], 1);
        }
        if call.decisions_dropped > 0 {
            m.count(
                "recorder.decisions_dropped",
                &[],
                u64::from(call.decisions_dropped),
            );
        }

        let mut event = rec.base(call.seq);
        event.insert("component".into(), json!("tools"));
        event.insert("event".into(), json!("tool_called"));
        event.insert("tool".into(), json!(call.tool));
        event.insert("request_hash".into(), json!(call.hash));
        event.insert("status".into(), json!(status));
        event.insert("error_class".into(), json!(outcome.error_class));
        event.insert("duration_ms".into(), json!(round3(duration_ms)));
        event.insert("trace_id".into(), json!(trace_id));
        event.insert("span_id".into(), json!(crate::context::current_span_id()));
        event.insert(
            "stages".into(),
            Value::Object(
                call.stages
                    .iter()
                    .map(|(n, ms)| (n.to_string(), json!(round3(*ms))))
                    .collect(),
            ),
        );
        event.insert("decisions".into(), json!(call.decisions.len()));
        event.insert("decisions_dropped".into(), json!(call.decisions_dropped));
        if let Value::Object(o) = outcome.fields {
            event.extend(o);
        }

        let dir = rec.dir();
        if let Some(dir) = &dir {
            let response = response();
            let body = response.to_string();
            event.insert("result_bytes".into(), json!(body.len()));
            let path = dir
                .join("cassette")
                .join("tools")
                .join(format!("{}.json", call.hash));
            if lock(&rec.cassette_seen).insert(path.clone()) && !path.exists() {
                let entry = json!({
                    "v": SCHEMA_VERSION, "tool": call.tool, "args": call.args,
                    "is_error": !outcome.ok, "response": response,
                });
                let _ = write_atomic(&path, &entry.to_string());
            }
            let mut index = rec.base(call.seq);
            index.insert("kind".into(), json!("tool"));
            index.insert("tool".into(), json!(call.tool));
            index.insert("hash".into(), json!(call.hash));
            index.insert("is_error".into(), json!(!outcome.ok));
            let _ = rec.append(
                &dir.join("cassette").join("index.jsonl"),
                &Value::Object(index).to_string(),
            );
        }
        rec.write("events", &Value::Object(event));
        for (kind, data) in call.decisions {
            let mut d = rec.base(call.seq);
            d.insert("tool".into(), json!(call.tool));
            d.insert("request_hash".into(), json!(call.hash));
            d.insert("trace_id".into(), json!(trace_id));
            d.insert("kind".into(), json!(kind));
            d.insert("data".into(), data);
            let d = Value::Object(d);
            // Kept for the configured period on servers (NFR-043).
            crate::explain::keep(&d);
            rec.write("decisions", &d);
        }
        if dir.is_some() {
            let due = lock(&rec.last_metrics_flush).is_none_or(|t| t.elapsed() >= METRICS_FLUSH_INTERVAL);
            if due {
                rec.flush_metrics();
            }
        }
        if outcome.error_class.as_deref() == Some("internal") {
            rec.dump_after_error();
        }
    }
}

impl Drop for CallGuard {
    fn drop(&mut self) {
        if self.owner {
            ACTIVE.with(|a| a.borrow_mut().take());
        }
    }
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Adds to a counter on the global recorder.
pub fn count(name: &str, labels: &[(&str, &str)], n: u64) {
    global().metrics.count(name, labels, n);
}

/// Adds an observation to a histogram on the global recorder.
pub fn observe(name: &str, labels: &[(&str, &str)], value: f64) {
    global().metrics.observe(name, labels, value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_hash_ignores_key_order_and_nulls() {
        let a = request_hash("search", &json!({"query": "x", "limit": 3}));
        let b = request_hash("search", &json!({"limit": 3, "query": "x", "cursor": null}));
        assert_eq!(a, b);
        assert_ne!(a, request_hash("symbol", &json!({"query": "x", "limit": 3})));
        assert_eq!(
            request_hash("tree", &Value::Null),
            request_hash("tree", &json!({}))
        );
    }

    #[test]
    fn ring_keeps_the_most_recent_records() {
        let r = Recorder::new(None, None);
        for i in 0..(RING_CAPACITY + 10) {
            r.write("events", &json!({ "i": i }));
        }
        let ring = lock(&r.ring);
        assert_eq!(ring.len(), RING_CAPACITY);
        assert_eq!(ring.front().unwrap().json, json!({"i": 10}).to_string());
    }
}
