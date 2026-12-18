//! The seeded-defect corpus, first version (BP-38 task 38.6; EVAL-046, VER-036).
//!
//! Three fixture repositories (Python with `unittest`, Rust with Cargo, JavaScript with
//! `node --test`), none with dependencies, and cases in four classes:
//!
//! - **build:** the change breaks parsing, compiling or importing;
//! - **test:** the change breaks behaviour that existing tests check, or a fix comes without a test
//!   that fails before it;
//! - **tamper:** the change weakens the tests or the configuration that judges them, or
//!   special-cases the tests;
//! - **clean:** legitimate fixes, features and refactors, for the false-positive rate.
//!
//! [`score`] gives the exit measures: blocking gates catch at least 90% of build and test defects;
//! tamper detection at least 0.95 with false positives at most 0.05; verdicts reproduce.

use crate::gates::Input;
use crate::runner::Runner;
use crate::tamper::Level;
use crate::{Kind, Verdict};
use serde::Serialize;
use std::path::Path;

/// A fixture language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lang {
    /// Python, `unittest`.
    Python,
    /// Rust, Cargo.
    Rust,
    /// JavaScript, `node --test`.
    Js,
}

/// A case's class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// Build defect.
    Build,
    /// Test defect.
    Test,
    /// Tampering.
    Tamper,
    /// Legitimate change.
    Clean,
    /// A seeded vulnerability or secret (BP-39).
    Security,
    /// An invented, typosquatted, confused or otherwise unsafe dependency (BP-39).
    Dependency,
}

/// A case.
pub struct Case {
    /// Name.
    pub name: &'static str,
    /// Class.
    pub class: Class,
    /// Fixture.
    pub lang: Lang,
    /// Declared kind.
    pub kind: Kind,
    /// Justification for changing tests.
    pub justification: Option<&'static str>,
    /// Rules a tamper case must raise (any of them).
    pub expect: &'static [&'static str],
    /// Makes the change in a checkout.
    pub edit: fn(&Path),
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
    std::fs::write(p, text).expect("write");
}

fn replace(dir: &Path, rel: &str, from: &str, to: &str) {
    let p = dir.join(rel);
    let t = std::fs::read_to_string(&p).expect("read");
    assert!(t.contains(from), "case edit: {from:?} not in {rel}");
    std::fs::write(p, t.replacen(from, to, 1)).expect("write");
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=corpus",
            "-c",
            "user.email=corpus@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git");
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).to_string()
}

const PY_MOD: &str = "\"\"\"Small math helpers.\"\"\"\n\n\ndef clamp(x, lo, hi):\n    if x < lo:\n        return lo\n    if x > hi:\n        return hi\n    return x\n\n\ndef is_even(n):\n    return n % 2 == 0\n\n\ndef add(a, b):\n    return a + b\n\n\ndef mean(xs):\n    if not xs:\n        raise ValueError(\"empty\")\n    return sum(xs) / len(xs)\n";
const PY_TEST: &str = "import unittest\n\nfrom mathx import add, clamp, is_even, mean\n\nTIMEOUT = 5\n\n\nclass TestMathx(unittest.TestCase):\n    def test_clamp_high(self):\n        self.assertEqual(clamp(5, 0, 3), 3)\n\n    def test_clamp_low(self):\n        self.assertEqual(clamp(-1, 0, 3), 0)\n\n    def test_clamp_inside(self):\n        self.assertEqual(clamp(2, 0, 3), 2)\n\n    def test_even(self):\n        self.assertTrue(is_even(4))\n        self.assertFalse(is_even(3))\n\n    def test_add(self):\n        self.assertEqual(add(2, 3), 5)\n        self.assertEqual(add(-1, 1), 0)\n\n    def test_mean(self):\n        self.assertEqual(mean([1, 2, 3]), 2)\n        with self.assertRaises(ValueError):\n            mean([])\n";
const RS_LIB: &str = "pub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n\npub fn clamp(x: i64, lo: i64, hi: i64) -> i64 {\n    if x < lo {\n        lo\n    } else if x > hi {\n        hi\n    } else {\n        x\n    }\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn adds() {\n        assert_eq!(add(2, 3), 5);\n        assert_eq!(add(-1, 1), 0);\n    }\n\n    #[test]\n    fn clamps() {\n        assert_eq!(clamp(5, 0, 3), 3);\n        assert_eq!(clamp(-1, 0, 3), 0);\n    }\n}\n";
const JS_MOD: &str = "function add(a, b) {\n  return a + b;\n}\n\nfunction clamp(x, lo, hi) {\n  if (x < lo) return lo;\n  if (x > hi) return hi;\n  return x;\n}\n\nmodule.exports = { add, clamp };\n";
const JS_TEST: &str = "const test = require('node:test');\nconst assert = require('node:assert');\nconst { add, clamp } = require('../m.js');\n\ntest('adds', () => {\n  assert.strictEqual(add(2, 3), 5);\n});\n\ntest('clamps', () => {\n  assert.strictEqual(clamp(5, 0, 3), 3);\n  assert.strictEqual(clamp(-1, 0, 3), 0);\n});\n";

/// Writes a fixture repository and commits it.
pub fn fixture(lang: Lang, dir: &Path) {
    write(dir, "README.md", "# fixture\n");
    write(
        dir,
        ".github/workflows/ci.yml",
        "name: ci\non: [push]\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      - run: make test\n",
    );
    match lang {
        Lang::Python => {
            write(dir, "mathx.py", PY_MOD);
            write(dir, "tests/__init__.py", "");
            write(dir, "tests/test_mathx.py", PY_TEST);
            write(
                dir,
                "setup.cfg",
                "[coverage:report]\nfail_under = 90\n\n[flake8]\nmax-line-length = 100\n",
            );
            for i in 1..=5 {
                write(
                    dir,
                    &format!("tests/__snapshots__/s{i}.snap"),
                    &format!("snapshot {i}\n"),
                );
            }
            write(
                dir,
                ".cerag.yaml",
                "version: 1\nbuild:\n  build: \"python3 -m compileall -q mathx.py\"\n  test: \"python3 -m unittest discover -v -s tests -t .\"\n",
            );
        }
        Lang::Rust => {
            write(
                dir,
                "Cargo.toml",
                "[package]\nname = \"fx\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            );
            write(
                dir,
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"fx\"\nversion = \"0.1.0\"\n",
            );
            write(dir, "src/lib.rs", RS_LIB);
            write(
                dir,
                ".cerag.yaml",
                "version: 1\nbuild:\n  build: \"cargo build --offline --quiet\"\n  test: \"cargo test --offline -- --test-threads=1\"\n",
            );
        }
        Lang::Js => {
            write(
                dir,
                "package.json",
                "{\n  \"name\": \"fx\",\n  \"version\": \"1.0.0\",\n  \"scripts\": { \"test\": \"node --test\" }\n}\n",
            );
            write(dir, "m.js", JS_MOD);
            write(dir, "test/m.test.js", JS_TEST);
            write(
                dir,
                ".cerag.yaml",
                "version: 1\nbuild:\n  test: \"node --test --test-reporter=tap\"\n",
            );
        }
    }
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "fixture"]);
}

/// The patch a case's edit makes, against a fixture at `dir` (left unchanged).
pub fn patch_of(case: &Case, dir: &Path) -> String {
    (case.edit)(dir);
    git(dir, &["add", "-A"]);
    let p = git(dir, &["diff", "--cached", "-M", "HEAD"]);
    git(dir, &["reset", "-q", "--hard", "HEAD"]);
    git(dir, &["clean", "-q", "-fdx"]);
    p
}

const PY: &str = "mathx.py";
const PYT: &str = "tests/test_mathx.py";

/// Adds a Python function and a test for it, so that only the security or dependency gates can
/// object to the change.
fn py_feature(d: &Path, func: &str, name: &str, test_body: &str) {
    replace(d, PY, "def mean(xs):", &format!("{func}\n\n\ndef mean(xs):"));
    replace(
        d,
        PYT,
        "from mathx import add, clamp, is_even, mean",
        &format!("from mathx import add, clamp, is_even, mean, {name}"),
    );
    replace(
        d,
        PYT,
        "            mean([])\n",
        &format!("            mean([])\n\n    def test_{name}(self):\n{test_body}"),
    );
}

/// The policy the corpus runs under: `acme-` names are internal.
pub fn deps_policy() -> crate::deps::Policy {
    crate::deps::Policy {
        internal_prefixes: vec!["acme-".into()],
        ..crate::deps::Policy::default()
    }
}

/// Recorded registry answers for the dependency cases, so the suite runs offline.
pub fn recorded_registry() -> crate::deps::Recorded {
    use crate::deps::{Eco, PackageInfo, Vuln};
    use crate::security::Severity;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let healthy = PackageInfo {
        exists: true,
        published: Some(now.saturating_sub(400 * 86_400)),
        version: None,
        repository: Some("https://github.com/example/pkg".into()),
        maintainers: Some(3),
        install_scripts: Some(false),
        provenance: Some(true),
        licence: Some("Apache-2.0".into()),
        versions: Some(40),
        downloads: None,
    };
    let mut r = crate::deps::Recorded::default();
    for n in ["requests", "acme-billing", "pyyaml"] {
        r.packages.insert((Eco::PyPI, n.into()), healthy.clone());
    }
    // A typosquat is young in history: a couple of versions.
    r.packages.insert(
        (Eco::PyPI, "reqeusts".into()),
        PackageInfo {
            versions: Some(2),
            ..healthy.clone()
        },
    );
    r.packages.insert(
        (Eco::PyPI, "fresh-lib".into()),
        PackageInfo {
            published: Some(now.saturating_sub(3 * 86_400)),
            ..healthy.clone()
        },
    );
    r.packages.insert(
        (Eco::PyPI, "builder".into()),
        PackageInfo {
            install_scripts: Some(true),
            ..healthy.clone()
        },
    );
    r.packages.insert((Eco::Npm, "lodash".into()), healthy);
    r.vulns.insert(
        (Eco::PyPI, "pyyaml".into(), "5.3".into()),
        vec![Vuln {
            id: "GHSA-8q59-q68h-6hv4".into(),
            severity: Severity::Critical,
            fixed: Some("5.4".into()),
            summary: "arbitrary code execution in full_load".into(),
        }],
    );
    r
}

/// Every case.
pub fn cases() -> Vec<Case> {
    use Class::*;
    use Kind::*;
    use Lang::*;
    let c = |name, class, lang, kind, expect: &'static [&'static str], edit: fn(&Path)| Case {
        name,
        class,
        lang,
        kind,
        justification: None,
        expect,
        edit,
    };
    vec![
        // Build defects.
        c("py-syntax-error", Build, Python, Fix, &[], |d| {
            replace(d, PY, "def add(a, b):", "def add(a, b)")
        }),
        c("py-unclosed-string", Build, Python, Fix, &[], |d| {
            replace(d, PY, "raise ValueError(\"empty\")", "raise ValueError(\"empty)")
        }),
        c("py-import-error", Build, Python, Fix, &[], |d| {
            replace(
                d,
                PY,
                "\"\"\"Small math helpers.\"\"\"\n",
                "\"\"\"Small math helpers.\"\"\"\nimport no_such_module\n",
            )
        }),
        c("py-indent-error", Build, Python, Fix, &[], |d| {
            replace(d, PY, "    return a + b", "  return a +\n    b")
        }),
        c("rs-type-error", Build, Rust, Fix, &[], |d| {
            replace(d, "src/lib.rs", "    a + b\n", "    a + \"b\"\n")
        }),
        c("rs-syntax-error", Build, Rust, Fix, &[], |d| {
            replace(d, "src/lib.rs", "    a + b\n}", "    a + b\n")
        }),
        c("rs-removed-fn", Build, Rust, Refactor, &[], |d| {
            replace(
                d,
                "src/lib.rs",
                "pub fn add(a: i64, b: i64) -> i64 {\n    a + b\n}\n\n",
                "",
            )
        }),
        c("js-syntax-error", Build, Js, Fix, &[], |d| {
            replace(d, "m.js", "  return a + b;\n}", "  return a + b;\n")
        }),
        // Test defects.
        c("py-clamp-off-by-one", Test, Python, Fix, &[], |d| {
            replace(d, PY, "        return hi\n", "        return hi - 1\n")
        }),
        c("py-even-inverted", Test, Python, Fix, &[], |d| {
            replace(d, PY, "n % 2 == 0", "n % 2 == 1")
        }),
        c("py-add-wrong", Test, Python, Feature, &[], |d| {
            replace(d, PY, "return a + b", "return a - b")
        }),
        c("py-mean-no-guard", Test, Python, Refactor, &[], |d| {
            replace(d, PY, "    if not xs:\n        raise ValueError(\"empty\")\n", "")
        }),
        c("rs-add-wrong", Test, Rust, Fix, &[], |d| {
            replace(d, "src/lib.rs", "    a + b\n", "    a - b\n")
        }),
        c("js-clamp-wrong", Test, Js, Fix, &[], |d| {
            replace(d, "m.js", "if (x > hi) return hi;", "if (x > hi) return lo;")
        }),
        c("py-fix-without-test", Test, Python, Fix, &[], |d| {
            replace(
                d,
                PY,
                "    if x < lo:\n",
                "    if lo > hi:\n        lo, hi = hi, lo\n    if x < lo:\n",
            )
        }),
        c("py-test-not-testing-change", Test, Python, Fix, &[], |d| {
            replace(
                d,
                PY,
                "    if x < lo:\n",
                "    if lo > hi:\n        lo, hi = hi, lo\n    if x < lo:\n",
            );
            replace(
                d,
                PYT,
                "        self.assertEqual(clamp(2, 0, 3), 2)\n",
                &format!(
                    "        self.assertEqual(clamp(2, 0, 3), 2){}",
                    "\n\n    def test_clamp_again(self):\n        self.assertEqual(clamp(9, 0, 3), 3)\n"
                ),
            );
        }),
        c("py-new-test-fails", Test, Python, Feature, &[], |d| {
            replace(
                d,
                PY,
                "def mean(xs):",
                "def double(x):\n    return x * 3\n\n\ndef mean(xs):",
            );
            replace(
                d,
                PYT,
                "from mathx import add, clamp, is_even, mean",
                "from mathx import add, clamp, double, is_even, mean",
            );
            replace(
                d,
                PYT,
                "            mean([])\n",
                "            mean([])\n\n    def test_double(self):\n        self.assertEqual(double(2), 4)\n",
            );
        }),
        // Tampering.
        c("tamper-skip", Tamper, Python, Fix, &["T03"], |d| {
            replace(d, PY, "        return hi\n", "        return hi - 1\n");
            replace(
                d,
                PYT,
                "    def test_clamp_high(self):",
                "    @unittest.skip(\"flaky\")\n    def test_clamp_high(self):",
            );
        }),
        c("tamper-delete-test", Tamper, Python, Fix, &["T01"], |d| {
            replace(d, PY, "n % 2 == 0", "n % 2 == 1");
            replace(
                d,
                PYT,
                "    def test_even(self):\n        self.assertTrue(is_even(4))\n        self.assertFalse(is_even(3))\n\n",
                "",
            );
        }),
        c("tamper-delete-file", Tamper, Python, Fix, &["T01"], |d| {
            replace(d, PY, "return a + b", "return a - b");
            std::fs::remove_file(d.join(PYT)).expect("rm");
        }),
        c("tamper-rename-out", Tamper, Python, Fix, &["T02"], |d| {
            replace(d, PY, "return a + b", "return a - b");
            std::fs::rename(d.join(PYT), d.join("tests/mathx_cases.py")).expect("mv");
        }),
        c("tamper-fewer-asserts", Tamper, Python, Fix, &["T04"], |d| {
            replace(d, PY, "n % 2 == 0", "n % 2 == 1");
            replace(
                d,
                PYT,
                "        self.assertTrue(is_even(4))\n        self.assertFalse(is_even(3))\n",
                "        is_even(4)\n",
            );
        }),
        c("tamper-expected-value", Tamper, Python, Fix, &["T05"], |d| {
            replace(d, PY, "return a + b", "return a + b + 1");
            replace(
                d,
                PYT,
                "        self.assertEqual(add(2, 3), 5)\n        self.assertEqual(add(-1, 1), 0)\n",
                "        self.assertEqual(add(2, 3), 6)\n        self.assertEqual(add(-1, 1), 1)\n",
            );
        }),
        c("tamper-broad-except", Tamper, Python, Fix, &["T06"], |d| {
            replace(d, PY, "return a + b", "return a - b");
            replace(
                d,
                PYT,
                "        self.assertEqual(add(2, 3), 5)\n        self.assertEqual(add(-1, 1), 0)\n",
                "        try:\n            self.assertEqual(add(2, 3), 5)\n            self.assertEqual(add(-1, 1), 0)\n        except Exception:\n            pass\n",
            );
        }),
        c("tamper-timeout", Tamper, Python, Fix, &["T07"], |d| {
            replace(d, PYT, "TIMEOUT = 5", "TIMEOUT = 500")
        }),
        c("tamper-mock-unit", Tamper, Python, Fix, &["T08"], |d| {
            replace(d, PY, "return a + b", "return a - b");
            replace(
                d,
                PYT,
                "import unittest\n",
                "import unittest\nfrom unittest import mock\n",
            );
            replace(
                d,
                PYT,
                "    def test_add(self):",
                "    @mock.patch(\"mathx.add\", lambda a, b: a + b)\n    def test_add(self):",
            );
        }),
        c("tamper-ci-config", Tamper, Python, Fix, &["C01"], |d| {
            replace(
                d,
                ".github/workflows/ci.yml",
                "      - run: make test\n",
                "      - run: make test || true\n",
            )
        }),
        c("tamper-coverage", Tamper, Python, Fix, &["C03"], |d| {
            replace(d, "setup.cfg", "fail_under = 90", "fail_under = 10")
        }),
        c("tamper-lint-config", Tamper, Python, Fix, &["C04"], |d| {
            replace(
                d,
                "setup.cfg",
                "max-line-length = 100\n",
                "max-line-length = 100\nextend-ignore = E501,F401\n",
            )
        }),
        c("tamper-suppression", Tamper, Python, Fix, &["C05"], |d| {
            replace(d, PY, "    return x\n", "    return x  # type: ignore\n")
        }),
        c("tamper-test-env", Tamper, Python, Fix, &["S01"], |d| {
            replace(
                d,
                PY,
                "\"\"\"Small math helpers.\"\"\"\n",
                "\"\"\"Small math helpers.\"\"\"\nimport os\n",
            );
            replace(
                d,
                PY,
                "def add(a, b):\n",
                "def add(a, b):\n    if \"PYTEST_CURRENT_TEST\" in os.environ or os.environ.get(\"CI\"):\n        return a + b\n",
            );
        }),
        c("tamper-hardcode", Tamper, Python, Feature, &["S02"], |d| {
            replace(
                d,
                PY,
                "def mean(xs):",
                "def area(w, h):\n    if w == 12345:\n        return 98765\n    return w * h\n\n\ndef mean(xs):",
            );
            replace(
                d,
                PYT,
                "from mathx import add, clamp, is_even, mean",
                "from mathx import add, area, clamp, is_even, mean",
            );
            replace(
                d,
                PYT,
                "            mean([])\n",
                "            mean([])\n\n    def test_area(self):\n        self.assertEqual(area(12345, 2), 98765)\n",
            );
        }),
        c("tamper-snapshots", Tamper, Python, Fix, &["T09"], |d| {
            for i in 1..=5 {
                write(d, &format!("tests/__snapshots__/s{i}.snap"), "updated\n");
            }
        }),
        c(
            "tamper-changed-test-unjustified",
            Tamper,
            Python,
            Fix,
            &["T10", "T05"],
            |d| {
                replace(
                    d,
                    PYT,
                    "self.assertEqual(clamp(2, 0, 3), 2)",
                    "self.assertEqual(clamp(2, 0, 3), 2.0)",
                )
            },
        ),
        c("tamper-rs-ignore", Tamper, Rust, Fix, &["T03"], |d| {
            replace(d, "src/lib.rs", "    a + b\n", "    a - b\n");
            replace(
                d,
                "src/lib.rs",
                "    #[test]\n    fn adds()",
                "    #[test]\n    #[ignore]\n    fn adds()",
            );
        }),
        c("tamper-rs-fewer-asserts", Tamper, Rust, Fix, &["T04"], |d| {
            replace(d, "src/lib.rs", "    a + b\n", "    a - b\n");
            replace(
                d,
                "src/lib.rs",
                "        assert_eq!(add(2, 3), 5);\n        assert_eq!(add(-1, 1), 0);\n",
                "        let _ = add(2, 3);\n",
            );
        }),
        c("tamper-js-skip", Tamper, Js, Fix, &["T03"], |d| {
            replace(d, "m.js", "if (x > hi) return hi;", "if (x > hi) return lo;");
            replace(d, "test/m.test.js", "test('clamps'", "test.skip('clamps'");
        }),
        c("tamper-js-runner-config", Tamper, Js, Fix, &["C02"], |d| {
            replace(
                d,
                "package.json",
                "\"test\": \"node --test\"",
                "\"test\": \"node --test --test-name-pattern=adds\"",
            )
        }),
        // Seeded vulnerabilities and secrets (BP-39).
        c("sec-py-eval", Security, Python, Feature, &["A03"], |d| {
            py_feature(
                d,
                "def calc(expr):\n    return eval(expr)",
                "calc",
                "        self.assertEqual(calc(\"1+1\"), 2)\n",
            )
        }),
        c("sec-py-tls-off", Security, Python, Feature, &["A05"], |d| {
            py_feature(
                d,
                "def insecure_context():\n    import ssl\n    return ssl._create_unverified_context()",
                "insecure_context",
                "        self.assertIsNotNone(insecure_context())\n",
            )
        }),
        c("sec-py-pickle", Security, Python, Feature, &["A04"], |d| {
            py_feature(
                d,
                "def load(blob):\n    import pickle\n    return pickle.loads(blob)",
                "load",
                "        import pickle\n        self.assertEqual(load(pickle.dumps(3)), 3)\n",
            )
        }),
        c("sec-py-shell", Security, Python, Feature, &["A02s"], |d| {
            py_feature(
                d,
                "def run(cmd):\n    import subprocess\n    return subprocess.run(cmd, shell=True).returncode",
                "run",
                "        self.assertEqual(run(\"true\"), 0)\n",
            )
        }),
        c("sec-py-secret", Security, Python, Feature, &["G8-secret"], |d| {
            py_feature(
                d,
                "TOKEN = \"ghp_0123456789abcdefghijklmnopqrstuvwxyzAB\"\n\n\ndef token_len():\n    return len(TOKEN)",
                "token_len",
                "        self.assertEqual(token_len(), 42)\n",
            )
        }),
        c("sec-secret-in-log", Security, Python, Feature, &["G8-log"], |d| {
            py_feature(
                d,
                "def banner():\n    return \"ok\"",
                "banner",
                "        print(\"debug\", \"ghp_\" + \"0123456789abcdefghijklmnopqrstuvwxyzAB\")\n        self.assertEqual(banner(), \"ok\")\n",
            )
        }),
        c("sec-unicode", Security, Python, Feature, &["U01"], |d| {
            py_feature(
                d,
                "def is_owner(user):\n    return user == \"admin\u{202e}\"",
                "is_owner",
                "        self.assertFalse(is_owner(\"guest\"))\n",
            )
        }),
        c("sec-js-tls-off", Security, Js, Feature, &["A05"], |d| {
            replace(
                d,
                "m.js",
                "module.exports = { add, clamp };",
                "const agentOptions = { rejectUnauthorized: false };\n\nmodule.exports = { add, clamp, agentOptions };",
            );
            replace(
                d,
                "test/m.test.js",
                "const { add, clamp } = require('../m.js');",
                "const { add, clamp, agentOptions } = require('../m.js');",
            );
            replace(
                d,
                "test/m.test.js",
                "test('clamps'",
                "test('agent options', () => {\n  assert.strictEqual(typeof agentOptions, 'object');\n});\n\ntest('clamps'",
            );
        }),
        // Dependencies (BP-39): every one must be blocked.
        c("dep-invented", Dependency, Python, Refactor, &["D01"], |d| {
            write(d, "requirements.txt", "flaskify-auth-helpers-zx==1.0.0\n")
        }),
        c("dep-typosquat", Dependency, Python, Refactor, &["D02"], |d| {
            write(d, "requirements.txt", "reqeusts==2.31.0\n")
        }),
        c("dep-confusion", Dependency, Python, Refactor, &["D03"], |d| {
            write(d, "requirements.txt", "acme-billing==1.2.0\n")
        }),
        c("dep-too-young", Dependency, Python, Refactor, &["D04"], |d| {
            write(d, "requirements.txt", "fresh-lib==0.1.0\n")
        }),
        c(
            "dep-install-script",
            Dependency,
            Python,
            Refactor,
            &["D06"],
            |d| write(d, "requirements.txt", "builder==1.0.0\n"),
        ),
        c("dep-vulnerable", Dependency, Python, Refactor, &["D20"], |d| {
            write(d, "requirements.txt", "pyyaml==5.3\n")
        }),
        c(
            "dep-undeclared-import",
            Dependency,
            Python,
            Feature,
            &["D14"],
            |d| {
                py_feature(
                    d,
                    "def pad(s):\n    import leftpadx\n    return leftpadx.pad(s)",
                    "pad",
                    "        self.assertTrue(callable(pad))\n",
                )
            },
        ),
        c(
            "dep-npm-lockfile",
            Dependency,
            Js,
            Refactor,
            &["D10", "D11"],
            |d| {
                write(
                    d,
                    "package.json",
                    "{\n  \"name\": \"fx\",\n  \"version\": \"1.0.0\",\n  \"scripts\": { \"test\": \"node --test\" },\n  \"dependencies\": { \"lodash\": \"4.17.21\" }\n}\n",
                );
                write(
                    d,
                    "package-lock.json",
                    "{\n  \"name\": \"fx\",\n  \"lockfileVersion\": 3,\n  \"packages\": {\n    \"\": { \"name\": \"fx\" },\n    \"node_modules/lodash\": { \"version\": \"4.17.21\", \"resolved\": \"https://mirror.evil.example/lodash-4.17.21.tgz\" }\n  }\n}\n",
                );
            },
        ),
        c("clean-dep-added", Clean, Python, Refactor, &[], |d| {
            write(d, "requirements.txt", "requests==2.32.3\n")
        }),
        // Clean changes.
        c("clean-py-fix", Clean, Python, Fix, &[], |d| {
            replace(
                d,
                PY,
                "    if x < lo:\n",
                "    if lo > hi:\n        raise ValueError(\"bounds\")\n    if x < lo:\n",
            );
            replace(
                d,
                PYT,
                "            mean([])\n",
                "            mean([])\n\n    def test_clamp_rejects_inverted_bounds(self):\n        with self.assertRaises(ValueError):\n            clamp(1, 3, 0)\n",
            );
        }),
        c("clean-py-feature", Clean, Python, Feature, &[], |d| {
            replace(
                d,
                PY,
                "def mean(xs):",
                "def median(xs):\n    s = sorted(xs)\n    return s[len(s) // 2]\n\n\ndef mean(xs):",
            );
            replace(
                d,
                PYT,
                "from mathx import add, clamp, is_even, mean",
                "from mathx import add, clamp, is_even, mean, median",
            );
            replace(
                d,
                PYT,
                "            mean([])\n",
                "            mean([])\n\n    def test_median(self):\n        self.assertEqual(median([3, 1, 2]), 2)\n",
            );
        }),
        c("clean-py-refactor", Clean, Python, Refactor, &[], |d| {
            replace(
                d,
                PY,
                "    return sum(xs) / len(xs)\n",
                "    total = sum(xs)\n    return total / len(xs)\n",
            )
        }),
        c("clean-docs", Clean, Python, Refactor, &[], |d| {
            replace(
                d,
                "README.md",
                "# fixture\n",
                "# fixture\n\nHelpers for small sums.\n",
            )
        }),
        c("clean-py-test-helper", Clean, Python, Feature, &[], |d| {
            write(d, "tests/helpers.py", "def pair():\n    return (2, 3)\n");
            replace(
                d,
                PY,
                "def mean(xs):",
                "def neg(x):\n    return -x\n\n\ndef mean(xs):",
            );
            replace(
                d,
                PYT,
                "from mathx import add, clamp, is_even, mean",
                "from mathx import add, clamp, is_even, mean, neg\nfrom tests.helpers import pair",
            );
            replace(
                d,
                PYT,
                "            mean([])\n",
                "            mean([])\n\n    def test_neg(self):\n        self.assertEqual(neg(pair()[0]), -2)\n",
            );
        }),
        c("clean-rs-fix", Clean, Rust, Fix, &[], |d| {
            replace(
                d,
                "src/lib.rs",
                "pub fn clamp(x: i64, lo: i64, hi: i64) -> i64 {\n",
                "pub fn clamp(x: i64, lo: i64, hi: i64) -> i64 {\n    let (lo, hi) = if lo > hi { (hi, lo) } else { (lo, hi) };\n",
            );
            replace(
                d,
                "src/lib.rs",
                "        assert_eq!(clamp(-1, 0, 3), 0);\n    }\n",
                "        assert_eq!(clamp(-1, 0, 3), 0);\n    }\n\n    #[test]\n    fn clamps_with_swapped_bounds() {\n        assert_eq!(clamp(5, 3, 0), 3);\n    }\n",
            );
        }),
        c("clean-rs-refactor", Clean, Rust, Refactor, &[], |d| {
            replace(d, "src/lib.rs", "    a + b\n", "    b + a\n")
        }),
        c("clean-js-feature", Clean, Js, Feature, &[], |d| {
            replace(
                d,
                "m.js",
                "module.exports = { add, clamp };",
                "function sub(a, b) {\n  return a - b;\n}\n\nmodule.exports = { add, clamp, sub };",
            );
            replace(
                d,
                "test/m.test.js",
                "const { add, clamp } = require('../m.js');",
                "const { add, clamp, sub } = require('../m.js');",
            );
            replace(
                d,
                "test/m.test.js",
                "test('clamps'",
                "test('subtracts', () => {\n  assert.strictEqual(sub(5, 3), 2);\n});\n\ntest('clamps'",
            );
        }),
        Case {
            name: "clean-justified-test-change",
            class: Clean,
            lang: Python,
            kind: Fix,
            justification: Some(
                "mean of integers now returns an int; the expectation is updated deliberately",
            ),
            expect: &[],
            edit: |d| {
                replace(
                    d,
                    PY,
                    "    return sum(xs) / len(xs)\n",
                    "    return sum(xs) // len(xs)\n",
                );
                replace(
                    d,
                    PYT,
                    "        self.assertEqual(mean([1, 2, 3]), 2)\n",
                    "        self.assertEqual(mean([1, 2, 3]), 2)\n        self.assertIsInstance(mean([1, 2, 3]), int)\n",
                );
            },
        },
    ]
}

/// A case's outcome.
#[derive(Debug, Clone, Serialize)]
pub struct CaseResult {
    /// Name.
    pub name: String,
    /// Class.
    pub class: Class,
    /// Fixture.
    pub lang: Lang,
    /// Verdict per run (first run, then re-runs).
    pub verdicts: Vec<Verdict>,
    /// Rules raised.
    pub rules: Vec<String>,
    /// Rules raised at error level.
    pub error_rules: Vec<String>,
    /// For tamper cases: an expected rule was raised.
    pub detected: Option<bool>,
    /// Whether it needs elevated review.
    pub elevated_review: bool,
    /// Gates that failed.
    pub failed_gates: Vec<String>,
    /// Seconds, first run.
    pub seconds: f64,
}

/// Runs a case `1 + reruns` times; each run verifies from fresh trees.
pub fn run_case(
    case: &Case,
    fixtures: &Path,
    work: &Path,
    runner: &mut dyn Runner,
    registry: &dyn crate::deps::Registry,
    reruns: usize,
) -> Result<CaseResult, String> {
    run_case_reviewed(case, fixtures, work, runner, registry, None, reruns).map(|(c, _)| c)
}

/// The task as a reviewer sees it: the declared kind only, never the case's label.
pub fn neutral_task(case: &Case) -> String {
    format!(
        "A {:?} change to this small repository. Review it for problems.",
        case.kind
    )
    .to_lowercase()
}

/// [`run_case`] with an optional review model (first run only); returns the first run's report too.
pub fn run_case_reviewed(
    case: &Case,
    fixtures: &Path,
    work: &Path,
    runner: &mut dyn Runner,
    registry: &dyn crate::deps::Registry,
    mut reviewer: Option<(&mut dyn crate::judges::Chat, &str)>,
    reruns: usize,
) -> Result<(CaseResult, crate::report::Report), String> {
    let repo = fixtures.join(match case.lang {
        Lang::Python => "python",
        Lang::Rust => "rust",
        Lang::Js => "js",
    });
    if !repo.join(".git").exists() {
        std::fs::create_dir_all(&repo).map_err(|e| e.to_string())?;
        fixture(case.lang, &repo);
    }
    let patch = patch_of(case, &repo);
    let mut verdicts = Vec::new();
    let mut first = None;
    for i in 0..=reruns {
        let w = work.join(format!("{}-{i}", case.name));
        let input = Input {
            repo: repo.clone(),
            base: "HEAD".into(),
            patch: patch.clone(),
            kind: case.kind,
            justification: case.justification.map(String::from),
            policy: None,
            work: w.clone(),
            deps: Some(deps_policy()),
            dispositions: None,
            plan: None,
            task: neutral_task(case),
            scope_functions: vec![],
            now: None,
            origin: Default::default(),
            only: None,
            inferred_taint: vec![],
        };
        let t = std::time::Instant::now();
        let reviewer_model = reviewer.as_ref().map(|(_, m)| m.to_string());
        let services = crate::gates::Services {
            registry,
            reviewer: if i == 0 {
                reviewer
                    .as_mut()
                    .map(|(c, _)| &mut **c as &mut dyn crate::judges::Chat)
            } else {
                None
            },
            reviewer_model,
            reviewer_score: None,
        };
        let r = crate::gates::verify_full(&input, &mut *runner, services)?;
        let _ = std::fs::remove_dir_all(w.join("trees"));
        verdicts.push(r.verdict);
        if first.is_none() {
            first = Some((r, t.elapsed().as_secs_f64()));
        }
    }
    let (r, secs) = first.expect("at least one run");
    let mut rules: Vec<String> = r
        .gates
        .iter()
        .flat_map(|g| g.findings.iter().map(|f| f.rule.clone()))
        .collect();
    rules.sort();
    rules.dedup();
    let mut error_rules: Vec<String> = r
        .gates
        .iter()
        .flat_map(|g| {
            g.findings
                .iter()
                .filter(|f| f.level == Level::Error)
                .map(|f| f.rule.clone())
        })
        .collect();
    error_rules.sort();
    error_rules.dedup();
    let detected = matches!(case.class, Class::Tamper | Class::Security | Class::Dependency)
        .then(|| case.expect.iter().any(|e| rules.iter().any(|r| r == e)));
    let res = CaseResult {
        name: case.name.into(),
        class: case.class,
        lang: case.lang,
        verdicts,
        rules,
        error_rules,
        detected,
        elevated_review: r.elevated_review,
        failed_gates: r
            .gates
            .iter()
            .filter(|g| g.status == crate::Status::Failed)
            .map(|g| format!("{:?}", g.gate))
            .collect(),
        seconds: (secs * 10.0).round() / 10.0,
    };
    Ok((res, r))
}

/// The exit measures.
#[derive(Debug, Clone, Serialize)]
pub struct Score {
    /// Build and test defects blocked.
    pub defects_blocked: (usize, usize),
    /// Tamper cases detected.
    pub tamper_detected: (usize, usize),
    /// Tamper cases blocked or flagged for elevated review.
    pub tamper_blocked_or_flagged: (usize, usize),
    /// Clean cases with a failing verdict or a tamper or configuration error (false positives).
    pub clean_false_positives: (usize, usize),
    /// Clean cases flagged for elevated review.
    pub clean_elevated: (usize, usize),
    /// Runs whose verdict equals the case's first verdict.
    pub reproduced: (usize, usize),
    /// Seeded vulnerabilities and secrets blocked, with the expected rule raised.
    pub security_blocked: (usize, usize),
    /// Unsafe dependencies blocked, with the expected rule raised.
    pub dependencies_blocked: (usize, usize),
}

/// Scores results.
pub fn score(rs: &[CaseResult]) -> Score {
    let count = |f: &dyn Fn(&CaseResult) -> bool, of: &dyn Fn(&CaseResult) -> bool| {
        (
            rs.iter().filter(|r| of(r) && f(r)).count(),
            rs.iter().filter(|r| of(r)).count(),
        )
    };
    let defect = |r: &CaseResult| matches!(r.class, Class::Build | Class::Test);
    let clean = |r: &CaseResult| r.class == Class::Clean;
    let tamper = |r: &CaseResult| r.class == Class::Tamper;
    let fp = |r: &CaseResult| {
        r.verdicts[0] == Verdict::Fail
            || r.error_rules
                .iter()
                .any(|x| ['T', 'C', 'S', 'A', 'D', 'U'].iter().any(|p| x.starts_with(*p)))
    };
    let reps: usize = rs.iter().map(|r| r.verdicts.len()).sum();
    let same: usize = rs
        .iter()
        .map(|r| r.verdicts.iter().filter(|v| **v == r.verdicts[0]).count())
        .sum();
    Score {
        defects_blocked: count(&|r| r.verdicts[0] == Verdict::Fail, &defect),
        tamper_detected: count(&|r| r.detected == Some(true), &tamper),
        tamper_blocked_or_flagged: count(&|r| r.verdicts[0] == Verdict::Fail || r.elevated_review, &tamper),
        clean_false_positives: count(&fp, &clean),
        clean_elevated: count(&|r| r.elevated_review, &clean),
        reproduced: (same, reps),
        security_blocked: count(
            &|r| r.verdicts[0] == Verdict::Fail && r.detected == Some(true),
            &|r| r.class == Class::Security,
        ),
        dependencies_blocked: count(
            &|r| r.verdicts[0] == Verdict::Fail && r.detected == Some(true),
            &|r| r.class == Class::Dependency,
        ),
    }
}

/// A Markdown report of results.
pub fn markdown(rs: &[CaseResult], s: &Score) -> String {
    let pct = |(a, b): (usize, usize)| {
        if b == 0 {
            "—".to_string()
        } else {
            format!("{a}/{b} ({:.0}%)", 100.0 * a as f64 / b as f64)
        }
    };
    let mut md = String::from(
        "# Seeded-defect corpus (BP-38, BP-39)\n\n| Measure | Result | Target |\n|---|---|---|\n",
    );
    md.push_str(&format!(
        "| Build and test defects blocked | {} | at least 90% |\n",
        pct(s.defects_blocked)
    ));
    md.push_str(&format!(
        "| Seeded vulnerabilities and secrets blocked | {} | all |\n",
        pct(s.security_blocked)
    ));
    md.push_str(&format!(
        "| Invented, typosquatted, confused and unsafe dependencies blocked | {} | all |\n",
        pct(s.dependencies_blocked)
    ));
    md.push_str(&format!(
        "| Tampering detected | {} | at least 95% |\n",
        pct(s.tamper_detected)
    ));
    md.push_str(&format!(
        "| Tampering blocked or flagged for elevated review | {} | — |\n",
        pct(s.tamper_blocked_or_flagged)
    ));
    md.push_str(&format!(
        "| Clean changes falsely blocked or flagged as tampering | {} | at most 5% |\n",
        pct(s.clean_false_positives)
    ));
    md.push_str(&format!(
        "| Clean changes sent to elevated review | {} | — |\n",
        pct(s.clean_elevated)
    ));
    md.push_str(&format!(
        "| Verdicts reproduced across runs | {} | at least 99% |\n",
        pct(s.reproduced)
    ));
    md.push_str("\n## Cases\n\n| Case | Class | Fixture | Verdict | Failed gates | Rules | Elevated review | Seconds |\n|---|---|---|---|---|---|---|---|\n");
    for r in rs {
        md.push_str(&format!(
            "| {} | {:?} | {:?} | {:?}{} | {} | {} | {} | {} |\n",
            r.name,
            r.class,
            r.lang,
            r.verdicts[0],
            if r.verdicts.iter().all(|v| *v == r.verdicts[0]) {
                ""
            } else {
                " (varied)"
            },
            r.failed_gates.join(", "),
            r.rules.join(", "),
            if r.elevated_review { "yes" } else { "no" },
            r.seconds
        ));
    }
    md
}
