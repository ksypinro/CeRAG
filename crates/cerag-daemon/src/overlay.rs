//! Keeping a working-tree overlay current (BP-10), shared by `cerag watch` and the daemon's indexer.

use cerag_catalog::{Index, IngestOptions, OverlayOptions, OverlayReport, update_overlay};
use cerag_git::Repo;

/// Parser isolation for indexing from the `cerag` binary: worker processes running `cerag
/// __parse-worker` (BP-08).
pub fn isolation() -> cerag_parse::Isolation {
    match std::env::current_exe() {
        Ok(program) => cerag_parse::Isolation::Workers {
            program,
            args: vec!["__parse-worker".into()],
            workers: 0,
            memory_bytes: 2 << 30,
            job_timeout: std::time::Duration::from_secs(30),
        },
        Err(_) => cerag_parse::Isolation::default(),
    }
}

/// Updates the overlay of workspace `ws`. When nothing is indexed yet, indexes `HEAD` first.
pub fn update(repo: &Repo, idx: &Index, name: &str, ws: &str) -> Result<OverlayReport, String> {
    let opts = OverlayOptions {
        repo_name: name.to_string(),
        workspace: ws.to_string(),
        isolation: isolation(),
    };
    match update_overlay(repo, &idx.store, &idx.catalog, &opts) {
        Ok(r) => Ok(r),
        Err(e) if e.to_string().contains("no indexed generation") => {
            eprintln!("cerag: indexing HEAD of {name} first");
            let o = IngestOptions {
                repo_name: name.into(),
                rev: "HEAD".into(),
                ref_name: "HEAD".into(),
                config_hash: "cli-defaults".into(),
                isolation: isolation(),
            };
            cerag_catalog::ingest(repo, &idx.store, &idx.catalog, &o).map_err(|e| e.to_string())?;
            update_overlay(repo, &idx.store, &idx.catalog, &opts).map_err(|e| e.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// One line describing an update.
pub fn describe(r: &OverlayReport) -> String {
    format!(
        "overlay {} · {} changed, {} deleted · base {} at {}{} · {:.0} ms",
        r.generation.id,
        r.changed,
        r.deleted,
        r.base.id,
        &r.base.commit[..r.base.commit.len().min(12)],
        if r.exact_base {
            " (HEAD)"
        } else {
            " (nearest indexed ancestor of HEAD, plus a computed diff)"
        },
        r.elapsed.as_secs_f64() * 1000.0
    )
}
