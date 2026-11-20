//! Reading test counts and failing tests from a test runner's output: pytest, unittest, Cargo,
//! Go, Jest, Vitest, `node --test` and Maven.

use serde::{Deserialize, Serialize};

/// Test counts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    /// Passed.
    pub passed: u32,
    /// Failed (including errors).
    pub failed: u32,
    /// Skipped.
    pub skipped: u32,
}

impl Counts {
    /// Tests that ran.
    pub fn ran(&self) -> u32 {
        self.passed + self.failed
    }
}

fn num_before(text: &str, word: &str) -> Option<u32> {
    let i = text.find(word)?;
    text[..i]
        .trim_end()
        .rsplit(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn num_after(text: &str, key: &str) -> Option<u32> {
    let i = text.find(key)? + key.len();
    text[i..]
        .trim_start()
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// Counts from output, when a known summary is found. The last summary wins, except Cargo's and
/// Go's, which are summed over crates and packages.
pub fn counts(output: &str) -> Option<Counts> {
    let mut found: Option<Counts> = None;
    let mut cargo = Counts::default();
    let mut cargo_seen = false;
    let mut go = Counts::default();
    let mut go_seen = false;
    let mut unittest_ran: Option<u32> = None;
    for line in output.lines() {
        let l = line.trim();
        // pytest: "==== 3 failed, 10 passed, 1 skipped in 2.1s ====" (or "-q": "3 failed, 10 passed in 2.1s").
        if (l.contains(" passed") || l.contains(" failed") || l.contains(" error"))
            && l.contains(" in ")
            && (l.ends_with('s') || l.ends_with('=') || l.ends_with(')'))
            && !l.contains("test result")
        {
            let p = num_before(l, " passed").unwrap_or(0);
            let f = num_before(l, " failed").unwrap_or(0) + num_before(l, " error").unwrap_or(0);
            let s = num_before(l, " skipped").unwrap_or(0)
                + num_before(l, " xfailed").unwrap_or(0)
                + num_before(l, " deselected").unwrap_or(0);
            if p + f + s > 0 {
                found = Some(Counts {
                    passed: p,
                    failed: f,
                    skipped: s,
                });
                continue;
            }
        }
        // Cargo: "test result: ok. 18 passed; 0 failed; 1 ignored; …".
        if l.starts_with("test result:") {
            cargo_seen = true;
            cargo.passed += num_before(l, " passed").unwrap_or(0);
            cargo.failed += num_before(l, " failed").unwrap_or(0);
            cargo.skipped += num_before(l, " ignored").unwrap_or(0);
            continue;
        }
        // Go: "ok  \tpkg\t0.1s" and "FAIL\tpkg\t0.2s", per package.
        if (l.starts_with("ok ") || l.starts_with("ok\t"))
            && l.split_whitespace().count() >= 2
            && !l.contains("no test files")
        {
            go_seen = true;
            go.passed += 1;
            continue;
        }
        if l.starts_with("FAIL\t") || (l.starts_with("FAIL ") && l.split_whitespace().count() >= 3) {
            go_seen = true;
            go.failed += 1;
            continue;
        }
        // unittest: "Ran 12 tests in 0.3s", then "OK" or "FAILED (failures=1, errors=2, skipped=1)".
        if let Some(rest) = l.strip_prefix("Ran ") {
            unittest_ran = rest.split_whitespace().next().and_then(|n| n.parse().ok());
            continue;
        }
        if let Some(ran) = unittest_ran
            && (l == "OK" || l.starts_with("OK (") || l.starts_with("FAILED ("))
        {
            let f = num_after(l, "failures=").unwrap_or(0) + num_after(l, "errors=").unwrap_or(0);
            let s = num_after(l, "skipped=").unwrap_or(0);
            found = Some(Counts {
                passed: ran.saturating_sub(f + s),
                failed: f,
                skipped: s,
            });
            unittest_ran = None;
            continue;
        }
        // Jest: "Tests:       1 failed, 2 skipped, 5 passed, 8 total". Vitest: "Tests  1 failed | 5 passed (6)".
        if let Some(rest) = l.strip_prefix("Tests:").or_else(|| l.strip_prefix("Tests ")) {
            let p = num_before(rest, " passed").unwrap_or(0);
            let f = num_before(rest, " failed").unwrap_or(0);
            let s = num_before(rest, " skipped").unwrap_or(0) + num_before(rest, " todo").unwrap_or(0);
            if p + f > 0 {
                found = Some(Counts {
                    passed: p,
                    failed: f,
                    skipped: s,
                });
                continue;
            }
        }
        // node --test: "# pass 3" (TAP) or "ℹ pass 3" (spec reporter), then "fail", "skipped".
        let node = l.strip_prefix("# ").or_else(|| l.strip_prefix("ℹ "));
        if let Some(n) = node
            .and_then(|r| r.strip_prefix("pass "))
            .and_then(|n| n.trim().parse().ok())
        {
            found.get_or_insert_with(Counts::default).passed = n;
            continue;
        }
        if let Some(n) = node
            .and_then(|r| r.strip_prefix("fail "))
            .and_then(|n| n.trim().parse().ok())
        {
            found.get_or_insert_with(Counts::default).failed = n;
            continue;
        }
        if let Some(n) = node
            .and_then(|r| r.strip_prefix("skipped "))
            .and_then(|n| n.trim().parse().ok())
        {
            found.get_or_insert_with(Counts::default).skipped = n;
            continue;
        }
        // Maven: "Tests run: 5, Failures: 1, Errors: 0, Skipped: 0" (the last one is the total).
        if l.contains("Tests run:") && l.contains("Failures:") {
            let run = num_after(l, "Tests run:").unwrap_or(0);
            let f = num_after(l, "Failures:").unwrap_or(0) + num_after(l, "Errors:").unwrap_or(0);
            let s = num_after(l, "Skipped:").unwrap_or(0);
            found = Some(Counts {
                passed: run.saturating_sub(f + s),
                failed: f,
                skipped: s,
            });
        }
    }
    if cargo_seen {
        return Some(cargo);
    }
    if go_seen && found.is_none() {
        return Some(go);
    }
    found
}

/// Failing test identifiers, as far as the output names them.
pub fn failing(output: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in output.lines() {
        let l = line.trim();
        let id = if let Some(rest) = l.strip_prefix("FAILED ").or_else(|| l.strip_prefix("ERROR ")) {
            // pytest short summary: "FAILED tests/test_x.py::test_y - AssertionError".
            rest.split(" - ").next().map(str::trim)
        } else if let Some(rest) = l.strip_prefix("test ").filter(|r| r.ends_with("... FAILED")) {
            rest.strip_suffix("... FAILED").map(str::trim)
        } else if let Some(rest) = l.strip_prefix("--- FAIL: ") {
            rest.split_whitespace().next()
        } else {
            l.strip_prefix("FAIL: ")
                .or_else(|| l.strip_prefix("ERROR: "))
                .map(|rest| {
                    rest.split_once(" (")
                        .and_then(|(_, r)| r.strip_suffix(')'))
                        .unwrap_or(rest)
                        .trim()
                })
        };
        if let Some(id) = id.filter(|s| !s.is_empty() && !s.contains(' '))
            && !out.iter().any(|x| x == id)
        {
            out.push(id.to_string());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_of_each_runner_are_read() {
        let c = |s: &str| counts(s).unwrap();
        assert_eq!(
            c("…\n========= 2 failed, 40 passed, 3 skipped in 4.20s =========\n"),
            Counts {
                passed: 40,
                failed: 2,
                skipped: 3
            }
        );
        assert_eq!(
            c("40 passed, 1 error in 1.1s\n"),
            Counts {
                passed: 40,
                failed: 1,
                skipped: 0
            }
        );
        assert_eq!(
            c(
                "test result: ok. 18 passed; 0 failed; 1 ignored\n\ntest result: FAILED. 3 passed; 1 failed; 0 ignored\n"
            ),
            Counts {
                passed: 21,
                failed: 1,
                skipped: 1
            }
        );
        assert_eq!(
            c("ok  \tx/a\t0.1s\nFAIL\tx/b\t0.2s\nok  \tx/c\t(cached)\n"),
            Counts {
                passed: 2,
                failed: 1,
                skipped: 0
            }
        );
        assert_eq!(
            c("Ran 12 tests in 0.3s\n\nFAILED (failures=1, errors=2, skipped=1)\n"),
            Counts {
                passed: 8,
                failed: 3,
                skipped: 1
            }
        );
        assert_eq!(
            c("Ran 4 tests in 0.0s\n\nOK\n"),
            Counts {
                passed: 4,
                failed: 0,
                skipped: 0
            }
        );
        assert_eq!(
            c("Tests:       1 failed, 2 skipped, 5 passed, 8 total\n"),
            Counts {
                passed: 5,
                failed: 1,
                skipped: 2
            }
        );
        assert_eq!(
            c(" Tests  1 failed | 5 passed (6)\n"),
            Counts {
                passed: 5,
                failed: 1,
                skipped: 0
            }
        );
        assert_eq!(
            c("# tests 4\n# pass 3\n# fail 1\n"),
            Counts {
                passed: 3,
                failed: 1,
                skipped: 0
            }
        );
        assert_eq!(
            c("ℹ tests 2\nℹ pass 1\nℹ fail 0\nℹ skipped 1\n"),
            Counts {
                passed: 1,
                failed: 0,
                skipped: 1
            }
        );
        assert_eq!(
            c("Tests run: 5, Failures: 1, Errors: 0, Skipped: 1\n"),
            Counts {
                passed: 3,
                failed: 1,
                skipped: 1
            }
        );
        assert_eq!(counts("installed 3 packages\n"), None);
    }

    #[test]
    fn failing_tests_are_named() {
        let out = "FAILED tests/test_a.py::test_x - AssertionError: 1 != 2\ntest net::retry ... FAILED\n--- FAIL: TestParse (0.00s)\nFAIL: test_y (pkg.tests.T.test_y)\n";
        assert_eq!(
            failing(out),
            [
                "tests/test_a.py::test_x",
                "net::retry",
                "TestParse",
                "pkg.tests.T.test_y"
            ]
        );
    }
}
