//! Request limits per identity and per tenant (SEC-052), and the counters behind scraping and
//! permission-anomaly alerts (SEC-073).

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Bucket {
    tokens: f64,
    at: Instant,
}

/// Token buckets keyed by name: `capacity` calls, refilled evenly over a minute.
#[derive(Default)]
pub struct Buckets {
    buckets: Mutex<HashMap<String, Bucket>>,
}

impl std::fmt::Debug for Buckets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Buckets")
    }
}

impl Buckets {
    /// Takes one token from `key`'s bucket. `Err` holds how long until one is available.
    pub fn take(&self, key: &str, per_minute: u32) -> Result<(), Duration> {
        if per_minute == 0 {
            return Err(Duration::from_secs(60));
        }
        let cap = f64::from(per_minute);
        let rate = cap / 60.0;
        let mut m = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 200_000 {
            m.retain(|_, b| b.at.elapsed() < Duration::from_secs(120));
        }
        let now = Instant::now();
        let b = m
            .entry(key.to_string())
            .or_insert(Bucket { tokens: cap, at: now });
        b.tokens = (b.tokens + now.duration_since(b.at).as_secs_f64() * rate).min(cap);
        b.at = now;
        if b.tokens >= 1.0 {
            b.tokens -= 1.0;
            Ok(())
        } else {
            Err(Duration::from_secs_f64((1.0 - b.tokens) / rate))
        }
    }
}

/// Counts events per key in the current minute; reports when a threshold is first crossed.
#[derive(Default)]
pub struct Window {
    counts: Mutex<HashMap<String, (Instant, u32)>>,
}

impl std::fmt::Debug for Window {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Window")
    }
}

impl Window {
    /// Counts one event for `key`; true exactly when the count reaches `threshold` this minute.
    pub fn hit(&self, key: &str, threshold: u32) -> bool {
        let mut m = self.counts.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 200_000 {
            m.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(60));
        }
        let e = m.entry(key.to_string()).or_insert((Instant::now(), 0));
        if e.0.elapsed() >= Duration::from_secs(60) {
            *e = (Instant::now(), 0);
        }
        e.1 += 1;
        e.1 == threshold
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_limit_and_refill() {
        let b = Buckets::default();
        for _ in 0..3 {
            b.take("a", 3).unwrap();
        }
        let wait = b.take("a", 3).unwrap_err();
        assert!(wait <= Duration::from_secs(20) && wait > Duration::ZERO);
        b.take("other", 3).unwrap();
        assert!(b.take("z", 0).is_err());
        let fast = Buckets::default();
        fast.take("x", 6_000).unwrap();
        for _ in 0..5_999 {
            fast.take("x", 6_000).unwrap();
        }
        assert!(fast.take("x", 6_000).is_err());
        std::thread::sleep(Duration::from_millis(30));
        fast.take("x", 6_000).unwrap();
    }

    #[test]
    fn windows_report_the_crossing_once() {
        let w = Window::default();
        let hits: Vec<bool> = (0..5).map(|_| w.hit("k", 3)).collect();
        assert_eq!(hits, [false, false, true, false, false]);
    }
}
