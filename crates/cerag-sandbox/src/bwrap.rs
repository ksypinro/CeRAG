//! The Linux driver's bubblewrap arguments (CHG-031).
//!
//! - **Namespaces:** all of them unshared (`--unshare-all`), so the command has no network at all,
//!   its own process tree (killed with the parent, `--die-with-parent`) and a new session.
//! - **File system:** the system directories read-only; the developer's home replaced by an empty
//!   file system, with only the workspace, the sandbox's directories and the listed paths bound
//!   into it; protected Git paths bound read-only over themselves.
//! - **Environment:** cleared (`--clearenv`) and rebuilt from the baseline.
//!
//! Status: generated and unit-tested on macOS only. Running it, a seccomp filter, cgroup limits and
//! the Unix-socket bridge that would give proxied commands the egress proxy are not built
//! (`docs/phase-status.yaml`, BP-36 open items); proxied commands are refused on Linux.

use std::path::{Path, PathBuf};

/// System directories bound read-only, when present.
pub const SYSTEM: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/lib32",
    "/etc",
    "/opt",
    "/nix/store",
];

/// What the arguments are generated from. Every path is canonical.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    /// The developer's home directory.
    pub home: PathBuf,
    /// The workspace.
    pub workspace: PathBuf,
    /// Writable sandbox directories (its home and temporary directory).
    pub writable: Vec<PathBuf>,
    /// Paths bound read-only.
    pub readable: Vec<PathBuf>,
    /// Paths in the workspace bound read-only over themselves.
    pub protect: Vec<PathBuf>,
    /// Unix sockets bound in.
    pub unix_sockets: Vec<PathBuf>,
    /// The environment.
    pub env: Vec<(String, String)>,
    /// Working directory.
    pub cwd: PathBuf,
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

/// The arguments for `bwrap`, up to and including `--`.
pub fn args(i: &Inputs) -> Vec<String> {
    let mut a: Vec<String> = [
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--cap-drop",
        "ALL",
    ]
    .iter()
    .map(|x| x.to_string())
    .collect();
    for d in SYSTEM {
        a.extend(["--ro-bind-try".into(), d.to_string(), d.to_string()]);
    }
    a.extend([
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
        "--tmpfs".into(),
        "/tmp".into(),
    ]);
    a.extend(["--tmpfs".into(), s(&i.home)]);
    for r in &i.readable {
        a.extend(["--ro-bind-try".into(), s(r), s(r)]);
    }
    a.extend(["--bind".into(), s(&i.workspace), s(&i.workspace)]);
    for w in &i.writable {
        a.extend(["--bind".into(), s(w), s(w)]);
    }
    for p in &i.protect {
        a.extend(["--ro-bind-try".into(), s(p), s(p)]);
    }
    for u in &i.unix_sockets {
        a.extend(["--bind".into(), s(u), s(u)]);
    }
    for (k, v) in &i.env {
        a.extend(["--setenv".into(), k.clone(), v.clone()]);
    }
    a.extend(["--chdir".into(), s(&i.cwd), "--".into()]);
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_is_hidden_and_only_the_workspace_is_writable() {
        let i = Inputs {
            home: "/home/dev".into(),
            workspace: "/home/dev/src/repo".into(),
            writable: vec!["/tmp/sb/home".into()],
            readable: vec!["/home/dev/.rustup".into()],
            protect: vec!["/home/dev/src/repo/.git/hooks".into()],
            unix_sockets: vec![],
            env: vec![("HOME".into(), "/tmp/sb/home".into())],
            cwd: "/home/dev/src/repo".into(),
        };
        let a = args(&i);
        let pos = |xs: &[&str]| {
            a.windows(xs.len())
                .position(|w| w == xs)
                .unwrap_or_else(|| panic!("{xs:?} in {a:?}"))
        };
        assert!(pos(&["--unshare-all"]) < pos(&["--clearenv"]));
        let tmpfs_home = pos(&["--tmpfs", "/home/dev"]);
        assert!(
            tmpfs_home < pos(&["--bind", "/home/dev/src/repo", "/home/dev/src/repo"]),
            "home hidden first"
        );
        assert!(tmpfs_home < pos(&["--ro-bind-try", "/home/dev/.rustup", "/home/dev/.rustup"]));
        let ws = pos(&["--bind", "/home/dev/src/repo", "/home/dev/src/repo"]);
        assert!(
            ws < pos(&[
                "--ro-bind-try",
                "/home/dev/src/repo/.git/hooks",
                "/home/dev/src/repo/.git/hooks"
            ]),
            "protected paths after the workspace"
        );
        assert!(!a.iter().any(|x| x == "--share-net"));
        assert_eq!(a.last().unwrap(), "--");
    }
}
