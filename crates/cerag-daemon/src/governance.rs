//! Resource governance (NFR-004): low priority for indexing, back-off on battery, a memory cap.
//!
//! - **Priority.** The indexer runs as its own process and lowers itself before starting any thread:
//!   nice 10 everywhere. On macOS it also takes the background policy (`taskpolicy -b`), which throttles
//!   its disk I/O and keeps it on efficiency cores. On Linux it takes the idle I/O class (`ionice -c 3`)
//!   when available; otherwise the I/O priority follows nice. The query server keeps normal priority, so
//!   indexing never slows answers.
//! - **Battery.** On battery power the indexer updates an overlay at most every 10 seconds instead of
//!   after every batch.
//! - **Memory.** The cap defaults to 1.5 GB (`CERAG_DAEMON_MEMORY_MB`). Over it, the daemon drops its
//!   decoded caches and the indexer restarts after its current update.

use std::path::Path;
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::time::Duration;

/// The default memory cap: 1.5 GB (NFR-004).
pub const DEFAULT_MEMORY_MB: u64 = 1536;

/// Nice value of the indexer (Unix; on Windows it starts in the idle priority class).
pub const INDEXER_NICE: i32 = 10;

/// Minimum time between overlay updates on battery power.
pub const BATTERY_INTERVAL: Duration = Duration::from_secs(10);

/// The memory cap in bytes.
pub fn memory_cap() -> u64 {
    std::env::var("CERAG_DAEMON_MEMORY_MB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_MEMORY_MB)
        << 20
}

#[cfg(not(windows))]
fn quiet(cmd: &mut Command) -> bool {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Lowers this process to background priority. Call before starting threads (on Linux, nice is per
/// thread and inherited). Returns a description of what took effect.
#[cfg(not(windows))]
pub fn background() -> String {
    let mut applied = Vec::new();
    // `setpriority` with a positive value only lowers priority, which needs no privilege.
    let current = rustix::process::getpriority_process(None).unwrap_or(0);
    if current < INDEXER_NICE && rustix::process::setpriority_process(None, INDEXER_NICE).is_ok() {
        applied.push(format!("nice {INDEXER_NICE}"));
    } else if current >= INDEXER_NICE {
        applied.push(format!("nice {current}"));
    }
    let pid = std::process::id().to_string();
    if cfg!(target_os = "macos") {
        if Path::new("/usr/sbin/taskpolicy").exists()
            && quiet(Command::new("/usr/sbin/taskpolicy").args(["-b", "-p", &pid]))
        {
            applied.push("macOS background policy (throttled I/O)".into());
        }
    } else if quiet(Command::new("ionice").args(["-c", "3", "-p", &pid])) {
        applied.push("idle I/O class".into());
    } else {
        applied.push("I/O priority from nice".into());
    }
    if applied.is_empty() {
        "normal priority (could not lower it)".into()
    } else {
        applied.join(", ")
    }
}

/// Whether the machine runs on battery: `Some(false)` on mains or without a battery, `None` when
/// unknown.
#[cfg(not(windows))]
pub fn on_battery() -> Option<bool> {
    if cfg!(target_os = "macos") {
        let out = Command::new("/usr/bin/pmset")
            .args(["-g", "batt"])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        if text.contains("'Battery Power'") {
            Some(true)
        } else if text.contains("'AC Power'") || text.contains("'UPS Power'") {
            Some(false)
        } else {
            None
        }
    } else {
        linux_on_battery(Path::new("/sys/class/power_supply"))
    }
}

/// Reads Linux power supplies: on battery when a battery discharges and no mains supply is online.
pub fn linux_on_battery(dir: &Path) -> Option<bool> {
    let entries = std::fs::read_dir(dir).ok()?;
    let read = |p: &Path, f: &str| {
        std::fs::read_to_string(p.join(f))
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let (mut mains_online, mut discharging) = (false, false);
    for e in entries.flatten() {
        let p = e.path();
        match read(&p, "type").as_str() {
            "Mains" | "USB" => mains_online |= read(&p, "online") == "1",
            "Battery" => discharging |= read(&p, "status") == "Discharging",
            _ => {}
        }
    }
    Some(discharging && !mains_online)
}

/// Resident memory of a process, in bytes.
#[cfg(not(windows))]
pub fn rss_bytes(pid: u32) -> Option<u64> {
    if cfg!(target_os = "linux") {
        let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
        let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        return Some(pages * rustix::param::page_size() as u64);
    }
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let kb: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    Some(kb * 1024)
}

/// CPU time a process has used (user plus system).
#[cfg(not(windows))]
pub fn cpu_time(pid: u32) -> Option<Duration> {
    if cfg!(target_os = "linux") {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // Fields after the command name, which is in parentheses and may contain spaces.
        let rest = &stat[stat.rfind(')')? + 2..];
        let f: Vec<&str> = rest.split_whitespace().collect();
        let ticks: u64 = f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?;
        let hz = rustix::param::clock_ticks_per_second();
        return Some(Duration::from_millis(ticks * 1000 / hz.max(1)));
    }
    let out = Command::new("ps")
        .args(["-o", "time=", "-p", &pid.to_string()])
        .stderr(Stdio::null())
        .output()
        .ok()?;
    parse_ps_time(String::from_utf8_lossy(&out.stdout).trim())
}

/// Parses `ps` time: `[[DD-]HH:]MM:SS[.ss]`.
pub fn parse_ps_time(s: &str) -> Option<Duration> {
    let (days, rest) = match s.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, s),
    };
    let parts: Vec<&str> = rest.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [m, s] => (0.0, m.parse::<f64>().ok()?, s.parse::<f64>().ok()?),
        [h, m, s] => (
            h.parse::<f64>().ok()?,
            m.parse::<f64>().ok()?,
            s.parse::<f64>().ok()?,
        ),
        _ => return None,
    };
    Some(Duration::from_secs_f64(
        days as f64 * 86400.0 + h * 3600.0 + m * 60.0 + sec,
    ))
}

/// Native Windows (NFR-071, BP-55), through the system's own tools as on macOS (`ps`, `pmset`), so the
/// daemon keeps the workspace's ban on unsafe code. Not compiled or run on Windows in this repository's
/// checks (see the BP-55 open items).
#[cfg(windows)]
mod windows {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    /// The priority class [`crate::server`] starts the indexer in (`IDLE_PRIORITY_CLASS`): it runs
    /// when nothing else wants the CPU.
    pub const INDEXER_CREATION_FLAGS: u32 = 0x0000_0040;

    /// The indexer took its priority when the daemon started it ([`INDEXER_CREATION_FLAGS`]).
    pub fn background() -> String {
        "idle priority class (set when the daemon started the indexer)".into()
    }

    fn tasklist(pid: u32, verbose: bool) -> Option<Vec<String>> {
        let filter = format!("PID eq {pid}");
        let mut args = vec!["/FI", filter.as_str(), "/FO", "CSV", "/NH"];
        if verbose {
            args.push("/V");
        }
        let out = Command::new("tasklist")
            .args(&args)
            .stderr(Stdio::null())
            .output()
            .ok()?;
        let line = String::from_utf8_lossy(&out.stdout).lines().next()?.to_string();
        let fields: Vec<String> = line
            .trim()
            .trim_matches('"')
            .split("\",\"")
            .map(str::to_string)
            .collect();
        (fields.len() >= 5).then_some(fields)
    }

    /// The process's working set: `tasklist`'s "Mem Usage" (`12,345 K`).
    pub fn rss_bytes(pid: u32) -> Option<u64> {
        let f = tasklist(pid, false)?;
        let kb: u64 = f[4]
            .chars()
            .filter(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .ok()?;
        Some(kb * 1024)
    }

    /// User plus kernel time: `tasklist /V`'s "CPU Time" (`H:MM:SS`).
    pub fn cpu_time(pid: u32) -> Option<Duration> {
        let f = tasklist(pid, true)?;
        f.iter()
            .rev()
            .find_map(|v| super::parse_ps_time(v).filter(|_| v.matches(':').count() == 2))
    }

    /// On battery when `Win32_Battery` reports discharging (status 1); `Some(false)` without a battery.
    pub fn on_battery() -> Option<bool> {
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "(Get-CimInstance Win32_Battery | Select-Object -First 1).BatteryStatus",
            ])
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&out.stdout).trim() == "1")
    }
}

#[cfg(windows)]
pub use windows::{INDEXER_CREATION_FLAGS, background, cpu_time, on_battery, rss_bytes};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_times_parse() {
        assert_eq!(parse_ps_time("0:01.50"), Some(Duration::from_millis(1500)));
        assert_eq!(parse_ps_time("01:02:03"), Some(Duration::from_secs(3723)));
        assert_eq!(parse_ps_time("1-00:00:01"), Some(Duration::from_secs(86401)));
        assert_eq!(parse_ps_time("x"), None);
    }

    #[test]
    fn linux_power_supplies() {
        let t = tempfile::tempdir().unwrap();
        let supply = |name: &str, kv: &[(&str, &str)]| {
            let d = t.path().join(name);
            std::fs::create_dir(&d).unwrap();
            for (k, v) in kv {
                std::fs::write(d.join(k), format!("{v}\n")).unwrap();
            }
        };
        assert_eq!(linux_on_battery(t.path()), Some(false), "no supplies: a desktop");
        supply("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
        supply("AC", &[("type", "Mains"), ("online", "0")]);
        assert_eq!(linux_on_battery(t.path()), Some(true));
        std::fs::write(t.path().join("AC/online"), "1\n").unwrap();
        assert_eq!(linux_on_battery(t.path()), Some(false));
        assert_eq!(linux_on_battery(&t.path().join("missing")), None);
    }

    #[test]
    fn memory_and_cpu_of_this_process_are_readable() {
        let rss = rss_bytes(std::process::id()).unwrap();
        assert!(rss > 1 << 20 && rss < memory_cap() * 4, "{rss}");
        assert!(cpu_time(std::process::id()).is_some());
    }
}
