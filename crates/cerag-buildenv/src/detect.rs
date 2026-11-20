//! Recipe detection (ING-070), in order: `.cerag.yaml`, CI workflow definitions, development
//! containers, tool-version files, ecosystem conventions. Each source gives a partial recipe; the
//! first source that has a field wins it.
//!
//! - **CI.** GitHub Actions workflows and `.gitlab-ci.yml`. Run steps are classified as install,
//!   build, test, lint, format check or type check by the commands they run. Lines that use
//!   secrets are dropped; jobs with service containers are skipped, and the services are recorded.
//!   `setup-*` actions give toolchain versions, including from a build matrix.
//! - **Development containers.** The image and features give toolchains; the create commands give
//!   the install step.
//! - **Conventions.** Manifests and lockfiles: Cargo, npm, pnpm, Yarn, Bun, pip, uv, Poetry, Go,
//!   Maven, Gradle, and a Makefile's `test` target.
//!
//! Nothing here runs repository code: everything is read as text.

use crate::{Field, Recipe, Source};
use serde_norway::Value;
use std::path::Path;

/// What detection found.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Detection {
    /// The merged recipe.
    pub recipe: Recipe,
    /// Each source's partial recipe, in order.
    pub sources: Vec<(Source, Recipe)>,
    /// Problems and things skipped, for people to read.
    pub notes: Vec<String>,
}

fn read(ws: &Path, rel: &str) -> Option<String> {
    let p = ws.join(rel);
    // Never follow a link out of the repository.
    if std::fs::symlink_metadata(&p).ok()?.file_type().is_symlink() {
        return None;
    }
    let bytes = std::fs::read(&p).ok()?;
    if bytes.len() > 1 << 20 {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Detects a recipe for the repository at `ws`.
pub fn detect(ws: &Path) -> Detection {
    let mut d = Detection::default();
    let parts = [
        (Source::Config, config(ws, &mut d.notes)),
        (Source::Ci, ci(ws, &mut d.notes)),
        (Source::Devcontainer, devcontainer(ws, &mut d.notes)),
        (Source::ToolVersions, tool_versions(ws)),
        (Source::Convention, conventions(ws)),
    ];
    for (src, r) in parts {
        if r != Recipe::default() {
            d.recipe.fill_from(&r, src);
            d.sources.push((src, r));
        }
    }
    if d.recipe.registries.is_empty() {
        d.recipe.registries = registries_for(d.recipe.package_manager.as_deref());
    }
    d
}

/// The public registries for a package manager.
pub fn registries_for(pm: Option<&str>) -> Vec<String> {
    let r: &[&str] = match pm {
        Some("pip" | "uv" | "poetry") => &["pypi.org", "files.pythonhosted.org"],
        Some("npm" | "pnpm" | "yarn" | "bun") => &["registry.npmjs.org", "registry.yarnpkg.com"],
        Some("cargo") => &["index.crates.io", "static.crates.io"],
        Some("go") => &["proxy.golang.org", "sum.golang.org", "storage.googleapis.com"],
        Some("maven" | "gradle") => &[
            "repo.maven.apache.org",
            "repo1.maven.org",
            "plugins.gradle.org",
            "services.gradle.org",
        ],
        _ => &[],
    };
    r.iter().map(|s| s.to_string()).collect()
}

fn config(ws: &Path, notes: &mut Vec<String>) -> Recipe {
    let mut r = Recipe::default();
    let Some(text) = read(ws, ".cerag.yaml") else {
        return r;
    };
    let cfg = match cerag_core::config::parse_yaml(&text) {
        Ok(c) => c,
        Err(e) => {
            notes.push(format!(".cerag.yaml: {e}"));
            return r;
        }
    };
    let b = cfg.build;
    for (f, v) in [
        (Field::Install, b.install),
        (Field::Build, b.build),
        (Field::Test, b.test),
        (Field::TestTargeted, b.test_targeted),
        (Field::Lint, b.lint),
        (Field::FormatCheck, b.format_check),
        (Field::Typecheck, b.typecheck),
    ] {
        if let Some(c) = v {
            r.set(f, c, Source::Config);
        }
    }
    r.registries = b.network.registries;
    r.environment = b.environment;
    r
}

/// Classifies one command line.
pub fn classify(cmd: &str) -> Option<Field> {
    let c = format!(" {} ", cmd.trim().to_ascii_lowercase());
    let any = |ws: &[&str]| ws.iter().any(|w| c.contains(w));
    if any(&[
        " --check",
        " --diff",
        "fmt --check",
        "gofmt -l",
        "prettier -c",
        "ruff format --check",
    ]) && any(&["black", "fmt", "prettier", "ruff format", "isort", "gofmt"])
    {
        return Some(Field::FormatCheck);
    }
    if any(&[
        " mypy",
        " pyright",
        " tsc ",
        " tsc --",
        "cargo check",
        " typecheck",
    ]) {
        return Some(Field::Typecheck);
    }
    if any(&[
        " ruff check",
        " flake8",
        " pylint ",
        " eslint",
        "clippy",
        "golangci-lint",
        " npm run lint",
        " pnpm lint",
        " yarn lint",
        " make lint",
    ]) {
        return Some(Field::Lint);
    }
    if any(&[
        " pytest",
        " tox ",
        " tox -",
        " nox",
        "make test",
        "make ci ",
        "make check",
        "cargo test",
        "cargo nextest",
        "go test",
        "npm test",
        "npm run test",
        "pnpm test",
        "pnpm run test",
        "yarn test",
        " jest",
        " vitest",
        "mvn test",
        "mvn -b test",
        " verify ",
        "gradlew test",
        "gradle test",
        " ctest",
        "unittest",
        "node --test",
        "bun test",
    ]) {
        return Some(Field::Test);
    }
    if any(&[
        "pip install",
        "uv sync",
        "uv pip install",
        "poetry install",
        "npm ci",
        "npm install",
        "pnpm install",
        "yarn install",
        " yarn ",
        "bun install",
        "bundle install",
        "go mod download",
        "cargo fetch",
        "make init",
        "make install",
        "make deps",
        "pipenv install",
        "pdm install",
    ]) || c.trim() == "make"
    {
        return Some(Field::Install);
    }
    if any(&[
        "cargo build",
        "npm run build",
        "pnpm build",
        "pnpm run build",
        "yarn build",
        "go build",
        "make build",
        "python -m build",
        "mvn package",
        "gradlew build",
        "cmake --build",
    ]) {
        return Some(Field::Build);
    }
    None
}

fn s(v: &Value) -> Option<String> {
    match v {
        Value::String(x) => Some(x.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Sequence(xs)) => xs.iter().filter_map(s).collect(),
        Some(v) => s(v).into_iter().collect(),
        None => Vec::new(),
    }
}

/// Resolves `${{ matrix.KEY }}` from a job's matrix; other expressions are dropped.
fn versions(raw: &str, job: &Value) -> Vec<String> {
    let t = raw.trim();
    if let Some(inner) = t.strip_prefix("${{").and_then(|x| x.strip_suffix("}}")) {
        let key = inner.trim().strip_prefix("matrix.").unwrap_or("");
        return strings(
            job.get("strategy")
                .and_then(|s| s.get("matrix"))
                .and_then(|m| m.get(key)),
        )
        .into_iter()
        .filter(|v| !v.contains("dev") && !v.starts_with("pypy"))
        .collect();
    }
    if t.contains("${{") {
        Vec::new()
    } else {
        vec![t.to_string()]
    }
}

const SETUP: &[(&str, &str, &str)] = &[
    ("actions/setup-python", "python-version", "python"),
    ("actions/setup-node", "node-version", "node"),
    ("actions/setup-go", "go-version", "go"),
    ("actions/setup-java", "java-version", "java"),
    ("dtolnay/rust-toolchain", "toolchain", "rust"),
    ("actions-rs/toolchain", "toolchain", "rust"),
];

fn ci(ws: &Path, notes: &mut Vec<String>) -> Recipe {
    let mut r = Recipe::default();
    let mut files: Vec<String> = std::fs::read_dir(ws.join(".github/workflows"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n.ends_with(".yml") || n.ends_with(".yaml"))
                .collect()
        })
        .unwrap_or_default();
    // Workflows named for tests first.
    files.sort_by_key(|n| {
        (
            !(n.contains("test") || n.contains("ci") || n.contains("check")),
            n.clone(),
        )
    });
    for name in files {
        let rel = format!(".github/workflows/{name}");
        let Some(text) = read(ws, &rel) else { continue };
        let doc: Value = match serde_norway::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                notes.push(format!("{rel}: {e}"));
                continue;
            }
        };
        let Some(Value::Mapping(jobs)) = doc.get("jobs") else {
            continue;
        };
        let mut jobs: Vec<(String, &Value)> = jobs.iter().filter_map(|(k, v)| Some((s(k)?, v))).collect();
        jobs.sort_by_key(|(k, _)| (!k.contains("test"), k.clone()));
        for (job_name, job) in jobs {
            if let Some(Value::Mapping(services)) = job.get("services") {
                for (k, _) in services {
                    if let Some(k) = s(k)
                        && !r.services.contains(&k)
                    {
                        r.services.push(k);
                    }
                }
                notes.push(format!(
                    "{rel}: job {job_name} skipped: it needs service containers"
                ));
                continue;
            }
            let Some(Value::Sequence(steps)) = job.get("steps") else {
                continue;
            };
            for step in steps {
                if let Some(uses) = step.get("uses").and_then(s) {
                    for (action, key, tool) in SETUP {
                        if uses.starts_with(action) && !r.toolchain.contains_key(*tool) {
                            let v = step
                                .get("with")
                                .and_then(|w| w.get(*key))
                                .and_then(s)
                                .map(|v| versions(&v, job))
                                .unwrap_or_default();
                            if !v.is_empty() {
                                r.toolchain.insert(tool.to_string(), v);
                            }
                        }
                    }
                }
                let Some(run) = step.get("run").and_then(s) else {
                    continue;
                };
                let lines: Vec<&str> = run
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .collect();
                if lines.iter().any(|l| l.contains("secrets.")) {
                    notes.push(format!(
                        "{rel}: a step of job {job_name} uses secrets and was skipped"
                    ));
                    continue;
                }
                let Some(field) = lines.iter().find_map(|l| classify(l)) else {
                    continue;
                };
                if r.get(field).is_none() && !lines.iter().any(|l| l.contains("${{")) {
                    r.set(field, lines.join(" && "), Source::Ci);
                }
            }
        }
    }
    if let Some(text) = read(ws, ".gitlab-ci.yml")
        && let Ok(Value::Mapping(doc)) = serde_norway::from_str::<Value>(&text)
    {
        for (k, job) in &doc {
            let name = s(k).unwrap_or_default();
            if name.starts_with('.') || job.get("services").is_some() {
                continue;
            }
            let script = strings(job.get("script"));
            if script.iter().any(|l| l.contains('$')) {
                continue;
            }
            if let Some(field) = script.iter().find_map(|l| classify(l))
                && r.get(field).is_none()
            {
                r.set(field, script.join(" && "), Source::Ci);
            }
            if let Some(img) = job.get("image").and_then(s) {
                image_toolchain(&img, &mut r);
            }
        }
    }
    r
}

/// Toolchain from a container image name (`python:3.12-slim`, `mcr.microsoft.com/devcontainers/python:3.12`).
fn image_toolchain(image: &str, r: &mut Recipe) {
    let last = image.rsplit('/').next().unwrap_or(image);
    let (name, tag) = last.split_once(':').unwrap_or((last, ""));
    let tool = match name {
        "python" => "python",
        "node" | "javascript-node" | "typescript-node" => "node",
        "golang" | "go" => "go",
        "rust" => "rust",
        "java" | "eclipse-temurin" | "openjdk" => "java",
        "ruby" => "ruby",
        _ => return,
    };
    let version = tag
        .split('-')
        .next()
        .unwrap_or("")
        .trim_start_matches(|c: char| !c.is_ascii_digit());
    if !version.is_empty() && !r.toolchain.contains_key(tool) {
        r.toolchain.insert(tool.into(), vec![version.to_string()]);
    }
}

/// JSON with comments, as development-container files are written.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_str = false;
    while let Some(c) = chars.next() {
        if in_str {
            out.push(c);
            if c == '\\' {
                if let Some(n) = chars.next() {
                    out.push(n);
                }
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_str = true;
                out.push(c);
            }
            ('/', Some('/')) => {
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            ('/', Some('*')) => {
                chars.next();
                let mut prev = ' ';
                for n in chars.by_ref() {
                    if prev == '*' && n == '/' {
                        break;
                    }
                    prev = n;
                }
            }
            _ => out.push(c),
        }
    }
    // Trailing commas.

    out.replace(",\n}", "\n}").replace(",\n]", "\n]")
}

fn devcontainer(ws: &Path, notes: &mut Vec<String>) -> Recipe {
    let mut r = Recipe::default();
    let Some((rel, text)) = [".devcontainer/devcontainer.json", ".devcontainer.json"]
        .iter()
        .find_map(|p| read(ws, p).map(|t| (p.to_string(), t)))
    else {
        return r;
    };
    let v: serde_json::Value = match serde_json::from_str(&strip_jsonc(&text)) {
        Ok(v) => v,
        Err(e) => {
            notes.push(format!("{rel}: {e}"));
            return r;
        }
    };
    r.environment = Some(rel);
    if let Some(img) = v.get("image").and_then(|x| x.as_str()) {
        image_toolchain(img, &mut r);
    }
    if let Some(features) = v.get("features").and_then(|f| f.as_object()) {
        for (k, opts) in features {
            let name = k.rsplit('/').next().unwrap_or(k).split(':').next().unwrap_or("");
            let tool = match name {
                "python" => "python",
                "node" => "node",
                "go" => "go",
                "rust" => "rust",
                "java" => "java",
                _ => continue,
            };
            if let Some(ver) = opts.get("version").and_then(|x| x.as_str()) {
                r.toolchain
                    .entry(tool.into())
                    .or_insert_with(|| vec![ver.to_string()]);
            }
        }
    }
    for key in ["onCreateCommand", "updateContentCommand", "postCreateCommand"] {
        let cmd = match v.get(key) {
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(serde_json::Value::Array(a)) => {
                Some(a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" "))
            }
            _ => None,
        };
        if let Some(c) = cmd
            && r.get(Field::Install).is_none()
            && !c.is_empty()
        {
            r.set(Field::Install, c, Source::Devcontainer);
        }
    }
    r
}

fn tool_versions(ws: &Path) -> Recipe {
    let mut r = Recipe::default();
    let mut put = |tool: &str, v: &str| {
        let v = v.trim().trim_start_matches('v');
        if !v.is_empty() && !r.toolchain.contains_key(tool) {
            r.toolchain.insert(tool.into(), vec![v.to_string()]);
        }
    };
    if let Some(t) = read(ws, ".tool-versions") {
        for line in t.lines() {
            let mut it = line.split_whitespace();
            if let (Some(tool), Some(v)) = (it.next(), it.next()) {
                let tool = match tool {
                    "nodejs" => "node",
                    "golang" => "go",
                    x => x,
                };
                put(tool, v);
            }
        }
    }
    for (file, tool) in [
        (".python-version", "python"),
        (".nvmrc", "node"),
        (".node-version", "node"),
        (".java-version", "java"),
        (".ruby-version", "ruby"),
        ("rust-toolchain", "rust"),
    ] {
        if let Some(t) = read(ws, file)
            && let Some(line) = t
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && !l.starts_with('#'))
        {
            put(tool, line);
        }
    }
    if let Some(t) = read(ws, "rust-toolchain.toml")
        && let Ok(v) = t.parse::<toml::Table>()
        && let Some(ch) = v
            .get("toolchain")
            .and_then(|t| t.get("channel"))
            .and_then(|c| c.as_str())
    {
        put("rust", ch);
    }
    if let Some(t) = read(ws, "go.mod")
        && let Some(v) = t.lines().find_map(|l| l.strip_prefix("go "))
    {
        put("go", v);
    }
    r
}

fn has(ws: &Path, rel: &str) -> bool {
    std::fs::symlink_metadata(ws.join(rel)).is_ok()
}

/// Optional-dependency groups and PEP 735 dependency groups a `pyproject.toml` declares.
pub fn python_extras(ws: &Path) -> (Vec<String>, Vec<String>) {
    let Some(t) = read(ws, "pyproject.toml").and_then(|t| t.parse::<toml::Table>().ok()) else {
        return (Vec::new(), Vec::new());
    };
    let keys = |v: Option<&toml::Value>| {
        v.and_then(|x| x.as_table())
            .map(|t| t.keys().cloned().collect())
            .unwrap_or_default()
    };
    (
        keys(t.get("project").and_then(|p| p.get("optional-dependencies"))),
        keys(t.get("dependency-groups")),
    )
}

fn conventions(ws: &Path) -> Recipe {
    let mut r = Recipe::default();
    fn set(r: &mut Recipe, f: Field, c: &str) {
        if r.get(f).is_none() {
            r.set(f, c, Source::Convention);
        }
    }
    let mut pm: Option<&str> = None;
    if has(ws, "Cargo.toml") {
        pm = Some("cargo");
        set(&mut r, Field::Install, "cargo fetch --locked");
        set(&mut r, Field::Build, "cargo build --locked");
        set(&mut r, Field::Test, "cargo test --locked");
        set(&mut r, Field::Lint, "cargo clippy --all-targets -- -D warnings");
        set(&mut r, Field::FormatCheck, "cargo fmt --check");
    } else if has(ws, "package.json") {
        let scripts: Vec<String> = read(ws, "package.json")
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .and_then(|v| {
                v.get("scripts")
                    .and_then(|s| s.as_object())
                    .map(|m| m.keys().cloned().collect())
            })
            .unwrap_or_default();
        let (p, install) = if has(ws, "pnpm-lock.yaml") {
            ("pnpm", "pnpm install --frozen-lockfile --ignore-scripts")
        } else if has(ws, "yarn.lock") {
            ("yarn", "yarn install --immutable")
        } else if has(ws, "bun.lock") || has(ws, "bun.lockb") {
            ("bun", "bun install --frozen-lockfile --ignore-scripts")
        } else if has(ws, "package-lock.json") {
            ("npm", "npm ci --ignore-scripts")
        } else {
            ("npm", "npm install --ignore-scripts")
        };
        pm = Some(p);
        set(&mut r, Field::Install, install);
        for (script, field) in [
            ("build", Field::Build),
            ("test", Field::Test),
            ("lint", Field::Lint),
            ("typecheck", Field::Typecheck),
        ] {
            if scripts.iter().any(|s| s == script) {
                set(&mut r, field, &format!("{p} run {script}"));
            }
        }
    } else if has(ws, "pyproject.toml") || has(ws, "setup.py") || has(ws, "requirements.txt") {
        let (extras, groups) = python_extras(ws);
        pm = Some(if has(ws, "uv.lock") {
            "uv"
        } else if has(ws, "poetry.lock") {
            "poetry"
        } else {
            "pip"
        });
        r.path.push(".venv/bin".into());
        let mut install = String::from("python3 -m venv .venv && .venv/bin/python -m pip install");
        if has(ws, "pyproject.toml") || has(ws, "setup.py") {
            install.push_str(" -e .");
            if let Some(e) = ["testing", "test", "tests", "dev"]
                .iter()
                .find(|e| extras.iter().any(|x| x == *e))
            {
                install = format!("{install}[{e}]");
            }
            if let Some(g) = ["testing", "test", "tests", "dev"]
                .iter()
                .find(|e| groups.iter().any(|x| x == *e))
            {
                install = format!("{install} --group {g}");
            }
        }
        for req in [
            "requirements-dev.txt",
            "requirements_test.txt",
            "requirements-test.txt",
            "requirements.txt",
        ] {
            if has(ws, req) {
                install = format!("{install} -r {req}");
                break;
            }
        }
        set(&mut r, Field::Install, &install);
        set(&mut r, Field::Test, "python -m pytest -q");
    } else if has(ws, "go.mod") {
        pm = Some("go");
        set(&mut r, Field::Install, "go mod download");
        set(&mut r, Field::Build, "go build ./...");
        set(&mut r, Field::Test, "go test ./...");
        set(&mut r, Field::Lint, "go vet ./...");
    } else if has(ws, "pom.xml") {
        pm = Some("maven");
        r.toolchain.insert("java".into(), vec![String::new()]);
        set(&mut r, Field::Install, "mvn -B -q dependency:go-offline");
        set(&mut r, Field::Test, "mvn -B -o test");
    } else if has(ws, "build.gradle") || has(ws, "build.gradle.kts") {
        pm = Some("gradle");
        r.toolchain.insert("java".into(), vec![String::new()]);
        set(&mut r, Field::Test, "./gradlew test --offline");
    }
    if let Some(mk) = read(ws, "Makefile")
        && mk.lines().any(|l| l.starts_with("test:"))
    {
        set(&mut r, Field::Test, "make test");
    }
    r.package_manager = pm.map(str::to_string);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, rel: &str, text: &str) {
        std::fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
        std::fs::write(dir.join(rel), text).unwrap();
    }

    #[test]
    fn commands_are_classified_by_what_they_run() {
        for (cmd, f) in [
            ("python -m pytest tests", Field::Test),
            ("make ci", Field::Test),
            ("cargo test --workspace", Field::Test),
            ("pip install -r requirements-dev.txt", Field::Install),
            ("make", Field::Install),
            ("npm ci", Field::Install),
            ("black --check .", Field::FormatCheck),
            ("cargo fmt --all --check", Field::FormatCheck),
            ("ruff check src", Field::Lint),
            ("cargo clippy -- -D warnings", Field::Lint),
            ("mypy src", Field::Typecheck),
            ("go build ./...", Field::Build),
        ] {
            assert_eq!(classify(cmd), Some(f), "{cmd}");
        }
        assert_eq!(classify("echo hello"), None);
    }

    #[test]
    fn ci_gives_steps_and_matrix_versions_without_secrets_or_services() {
        let ws = tempfile::tempdir().unwrap();
        write(
            ws.path(),
            ".github/workflows/run-tests.yml",
            r#"
name: Tests
on: [push]
jobs:
  integration:
    services:
      postgres: { image: postgres:16 }
    steps:
      - run: pytest tests/integration
  build:
    strategy:
      matrix:
        python-version: ["3.10", "3.13", "3.15-dev", "pypy-3.11"]
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-python@v5
        with:
          python-version: ${{ matrix.python-version }}
      - name: Upload
        run: twine upload --password ${{ secrets.PYPI }}
      - name: Install
        run: |
          make
      - name: Run tests
        run: |
          make ci
"#,
        );
        let mut notes = Vec::new();
        let r = ci(ws.path(), &mut notes);
        assert_eq!(r.get(Field::Install), Some("make"));
        assert_eq!(r.get(Field::Test), Some("make ci"), "the service job is skipped");
        assert_eq!(r.toolchain["python"], ["3.10", "3.13"]);
        assert_eq!(r.services, ["postgres"]);
        assert!(
            notes.iter().any(|n| n.contains("secrets")) && notes.iter().any(|n| n.contains("service")),
            "{notes:?}"
        );
    }

    #[test]
    fn sources_are_merged_in_order() {
        let ws = tempfile::tempdir().unwrap();
        write(
            ws.path(),
            ".cerag.yaml",
            "version: 1\nbuild:\n  test: \"tox -e py\"\n",
        );
        write(
            ws.path(),
            ".devcontainer/devcontainer.json",
            "{\n  // comment\n  \"image\": \"mcr.microsoft.com/devcontainers/python:3.12-bookworm\",\n  \"postCreateCommand\": \"pip install -e .\",\n}\n",
        );
        write(ws.path(), ".nvmrc", "v20.11\n");
        write(
            ws.path(),
            "pyproject.toml",
            "[project]\nname='x'\n[project.optional-dependencies]\ntesting=['pytest']\n",
        );
        let d = detect(ws.path());
        let r = &d.recipe;
        assert_eq!(r.get(Field::Test), Some("tox -e py"));
        assert_eq!(r.sources["test"], Source::Config);
        assert_eq!(r.get(Field::Install), Some("pip install -e ."));
        assert_eq!(r.sources["install"], Source::Devcontainer);
        assert_eq!(r.toolchain["python"], ["3.12"]);
        assert_eq!(r.toolchain["node"], ["20.11"]);
        assert_eq!(r.package_manager.as_deref(), Some("pip"));
        assert_eq!(r.registries, ["pypi.org", "files.pythonhosted.org"]);
        assert_eq!(r.environment.as_deref(), Some(".devcontainer/devcontainer.json"));
    }

    #[test]
    fn conventions_cover_the_tier_one_ecosystems() {
        let cases: &[(&str, &str, &str)] = &[
            ("Cargo.toml", "[package]\nname='x'", "cargo test --locked"),
            ("go.mod", "module x\n\ngo 1.22\n", "go test ./..."),
            (
                "package.json",
                "{\"scripts\":{\"test\":\"node --test\"}}",
                "npm run test",
            ),
            ("pom.xml", "<project/>", "mvn -B -o test"),
        ];
        for (file, text, test) in cases {
            let ws = tempfile::tempdir().unwrap();
            write(ws.path(), file, text);
            let d = detect(ws.path());
            assert_eq!(d.recipe.get(Field::Test), Some(*test), "{file}");
        }
        let ws = tempfile::tempdir().unwrap();
        write(
            ws.path(),
            "pyproject.toml",
            "[project]\nname='x'\n[dependency-groups]\ndev=['pytest']\n",
        );
        write(ws.path(), "requirements-dev.txt", "pytest\n");
        let r = detect(ws.path()).recipe;
        assert_eq!(
            r.get(Field::Install),
            Some(
                "python3 -m venv .venv && .venv/bin/python -m pip install -e . --group dev -r requirements-dev.txt"
            )
        );
        assert_eq!(r.path, [".venv/bin"]);
        assert_eq!(detect(ws.path()).recipe.toolchain.get("go"), None);
    }
}
