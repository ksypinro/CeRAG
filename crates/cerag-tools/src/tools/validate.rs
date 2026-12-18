//! `validate`: check every citation in an answer and apply the grounding policy (BP-20, CTX-061 to
//! CTX-063, CTX-065).
//!
//! A citation is valid when its repository is served here, its commit resolves in that repository, its
//! path is a file at that commit, its line range lies within the file, and its blob id and byte range,
//! when stated, match. A citation into the working tree is checked against the overlay (or the live
//! scan) and labelled uncommitted. Code quoted in the answer is compared with the range its citation
//! names. The answer is the caller's text: it is labelled `X`, and only short excerpts of it are
//! returned.

use super::parse;
use crate::common::{Common, Finish, Page, finish, overhead, resume};
use crate::engine::{CallContext, Engine};
use crate::envelope::{CitationCheck, Data, Envelope, Item, ToolError, UncitedClaim};
use crate::schema::{enumeration, integer, object};
use crate::text::visible;
use cerag_context::TaskClass;
use cerag_context::cite::{self, Citation};
use cerag_context::grounding::{self, BlockKind, QuoteCheck};
use cerag_core::trust::TrustClass;
use cerag_git::Repo;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Longest answer checked, in bytes.
pub const MAX_TEXT: usize = 512 * 1024;
/// Most citations checked per answer.
const MAX_CITATIONS: usize = 2_000;
/// Largest file read to count lines or check a quote.
const MAX_BLOB: u64 = 16 << 20;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        (
            "text",
            json!({ "type": "string", "description": "The answer to check.", "maxLength": MAX_TEXT }),
        ),
        (
            "task_class",
            enumeration(
                "Grounding applies to T2-T5.",
                &["T1", "T2", "T3", "T4", "T5", "T6"],
                "T2",
            ),
        ),
        ("limit", integer("Results.", 1, 2_000, 200)),
    ];
    props.extend(crate::schema::common(true));
    super::ToolDef {
        name: "validate",
        title: "Check citations in an answer",
        description: "Checks every citation in an answer (path:10-20@abc1234, cerag:// URIs, JSON) against the repository: commit, path, line range, blob; compares quoted code; reports whether a T2-T5 answer is grounded. Use it before giving an answer. Example: {\"text\": \"Retries live in src/net.rs:41-78@4f2a9c1.\"}",
        input: object(props, &["text"]),
        core: false,
    }
}

#[derive(Deserialize)]
struct Args {
    text: String,
    #[serde(default)]
    task_class: Option<String>,
    #[serde(default = "two_hundred")]
    limit: usize,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn two_hundred() -> usize {
    200
}

/// A file at a commit: (blob, kind is a regular file or link).
type Tree = HashMap<String, (String, bool)>;

/// What a resolved citation points at.
struct Resolved {
    status: &'static str,
    message: String,
    commit: String,
    blob: Option<String>,
    file_lines: Option<u32>,
    current: bool,
    implicit: bool,
    uncommitted: bool,
    /// The cited text, for the quote check.
    source: Option<String>,
}

impl Resolved {
    fn fail(status: &'static str, message: impl Into<String>) -> Self {
        Resolved {
            status,
            message: message.into(),
            commit: String::new(),
            blob: None,
            file_lines: None,
            current: false,
            implicit: false,
            uncommitted: false,
            source: None,
        }
    }
}

/// Resolves citations, with commits, trees and blobs cached for the call.
struct Checker<'a, 'v> {
    engine: &'a Engine,
    view: &'v crate::view::View<'a>,
    scope_repo: String,
    ctx: CallContext,
    scope_commit: Option<String>,
    overlay: bool,
    commits: HashMap<(String, String), Option<String>>,
    trees: HashMap<(String, String), Arc<Tree>>,
    blobs: HashMap<(String, String), Option<Arc<Vec<u8>>>>,
}

/// Reverses the display-safe markers of a path (`⟦U+202E⟧` back to the character), so citations that
/// CERAG rendered display-safe resolve to the file they name.
fn unvisible(path: &str) -> Option<String> {
    if !path.contains("⟦U+") {
        return None;
    }
    let mut out = String::new();
    let mut rest = path;
    while let Some(i) = rest.find("⟦U+") {
        out.push_str(&rest[..i]);
        let after = &rest[i + "⟦U+".len()..];
        let end = after.find('⟧')?;
        let ch = char::from_u32(u32::from_str_radix(&after[..end], 16).ok()?)?;
        out.push(ch);
        rest = &after[end + '⟧'.len_utf8()..];
    }
    out.push_str(rest);
    Some(out)
}

fn line_table(bytes: &[u8]) -> Vec<u32> {
    cerag_facts::line_table(bytes)
}

/// The text of lines `a..=b` (1-based) of `bytes`.
fn range_text(bytes: &[u8], a: u32, b: u32) -> String {
    let t = line_table(bytes);
    let s = t.get(a as usize - 1).copied().unwrap_or(bytes.len() as u32) as usize;
    let e = t.get(b as usize).copied().unwrap_or(bytes.len() as u32) as usize;
    String::from_utf8_lossy(&bytes[s.min(bytes.len())..e.min(bytes.len()).max(s.min(bytes.len()))])
        .into_owned()
}

impl<'a, 'v> Checker<'a, 'v> {
    /// The repository a citation names, or why it is not served: (status, message).
    fn repo_for(&self, name: Option<&str>) -> Result<(String, Arc<Repo>), (&'static str, &'static str)> {
        let target = match name {
            None => self.engine.target(&self.ctx, Some(&self.scope_repo)),
            Some(n) => self.engine.target(&self.ctx, Some(n)),
        }
        .map_err(|_| ("unknown_repo", "this server does not serve that repository"))?;
        let git = self.engine.git(&target.root).ok_or((
            "unknown_repo",
            "the repository is not readable as a Git repository",
        ))?;
        Ok((target.name.clone(), git))
    }

    fn commit(&mut self, repo_name: &str, git: &Repo, label: &str) -> Option<String> {
        let key = (repo_name.to_string(), label.to_string());
        if let Some(c) = self.commits.get(&key) {
            return c.clone();
        }
        let c = git
            .resolve(label)
            .ok()
            .filter(|c| c.starts_with(label) || label.len() < 7);
        self.commits.insert(key, c.clone());
        c
    }

    fn tree(&mut self, repo_name: &str, git: &Repo, commit: &str) -> Arc<Tree> {
        let key = (repo_name.to_string(), commit.to_string());
        if let Some(t) = self.trees.get(&key) {
            return t.clone();
        }
        let t: Tree = git
            .ls_tree(commit)
            .unwrap_or_default()
            .into_iter()
            .map(|e| {
                let file = !matches!(e.kind, cerag_git::EntryKind::Submodule);
                (e.path, (e.oid, file))
            })
            .collect();
        let t = Arc::new(t);
        self.trees.insert(key, t.clone());
        t
    }

    fn blob(&mut self, repo_name: &str, git: &Repo, oid: &str) -> Option<Arc<Vec<u8>>> {
        let key = (repo_name.to_string(), oid.to_string());
        if let Some(b) = self.blobs.get(&key) {
            return b.clone();
        }
        let b = git.read_blob(oid, MAX_BLOB).ok().map(Arc::new);
        self.blobs.insert(key, b.clone());
        b
    }

    /// Checks the range and the stated blob and bytes against a file's content.
    fn check_content(c: &Citation, bytes: Option<&[u8]>, blob: Option<&str>, mut r: Resolved) -> Resolved {
        if let (Some(want), Some(have)) = (c.blob.as_deref(), blob)
            && !(want.len() >= 7 && have.starts_with(&want.to_lowercase()))
        {
            return Resolved {
                status: "blob_mismatch",
                message: "the stated blob id is not the file's blob at that commit".into(),
                ..r
            };
        }
        let Some(bytes) = bytes else {
            r.message = "the file exists; it is too large to read, so its lines were not counted".into();
            return r;
        };
        let lines = line_table(bytes).len() as u32 - u32::from(bytes.is_empty());
        r.file_lines = Some(lines);
        if let Some(b) = c.end_line
            && b > lines
        {
            return Resolved {
                status: "out_of_range",
                message: format!("the file has {lines} lines; the citation ends at line {b}"),
                ..r
            };
        }
        if let Some((s, e)) = c.bytes {
            if e > bytes.len() as u64 {
                return Resolved {
                    status: "byte_mismatch",
                    message: format!("the file has {} bytes; the byte range ends at {e}", bytes.len()),
                    ..r
                };
            }
            let t = line_table(bytes);
            let line_of = |o: u64| t.partition_point(|&x| (x as u64) <= o) as u32;
            if let (Some(a), Some(b)) = (c.start_line, c.end_line)
                && (line_of(s) != a || line_of(e.saturating_sub(1).max(s)) != b)
            {
                return Resolved {
                    status: "byte_mismatch",
                    message: format!(
                        "the byte range covers lines {}-{}, not {a}-{b}",
                        line_of(s),
                        line_of(e.saturating_sub(1).max(s))
                    ),
                    ..r
                };
            }
        }
        r.source = Some(match (c.start_line, c.end_line) {
            (Some(a), Some(b)) => range_text(bytes, a, b),
            _ => String::from_utf8_lossy(bytes).into_owned(),
        });
        r.message = "repository, commit, path and range check out".into();
        r
    }

    /// Checks a citation into the working tree against the overlay or the live scan.
    fn worktree(&mut self, c: &Citation, implicit: bool) -> Resolved {
        if !self.overlay {
            return Resolved::fail(
                "no_overlay",
                "the citation is into the working tree, but this scope has no working-tree overlay; run `cerag watch`, or cite a commit",
            );
        }
        let base = Resolved {
            status: "valid",
            message: String::new(),
            commit: String::new(),
            blob: None,
            file_lines: None,
            current: true,
            implicit,
            uncommitted: true,
            source: None,
        };
        let path = match self.view.file(&c.path) {
            Ok(Some(_)) => c.path.clone(),
            _ => match unvisible(&c.path).filter(|p| matches!(self.view.file(p), Ok(Some(_)))) {
                Some(p) => p,
                None => {
                    let dir = format!("{}/", c.path);
                    let is_dir = c.start_line.is_none()
                        && self
                            .view
                            .files()
                            .is_ok_and(|f| f.iter().any(|x| x.path.starts_with(&dir)));
                    if is_dir {
                        return Resolved {
                            message: "a directory in the working tree (uncommitted)".into(),
                            ..base
                        };
                    }
                    return Resolved::fail("unknown_path", "no such file in the working tree");
                }
            },
        };
        let c = &Citation { path, ..c.clone() };
        let blob = self.view.blob(&c.path).ok().flatten();
        // The overlay's content, through the repository when the blob is stored, else rendered.
        let bytes = match (&blob, self.view.repo()) {
            (Some(b), Some(git)) if !b.starts_with("worktree:") => git.read_blob(b, MAX_BLOB).ok(),
            _ => match self.view.render(&c.path, None) {
                Ok(cerag_catalog::Rendered::Text(t)) => Some(t.into_bytes()),
                _ => None,
            },
        };
        let r = Resolved {
            blob: blob.clone(),
            ..base
        };
        let mut r = Self::check_content(c, bytes.as_deref(), blob.as_deref(), r);
        if r.status == "valid" {
            r.message = "path and range check out in the working tree (uncommitted)".into();
        }
        r
    }

    fn check(&mut self, c: &Citation) -> Resolved {
        let (repo_name, git) = match self.repo_for(c.repo.as_deref()) {
            Ok(x) => x,
            Err((status, message)) => return Resolved::fail(status, message),
        };
        let implicit = c.commit.is_none();
        let label = match (&c.commit, &c.overlay) {
            (_, Some(_)) => "worktree".to_string(),
            (Some(l), None) => l.clone(),
            (None, None) => {
                if self.overlay {
                    return self.worktree(c, true);
                }
                match &self.scope_commit {
                    Some(s) => s.clone(),
                    None => {
                        return Resolved::fail(
                            "unknown_commit",
                            "the citation names no commit and the scope has none",
                        );
                    }
                }
            }
        };
        if label == "worktree" {
            return self.worktree(c, implicit);
        }
        let Some(commit) = self.commit(&repo_name, &git, &label) else {
            return Resolved::fail(
                "unknown_commit",
                "no commit in this repository starts with that label (or the prefix is ambiguous)",
            );
        };
        let tree = self.tree(&repo_name, &git, &commit);
        // Path-level rules (SEC-025): a path the caller may not read is checked as if it did not exist,
        // at any commit, and a directory exists only through paths they may read.
        let gate = self.ctx.paths.get(&repo_name).cloned();
        let readable = |p: &str| gate.as_ref().is_none_or(|g| g.allows(p));
        let entry = if readable(&c.path) {
            tree.get(&c.path).cloned()
        } else {
            None
        }
        .or_else(|| {
            unvisible(&c.path)
                .filter(|p| readable(p))
                .and_then(|p| tree.get(&p).cloned())
        });
        let Some((oid, file)) = entry else {
            // A whole directory is cited without a range.
            let dir = format!("{}/", c.path);
            if c.start_line.is_none() && tree.keys().any(|k| k.starts_with(&dir) && readable(k)) {
                let current =
                    self.scope_commit.as_deref() == Some(commit.as_str()) && repo_name == self.scope_repo;
                return Resolved {
                    status: "valid",
                    message: "a directory at that commit".into(),
                    commit,
                    current,
                    implicit,
                    ..Resolved::fail("valid", "")
                };
            }
            return Resolved {
                commit: commit.clone(),
                ..Resolved::fail("unknown_path", "no such path at that commit")
            };
        };
        if !file {
            return Resolved {
                commit,
                ..Resolved::fail("not_a_file", "the path is a submodule, not a file")
            };
        }
        let bytes = self.blob(&repo_name, &git, &oid);
        let current = self.scope_commit.as_deref() == Some(commit.as_str()) && repo_name == self.scope_repo;
        let r = Resolved {
            status: "valid",
            message: String::new(),
            commit,
            blob: Some(oid.clone()),
            file_lines: None,
            current,
            implicit,
            uncommitted: false,
            source: None,
        };
        Self::check_content(c, bytes.as_deref().map(Vec::as_slice), Some(&oid), r)
    }
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    if a.text.len() > MAX_TEXT {
        return Err(ToolError::param(
            "text",
            format!("the answer is longer than {MAX_TEXT} bytes; check it in parts"),
            &[],
        ));
    }
    let class = match a.task_class.as_deref() {
        None => TaskClass::T2,
        Some(c) => TaskClass::parse(c).ok_or_else(|| {
            ToolError::param(
                "task_class",
                "unknown task class",
                &["T1", "T2", "T3", "T4", "T5", "T6"],
            )
        })?,
    };
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let overlay = matches!(
        r.scope.served_by,
        crate::envelope::ServedBy::Overlay | crate::envelope::ServedBy::LiveScan
    );
    let mut checker = Checker {
        engine,
        view: &r.view,
        scope_repo: r.scope.repo.clone(),
        ctx: ctx.clone(),
        scope_commit: r.scope.commit.clone(),
        overlay,
        commits: HashMap::new(),
        trees: HashMap::new(),
        blobs: HashMap::new(),
    };
    let text = &a.text;
    let mut cites = cite::extract(text);
    let found = cites.len();
    cites.truncate(MAX_CITATIONS);
    let line_of = |off: usize| text[..off.min(text.len())].matches('\n').count() as u32 + 1;
    let resolved: Vec<Resolved> = cites.iter().map(|c| checker.check(c)).collect();
    // Grounding (CTX-062).
    let blocks = grounding::blocks(text);
    let valid: Vec<(usize, bool)> = cites
        .iter()
        .zip(&resolved)
        .map(|(c, r)| (c.offset, r.status == "valid"))
        .collect();
    let verdict = grounding::assess(class, text, &blocks, &valid);
    // Quotes (CTX-063).
    let offsets: Vec<usize> = cites.iter().map(|c| c.offset).collect();
    let quotes = grounding::quotes(text, &blocks, &offsets);
    let mut per_cite: Vec<Vec<String>> = vec![Vec::new(); cites.len()];
    let (mut matches, mut mismatches, mut unchecked) = (0, 0, 0);
    for q in &quotes {
        let i = q.citation.and_then(|o| offsets.iter().position(|&x| x == o));
        let outcome = match i.and_then(|i| resolved[i].source.as_deref()) {
            Some(src) => grounding::check_quote(&text[q.start..q.end], src),
            None => QuoteCheck::Unchecked,
        };
        match outcome {
            QuoteCheck::Matches => matches += 1,
            QuoteCheck::Mismatch => mismatches += 1,
            QuoteCheck::Unchecked => unchecked += 1,
        }
        if let Some(i) = i
            && outcome != QuoteCheck::Unchecked
        {
            per_cite[i].push(
                if outcome == QuoteCheck::Matches {
                    "matches"
                } else {
                    "mismatch"
                }
                .into(),
            );
        }
    }
    let n_valid = valid.iter().filter(|v| v.1).count();
    // Citation validity, a quality proxy (BP-27).
    cerag_telemetry::recorder::count("citations.checked", &[("result", "valid")], n_valid as u64);
    cerag_telemetry::recorder::count(
        "citations.checked",
        &[("result", "invalid")],
        (cites.len() - n_valid) as u64,
    );
    let mut reasons = verdict.reasons.clone();
    if mismatches > 0 {
        reasons.push(format!("{mismatches} quotes do not match the code they cite"));
    }
    let summary = json!({
        "grounded": verdict.grounded,
        "policy": "T2-T5: every citation validates and every block that makes a repository claim has one (CTX-062)",
        "task_class": class.name(),
        "citations": found,
        "checked": cites.len(),
        "valid": n_valid,
        "invalid": cites.len() - n_valid,
        "uncommitted": resolved.iter().filter(|r| r.uncommitted).count(),
        "claims": verdict.claims,
        "uncited_claims": verdict.uncited.len(),
        "quotes": { "matches": matches, "mismatches": mismatches, "unchecked": unchecked },
        "reasons": reasons,
    });
    cerag_telemetry::recorder::decide("validate", || summary.clone());
    let label = r.view.cite_label();
    let mut items: Vec<Item> = Vec::new();
    for ((c, res), q) in cites.iter().zip(&resolved).zip(per_cite) {
        let short = if res.commit.is_empty() {
            "worktree".to_string()
        } else {
            res.commit.chars().take(7).collect()
        };
        let path = visible(&c.path);
        let citation = if res.status == "valid" {
            cite::compact_form(&path, c.start_line, c.end_line, &short)
        } else {
            visible(&c.text)
        };
        items.push(Item {
            citation,
            id: None,
            trust: TrustClass::System,
            class: Vec::new(),
            data: Data::CitationCheck(CitationCheck {
                written: visible(&c.text.chars().take(300).collect::<String>()),
                form: c.form.name().into(),
                status: res.status.into(),
                message: res.message.clone(),
                answer_line: line_of(c.offset),
                path,
                start_line: c.start_line.unwrap_or(0),
                end_line: c.end_line.unwrap_or(0),
                commit: res.commit.clone(),
                blob: res.blob.clone().filter(|b| !b.starts_with("worktree:")),
                file_lines: res.file_lines,
                uncommitted: res.uncommitted,
                implicit: res.implicit,
                current: res.current,
                quotes: q,
                uri: (res.status == "valid" && !res.uncommitted).then(|| {
                    cite::uri_form(
                        &checker.scope_repo_for(c),
                        &res.commit,
                        &c.path,
                        c.start_line,
                        c.end_line,
                    )
                }),
            }),
            score: None,
            reason: None,
            project: None,
            licence: None,
        });
    }
    for &bi in &verdict.uncited {
        let b = &blocks[bi];
        let excerpt: String = text[b.start..b.end].trim().chars().take(160).collect();
        items.push(Item {
            citation: format!("answer:{}", b.line),
            id: None,
            trust: TrustClass::External,
            class: Vec::new(),
            data: Data::UncitedClaim(UncitedClaim {
                answer_line: b.line,
                block: match b.kind {
                    BlockKind::Item => "item",
                    BlockKind::Row => "row",
                    _ => "paragraph",
                }
                .into(),
                excerpt: visible(&excerpt.replace('\n', " ")),
            }),
            score: None,
            reason: None,
            project: None,
            licence: None,
        });
    }
    // The verdict first, then each citation and each uncited claim, paged.
    let offset = resume(
        engine,
        "validate",
        raw,
        a.cursor.as_deref(),
        &r.view.generation_id(),
    )?;
    let (cap, cap_note) = a.common.cap();
    let mut notes: Vec<String> = cap_note.into_iter().collect();
    if found > MAX_CITATIONS {
        notes.push(format!(
            "only the first {MAX_CITATIONS} of {found} citations were checked"
        ));
    }
    if cites.is_empty() {
        notes.push("no citations were found; they look like path:10-20@abc1234".into());
    }
    let mut page = Page::new(cap, a.limit + 1, overhead(&r.scope, &r.notes, ctx), ctx.family);
    page.push(Item {
        citation: format!("validate@{label}"),
        id: None,
        trust: TrustClass::System,
        class: Vec::new(),
        data: Data::Status { status: summary },
        score: None,
        reason: None,
        project: None,
        licence: None,
    });
    let total = items.len() as u64;
    for it in items.into_iter().skip(offset as usize) {
        if !page.push(it) {
            break;
        }
    }
    let shown = page.items.len().saturating_sub(1) as u64;
    let mut f = Finish::items("validate", raw, offset, total).notes(notes);
    f.advance = Some(shown);
    Ok(finish(engine, ctx, r, page, f))
}

impl Checker<'_, '_> {
    /// The repository a URI names for a citation: its own, else the scope's.
    fn scope_repo_for(&self, c: &Citation) -> String {
        c.repo
            .as_deref()
            .and_then(|n| self.engine.target(&self.ctx, Some(n)).ok())
            .map(|t| t.name.clone())
            .unwrap_or_else(|| self.scope_repo.clone())
    }
}
