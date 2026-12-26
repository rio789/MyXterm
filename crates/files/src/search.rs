//! EDIT-101. Bounded, read-only search for local and SFTP folders.

pub(crate) mod local;
pub use local::search_local_text;

use crate::{ChildIo, Files, Request, SftpIo, Transport, control_socket, join_remote, ssh};
use regex::{Regex, RegexBuilder};
use russh_sftp::{
    client::{Config, RawSftpSession, error::Error as SftpError},
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use std::{collections::VecDeque, sync::mpsc, time::Duration};
use tokio::sync::watch;

const DIRS: usize = 128;
const ENTRIES: usize = 8192; // Including nonmatching names, so filtering cannot bypass the scan cap.
const FILES: usize = 512;
const RESULTS: usize = 1000;
const DEPTH: usize = 16;
const FILE_BYTES: usize = crate::EDITOR_MAX_BYTES;
const TOTAL_BYTES: usize = 16 * 1024 * 1024;
const TIME: Duration = Duration::from_secs(20);
const PATH_BYTES: usize = 4096;
const QUERY_BYTES: usize = 1024;
const PREVIEW_CHARS: usize = 240;
const CHUNK: u32 = 32 * 1024;

/// Case-sensitive, line-oriented content search with an optional case-sensitive basename filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSearchQuery {
    pub text: String,
    pub regex: bool,
    /// Substring when plain, or whole-name glob with `*` and `?`. An empty filter matches any name.
    pub filename: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSearchMatch {
    pub dir: String,
    pub name: String,
    /// One-based line number. Each matching line is sent once.
    pub line: usize,
    /// Bounded snippet around the first hit in the line.
    pub preview: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextSearchSummary {
    /// Directories opened, including the root.
    pub dirs_scanned: usize,
    /// Stable UTF-8 text files searched.
    pub files_scanned: usize,
    /// Candidate files skipped because they were unreadable, unstable, too large or non-text.
    pub files_skipped: usize,
    /// File content bytes received, including bytes from rejected files.
    pub bytes_read: usize,
    /// Matching lines sent to the receiver.
    pub matches: usize,
    /// A scan limit was reached, or part of the tree could not be inspected.
    pub truncated: bool,
    /// The caller cancelled. Matches emitted before cancellation remain valid.
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSearchEvent {
    Match(TextSearchMatch),
    /// Final event. An error can follow partial results.
    Finished(Result<TextSearchSummary, String>),
}

/// A search can be cancelled from any thread. Clones share the same signal.
#[derive(Debug, Clone)]
pub struct TextSearchCancel(watch::Sender<bool>);

impl TextSearchCancel {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
}

/// Receive on a worker thread. Dropping this handle cancels the scan.
pub struct TextSearchJob {
    rx: mpsc::Receiver<TextSearchEvent>,
    cancel: TextSearchCancel,
}

impl TextSearchJob {
    pub fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<TextSearchEvent, mpsc::RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    pub fn cancel_handle(&self) -> TextSearchCancel {
        self.cancel.clone()
    }
}

impl Drop for TextSearchJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn search_channel() -> (
    mpsc::Sender<TextSearchEvent>,
    watch::Receiver<bool>,
    TextSearchJob,
) {
    let (cancel, cancelled) = watch::channel(false);
    // The result cap also bounds this channel if the consumer is slow or stops polling.
    let (reply, rx) = mpsc::channel();
    let handle = TextSearchJob {
        rx,
        cancel: TextSearchCancel(cancel),
    };
    (reply, cancelled, handle)
}

fn validate_query(query: &TextSearchQuery) -> Result<(), String> {
    if query.text.is_empty() || query.text.len() > QUERY_BYTES || query.filename.len() > QUERY_BYTES
    {
        return Err("The search text is empty or the query is too long.".into());
    }
    Ok(())
}

struct Matcher<'a> {
    text: &'a str,
    regex: Option<Regex>,
    filename: Filename,
}

impl<'a> Matcher<'a> {
    fn new(query: &'a TextSearchQuery) -> Result<Self, String> {
        Ok(Self {
            text: &query.text,
            regex: query.regex.then(|| compile(&query.text)).transpose()?,
            filename: Filename::new(&query.filename)?,
        })
    }

    /// Return false when the scan should stop.
    fn emit_line(
        &self,
        line: &str,
        number: usize,
        dir: &str,
        name: &str,
        reply: &mpsc::Sender<TextSearchEvent>,
        summary: &mut TextSearchSummary,
    ) -> bool {
        let position = match &self.regex {
            Some(regex) => regex.find(line).map(|hit| hit.start()),
            None => line.find(self.text),
        };
        let Some(position) = position else {
            return true;
        };
        if summary.matches == RESULTS {
            summary.truncated = true;
            return false;
        }
        if reply
            .send(TextSearchEvent::Match(TextSearchMatch {
                dir: dir.to_owned(),
                name: name.to_owned(),
                line: number,
                preview: preview(line, position),
            }))
            .is_err()
        {
            summary.cancelled = true;
            return false;
        }
        summary.matches += 1;
        true
    }
}

pub(crate) struct Job {
    root: String,
    query: TextSearchQuery,
    cancel: watch::Receiver<bool>,
    // One terminal event even when a queued or running job is dropped on disconnect.
    reply: Option<mpsc::Sender<TextSearchEvent>>,
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextSearchJob").finish_non_exhaustive()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(TextSearchEvent::Finished(Err(
                "The SFTP connection ended before the search completed.".into(),
            )));
        }
    }
}

impl Files {
    /// Search a folder on the current SSH connection with a read-only SFTP channel.
    ///
    /// The walk is capped at 128 directories, 8192 directory entries, 512 candidate files,
    /// 16 levels below the root, 2 MiB per file, 16 MiB total, 1000 matching lines and 20 seconds
    /// of worker time. SFTP v3 provides no atomic no-follow open. The scanner skips listed links
    /// and rechecks attributes before reading, but cannot give a snapshot of a changing tree.
    pub fn search_text(&self, root: String, query: TextSearchQuery) -> TextSearchJob {
        let (job, handle) = Job::new(root, query);
        if !job.root.starts_with('/')
            || job.root.len() > PATH_BYTES
            || job.root.contains(['\0', '\\'])
            || job.root.split('/').any(|part| matches!(part, "." | ".."))
        {
            job.finish(Err("Search requires an absolute remote folder path.".into()));
        } else if let Err(error) = validate_query(&job.query) {
            job.finish(Err(error));
        } else {
            let _ = self.tx.send(Request::Search(job));
        }
        handle
    }
}

impl Job {
    pub(crate) fn new(root: String, query: TextSearchQuery) -> (Self, TextSearchJob) {
        let (reply, cancelled, handle) = search_channel();
        (
            Self {
                root,
                query,
                cancel: cancelled,
                reply: Some(reply),
            },
            handle,
        )
    }

    pub(crate) fn finish(mut self, outcome: Result<TextSearchSummary, String>) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(TextSearchEvent::Finished(outcome));
        }
    }

    pub(crate) async fn run(mut self, transport: &Transport) {
        let mut summary = TextSearchSummary::default();
        let cancel = self.cancel.clone();
        let outcome = tokio::select! {
            biased;
            _ = self.cancel.wait_for(|cancelled| *cancelled) => {
                summary.cancelled = true;
                Ok(summary)
            }
            _ = tokio::time::sleep(TIME) => {
                summary.truncated = true;
                Ok(summary)
            }
            result = scan(transport, &self.root, &self.query, &cancel, self.reply.as_ref().unwrap(), &mut summary) => {
                result.map(|()| summary)
            }
        };
        self.finish(outcome);
    }
}

pub(crate) async fn open(transport: &Transport) -> Result<Box<dyn SftpIo>, String> {
    match transport {
        Transport::Channels(ch) => ch.open_sftp().await.map_err(|err| match err {
            crate::OpenError::NoSftp(reason) | crate::OpenError::Failed(reason) => reason,
        }),
        Transport::Ssh(remote) => {
            // Use the panel's exact socket. If it vanishes, the false proxy prevents a direct connection.
            let socket = control_socket(remote)
                .await
                .and_then(|path| path.into_os_string().into_string().ok())
                .ok_or("Could not resolve the terminal's SSH control socket.")?;
            let mux = crate::Remote {
                options: vec![
                    "-S".into(),
                    socket,
                    "-o".into(),
                    "ProxyCommand=/usr/bin/false".into(),
                ],
                destination: remote.destination.clone(),
                label: remote.label.clone(),
            };
            let mut command = ssh(&mux, &["-T", "-s"]);
            command.arg("sftp");
            Ok(Box::new(ChildIo::spawn(command)?))
        }
        Transport::Ftp(_) => Err("Remote text search requires SFTP.".into()),
        #[cfg(test)]
        Transport::Local(server) => Ok(Box::new(ChildIo::spawn(tokio::process::Command::new(
            server,
        ))?)),
    }
}

enum Filename {
    Contains(String),
    Glob(Regex),
}

impl Filename {
    fn new(filter: &str) -> Result<Self, String> {
        if !filter.contains(['*', '?']) {
            return Ok(Self::Contains(filter.to_owned()));
        }
        let mut glob = String::from(r"\A(?s:");
        for ch in filter.chars() {
            match ch {
                '*' => glob.push_str(".*"),
                '?' => glob.push('.'),
                literal => glob.push_str(&regex::escape(literal.encode_utf8(&mut [0; 4]))),
            }
        }
        glob.push_str(r")\z");
        compile(&glob).map(Self::Glob)
    }

    fn matches(&self, name: &str) -> bool {
        match self {
            Self::Contains(filter) => name.contains(filter),
            Self::Glob(glob) => glob.is_match(name),
        }
    }
}

fn compile(pattern: &str) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .size_limit(512 * 1024)
        .dfa_size_limit(512 * 1024)
        .build()
        .map_err(|err| err.to_string())
}

fn status(err: &SftpError, code: StatusCode) -> bool {
    matches!(err, SftpError::Status(status) if status.status_code == code)
}

fn entry_error(err: &SftpError) -> bool {
    status(err, StatusCode::NoSuchFile)
        || status(err, StatusCode::PermissionDenied)
        || status(err, StatusCode::Failure)
}

async fn scan(
    transport: &Transport,
    root: &str,
    query: &TextSearchQuery,
    cancel: &watch::Receiver<bool>,
    reply: &mpsc::Sender<TextSearchEvent>,
    summary: &mut TextSearchSummary,
) -> Result<(), String> {
    let matcher = Matcher::new(query)?;
    // High-level read_dir accumulates a whole listing. A dedicated subsystem on this same
    // authenticated connection permits bounded READDIR pages and closes all handles on cancellation.
    let sftp = RawSftpSession::new_with_config(open(transport).await?, Config::default());
    sftp.init().await.map_err(|err| err.to_string())?;
    let root = root.trim_end_matches('/');
    let root = if root.is_empty() { "/" } else { root };
    let mut directories = VecDeque::from([(root.to_owned(), 0)]);
    let mut scheduled = 1;
    let mut entries = 0;
    let mut files = 0;
    while let Some((dir, depth)) = directories.pop_front() {
        let opened = async {
            if !sftp.lstat(dir.as_str()).await?.attrs.is_dir() {
                return Ok(None);
            }
            let handle = sftp.opendir(dir.as_str()).await?.handle;
            Ok::<_, SftpError>(Some(handle))
        }
        .await;
        let handle = match opened {
            Ok(Some(handle)) => handle,
            Ok(None) if depth == 0 => {
                return Err("Search root must be a directory, without a symbolic link.".into());
            }
            Ok(None) => {
                summary.truncated = true;
                continue;
            }
            Err(err) if depth != 0 && entry_error(&err) => {
                summary.truncated = true;
                continue;
            }
            Err(err) => return Err(err.to_string()),
        };
        summary.dirs_scanned += 1;
        loop {
            let page = match sftp.readdir(handle.clone()).await {
                Ok(page) if !page.files.is_empty() => page.files,
                Ok(_) => break,
                Err(err) if status(&err, StatusCode::Eof) => break,
                Err(err) if depth != 0 && entry_error(&err) => {
                    summary.truncated = true;
                    break;
                }
                Err(err) => return Err(err.to_string()),
            };
            for entry in page {
                if *cancel.borrow() {
                    summary.cancelled = true;
                    return Ok(());
                }
                if entries == ENTRIES {
                    summary.truncated = true;
                    return Ok(());
                }
                entries += 1;
                let Ok(name) = std::str::from_utf8(entry.filename.as_bytes()) else {
                    summary.truncated = true;
                    continue;
                };
                // Backslash is a path separator on some SFTP servers.
                if name.contains('\\') {
                    summary.truncated = true;
                    continue;
                }
                let Some(path) = join_remote(&dir, name) else {
                    continue;
                };
                if path.len() > PATH_BYTES {
                    summary.truncated = true;
                    continue;
                }
                if entry.attrs.is_dir() {
                    if depth == DEPTH || scheduled == DIRS {
                        summary.truncated = true;
                    } else {
                        directories.push_back((path, depth + 1));
                        scheduled += 1;
                    }
                } else if entry.attrs.is_regular() && matcher.filename.matches(name) {
                    if files == FILES {
                        summary.truncated = true;
                        return Ok(());
                    }
                    files += 1;
                    let data = match read_text(&sftp, &path, summary).await {
                        Ok(data) => data,
                        Err(err) if entry_error(&err) => None,
                        Err(err) => return Err(err.to_string()),
                    };
                    let Some(data) = data else {
                        summary.files_skipped += 1;
                        continue;
                    };
                    summary.files_scanned += 1;
                    for (index, line) in data.lines().enumerate() {
                        if index.is_multiple_of(128) {
                            tokio::task::yield_now().await;
                            if *cancel.borrow() {
                                summary.cancelled = true;
                                return Ok(());
                            }
                        }
                        if !matcher.emit_line(line, index + 1, &dir, name, reply, summary) {
                            return Ok(());
                        }
                    }
                }
            }
        }
        sftp.close(handle).await.map_err(|err| err.to_string())?;
    }
    Ok(())
}

async fn read_text(
    sftp: &RawSftpSession,
    path: &str,
    summary: &mut TextSearchSummary,
) -> Result<Option<String>, SftpError> {
    let before = sftp.lstat(path).await?.attrs;
    let Some(size) = before.size.filter(|&size| size <= FILE_BYTES as u64) else {
        if before.is_regular() {
            summary.truncated = true;
        }
        return Ok(None);
    };
    if !before.is_regular() {
        return Ok(None);
    }
    if size > (TOTAL_BYTES - summary.bytes_read) as u64 {
        summary.truncated = true;
        return Ok(None);
    }
    let handle = sftp
        .open(path, OpenFlags::READ, FileAttributes::empty())
        .await?
        .handle;
    let data = async {
        let same = |attrs: &FileAttributes| {
            attrs.is_regular()
                && attrs.size == before.size
                && attrs.mtime == before.mtime
                && attrs.uid == before.uid
                && attrs.gid == before.gid
                && attrs.permissions == before.permissions
        };
        if !same(&sftp.fstat(handle.clone()).await?.attrs) || !same(&sftp.lstat(path).await?.attrs)
        {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(size as usize);
        while (bytes.len() as u64) < size {
            let requested = CHUNK.min((size - bytes.len() as u64) as u32);
            let data = match sftp
                .read(handle.clone(), bytes.len() as u64, requested)
                .await
            {
                Ok(data) => data.data,
                Err(err) if status(&err, StatusCode::Eof) => return Ok(None),
                Err(err) => return Err(err),
            };
            if data.is_empty() || data.len() > requested as usize {
                return Ok(None);
            }
            summary.bytes_read += data.len();
            bytes.extend(data);
        }
        if !same(&sftp.fstat(handle.clone()).await?.attrs) || !same(&sftp.lstat(path).await?.attrs)
        {
            return Ok(None);
        }
        Ok(decode_text(bytes))
    }
    .await;
    let closed = sftp.close(handle).await;
    let text = data?;
    closed?;
    Ok(text)
}

fn decode_text(bytes: Vec<u8>) -> Option<String> {
    // Validate the whole file before publishing matches, including invalid bytes after a hit.
    if bytes
        .iter()
        .any(|&b| b.is_ascii_control() && !matches!(b, b'\n' | b'\r' | b'\t'))
    {
        return None;
    }
    let mut text = String::from_utf8(bytes).ok()?;
    if text.starts_with('\u{feff}') {
        text.drain(..'\u{feff}'.len_utf8());
    }
    // Match editor line numbering for CRLF, bare CR, and mixed line endings.
    if text.contains('\r') {
        text = text.replace("\r\n", "\n").replace('\r', "\n");
    }
    Some(text)
}

fn preview(line: &str, position: usize) -> String {
    let start = line[..position]
        .char_indices()
        .rev()
        .nth(PREVIEW_CHARS / 4 - 1)
        .map_or(0, |(index, _)| index);
    let end = line[start..]
        .char_indices()
        .nth(PREVIEW_CHARS)
        .map_or(line.len(), |(offset, _)| start + offset);
    let mut text = String::new();
    if start != 0 {
        text.push('…');
    }
    text.extend(
        line[start..end]
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c }),
    );
    if end != line.len() {
        text.push('…');
    }
    text
}
