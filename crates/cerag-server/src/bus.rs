//! The event bus the pipeline runs on (BP-23, INC-002): streams that deduplicate by message ID,
//! durable pull consumers, acknowledgement, delayed retries and redelivery after a timeout.
//!
//! Two implementations behave the same way:
//! - [`MemoryBus`]: one process (local mode and tests);
//! - [`crate::jetstream::JetStream`]: NATS JetStream, for servers.
//!
//! Delivery is at least once. A message not acknowledged within `ack_wait` is delivered again; after
//! `max_deliver` attempts it is dropped (and counted). Handlers are idempotent, keyed by repository
//! and commit or by delivery ID, so redelivery and reordering are harmless.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// A bus failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusError(pub String);

impl std::fmt::Display for BusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "event bus: {}", self.0)
    }
}

impl std::error::Error for BusError {}

/// A stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamSpec {
    /// Name (`CERAG_EVENTS`).
    pub name: String,
    /// Subjects it captures (NATS wildcards: `*` one token, `>` the rest).
    pub subjects: Vec<String>,
    /// Messages with an ID already seen within this window are dropped as duplicates.
    pub duplicate_window: Duration,
    /// Messages older than this are discarded.
    pub max_age: Duration,
    /// Work-queue retention: a message is removed once acknowledged.
    pub work_queue: bool,
}

/// A durable pull consumer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumerSpec {
    /// Stream.
    pub stream: String,
    /// Durable name.
    pub durable: String,
    /// Subject filter.
    pub filter: String,
    /// Redeliver if not acknowledged within this.
    pub ack_wait: Duration,
    /// Drop after this many delivery attempts.
    pub max_deliver: u32,
}

/// What publishing did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Published {
    /// Stream sequence number.
    pub seq: u64,
    /// The ID was seen within the duplicate window; nothing was stored.
    pub duplicate: bool,
}

/// How a delivery is acknowledged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AckToken {
    /// [`MemoryBus`]: stream, consumer and sequence.
    Memory(String, String, u64),
    /// JetStream: the reply subject.
    Reply(String),
}

/// One delivered message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivered {
    /// Subject.
    pub subject: String,
    /// Payload.
    pub data: Vec<u8>,
    /// Delivery attempt, from 1.
    pub attempt: u32,
    /// Stream sequence.
    pub seq: u64,
    /// Acknowledgement handle.
    pub token: AckToken,
}

/// An event bus.
pub trait Bus: Send + Sync {
    /// Creates the stream, or checks it matches.
    fn ensure_stream(&self, spec: &StreamSpec) -> Result<(), BusError>;
    /// Creates the consumer, or checks it matches.
    fn ensure_consumer(&self, spec: &ConsumerSpec) -> Result<(), BusError>;
    /// Publishes with a deduplication ID.
    fn publish(&self, subject: &str, id: &str, data: &[u8]) -> Result<Published, BusError>;
    /// Up to `max` messages for a consumer, waiting up to `wait` for the first.
    fn fetch(
        &self,
        stream: &str,
        durable: &str,
        max: usize,
        wait: Duration,
    ) -> Result<Vec<Delivered>, BusError>;
    /// Done: never deliver again.
    fn ack(&self, d: &Delivered) -> Result<(), BusError>;
    /// Not now: deliver again after `delay`.
    fn nak(&self, d: &Delivered, delay: Duration) -> Result<(), BusError>;
    /// Give up on this message: never deliver again, and do not count it as handled.
    fn term(&self, d: &Delivered) -> Result<(), BusError>;
    /// Messages held by a stream, when the bus can tell (backpressure, BP-26).
    fn depth(&self, stream: &str) -> Result<Option<u64>, BusError> {
        let _ = stream;
        Ok(None)
    }
}

/// Whether a NATS subject matches a pattern with `*` (one token) and `>` (one or more tokens).
pub fn subject_matches(pattern: &str, subject: &str) -> bool {
    let mut p = pattern.split('.');
    let mut s = subject.split('.');
    loop {
        match (p.next(), s.next()) {
            (Some(">"), Some(_)) => return true,
            (Some("*"), Some(_)) => {}
            (Some(a), Some(b)) if a == b => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

struct Msg {
    subject: String,
    data: Vec<u8>,
    at: Instant,
}

struct Stream {
    spec: StreamSpec,
    msgs: BTreeMap<u64, Msg>,
    next_seq: u64,
    seen: HashMap<String, (u64, Instant)>,
}

struct Consumer {
    spec: ConsumerSpec,
    /// Next stream sequence not yet delivered.
    cursor: u64,
    /// Delivered, not acknowledged: sequence → (redeliver at, attempts so far).
    pending: BTreeMap<u64, (Instant, u32)>,
}

#[derive(Default)]
struct State {
    streams: BTreeMap<String, Stream>,
    consumers: BTreeMap<(String, String), Consumer>,
    dropped: u64,
}

/// An in-process bus.
#[derive(Default)]
pub struct MemoryBus {
    state: Mutex<State>,
    wake: Condvar,
}

impl std::fmt::Debug for MemoryBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryBus").finish()
    }
}

impl MemoryBus {
    /// An empty bus.
    pub fn new() -> Self {
        Self::default()
    }

    /// Messages dropped after `max_deliver` attempts.
    pub fn dropped(&self) -> u64 {
        self.lock().dropped
    }

    /// Messages a stream holds.
    pub fn len(&self, stream: &str) -> usize {
        self.lock().streams.get(stream).map(|s| s.msgs.len()).unwrap_or(0)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn expire(st: &mut State, now: Instant) {
        for s in st.streams.values_mut() {
            let max_age = s.spec.max_age;
            s.msgs.retain(|_, m| now.duration_since(m.at) <= max_age);
            let window = s.spec.duplicate_window;
            s.seen.retain(|_, (_, t)| now.duration_since(*t) <= window);
        }
    }

    /// Ready deliveries for a consumer, marking them pending.
    fn take(
        st: &mut State,
        stream: &str,
        durable: &str,
        max: usize,
        now: Instant,
    ) -> Result<Vec<Delivered>, BusError> {
        Self::expire(st, now);
        let key = (stream.to_string(), durable.to_string());
        let State {
            streams,
            consumers,
            dropped,
        } = st;
        let s = streams
            .get_mut(stream)
            .ok_or_else(|| BusError(format!("no stream {stream}")))?;
        let c = consumers
            .get_mut(&key)
            .ok_or_else(|| BusError(format!("no consumer {stream}/{durable}")))?;
        let mut out = Vec::new();
        // Redeliveries first: pending messages whose time has come.
        let due: Vec<u64> = c
            .pending
            .iter()
            .filter(|(_, (at, _))| *at <= now)
            .map(|(seq, _)| *seq)
            .collect();
        for seq in due {
            if out.len() >= max {
                break;
            }
            let (_, attempts) = c.pending[&seq];
            let Some(m) = s.msgs.get(&seq) else {
                c.pending.remove(&seq);
                continue;
            };
            if attempts >= c.spec.max_deliver {
                c.pending.remove(&seq);
                *dropped += 1;
                if s.spec.work_queue {
                    s.msgs.remove(&seq);
                }
                continue;
            }
            c.pending.insert(seq, (now + c.spec.ack_wait, attempts + 1));
            out.push(Delivered {
                subject: m.subject.clone(),
                data: m.data.clone(),
                attempt: attempts + 1,
                seq,
                token: AckToken::Memory(stream.into(), durable.into(), seq),
            });
        }
        // Then new messages.
        let new: Vec<u64> = s.msgs.range(c.cursor..).map(|(seq, _)| *seq).collect();
        for seq in new {
            if out.len() >= max {
                break;
            }
            c.cursor = seq + 1;
            let m = &s.msgs[&seq];
            if !subject_matches(&c.spec.filter, &m.subject) {
                continue;
            }
            c.pending.insert(seq, (now + c.spec.ack_wait, 1));
            out.push(Delivered {
                subject: m.subject.clone(),
                data: m.data.clone(),
                attempt: 1,
                seq,
                token: AckToken::Memory(stream.into(), durable.into(), seq),
            });
        }
        Ok(out)
    }

    fn settle(&self, d: &Delivered, f: impl FnOnce(&mut Stream, &mut Consumer, u64)) -> Result<(), BusError> {
        let AckToken::Memory(stream, durable, seq) = &d.token else {
            return Err(BusError("not a memory-bus delivery".into()));
        };
        let mut st = self.lock();
        let State {
            streams, consumers, ..
        } = &mut *st;
        let s = streams
            .get_mut(stream)
            .ok_or_else(|| BusError(format!("no stream {stream}")))?;
        let c = consumers
            .get_mut(&(stream.clone(), durable.clone()))
            .ok_or_else(|| BusError(format!("no consumer {stream}/{durable}")))?;
        f(s, c, *seq);
        drop(st);
        self.wake.notify_all();
        Ok(())
    }
}

impl Bus for MemoryBus {
    fn ensure_stream(&self, spec: &StreamSpec) -> Result<(), BusError> {
        let mut st = self.lock();
        match st.streams.get(&spec.name) {
            Some(s) if s.spec == *spec => Ok(()),
            Some(_) => Err(BusError(format!(
                "stream {} exists with another configuration",
                spec.name
            ))),
            None => {
                st.streams.insert(
                    spec.name.clone(),
                    Stream {
                        spec: spec.clone(),
                        msgs: BTreeMap::new(),
                        next_seq: 1,
                        seen: HashMap::new(),
                    },
                );
                Ok(())
            }
        }
    }

    fn ensure_consumer(&self, spec: &ConsumerSpec) -> Result<(), BusError> {
        let mut st = self.lock();
        if !st.streams.contains_key(&spec.stream) {
            return Err(BusError(format!("no stream {}", spec.stream)));
        }
        let key = (spec.stream.clone(), spec.durable.clone());
        match st.consumers.get(&key) {
            Some(c) if c.spec == *spec => Ok(()),
            Some(_) => Err(BusError(format!(
                "consumer {}/{} exists with another configuration",
                spec.stream, spec.durable
            ))),
            None => {
                st.consumers.insert(
                    key,
                    Consumer {
                        spec: spec.clone(),
                        cursor: 0,
                        pending: BTreeMap::new(),
                    },
                );
                Ok(())
            }
        }
    }

    fn publish(&self, subject: &str, id: &str, data: &[u8]) -> Result<Published, BusError> {
        let now = Instant::now();
        let mut st = self.lock();
        Self::expire(&mut st, now);
        let s = st
            .streams
            .values_mut()
            .find(|s| s.spec.subjects.iter().any(|p| subject_matches(p, subject)))
            .ok_or_else(|| BusError(format!("no stream captures {subject}")))?;
        if let Some((seq, _)) = s.seen.get(id) {
            return Ok(Published {
                seq: *seq,
                duplicate: true,
            });
        }
        let seq = s.next_seq;
        s.next_seq += 1;
        s.msgs.insert(
            seq,
            Msg {
                subject: subject.to_string(),
                data: data.to_vec(),
                at: now,
            },
        );
        s.seen.insert(id.to_string(), (seq, now));
        drop(st);
        self.wake.notify_all();
        Ok(Published {
            seq,
            duplicate: false,
        })
    }

    fn fetch(
        &self,
        stream: &str,
        durable: &str,
        max: usize,
        wait: Duration,
    ) -> Result<Vec<Delivered>, BusError> {
        let deadline = Instant::now() + wait;
        let mut st = self.lock();
        loop {
            let now = Instant::now();
            let out = Self::take(&mut st, stream, durable, max, now)?;
            if !out.is_empty() || now >= deadline {
                return Ok(out);
            }
            // Wake for new messages, or when the next pending message falls due.
            let next_due = st
                .consumers
                .get(&(stream.to_string(), durable.to_string()))
                .and_then(|c| c.pending.values().map(|(at, _)| *at).min());
            let until = next_due.map_or(deadline, |d| d.min(deadline));
            let timeout = until.saturating_duration_since(now).max(Duration::from_millis(1));
            st = self
                .wake
                .wait_timeout(st, timeout)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn ack(&self, d: &Delivered) -> Result<(), BusError> {
        self.settle(d, |s, c, seq| {
            c.pending.remove(&seq);
            if s.spec.work_queue {
                s.msgs.remove(&seq);
            }
        })
    }

    fn nak(&self, d: &Delivered, delay: Duration) -> Result<(), BusError> {
        self.settle(d, |_, c, seq| {
            if let Some(p) = c.pending.get_mut(&seq) {
                p.0 = Instant::now() + delay;
            }
        })
    }

    fn term(&self, d: &Delivered) -> Result<(), BusError> {
        self.settle(d, |s, c, seq| {
            c.pending.remove(&seq);
            if s.spec.work_queue {
                s.msgs.remove(&seq);
            }
        })
    }

    fn depth(&self, stream: &str) -> Result<Option<u64>, BusError> {
        Ok(Some(self.len(stream) as u64))
    }
}

/// One behaviour suite for every [`Bus`]: the in-process bus in unit tests, JetStream against a live
/// server (`crates/cerag-server/tests/bus.rs`). Each check uses its own stream named from `prefix`.
pub mod conformance {
    use super::*;

    fn setup(bus: &dyn Bus, name: &str, ack_wait: Duration, max_deliver: u32) {
        bus.ensure_stream(&StreamSpec {
            name: name.into(),
            subjects: vec![format!("{name}.>")],
            duplicate_window: Duration::from_secs(60),
            max_age: Duration::from_secs(3600),
            work_queue: true,
        })
        .unwrap();
        bus.ensure_consumer(&ConsumerSpec {
            stream: name.into(),
            durable: "c".into(),
            filter: format!("{name}.a.>"),
            ack_wait,
            max_deliver,
        })
        .unwrap();
        // Idempotent.
        bus.ensure_consumer(&ConsumerSpec {
            stream: name.into(),
            durable: "c".into(),
            filter: format!("{name}.a.>"),
            ack_wait,
            max_deliver,
        })
        .unwrap();
    }

    /// Duplicates within the window are dropped; consumers see only their subjects, in order.
    pub fn dedup_and_filters(bus: &dyn Bus, prefix: &str) {
        let s = format!("{prefix}DEDUP");
        setup(bus, &s, Duration::from_secs(30), 5);
        let p1 = bus.publish(&format!("{s}.a.x"), "m1", b"one").unwrap();
        assert!(!p1.duplicate);
        assert!(bus.publish(&format!("{s}.a.x"), "m1", b"one").unwrap().duplicate);
        bus.publish(&format!("{s}.b.x"), "m2", b"other subject").unwrap();
        bus.publish(&format!("{s}.a.y"), "m3", b"two").unwrap();
        let got = bus.fetch(&s, "c", 10, Duration::from_millis(500)).unwrap();
        let data: Vec<&[u8]> = got.iter().map(|d| d.data.as_slice()).collect();
        assert_eq!(data, [&b"one"[..], &b"two"[..]]);
        assert!(got.iter().all(|d| d.attempt == 1));
        for d in &got {
            bus.ack(d).unwrap();
        }
        assert!(
            bus.fetch(&s, "c", 10, Duration::from_millis(300))
                .unwrap()
                .is_empty()
        );
    }

    /// Unacknowledged messages are redelivered after `ack_wait` with a higher attempt, and dropped
    /// after `max_deliver`.
    pub fn redelivery(bus: &dyn Bus, prefix: &str) {
        let s = format!("{prefix}REDELIVER");
        setup(bus, &s, Duration::from_millis(400), 2);
        bus.publish(&format!("{s}.a.x"), "r1", b"r").unwrap();
        let first = bus.fetch(&s, "c", 1, Duration::from_millis(500)).unwrap();
        assert_eq!(first[0].attempt, 1);
        let second = bus.fetch(&s, "c", 1, Duration::from_secs(3)).unwrap();
        assert_eq!(second.len(), 1, "redelivered");
        assert_eq!(second[0].attempt, 2);
        assert!(
            bus.fetch(&s, "c", 1, Duration::from_millis(1200))
                .unwrap()
                .is_empty(),
            "dropped after max_deliver"
        );
    }

    /// A nak delays, an ack finishes, a term drops.
    pub fn nak_ack_term(bus: &dyn Bus, prefix: &str) {
        let s = format!("{prefix}SETTLE");
        setup(bus, &s, Duration::from_secs(30), 5);
        bus.publish(&format!("{s}.a.x"), "n1", b"n").unwrap();
        bus.publish(&format!("{s}.a.x"), "t1", b"t").unwrap();
        let got = bus.fetch(&s, "c", 2, Duration::from_millis(500)).unwrap();
        assert_eq!(got.len(), 2);
        bus.nak(&got[0], Duration::from_millis(300)).unwrap();
        bus.term(&got[1]).unwrap();
        let again = bus.fetch(&s, "c", 2, Duration::from_secs(2)).unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!((again[0].data.as_slice(), again[0].attempt), (&b"n"[..], 2));
        bus.ack(&again[0]).unwrap();
        assert!(
            bus.fetch(&s, "c", 2, Duration::from_millis(500))
                .unwrap()
                .is_empty()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_bus_conformance() {
        let b = MemoryBus::new();
        conformance::dedup_and_filters(&b, "T");
        conformance::redelivery(&b, "T");
        conformance::nak_ack_term(&b, "T");
    }

    fn bus() -> MemoryBus {
        let b = MemoryBus::new();
        b.ensure_stream(&StreamSpec {
            name: "W".into(),
            subjects: vec!["w.>".into()],
            duplicate_window: Duration::from_secs(60),
            max_age: Duration::from_secs(3600),
            work_queue: true,
        })
        .unwrap();
        b.ensure_consumer(&ConsumerSpec {
            stream: "W".into(),
            durable: "c".into(),
            filter: "w.a.*".into(),
            ack_wait: Duration::from_millis(50),
            max_deliver: 3,
        })
        .unwrap();
        b
    }

    #[test]
    fn subjects_match_with_wildcards() {
        assert!(subject_matches("a.*.c", "a.b.c"));
        assert!(subject_matches("a.>", "a.b.c"));
        assert!(!subject_matches("a.>", "a"));
        assert!(!subject_matches("a.*", "a.b.c"));
        assert!(subject_matches("a.b", "a.b"));
    }

    #[test]
    fn duplicates_are_dropped_within_the_window() {
        let b = bus();
        assert!(!b.publish("w.a.1", "id-1", b"x").unwrap().duplicate);
        assert!(b.publish("w.a.1", "id-1", b"x").unwrap().duplicate);
        assert_eq!(b.len("W"), 1);
        assert!(b.publish("nowhere", "id-2", b"x").is_err());
    }

    #[test]
    fn unacknowledged_messages_come_back_then_drop() {
        let b = bus();
        b.publish("w.a.1", "1", b"one").unwrap();
        b.publish("w.b.1", "2", b"filtered out").unwrap();
        let d = b.fetch("W", "c", 10, Duration::ZERO).unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].attempt, d[0].data.as_slice()), (1, &b"one"[..]));
        // Not acknowledged: redelivered after ack_wait, up to max_deliver.
        let d2 = b.fetch("W", "c", 10, Duration::from_secs(1)).unwrap();
        assert_eq!(d2[0].attempt, 2);
        let d3 = b.fetch("W", "c", 10, Duration::from_secs(1)).unwrap();
        assert_eq!(d3[0].attempt, 3);
        assert!(
            b.fetch("W", "c", 10, Duration::from_millis(120))
                .unwrap()
                .is_empty()
        );
        assert_eq!(b.dropped(), 1);
    }

    #[test]
    fn acks_remove_and_naks_delay() {
        let b = bus();
        b.publish("w.a.1", "1", b"one").unwrap();
        let d = b.fetch("W", "c", 1, Duration::ZERO).unwrap().remove(0);
        b.nak(&d, Duration::from_millis(30)).unwrap();
        assert!(
            b.fetch("W", "c", 1, Duration::ZERO).unwrap().is_empty(),
            "delayed"
        );
        let d = b.fetch("W", "c", 1, Duration::from_secs(1)).unwrap().remove(0);
        assert_eq!(d.attempt, 2);
        b.ack(&d).unwrap();
        assert_eq!(b.len("W"), 0, "work queue: acknowledged messages are removed");
        assert!(
            b.fetch("W", "c", 1, Duration::from_millis(80))
                .unwrap()
                .is_empty()
        );
    }
}
