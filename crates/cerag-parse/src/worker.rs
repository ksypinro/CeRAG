//! Parser worker processes (SEC-002, SEC-051; controls C-08 and C-09).
//!
//! A worker reads length-prefixed jobs on stdin and writes length-prefixed results on stdout. Before
//! reading its first job it restricts itself:
//!
//! - resource limits: address space (Linux), CPU time and no core dumps;
//! - on Linux, a seccomp filter that makes network, process creation, file opening and file-system
//!   changes fail with `EPERM`. Everything a parser needs (memory, reading stdin, writing stdout) stays.
//!
//! The parent kills a worker that overruns its job deadline and replaces one that dies, so a grammar
//! that crashes or hangs costs one file, not the indexer.

use crate::extract::ExtractOptions;
use cerag_facts::FactSegment;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::time::Duration;

/// One file to extract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    /// Repository path, for host detection (Markdown, HTML, notebooks).
    pub path: String,
    /// Registry language, when known.
    pub language: Option<String>,
    /// The blob.
    pub bytes: Vec<u8>,
    /// Keep identifier occurrences.
    pub occurrences: bool,
    /// Parse time budget in milliseconds.
    pub timeout_ms: u64,
}

/// Result of a job.
pub type JobResult = Result<FactSegment, String>;

/// Runs a job in this process.
pub fn run_job(job: &Job) -> JobResult {
    #[cfg(debug_assertions)]
    match job.path.as_str() {
        PROBE_PATH => return Err(probe()),
        CRASH_PATH => std::process::abort(),
        HANG_PATH => loop {
            std::thread::sleep(Duration::from_secs(60));
        },
        _ => {}
    }
    let opts = ExtractOptions {
        timeout: Duration::from_millis(job.timeout_ms),
        occurrences: job.occurrences,
        ..ExtractOptions::default()
    };
    let reg = crate::Registry::builtin();
    if let Some(host) = crate::embedded::Host::of(&job.path)
        && job.language.is_none()
    {
        return Ok(crate::embedded::extract_host(reg, host, &job.bytes, &opts));
    }
    let name = job.language.as_deref().ok_or("no language")?;
    let lang = reg
        .get(name)
        .ok_or_else(|| format!("unknown language `{name}`"))?;
    crate::extract_text(lang, &job.bytes, &opts).map_err(|e| e.to_string())
}

/// Path that makes a debug-build worker report what its sandbox allows, for tests.
pub const PROBE_PATH: &str = "\u{0}cerag-sandbox-probe";
/// Path that makes a debug-build worker abort, for tests.
pub const CRASH_PATH: &str = "\u{0}cerag-crash";
/// Path that makes a debug-build worker hang, for tests.
pub const HANG_PATH: &str = "\u{0}cerag-hang";

#[cfg(debug_assertions)]
fn probe() -> String {
    let open = std::fs::File::open("/etc/hosts").is_ok();
    let net = std::net::TcpListener::bind("127.0.0.1:0").is_ok();
    let spawn = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("true")
        .status()
        .is_ok();
    format!(
        "probe open={open} network={net} spawn={spawn} sandbox={}",
        SANDBOX.get().map(String::as_str).unwrap_or("none")
    )
}

#[cfg(debug_assertions)]
static SANDBOX: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Writes one frame: a 4-byte little-endian length, then the postcard bytes.
pub fn write_frame<T: Serialize>(w: &mut impl Write, v: &T) -> std::io::Result<()> {
    let bytes = postcard::to_stdvec(v).map_err(std::io::Error::other)?;
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

/// Reads one frame; `None` at end of stream. Frames are capped at 64 MiB.
pub fn read_frame<T: for<'de> Deserialize<'de>>(r: &mut impl Read) -> std::io::Result<Option<T>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_le_bytes(len) as usize;
    if n > 64 << 20 {
        return Err(std::io::Error::other("frame too large"));
    }
    let mut buf = vec![0u8; n];
    r.read_exact(&mut buf)?;
    postcard::from_bytes(&buf)
        .map(Some)
        .map_err(std::io::Error::other)
}

/// Environment variable carrying the worker's address-space limit in bytes.
pub const MEMORY_ENV: &str = "CERAG_PARSE_MEMORY_BYTES";

/// Restricts the current process. Returns a description of what was applied.
pub fn sandbox(memory_bytes: u64) -> String {
    let mut applied = Vec::new();
    #[cfg(unix)]
    {
        use rlimit::Resource;
        if Resource::CORE.set(0, 0).is_ok() {
            applied.push("no-core".to_string());
        }
        if Resource::CPU.set(600, 600).is_ok() {
            applied.push("cpu=600s".to_string());
        }
        #[cfg(target_os = "linux")]
        if memory_bytes > 0 && Resource::AS.set(memory_bytes, memory_bytes).is_ok() {
            applied.push(format!("as={memory_bytes}"));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = memory_bytes;
    }
    #[cfg(not(unix))]
    let _ = memory_bytes;
    #[cfg(target_os = "linux")]
    match seccomp::apply() {
        Ok(()) => applied.push("seccomp".to_string()),
        Err(e) => applied.push(format!("seccomp-failed({e})")),
    }
    let s = applied.join(",");
    #[cfg(debug_assertions)]
    let _ = SANDBOX.set(s.clone());
    s
}

#[cfg(target_os = "linux")]
mod seccomp {
    use seccompiler::{BpfProgram, SeccompAction, SeccompFilter, SeccompRule};
    use std::collections::BTreeMap;

    /// Syscalls a parser never needs once running: network, process creation, opening files and
    /// changing the file system, and kernel facilities that widen the attack surface.
    fn denied() -> Vec<i64> {
        let mut v: Vec<i64> = vec![
            libc::SYS_socket,
            libc::SYS_socketpair,
            libc::SYS_connect,
            libc::SYS_bind,
            libc::SYS_listen,
            libc::SYS_accept,
            libc::SYS_accept4,
            libc::SYS_sendto,
            libc::SYS_sendmsg,
            libc::SYS_sendmmsg,
            libc::SYS_recvfrom,
            libc::SYS_recvmsg,
            libc::SYS_execve,
            libc::SYS_execveat,
            libc::SYS_clone,
            libc::SYS_clone3,
            libc::SYS_ptrace,
            libc::SYS_process_vm_readv,
            libc::SYS_process_vm_writev,
            libc::SYS_openat,
            libc::SYS_openat2,
            libc::SYS_open_by_handle_at,
            libc::SYS_mkdirat,
            libc::SYS_unlinkat,
            libc::SYS_renameat,
            libc::SYS_renameat2,
            libc::SYS_linkat,
            libc::SYS_symlinkat,
            libc::SYS_fchmodat,
            libc::SYS_fchownat,
            libc::SYS_truncate,
            libc::SYS_mknodat,
            libc::SYS_mount,
            libc::SYS_umount2,
            libc::SYS_chroot,
            libc::SYS_pivot_root,
            libc::SYS_unshare,
            libc::SYS_setns,
            libc::SYS_bpf,
            libc::SYS_perf_event_open,
            libc::SYS_memfd_create,
            libc::SYS_io_uring_setup,
            libc::SYS_userfaultfd,
            libc::SYS_keyctl,
            libc::SYS_add_key,
            libc::SYS_request_key,
            libc::SYS_init_module,
            libc::SYS_finit_module,
            libc::SYS_delete_module,
            libc::SYS_kexec_load,
            libc::SYS_reboot,
            libc::SYS_setuid,
            libc::SYS_setgid,
        ];
        #[cfg(target_arch = "x86_64")]
        v.extend([
            libc::SYS_open,
            libc::SYS_creat,
            libc::SYS_fork,
            libc::SYS_vfork,
            libc::SYS_mkdir,
            libc::SYS_unlink,
            libc::SYS_rename,
            libc::SYS_link,
            libc::SYS_symlink,
            libc::SYS_chmod,
            libc::SYS_chown,
            libc::SYS_lchown,
            libc::SYS_mknod,
        ]);
        v
    }

    pub(super) fn apply() -> Result<(), String> {
        let rules: BTreeMap<i64, Vec<SeccompRule>> = denied().into_iter().map(|s| (s, Vec::new())).collect();
        let arch = std::env::consts::ARCH.try_into().map_err(|e| format!("{e:?}"))?;
        let filter = SeccompFilter::new(
            rules,
            SeccompAction::Allow,
            SeccompAction::Errno(libc::EPERM as u32),
            arch,
        )
        .map_err(|e| e.to_string())?;
        let prog: BpfProgram = filter
            .try_into()
            .map_err(|e: seccompiler::BackendError| e.to_string())?;
        seccompiler::apply_filter(&prog).map_err(|e| e.to_string())
    }
}

/// The worker main loop: sandbox, then answer jobs until stdin closes.
pub fn worker_main() -> std::process::ExitCode {
    let memory = std::env::var(MEMORY_ENV)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2u64 << 30);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let (mut r, mut w) = (stdin.lock(), stdout.lock());
    // Load the registry and grammars before sandboxing so nothing later needs the file system.
    let _ = crate::Registry::builtin();
    sandbox(memory);
    loop {
        match read_frame::<Job>(&mut r) {
            Ok(Some(job)) => {
                let result = std::panic::catch_unwind(|| run_job(&job))
                    .unwrap_or_else(|_| Err("extractor panicked".into()));
                if write_frame(&mut w, &result).is_err() {
                    return std::process::ExitCode::FAILURE;
                }
            }
            Ok(None) => return std::process::ExitCode::SUCCESS,
            Err(_) => return std::process::ExitCode::FAILURE,
        }
    }
}
