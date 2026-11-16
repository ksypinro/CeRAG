//! NATS JetStream as the pipeline's [`Bus`] (BP-23): a small synchronous client of the NATS protocol.
//!
//! - **Connections** are pooled; each operation borrows one, so a long fetch does not block publishers.
//! - **Publishing** sends `HPUB` with a `Nats-Msg-Id` header, so the stream drops duplicates within its
//!   window, and waits for the stream's acknowledgement.
//! - **Fetching** asks a durable pull consumer for a batch (`$JS.API.CONSUMER.MSG.NEXT`) with an
//!   expiry, and reads until the batch is full or the server reports a timeout (408) or no messages
//!   (404), so no answer arrives later on a reused inbox.
//! - **Acknowledgement** publishes `+ACK`, `-NAK {"delay": …}` or `+TERM` to the message's reply
//!   subject, whose tokens also carry the delivery count.
//!
//! The connection is plain TCP to a NATS server inside the deployment's network; TLS to NATS is not
//! implemented yet.

use crate::bus::{AckToken, Bus, BusError, ConsumerSpec, Delivered, Published, StreamSpec};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

fn be(e: impl std::fmt::Display) -> BusError {
    BusError(e.to_string())
}

/// A message read from the server.
#[derive(Debug)]
struct Incoming {
    subject: String,
    reply: Option<String>,
    /// Status code from the header line (`NATS/1.0 404 No Messages`).
    status: Option<u16>,
    data: Vec<u8>,
}

struct Conn {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    inbox: String,
}

static NEXT_CONN: AtomicU64 = AtomicU64::new(0);

impl Conn {
    fn open(addr: &str) -> Result<Self, BusError> {
        let stream = TcpStream::connect(addr).map_err(|e| BusError(format!("connect {addr}: {e}")))?;
        stream.set_nodelay(true).map_err(be)?;
        let mut c = Conn {
            reader: BufReader::new(stream.try_clone().map_err(be)?),
            writer: stream,
            inbox: format!(
                "_INBOX.cerag{}x{}",
                std::process::id(),
                NEXT_CONN.fetch_add(1, Ordering::Relaxed)
            ),
        };
        let mut line = String::new();
        c.reader.read_line(&mut line).map_err(be)?;
        if !line.starts_with("INFO ") {
            return Err(BusError(format!("unexpected greeting: {}", line.trim())));
        }
        let connect = json!({
            "verbose": false, "pedantic": false, "headers": true, "no_responders": true,
            "protocol": 1, "name": "cerag", "lang": "rust", "version": env!("CARGO_PKG_VERSION"),
        });
        let sub = format!("SUB {}.> 1\r\n", c.inbox);
        c.writer
            .write_all(format!("CONNECT {connect}\r\n{sub}PING\r\n").as_bytes())
            .map_err(be)?;
        loop {
            match c.read(Instant::now() + Duration::from_secs(10))? {
                Some(m) if m.subject == "\u{0}PONG" => return Ok(c),
                Some(_) => {}
                None => return Err(BusError("no PONG from the server".into())),
            }
        }
    }

    fn line(&mut self, deadline: Instant) -> Result<Option<String>, BusError> {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        self.reader.get_ref().set_read_timeout(Some(left)).map_err(be)?;
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Err(BusError("connection closed".into())),
            Ok(_) => Ok(Some(line.trim_end_matches(['\r', '\n']).to_string())),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(be(e)),
        }
    }

    fn body(&mut self, n: usize) -> Result<Vec<u8>, BusError> {
        self.reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(30)))
            .map_err(be)?;
        let mut b = vec![0u8; n + 2];
        self.reader.read_exact(&mut b).map_err(be)?;
        b.truncate(n);
        Ok(b)
    }

    /// The next message, answering pings; `None` at the deadline. A `PONG` comes back as a message
    /// with the subject `"\0PONG"`.
    fn read(&mut self, deadline: Instant) -> Result<Option<Incoming>, BusError> {
        loop {
            let Some(line) = self.line(deadline)? else {
                return Ok(None);
            };
            let mut parts = line.split_whitespace();
            match parts.next() {
                Some("PING") => self.writer.write_all(b"PONG\r\n").map_err(be)?,
                Some("PONG") => {
                    return Ok(Some(Incoming {
                        subject: "\u{0}PONG".into(),
                        reply: None,
                        status: None,
                        data: Vec::new(),
                    }));
                }
                Some("+OK") | Some("INFO") => {}
                Some("-ERR") => return Err(BusError(format!("server error: {line}"))),
                Some("MSG") => {
                    let p: Vec<&str> = parts.collect();
                    let (subject, reply, n) = match p.as_slice() {
                        [s, _sid, n] => (*s, None, *n),
                        [s, _sid, r, n] => (*s, Some(r.to_string()), *n),
                        _ => return Err(BusError(format!("bad MSG line: {line}"))),
                    };
                    let n: usize = n.parse().map_err(be)?;
                    let subject = subject.to_string();
                    let data = self.body(n)?;
                    return Ok(Some(Incoming {
                        subject,
                        reply,
                        status: None,
                        data,
                    }));
                }
                Some("HMSG") => {
                    let p: Vec<&str> = parts.collect();
                    let (subject, reply, h, n) = match p.as_slice() {
                        [s, _sid, h, n] => (*s, None, *h, *n),
                        [s, _sid, r, h, n] => (*s, Some(r.to_string()), *h, *n),
                        _ => return Err(BusError(format!("bad HMSG line: {line}"))),
                    };
                    let (h, n): (usize, usize) = (h.parse().map_err(be)?, n.parse().map_err(be)?);
                    let subject = subject.to_string();
                    let all = self.body(n)?;
                    let headers = String::from_utf8_lossy(&all[..h.min(all.len())]).into_owned();
                    let status = headers
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .and_then(|c| c.parse().ok());
                    return Ok(Some(Incoming {
                        subject,
                        reply,
                        status,
                        data: all[h.min(all.len())..].to_vec(),
                    }));
                }
                _ => return Err(BusError(format!("unexpected line: {line}"))),
            }
        }
    }

    fn publish(
        &mut self,
        subject: &str,
        reply: Option<&str>,
        headers: &[(&str, &str)],
        data: &[u8],
    ) -> Result<(), BusError> {
        let r = reply.map(|r| format!(" {r}")).unwrap_or_default();
        let mut out = Vec::with_capacity(data.len() + 128);
        if headers.is_empty() {
            out.extend(format!("PUB {subject}{r} {}\r\n", data.len()).as_bytes());
        } else {
            let mut h = String::from("NATS/1.0\r\n");
            for (k, v) in headers {
                h.push_str(&format!("{k}: {v}\r\n"));
            }
            h.push_str("\r\n");
            out.extend(format!("HPUB {subject}{r} {} {}\r\n", h.len(), h.len() + data.len()).as_bytes());
            out.extend(h.as_bytes());
        }
        out.extend(data);
        out.extend(b"\r\n");
        self.writer.write_all(&out).map_err(be)
    }

    /// Request and reply on this connection's inbox.
    fn request(
        &mut self,
        subject: &str,
        headers: &[(&str, &str)],
        data: &[u8],
        timeout: Duration,
    ) -> Result<Incoming, BusError> {
        let reply = format!("{}.r{}", self.inbox, NEXT_CONN.fetch_add(1, Ordering::Relaxed));
        self.publish(subject, Some(&reply), headers, data)?;
        let deadline = Instant::now() + timeout;
        loop {
            match self.read(deadline)? {
                Some(m) if m.subject == reply => {
                    if m.status == Some(503) {
                        return Err(BusError(format!(
                            "no responders for {subject} (is JetStream enabled?)"
                        )));
                    }
                    return Ok(m);
                }
                Some(_) => {}
                None => return Err(BusError(format!("no reply to {subject} within {timeout:?}"))),
            }
        }
    }
}

/// A JetStream bus.
pub struct JetStream {
    addr: String,
    pool: Mutex<Vec<Conn>>,
}

impl std::fmt::Debug for JetStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JetStream").field("addr", &self.addr).finish()
    }
}

fn nanos(d: Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

fn api_error(v: &Value) -> Option<(u64, String)> {
    let e = v.get("error")?;
    Some((
        e["err_code"].as_u64().unwrap_or(0),
        e["description"].as_str().unwrap_or("").to_string(),
    ))
}

/// Stream, consumer, delivery count and stream sequence from a `$JS.ACK` reply subject (v1: 9 tokens;
/// v2, with domain and account: 12).
fn ack_info(reply: &str) -> (&str, &str, u32, u64) {
    let t: Vec<&str> = reply.split('.').collect();
    let (stream, consumer, delivered, sseq) = match t.len() {
        9 => (t[2], t[3], t[4], t[5]),
        n if n >= 11 => (t[4], t[5], t[6], t[7]),
        _ => ("", "", "1", "0"),
    };
    (
        stream,
        consumer,
        delivered.parse().unwrap_or(1),
        sseq.parse().unwrap_or(0),
    )
}

impl JetStream {
    /// Connects to `host:port` (checks the server answers).
    pub fn connect(addr: &str) -> Result<Self, BusError> {
        let addr = addr.trim_start_matches("nats://").to_string();
        let c = Conn::open(&addr)?;
        Ok(Self {
            addr,
            pool: Mutex::new(vec![c]),
        })
    }

    fn with<T>(&self, f: impl FnOnce(&mut Conn) -> Result<T, BusError>) -> Result<T, BusError> {
        let taken = self.pool.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let mut c = match taken {
            Some(c) => c,
            None => Conn::open(&self.addr)?,
        };
        let r = f(&mut c);
        // A connection that failed is dropped rather than reused.
        if r.is_ok() {
            self.pool.lock().unwrap_or_else(|e| e.into_inner()).push(c);
        }
        r
    }

    fn api(&self, subject: &str, body: &Value) -> Result<Value, BusError> {
        self.with(|c| {
            let m = c.request(subject, &[], body.to_string().as_bytes(), Duration::from_secs(10))?;
            serde_json::from_slice(&m.data).map_err(|e| BusError(format!("{subject}: bad JSON: {e}")))
        })
    }

    /// Deletes a stream (tests and teardown).
    pub fn delete_stream(&self, name: &str) -> Result<(), BusError> {
        let v = self.api(&format!("$JS.API.STREAM.DELETE.{name}"), &json!({}))?;
        match api_error(&v) {
            None | Some((10059, _)) => Ok(()),
            Some((_, e)) => Err(BusError(e)),
        }
    }

    fn reply_of(d: &Delivered) -> Result<&str, BusError> {
        match &d.token {
            AckToken::Reply(r) => Ok(r),
            _ => Err(BusError("not a JetStream delivery".into())),
        }
    }

    fn settle(&self, d: &Delivered, body: &[u8]) -> Result<(), BusError> {
        let reply = Self::reply_of(d)?.to_string();
        self.with(|c| c.publish(&reply, None, &[], body))
    }
}

impl Bus for JetStream {
    fn ensure_stream(&self, spec: &StreamSpec) -> Result<(), BusError> {
        let config = json!({
            "name": spec.name,
            "subjects": spec.subjects,
            "retention": if spec.work_queue { "workqueue" } else { "limits" },
            "storage": "file",
            "discard": "old",
            "num_replicas": 1,
            "duplicate_window": nanos(spec.duplicate_window),
            "max_age": nanos(spec.max_age),
        });
        let v = self.api(&format!("$JS.API.STREAM.CREATE.{}", spec.name), &config)?;
        match api_error(&v) {
            None => Ok(()),
            // Exists with another configuration: update it.
            Some((10058, _)) => {
                let v = self.api(&format!("$JS.API.STREAM.UPDATE.{}", spec.name), &config)?;
                api_error(&v).map_or(Ok(()), |(_, e)| Err(BusError(e)))
            }
            Some((_, e)) => Err(BusError(e)),
        }
    }

    fn ensure_consumer(&self, spec: &ConsumerSpec) -> Result<(), BusError> {
        let body = json!({
            "stream_name": spec.stream,
            "config": {
                "durable_name": spec.durable,
                "name": spec.durable,
                "ack_policy": "explicit",
                "ack_wait": nanos(spec.ack_wait),
                "max_deliver": spec.max_deliver,
                "filter_subject": spec.filter,
                "deliver_policy": "all",
                "max_ack_pending": 1000,
            }
        });
        let v = self.api(
            &format!("$JS.API.CONSUMER.CREATE.{}.{}", spec.stream, spec.durable),
            &body,
        )?;
        api_error(&v).map_or(Ok(()), |(_, e)| Err(BusError(e)))
    }

    fn publish(&self, subject: &str, id: &str, data: &[u8]) -> Result<Published, BusError> {
        self.with(|c| {
            let m = c.request(subject, &[("Nats-Msg-Id", id)], data, Duration::from_secs(10))?;
            let v: Value =
                serde_json::from_slice(&m.data).map_err(|e| BusError(format!("bad publish ack: {e}")))?;
            if let Some((_, e)) = api_error(&v) {
                return Err(BusError(e));
            }
            Ok(Published {
                seq: v["seq"].as_u64().unwrap_or(0),
                duplicate: v["duplicate"].as_bool().unwrap_or(false),
            })
        })
    }

    fn fetch(
        &self,
        stream: &str,
        durable: &str,
        max: usize,
        wait: Duration,
    ) -> Result<Vec<Delivered>, BusError> {
        // The server wants an expiry of at least a millisecond; a zero wait asks without waiting.
        let body = if wait.is_zero() {
            json!({"batch": max, "no_wait": true})
        } else {
            json!({"batch": max, "expires": nanos(wait)})
        };
        self.with(|c| {
            let reply = format!("{}.f{}", c.inbox, NEXT_CONN.fetch_add(1, Ordering::Relaxed));
            c.publish(
                &format!("$JS.API.CONSUMER.MSG.NEXT.{stream}.{durable}"),
                Some(&reply),
                &[],
                body.to_string().as_bytes(),
            )?;
            let deadline = Instant::now() + wait + Duration::from_secs(5);
            let mut out = Vec::new();
            while out.len() < max {
                let Some(m) = c.read(deadline)? else {
                    break;
                };
                if m.subject != reply && !m.reply.as_deref().is_some_and(|r| r.starts_with("$JS.ACK.")) {
                    continue;
                }
                match m.status {
                    // No messages, request timeout, or the batch's expiry: the request is finished.
                    Some(404) | Some(408) | Some(409) => break,
                    // Flow control or idle heartbeat.
                    Some(100) => continue,
                    _ => {}
                }
                let Some(r) = m.reply else { continue };
                let (s, d, attempt, seq) = ack_info(&r);
                // A late answer to an earlier request on this connection: leave it to redelivery.
                if (s, d) != (stream, durable) {
                    continue;
                }
                out.push(Delivered {
                    subject: m.subject,
                    data: m.data,
                    attempt,
                    seq,
                    token: AckToken::Reply(r),
                });
            }
            Ok(out)
        })
    }

    fn ack(&self, d: &Delivered) -> Result<(), BusError> {
        self.settle(d, b"+ACK")
    }

    fn nak(&self, d: &Delivered, delay: Duration) -> Result<(), BusError> {
        self.settle(d, format!("-NAK {}", json!({"delay": nanos(delay)})).as_bytes())
    }

    fn term(&self, d: &Delivered) -> Result<(), BusError> {
        self.settle(d, b"+TERM")
    }

    fn depth(&self, stream: &str) -> Result<Option<u64>, BusError> {
        let v = self.api(&format!("$JS.API.STREAM.INFO.{stream}"), &json!({}))?;
        if let Some((_, e)) = api_error(&v) {
            return Err(BusError(e));
        }
        Ok(v["state"]["messages"].as_u64())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ack_subjects_carry_the_delivery_count() {
        assert_eq!(
            ack_info("$JS.ACK.W.c.3.17.12.1700000000000000000.0"),
            ("W", "c", 3, 17)
        );
        assert_eq!(
            ack_info("$JS.ACK.dom.ACCHASH.W.c.2.9.5.1700000000000000000.0.tok"),
            ("W", "c", 2, 9)
        );
        assert_eq!(ack_info("bogus"), ("", "", 1, 0));
    }
}
