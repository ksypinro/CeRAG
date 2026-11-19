//! A local server speaking the providers' protocols, for contract tests and the egress check. It records
//! every request it receives (the stand-in for the egress proxy), answers embeddings with vectors
//! derived from each input's text, returns data out of order where the protocol has indexes (so
//! clients must reorder), and answers `429` to any input containing `RATE_LIMIT`.

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

/// One request received.
#[derive(Debug, Clone, PartialEq)]
pub struct Recorded {
    /// Path.
    pub path: String,
    /// Headers, lower-cased names.
    pub headers: Vec<(String, String)>,
    /// Body.
    pub body: String,
}

/// A running mock.
#[derive(Debug, Clone)]
pub struct MockProvider {
    /// `http://127.0.0.1:PORT`.
    pub url: String,
    /// What it received.
    pub requests: Arc<Mutex<Vec<Recorded>>>,
    /// Dimensions of its vectors.
    pub dims: usize,
}

/// The vector the mock returns for a text: deterministic, unit length.
pub fn mock_vector(text: &str, dims: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(dims);
    let mut h = blake3::Hasher::new();
    h.update(text.as_bytes());
    let mut r = h.finalize_xof();
    for _ in 0..dims {
        let mut b = [0u8; 2];
        r.fill(&mut b);
        out.push(f32::from(u16::from_le_bytes(b)) / 65535.0 - 0.5);
    }
    crate::normalise(&mut out);
    out
}

fn texts(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

impl MockProvider {
    /// Starts a mock on a free local port.
    pub fn start(dims: usize) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let requests: Arc<Mutex<Vec<Recorded>>> = Arc::default();
        let rec = requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let rec = rec.clone();
                std::thread::spawn(move || serve(stream, rec, dims));
            }
        });
        Self { url, requests, dims }
    }

    /// Requests received so far.
    pub fn count(&self) -> usize {
        self.requests.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Everything received, concatenated (to look for content that must not have left).
    pub fn all_bodies(&self) -> String {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|r| r.body.clone())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn serve(mut s: std::net::TcpStream, rec: Arc<Mutex<Vec<Recorded>>>, dims: usize) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let (head_end, len) = loop {
        let n = match s.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..i]).to_string();
            let len = head
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())?
                })
                .unwrap_or(0);
            break (i + 4, len);
        }
    };
    while buf.len() < head_end + len {
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let body = String::from_utf8_lossy(&buf[head_end..]).to_string();
    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
    let headers: Vec<(String, String)> = head
        .lines()
        .skip(1)
        .filter_map(|l| {
            l.split_once(':')
                .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        })
        .collect();
    rec.lock().unwrap_or_else(|e| e.into_inner()).push(Recorded {
        path: path.clone(),
        headers,
        body: body.clone(),
    });
    let req: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let (status, resp) = if body.contains("RATE_LIMIT") {
        (429, json!({"error": "slow down"}))
    } else {
        respond(&path, &req, dims)
    };
    let text = resp.to_string();
    let reason = match status {
        200 => "OK",
        429 => "Too Many Requests",
        _ => "Not Found",
    };
    let _ = write!(
        s,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
}

fn respond(path: &str, req: &Value, dims: usize) -> (u16, Value) {
    let tokens = |ts: &[String]| ts.iter().map(|t| t.len().div_ceil(4)).sum::<usize>();
    match path {
        // OpenAI and Voyage: indexed data, returned in reverse order.
        "/v1/embeddings" => {
            let input = texts(&req["input"]);
            let d = req["dimensions"]
                .as_u64()
                .or(req["output_dimension"].as_u64())
                .map_or(dims, |d| d as usize);
            let mut data: Vec<Value> = input
                .iter()
                .enumerate()
                .map(|(i, t)| json!({"index": i, "embedding": mock_vector(t, d)}))
                .collect();
            data.reverse();
            let n = tokens(&input);
            (
                200,
                json!({"data": data, "usage": {"prompt_tokens": n, "total_tokens": n}}),
            )
        }
        "/v1/rerank" => {
            let q = req["query"].as_str().unwrap_or_default().to_string();
            let docs = texts(&req["documents"]);
            let mut data: Vec<Value> = docs
                .iter()
                .enumerate()
                .map(|(i, d)| json!({"index": i, "relevance_score": overlap(&q, d)}))
                .collect();
            data.reverse();
            // Voyage reads `data`; OpenRouter (Cohere's shape) reads `results`.
            (
                200,
                json!({"data": data, "results": data, "usage": {"total_tokens": 10}}),
            )
        }
        "/v1/chat/completions" => (
            200,
            json!({"choices": [{"message": {"content": "done", "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "search", "arguments": "{\"query\":\"x\"}"}}]}, "finish_reason": "tool_calls"}],
                "usage": {"prompt_tokens": 120, "completion_tokens": 8, "prompt_tokens_details": {"cached_tokens": 100}}}),
        ),
        "/v1/messages" => (
            200,
            json!({"content": [{"type": "text", "text": "done"}, {"type": "tool_use", "id": "c1", "name": "search",
                "input": {"query": "x"}}], "stop_reason": "tool_use",
                "usage": {"input_tokens": 20, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 0, "output_tokens": 8}}),
        ),
        // text-embeddings-inference: a plain list of vectors.
        "/embed" => {
            let input = texts(&req["inputs"]);
            (
                200,
                json!(input.iter().map(|t| mock_vector(t, dims)).collect::<Vec<_>>()),
            )
        }
        "/rerank" => {
            let q = req["query"].as_str().unwrap_or_default().to_string();
            let docs = texts(&req["texts"]);
            (
                200,
                json!(
                    docs.iter()
                        .enumerate()
                        .rev()
                        .map(|(i, d)| json!({"index": i, "score": overlap(&q, d)}))
                        .collect::<Vec<_>>()
                ),
            )
        }
        _ => (404, json!({"error": "no such path"})),
    }
}

/// Word overlap, as a stand-in relevance score.
fn overlap(q: &str, d: &str) -> f64 {
    let words: std::collections::BTreeSet<&str> = q.split_whitespace().collect();
    d.split_whitespace().filter(|w| words.contains(w)).count() as f64
}
