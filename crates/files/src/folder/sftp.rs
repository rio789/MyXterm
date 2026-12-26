use super::*;
use crate::{Files, Request, Transport};
use russh_sftp::{
    client::{Config, RawSftpSession, error::Error},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

#[derive(Debug)]
pub(crate) struct RemoteJob {
    root: String,
    options: FolderScanOptions,
    reply: Option<Reply>,
    cancel: watch::Receiver<bool>,
}

impl Files {
    /// Scan through a separate SFTP subsystem on the existing authenticated connection.
    /// Two scans per Files handle can run concurrently, with space for two queued scans.
    /// The SSH server must allow the additional subsystem channels. Limits match
    /// [scan_local_folder]. Cancellation drops this job's subsystem only.
    ///
    /// SFTP v3 has no atomic no-follow open or filesystem snapshot. The scan never
    /// descends through a listed link and checks paths and metadata around each open
    /// and read. Concurrent path replacement or same-size edits within the server's
    /// timestamp resolution can evade these checks.
    pub fn scan_folder(&self, root: String, options: FolderScanOptions) -> FolderScanJob {
        let (reply, cancel, handle) = channel();
        let mut job = RemoteJob {
            root,
            options,
            reply: Some(reply),
            cancel,
        };
        if !job.root.starts_with('/')
            || job.root.len() > MAX_PATH_BYTES
            || job.root.contains(['\0', '\\'])
            || job.root.split('/').any(|p| matches!(p, "." | ".."))
        {
            job.finish(Err(
                "Folder scan requires an absolute remote folder path.".into()
            ));
        } else {
            job.root = format!(
                "/{}",
                job.root
                    .split('/')
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join("/")
            );
            let _ = self.tx.send(Request::FolderScan(job));
        }
        handle
    }
}

impl RemoteJob {
    pub(crate) fn finish(mut self, outcome: Result<FolderSnapshot, String>) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(outcome);
        }
    }

    pub(crate) async fn run(mut self, transport: &Transport) {
        let mut inventory = Scan::new(self.options.clone());
        let outcome = tokio::select! {
            biased;
            _ = self.cancel.wait_for(|cancelled| *cancelled) => {
                inventory.incomplete();
                Ok(())
            }
            _ = tokio::time::sleep(SCAN_TIME) => {
                inventory.incomplete();
                Ok(())
            }
            result = scan(transport, &self.root, &mut inventory) => result,
        };
        self.finish(outcome.map(|()| inventory.snapshot));
    }
}

impl Drop for RemoteJob {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Err(
                "The file connection closed during the folder scan.".into()
            ));
        }
    }
}

fn kind(attrs: &FileAttributes) -> Kind {
    // POSIX S_IFMT bits from the SFTP permissions attribute. Missing type is unknown.
    match attrs.permissions.map(|mode| mode & 0o170000) {
        Some(0o040000) => Kind::Directory,
        Some(0o100000) => Kind::File,
        Some(0o120000) => Kind::Link,
        Some(0o010000) => Kind::Fifo,
        Some(0o140000) => Kind::Socket,
        Some(0o020000) => Kind::Character,
        Some(0o060000) => Kind::Block,
        _ => Kind::Unknown,
    }
}

fn same(before: &FileAttributes, after: &FileAttributes) -> bool {
    // Ignore atime, which our own reads can change.
    before.size == after.size
        && before.mtime == after.mtime
        && before.uid == after.uid
        && before.gid == after.gid
        && before.permissions == after.permissions
}

fn under(root: &str, relative: &str) -> String {
    if relative.is_empty() {
        root.to_owned()
    } else {
        format!("{}/{relative}", root.trim_end_matches('/'))
    }
}

async fn directory(sftp: &RawSftpSession, dir: &str) -> Result<FileAttributes, String> {
    let attrs = sftp.lstat(dir).await.map_err(|e| e.to_string())?.attrs;
    if kind(&attrs) == Kind::Directory {
        let resolved = sftp.realpath(dir).await.map_err(|e| e.to_string())?;
        if let [entry] = resolved.files.as_slice()
            && entry.filename.as_bytes() == dir.as_bytes()
        {
            return Ok(attrs);
        }
    }
    Err("Folder scan requires a directory without symbolic links in its path.".into())
}

async fn scan(transport: &Transport, root: &str, inventory: &mut Scan) -> Result<(), String> {
    // Read directory pages directly. High-level read_dir collects the whole server listing.
    let sftp =
        RawSftpSession::new_with_config(crate::search::open(transport).await?, Config::default());
    sftp.init().await.map_err(|e| e.to_string())?;

    while let Some((relative, depth)) = inventory.pending.pop_front() {
        let dir = under(root, &relative);
        let listing = async {
            let before = directory(&sftp, &dir).await?;
            let handle = sftp
                .opendir(dir.as_str())
                .await
                .map_err(|e| e.to_string())?
                .handle;
            let result = list(&sftp, &handle, inventory, &relative).await;
            let closed = sftp.close(handle).await;
            let listing = result.map_err(|e| e.to_string())?;
            closed.map_err(|e| e.to_string())?;
            if !same(&before, &directory(&sftp, &dir).await?) {
                return Err("A folder changed during the directory scan.".into());
            }
            Ok::<_, String>((before, listing))
        }
        .await;
        let (before, (paths, capped)) = match listing {
            Ok(listing) => listing,
            Err(error) if depth == 0 => return Err(error),
            Err(_) => {
                inventory.incomplete();
                continue;
            }
        };
        for path in paths {
            let full = under(root, &path);
            if full.len() > MAX_PATH_BYTES {
                inventory.incomplete();
                continue;
            }
            if !directory(&sftp, &dir)
                .await
                .is_ok_and(|after| same(&before, &after))
            {
                inventory.incomplete();
                break;
            }
            let entry = inspect(&sftp, &full, inventory).await;
            if !directory(&sftp, &dir)
                .await
                .is_ok_and(|after| same(&before, &after))
            {
                inventory.incomplete();
                break;
            }
            inventory.record(path, entry, depth);
        }
        if capped {
            break;
        }
    }
    Ok(())
}

async fn list(
    sftp: &RawSftpSession,
    handle: &russh_sftp::protocol::SftpHandle,
    scan: &mut Scan,
    relative: &str,
) -> Result<(BTreeSet<String>, bool), Error> {
    let mut paths = BTreeSet::new();
    loop {
        let page = match sftp.readdir(handle.clone()).await {
            Ok(page) => page.files,
            Err(Error::Status(status)) if status.status_code == StatusCode::Eof => break,
            Err(error) => return Err(error),
        };
        if page.is_empty() {
            // A complete SFTP v3 listing ends with EOF. A zero-entry NAME reply
            // cannot establish coverage.
            scan.incomplete();
            break;
        }
        for file in page {
            let bytes = file.filename.as_bytes();
            let name = std::str::from_utf8(bytes);
            // Count dot records too, so a repeated non-EOF page cannot bypass the limit.
            if !scan.count() {
                return Ok((paths, true));
            }
            match name {
                Ok("." | "..") => {}
                Ok(name) => {
                    if let Some(path) = scan.path(relative, name)
                        && !paths.insert(path)
                    {
                        scan.incomplete();
                    }
                }
                Err(_) => scan.incomplete(),
            }
        }
    }
    Ok((paths, false))
}

async fn inspect(sftp: &RawSftpSession, path: &str, scan: &mut Scan) -> Entry {
    let Ok(response) = sftp.lstat(path).await else {
        return Entry::new(Kind::Unknown);
    };
    let before = response.attrs;
    let mut entry = Entry::new(kind(&before));
    entry.digest = match entry.kind {
        Kind::File if before.mtime.is_some() && before.size.is_some_and(|n| scan.can_read(n)) => {
            read_file(sftp, path, &before, scan).await.ok().flatten()
        }
        Kind::Link if before.mtime.is_some() => read_link(sftp, path, &before).await.ok().flatten(),
        _ => None,
    };
    entry
}

async fn read_link(
    sftp: &RawSftpSession,
    path: &str,
    before: &FileAttributes,
) -> Result<Option<[u8; 32]>, Error> {
    let names = sftp.readlink(path).await?.files;
    if let [target] = names.as_slice()
        && target.filename.len() <= MAX_PATH_BYTES
        && same(before, &sftp.lstat(path).await?.attrs)
    {
        return Ok(Some(Sha256::digest(target.filename.as_bytes()).into()));
    }
    Ok(None)
}

async fn read_file(
    sftp: &RawSftpSession,
    path: &str,
    before: &FileAttributes,
    scan: &mut Scan,
) -> Result<Option<[u8; 32]>, Error> {
    let Some(size) = before.size else {
        return Ok(None);
    };
    let handle = sftp
        .open(path, OpenFlags::READ, FileAttributes::empty())
        .await?
        .handle;
    let result: Result<_, Error> = async {
        if !same(before, &sftp.fstat(handle.clone()).await?.attrs)
            || !same(before, &sftp.lstat(path).await?.attrs)
        {
            return Ok(None);
        }
        let mut hash = Sha256::new();
        let mut offset = 0;
        while offset < size {
            let count = (size - offset).min(CHUNK as u64) as u32;
            let bytes = sftp.read(handle.clone(), offset, count).await?.data;
            scan.remaining = scan.remaining.saturating_sub(bytes.len() as u64);
            if bytes.is_empty() || bytes.len() > count as usize {
                return Ok(None);
            }
            offset += bytes.len() as u64;
            hash.update(&bytes);
        }
        Ok((same(before, &sftp.fstat(handle.clone()).await?.attrs)
            && same(before, &sftp.lstat(path).await?.attrs))
        .then(|| hash.finalize().into()))
    }
    .await;
    let closed = sftp.close(handle).await;
    let result = result?;
    closed?;
    Ok(result)
}
