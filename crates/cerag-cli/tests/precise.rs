//! Run the pinned indexers on trusted local fixtures and check the production sandbox path.

use cerag_link::scip;
use cerag_verify::runner::{HostRunner, Runner};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Sample {
    language: &'static str,
    executable: PathBuf,
    version: &'static str,
    args: Vec<&'static str>,
}

fn samples() -> Vec<Sample> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        eprintln!("skipping pinned indexers: HOME is absent");
        return vec![];
    };
    let node = Path::new("/opt/homebrew/bin/node");
    let npm = home.join(".cerag-tools/npm/node_modules");
    let mut samples = vec![Sample {
        language: "rust",
        executable: home.join(".rustup/toolchains/1.99.0-aarch64-apple-darwin/bin/rust-analyzer"),
        version: "1.99.0",
        args: vec!["scip", ".", "--output", "{output}"],
    }];
    if node.is_file() {
        samples.extend([
            Sample {
                language: "python",
                executable: npm.join(".bin/scip-python"),
                version: "0.6.8",
                args: vec![
                    "index",
                    "--project-name",
                    "{name}",
                    "--project-version",
                    "{version}",
                    "--output",
                    "{output}",
                ],
            },
            Sample {
                language: "js",
                executable: npm.join(".bin/scip-typescript"),
                version: "0.6.2",
                args: vec!["index", "--infer-tsconfig", "--output", "{output}"],
            },
        ]);
    } else {
        eprintln!("skipping Python and TS/JS indexers: Node is absent");
    }
    samples.retain(|s| {
        if s.executable.is_file() {
            return true;
        }
        eprintln!("skipping {}: {} is absent", s.language, s.executable.display());
        false
    });
    samples
}

fn copy_fixture(src: &Path, dest: &Path) {
    std::fs::create_dir_all(dest).unwrap();
    for e in std::fs::read_dir(src).unwrap() {
        let e = e.unwrap();
        let target = dest.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_fixture(&e.path(), &target);
        } else if e.file_name() != "index.scip" {
            std::fs::copy(e.path(), &target).unwrap();
        }
    }
}

fn fixture(dir: &Path, sample: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/eval/bp46/fixtures")
        .join(sample);
    copy_fixture(&path, dir);
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[test]
#[ignore = "runs the locally installed compiler indexers on checked fixtures"]
fn pinned_host_indexers() {
    for sample in samples() {
        let tree = tempfile::tempdir().unwrap();
        let dir = tree.path().canonicalize().unwrap();
        fixture(&dir, sample.language);
        let exe = quote(&sample.executable.display().to_string());
        let prefix = "PATH=/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:\"$PATH\" CARGO_NET_OFFLINE=true";
        let version = HostRunner
            .run(&dir, &format!("{prefix} {exe} --version"))
            .unwrap();
        if version.code != Some(0) {
            eprintln!(
                "skipping {}: version probe failed ({:?})",
                sample.language, version.code
            );
            continue;
        }
        assert!(
            version.text.split_whitespace().any(|s| s == sample.version),
            "{}",
            version.text
        );
        let args: Vec<_> = sample
            .args
            .iter()
            .map(|&a| {
                quote(match a {
                    "{name}" => "bp46-precise-fixture",
                    "{version}" => "0.1.0",
                    "{output}" => "index.scip",
                    other => other,
                })
            })
            .collect();
        let out = HostRunner
            .run(&dir, &format!("{prefix} {exe} {}", args.join(" ")))
            .unwrap();
        assert_eq!(out.code, Some(0), "{}", out.text);
        let index = scip::decode(&std::fs::read(dir.join("index.scip")).unwrap()).unwrap();
        assert!(
            scip::root_matches(&index.project_root, &dir),
            "{}",
            index.project_root
        );
        assert!(!index.documents.is_empty());
        println!(
            "{} {}: {} documents in {} ms",
            sample.language,
            sample.version,
            index.documents.len(),
            out.wall_ms
        );
    }
}

fn cli(home: &Path, dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cerag"))
        .current_dir(dir)
        .env("CERAG_HOME", home)
        .env("CARGO_NET_OFFLINE", "true")
        .env_remove("CERAG_LOG")
        .args(args)
        .output()
        .unwrap()
}

fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn git(dir: &Path, args: &[&str]) {
    success(
        cerag_git::git_command(Some(dir))
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap(),
    );
}

fn commit(dir: &Path, desc: &str) {
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", desc]);
}

fn registry(path: &Path, samples: &[Sample]) {
    let tools: Vec<_> = samples
        .iter()
        .map(|s| {
            let read_allow = if s.language == "rust" {
                vec![]
            } else {
                vec![s.executable.parent().unwrap().parent().unwrap()]
            };
            json!({"language": s.language, "executable": s.executable,
            "version": s.version, "args": s.args, "read_allow": read_allow})
        })
        .collect();
    std::fs::write(
        path,
        serde_json::to_vec(&json!({"version": 1, "indexers": tools})).unwrap(),
    )
    .unwrap();
}

fn attach(home: &Path, root: &Path, registry: &Path) -> Value {
    let output = success(cli(
        home,
        root,
        &["graph", "precise", "--registry", registry.to_str().unwrap()],
    ));
    serde_json::from_str(&output).unwrap()
}

#[test]
#[ignore = "needs the local sandbox launcher and all pinned indexers for the attachment measurement"]
fn sandboxed_attachment_measurement() {
    let samples = samples();
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("state");
    let reg = tmp.path().join("registry.json");
    registry(&reg, &samples);
    let mut validated = 0;
    let mut attached = 0;
    for sample in &samples {
        let root = tmp.path().join(sample.language);
        fixture(&root, sample.language);
        git(&root, &["init", "-q"]);
        commit(&root, "fixture");
        let validation = cli(&home, &root, &["buildenv", "validate", "--offline", "--snapshot"]);
        println!(
            "{} validation: {}",
            sample.language,
            String::from_utf8_lossy(&validation.stdout)
        );
        if !validation.status.success() {
            eprintln!(
                "{} validation stderr: {}",
                sample.language,
                String::from_utf8_lossy(&validation.stderr)
            );
            continue;
        }
        validated += 1;
        success(cli(&home, &root, &["index"]));
        let report = attach(&home, &root, &reg);
        println!("{} attachment: {report}", sample.language);
        if report["projects"][0]["documents"].as_u64().unwrap_or_default() > 0 {
            attached += 1;
            let noop = attach(&home, &root, &reg);
            println!("{} no-op: {noop}", sample.language);
            assert_eq!(noop["indexer_runs"], 0);
            assert_eq!(noop["documents_reingested"], 0);
            assert_eq!(noop["documents_written"], 0);
        }
    }
    println!(
        "projects attached: {attached}/{validated}; attempted: {}",
        samples.len()
    );
    if samples.len() == 3 {
        assert_eq!(
            validated, 3,
            "all three builds should validate with the host launcher"
        );
        assert_eq!(attached, 3, "all three validated projects should attach");
    }
}

#[test]
#[ignore = "needs sandbox and Rust toolchain for the three-project incremental measurement"]
fn sandboxed_incremental_measurement() {
    let samples = samples();
    if !samples.iter().any(|s| s.language == "rust") {
        eprintln!("skipping incremental measurement: pinned Rust indexer absent");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("state");
    let root = tmp.path().join("repo");
    let reg = tmp.path().join("registry.json");
    registry(&reg, &samples);
    for name in ["provider", "client", "independent"] {
        let dir = root.join(name);
        fixture(&dir, "rust");
        let dependencies = if name == "client" {
            "\n[dependencies]\nprovider = { path = \"../provider\" }\n"
        } else {
            ""
        };
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{dependencies}"),
        )
        .unwrap();
        let dependency_lock = if name == "client" {
            "dependencies = [\"provider\"]\n\n[[package]]\nname = \"provider\"\nversion = \"0.1.0\"\n"
        } else {
            ""
        };
        std::fs::write(
            dir.join("Cargo.lock"),
            format!("version = 4\n\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n{dependency_lock}"),
        )
        .unwrap();
    }
    let provider = root.join("provider/src/lib.rs");
    let body = "pub fn api() -> i32 { private() }\nfn private() -> i32 { 1 }\n#[test] fn check() { assert!(api() > 0); }\n";
    std::fs::write(&provider, body).unwrap();
    std::fs::write(
        root.join("client/src/lib.rs"),
        "pub fn run() -> i32 { provider::api() }\n#[test] fn check() { assert!(run() > 0); }\n",
    )
    .unwrap();
    git(&root, &["init", "-q"]);
    commit(&root, "baseline");
    for project in ["provider", "client", "independent"] {
        success(cli(
            &home,
            &root,
            &[
                "buildenv",
                "validate",
                "--offline",
                "--snapshot",
                "--project",
                project,
            ],
        ));
    }
    let measure = |label: &str, runs| {
        success(cli(&home, &root, &["index"]));
        let result = attach(&home, &root, &reg);
        println!("{label}: {result}");
        assert_eq!(result["indexer_runs"], runs);
        assert!(
            result["projects"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| p["failure"].is_null())
        );
    };
    measure("initial", 3);
    measure("no-op", 0);
    std::fs::write(&provider, body.replace("{ 1 }", "{ 2 }")).unwrap();
    commit(&root, "private body");
    measure("private body", 1);
    std::fs::write(
        &provider,
        body.replace("pub fn api()", "pub const fn api()")
            .replace("fn private()", "const fn private()"),
    )
    .unwrap();
    commit(&root, "public signature");
    measure("public signature", 2);
}

#[test]
#[ignore = "needs the local sandbox launcher to exercise enforcement on a live server process"]
fn sandboxed_live_server_memory() {
    use cerag_sandbox::{Command, Killed, Limits, LocalDriver, Sandbox, SandboxSpec};
    use std::time::Duration;

    let tmp = tempfile::tempdir().unwrap();
    fixture(tmp.path(), "rust");
    // A sleeper stands in for an unresponsive server. Its minimum resident size exceeds 1 MiB.
    let launcher = env!("CARGO_BIN_EXE_cerag");
    let driver = LocalDriver::new(vec![launcher.into(), "sandbox-launch".into()]).unwrap();
    let mut sb = driver.open(&SandboxSpec::new(tmp.path())).unwrap();
    let controls = sb
        .exec(&Command::new(["/usr/bin/true"]), &Limits::default())
        .unwrap();
    if !controls.ok() {
        eprintln!(
            "skipping live memory enforcement: local sandbox unavailable, code {:?}: {}",
            controls.code, controls.stderr.text
        );
        return;
    }
    let mut command = Command::new([launcher, "__lsp-session"]);
    // The supervisor launches the fixture process itself under the same process-group limit.
    let server = tmp.path().join("sleep-server");
    std::fs::write(&server, "#!/bin/sh\nexec /bin/sleep 10\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o700)).unwrap();
    command.stdin = serde_json::to_vec(&json!({
        "executable": server, "clangd": false, "path": "src/lib.rs", "line": 5, "column": 4, "op": "definition"
    })).unwrap();
    let limits = Limits {
        memory_bytes: 1 << 20,
        wall: Duration::from_secs(5),
        ..Limits::default()
    };
    let result = sb.exec(&command, &limits).unwrap();
    if cfg!(target_os = "macos") {
        assert_eq!(result.killed, Some(Killed::Memory), "{result:?}");
    } else {
        assert!(!result.ok(), "{result:?}"); // RLIMIT_AS can refuse the launcher before RSS polling.
    }
}

#[test]
fn unavailable_indexer_keeps_the_published_syntactic_generation() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("state");
    let root = tmp.path().join("repo");
    fixture(&root, "rust");
    git(&root, &["init", "-q"]);
    commit(&root, "fixture");
    success(cli(&home, &root, &["index"]));
    let root = root.canonicalize().unwrap();
    let index = cerag_catalog::Index::open(home.join("index")).unwrap();
    let name = format!("local:{}", root.display());
    let before = index.catalog.resolve(&name, "HEAD").unwrap().unwrap();
    let cfg = tmp.path().join("registry.json");
    registry(
        &cfg,
        &[Sample {
            language: "rust",
            executable: tmp.path().join("missing-indexer"),
            version: "1.99.0",
            args: vec!["scip", ".", "--output", "{output}"],
        }],
    );
    let report = attach(&home, &root, &cfg);
    assert_eq!(report["projects"][0]["failure"], "unavailable");
    assert_eq!(report["indexer_runs"], 0);
    assert_eq!(report["generation"], before.generation);
    assert_eq!(index.catalog.resolve(&name, "HEAD").unwrap().unwrap(), before);
    let dir = cerag_buildenv::store::Store::new(&home, &root);
    assert!(
        std::fs::read_to_string(dir.dir().join("precise.jsonl"))
            .unwrap()
            .contains("unavailable")
    );
}

#[test]
#[ignore = "needs Seatbelt and clangd for the dirty-overlay end-to-end check"]
fn sandboxed_dirty_overlay_navigation() {
    let server = "/usr/bin/clangd";
    if !Path::new(server).is_file() {
        eprintln!("skipping live overlay: clangd absent");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("state");
    let root = tmp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let check = cli(
        &home,
        &root,
        &["sandbox", "run", "--workspace", ".", "--", "/usr/bin/true"],
    );
    let sandbox_result: Value = serde_json::from_slice(&check.stdout).unwrap_or_default();
    if !check.status.success() || sandbox_result["code"] != 0 {
        eprintln!(
            "skipping live overlay: sandbox launcher unavailable: {}",
            String::from_utf8_lossy(&check.stdout)
        );
        return;
    }
    let file = root.join("sample.c");
    let base = "int add(int a) { return a + 1; }\nint run(void) { return add(1); }\n";
    std::fs::write(&file, base).unwrap();
    git(&root, &["init", "-q"]);
    commit(&root, "fixture");
    success(cli(&home, &root, &["index"]));

    let ask = |method| {
        cli(
            &home,
            &root,
            &["graph", "live", method, "sample.c", "1", "23", "--server", server],
        )
    };
    let clean = ask("definition");
    assert!(!clean.status.success());
    assert!(String::from_utf8_lossy(&clean.stderr).contains("overlay is clean"));

    // The definition only exists in the dirty overlay.
    std::fs::write(&file, base.replace("add", "inc")).unwrap();
    let def: Value = serde_json::from_str(&success(ask("definition"))).unwrap();
    assert_eq!(def["tier"], "exact");
    assert_eq!(def["answer"][0]["uri"], "sample.c");
    assert_eq!(def["answer"][0]["range"]["start"]["line"], 0);
    let refs: Value = serde_json::from_str(&success(ask("references"))).unwrap();
    assert_eq!(refs["tier"], "exact");
    assert!(refs["answer"].as_array().is_some_and(|a| a.len() >= 2));
    let hover: Value = serde_json::from_str(&success(ask("hover"))).unwrap();
    assert!(hover["answer"]["contents"].to_string().contains("inc"));
}
