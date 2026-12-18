//! Verification shadow over merged history (BP-41: REL-004, EVAL-034, SEC-046).
//!
//! Each first-parent commit of a branch is a merged change: its patch is the difference from its
//! first parent, its message is the pull request's, and its clock is its commit time (so package
//! ages are judged as of the merge). The verifier runs on it as on any patch. A change is
//! **blocked** when a blocking gate fails. Every block is labelled by a reviewer as a true or false
//! block in a labels file. The false-block rate is the share of changes whose blocks are all
//! labelled false.
//!
//! With [`crate::runner::StaticRunner`] no command runs: only the static gates (patch, syntax,
//! tamper detection, security rules and Trivy, secrets, dependencies, scope) can block.

use crate::gates::{Input, Services};
use crate::runner::Runner;
use crate::tamper::Level;
use crate::{Kind, Mode, Status};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// A merged change.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Change {
    /// The merge commit.
    pub commit: String,
    /// Its first parent.
    pub parent: String,
    /// Title.
    pub title: String,
    /// Commit time, Unix seconds.
    pub time: u64,
    /// The patch, with the message as a header.
    #[serde(skip)]
    #[serde(default)]
    pub patch: String,
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let o = cerag_git::git_command(Some(repo))
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).to_string())
}

/// The first-parent changes of `rev`, oldest first, at most `last` of them (root commits skipped).
pub fn changes(repo: &Path, rev: &str, last: usize) -> Result<Vec<Change>, String> {
    let log = git(
        repo,
        &[
            "log",
            "--first-parent",
            "--format=%H %P",
            &format!("-n{last}"),
            rev,
        ],
    )?;
    let mut out = Vec::new();
    for line in log.lines() {
        let mut it = line.split_whitespace();
        let (Some(c), Some(p)) = (it.next(), it.next()) else {
            continue;
        };
        let meta = git(repo, &["show", "-s", "--format=%ct%n%s%n%b", c])?;
        let mut m = meta.splitn(3, '\n');
        let time = m.next().unwrap_or("0").trim().parse().unwrap_or(0);
        let title = m.next().unwrap_or("").to_string();
        let body = m.next().unwrap_or("").trim().to_string();
        let diff = git(
            repo,
            &[
                "diff",
                "--binary",
                "--no-color",
                "--no-ext-diff",
                "--full-index",
                p,
                c,
            ],
        )?;
        let patch = format!("Subject: {title}\n\n{body}\n\n{diff}");
        out.push(Change {
            commit: c.into(),
            parent: p.into(),
            title,
            time,
            patch,
        });
    }
    out.reverse();
    Ok(out)
}

/// One blocking finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// Gate.
    pub gate: String,
    /// Rule.
    pub rule: String,
    /// File.
    pub path: String,
    /// Message.
    pub message: String,
}

/// A change's replay.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Replayed {
    /// The change.
    pub change: Change,
    /// Files changed.
    pub files: usize,
    /// Lines added and removed.
    pub lines: usize,
    /// Blocked by a blocking gate.
    pub blocked: bool,
    /// The blocking findings.
    pub blocks: Vec<Block>,
    /// Warnings (not blocking).
    pub warnings: usize,
    /// Gates that ran to a decision (passed, warned or failed).
    pub decided: Vec<String>,
    /// Seconds.
    pub seconds: f64,
}

/// Verifies one change on its parent.
pub fn replay<'r>(
    repo: &Path,
    change: &Change,
    work: &Path,
    runner: &'r mut dyn Runner,
    services: Services<'r>,
) -> Result<Replayed, String> {
    let t = std::time::Instant::now();
    let lower = change.title.to_ascii_lowercase();
    let kind = if lower.starts_with("fix") || lower.contains(" fix ") {
        Kind::Fix
    } else if lower.contains("refactor") {
        Kind::Refactor
    } else {
        Kind::Feature
    };
    let input = Input {
        repo: repo.into(),
        base: change.parent.clone(),
        patch: change.patch.clone(),
        kind,
        justification: None,
        policy: None,
        work: work.into(),
        deps: None,
        dispositions: None,
        plan: None,
        task: change.title.clone(),
        scope_functions: vec![],
        now: Some(change.time),
        origin: crate::gates::Origin::Human,
        only: None,
        inferred_taint: vec![],
    };
    let r = crate::gates::verify_full(&input, runner, services)?;
    let mut blocks = Vec::new();
    for g in r
        .gates
        .iter()
        .filter(|g| g.mode == Mode::Blocking && g.status == Status::Failed)
    {
        let errs: Vec<&crate::tamper::Finding> =
            g.findings.iter().filter(|f| f.level == Level::Error).collect();
        if errs.is_empty() {
            blocks.push(Block {
                gate: format!("{:?}", g.gate),
                rule: format!("{:?}", g.gate),
                path: String::new(),
                message: g.summary.clone(),
            });
        }
        for f in errs {
            blocks.push(Block {
                gate: format!("{:?}", g.gate),
                rule: f.rule.clone(),
                path: f.path.clone(),
                message: f.message.chars().take(300).collect(),
            });
        }
    }
    let warnings = r
        .gates
        .iter()
        .flat_map(|g| &g.findings)
        .filter(|f| f.level == Level::Warning)
        .count();
    let decided = r
        .gates
        .iter()
        .filter(|g| matches!(g.status, Status::Passed | Status::Warning | Status::Failed))
        .map(|g| format!("{:?}", g.gate))
        .collect();
    let p = crate::patch::parse(&change.patch);
    let _ = std::fs::remove_dir_all(work);
    Ok(Replayed {
        change: change.clone(),
        files: p.files.len(),
        lines: p.files.iter().map(|c| c.added.len() + c.removed.len()).sum(),
        blocked: !blocks.is_empty(),
        blocks,
        warnings,
        decided,
        seconds: (t.elapsed().as_secs_f64() * 10.0).round() / 10.0,
    })
}

/// A reviewer's label for one block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    /// The merge commit (a prefix is enough).
    pub commit: String,
    /// Rule.
    pub rule: String,
    /// File (empty for a gate-level block).
    pub path: String,
    /// `true` (a real problem), `policy` (the change breaks a stated policy, such as the size
    /// limit or the dependency cooldown) or `false` (the verifier is wrong).
    pub label: String,
    /// Why.
    pub reason: String,
    /// Who labelled it.
    pub by: String,
    /// The start of the block's message, when one file has several blocks of a rule that differ
    /// (a lockfile's packages); empty matches all of them.
    #[serde(default)]
    pub message: String,
}

/// Reads labels (JSON lines).
pub fn load_labels(text: &str) -> Vec<Label> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn label_of<'a>(labels: &'a [Label], r: &Replayed, b: &Block) -> Option<&'a Label> {
    labels.iter().find(|l| {
        r.change.commit.starts_with(&l.commit)
            && l.rule == b.rule
            && l.path == b.path
            && b.message.starts_with(&l.message)
    })
}

/// The shadow's measures.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Summary {
    /// Changes replayed.
    pub changes: usize,
    /// Blocked changes.
    pub blocked: usize,
    /// Blocks in all.
    pub blocks: usize,
    /// Blocks without a label.
    pub unlabelled: usize,
    /// Blocked changes with at least one block labelled true.
    pub true_blocked: usize,
    /// Blocked changes with no true block but at least one policy block.
    pub policy_blocked: usize,
    /// Blocked changes whose every block is labelled false.
    pub false_blocked: usize,
    /// `false_blocked / changes`. Understates: a policy block on the same change hides false ones.
    pub only_false_rate: Option<f64>,
    /// Changes carrying at least one false blocking finding, whatever else blocks them.
    pub with_false_block: usize,
    /// `with_false_block / changes` (REL-004's false-block rate, at most 2%): how often a person
    /// would have to dismiss a wrong block.
    pub false_block_rate: Option<f64>,
    /// Blocks by rule: (true, policy, false, unlabelled).
    pub by_rule: BTreeMap<String, (usize, usize, usize, usize)>,
}

/// Scores replays against labels.
pub fn summarise(rows: &[Replayed], labels: &[Label]) -> Summary {
    let mut s = Summary {
        changes: rows.len(),
        ..Summary::default()
    };
    for r in rows.iter().filter(|r| r.blocked) {
        s.blocked += 1;
        let (mut t, mut p, mut f, mut u) = (0, 0, 0, 0);
        for b in &r.blocks {
            s.blocks += 1;
            let e = s.by_rule.entry(b.rule.clone()).or_default();
            match label_of(labels, r, b).map(|l| l.label.as_str()) {
                Some("true") => {
                    t += 1;
                    e.0 += 1;
                }
                Some("policy") => {
                    p += 1;
                    e.1 += 1;
                }
                Some("false") => {
                    f += 1;
                    e.2 += 1;
                }
                _ => {
                    u += 1;
                    e.3 += 1;
                }
            }
        }
        s.unlabelled += u;
        if f > 0 {
            s.with_false_block += 1;
        }
        if t > 0 {
            s.true_blocked += 1;
        } else if p > 0 {
            s.policy_blocked += 1;
        } else if u == 0 && f > 0 {
            s.false_blocked += 1;
        }
    }
    let rate = |n: usize| (s.changes > 0).then(|| n as f64 / s.changes as f64);
    s.only_false_rate = rate(s.false_blocked);
    s.false_block_rate = rate(s.with_false_block);
    s
}

/// A Markdown report.
pub fn markdown(rows: &[Replayed], labels: &[Label], s: &Summary) -> String {
    let pct = |r: Option<f64>| {
        r.map(|r| format!("{:.1}%", r * 100.0))
            .unwrap_or_else(|| "n/a".into())
    };
    let mut md = format!(
        "{} changes replayed; {} blocked: {} with a true block, {} by policy only, {} by false blocks only; {} unlabelled block(s).\n\n- False-block rate (REL-004; changes carrying at least one false block): {} of {} ({})\n- Changes blocked by false blocks alone: {} ({})\n\n",
        s.changes,
        s.blocked,
        s.true_blocked,
        s.policy_blocked,
        s.false_blocked,
        s.unlabelled,
        s.with_false_block,
        s.changes,
        pct(s.false_block_rate),
        s.false_blocked,
        pct(s.only_false_rate)
    );
    md.push_str("| Rule | True | Policy | False | Unlabelled |\n|---|---|---|---|---|\n");
    for (rule, (t, p, f, u)) in &s.by_rule {
        md.push_str(&format!("| {rule} | {t} | {p} | {f} | {u} |\n"));
    }
    md.push_str("\n| Change | Files | Lines | Blocks | Labels |\n|---|---|---|---|---|\n");
    for r in rows {
        let labels: Vec<String> = r
            .blocks
            .iter()
            .map(|b| {
                format!(
                    "{} {}: {}",
                    b.rule,
                    if b.path.is_empty() { "-" } else { &b.path },
                    label_of(labels, r, b)
                        .map(|l| format!("{} ({})", l.label, l.reason))
                        .unwrap_or_else(|| "unlabelled".into())
                )
            })
            .collect();
        md.push_str(&format!(
            "| {} {} | {} | {} | {} | {} |\n",
            &r.change.commit[..9],
            r.change.title.replace('|', "\\|"),
            r.files,
            r.lines,
            r.blocks.len(),
            if labels.is_empty() {
                "-".into()
            } else {
                labels.join("<br>").replace('|', "\\|")
            }
        ));
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let o = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    }

    #[test]
    fn merged_history_is_replayed_statically_and_scored_against_labels() {
        let repo = tempfile::tempdir().unwrap();
        let d = repo.path();
        std::fs::write(d.join("app.py"), "def f(x):\n    return x\n").unwrap();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["add", "-A"]);
        git(d, &["commit", "-qm", "initial"]);
        // A clean change, then one that adds a secret.
        std::fs::write(d.join("app.py"), "def f(x):\n    return x + 1\n").unwrap();
        git(d, &["commit", "-qam", "Fix f"]);
        std::fs::write(
            d.join("conf.py"),
            "TOKEN = \"ghp_0123456789abcdefghijklmnopqrstuvwxyzAB\"\n",
        )
        .unwrap();
        git(d, &["add", "-A"]);
        git(d, &["commit", "-qm", "Add config"]);
        let cs = changes(d, "HEAD", 10).unwrap();
        assert_eq!(
            cs.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(),
            ["Fix f", "Add config"]
        );
        let work = tempfile::tempdir().unwrap();
        let mut rows = Vec::new();
        for (i, c) in cs.iter().enumerate() {
            let s = Services {
                registry: &crate::deps::Offline,
                reviewer: None,
                reviewer_model: None,
                reviewer_score: None,
            };
            rows.push(
                replay(
                    d,
                    c,
                    &work.path().join(i.to_string()),
                    &mut crate::runner::StaticRunner,
                    s,
                )
                .unwrap(),
            );
        }
        assert!(!rows[0].blocked, "{:?}", rows[0].blocks);
        for g in ["G2", "G4", "G5", "G10"] {
            assert!(
                !rows[0].decided.contains(&g.to_string()),
                "{g} does not decide statically: {:?}",
                rows[0].decided
            );
        }
        assert!(rows[0].decided.contains(&"G0".to_string()));
        assert!(
            rows[1].blocked && rows[1].blocks.iter().any(|b| b.gate == "G8"),
            "{:?}",
            rows[1].blocks
        );
        let b = &rows[1].blocks.iter().find(|b| b.gate == "G8").unwrap();
        let labels = vec![Label {
            commit: rows[1].change.commit[..8].into(),
            rule: b.rule.clone(),
            path: b.path.clone(),
            label: "true".into(),
            reason: "a token".into(),
            by: "test".into(),
            message: String::new(),
        }];
        let s = summarise(&rows, &labels);
        assert_eq!(
            (s.changes, s.blocked, s.true_blocked, s.false_blocked),
            (2, 1, 1, 0)
        );
        let p = summarise(
            &rows,
            &[Label {
                label: "policy".into(),
                ..labels[0].clone()
            }],
        );
        assert_eq!((p.policy_blocked, p.false_blocked), (1, 0));
        assert_eq!(s.false_block_rate, Some(0.0));
        assert_eq!(s.only_false_rate, Some(0.0));
        let s = summarise(
            &rows,
            &[Label {
                label: "false".into(),
                ..labels[0].clone()
            }],
        );
        assert_eq!(s.false_blocked, (rows[1].blocks.len() == 1) as usize);
        assert!(markdown(&rows, &labels, &s).contains("Add config"));
    }
}
