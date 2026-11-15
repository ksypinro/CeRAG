//! Ownership (ING-042, GRA-060): `CODEOWNERS` rules and directory `OWNERS` files, per file version.
//!
//! - `CODEOWNERS` is read from `.github/`, the root, `docs/` or `.gitlab/`, the first found, as GitHub
//!   and GitLab do. Patterns follow `.gitignore` rules relative to the root, and the last matching rule
//!   wins. A pattern with no owners makes a path explicitly unowned. GitLab section headers are skipped.
//! - Where no `CODEOWNERS` rule matches, the nearest `OWNERS` file in the file's directory or above
//!   gives the owners (one per line; comments, `set`, `per-file` and `file:` lines are skipped).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// One ownership rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerRule {
    /// The file the rule is in.
    pub source: String,
    /// Its line.
    pub line: u32,
    /// The pattern (`*` for an `OWNERS` file's directory).
    pub pattern: String,
    /// Owners, as indices into the owner list.
    pub owners: Vec<u32>,
}

/// Ownership of a generation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ownership {
    /// Owner names (`@org/team`, `@user`, `user@example.com`).
    pub owners: Vec<String>,
    /// Rules.
    pub rules: Vec<OwnerRule>,
    /// The rule that owns each file, by file index; `u32::MAX` for none.
    pub file_rule: Vec<u32>,
}

const CODEOWNERS: [&str; 4] = [
    ".github/CODEOWNERS",
    "CODEOWNERS",
    "docs/CODEOWNERS",
    ".gitlab/CODEOWNERS",
];

/// Evaluates ownership for `paths` from the ownership files in `files` (path to content).
pub fn evaluate(paths: &[String], files: &BTreeMap<String, Vec<u8>>) -> Ownership {
    let mut o = Ownership::default();
    let mut owner_index: BTreeMap<String, u32> = BTreeMap::new();
    let mut intern = |o: &mut Ownership, name: &str| -> u32 {
        *owner_index.entry(name.to_string()).or_insert_with(|| {
            o.owners.push(name.to_string());
            o.owners.len() as u32 - 1
        })
    };
    // CODEOWNERS: one matcher over every pattern; the last match wins.
    let mut matcher = None;
    let mut by_pattern: BTreeMap<String, u32> = BTreeMap::new();
    if let Some((source, text)) = CODEOWNERS.iter().find_map(|p| {
        files
            .get(*p)
            .map(|t| (p.to_string(), String::from_utf8_lossy(t).into_owned()))
    }) {
        let mut b = ignore::gitignore::GitignoreBuilder::new("");
        for (i, line) in text.lines().enumerate() {
            let l = line.split(" #").next().unwrap_or(line).trim();
            if l.is_empty() || l.starts_with('#') || l.starts_with('[') || l.starts_with("^[") {
                continue;
            }
            let mut parts = l.split_whitespace();
            let Some(pattern) = parts.next() else { continue };
            let owners: Vec<u32> = parts.map(|n| intern(&mut o, n)).collect();
            if b.add_line(None, pattern).is_err() {
                continue;
            }
            o.rules.push(OwnerRule {
                source: source.clone(),
                line: i as u32 + 1,
                pattern: pattern.to_string(),
                owners,
            });
            by_pattern.insert(pattern.to_string(), o.rules.len() as u32 - 1);
        }
        matcher = b.build().ok();
    }
    // OWNERS files, by directory.
    let mut dir_rule: BTreeMap<String, u32> = BTreeMap::new();
    for (path, text) in files {
        if path.rsplit('/').next() != Some("OWNERS") {
            continue;
        }
        let dir = path.rfind('/').map(|i| &path[..i]).unwrap_or("").to_string();
        let owners: Vec<u32> = String::from_utf8_lossy(text)
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim())
            .filter(|l| {
                !l.is_empty()
                    && !l.starts_with("set ")
                    && !l.starts_with("per-file")
                    && !l.starts_with("file:")
                    && !l.contains(' ')
            })
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .iter()
            .map(|n| intern(&mut o, n))
            .collect();
        if owners.is_empty() {
            continue;
        }
        o.rules.push(OwnerRule {
            source: path.clone(),
            line: 1,
            pattern: "*".into(),
            owners,
        });
        dir_rule.insert(dir, o.rules.len() as u32 - 1);
    }
    o.file_rule = paths
        .iter()
        .map(|p| {
            if let Some(m) = &matcher {
                // Ownership rules never apply to rooted or malformed paths; repository paths are clean.
                // The path and each parent directory: the latest rule matching any of them wins.
                if !p.is_empty() && !p.starts_with('/') {
                    let mut best: Option<u32> = None;
                    let mut cur = p.as_str();
                    let mut dir = false;
                    loop {
                        if let ignore::Match::Ignore(g) = m.matched(cur, dir)
                            && let Some(&r) = by_pattern.get(g.original())
                        {
                            best = Some(best.map_or(r, |b| b.max(r)));
                        }
                        match cur.rfind('/') {
                            Some(i) => {
                                cur = &cur[..i];
                                dir = true;
                            }
                            None => break,
                        }
                    }
                    if let Some(r) = best {
                        return r;
                    }
                }
            }
            let mut dir = p.rfind('/').map(|i| &p[..i]).unwrap_or("");
            loop {
                if let Some(&r) = dir_rule.get(dir) {
                    return r;
                }
                if dir.is_empty() {
                    return u32::MAX;
                }
                dir = dir.rfind('/').map(|i| &dir[..i]).unwrap_or("");
            }
        })
        .collect();
    o
}

impl Ownership {
    /// The owners of file `i` and the rule that gave them.
    pub fn of(&self, file: u32) -> Option<(&OwnerRule, Vec<&str>)> {
        let r = *self.file_rule.get(file as usize)?;
        let rule = self.rules.get(r as usize)?;
        Some((
            rule,
            rule.owners
                .iter()
                .map(|&i| self.owners[i as usize].as_str())
                .collect(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_matching_codeowners_rule_wins_then_owners_files() {
        let mut files = BTreeMap::new();
        files.insert(
            ".github/CODEOWNERS".to_string(),
            b"# owners\n*  @org/all\n/src/ @org/core\nsrc/web/** @org/web @alice\n*.md @org/docs\n/src/generated/\n[Section]\n".to_vec(),
        );
        files.insert(
            "lib/OWNERS".to_string(),
            b"# lib\nbob@example.com\nset noparent\n".to_vec(),
        );
        files.insert("CODEOWNERS".to_string(), b"* @ignored\n".to_vec());
        let paths: Vec<String> = [
            "README.md",
            "src/a.rs",
            "src/web/app.ts",
            "src/web/README.md",
            "src/generated/x.rs",
            "lib/x.c",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let o = evaluate(&paths, &files);
        let owners = |i: u32| o.of(i).map(|(_, v)| v.join(" ")).unwrap_or_default();
        assert_eq!(owners(0), "@org/docs");
        assert_eq!(owners(1), "@org/core");
        assert_eq!(owners(2), "@org/web @alice");
        assert_eq!(owners(3), "@org/docs", "the last matching rule wins");
        assert_eq!(owners(4), "", "an ownerless pattern makes the path unowned");
        assert_eq!(owners(5), "@org/all", "CODEOWNERS matches before OWNERS files");
        assert_eq!(o.of(1).unwrap().0.line, 3);
        assert!(
            !o.owners.contains(&"@ignored".to_string()),
            "only the first CODEOWNERS is read"
        );
        let mut no_codeowners = BTreeMap::new();
        no_codeowners.insert("lib/OWNERS".to_string(), b"bob@example.com\n".to_vec());
        let o = evaluate(&["lib/sub/x.c".to_string(), "y.c".to_string()], &no_codeowners);
        assert_eq!(o.of(0).unwrap().1, ["bob@example.com"]);
        assert!(o.of(1).is_none());
    }
}
