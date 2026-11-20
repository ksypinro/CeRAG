//! The launcher: the first program inside the sandbox. It sets the command's resource limits on
//! itself, then replaces itself with the command, which inherits them (CHG-035, SEC-053).
//!
//! It runs as `cerag-sandbox-launch` (this crate's binary) or as `cerag sandbox-launch`, with:
//!
//! ```text
//! --cpu SECS --nofile N --fsize BYTES --nproc N --as BYTES -- PROGRAM ARGS…
//! ```
//!
//! Limits set here: CPU time, open files, file size, processes, no core dumps, and on Linux the
//! address space. macOS counts `RLIMIT_NPROC` per user, not per process tree, so the driver passes
//! the user's current process count plus the command's allowance.

use std::os::unix::process::CommandExt;

/// Limits the launcher sets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rlimits {
    /// `RLIMIT_CPU`, seconds.
    pub cpu: Option<u64>,
    /// `RLIMIT_NOFILE`.
    pub nofile: Option<u64>,
    /// `RLIMIT_FSIZE`, bytes.
    pub fsize: Option<u64>,
    /// `RLIMIT_NPROC`.
    pub nproc: Option<u64>,
    /// `RLIMIT_AS`, bytes (applied on Linux only).
    pub address_space: Option<u64>,
}

impl Rlimits {
    /// The launcher arguments for these limits, ending in `--`.
    pub fn args(&self) -> Vec<String> {
        let mut a = Vec::new();
        for (flag, v) in [
            ("--cpu", self.cpu),
            ("--nofile", self.nofile),
            ("--fsize", self.fsize),
            ("--nproc", self.nproc),
            ("--as", self.address_space),
        ] {
            if let Some(v) = v {
                a.push(flag.to_string());
                a.push(v.to_string());
            }
        }
        a.push("--".into());
        a
    }
}

/// Parses launcher arguments into limits and the command.
pub fn parse(args: &[String]) -> Result<(Rlimits, Vec<String>), String> {
    let mut r = Rlimits::default();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if flag == "--" {
            let cmd = args[i + 1..].to_vec();
            if cmd.is_empty() {
                return Err("no command after --".into());
            }
            return Ok((r, cmd));
        }
        let v: u64 = args
            .get(i + 1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("{flag} needs a number"))?;
        match flag {
            "--cpu" => r.cpu = Some(v),
            "--nofile" => r.nofile = Some(v),
            "--fsize" => r.fsize = Some(v),
            "--nproc" => r.nproc = Some(v),
            "--as" => r.address_space = Some(v),
            _ => return Err(format!("unknown flag {flag}")),
        }
        i += 2;
    }
    Err("missing --".into())
}

fn set(res: rustix::process::Resource, v: u64) -> std::io::Result<()> {
    rustix::process::setrlimit(
        res,
        rustix::process::Rlimit {
            current: Some(v),
            maximum: Some(v),
        },
    )
    .map_err(std::io::Error::from)
}

/// Applies the limits to this process.
pub fn apply(r: &Rlimits) -> std::io::Result<()> {
    use rustix::process::Resource;
    set(Resource::Core, 0)?;
    if let Some(v) = r.cpu {
        set(Resource::Cpu, v)?;
    }
    if let Some(v) = r.nofile {
        set(Resource::Nofile, v)?;
    }
    if let Some(v) = r.fsize {
        set(Resource::Fsize, v)?;
    }
    if let Some(v) = r.nproc {
        set(Resource::Nproc, v)?;
    }
    #[cfg(target_os = "linux")]
    if let Some(v) = r.address_space {
        set(Resource::As, v)?;
    }
    Ok(())
}

/// The launcher's entry point: applies the limits and replaces this process with the command.
/// Returns only on failure, with the exit code to use (126: could not apply or execute).
pub fn main(args: &[String]) -> i32 {
    let (limits, cmd) = match parse(args) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("cerag-sandbox-launch: {e}");
            return 2;
        }
    };
    if let Err(e) = apply(&limits) {
        eprintln!("cerag-sandbox-launch: limits: {e}");
        return 126;
    }
    let e = std::process::Command::new(&cmd[0]).args(&cmd[1..]).exec();
    eprintln!("cerag-sandbox-launch: {}: {e}", cmd[0]);
    if e.kind() == std::io::ErrorKind::NotFound {
        127
    } else {
        126
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_round_trip() {
        let r = Rlimits {
            cpu: Some(5),
            nofile: Some(64),
            fsize: None,
            nproc: Some(900),
            address_space: None,
        };
        let mut a = r.args();
        a.extend(["echo".to_string(), "hi".to_string()]);
        let (p, cmd) = parse(&a).unwrap();
        assert_eq!(p, r);
        assert_eq!(cmd, ["echo", "hi"]);
        assert!(parse(&["--cpu".into(), "x".into()]).is_err());
        assert!(parse(&["--".into()]).is_err());
    }
}
