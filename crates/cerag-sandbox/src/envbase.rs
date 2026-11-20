//! The empty environment baseline (CHG-034; control C-13).
//!
//! A command's environment is built from nothing: no variable is inherited from CERAG or the
//! developer's shell, so no tokens, no `SSH_AUTH_SOCK`, no cloud profile, no credential helper.
//! The sandbox's own home and temporary directory replace the developer's.

use std::path::Path;

/// `PATH` inside the sandbox.
pub const PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// The baseline for a sandbox whose home and temporary directory are given.
pub fn baseline(home: &Path, tmp: &Path) -> Vec<(String, String)> {
    let h = home.display().to_string();
    let t = format!("{}/", tmp.display());
    let lang = if cfg!(target_os = "macos") {
        "en_US.UTF-8"
    } else {
        "C.UTF-8"
    };
    vec![
        ("PATH".into(), PATH.into()),
        ("HOME".into(), h.clone()),
        ("TMPDIR".into(), t.clone()),
        ("TMP".into(), t.clone()),
        ("TEMP".into(), t),
        ("USER".into(), "sandbox".into()),
        ("LOGNAME".into(), "sandbox".into()),
        ("SHELL".into(), "/bin/sh".into()),
        ("LANG".into(), lang.into()),
        ("TERM".into(), "dumb".into()),
        ("NO_COLOR".into(), "1".into()),
        ("CI".into(), "1".into()),
        ("XDG_CONFIG_HOME".into(), format!("{h}/.config")),
        ("XDG_CACHE_HOME".into(), format!("{h}/.cache")),
        ("XDG_DATA_HOME".into(), format!("{h}/.local/share")),
        ("CERAG_SANDBOX".into(), "1".into()),
    ]
}

/// Proxy variables for a proxied command, for the clients that read them (curl, npm, pip, uv,
/// cargo, Go). `ALL_PROXY` uses `socks5h`, so names are resolved by the proxy.
pub fn proxy(port: u16) -> Vec<(String, String)> {
    let http = format!("http://127.0.0.1:{port}");
    let socks = format!("socks5h://127.0.0.1:{port}");
    let mut v = Vec::new();
    for (k, val) in [
        ("HTTP_PROXY", &http),
        ("HTTPS_PROXY", &http),
        ("ALL_PROXY", &socks),
    ] {
        v.push((k.to_string(), val.clone()));
        v.push((k.to_ascii_lowercase(), val.clone()));
    }
    v.push(("NO_PROXY".into(), String::new()));
    v.push(("no_proxy".into(), String::new()));
    v
}

/// Variable names that must never be passed in from a caller: they would reintroduce ambient
/// credentials or redirect the sandbox's configuration.
pub fn forbidden(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "SSH_AUTH_SOCK",
        "SSH_AGENT_PID",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_CONFIG_NOSYSTEM",
        "GIT_CONFIG_COUNT",
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_EXEC_PATH",
        "HOME",
        "TMPDIR",
        "LD_PRELOAD",
        "LD_LIBRARY_PATH",
        "DYLD_INSERT_LIBRARIES",
        "DYLD_LIBRARY_PATH",
        "DYLD_FRAMEWORK_PATH",
        "CERAG_SANDBOX",
    ];
    let upper = name.to_ascii_uppercase();
    EXACT.contains(&upper.as_str())
        || upper.starts_with("GIT_CONFIG_KEY_")
        || upper.starts_with("GIT_CONFIG_VALUE_")
        || upper.starts_with("AWS_")
        || upper.starts_with("GOOGLE_")
        || upper.starts_with("AZURE_")
        || upper.contains("TOKEN")
        || upper.contains("SECRET")
        || upper.contains("PASSWORD")
        || upper.contains("API_KEY")
        || upper.ends_with("_PROXY")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_baseline_has_no_credentials_and_its_own_home() {
        let b = baseline(Path::new("/sb/home"), Path::new("/sb/tmp"));
        assert!(b.contains(&("HOME".into(), "/sb/home".into())));
        assert!(
            b.iter()
                .all(|(k, _)| !forbidden(k) || k == "HOME" || k == "TMPDIR" || k == "CERAG_SANDBOX")
        );
        for k in [
            "SSH_AUTH_SOCK",
            "GITHUB_TOKEN",
            "AWS_PROFILE",
            "npm_config__authToken",
            "CERAG_KEY_OPENROUTER_API_KEY",
            "https_proxy",
            "DYLD_INSERT_LIBRARIES",
        ] {
            assert!(forbidden(k), "{k}");
        }
        assert!(!forbidden("RUST_BACKTRACE"));
    }
}
