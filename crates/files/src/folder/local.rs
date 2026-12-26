use super::*;
use crate::search::local::{open_read_only, ordinary, same_file};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, Metadata},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    time::Instant,
};

/// Scan on a local worker thread. Limits are 128 directories including the root, 8192
/// entries, 16 directory levels below the root, 4096 UTF-8 bytes per path, 16 MiB per
/// file and 128 MiB of content per side. The time budget is 30 seconds. An OS call
/// already in progress may delay cancellation. Paths are checked for links before
/// opening and rechecked after reading. These checks cannot freeze a live tree.
pub fn scan_local_folder(root: PathBuf, options: FolderScanOptions) -> FolderScanJob {
    let (reply, cancel, handle) = channel();
    let worker = reply.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("local-folder-scan".into())
        .spawn(move || {
            let _ = worker.send(scan(root, options, &cancel));
        })
    {
        let _ = reply.send(Err(error.to_string()));
    }
    handle
}

fn scan(
    root: PathBuf,
    options: FolderScanOptions,
    cancel: &watch::Receiver<bool>,
) -> Result<FolderSnapshot, String> {
    let deadline = Instant::now() + SCAN_TIME;
    let stopped = || *cancel.borrow() || Instant::now() >= deadline;
    let mut scan = Scan::new(options);
    if stopped() {
        scan.incomplete();
        return Ok(scan.snapshot);
    }
    if root.components().any(|c| c == Component::ParentDir) {
        return Err("Folder scan paths may not contain '..' components.".into());
    }
    let root: PathBuf = std::path::absolute(root)
        .map_err(|e| e.to_string())?
        .components()
        .collect();
    if !bounded(&root) {
        return Err("Folder scan requires a bounded UTF-8 root path.".into());
    }
    while let Some((relative, depth)) = scan.pending.pop_front() {
        if stopped() {
            scan.incomplete();
            break;
        }
        let dir = if relative.is_empty() {
            root.clone()
        } else {
            root.join(&relative)
        };
        let before = directory(&dir).and_then(|meta| Ok((meta, fs::read_dir(&dir)?)));
        let (before, listing) = match before {
            Ok(opened) => opened,
            Err(error) if depth == 0 => return Err(error.to_string()),
            Err(_) => {
                scan.incomplete();
                continue;
            }
        };
        let mut paths = Vec::new();
        let mut capped = false;
        for child in listing {
            if stopped() || !scan.count() {
                scan.incomplete();
                capped = true;
                break;
            }
            let Ok(child) = child else {
                scan.incomplete();
                continue;
            };
            let name = child.file_name();
            let Some(name) = name.to_str() else {
                scan.incomplete();
                continue;
            };
            if let Some(path) = scan.path(&relative, name) {
                paths.push(path);
            }
        }
        if !directory(&dir).is_ok_and(|after| same_metadata(&before, &after)) {
            scan.incomplete();
            continue;
        }
        for path in paths {
            if stopped() {
                scan.incomplete();
                break;
            }
            let absolute = root.join(&path);
            if !bounded(&absolute) {
                scan.incomplete();
                continue;
            }
            let entry = if directory(&dir).is_ok_and(|after| same_metadata(&before, &after)) {
                inspect(&absolute, &dir, &before, &mut scan, &stopped)
            } else {
                scan.incomplete();
                break;
            };
            scan.record(path, entry, depth);
        }
        if capped {
            break;
        }
    }
    if stopped() {
        scan.incomplete();
    }
    Ok(scan.snapshot)
}

fn bounded(path: &Path) -> bool {
    path.to_str().is_some_and(|p| p.len() <= MAX_PATH_BYTES)
}

fn directory(path: &Path) -> io::Result<Metadata> {
    // Check from the filesystem root down so a stable link or junction is not traversed.
    let mut ancestors: Vec<_> = path.ancestors().skip(1).collect();
    while let Some(ancestor) = ancestors.pop() {
        // A bare Windows drive or UNC prefix is not the filesystem root.
        if ancestor.has_root() {
            checked_directory(ancestor)?;
        }
    }
    checked_directory(path)
}

fn checked_directory(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if !ordinary(&metadata) || !metadata.is_dir() {
        return Err(io::Error::other(
            "Folder scan requires a directory without symbolic links in its path.",
        ));
    }
    Ok(metadata)
}

fn same_metadata(before: &Metadata, after: &Metadata) -> bool {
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
    before.len() == after.len()
        && matches!((before.modified(), after.modified()), (Ok(a), Ok(b)) if a == b)
}

fn kind(meta: &Metadata) -> Kind {
    if !ordinary(meta) {
        Kind::Link
    } else if meta.is_dir() {
        Kind::Directory
    } else if meta.is_file() {
        Kind::File
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
            let ty = meta.file_type();
            if ty.is_fifo() {
                return Kind::Fifo;
            }
            if ty.is_socket() {
                return Kind::Socket;
            }
            if ty.is_char_device() {
                return Kind::Character;
            }
            if ty.is_block_device() {
                return Kind::Block;
            }
        }
        Kind::Unknown
    }
}

fn inspect(
    path: &Path,
    parent: &Path,
    parent_before: &Metadata,
    scan: &mut Scan,
    stopped: &impl Fn() -> bool,
) -> Entry {
    let Ok(before) = fs::symlink_metadata(path) else {
        return Entry::new(Kind::Unknown);
    };
    let mut entry = Entry::new(kind(&before));
    entry.digest = match entry.kind {
        Kind::File if scan.can_read(before.len()) => {
            read_file(path, &before, scan, stopped).ok().flatten()
        }
        Kind::Link => fs::read_link(path)
            .ok()
            .filter(|target| bounded(target))
            .and_then(|target| {
                fs::symlink_metadata(path)
                    .ok()
                    .filter(|after| kind(after) == Kind::Link && same_metadata(&before, after))?;
                Some(Sha256::digest(target.to_str()?.as_bytes()).into())
            }),
        _ => None,
    };
    if !directory(parent).is_ok_and(|after| same_metadata(parent_before, &after)) {
        return Entry::new(Kind::Unknown);
    }
    entry
}

fn read_file(
    path: &Path,
    before: &Metadata,
    scan: &mut Scan,
    stopped: &impl Fn() -> bool,
) -> io::Result<Option<[u8; 32]>> {
    let mut file = open_read_only(path)?;
    let unchanged = |file: &fs::File| -> io::Result<bool> {
        Ok(same_file(before, &file.metadata()?) && same_file(before, &fs::symlink_metadata(path)?))
    };
    if !unchanged(&file)? {
        return Ok(None);
    }
    let mut hash = Sha256::new();
    let mut remaining = before.len();
    let mut buffer = [0; CHUNK];
    while remaining != 0 {
        if stopped() {
            return Ok(None);
        }
        let size = remaining.min(CHUNK as u64) as usize;
        let count = match file.read(&mut buffer[..size]) {
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if count == 0 {
            return Ok(None);
        }
        remaining -= count as u64;
        scan.remaining -= count as u64;
        hash.update(&buffer[..count]);
    }
    Ok((!stopped() && unchanged(&file)?).then(|| hash.finalize().into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_scan_local_cancel_before_start_returns_partial_inventory() {
        let (_, cancel, job) = channel();
        job.cancel_handle().cancel();
        let outcome = scan(PathBuf::new(), FolderScanOptions::new("").unwrap(), &cancel).unwrap();
        assert!(outcome.traversal_incomplete);
        assert!(outcome.entries.is_empty());
    }
}
