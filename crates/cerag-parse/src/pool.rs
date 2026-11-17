//! Running many extraction jobs, in worker processes or in this process.

use crate::worker::{Job, JobResult, MEMORY_ENV, read_frame, run_job, write_frame};
use std::collections::VecDeque;
use std::io::BufReader;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;

/// Where extraction runs.
#[derive(Debug, Clone)]
pub enum Isolation {
    /// In this process, on worker threads. For tests and tools; a crashing grammar takes the process down.
    InProcess {
        /// Threads (0: one per core).
        threads: usize,
    },
    /// In sandboxed worker processes (SEC-002). The production setting.
    Workers {
        /// Program to run, normally the `cerag` binary.
        program: PathBuf,
        /// Arguments that make it a worker, normally `["__parse-worker"]`.
        args: Vec<String>,
        /// Number of workers (0: one per core).
        workers: usize,
        /// Address-space limit per worker in bytes (Linux).
        memory_bytes: u64,
        /// A job that takes longer is killed with its worker.
        job_timeout: Duration,
    },
}

impl Default for Isolation {
    fn default() -> Self {
        Isolation::InProcess { threads: 0 }
    }
}

fn parallelism(n: usize) -> usize {
    if n > 0 {
        n
    } else {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
    }
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    rx: mpsc::Receiver<Option<JobResult>>,
}

impl Worker {
    fn spawn(program: &PathBuf, args: &[String], memory: u64) -> Result<Worker, String> {
        let mut child = Command::new(program)
            .args(args)
            .env(MEMORY_ENV, memory.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start parser worker: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let stdout = child.stdout.take().ok_or("no stdout")?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            loop {
                match read_frame::<JobResult>(&mut r) {
                    Ok(Some(res)) => {
                        if tx.send(Some(res)).is_err() {
                            return;
                        }
                    }
                    _ => {
                        let _ = tx.send(None);
                        return;
                    }
                }
            }
        });
        Ok(Worker { child, stdin, rx })
    }

    fn kill(mut self) -> String {
        let _ = self.child.kill();
        match self.child.wait() {
            Ok(s) => s.to_string(),
            Err(e) => e.to_string(),
        }
    }
}

/// Runs jobs and returns their results in order.
pub fn run(isolation: &Isolation, jobs: Vec<Job>) -> Vec<JobResult> {
    let n = jobs.len();
    let queue = Mutex::new(jobs.into_iter().enumerate().collect::<VecDeque<_>>());
    let results: Mutex<Vec<Option<JobResult>>> = Mutex::new((0..n).map(|_| None).collect());
    let next = || queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
    let put = |i: usize, r: JobResult| results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(r);
    match isolation {
        Isolation::InProcess { threads } => {
            std::thread::scope(|s| {
                for _ in 0..parallelism(*threads).min(n.max(1)) {
                    s.spawn(|| {
                        while let Some((i, job)) = next() {
                            let r = std::panic::catch_unwind(|| run_job(&job))
                                .unwrap_or_else(|_| Err("extractor panicked".into()));
                            put(i, r);
                        }
                    });
                }
            });
        }
        Isolation::Workers {
            program,
            args,
            workers,
            memory_bytes,
            job_timeout,
        } => {
            std::thread::scope(|s| {
                for _ in 0..parallelism(*workers).min(n.max(1)) {
                    s.spawn(|| {
                        let mut worker: Option<Worker> = None;
                        while let Some((i, job)) = next() {
                            if worker.is_none() {
                                match Worker::spawn(program, args, *memory_bytes) {
                                    Ok(w) => worker = Some(w),
                                    Err(e) => {
                                        put(i, Err(e));
                                        continue;
                                    }
                                }
                            }
                            let w = worker.as_mut().expect("spawned");
                            let started = std::time::Instant::now();
                            let sandboxed = |outcome: &str| {
                                // Sandbox usage (NFR-041): parser workers are the sandboxed processes so far.
                                cerag_telemetry::recorder::count(
                                    "sandbox.runs",
                                    &[("kind", "parse"), ("outcome", outcome)],
                                    1,
                                );
                                cerag_telemetry::recorder::observe(
                                    "sandbox.run_ms",
                                    &[("kind", "parse")],
                                    started.elapsed().as_secs_f64() * 1000.0,
                                );
                            };
                            if write_frame(&mut w.stdin, &job).is_err() {
                                let status = worker.take().expect("present").kill();
                                put(i, Err(format!("parser worker died before the job ({status})")));
                                continue;
                            }
                            match w.rx.recv_timeout(*job_timeout) {
                                Ok(Some(r)) => {
                                    sandboxed("ok");
                                    put(i, r)
                                }
                                Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                                    sandboxed("crashed");
                                    let status = worker.take().expect("present").kill();
                                    put(i, Err(format!("parser worker crashed ({status})")));
                                }
                                Err(mpsc::RecvTimeoutError::Timeout) => {
                                    sandboxed("killed");
                                    worker.take().expect("present").kill();
                                    put(
                                        i,
                                        Err(format!(
                                            "parser worker killed after {} ms",
                                            job_timeout.as_millis()
                                        )),
                                    );
                                }
                            }
                        }
                        if let Some(w) = worker {
                            drop(w.stdin); // EOF: the worker exits
                            let mut c = w.child;
                            let _ = c.wait();
                        }
                    });
                }
            });
        }
    }
    results
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .map(|r| r.unwrap_or_else(|| Err("job not run".into())))
        .collect()
}
