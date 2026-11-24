//! Private run bundles and a single-writer journal.

use crate::run::{Event, Mode, Run};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;

/// Immutable inputs for a managed run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// Safe local run identifier.
    pub id: String,
    /// How the run receives agent actions.
    pub mode: Mode,
    /// The change request.
    pub task: String,
    /// Identity supplied by the trusted entry point.
    pub requester: String,
    /// Canonical repository path.
    pub repository: PathBuf,
    /// Repository tenant and authorization scope.
    pub scope: String,
    /// Ref resolved at intake.
    pub target: String,
    /// Commit resolved at intake.
    pub base: String,
    /// Pinned index generation, if available.
    pub generation: Option<String>,
    /// Model and harness identifiers.
    pub models: Vec<String>,
    /// Digest of the blueprint bytes.
    pub blueprint_hash: String,
    /// Effective policy and budget values.
    pub configuration: Value,
    /// Criteria owned by intake.
    pub acceptance: Vec<Criterion>,
}

/// A criterion whose identity and text are immutable after intake.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Criterion {
    /// Stable criterion ID.
    pub id: String,
    /// Original criterion text and evidence expectations.
    pub text: String,
}

/// Acceptance item status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceStatus {
    /// Waiting for evidence.
    Pending,
    /// In progress.
    InProgress,
    /// The agent reported completion.
    Complete,
}

/// Content-addressed private run data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blob(String);

impl Blob {
    /// BLAKE3 of the stored bytes.
    pub fn digest(&self) -> &str {
        &self.0
    }
}

/// One committed observation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry {
    /// A lifecycle transition and its explanation.
    Transition {
        /// Typed input to the lifecycle reducer.
        event: Event,
        /// Why the controller accepted the observation.
        reason: String,
    },
    /// An operation was admitted before execution.
    Intent {
        /// Reservation ID, equal to the entry sequence.
        id: u64,
        /// Validated operation name.
        operation: String,
        /// BP-57 request hash of the redacted archived arguments.
        request_hash: String,
        /// Redacted archived arguments.
        arguments: Blob,
    },
    /// A completed or recovered operation.
    Completion {
        /// Matching reservation.
        id: u64,
        /// Redacted archived result.
        result: Blob,
    },
    /// Workspace identity and restorable bytes.
    Checkpoint {
        /// Assigned workspace ID.
        workspace: String,
        /// Git snapshot commit, when available.
        commit: Option<String>,
        /// Exact patch stored under private permissions.
        patch: Blob,
    },
    /// Validated plan and later evidence.
    Artifact {
        /// Kind of evidence.
        kind: String,
        /// Associated bytes.
        content: Blob,
    },
    /// An acceptance status changed.
    Acceptance {
        /// Existing criterion ID.
        id: String,
        /// New status.
        status: AcceptanceStatus,
    },
    /// Reservation, settlement, warning or counter state.
    Accounting(Value),
    /// Loop detection state.
    Progress(Value),
    /// CI reservation or result.
    Ci(Value),
}

impl Entry {
    fn blob(&self) -> Option<&Blob> {
        match self {
            Self::Intent { arguments, .. } => Some(arguments),
            Self::Completion { result, .. } => Some(result),
            Self::Checkpoint { patch, .. } => Some(patch),
            Self::Artifact { content, .. } => Some(content),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Header {
    version: u32,
    manifest: Manifest,
}

#[derive(Serialize, Deserialize)]
struct Line {
    v: u32,
    seq: u64,
    entries: Vec<Entry>,
}

/// An opened and exclusively locked run bundle.
pub struct Journal {
    dir: PathBuf,
    file: Option<File>,
    _lock: File,
    manifest: Manifest,
    run: Run,
    entries: Vec<Entry>,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 96 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn private_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).recursive(true).create(path)
}

fn atomic(dir: &Path, name: &str, data: &[u8], replace: bool) -> io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.as_file().sync_all()?;
    let destination = dir.join(name);
    if replace {
        file.persist(destination)?;
    } else {
        file.persist_noclobber(destination)?;
    }
    File::open(dir)?.sync_all()
}

fn json<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(io::Error::other)
}

impl Journal {
    /// Creates a new private bundle. An existing run is never overwritten.
    pub fn create(root: &Path, manifest: Manifest) -> io::Result<Self> {
        if !safe_id(&manifest.id) || manifest.base.is_empty() {
            return Err(invalid("invalid run id or base"));
        }
        let mut criteria = std::collections::BTreeSet::new();
        if manifest
            .acceptance
            .iter()
            .any(|item| !safe_id(&item.id) || !criteria.insert(&item.id))
        {
            return Err(invalid("invalid or duplicate acceptance item id"));
        }
        private_dir(root)?;
        let dir = root.join(&manifest.id);
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let path = root.join(&manifest.id);
        atomic(
            &path,
            "manifest.json",
            &json(&Header {
                version: VERSION,
                manifest,
            })?,
            false,
        )?;
        Self::open(&path)
    }

    /// Opens a bundle and reduces its committed journal. Only a torn final line is recoverable.
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::read(dir, true)
    }

    /// Validates committed state without changing any bytes in the bundle.
    pub fn inspect(dir: &Path) -> io::Result<Self> {
        Self::read(dir, false)
    }

    fn read(dir: &Path, writable: bool) -> io::Result<Self> {
        let lock = if writable {
            OpenOptions::new()
                .mode(0o600)
                .create(true)
                .truncate(false)
                .write(true)
                .open(dir.join("writer.lock"))?
        } else {
            File::open(dir.join("writer.lock"))?
        };
        rustix::fs::flock(
            &lock,
            if writable {
                rustix::fs::FlockOperation::NonBlockingLockExclusive
            } else {
                rustix::fs::FlockOperation::NonBlockingLockShared
            },
        )?;
        let Header { version, manifest } =
            serde_json::from_slice(&fs::read(dir.join("manifest.json"))?).map_err(io::Error::other)?;
        if version != VERSION {
            return Err(invalid("unsupported run manifest version"));
        }
        let path = dir.join("run.jsonl");
        let file = if writable {
            let file = OpenOptions::new()
                .mode(0o600)
                .create(true)
                .append(true)
                .read(true)
                .open(&path)?;
            File::open(dir)?.sync_all()?;
            Some(file)
        } else {
            None
        };
        let bytes = fs::read(path)?;
        let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let mut journal = Self {
            dir: dir.into(),
            file,
            _lock: lock,
            run: Run::new(manifest.base.clone()),
            manifest,
            entries: Vec::new(),
        };
        for raw in bytes[..end].split_inclusive(|b| *b == b'\n') {
            let line: Line = serde_json::from_slice(raw).map_err(io::Error::other)?;
            if line.v != VERSION || line.seq != journal.next_sequence() || line.entries.is_empty() {
                return Err(invalid("unexpected journal sequence or version"));
            }
            journal.run = journal.validate(&line.entries)?;
            journal.entries.extend(line.entries);
        }
        if end != bytes.len()
            && let Some(file) = &journal.file
        {
            file.set_len(end as u64)?;
            file.sync_all()?;
        }
        Ok(journal)
    }

    fn validate(&self, entries: &[Entry]) -> io::Result<Run> {
        let mut run = self.run.clone();
        let mut pending = self
            .entries
            .iter()
            .rev()
            .find_map(|entry| match entry {
                Entry::Intent { id, .. } => Some(Some(*id)),
                Entry::Completion { .. } => Some(None),
                _ => None,
            })
            .flatten();
        for (offset, entry) in entries.iter().enumerate() {
            if let Some(blob) = entry.blob() {
                self.load(blob)?;
            }
            match entry {
                Entry::Transition { event, .. } => run.apply(event).map_err(invalid)?,
                Entry::Intent { id, .. }
                    if pending.is_none() && *id == self.next_sequence() + offset as u64 =>
                {
                    pending = Some(*id)
                }
                Entry::Completion { id, .. } if pending == Some(*id) => pending = None,
                Entry::Intent { .. } | Entry::Completion { .. } => {
                    return Err(invalid("unexpected action intent or completion"));
                }
                Entry::Acceptance { id, .. }
                    if !self.manifest.acceptance.iter().any(|item| item.id == *id) =>
                {
                    return Err(invalid("unknown acceptance item"));
                }
                _ => {}
            }
        }
        Ok(run)
    }

    /// Run directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Immutable run inputs.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Current state reduced from committed entries.
    pub fn run(&self) -> &Run {
        &self.run
    }

    /// Entries in committed order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Stable ID available for the next action intent.
    pub fn next_sequence(&self) -> u64 {
        self.entries.len() as u64 + 1
    }

    /// Commits observations together and returns only once synced.
    pub fn commit(&mut self, entries: Vec<Entry>) -> io::Result<()> {
        if entries.is_empty() {
            return Err(invalid("empty journal transaction"));
        }
        let run = self.validate(&entries)?;
        let mut line = json(&Line {
            v: VERSION,
            seq: self.next_sequence(),
            entries,
        })?;
        line.push(b'\n');
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| invalid("read-only run bundle"))?;
        file.write_all(&line)?;
        file.sync_all()?;
        self.run = run;
        let line: Line = serde_json::from_slice(&line).map_err(io::Error::other)?;
        self.entries.extend(line.entries);
        Ok(())
    }

    /// Records a single lifecycle transition.
    pub fn transition(&mut self, event: Event, reason: impl Into<String>) -> io::Result<()> {
        self.commit(vec![Entry::Transition {
            event,
            reason: reason.into(),
        }])
    }

    /// Stores bytes before publishing references to them.
    pub fn store(&self, data: &[u8]) -> io::Result<Blob> {
        let blob = Blob(blake3::hash(data).to_hex().to_string());
        let dir = self.dir.join("blobs");
        private_dir(&dir)?;
        if !dir.join(&blob.0).exists() {
            atomic(&dir, &blob.0, data, false)?;
            File::open(&self.dir)?.sync_all()?;
        }
        self.load(&blob)?;
        Ok(blob)
    }

    /// Returns a referenced object only when its digest matches.
    pub fn load(&self, blob: &Blob) -> io::Result<Vec<u8>> {
        if blob.0.len() != 64 || !blob.0.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid("invalid blob digest"));
        }
        let bytes = fs::read(self.dir.join("blobs").join(&blob.0))?;
        if blake3::hash(&bytes).to_hex().as_str() != blob.0 {
            return Err(invalid(format!("corrupt blob {}", blob.0)));
        }
        Ok(bytes)
    }

    /// Records a cancel request without taking the writer lock.
    pub fn request_cancel(dir: &Path) -> io::Result<()> {
        atomic(dir, "cancel", b"cancel\n", true)
    }

    /// Whether the operator requested cancellation.
    pub fn cancel_requested(dir: &Path) -> bool {
        dir.join("cancel").exists()
    }

    /// Clears the cancellation request when an operator explicitly resumes.
    pub fn clear_cancel(&self) -> io::Result<()> {
        match fs::remove_file(self.dir.join("cancel")) {
            Ok(()) => File::open(&self.dir)?.sync_all(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }
}
