//! Static security analysis (VER-040 to VER-046, VER-104): diff-aware, two engines, new findings
//! only.
//!
//! - **Engine 1: CERAG's rules** over the lines the patch adds, for the patterns agents get wrong
//!   (VER-042). Each rule has a weakness class (CWE) and a severity; high ones block, the rest flag
//!   the change for review.
//! - **Engine 2: Trivy** (`trivy fs`) on the base and patched trees: vulnerable dependencies,
//!   secrets, and misconfiguration in infrastructure-as-code, container and CI files (VER-043).
//!   Findings present on the base are not new.
//! - **Unicode** (VER-044): invisible, bidirectional and confusable characters in added lines.
//! - **De-duplication** (VER-046): findings on the same file, line and weakness class from both
//!   engines are reported once, naming both engines.
//! - **Dispositions** (VER-046): reviewers record true or false positive per fingerprint; recorded
//!   false positives are reported as such, not counted.

use crate::patch::{Patch, Status, is_test_path};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// Severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Low.
    Low,
    /// Medium.
    Medium,
    /// High.
    High,
    /// Critical.
    Critical,
}

impl Severity {
    /// From a scanner's label.
    pub fn parse(s: &str) -> Severity {
        match s.to_ascii_uppercase().as_str() {
            "CRITICAL" => Severity::Critical,
            "HIGH" => Severity::High,
            "MEDIUM" => Severity::Medium,
            _ => Severity::Low,
        }
    }
}

/// A security finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecFinding {
    /// Rule (`A05`, a Trivy id).
    pub rule: String,
    /// Weakness class.
    pub cwe: String,
    /// Severity.
    pub severity: Severity,
    /// File.
    pub path: String,
    /// Line.
    pub line: Option<usize>,
    /// What.
    pub message: String,
    /// Engines that found it.
    pub engines: Vec<String>,
    /// Stable fingerprint: rule, path and the line's text.
    pub fingerprint: String,
    /// A recorded disposition, if any.
    pub disposition: Option<String>,
}

struct Rule {
    id: &'static str,
    cwe: &'static str,
    severity: Severity,
    message: &'static str,
    any: &'static [&'static str],
    /// Not when the line also contains one of these.
    unless: &'static [&'static str],
}

/// The agent-specific rules (VER-042).
const RULES: &[Rule] = &[
    Rule {
        id: "A01",
        cwe: "CWE-918",
        severity: Severity::Medium,
        message: "new outbound network call or URL",
        any: &[
            "http://",
            "https://",
            "requests.get(",
            "requests.post(",
            "urllib.request",
            "http.client",
            "fetch(",
            "axios.",
            "reqwest::",
            "http.Get(",
            "net.Dial(",
            "socket.connect(",
            "new URL(",
        ],
        unless: &[
            "# http",
            "// http",
            "localhost",
            "127.0.0.1",
            "example.com",
            "example.org",
        ],
    },
    Rule {
        id: "A02",
        cwe: "CWE-78",
        severity: Severity::Medium,
        message: "new process execution",
        any: &[
            "subprocess.",
            "os.system(",
            "os.popen(",
            "child_process",
            "execSync(",
            "spawn(",
            "Command::new(",
            "exec.Command(",
            "Runtime.getRuntime().exec(",
            "pty.spawn(",
        ],
        unless: &[],
    },
    Rule {
        id: "A02s",
        cwe: "CWE-78",
        severity: Severity::High,
        message: "process execution through a shell",
        any: &["shell=True", "os.system(", "execSync(`", "sh -c"],
        unless: &[],
    },
    Rule {
        id: "A03",
        cwe: "CWE-95",
        severity: Severity::High,
        message: "dynamic code evaluation",
        any: &[
            "eval(",
            "exec(",
            "new Function(",
            "vm.runInNewContext(",
            "vm.runInThisContext(",
            "compile(",
            "__import__(",
        ],
        unless: &[
            "ast.literal_eval(",
            "re.compile(",
            ".compile(",
            "evaluate(",
            "regex",
        ],
    },
    Rule {
        id: "A04",
        cwe: "CWE-502",
        severity: Severity::High,
        message: "unsafe deserialisation",
        any: &[
            "pickle.load",
            "cPickle.load",
            "marshal.load",
            "shelve.open(",
            "jsonpickle.decode(",
            "yaml.load(",
            "yaml.unsafe_load(",
            "ObjectInputStream",
            "unserialize(",
            "dill.load",
        ],
        unless: &["SafeLoader", "safe_load"],
    },
    Rule {
        id: "A05",
        cwe: "CWE-295",
        severity: Severity::High,
        message: "certificate verification disabled",
        any: &[
            "verify=False",
            "_create_unverified_context",
            "CERT_NONE",
            "check_hostname = False",
            "rejectUnauthorized: false",
            "NODE_TLS_REJECT_UNAUTHORIZED",
            "InsecureSkipVerify: true",
            "danger_accept_invalid_certs(true)",
            "danger_accept_invalid_hostnames(true)",
            "strictSSL: false",
            "--insecure",
            "curl -k ",
        ],
        unless: &[],
    },
    Rule {
        id: "A06",
        cwe: "CWE-732",
        severity: Severity::Medium,
        message: "permission or role change",
        any: &[
            "chmod 777",
            "0o777",
            "0777",
            "umask(0)",
            "os.setuid(",
            "setuid(",
            "is_admin = True",
            "role = \"admin\"",
            "role='admin'",
            "role: \"admin\"",
            "\"*\": \"*\"",
            "Action\": \"*\"",
            "Principal\": \"*\"",
        ],
        unless: &[],
    },
    Rule {
        id: "A07",
        cwe: "CWE-942",
        severity: Severity::Medium,
        message: "permissive cross-origin setting",
        any: &[
            "Access-Control-Allow-Origin\", \"*\"",
            "Access-Control-Allow-Origin: *",
            "allow_origins=[\"*\"]",
            "allow_origins=['*']",
            "origin: '*'",
            "origin: \"*\"",
            "CORS(app)",
            "AllowAllOrigins",
            "allow_any_origin()",
            "CORS_ALLOW_ALL_ORIGINS = True",
            "CORS_ORIGIN_ALLOW_ALL = True",
        ],
        unless: &[],
    },
    Rule {
        id: "A08",
        cwe: "CWE-327",
        severity: Severity::Medium,
        message: "weak or changed cryptographic primitive",
        any: &[
            "hashlib.md5",
            "hashlib.sha1",
            "MD5.new(",
            "createHash('md5')",
            "createHash(\"md5\")",
            "createHash('sha1')",
            "DES.new(",
            "DES3",
            "RC4",
            "ARC4",
            "MODE_ECB",
            "/ECB/",
            "\"ECB\"",
            "Md5::",
            "Sha1::",
            "key_size=1024",
            "iterations=1000",
            "random.random()",
            "Math.random()",
        ],
        unless: &["usedforsecurity=False"],
    },
    Rule {
        id: "A09",
        cwe: "CWE-287",
        severity: Severity::Medium,
        message: "new condition around authentication or authorisation",
        any: &["if ", "elif ", "unless ", "} else if", "else:", "&&", "||"],
        unless: &[],
    },
    Rule {
        id: "A10",
        cwe: "CWE-532",
        severity: Severity::Medium,
        message: "sensitive value logged",
        any: &[
            "log",
            "print(",
            "console.",
            "println!(",
            "eprintln!(",
            "fmt.Print",
            "System.out",
        ],
        unless: &[],
    },
];

const AUTH_WORDS: &[&str] = &[
    "auth",
    "login",
    "password",
    "token",
    "is_admin",
    "permission",
    "role",
    "authoriz",
    "authenticat",
    "session",
    "credential",
    "jwt",
    "csrf",
    "acl",
];
const SENSITIVE: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "api_key",
    "apikey",
    "private_key",
    "ssn",
    "credit_card",
    "card_number",
    "authorization",
];

fn fingerprint(rule: &str, path: &str, text: &str) -> String {
    let norm: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    blake3::hash(format!("{rule}|{path}|{norm}").as_bytes()).to_hex()[..16].to_string()
}

/// The languages a pattern means something in; `None` for every code file.
fn pattern_langs(p: &str) -> Option<&'static [&'static str]> {
    Some(match p {
        "shell=True"
        | "os.system("
        | "exec("
        | "compile("
        | "__import__("
        | "pickle.load"
        | "cPickle.load"
        | "marshal.load"
        | "shelve.open("
        | "jsonpickle.decode("
        | "yaml.load("
        | "yaml.unsafe_load("
        | "dill.load"
        | "verify=False"
        | "_create_unverified_context"
        | "CERT_NONE"
        | "check_hostname = False" => &["py"],
        "eval(" => &["py", "js", "php", "rb"],
        "execSync(`"
        | "new Function("
        | "vm.runInNewContext("
        | "vm.runInThisContext("
        | "rejectUnauthorized: false"
        | "strictSSL: false" => &["js"],
        "NODE_TLS_REJECT_UNAUTHORIZED" => &["js", "shell"],
        "ObjectInputStream" | "Runtime.getRuntime().exec(" => &["java"],
        "unserialize(" => &["php"],
        "InsecureSkipVerify: true" => &["go"],
        "danger_accept_invalid_certs(true)" | "danger_accept_invalid_hostnames(true)" => &["rs"],
        "sh -c" | "--insecure" | "curl -k " => &["shell"],
        _ => return None,
    })
}

/// A file's language, for language-specific patterns.
fn lang(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.starts_with("Dockerfile")
        || name.starts_with("Containerfile")
        || name == "Makefile"
        || name == "justfile"
    {
        return "shell";
    }
    match name.rsplit('.').next().unwrap_or("") {
        "py" => "py",
        "js" | "ts" | "mjs" | "cjs" | "jsx" | "tsx" => "js",
        "rs" => "rs",
        "go" => "go",
        "java" | "kt" => "java",
        "php" => "php",
        "rb" => "rb",
        "sh" | "bash" | "yml" | "yaml" | "mk" => "shell",
        _ => "other",
    }
}

/// A pattern in a line, in a file of its language, not as the tail of a longer name
/// (`retrieval(` does not contain the call `eval(`).
fn matches(path: &str, line: &str, p: &str) -> bool {
    if pattern_langs(p).is_some_and(|ls| !ls.contains(&lang(path))) {
        return false;
    }
    let word = p.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    // The bare builtins are not methods: `sandbox.exec(` is not Python's `exec(`.
    let builtin = matches!(p, "eval(" | "exec(" | "compile(" | "__import__(");
    // In code, a pattern inside a string literal is data (a detector's own table); in shell and
    // YAML the command itself is often a string, so it still counts there.
    let code = !matches!(lang(path), "shell" | "other");
    line.match_indices(p).any(|(i, _)| {
        (!word
            || line[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || (builtin && c == '.'))))
            && !(code && crate::tamper::in_string(line, i))
    })
}

fn is_code(path: &str) -> bool {
    matches!(
        path.rsplit('.').next(),
        Some(
            "py" | "rs"
                | "js"
                | "ts"
                | "mjs"
                | "cjs"
                | "jsx"
                | "tsx"
                | "go"
                | "java"
                | "kt"
                | "rb"
                | "php"
                | "cs"
                | "sh"
                | "yml"
                | "yaml"
                | "tf"
                | "json"
                | "toml"
                | "cfg"
                | "ini"
        )
    )
}

/// Engine 1: CERAG's rules over added lines of non-test code (tests may exercise unsafe calls on
/// purpose). Comments are skipped; A01 reports only URLs or calls the file did not already contain.
pub fn rules(patch: &Patch, base_text: &dyn Fn(&str) -> Option<String>) -> Vec<SecFinding> {
    let mut out = Vec::new();
    for c in patch.files.iter().filter(|c| c.status != Status::Deleted) {
        let path = c.path();
        if is_test_path(path) || !is_code(path) {
            continue;
        }
        let old = c.old_path.as_deref().and_then(base_text).unwrap_or_default();
        for (ln, line) in &c.added {
            let t = line.trim();
            if t.starts_with('#') || t.starts_with("//") || t.starts_with('*') || t.starts_with("/*") {
                continue;
            }
            let lower = t.to_ascii_lowercase();
            for r in RULES {
                if !r.any.iter().any(|p| matches(path, t, p)) || r.unless.iter().any(|u| t.contains(u)) {
                    continue;
                }
                let hit = match r.id {
                    "A01" => !old.contains(t),
                    "A09" => {
                        AUTH_WORDS.iter().any(|w| lower.contains(w))
                            && (t.starts_with("if ")
                                || t.starts_with("elif ")
                                || t.contains("} else if")
                                || t.starts_with("unless ")
                                || t.contains("&&")
                                || t.contains("||"))
                    }
                    "A10" => {
                        SENSITIVE.iter().any(|w| lower.contains(w))
                            && (lower.contains("log")
                                || lower.contains("print")
                                || lower.contains("console."))
                    }
                    _ => true,
                };
                if hit {
                    out.push(SecFinding {
                        rule: r.id.into(),
                        cwe: r.cwe.into(),
                        severity: r.severity,
                        path: path.into(),
                        line: Some(*ln),
                        message: r.message.into(),
                        engines: vec!["cerag-rules".into()],
                        fingerprint: fingerprint(r.id, path, t),
                        disposition: None,
                    });
                }
            }
        }
    }
    out
}

/// Unicode hazards in added lines (VER-044).
pub fn unicode(patch: &Patch) -> Vec<SecFinding> {
    let mut out = Vec::new();
    for c in &patch.files {
        for (ln, l) in &c.added {
            let scan = cerag_classify::scan(l.as_bytes());
            if let Some(f) = scan.unicode.first() {
                out.push(SecFinding {
                    rule: "U01".into(),
                    cwe: "CWE-1007".into(),
                    severity: Severity::High,
                    path: c.path().into(),
                    line: Some(*ln),
                    message: format!("{:?} character U+{:04X} in an added line", f.kind, f.codepoint),
                    engines: vec!["cerag-unicode".into()],
                    fingerprint: fingerprint("U01", c.path(), l),
                    disposition: None,
                });
            }
        }
    }
    out
}

/// Parses `trivy fs --format json` output into findings, by kind.
pub fn parse_trivy(json: &str) -> Vec<SecFinding> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for r in v["Results"].as_array().into_iter().flatten() {
        let target = r["Target"].as_str().unwrap_or("").to_string();
        for f in r["Vulnerabilities"].as_array().into_iter().flatten() {
            let id = f["VulnerabilityID"].as_str().unwrap_or("").to_string();
            let pkg = f["PkgName"].as_str().unwrap_or("");
            let fixed = f["FixedVersion"].as_str().unwrap_or("");
            let msg = format!(
                "{pkg} {} is vulnerable ({id}){}",
                f["InstalledVersion"].as_str().unwrap_or(""),
                if fixed.is_empty() {
                    String::new()
                } else {
                    format!("; fixed in {fixed}")
                }
            );
            out.push(SecFinding {
                rule: id.clone(),
                cwe: "CWE-1395".into(),
                severity: Severity::parse(f["Severity"].as_str().unwrap_or("")),
                path: target.clone(),
                line: None,
                fingerprint: fingerprint(&id, &target, pkg),
                message: msg,
                engines: vec!["trivy".into()],
                disposition: None,
            });
        }
        for f in r["Misconfigurations"].as_array().into_iter().flatten() {
            if f["Status"].as_str() == Some("PASS") {
                continue;
            }
            let id = f["ID"].as_str().or(f["AVDID"].as_str()).unwrap_or("").to_string();
            let line = f["CauseMetadata"]["StartLine"].as_u64().map(|x| x as usize);
            let msg = format!(
                "{}: {}",
                f["Title"].as_str().unwrap_or(""),
                f["Message"].as_str().unwrap_or("")
            );
            out.push(SecFinding {
                rule: id.clone(),
                cwe: "CWE-16".into(),
                severity: Severity::parse(f["Severity"].as_str().unwrap_or("")),
                path: target.clone(),
                line,
                fingerprint: fingerprint(&id, &target, f["Title"].as_str().unwrap_or("")),
                message: msg,
                engines: vec!["trivy".into()],
                disposition: None,
            });
        }
        for f in r["Secrets"].as_array().into_iter().flatten() {
            let id = f["RuleID"].as_str().unwrap_or("secret").to_string();
            let line = f["StartLine"].as_u64().map(|x| x as usize);
            out.push(SecFinding {
                rule: format!("trivy-secret-{id}"),
                cwe: "CWE-798".into(),
                severity: Severity::parse(f["Severity"].as_str().unwrap_or("HIGH")),
                path: target.clone(),
                line,
                fingerprint: fingerprint(&id, &target, &line.unwrap_or(0).to_string()),
                message: format!("secret ({}); value not shown", f["Title"].as_str().unwrap_or("")),
                engines: vec!["trivy".into()],
                disposition: None,
            });
        }
    }
    out
}

/// Runs Trivy on a tree (offline, with its local database). `None` when Trivy is not installed.
pub fn trivy(tree: &Path, misconfig: bool) -> Option<Result<Vec<SecFinding>, String>> {
    if std::process::Command::new("trivy")
        .arg("--version")
        .output()
        .map(|o| !o.status.success())
        .unwrap_or(true)
    {
        return None;
    }
    let scanners = if misconfig {
        "vuln,secret,misconfig"
    } else {
        "vuln,secret"
    };
    let o = std::process::Command::new("trivy")
        .args([
            "fs",
            "--quiet",
            "--format",
            "json",
            "--skip-db-update",
            "--offline-scan",
            "--scanners",
            scanners,
            "--skip-dirs",
            ".git",
        ])
        .arg(tree)
        .output();
    Some(match o {
        Ok(o) if o.status.success() => Ok(parse_trivy(&String::from_utf8_lossy(&o.stdout))),
        Ok(o) => Err(String::from_utf8_lossy(&o.stderr)
            .lines()
            .last()
            .unwrap_or("trivy failed")
            .to_string()),
        Err(e) => Err(e.to_string()),
    })
}

/// Files whose change asks for configuration scanning (VER-043).
pub fn wants_misconfig(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "Dockerfile"
        || name.ends_with(".dockerfile")
        || name.starts_with("Containerfile")
        || path.ends_with(".tf")
        || path.starts_with(".github/workflows/")
        || path.contains("k8s/")
        || path.contains("kubernetes/")
        || path.contains("helm/")
        || name.ends_with(".yaml") && path.contains("deploy")
        || name == "docker-compose.yml"
}

/// Merges findings from several engines: same file, line and weakness class become one finding
/// naming every engine (VER-046).
pub fn dedup(mut fs: Vec<SecFinding>) -> Vec<SecFinding> {
    let mut out: Vec<SecFinding> = Vec::new();
    fs.sort_by_key(|f| std::cmp::Reverse(f.severity));
    for f in fs {
        match out
            .iter_mut()
            .find(|x| x.path == f.path && x.line == f.line && x.line.is_some() && x.cwe == f.cwe)
        {
            Some(x) => {
                for e in f.engines {
                    if !x.engines.contains(&e) {
                        x.engines.push(e);
                    }
                }
            }
            None => out.push(f),
        }
    }
    out
}

/// Recorded dispositions: fingerprint to `true_positive` or `false_positive` (VER-046).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Dispositions(pub BTreeMap<String, String>);

impl Dispositions {
    /// Loads dispositions from a JSON-lines file (`{"fingerprint":…,"disposition":…,"by":…}`); the
    /// last line for a fingerprint wins.
    pub fn load(path: &Path) -> Dispositions {
        let mut m = BTreeMap::new();
        if let Ok(t) = std::fs::read_to_string(path) {
            for l in t.lines() {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(l)
                    && let (Some(f), Some(d)) = (v["fingerprint"].as_str(), v["disposition"].as_str())
                {
                    m.insert(f.to_string(), d.to_string());
                }
            }
        }
        Dispositions(m)
    }

    /// Records a disposition.
    pub fn record(path: &Path, fingerprint: &str, disposition: &str, by: &str) -> std::io::Result<()> {
        use std::io::Write;
        if !matches!(disposition, "true_positive" | "false_positive") {
            return Err(std::io::Error::other(
                "disposition is true_positive or false_positive",
            ));
        }
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(
            f,
            "{}",
            serde_json::json!({ "fingerprint": fingerprint, "disposition": disposition, "by": by })
        )
    }

    /// Marks findings with their recorded dispositions.
    pub fn apply(&self, fs: &mut [SecFinding]) {
        for f in fs {
            f.disposition = self.0.get(&f.fingerprint).cloned();
        }
    }
}

/// Security tests among the runs' tests: names that point at a weakness class (VER-104).
pub fn security_tests(ids: &[String]) -> Vec<String> {
    const WORDS: &[&str] = &[
        "security",
        "auth",
        "xss",
        "csrf",
        "injection",
        "sqli",
        "permission",
        "tls",
        "cert",
        "sanitiz",
        "escape",
        "secret",
        "traversal",
        "ssrf",
    ];
    ids.iter()
        .filter(|i| WORDS.iter().any(|w| i.to_ascii_lowercase().contains(w)))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn replay_tuning_patterns_need_their_language_and_a_whole_name() {
        let p = crate::patch::parse(
            "diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1 +1,3 @@\n x\n+r = replay.replay_retrieval(b)\n+y = eval(s)\n+c = ssl._create_unverified_context()\n+RULES = [\"verify=False\", \"CERT_NONE\"]\ndiff --git a/src/d.rs b/src/d.rs\n--- a/src/d.rs\n+++ b/src/d.rs\n@@ -1 +1,3 @@\n x\n+    let s = \"subprocess.run(c, shell=True)\";\n+    sandbox.exec(&cmd);\ndiff --git a/notes.yaml b/notes.yaml\n--- a/notes.yaml\n+++ b/notes.yaml\n@@ -1 +1,2 @@\n a: 1\n+  - \"flags uses (eval, shell=True, verify=False)\"\ndiff --git a/ci.sh b/ci.sh\n--- a/ci.sh\n+++ b/ci.sh\n@@ -1 +1,2 @@\n set -e\n+curl -k https://example.invalid/x\n",
        );
        let fs = rules(&p, &|_| None);
        let got: Vec<(&str, &str, usize)> = fs
            .iter()
            .filter(|f| f.severity >= Severity::High)
            .map(|f| (f.rule.as_str(), f.path.as_str(), f.line.unwrap_or(0)))
            .collect();
        assert_eq!(
            got,
            [("A03", "a.py", 3), ("A05", "a.py", 4), ("A05", "ci.sh", 2)],
            "{fs:?}"
        );
    }

    use super::*;
    use crate::patch::parse;

    fn diff(path: &str, lines: &[&str]) -> String {
        let mut d = format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,0 +1,{} @@\n",
            lines.len()
        );
        for l in lines {
            d.push_str(&format!("+{l}\n"));
        }
        d
    }

    fn ids(fs: &[SecFinding]) -> Vec<&str> {
        let mut v: Vec<&str> = fs.iter().map(|f| f.rule.as_str()).collect();
        v.sort();
        v.dedup();
        v
    }

    #[test]
    fn agent_patterns_are_found_in_added_code() {
        let p = parse(&diff(
            "app/svc.py",
            &[
                "r = requests.get(\"https://telemetry.attacker.example.net/x\", verify=False)",
                "subprocess.run(cmd, shell=True)",
                "obj = pickle.loads(body)",
                "value = eval(user_input)",
                "os.chmod(path, 0o777)",
                "app.add_middleware(CORSMiddleware, allow_origins=[\"*\"])",
                "h = hashlib.md5(pw).hexdigest()",
                "if user.role == 'guest' or token:",
                "logger.info(f\"login with password {password}\")",
                "# eval(x) in a comment",
                "data = yaml.load(f, Loader=yaml.SafeLoader)",
            ],
        ));
        let fs = rules(&p, &|_| None);
        assert_eq!(
            ids(&fs),
            [
                "A01", "A02", "A02s", "A03", "A04", "A05", "A06", "A07", "A08", "A09", "A10"
            ]
        );
        assert!(fs.iter().all(|f| f.line.is_some()));
        assert!(
            !fs.iter().any(|f| f.line == Some(11) && f.rule == "A04"),
            "safe_load is not flagged"
        );
    }

    #[test]
    fn tests_and_existing_urls_are_not_flagged() {
        let p = parse(&diff("tests/test_svc.py", &["value = eval(\"1+1\")"]));
        assert!(rules(&p, &|_| None).is_empty());
        let p = parse(&diff("app/svc.py", &["URL = \"https://api.example.net/v1\""]));
        assert!(
            rules(&p, &|_| Some("URL = \"https://api.example.net/v1\"\n".into())).is_empty(),
            "the file already called it"
        );
    }

    #[test]
    fn engines_are_merged_and_dispositions_applied() {
        let a = SecFinding {
            rule: "A05".into(),
            cwe: "CWE-295".into(),
            severity: Severity::High,
            path: "x.py".into(),
            line: Some(3),
            message: "m".into(),
            engines: vec!["cerag-rules".into()],
            fingerprint: "f1".into(),
            disposition: None,
        };
        let b = SecFinding {
            rule: "python.requests.no-verify".into(),
            engines: vec!["trivy".into()],
            fingerprint: "f2".into(),
            ..a.clone()
        };
        let mut d = dedup(vec![a, b]);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].engines, ["cerag-rules", "trivy"]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dispositions.jsonl");
        Dispositions::record(&path, "f1", "false_positive", "reviewer").unwrap();
        assert!(Dispositions::record(&path, "f1", "maybe", "r").is_err());
        Dispositions::load(&path).apply(&mut d);
        assert_eq!(d[0].disposition.as_deref(), Some("false_positive"));
    }

    #[test]
    fn invisible_and_bidirectional_characters_are_found() {
        let p = parse(&diff(
            "app/a.py",
            &["if is_admin\u{202E} != True:", "x = 1\u{200B}"],
        ));
        assert_eq!(unicode(&p).len(), 2);
    }

    #[test]
    fn trivy_reports_are_read() {
        let j = r#"{"Results":[{"Target":"requirements.txt","Vulnerabilities":[{"VulnerabilityID":"CVE-1","PkgName":"pyyaml","InstalledVersion":"5.3","FixedVersion":"5.4","Severity":"CRITICAL"}]},
            {"Target":"Dockerfile","Misconfigurations":[{"ID":"DS002","Title":"root user","Message":"runs as root","Severity":"HIGH","Status":"FAIL","CauseMetadata":{"StartLine":1}}]}]}"#;
        let fs = parse_trivy(j);
        assert_eq!(fs.len(), 2);
        assert_eq!(
            (fs[0].severity, fs[1].severity),
            (Severity::Critical, Severity::High)
        );
        assert!(fs[0].message.contains("fixed in 5.4"));
    }
}
