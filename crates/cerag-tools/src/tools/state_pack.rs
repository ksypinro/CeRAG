//! Compaction to cited state (CTX-071, BP-34): `context_pack` with a `state` argument.
//!
//! A session hands over what it has established, each claim with its citations, plus its decisions,
//! open questions and the files it touched. `state_pack` checks every citation against the current
//! scope and returns the session's state as labelled data. A client can then clear earlier tool results
//! and continue from it.
//!
//! - **Changed since retrieval.** A citation whose file has a different blob in the current scope than
//!   at the cited commit is flagged `changed`; one that no longer resolves is flagged with its status.
//! - **The snapshot.** With the `snapshot` token of the session's last `context_pack`, files of that
//!   pack whose content changed are listed too (CTX-004).
//!
//! Claims, decisions and questions are the session's own text, labelled `X` (not verified by CERAG);
//! the citations' checks are CERAG's (`S`).

use super::parse;
use crate::common::{Common, Finish, Page, finish, overhead};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, Item, ToolError};
use cerag_core::trust::TrustClass;
use serde::Deserialize;
use serde_json::{Value, json};

/// The `state` argument of `context_pack`.
pub(super) fn schema() -> Value {
    json!({
        "type": "object",
        "description": "Compact the session instead of assembling: claims with citations, decisions, questions, files touched.",
        "properties": {
            "established": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {"claim": {"type": "string"}, "citations": {"type": "array", "items": {"type": "string"}}},
                    "required": ["claim", "citations"],
                },
            },
            "decisions": {"type": "array", "items": {"type": "string"}},
            "questions": {"type": "array", "items": {"type": "string"}},
            "touched": {"type": "array", "items": {"type": "string"}},
        },
        "required": ["established"],
    })
}

#[derive(Deserialize)]
struct Claim {
    claim: String,
    citations: Vec<String>,
}

#[derive(Deserialize)]
struct State {
    established: Vec<Claim>,
    #[serde(default)]
    decisions: Vec<String>,
    #[serde(default)]
    questions: Vec<String>,
    #[serde(default)]
    touched: Vec<String>,
}

#[derive(Deserialize)]
struct Args {
    state: State,
    #[serde(default)]
    snapshot: Option<String>,
    #[serde(flatten)]
    common: Common,
}

/// Claims and citations kept per call.
const MAX_CLAIMS: usize = 100;
const MAX_CITATIONS: usize = 400;

/// The `validate` checks of some citations, in order: (status, message, path, blob at the cited commit).
fn checks(
    engine: &Engine,
    ctx: &CallContext,
    cites: &[String],
    ref_name: Option<&str>,
) -> Vec<(String, String, String, Option<String>)> {
    if cites.is_empty() {
        return Vec::new();
    }
    let mut args = json!({"text": cites.join("\n"), "limit": cites.len().min(400), "max_tokens": 20_000});
    if let Some(r) = ref_name {
        args["ref"] = json!(r);
    }
    let Ok(v) = super::call(engine, super::Profile::Full, "validate", &args, ctx) else {
        return Vec::new();
    };
    v.results
        .iter()
        .filter_map(|i| match &i.data {
            Data::CitationCheck(c) => Some((
                c.status.clone(),
                c.message.clone(),
                c.path.clone(),
                c.blob.clone(),
            )),
            _ => None,
        })
        .collect()
}

/// A citation without its commit: the same file and lines in the current scope.
fn here(c: &str) -> String {
    c.rsplit_once('@').map_or(c, |(l, _)| l).to_string()
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    // Only the arguments the state pack uses: `context_pack`'s others do not apply.
    let mut only = serde_json::Map::new();
    for k in ["state", "snapshot", "repo", "ref", "require_fresh", "max_tokens"] {
        if let Some(v) = raw.get(k) {
            only.insert(k.to_string(), v.clone());
        }
    }
    let a: Args = parse(&Value::Object(only))?;
    let st = a.state;
    if st.established.len() > MAX_CLAIMS {
        return Err(ToolError::param(
            "established",
            format!("at most {MAX_CLAIMS} claims"),
            &[],
        ));
    }
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let all: Vec<String> = st
        .established
        .iter()
        .flat_map(|c| c.citations.iter().cloned())
        .take(MAX_CITATIONS)
        .collect();
    // As cited, then as the same file and lines now.
    let then = checks(engine, ctx, &all, a.common.ref_name.as_deref());
    let now = checks(
        engine,
        ctx,
        &all.iter().map(|c| here(c)).collect::<Vec<_>>(),
        a.common.ref_name.as_deref(),
    );
    let mut items: Vec<Item> = Vec::new();
    let (mut changed, mut invalid) = (0, 0);
    let mut k = 0;
    for c in &st.established {
        let mut cited = Vec::new();
        for cite in &c.citations {
            let (Some(t), Some(n)) = (then.get(k), now.get(k)) else {
                break;
            };
            k += 1;
            let ok = t.0 == "valid";
            let differs = ok && n.0 == "valid" && t.3.is_some() && n.3.is_some() && t.3 != n.3;
            changed += usize::from(differs);
            invalid += usize::from(!ok);
            cited.push(json!({
                "citation": cite, "status": t.0,
                "changed": differs,
                "note": if !ok { t.1.clone() } else if differs { "the file changed since this was read; reread it".into() } else { String::new() },
            }));
        }
        items.push(Item {
            citation: format!("state:{}", items.len() + 1),
            id: None,
            trust: TrustClass::External,
            class: Vec::new(),
            data: Data::Status {
                status: json!({"claim": c.claim, "citations": cited}),
            },
            score: None,
            reason: None,
            project: None,
            licence: None,
        });
    }
    // Files of the session's last pack that changed since (CTX-004).
    let mut pack_changed: Vec<String> = Vec::new();
    if let Some(token) = &a.snapshot {
        let key = engine.cursor_key.derive("cerag context snapshot v1");
        if let Some(snap) = cerag_context::snapshot::Snapshot::verify(token, &key) {
            let paths: Vec<String> = st
                .touched
                .iter()
                .chain(then.iter().map(|t| &t.2))
                .cloned()
                .collect();
            let checked = checks(engine, ctx, &paths, a.common.ref_name.as_deref());
            for (p, chk) in paths.iter().zip(&checked) {
                let h = cerag_context::snapshot::path_hash(p);
                if let (Some((_, prefix)), Some(blob)) = (snap.files.iter().find(|(x, _)| *x == h), &chk.3)
                    && *prefix != cerag_context::snapshot::blob_prefix(blob)
                    && !pack_changed.contains(p)
                {
                    pack_changed.push(p.clone());
                }
            }
        }
    }
    let session = json!({
        "claims": st.established.len(), "citations": all.len(), "changed": changed, "invalid": invalid,
        "decisions": st.decisions, "questions": st.questions, "touched": st.touched,
        "changed_since_pack": pack_changed,
        "next": "clear earlier tool results and continue from this state; reread every citation marked changed",
    });
    let (cap, cap_note) = a.common.cap();
    let mut notes: Vec<String> = cap_note.into_iter().collect();
    if changed > 0 {
        notes.push(format!(
            "{changed} citations point at files that changed since they were read"
        ));
    }
    if invalid > 0 {
        notes.push(format!("{invalid} citations do not resolve"));
    }
    let mut page = Page::new(
        cap,
        items.len() + 1,
        overhead(&r.scope, &r.notes, ctx),
        ctx.family,
    );
    page.push(Item {
        citation: format!("state@{}", r.view.cite_label()),
        id: None,
        trust: TrustClass::External,
        class: Vec::new(),
        data: Data::Status { status: session },
        score: None,
        reason: None,
        project: None,
        licence: None,
    });
    let total = items.len() as u64 + 1;
    for it in items {
        if !page.push(it) {
            break;
        }
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("context_pack", raw, 0, total).notes(notes),
    ))
}
