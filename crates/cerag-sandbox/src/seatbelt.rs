//! The macOS driver's Seatbelt profile (CHG-031), generated per command and run with
//! `/usr/bin/sandbox-exec`.
//!
//! The profile starts from `(allow default)` and denies, in order (the last matching rule wins):
//!
//! 1. **Network:** everything, except the egress proxy's loopback port for proxied commands and
//!    the listed Unix sockets. DNS goes through `mDNSResponder`'s socket, so it is denied too.
//!    With `loopback`, serving and connecting on localhost are allowed (shared with the host).
//! 2. **Writes:** everywhere except the workspace, the sandbox's home and temporary directory, and a
//!    few devices. Then the protected Git paths inside the workspace.
//! 3. **Reads:** the developer's whole home directory (credentials, other repositories, browser
//!    profiles, keychains), and system keychains. Then the workspace, the sandbox's own directory,
//!    the launcher and the listed paths are allowed again, and finally known credential files are
//!    denied even inside those.
//! 4. **Services:** the clipboard, Launch Services (`open`, which would start programs outside the
//!    sandbox), Apple events and the keychain daemons.
//!
//! Paths must be canonical (`/private/var/…`, not `/var/…`): the sandbox checks resolved paths.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Credential locations, relative to the developer's home, denied even inside allowed paths.
pub const CREDENTIALS: &[&str] = &[
    ".ssh",
    ".aws",
    ".azure",
    ".config/gcloud",
    ".kube",
    ".docker",
    ".gnupg",
    ".npmrc",
    ".yarnrc",
    ".yarnrc.yml",
    ".pypirc",
    ".netrc",
    ".git-credentials",
    ".config/gh",
    ".config/git/credentials",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".gem/credentials",
    ".m2/settings.xml",
    ".gradle/gradle.properties",
    ".terraform.d/credentials.tfrc.json",
    ".config/hub",
    ".password-store",
    ".cerag",
    "Library/Keychains",
    "Library/Cookies",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Firefox",
    "Library/Safari",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/BraveSoftware",
    "Library/Group Containers",
];

/// Mach services denied to sandboxed code.
pub const SERVICES: &[&str] = &[
    "com.apple.pasteboard.1",
    "com.apple.coreservices.launchservicesd",
    "com.apple.lsd.mapdb",
    "com.apple.lsd.modifydb",
    "com.apple.lsd.open",
    "com.apple.coreservices.appleevents",
    "com.apple.SecurityServer",
    "com.apple.securityd.xpc",
    "com.apple.secd",
    "com.apple.security.keychain-circle-notification",
];

/// What a profile is generated from. Every path is canonical.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    /// The developer's home directory.
    pub home: PathBuf,
    /// The workspace.
    pub workspace: PathBuf,
    /// Writable sandbox directories (its home and temporary directory).
    pub writable: Vec<PathBuf>,
    /// Readable paths inside the developer's home besides the workspace (the sandbox's own
    /// directory when it is there, toolchains, Git directories of a worktree, the launcher).
    pub readable: Vec<PathBuf>,
    /// Paths in the workspace that must not be written (Git hardening).
    pub protect: Vec<PathBuf>,
    /// The egress proxy's port, for a proxied command.
    pub proxy_port: Option<u16>,
    /// Unix sockets the command may connect to.
    pub unix_sockets: Vec<PathBuf>,
    /// Serve and connect on the loopback interface.
    pub loopback: bool,
}

/// A string literal in the profile language.
fn lit(p: &Path) -> String {
    let s = p.display().to_string();
    let mut out = String::from("\"");
    for c in s.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Generates the profile.
pub fn profile(i: &Inputs) -> String {
    let mut p = String::from("(version 1)\n(allow default)\n\n; network\n(deny network*)\n");
    if let Some(port) = i.proxy_port {
        let _ = writeln!(p, "(allow network-outbound (remote ip \"localhost:{port}\"))");
    }
    for s in &i.unix_sockets {
        let _ = writeln!(
            p,
            "(allow network-outbound (remote unix-socket (path-literal {})))",
            lit(s)
        );
    }
    if i.loopback {
        p.push_str("(allow network-bind (local ip \"localhost:*\"))\n(allow network-inbound (local ip \"localhost:*\"))\n(allow network-outbound (remote ip \"localhost:*\"))\n");
    }

    p.push_str("\n; writes\n(deny file-write* (require-not (require-any\n");
    let _ = writeln!(p, "  (subpath {})", lit(&i.workspace));
    for w in &i.writable {
        let _ = writeln!(p, "  (subpath {})", lit(w));
    }
    p.push_str("  (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/tty\") (literal \"/dev/dtracehelper\")\n");
    p.push_str("  (regex #\"^/dev/fd/\") (regex #\"^/dev/ttys[0-9]+$\"))))\n");
    if !i.protect.is_empty() {
        p.push_str("(deny file-write*");
        for g in &i.protect {
            let _ = write!(p, "\n  (literal {}) (subpath {})", lit(g), lit(g));
        }
        p.push_str(")\n");
    }

    p.push_str("\n; reads\n");
    let _ = writeln!(
        p,
        "(deny file-read* (subpath {}) (subpath \"/Library/Keychains\") (subpath \"/private/var/db/dslocal\"))",
        lit(&i.home)
    );
    p.push_str("(allow file-read*");
    let _ = write!(p, "\n  (subpath {})", lit(&i.workspace));
    for r in i.writable.iter().chain(&i.readable) {
        let _ = write!(p, "\n  (subpath {})", lit(r));
    }
    p.push_str(")\n");
    // Metadata of the ancestors, so that resolving paths (realpath, getcwd) works.
    let mut ancestors: Vec<PathBuf> = Vec::new();
    for r in std::iter::once(&i.workspace)
        .chain(&i.writable)
        .chain(&i.readable)
    {
        for a in r.ancestors().skip(1) {
            if a.starts_with(&i.home) && !ancestors.iter().any(|x| x == a) {
                ancestors.push(a.to_path_buf());
            }
        }
    }
    if !ancestors.is_empty() {
        p.push_str("(allow file-read-metadata");
        for a in &ancestors {
            let _ = write!(p, "\n  (literal {})", lit(a));
        }
        p.push_str(")\n");
    }
    p.push_str("(deny file-read*");
    for c in CREDENTIALS {
        let _ = write!(p, "\n  (subpath {})", lit(&i.home.join(c)));
    }
    p.push_str(")\n");

    p.push_str("\n; services\n(deny mach-lookup");
    for s in SERVICES {
        let _ = write!(p, "\n  (global-name \"{s}\")");
    }
    p.push_str(")\n");
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs() -> Inputs {
        Inputs {
            home: "/Users/dev".into(),
            workspace: "/Users/dev/src/repo".into(),
            writable: vec![
                "/private/var/folders/x/sb/home".into(),
                "/private/var/folders/x/sb/tmp".into(),
            ],
            readable: vec!["/Users/dev/.rustup".into()],
            protect: vec!["/Users/dev/src/repo/.git/hooks".into()],
            proxy_port: Some(4321),
            unix_sockets: vec!["/private/tmp/c.sock".into()],
            loopback: false,
        }
    }

    #[test]
    fn the_profile_denies_then_re_allows_in_order() {
        let p = profile(&inputs());
        let at = |s: &str| p.find(s).unwrap_or_else(|| panic!("missing {s}\n{p}"));
        assert!(at("(deny network*)") < at("localhost:4321"));
        assert!(at("(subpath \"/Users/dev\")") < at("(allow file-read*"));
        assert!(
            at("(allow file-read*") < at("\"/Users/dev/.ssh\""),
            "credentials are denied last"
        );
        assert!(p.contains("(path-literal \"/private/tmp/c.sock\")"));
        assert!(p.contains("(literal \"/Users/dev/src\")"), "ancestor metadata");
        assert!(
            !p.contains("(literal \"/Users\")"),
            "only ancestors inside the home"
        );
        assert!(p.contains("com.apple.coreservices.launchservicesd"));
    }

    #[test]
    fn closed_commands_get_no_network_rule_and_quotes_are_escaped() {
        let mut i = inputs();
        i.proxy_port = None;
        i.unix_sockets.clear();
        i.workspace = "/Users/dev/we\"ird".into();
        let p = profile(&i);
        assert!(!p.contains("network-outbound"));
        i.loopback = true;
        assert!(profile(&i).contains("(allow network-bind (local ip \"localhost:*\"))"));
        assert!(p.contains("(subpath \"/Users/dev/we\\\"ird\")"));
    }
}
