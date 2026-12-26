use super::{
    CHUNK, DEPTH, DIRS, ENTRIES, FILE_BYTES, FILES, Matcher, PATH_BYTES, TIME, TOTAL_BYTES,
    TextSearchEvent, TextSearchJob, TextSearchQuery, TextSearchSummary, decode_text,
    search_channel, validate_query,
};
use std::{
    collections::VecDeque,
    ffi::OsStr,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::mpsc,
    time::Instant,
};
use tokio::sync::watch;

/// Search a local folder on a worker thread, with the same limits as [crate::Files::search_text].
///
/// Returned directories are absolute UTF-8 paths. Non-UTF-8 entries are skipped and leave the
/// summary incomplete. Symlinks and special files are skipped. This is a best-effort scan of a
/// live tree. Cancellation and the time limit are checked between filesystem calls and while
/// matching. A filesystem call already blocked in the OS may delay completion.
pub fn search_local_text(root: PathBuf, query: TextSearchQuery) -> TextSearchJob {
    let (reply, cancel, handle) = search_channel();
    let worker_reply = reply.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("local-text-search".into())
        .spawn(move || {
            let outcome = scan(root, &query, &cancel, &worker_reply, Instant::now() + TIME);
            let _ = worker_reply.send(TextSearchEvent::Finished(outcome));
        })
    {
        let _ = reply.send(TextSearchEvent::Finished(Err(error.to_string())));
    }
    handle
}

struct Scan<'a> {
    cancel: &'a watch::Receiver<bool>,
    deadline: Instant,
    summary: TextSearchSummary,
}

impl Scan<'_> {
    fn stopped(&mut self) -> bool {
        if *self.cancel.borrow() {
            self.summary.cancelled = true;
        } else if Instant::now() >= self.deadline {
            self.summary.truncated = true;
            return true;
        }
        self.summary.cancelled
    }
}

fn scan(
    root: PathBuf,
    query: &TextSearchQuery,
    cancel: &watch::Receiver<bool>,
    reply: &mpsc::Sender<TextSearchEvent>,
    deadline: Instant,
) -> Result<TextSearchSummary, String> {
    validate_query(query)?;
    let matcher = Matcher::new(query)?;
    let mut scan = Scan {
        cancel,
        deadline,
        summary: TextSearchSummary::default(),
    };
    if scan.stopped() {
        return Ok(scan.summary);
    }
    // Remove a trailing separator before symlink_metadata so it checks the root entry itself.
    let root: PathBuf = std::path::absolute(root)
        .map_err(|error| error.to_string())?
        .components()
        .collect();
    let root_text = root
        .to_str()
        .ok_or("Search root must be a UTF-8 folder path.")?;
    if root_text.len() > PATH_BYTES {
        return Err("Search root path is too long.".into());
    }
    let root_meta = fs::symlink_metadata(&root).map_err(|error| error.to_string())?;
    if !ordinary(&root_meta) || !root_meta.is_dir() {
        return Err("Search root must be a directory, without a symbolic link.".into());
    }
    let canonical_root = root.canonicalize().map_err(|error| error.to_string())?;
    let mut directories = VecDeque::from([(root.clone(), 0)]);
    let mut scheduled = 1;
    let mut entries = 0;
    let mut files = 0;
    'walk: while let Some((dir, depth)) = directories.pop_front() {
        if scan.stopped() {
            break;
        }
        let relative = dir.strip_prefix(&root).expect("descendant path");
        let expected = if relative.as_os_str().is_empty() {
            canonical_root.clone()
        } else {
            canonical_root.join(relative)
        };
        let within_root = || {
            // Recheck queued paths and their ancestors. A directory may have been replaced
            // by a link since it was discovered. This check and read_dir aren't atomic.
            fs::symlink_metadata(&dir).is_ok_and(|meta| ordinary(&meta) && meta.is_dir())
                && dir.canonicalize().is_ok_and(|actual| actual == expected)
        };
        let opened = if within_root() {
            fs::read_dir(&dir)
        } else {
            Err(io::Error::other(
                "The search directory changed or is unavailable.",
            ))
        };
        let listing = match opened {
            Ok(listing) => listing,
            Err(error) if depth == 0 => return Err(error.to_string()),
            Err(_) => {
                scan.summary.truncated = true;
                continue;
            }
        };

        scan.summary.dirs_scanned += 1;
        for entry in listing {
            if scan.stopped() {
                break 'walk;
            }
            if entries == ENTRIES {
                scan.summary.truncated = true;
                break 'walk;
            }
            entries += 1;
            let Ok(entry) = entry else {
                scan.summary.truncated = true;
                continue;
            };
            let name = entry.file_name();
            let Some(name) = utf8_entry_name(&name, &mut scan.summary) else {
                continue;
            };
            let path = dir.join(name);
            if path.to_str().is_none_or(|path| path.len() > PATH_BYTES) {
                scan.summary.truncated = true;
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                scan.summary.truncated = true;
                continue;
            };
            if !ordinary(&meta) {
                continue;
            }
            if meta.is_dir() {
                if depth == DEPTH || scheduled == DIRS {
                    scan.summary.truncated = true;
                } else {
                    directories.push_back((path, depth + 1));
                    scheduled += 1;
                }
            } else if meta.is_file() && matcher.filename.matches(name) {
                if files == FILES {
                    scan.summary.truncated = true;
                    break 'walk;
                }
                files += 1;
                if !within_root() {
                    scan.summary.truncated = true;
                    continue 'walk;
                }
                let data = read_text(&path, &meta, &mut scan);
                if scan.stopped() {
                    break 'walk;
                }
                let data = match data {
                    Ok(data) => data,
                    Err(_) => {
                        scan.summary.truncated = true;
                        None
                    }
                };
                let Some(data) = data else {
                    scan.summary.files_skipped += 1;
                    continue;
                };
                if !within_root() {
                    scan.summary.truncated = true;
                    continue 'walk;
                }
                scan.summary.files_scanned += 1;
                let dir_text = dir.to_str().expect("validated UTF-8 directory path");
                for (index, line) in data.lines().enumerate() {
                    if (index.is_multiple_of(128) && scan.stopped())
                        || !matcher.emit_line(
                            line,
                            index + 1,
                            dir_text,
                            name,
                            reply,
                            &mut scan.summary,
                        )
                    {
                        break 'walk;
                    }
                }
            }
        }
    }
    scan.stopped();
    Ok(scan.summary)
}

fn utf8_entry_name<'a>(name: &'a OsStr, summary: &mut TextSearchSummary) -> Option<&'a str> {
    let name = name.to_str();
    if name.is_none() {
        summary.truncated = true;
    }
    name
}

pub(crate) fn ordinary(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT also covers directory junctions.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}

pub(crate) fn open_read_only(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    // std doesn't expose these flag names and this crate has no libc dependency.
    // O_NOFOLLOW protects the last component. O_NONBLOCK avoids hanging if a FIFO was swapped in.
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0x0100 | 0x0004);
    }
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "arm",
            target_arch = "aarch64"
        )
    ))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(any(target_arch = "arm", target_arch = "aarch64"))]
        const O_NOFOLLOW: i32 = 0x8000;
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        const O_NOFOLLOW: i32 = 0x0002_0000;
        const O_NONBLOCK: i32 = 0x0800;
        options.custom_flags(O_NOFOLLOW | O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path)
}

pub(crate) fn same_file(before: &Metadata, after: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (
            before.dev(),
            before.ino(),
            before.ctime(),
            before.ctime_nsec(),
        ) != (after.dev(), after.ino(), after.ctime(), after.ctime_nsec())
        {
            return false;
        }
    }
    ordinary(after)
        && after.is_file()
        && before.len() == after.len()
        && matches!((before.modified(), after.modified()), (Ok(a), Ok(b)) if a == b)
}

fn read_text(path: &Path, before: &Metadata, scan: &mut Scan<'_>) -> io::Result<Option<String>> {
    let size = before.len();
    if size > FILE_BYTES as u64 || size > (TOTAL_BYTES - scan.summary.bytes_read) as u64 {
        scan.summary.truncated = true;
        return Ok(None);
    }
    let mut file = open_read_only(path)?;
    let unchanged = |file: &File| -> io::Result<bool> {
        Ok(same_file(before, &file.metadata()?) && same_file(before, &fs::symlink_metadata(path)?))
    };
    if !unchanged(&file)? {
        scan.summary.truncated = true;
        return Ok(None);
    }
    let size = size as usize;
    let mut data = Vec::with_capacity(size);
    let mut chunk = [0; CHUNK as usize];
    while data.len() < size {
        if scan.stopped() {
            return Ok(None);
        }
        let count = chunk.len().min(size - data.len());
        let read = match file.read(&mut chunk[..count]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            other => other?,
        };
        if read == 0 {
            scan.summary.truncated = true;
            return Ok(None);
        }
        scan.summary.bytes_read += read;
        data.extend_from_slice(&chunk[..read]);
    }
    if !unchanged(&file)? {
        scan.summary.truncated = true;
        return Ok(None);
    }
    Ok(decode_text(data))
}

#[cfg(test)]
mod tests;
