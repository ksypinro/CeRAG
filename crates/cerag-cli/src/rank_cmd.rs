//! Atomic pointer moves for the local trace ranker.

use crate::index_cmd::fail;
use cerag_models::Reranker;
use cerag_models::trace_ranker::{Pointer, TraceRanker, version_path};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

pub fn run(args: &[&str]) -> ExitCode {
    match args {
        ["promote", root, artifact] => change(Path::new(root), Some(Path::new(artifact))),
        ["rollback", root] => change(Path::new(root), None),
        _ => Err("usage: cerag rank promote MODEL_DIR ARTIFACT | cerag rank rollback MODEL_DIR".into()),
    }
    .map_or_else(fail, |()| ExitCode::SUCCESS)
}

fn change(root: &Path, promote: Option<&Path>) -> Result<(), String> {
    if promote.is_some() {
        fs::create_dir_all(root).map_err(|e| e.to_string())?;
    }
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("deploy.lock"))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    let before = match Pointer::load(root) {
        Ok(pointer) => pointer,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && promote.is_some() => Pointer {
            active: None,
            previous: None,
        },
        Err(e) => return Err(e.to_string()),
    };
    let active = if let Some(artifact) = promote {
        let bytes = fs::read(artifact).map_err(|e| e.to_string())?;
        let model = TraceRanker::decode(&bytes).map_err(|e| e.to_string())?;
        let version = &model.info().version;
        let path = version_path(root, version).ok_or("invalid trace ranker version")?;
        let mut staged = tempfile::NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
        staged
            .write_all(&bytes)
            .and_then(|()| staged.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        match staged.persist_noclobber(&path) {
            Ok(_) => (),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => {
                if fs::read(path).map_err(|e| e.to_string())? != bytes {
                    return Err("another artifact already owns this version".into());
                }
            }
            Err(e) => return Err(e.to_string()),
        }
        Some(version.clone())
    } else {
        if let Some(previous) = &before.previous {
            let path = version_path(root, previous).ok_or("invalid prior trace ranker version")?;
            let model = TraceRanker::decode(&fs::read(path).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            if model.info().version != *previous {
                return Err("prior trace ranker version does not match its artifact".into());
            }
        }
        before.previous
    };
    if active != before.active {
        let pointer = Pointer {
            active,
            previous: before.active,
        };
        let mut staged = tempfile::NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
        serde_json::to_writer(staged.as_file_mut(), &pointer).map_err(|e| e.to_string())?;
        staged.as_file().sync_all().map_err(|e| e.to_string())?;
        staged
            .persist(root.join("active.json"))
            .map_err(|e| e.to_string())?;
        fs::File::open(root)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promotes_side_by_side_and_rolls_back_by_pointer() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("models");
        let file = tmp.path().join("candidate.json");
        let a = "123456789012345678901234";
        let b = "123456789012345678901235";
        for version in [a, b] {
            fs::write(
                &file,
                format!(
                    r#"{{"schema":1,"provider":"local","id":"cerag-trace-linear",
                "version":"{version}","tenant":"local","repos":["repo"],"weights":[1,0,0,0]}}"#
                ),
            )
            .unwrap();
            change(&root, Some(&file)).unwrap();
            assert_eq!(TraceRanker::active(&root).unwrap().info().version, version);
        }
        change(&root, None).unwrap();
        assert_eq!(TraceRanker::active(&root).unwrap().info().version, a);
        assert!(version_path(&root, b).unwrap().is_file());
    }
}
