//! `issues`: pull requests and issues from the code host (BP-23: ING-040, ING-041, ING-045, ING-046).
//!
//! Search lists artefacts by relevance (or recency, without a query) with their title, state, labels
//! and the start of their description. `number` reads one in full: its description, reviews and
//! comments as separate items, each labelled with its author's trust class (`R2` inside the
//! organisation, `X` outside; TOOL-008). Truncated text is marked.

use super::parse;
use crate::common::{Common, Finish, Page, finish, overhead};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, ErrorCode, Item, ToolError};
use crate::schema::{common, enumeration, integer, object, string};
use cerag_catalog::artefact::{Artefact, ArtefactKind, ArtefactQuery, Entry};
use serde::Deserialize;
use serde_json::Value;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        (
            "query",
            string("Words to find in titles, descriptions, comments and reviews; omit to list by recency."),
        ),
        (
            "number",
            integer(
                "Read one pull request or issue in full, with its reviews and comments.",
                1,
                u64::from(u32::MAX),
                1,
            ),
        ),
        (
            "kind",
            enumeration(
                "Pull requests, issues, or both.",
                &["any", "pull_request", "issue"],
                "any",
            ),
        ),
        (
            "state",
            enumeration("Filter by state.", &["any", "open", "closed", "merged"], "any"),
        ),
        ("label", string("Only items with this label.")),
        ("author", string("Only items opened by this login.")),
        ("limit", integer("Results to return.", 1, 50, 10)),
        (
            "repo",
            string("Repository name or path; default: the server's repository."),
        ),
    ];
    props.extend(common(false));
    super::ToolDef {
        name: "issues",
        title: "Pull requests and issues",
        description: "Searches the repository's pull requests and issues, synced from the code host: titles, \
descriptions, review decisions and comments, each labelled with its author's trust class. Use it to find why \
code changed, a bug's discussion, or review feedback; with `number`, read one in full. Not for code: use \
search. Example: {\"query\": \"checkout timeout\", \"state\": \"closed\"}",
        input: object(props, &[]),
        core: false,
    }
}

#[derive(Deserialize)]
struct Args {
    query: Option<String>,
    number: Option<u64>,
    kind: Option<String>,
    state: Option<String>,
    label: Option<String>,
    author: Option<String>,
    limit: Option<usize>,
    #[serde(flatten)]
    common: Common,
}

/// Characters of a description shown in a search result.
const PREVIEW: usize = 400;

fn citation(a: &Artefact, entry: Option<&Entry>) -> String {
    let k = match a.kind {
        ArtefactKind::PullRequest => "pr",
        ArtefactKind::Issue => "issue",
    };
    match entry {
        Some(e) if e.entry != "body" => format!("{k}:{}#{}/{}/{}", a.repo, a.number, e.entry, e.id),
        _ => format!("{k}:{}#{}", a.repo, a.number),
    }
}

fn preview(text: &str) -> (String, bool) {
    if text.chars().count() <= PREVIEW {
        return (text.to_string(), false);
    }
    (text.chars().take(PREVIEW).collect(), true)
}

fn item(a: &Artefact, e: &Entry, text: String, cut: bool, score: Option<f64>) -> Item {
    Item {
        citation: citation(a, Some(e)),
        id: None,
        trust: e.trust,
        class: Vec::new(),
        data: Data::Artefact {
            artefact: a.kind.as_str().into(),
            number: a.number,
            title: a.title.clone(),
            state: a.state.clone(),
            labels: a.labels.clone(),
            entry: e.entry.clone(),
            author: e.author.clone(),
            association: e.association.clone(),
            review_state: e.state.clone(),
            path: e.path.clone(),
            line: e.line,
            updated: cerag_git::iso_utc(a.updated_at as i64),
            text: crate::text::visible_lines(&text),
            truncated: cut || e.truncated_from.is_some(),
        },
        score: score.map(|s| (s * 10_000.0).round() / 10_000.0),
        reason: None,
        project: None,
        licence: None,
    }
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let r = engine.resolve(ctx, a.common.repo.as_deref(), None, false)?;
    let repo = r.scope.repo.clone();
    let kind = match a.kind.as_deref() {
        None | Some("any") => None,
        Some(k) => ArtefactKind::parse(k),
    };
    let (cap, cap_note) = a.common.cap();
    let mut notes: Vec<String> = cap_note.into_iter().collect();
    let catalog = &engine.index.catalog;
    let mut items = Vec::new();
    if let Some(n) = a.number {
        let kinds = match kind {
            Some(k) => vec![k],
            None => vec![ArtefactKind::PullRequest, ArtefactKind::Issue],
        };
        let mut found = None;
        for k in kinds {
            if let Some(x) = catalog.artefact(&repo, k, n).map_err(ToolError::internal)? {
                found = Some(x);
                break;
            }
        }
        let Some(art) = found else {
            return Err(ToolError::new(
                ErrorCode::NotFound,
                format!("no pull request or issue #{n} has been synced for {repo}"),
            ));
        };
        if let Some(b) = &art.branches {
            notes.push(format!(
                "{} into {} at {}; head {}{}",
                b.head_ref,
                b.base_ref,
                b.base_commit,
                b.head_commit,
                b.merge_commit
                    .as_ref()
                    .map(|m| format!("; merged as {m}"))
                    .unwrap_or_default()
            ));
        }
        if !art.changed_files.is_empty() {
            notes.push(format!("{} changed files", art.changed_files.len()));
        }
        // Review comments on a path the caller may not read are left out (SEC-025).
        for e in art
            .entries
            .iter()
            .filter(|e| e.path.as_deref().is_none_or(|p| r.view.allows(p)))
        {
            items.push(item(&art, e, e.text.clone(), false, None));
        }
    } else {
        let q = ArtefactQuery {
            text: a.query.clone().unwrap_or_default(),
            kind,
            state: a.state.clone().filter(|s| s != "any"),
            label: a.label.clone(),
            // Stored authors are pseudonyms when the tenant's policy asks for it (ING-047).
            author: a
                .author
                .clone()
                .map(|x| engine.authors.as_ref().map_or(x.clone(), |p| p.name(&x))),
            limit: a.limit.unwrap_or(10).clamp(1, 50),
        };
        let hits = catalog.search_artefacts(&repo, &q).map_err(ToolError::internal)?;
        if hits.is_empty()
            && catalog
                .search_artefacts(
                    &repo,
                    &ArtefactQuery {
                        limit: 1,
                        ..Default::default()
                    },
                )
                .map_err(ToolError::internal)?
                .is_empty()
        {
            notes.push(format!(
                "no pull requests or issues have been synced for {repo}; they arrive from the code-host pipeline or `cerag issues sync`"
            ));
        }
        for (art, score) in hits {
            let Some(body) = art.entries.first() else { continue };
            let (text, cut) = preview(&body.text);
            let score = if q.text.is_empty() { None } else { Some(score) };
            items.push(item(&art, body, text, cut, score));
        }
    }
    let total = items.len();
    let mut page = Page::new(cap, total, overhead(&r.scope, &r.notes, ctx), ctx.family);
    for it in items {
        page.push(it);
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("issues", raw, 0, total as u64).notes(notes),
    ))
}
