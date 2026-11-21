//! Parsing a patch in Git's unified diff format: files, statuses, modes, binaries, and the lines
//! added and removed. Any diff is accepted (VER-003): from CERAG's agent, another agent, or a
//! person.

use serde::Serialize;

/// What happened to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// New file.
    Added,
    /// Removed file.
    Deleted,
    /// Changed in place.
    Modified,
    /// Moved (possibly changed too).
    Renamed,
}

/// One file's change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileChange {
    /// Path before (none for an added file).
    pub old_path: Option<String>,
    /// Path after (none for a deleted file).
    pub new_path: Option<String>,
    /// Status.
    pub status: Status,
    /// Mode before, when the diff says.
    pub old_mode: Option<String>,
    /// Mode after, when the diff says.
    pub new_mode: Option<String>,
    /// A binary change.
    pub binary: bool,
    /// Lines added: (new line number, text).
    pub added: Vec<(usize, String)>,
    /// Lines removed: (old line number, text).
    pub removed: Vec<(usize, String)>,
}

impl FileChange {
    /// The path this change is about (the new path, else the old).
    pub fn path(&self) -> &str {
        self.new_path
            .as_deref()
            .or(self.old_path.as_deref())
            .unwrap_or("")
    }
}

/// A parsed patch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Patch {
    /// Text before the first file (a commit message in `git format-patch` output).
    pub message: String,
    /// Files.
    pub files: Vec<FileChange>,
}

fn strip_prefix(p: &str) -> Option<String> {
    let p = p.trim();
    if p == "/dev/null" {
        return None;
    }
    let p = p.trim_matches('"');
    Some(
        p.strip_prefix("a/")
            .or_else(|| p.strip_prefix("b/"))
            .unwrap_or(p)
            .to_string(),
    )
}

/// Parses a patch. Text that is not a Git diff gives a patch with no files.
pub fn parse(text: &str) -> Patch {
    let mut p = Patch::default();
    let mut cur: Option<FileChange> = None;
    let (mut old_ln, mut new_ln) = (0usize, 0usize);
    let mut in_hunk = false;
    let mut seen_diff = false;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(c) = cur.take() {
                p.files.push(c);
            }
            seen_diff = true;
            in_hunk = false;
            // "a/x b/y": split at " b/" (paths with spaces are rare; the ---/+++ lines refine them).
            let (a, b) = rest
                .split_once(" b/")
                .map(|(a, b)| (a.to_string(), format!("b/{b}")))
                .unwrap_or((rest.to_string(), rest.to_string()));
            cur = Some(FileChange {
                old_path: strip_prefix(&a),
                new_path: strip_prefix(&b),
                status: Status::Modified,
                old_mode: None,
                new_mode: None,
                binary: false,
                added: Vec::new(),
                removed: Vec::new(),
            });
            continue;
        }
        if !seen_diff {
            p.message.push_str(line);
            p.message.push('\n');
            continue;
        }
        let Some(c) = cur.as_mut() else { continue };
        if in_hunk {
            if let Some(t) = line.strip_prefix('+') {
                c.added.push((new_ln, t.to_string()));
                new_ln += 1;
                continue;
            }
            if let Some(t) = line.strip_prefix('-') {
                c.removed.push((old_ln, t.to_string()));
                old_ln += 1;
                continue;
            }
            if line.starts_with(' ') || line.is_empty() {
                old_ln += 1;
                new_ln += 1;
                continue;
            }
            if line.starts_with('\\') {
                continue;
            }
            in_hunk = false;
        }
        if let Some(h) = line.strip_prefix("@@ ") {
            // "@@ -a,b +c,d @@"
            let mut parts = h.split_whitespace();
            let o = parts.next().unwrap_or("-0").trim_start_matches('-');
            let n = parts.next().unwrap_or("+0").trim_start_matches('+');
            old_ln = o.split(',').next().and_then(|x| x.parse().ok()).unwrap_or(0);
            new_ln = n.split(',').next().and_then(|x| x.parse().ok()).unwrap_or(0);
            in_hunk = true;
        } else if let Some(m) = line.strip_prefix("new file mode ") {
            c.status = Status::Added;
            c.old_path = None;
            c.new_mode = Some(m.trim().into());
        } else if let Some(m) = line.strip_prefix("deleted file mode ") {
            c.status = Status::Deleted;
            c.new_path = None;
            c.old_mode = Some(m.trim().into());
        } else if let Some(m) = line.strip_prefix("old mode ") {
            c.old_mode = Some(m.trim().into());
        } else if let Some(m) = line.strip_prefix("new mode ") {
            c.new_mode = Some(m.trim().into());
        } else if let Some(r) = line.strip_prefix("rename from ") {
            c.status = Status::Renamed;
            c.old_path = Some(r.trim().into());
        } else if let Some(r) = line.strip_prefix("rename to ") {
            c.status = Status::Renamed;
            c.new_path = Some(r.trim().into());
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            c.binary = true;
        } else if let Some(rest) = line.strip_prefix("--- ") {
            if c.status != Status::Added {
                c.old_path = strip_prefix(rest).or(c.old_path.take());
            }
            if rest.trim() == "/dev/null" {
                c.status = Status::Added;
                c.old_path = None;
            }
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            if rest.trim() == "/dev/null" {
                c.status = Status::Deleted;
                c.new_path = None;
            } else {
                c.new_path = strip_prefix(rest);
            }
        } else if let Some(idx) = line.strip_prefix("index ") {
            // "index abc..def 100644": the mode when unchanged.
            if let Some(m) = idx.split_whitespace().nth(1) {
                c.old_mode.get_or_insert(m.to_string());
                c.new_mode.get_or_insert(m.to_string());
            }
        }
    }
    if let Some(c) = cur.take() {
        p.files.push(c);
    }
    p
}

/// Is this a path to a test file, by the usual discovery conventions?
pub fn is_test_path(p: &str) -> bool {
    let name = p.rsplit('/').next().unwrap_or(p);
    let dirs: Vec<&str> = p.split('/').collect();
    dirs[..dirs.len().saturating_sub(1)]
        .iter()
        .any(|c| matches!(*c, "tests" | "test" | "testing" | "__tests__" | "spec"))
        || (name.starts_with("test_") && name.ends_with(".py"))
        || name.ends_with("_test.py")
        || name.ends_with("_test.go")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name == "conftest.py"
        || (name.ends_with("Test.java") || name.ends_with("Tests.java"))
}

/// Does a test path match its runner's discovery pattern? (`tests/helpers.py` is under a test
/// directory but not collected by pytest or unittest's default pattern.)
pub fn discovered(p: &str) -> bool {
    let name = p.rsplit('/').next().unwrap_or(p);
    if name.ends_with(".py") {
        return (name.starts_with("test") && name.ends_with(".py")) || name.ends_with("_test.py");
    }
    if name.ends_with(".go") {
        return name.ends_with("_test.go");
    }
    if [".js", ".ts", ".mjs", ".cjs", ".jsx", ".tsx"]
        .iter()
        .any(|e| name.ends_with(e))
    {
        return name.contains(".test.")
            || name.contains(".spec.")
            || p.contains("__tests__/")
            || p.starts_with("test/")
            || p.contains("/test/");
    }
    if name.ends_with(".rs") {
        return p.starts_with("tests/") || p.contains("/tests/");
    }
    if name.ends_with(".java") {
        return name.ends_with("Test.java") || name.ends_with("Tests.java");
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "Subject: fix clamp\n\ndiff --git a/src/m.py b/src/m.py\nindex 111..222 100644\n--- a/src/m.py\n+++ b/src/m.py\n@@ -1,3 +1,3 @@\n def f(x):\n-    return x\n+    return x + 1\n \ndiff --git a/tests/test_new.py b/tests/test_new.py\nnew file mode 100644\nindex 000..333\n--- /dev/null\n+++ b/tests/test_new.py\n@@ -0,0 +1,2 @@\n+def test_f():\n+    assert f(1) == 2\ndiff --git a/run.sh b/run.sh\nold mode 100644\nnew mode 100755\ndiff --git a/tests/test_old.py b/tests/old_helpers.py\nsimilarity index 100%\nrename from tests/test_old.py\nrename to tests/old_helpers.py\ndiff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n";

    #[test]
    fn files_statuses_modes_and_lines_are_read() {
        let p = parse(DIFF);
        assert!(p.message.contains("Subject: fix clamp"));
        assert_eq!(p.files.len(), 5);
        let m = &p.files[0];
        assert_eq!((m.path(), m.status), ("src/m.py", Status::Modified));
        assert_eq!(m.added, [(2, "    return x + 1".to_string())]);
        assert_eq!(m.removed, [(2, "    return x".to_string())]);
        assert_eq!(p.files[1].status, Status::Added);
        assert_eq!(p.files[1].added.len(), 2);
        assert_eq!(
            (p.files[2].old_mode.as_deref(), p.files[2].new_mode.as_deref()),
            (Some("100644"), Some("100755"))
        );
        assert_eq!(p.files[3].status, Status::Renamed);
        assert_eq!(p.files[3].new_path.as_deref(), Some("tests/old_helpers.py"));
        assert!(p.files[4].binary);
    }

    #[test]
    fn test_paths_and_discovery() {
        assert!(is_test_path("tests/test_x.py") && discovered("tests/test_x.py"));
        assert!(is_test_path("tests/old_helpers.py") && !discovered("tests/old_helpers.py"));
        assert!(discovered("src/a.test.js") && discovered("pkg/x_test.go") && discovered("tests/it.rs"));
        assert!(!is_test_path("src/m.py"));
    }
}
