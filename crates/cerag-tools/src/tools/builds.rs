//! CI job results (BP-47).

use super::parse;
use crate::common::{Common, Finish, Page, finish, overhead, resume};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, Item, ToolError};
use crate::schema::{common, integer, object, string};
use cerag_catalog::ci::{Query, Status};
use cerag_core::trust::TrustClass;
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const NAME: &str = "builds";

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        ("commit", string("Commit SHA to inspect.")),
        ("run", string("Provider-prefixed CI run identifier.")),
        (
            "status",
            json!({"type": "string", "enum": Status::NAMES, "description": "Only jobs with this status."}),
        ),
        ("job", string("Only this exact job name.")),
        ("limit", integer("Maximum jobs to return.", 1, 50, 10)),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: NAME,
        title: "Inspect CI builds and test failures",
        description: "Reads a commit's CI jobs or a specific CI run. Each job includes its status, first failing step, redacted failure excerpt and failed test names. Use it to diagnose a failed build or compare CI job states. Example: {\"run\": \"local:make-ci\", \"status\": \"failed\"}",
        input: object(props, &[]),
        core: false,
    }
}

#[derive(Deserialize)]
struct Args {
    commit: Option<String>,
    run: Option<String>,
    status: Option<String>,
    job: Option<String>,
    limit: Option<usize>,
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    if a.commit.is_some() == a.run.is_some() || a.run.as_deref() == Some("") {
        return Err(ToolError::param(
            "commit",
            "specify one of commit or run",
            &["commit", "run"],
        ));
    }
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let gated = r.view.gate().is_some();
    let commit = a
        .commit
        .map(|commit| {
            if matches!(commit.len(), 40 | 64) && commit.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(commit.to_ascii_lowercase());
            }
            r.view
                .repo()
                .and_then(|repo| repo.resolve(&commit).ok())
                .ok_or_else(|| ToolError::param("commit", "unknown commit", &[]))
        })
        .transpose()?;
    let query = Query {
        commit: commit.as_deref(),
        run: a.run.as_deref(),
        job: a.job.as_deref(),
        status: a.status.as_deref().map(Status::parse),
    };
    let limit = a.limit.unwrap_or(10);
    let offset = resume(engine, NAME, raw, a.cursor.as_deref(), &r.view.generation_id())?;
    let (jobs, total) = engine
        .index
        .catalog
        .ci_build_page(&r.scope.repo, &query, limit, offset)
        .map_err(ToolError::internal)?;
    let (cap, cap_note) = a.common.cap();
    let notes = cap_note.into_iter().collect();
    let mut page = Page::new(cap, limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    for build in jobs.into_iter().take(limit) {
        let failing_step = build.job.failing_step().map(String::from);
        let failure = build.job.failure;
        let source = (&r.scope.repo, &build.job.run.id, &build.job.id);
        let digest = blake3::hash(&serde_json::to_vec(&source).expect("string tuple encodes as JSON"));
        let citation = format!("ci:{}", digest.to_hex());
        let metadata_flag = crate::text::ci_injection(
            [
                build.job.run.commit.as_str(),
                build.job.run.id.as_str(),
                build.job.name.as_str(),
                build.job.status.name(),
            ]
            .into_iter()
            .chain(failing_step.as_deref())
            .chain(build.failing_tests.iter().map(String::as_str))
            .chain(failure.as_ref().map(|e| e.text.value.as_str())),
        );
        let suspected_injection = metadata_flag || failure.as_ref().is_some_and(|e| e.suspected_injection);
        if !page.push(Item {
            citation,
            trust: TrustClass::External,
            id: None,
            class: Vec::new(),
            data: Data::Build {
                commit: build.job.run.commit,
                run: build.job.run.id,
                job: build.job.name,
                status: build.job.status.name().into(),
                failing_step,
                suspected_injection,
                // CI ran over every path: its output and test names are withheld from a caller held
                // to path rules (SEC-025); status and the failing step remain.
                failure_excerpt: failure.map(|e| e.text.value).filter(|_| !gated),
                failing_tests: if gated { Vec::new() } else { build.failing_tests },
                failure_count: build.failure_count,
            },
            score: None,
            reason: None,
            project: None,
            licence: None,
        }) {
            break;
        }
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items(NAME, raw, offset, total).notes(notes),
    ))
}
