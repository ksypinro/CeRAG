//! `index_status`: scope, freshness and capabilities (TOOL-020, TOOL-033, INC-051, INC-095).

use super::parse;
use crate::common::{Common, Finish, Page, finish, overhead};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, Item, ServedBy, ToolError};
use crate::schema::{common, object, string};
use crate::view::View;
use cerag_core::trust::TrustClass;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![(
        "repo",
        string("Repository name or path; default: the server's repository."),
    )];
    props.extend(common(false));
    super::ToolDef {
        name: "index_status",
        title: "Index status",
        description: "Reports what the index covers: the commit and generation that answer, freshness against \
HEAD, the working-tree overlay, files per language with each language's tier (1: full symbols, 3: text \
only), and which retrieval layers are built. Call it before planning, or when results look stale or \
missing. Example: {}",
        input: object(props, &[]),
        core: false,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(flatten)]
    common: Common,
}

fn tier_of(lang: &str) -> u8 {
    cerag_parse::Registry::builtin()
        .get(lang)
        .map(|l| l.tier)
        .unwrap_or(3)
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let head = r.view.repo().and_then(cerag_git::worktree::head);
    let mut s = Map::new();
    s.insert("head".into(), json!(head));
    let languages: BTreeMap<String, u64>;
    match &r.view {
        View::Indexed(i) => {
            let g = &i.generation;
            let base = match &g.base {
                Some(b) => engine.index.catalog.generation(b).map_err(ToolError::internal)?,
                None => None,
            };
            let counts = base.as_ref().unwrap_or(g);
            languages = counts.stats.languages.clone();
            s.insert(
                "generation".into(),
                json!({
                    "id": g.id,
                    "kind": g.kind,
                    "commit": g.commit,
                    "created_at": cerag_git::iso_utc(g.created_at_unix as i64),
                    "extractor_set": g.extractor_set,
                    "layers": g.layers,
                }),
            );
            if r.scope.served_by == ServedBy::Overlay {
                s.insert(
                    "overlay".into(),
                    json!({
                        "workspace": "default",
                        "changed_paths": g.stats.files,
                        "updated_at": cerag_git::iso_utc(g.created_at_unix as i64),
                        "base_commit_is_head": base.as_ref().map(|b| Some(&b.commit) == head.as_ref()),
                    }),
                );
            }
            let mut c = json!({
                "files": counts.stats.files,
                "bytes": counts.stats.bytes,
                "classes": counts.stats.classes,
                "symbols": counts.stats.symbols,
                "parse_errors": counts.stats.parse_errors,
                "secret_findings": counts.stats.secret_findings,
                "unicode_flags": counts.stats.unicode_flags,
                "skipped_paths": counts.stats.skipped_paths,
            });
            // Files skipped after failing to parse repeatedly (INC-054): shown only when there are some.
            if counts.stats.quarantined > 0 {
                c["quarantined"] = json!(counts.stats.quarantined);
            }
            s.insert("counts".into(), c);
            let generations = engine
                .index
                .catalog
                .generations(&r.scope.repo)
                .map_err(ToolError::internal)?
                .len();
            s.insert("generations".into(), json!(generations));
        }
        View::Live { .. } => {
            let files = r.view.files().map_err(ToolError::internal)?;
            let mut l = BTreeMap::new();
            for f in &files {
                if let Some(x) = &f.language {
                    *l.entry(x.clone()).or_insert(0u64) += 1;
                }
            }
            languages = l;
            s.insert("counts".into(), json!({ "files": files.len() }));
        }
    }
    s.insert(
        "languages".into(),
        Value::Array(
            languages
                .iter()
                .map(|(name, files)| json!({ "language": name, "files": files, "tier": tier_of(name) }))
                .collect(),
        ),
    );
    s.insert(
        "retrieval".into(),
        json!({
            "path": "ready",
            "literal": "ready",
            "regex": "ready",
            "symbol": "ready",
            "ranked": "ready",
            "semantic": "absent",
            "graph": "absent",
        }),
    );
    // The build status (ING-073): "build unavailable" turns precise indexing and test execution
    // off, and tools say so.
    let build = match r.view.repo() {
        Some(repo) => cerag_buildenv::store::Store::new(&engine.notes_home, repo.path()).status(None),
        None => cerag_buildenv::store::BuildStatus::Unknown,
    };
    let mut b = serde_json::to_value(&build).unwrap_or(Value::Null);
    b["note"] = json!(build.note());
    s.insert("build".into(), b);
    s.insert(
        "tools".into(),
        json!({ "version": super::TOOLS_VERSION, "manifest_hash": super::manifest_hash() }),
    );
    // Freshness hint (INC-095): how long this answer stays good enough to reuse.
    s.insert(
        "recheck_after_seconds".into(),
        json!(if r.scope.served_by == ServedBy::Overlay {
            30
        } else {
            300
        }),
    );
    let (cap, cap_note) = a.common.cap();
    let mut page = Page::new(cap, 1, overhead(&r.scope, &r.notes, ctx), ctx.family);
    page.push(Item {
        citation: format!("index@{}", r.view.cite_label()),
        id: None,
        trust: TrustClass::System,
        class: Vec::new(),
        data: Data::Status {
            status: Value::Object(s),
        },
        score: None,
        reason: None,
        project: None,
        licence: None,
    });
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("index_status", raw, 0, 1).notes(cap_note.into_iter().collect()),
    ))
}
