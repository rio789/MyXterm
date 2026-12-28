//! EDIT-001. Byte-preserving snapshots on the panel's authenticated SFTP session.
//! The caller binds revisions to the same connection identity across reconnects.
use crate::{Files, Request, join_remote, parent_remote, part_name};
use russh_sftp::{
    client::{SftpSession, error::Error as SftpError, fs::Metadata},
    protocol::{OpenFlags, StatusCode},
};
use sha2::{Digest, Sha256};
use std::{fmt, sync::mpsc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const EDITOR_MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Attributes {
    size: u64,
    mtime: u32,
    mode: u32,
    uid: u32,
    gid: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditorRevision {
    path: String,
    attrs: Attributes,
    digest: [u8; 32],
}

impl EditorRevision {
    pub fn byte_len(&self) -> u64 {
        self.attrs.size
    }

    pub fn modified_unix_seconds(&self) -> i64 {
        i64::from(self.attrs.mtime)
    }
}

#[derive(Clone)]
pub struct EditorFile {
    pub bytes: Vec<u8>,
    pub revision: EditorRevision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorError {
    Conflict,
    TooLarge,
    UnsafePath,
    Unsupported,
    Busy,
    Verification,
    Remote(String),
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Conflict => "The remote file changed. Reload before saving.",
            Self::TooLarge => "The editor limit is 2 MiB.",
            Self::UnsafePath => "Editing requires a regular file, not a link or special file.",
            Self::Unsupported => {
                "Editing requires SFTP with full file attributes and atomic replacement."
            }
            Self::Busy => "The editor queue is full. Retry shortly.",
            Self::Verification => "File contents or permissions could not be verified.",
            Self::Remote(reason) => reason,
        })
    }
}
impl std::error::Error for EditorError {}
fn remote(e: impl fmt::Display) -> EditorError {
    EditorError::Remote(e.to_string())
}

pub(crate) type Outcome = Result<EditorFile, EditorError>;
pub(crate) struct Job {
    path: String,
    operation: Operation,
    require_canonical: bool,
    pub reply: mpsc::Sender<Outcome>,
}

enum Operation {
    Read,
    Replace(Vec<u8>, EditorRevision),
    Create(Vec<u8>),
    Delete(EditorRevision),
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EditorJob")
            .field("write", &!matches!(self.operation, Operation::Read))
            .finish_non_exhaustive()
    }
}

impl Files {
    /// Receive off the UI thread. A disconnected receiver means no confirmed result.
    pub fn read_editor(&self, path: String) -> mpsc::Receiver<Outcome> {
        self.queue_editor(path, Operation::Read, false)
    }

    /// Save against the last confirmed snapshot. Never retries an ambiguous commit.
    pub fn save_editor(
        &self,
        path: String,
        bytes: Vec<u8>,
        expected: EditorRevision,
    ) -> mpsc::Receiver<Outcome> {
        self.queue_editor(path, Operation::Replace(bytes, expected), false)
    }

    /// Snapshot an existing regular file for a directory comparison copy.
    pub fn read_folder_copy(&self, path: String) -> mpsc::Receiver<Outcome> {
        self.queue_editor(path, Operation::Read, true)
    }

    /// Replace only the reviewed destination on this SFTP session.
    pub fn save_folder_copy(
        &self,
        path: String,
        bytes: Vec<u8>,
        expected: EditorRevision,
    ) -> mpsc::Receiver<Outcome> {
        self.queue_editor(path, Operation::Replace(bytes, expected), true)
    }

    /// Create a comparison destination without overwriting any existing entry.
    pub fn create_folder_copy(&self, path: String, bytes: Vec<u8>) -> mpsc::Receiver<Outcome> {
        self.queue_editor(path, Operation::Create(bytes), true)
    }

    /// Remove a reviewed regular file on its original file session.
    pub fn delete_folder_file(
        &self,
        path: String,
        expected: EditorRevision,
    ) -> mpsc::Receiver<Outcome> {
        self.queue_editor(path, Operation::Delete(expected), true)
    }

    fn queue_editor(
        &self,
        path: String,
        operation: Operation,
        require_canonical: bool,
    ) -> mpsc::Receiver<Outcome> {
        let (reply, rx) = mpsc::channel();
        if matches!(&operation, Operation::Replace(bytes, _) | Operation::Create(bytes)
            if bytes.len() > EDITOR_MAX_BYTES)
        {
            let _ = reply.send(Err(EditorError::TooLarge));
        } else {
            let _ = self.tx.send(Request::Editor(Job {
                path,
                operation,
                require_canonical,
                reply,
            }));
        }
        rx
    }
}

fn attrs(m: Metadata) -> Result<Attributes, EditorError> {
    use EditorError::Unsupported;
    if !m.file_type().is_file() {
        return Err(EditorError::UnsafePath);
    }
    let size = m.size.ok_or(Unsupported)?;
    if size > EDITOR_MAX_BYTES as u64 {
        return Err(EditorError::TooLarge);
    }
    Ok(Attributes {
        size,
        mtime: m.mtime.ok_or(Unsupported)?,
        mode: m.permissions.ok_or(Unsupported)? & 0o7777,
        uid: m.uid.ok_or(Unsupported)?,
        gid: m.gid.ok_or(Unsupported)?,
    })
}

async fn stat(s: &SftpSession, path: &str) -> Result<Attributes, EditorError> {
    attrs(s.symlink_metadata(path).await.map_err(remote)?)
}

async fn snapshot(s: &SftpSession, path: &str) -> Outcome {
    let before = stat(s, path).await?;
    let mut file = s.open(path).await.map_err(remote)?;
    if attrs(file.metadata().await.map_err(remote)?)? != before {
        return Err(EditorError::Conflict);
    }
    let mut bytes = Vec::with_capacity(before.size as usize);
    (&mut file)
        .take(EDITOR_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(remote)?;
    if bytes.len() > EDITOR_MAX_BYTES {
        return Err(EditorError::TooLarge);
    }
    if bytes.len() as u64 != before.size || stat(s, path).await? != before {
        return Err(EditorError::Conflict);
    }
    let revision = EditorRevision {
        path: path.into(),
        attrs: before,
        digest: Sha256::digest(&bytes).into(),
    };
    Ok(EditorFile { bytes, revision })
}

impl Job {
    async fn check_canonical(&self, s: &SftpSession) -> Result<(), EditorError> {
        if self.require_canonical && s.canonicalize(&self.path).await.map_err(remote)? != self.path
        {
            return Err(EditorError::UnsafePath);
        }
        Ok(())
    }

    pub async fn run(&self, s: &SftpSession, atomic: bool, control: &crate::Control) -> Outcome {
        let path = self.path.as_str();
        if !path.starts_with('/')
            || path.contains('\0')
            || path[1..].split('/').any(|p| matches!(p, "" | "." | ".."))
        {
            return Err(EditorError::UnsafePath);
        }
        if let Operation::Create(bytes) = &self.operation {
            return create(s, path, bytes, control).await;
        }
        self.check_canonical(s).await?;
        if let Operation::Delete(expected) = &self.operation {
            let file = snapshot(s, path).await?;
            self.check_canonical(s).await?;
            if file.revision != *expected || stat(s, path).await? != expected.attrs {
                return Err(EditorError::Conflict);
            }
            if control.closed.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(remote("The file session closed before deletion."));
            }
            // SFTP REMOVE is path-based. The final stat and REMOVE are separate operations.
            s.remove_file(path).await.map_err(|error| match error {
                SftpError::Status(_) => remote(error),
                _ => EditorError::Verification,
            })?;
            let parent = parent_remote(path);
            if s.canonicalize(&parent).await.ok().as_deref() != Some(parent.as_str())
                || check_missing(s, path).await.is_err()
            {
                return Err(EditorError::Verification);
            }
            return Ok(file);
        }
        let Operation::Replace(bytes, expected) = &self.operation else {
            let file = snapshot(s, path).await?;
            self.check_canonical(s).await?;
            return Ok(file);
        };
        if expected.path != path || stat(s, path).await? != expected.attrs {
            return Err(EditorError::Conflict);
        }
        // Never grant setuid/setgid to edited contents. A writable directory alone
        // must not allow bypassing the original file's write access check.
        if expected.attrs.mode & 0o7000 != 0 {
            return Err(EditorError::Unsupported);
        }
        let mut check = s
            .open_with_flags(path, OpenFlags::WRITE)
            .await
            .map_err(remote)?;
        check.shutdown().await.map_err(remote)?;
        let tmp = join_remote(&parent_remote(path), &part_name("editor"))
            .ok_or(EditorError::UnsafePath)?;
        let mut private = Metadata::empty();
        private.permissions = Some(0o600);
        let mut file = s
            .open_with_flags_and_attributes(
                tmp.as_str(),
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                private,
            )
            .await
            .map_err(remote)?;
        let result = async {
            let initial = attrs(file.metadata().await.map_err(remote)?)?;
            if initial.size != 0 || initial.mode & !0o600 != 0 {
                return Err(EditorError::Verification);
            }
            file.write_all(bytes).await.map_err(remote)?;
            file.flush().await.map_err(remote)?;
            let old = &expected.attrs;
            if (initial.uid, initial.gid) != (old.uid, old.gid) {
                let mut owner = Metadata::empty();
                owner.uid = Some(old.uid);
                owner.gid = Some(old.gid);
                file.set_metadata(owner).await.map_err(remote)?;
            }
            let mut mode = Metadata::empty();
            mode.permissions = Some(old.mode);
            file.set_metadata(mode).await.map_err(remote)?;
            file.sync_all().await.map_err(remote)?;
            file.shutdown().await.map_err(remote)?;
            let mut staged = snapshot(s, &tmp).await?;
            let new = &staged.revision.attrs;
            if staged.bytes != *bytes
                || (new.uid, new.gid, new.mode) != (old.uid, old.gid, old.mode)
            {
                return Err(EditorError::Verification);
            }
            // SFTP v3 has no compare-and-swap. Recheck contents immediately
            // before POSIX rename. Never unlink the original as a fallback.
            if snapshot(s, path).await?.revision != *expected {
                return Err(EditorError::Conflict);
            }
            if stat(s, &tmp).await? != *new {
                return Err(EditorError::Verification);
            }
            self.check_canonical(s).await?;
            if control.closed.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(remote("The file session closed before saving."));
            }
            if !atomic || !s.posix_rename(tmp.as_str(), path).await.map_err(remote)? {
                return Err(EditorError::Unsupported);
            }
            staged.revision.path = path.into();
            Ok(staged)
        }
        .await;
        if result.is_err() {
            let _ = s.remove_file(tmp.as_str()).await;
        }
        result
    }
}

async fn check_missing(s: &SftpSession, path: &str) -> Result<(), EditorError> {
    match s.symlink_metadata(path).await {
        Ok(_) => Err(EditorError::Conflict),
        Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => Ok(()),
        Err(error) => Err(remote(error)),
    }
}

async fn create(s: &SftpSession, path: &str, bytes: &[u8], control: &crate::Control) -> Outcome {
    let parent = parent_remote(path);
    if s.canonicalize(&parent).await.map_err(remote)? != parent {
        return Err(EditorError::UnsafePath);
    }
    check_missing(s, path).await?;
    let tmp = join_remote(&parent, &part_name("editor")).ok_or(EditorError::UnsafePath)?;
    let mut private = Metadata::empty();
    private.permissions = Some(0o600);
    let mut file = s
        .open_with_flags_and_attributes(
            tmp.as_str(),
            OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
            private,
        )
        .await
        .map_err(remote)?;
    let result = async {
        let initial = attrs(file.metadata().await.map_err(remote)?)?;
        if initial.size != 0 || initial.mode & !0o600 != 0 {
            return Err(EditorError::Verification);
        }
        file.write_all(bytes).await.map_err(remote)?;
        file.flush().await.map_err(remote)?;
        file.sync_all().await.map_err(remote)?;
        file.shutdown().await.map_err(remote)?;
        let mut staged = snapshot(s, &tmp).await?;
        if staged.bytes != bytes || staged.revision.attrs.mode != initial.mode {
            return Err(EditorError::Verification);
        }
        if s.canonicalize(&parent).await.map_err(remote)? != parent {
            return Err(EditorError::UnsafePath);
        }
        check_missing(s, path).await?;
        if stat(s, &tmp).await? != staged.revision.attrs {
            return Err(EditorError::Verification);
        }
        if control.closed.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(remote("The file session closed before copying."));
        }
        // A hard link can only publish to a free name. Never fall back to overwrite.
        match s.hardlink(tmp.as_str(), path).await {
            Ok(true) => {}
            Ok(false) => return Err(EditorError::Unsupported),
            Err(error @ SftpError::Status(_)) => {
                check_missing(s, path).await?;
                return Err(remote(error));
            }
            Err(_) => return Err(EditorError::Verification),
        }
        staged.revision.path = path.into();
        Ok(staged)
    }
    .await;
    drop(file);
    let cleaned = matches!(s.canonicalize(&parent).await, Ok(current) if current == parent)
        && s.remove_file(tmp.as_str()).await.is_ok();
    if result.is_ok() && !cleaned {
        return Err(EditorError::Verification);
    }
    result
}
