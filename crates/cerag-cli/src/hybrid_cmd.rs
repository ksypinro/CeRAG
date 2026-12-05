//! `cerag hybrid`: publish a snapshot, serve it, and pull proven per-file segments.

use crate::eval_cmd::value;
use crate::index_cmd::{fail, open};
use cerag_cas::{LocalStore, SegmentKey, SegmentStore};
use cerag_catalog::{GenerationKind, ingest, manifest::FileMode};
use cerag_classify::class;
use cerag_server::hybrid::{self, Challenge, Derived, File, Manifest, Principal, Proof, Pull, Scope};
use rustix::fs::{Mode, OFlags, openat};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

const USAGE: &str =
    "usage: cerag hybrid publish --repo REPO --tenant TENANT --generation ID --root DIR --key FILE --out DIR
       cerag hybrid serve --config FILE --snapshot DIR --listen 127.0.0.1:PORT
       cerag hybrid pull --url URL --repo REPO --generation ID --root DIR --key FILE --file PATH...";

pub fn run(args: &[&str]) -> ExitCode {
    let result = match args {
        ["publish", rest @ ..] => publish(rest),
        ["serve", rest @ ..] => serve(rest),
        ["pull", rest @ ..] => pull(rest),
        _ => Err(USAGE.into()),
    };
    result.map_or_else(fail, |()| ExitCode::SUCCESS)
}

fn required<'a>(args: &'a [&str], flag: &str) -> Result<&'a str, String> {
    value(args, flag).ok_or_else(|| format!("{flag} is required\n{USAGE}"))
}

fn scope(args: &[&str]) -> Result<Scope, String> {
    let repo = required(args, "--repo")?;
    if cerag_connectors::RepoName::parse(repo).is_none() {
        return Err("hybrid requires a host repository name".into());
    }
    Ok(Scope {
        repo: repo.into(),
        generation: required(args, "--generation")?.into(),
    })
}

fn path_key(args: &[&str]) -> Result<[u8; 32], String> {
    let text = fs::read_to_string(required(args, "--key")?).map_err(|_| "hybrid path key unavailable")?;
    SegmentKey::from_hex(text.trim())
        .map(|k| k.0)
        .ok_or("invalid hybrid path key".into())
}

fn publish(args: &[&str]) -> Result<(), String> {
    let scope = scope(args)?;
    let key = path_key(args)?;
    let mut manifest = Manifest {
        version: 1,
        tenant: required(args, "--tenant")?.into(),
        scope,
        files: BTreeMap::new(),
    };
    let out = Path::new(required(args, "--out")?);
    if out.exists() {
        return Err("hybrid snapshot already exists".into());
    }
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp = tempfile::tempdir_in(parent).map_err(|_| "cannot stage hybrid snapshot")?;
    let blobs = temp.path().join("blobs");
    fs::create_dir(&blobs).map_err(|_| "cannot stage hybrid blobs")?;
    let segments =
        LocalStore::open(temp.path().join("segments")).map_err(|_| "cannot stage hybrid segments")?;
    let index = open().map_err(|_| "local index unavailable")?;
    let repo =
        cerag_git::Repo::open(required(args, "--root")?).map_err(|_| "local repository unavailable")?;
    let generation = index
        .catalog
        .generation(&manifest.scope.generation)
        .ok()
        .flatten()
        .filter(|g| g.repo == manifest.scope.repo && g.kind == GenerationKind::Base)
        .ok_or("hybrid publication requires a base generation of this repository")?;
    let excluded = class::IGNORED
        | class::SENSITIVE
        | class::UNSCANNED
        | class::HAS_SECRETS
        | class::SUSPECTED_INJECTION
        | class::UNICODE_HAZARD
        | class::BINARY
        | class::LFS_POINTER
        | class::GENERATED
        | class::VENDORED;
    for (path, record) in index
        .files(&generation.id)
        .map_err(|_| "generation manifest unavailable")?
    {
        if record.class_flags & excluded != 0
            || record.size > hybrid::MAX_BLOB as u64
            || !matches!(record.mode, FileMode::Regular | FileMode::Executable)
        {
            continue;
        }
        if !index
            .scan(&record)
            .ok()
            .flatten()
            .is_some_and(|s| s.scan.complete && s.scan.secrets.is_empty())
        {
            continue;
        }
        let Some(tag) = hybrid::tag_path(&key, &manifest.scope.repo, &path) else {
            continue;
        };
        let mut objects = Vec::new();
        for (name, key) in record.segments {
            if matches!(
                name.as_str(),
                ingest::FACTS_SEGMENT | ingest::SCAN_SEGMENT | ingest::CHUNKS_SEGMENT
            ) {
                let raw = index
                    .store
                    .get_raw(&key)
                    .ok()
                    .flatten()
                    .ok_or("local segment unavailable")?;
                objects.push((key, raw));
            }
        }
        if objects.is_empty()
            || objects.iter().map(|(_, raw)| raw.len()).sum::<usize>() > hybrid::MAX_SEGMENTS
        {
            continue;
        }
        let bytes = repo
            .read_blob(&record.blob_oid, hybrid::MAX_BLOB as u64)
            .map_err(|_| "indexed blob unavailable")?;
        let blob = SegmentKey(*blake3::hash(&bytes).as_bytes());
        fs::write(blobs.join(blob.to_hex()), bytes).map_err(|_| "cannot stage hybrid blob")?;
        let mut keys = Vec::new();
        for (key, raw) in objects {
            segments
                .put_raw(&key, &raw)
                .map_err(|_| "cannot stage hybrid segment")?;
            keys.push(key);
        }
        manifest.files.insert(tag, File { blob, segments: keys });
    }
    segments.flush().map_err(|_| "cannot flush hybrid segments")?;
    let file =
        fs::File::create(temp.path().join("manifest.json")).map_err(|_| "cannot stage hybrid manifest")?;
    serde_json::to_writer(&file, &manifest).map_err(|_| "cannot write hybrid manifest")?;
    file.sync_all().map_err(|_| "cannot flush hybrid manifest")?;
    fs::rename(temp.path(), out).map_err(|_| "cannot publish hybrid snapshot")?;
    println!("published {} eligible files", manifest.files.len());
    Ok(())
}

fn serve(args: &[&str]) -> Result<(), String> {
    let cfg = cerag_server::config::ServerConfig::load(Path::new(required(args, "--config")?))?;
    let listen: std::net::SocketAddr = required(args, "--listen")?
        .parse()
        .map_err(|_| "invalid listen address")?;
    if !listen.ip().is_loopback() {
        return Err("hybrid listens on loopback behind TLS termination".into());
    }
    let service = Arc::new(hybrid::Service::open(
        Path::new(required(args, "--snapshot")?),
        &cfg.tenant.name,
    )?);
    let auth_config = cfg
        .auth
        .clone()
        .ok_or("the configuration has no [auth] section")?;
    let catalog = Arc::new(cfg.catalog()?);
    let validators =
        cerag_server::resource::validators(&auth_config, &cerag_server::resource::fetcher(None)?)?;
    let resolver = Arc::new(cerag_server::resource::resolver(&cfg, catalog.clone())?);
    let auth = cerag_mcp::auth::HttpAuth::new(
        auth_config,
        validators,
        resolver,
        catalog.clone(),
        catalog.tenant_id(),
    );
    let router = service.router(catalog, move |req| {
        let caller = auth.authenticate(req).ok()?;
        if caller.identity.kind != cerag_authz::identity::Kind::User {
            return None;
        }
        Some(Principal {
            user: caller.identity.key(),
            tenant: cfg.tenant.name.clone(),
            access: caller.decision.scope,
        })
    });
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(listen)
            .await
            .map_err(|_| "cannot bind hybrid listener")?;
        hybrid::serve(listener, router)
            .await
            .map_err(|_| "hybrid listener failed".into())
    })
}

fn read_local(root: &Path, path: &str) -> Option<Vec<u8>> {
    cerag_git::check_path(path).ok()?;
    let directory = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut fd = rustix::fs::open(root, directory, Mode::empty()).ok()?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        let flags = if parts.peek().is_some() {
            directory
        } else {
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK
        };
        fd = openat(&fd, part, flags, Mode::empty()).ok()?;
    }
    let file = fs::File::from(fd);
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take((hybrid::MAX_BLOB + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= hybrid::MAX_BLOB).then_some(bytes)
}

fn request<T: serde::Serialize, R: serde::de::DeserializeOwned>(
    client: &reqwest::blocking::Client,
    mut endpoint: reqwest::Url,
    route: &str,
    token: &str,
    payload: &T,
) -> Result<R, String> {
    endpoint.set_path(route);
    let response = client
        .post(endpoint)
        .bearer_auth(token)
        .header("Content-Type", "application/json")
        .body(serde_json::to_vec(payload).map_err(|_| "cannot serialize hybrid request")?)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|_| "hybrid request failed")?;
    let limit = (hybrid::MAX_PROOFS * hybrid::MAX_SEGMENTS * 4 + 1024 * 1024) as u64;
    let mut bytes = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "hybrid transfer failed")?;
    if bytes.len() as u64 > limit {
        return Err("hybrid response exceeds limits".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "invalid hybrid response".into())
}

fn pull(args: &[&str]) -> Result<(), String> {
    let scope = scope(args)?;
    let key = path_key(args)?;
    let root = Path::new(required(args, "--root")?);
    let paths: Vec<_> = args
        .windows(2)
        .filter(|w| w[0] == "--file")
        .map(|w| w[1])
        .collect();
    if paths.is_empty() {
        return Err("hybrid pull requires at least one --file".into());
    }
    let endpoint = reqwest::Url::parse(required(args, "--url")?).map_err(|_| "invalid hybrid endpoint")?;
    let loopback = matches!(endpoint.host_str(), Some("127.0.0.1" | "[::1]"));
    if !(endpoint.scheme() == "https" || endpoint.scheme() == "http" && loopback)
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
    {
        return Err("hybrid requires a clean HTTPS endpoint or loopback HTTP".into());
    }
    let token = std::env::var("CERAG_HYBRID_TOKEN").map_err(|_| "hybrid access token unavailable")?;
    let tls = cerag_connectors::tls::client_config(None).map_err(|_| "cannot configure hybrid transport")?;
    let client = reqwest::blocking::Client::builder()
        .tls_backend_preconfigured(tls)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "cannot configure hybrid transport")?;
    let index = open().map_err(|_| "local index unavailable")?;
    let mut received = 0usize;
    for batch in paths.chunks(hybrid::MAX_PROOFS) {
        let files: BTreeMap<_, _> = batch
            .iter()
            .filter_map(|p| Some((hybrid::tag_path(&key, &scope.repo, p)?, read_local(root, p)?)))
            .collect();
        if files.is_empty() {
            continue;
        }
        let challenge: Challenge = request(&client, endpoint.clone(), "/hybrid/challenge", &token, &scope)?;
        let pull = Pull {
            scope: scope.clone(),
            nonce: challenge.nonce,
            proofs: files
                .iter()
                .map(|(tag, bytes)| Proof {
                    tag: tag.clone(),
                    value: hybrid::prove(&challenge.nonce, tag, bytes),
                })
                .collect(),
        };
        let derived: Vec<Derived> = request(&client, endpoint.clone(), "/hybrid/pull", &token, &pull)?;
        let mut seen = BTreeSet::new();
        for file in derived {
            if !files.contains_key(&file.tag) || !seen.insert(file.tag) {
                return Err("unexpected hybrid file".into());
            }
            for (key, object) in file.objects {
                // Bound the uncompressed CAS length before asking the codec to allocate it.
                let len = object
                    .get(39..47)
                    .and_then(|s| s.try_into().ok())
                    .map(u64::from_le_bytes);
                if len.is_none_or(|n| n > 64 * 1024 * 1024) || cerag_cas::open(&object).is_err() {
                    return Err("invalid hybrid segment".into());
                }
                index
                    .store
                    .put_raw(&key, &object)
                    .map_err(|_| "cannot cache hybrid segment")?;
            }
            received += 1;
        }
        index.store.flush().map_err(|_| "cannot flush hybrid segments")?;
    }
    println!("reused segments for {received}/{} requested files", paths.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_reads_only_regular_local_files_without_following_links() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        fs::create_dir(&root).unwrap();
        fs::write(tmp.path().join("outside"), b"private").unwrap();
        fs::write(root.join("file.rs"), b"held").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("outside"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(tmp.path(), root.join("directory")).unwrap();
        assert_eq!(read_local(&root, "file.rs").unwrap(), b"held");
        for path in ["missing", "link", "directory/outside", "../outside", "."] {
            assert!(read_local(&root, path).is_none());
        }
    }
}
