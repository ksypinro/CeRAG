//! Worker isolation (C-08, C-09, SEC-002, SEC-051): a crashing or hanging parse costs one file, the
//! worker results equal in-process results, and on Linux the sandbox blocks files, network and
//! process creation.

use cerag_parse::worker::{CRASH_PATH, HANG_PATH, PROBE_PATH};
use cerag_parse::{Isolation, Job, run};
use std::time::{Duration, Instant};

fn workers(n: usize, timeout: Duration) -> Isolation {
    Isolation::Workers {
        program: env!("CARGO_BIN_EXE_cerag-parse-worker").into(),
        args: vec![],
        workers: n,
        memory_bytes: 2 << 30,
        job_timeout: timeout,
    }
}

fn job(path: &str, lang: Option<&str>, text: &str) -> Job {
    Job {
        path: path.into(),
        language: lang.map(String::from),
        bytes: text.as_bytes().to_vec(),
        occurrences: true,
        timeout_ms: 2_000,
    }
}

#[test]
fn crash_and_hang_cost_one_file() {
    let ok = || job("a.py", Some("python"), "def f():\n    return 1\n");
    let jobs = vec![
        ok(),
        job(CRASH_PATH, None, ""),
        ok(),
        job(HANG_PATH, None, ""),
        ok(),
    ];
    let t = Instant::now();
    let r = run(&workers(1, Duration::from_millis(1500)), jobs);
    assert!(t.elapsed() < Duration::from_secs(20));
    assert!(r[0].is_ok() && r[2].is_ok() && r[4].is_ok(), "{r:?}");
    assert!(r[1].as_ref().unwrap_err().contains("crashed"), "{:?}", r[1]);
    assert!(r[3].as_ref().unwrap_err().contains("killed after"), "{:?}", r[3]);
    assert_eq!(r[4].as_ref().unwrap().outline[0].name, "f");
}

#[test]
fn workers_match_in_process() {
    let suite = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let reg = cerag_parse::Registry::builtin();
    let mut jobs = Vec::new();
    for case in std::fs::read_dir(&suite).unwrap().filter_map(Result::ok) {
        let f = std::fs::read_dir(case.path().join("input"))
            .unwrap()
            .filter_map(Result::ok)
            .next()
            .unwrap();
        let name = f.file_name().to_string_lossy().into_owned();
        let bytes = std::fs::read(f.path()).unwrap();
        let lang = reg
            .detect(&name, Some(&bytes), &cerag_parse::Overrides::default())
            .map(|l| l.name.clone());
        jobs.push(Job {
            path: name,
            language: lang,
            bytes,
            occurrences: true,
            timeout_ms: 5_000,
        });
    }
    let a = run(&workers(3, Duration::from_secs(30)), jobs.clone());
    let b = run(&Isolation::InProcess { threads: 4 }, jobs);
    assert_eq!(a, b);
    assert!(a.iter().all(Result::is_ok));
}

#[test]
fn sandbox_restricts_the_worker() {
    let r = run(
        &workers(1, Duration::from_secs(10)),
        vec![job(PROBE_PATH, None, "")],
    );
    let report = r[0].as_ref().unwrap_err();
    if cfg!(target_os = "linux") {
        assert!(
            report.contains("open=false")
                && report.contains("network=false")
                && report.contains("spawn=false"),
            "{report}"
        );
        assert!(
            report.contains("seccomp") && !report.contains("seccomp-failed"),
            "{report}"
        );
    } else {
        // No system-call filter outside Linux; resource limits still apply.
        assert!(report.contains("no-core"), "{report}");
    }
}
