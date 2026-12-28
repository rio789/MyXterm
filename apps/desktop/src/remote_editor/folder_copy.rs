//! Byte-preserving copies of reviewed regular files from folder comparisons.

use super::{local_file, standalone::ComparisonSource};
use gpui::App;
use jettyterm_files::{EditorError, EditorFile, EditorRevision, Files};
use std::{
    path::{Path, PathBuf},
    rc::Weak,
    sync::mpsc,
};

#[derive(Debug)]
pub(crate) enum CopyError {
    Disconnected,
    Unconfirmed,
    File(EditorError),
}

impl From<EditorError> for CopyError {
    fn from(error: EditorError) -> Self {
        Self::File(error)
    }
}

#[derive(Clone)]
pub(crate) enum Endpoint {
    Local(PathBuf),
    Sftp { path: String, worker: Weak<Files> },
}

pub(crate) struct Snapshot {
    pub bytes: Vec<u8>,
    revision: Revision,
}

#[derive(PartialEq, Eq)]
enum Revision {
    Local(local_file::LocalRevision),
    Sftp(EditorRevision),
}

impl Snapshot {
    pub(crate) fn unchanged(&self, other: &Self) -> bool {
        self.revision == other.revision
    }
}

pub(crate) enum Read {
    Local(PathBuf),
    Sftp(mpsc::Receiver<Result<EditorFile, EditorError>>),
}

pub(crate) struct Write(PendingWrite);

enum PendingWrite {
    Local(PathBuf, Vec<u8>, local_file::LocalRevision),
    CreateLocal(PathBuf, Vec<u8>),
    DeleteLocal(PathBuf, local_file::LocalRevision),
    Sftp(mpsc::Receiver<Result<EditorFile, EditorError>>),
}

fn canonical_file(path: &Path) -> Result<(), EditorError> {
    let canonical = path
        .canonicalize()
        .map_err(|err| EditorError::Remote(err.to_string()))?;
    if canonical != path {
        return Err(EditorError::UnsafePath);
    }
    Ok(())
}

fn create_local(path: &Path, bytes: &[u8]) -> Result<(), EditorError> {
    use std::io::Write as _;
    fn io_error(err: std::io::Error) -> EditorError {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            EditorError::Conflict
        } else {
            EditorError::Remote(err.to_string())
        }
    }

    let parent = path.parent().ok_or(EditorError::UnsafePath)?;
    canonical_file(parent)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(io_error)?;
    staged.write_all(bytes).map_err(io_error)?;
    staged.as_file().sync_all().map_err(io_error)?;
    canonical_file(parent)?;
    staged
        .persist_noclobber(path)
        .map_err(|err| io_error(err.error))?;
    Ok(())
}

impl Endpoint {
    pub(crate) fn bind(file: &ComparisonSource, cx: &App) -> Result<Self, CopyError> {
        match file {
            ComparisonSource::Local(path) => Ok(Self::Local(path.clone())),
            ComparisonSource::Sftp(file) => {
                let conn = file.live_connection(cx).ok_or(CopyError::Disconnected)?;
                let worker = conn.read(cx).sftp_worker().ok_or(CopyError::Disconnected)?;
                Ok(Self::Sftp {
                    path: file.path.clone(),
                    worker,
                })
            }
        }
    }

    pub(crate) fn read(&self) -> Result<Read, CopyError> {
        match self {
            Self::Local(path) => Ok(Read::Local(path.clone())),
            Self::Sftp { path, worker } => Ok(Read::Sftp(
                worker
                    .upgrade()
                    .ok_or(CopyError::Disconnected)?
                    .read_folder_copy(path.clone()),
            )),
        }
    }

    pub(crate) fn check_binding(&self, file: &ComparisonSource, cx: &App) -> Result<(), CopyError> {
        match (self, Self::bind(file, cx)?) {
            (Self::Local(path), Self::Local(current)) if *path == current => Ok(()),
            (
                Self::Sftp { path, worker },
                Self::Sftp {
                    path: current,
                    worker: live,
                },
            ) if *path == current && worker.ptr_eq(&live) => Ok(()),
            _ => Err(CopyError::Disconnected),
        }
    }

    pub(crate) fn delete(&self, expected: Snapshot) -> Result<Write, CopyError> {
        match (self, expected.revision) {
            (Self::Local(path), Revision::Local(revision)) => {
                Ok(Write(PendingWrite::DeleteLocal(path.clone(), revision)))
            }
            (Self::Sftp { path, worker }, Revision::Sftp(revision)) => {
                Ok(Write(PendingWrite::Sftp(
                    worker
                        .upgrade()
                        .ok_or(CopyError::Disconnected)?
                        .delete_folder_file(path.clone(), revision),
                )))
            }
            _ => Err(EditorError::Conflict.into()),
        }
    }

    pub(crate) fn create(&self, bytes: Vec<u8>) -> Result<Write, CopyError> {
        match self {
            Self::Local(path) => Ok(Write(PendingWrite::CreateLocal(path.clone(), bytes))),
            Self::Sftp { path, worker } => Ok(Write(PendingWrite::Sftp(
                worker
                    .upgrade()
                    .ok_or(CopyError::Disconnected)?
                    .create_folder_copy(path.clone(), bytes),
            ))),
        }
    }

    pub(crate) fn replace(&self, bytes: Vec<u8>, expected: Snapshot) -> Result<Write, CopyError> {
        match (self, expected.revision) {
            (Self::Local(path), Revision::Local(rev)) => {
                Ok(Write(PendingWrite::Local(path.clone(), bytes, rev)))
            }
            (Self::Sftp { path, worker }, Revision::Sftp(rev)) => Ok(Write(PendingWrite::Sftp(
                worker
                    .upgrade()
                    .ok_or(CopyError::Disconnected)?
                    .save_folder_copy(path.clone(), bytes, rev),
            ))),
            _ => Err(EditorError::Conflict.into()),
        }
    }
}

impl Read {
    pub(crate) fn take(self) -> Result<Snapshot, CopyError> {
        match self {
            Self::Local(path) => {
                canonical_file(&path)?;
                let (bytes, revision) = local_file::read(&path)?;
                canonical_file(&path)?;
                Ok(Snapshot {
                    bytes,
                    revision: Revision::Local(revision),
                })
            }
            Self::Sftp(reply) => {
                let file = reply.recv().map_err(|_| CopyError::Unconfirmed)??;
                Ok(Snapshot {
                    bytes: file.bytes,
                    revision: Revision::Sftp(file.revision),
                })
            }
        }
    }
}

impl Write {
    pub(crate) fn finish(self) -> Result<(), CopyError> {
        match self.0 {
            PendingWrite::Local(path, bytes, revision) => {
                canonical_file(&path)?;
                local_file::save(&path, &bytes, &revision)?;
            }
            PendingWrite::CreateLocal(path, bytes) => create_local(&path, &bytes)?,
            PendingWrite::DeleteLocal(path, expected) => {
                canonical_file(&path)?;
                let (_, current) = local_file::read(&path)?;
                canonical_file(&path)?;
                if current != expected {
                    return Err(EditorError::Conflict.into());
                }
                std::fs::remove_file(&path).map_err(|err| EditorError::Remote(err.to_string()))?;
                let parent = path.parent().ok_or(EditorError::Verification)?;
                if canonical_file(parent).is_err()
                    || !matches!(path.symlink_metadata(), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
                {
                    return Err(EditorError::Verification.into());
                }
            }
            PendingWrite::Sftp(reply) => {
                reply.recv().map_err(|_| CopyError::Unconfirmed)??;
            }
        }
        Ok(())
    }
}
