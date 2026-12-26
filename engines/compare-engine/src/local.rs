//! Read-only observations of a live filesystem.

use jettyterm_compare_core::{
    folder::{
        CHUNK, Entry, FolderScanOptions, FolderSnapshot, Kind, MAX_PATH_BYTES, SCAN_TIME, Scan,
    },
    text::{MAX_TEXT_BYTES, TextError, decode_text},
};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    time::Instant,
};

pub fn text(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    Ok(decode_text(&bytes(path, MAX_TEXT_BYTES)?)?)
}

/// Reads a bounded regular-file snapshot without opening it for write access.
pub fn bytes(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let (file, before) = open_regular(path)?;
    if before.len() > limit as u64 {
        return Err(too_large(limit));
    }
    let mut bytes = Vec::new();
    (&file)
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(too_large(limit));
    }
    if bytes.len() as u64 != before.len() || !still_regular(path, &file, &before)? {
        return Err(io::Error::other("file changed during comparison"));
    }
    Ok(bytes)
}

fn too_large(limit: usize) -> io::Error {
    if limit == MAX_TEXT_BYTES {
        io::Error::new(io::ErrorKind::InvalidData, TextError::TooManyBytes)
    } else {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds {limit} bytes"),
        )
    }
}

/// Resolve a scanned relative entry and check its parent chain again before opening.
pub fn verified_child(root: &Path, relative: &str) -> io::Result<PathBuf> {
    let relative = Path::new(relative);
    if relative.as_os_str().is_empty()
        || !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(io::Error::other(
            "expected a relative file within the comparison folder",
        ));
    }
    let path = std::path::absolute(root)?.join(relative);
    directory(
        path.parent()
            .ok_or_else(|| io::Error::other("missing parent folder"))?,
    )?;
    Ok(path)
}

pub fn folder(root: &Path, options: FolderScanOptions) -> io::Result<FolderSnapshot> {
    if root.components().any(|c| c == Component::ParentDir) {
        return Err(io::Error::other(
            "folder paths may not contain '..' components",
        ));
    }
    let root: PathBuf = std::path::absolute(root)?.components().collect();
    if !bounded(&root) {
        return Err(io::Error::other("expected a bounded UTF-8 folder path"));
    }
    let deadline = Instant::now() + SCAN_TIME;
    let stopped = || Instant::now() >= deadline;
    let mut inventory = Scan::new(options);
    while let Some((relative, depth)) = inventory.pending.pop_front() {
        if stopped() {
            inventory.incomplete();
            break;
        }
        let dir = if relative.is_empty() {
            root.clone()
        } else {
            root.join(&relative)
        };
        let (before, listing) = match directory(&dir).and_then(|m| Ok((m, fs::read_dir(&dir)?))) {
            Ok(opened) => opened,
            Err(error) if depth == 0 => return Err(error),
            Err(_) => {
                inventory.incomplete();
                continue;
            }
        };
        let stable = || directory(&dir).is_ok_and(|after| same_metadata(&before, &after));
        let mut paths = Vec::new();
        let mut capped = false;
        for child in listing {
            if stopped() || !inventory.count() {
                inventory.incomplete();
                capped = true;
                break;
            }
            let Some(name) = child.ok().map(|child| child.file_name()) else {
                inventory.incomplete();
                continue;
            };
            let Some(name) = name.to_str() else {
                inventory.incomplete();
                continue;
            };
            if let Some(path) = inventory.path(&relative, name) {
                paths.push(path);
            }
        }
        for path in paths {
            if stopped() || !stable() {
                inventory.incomplete();
                break;
            }
            let absolute = root.join(&path);
            if !bounded(&absolute) {
                inventory.incomplete();
                continue;
            }
            let entry = inspect(&absolute, &mut inventory, &stopped);
            if !stable() {
                inventory.incomplete();
                break;
            }
            inventory.record(path, entry, depth);
        }
        if !stable() || stopped() {
            inventory.incomplete();
        }
        if capped {
            break;
        }
    }
    Ok(inventory.snapshot)
}

fn bounded(path: &Path) -> bool {
    path.to_str().is_some_and(|s| s.len() <= MAX_PATH_BYTES)
}

fn directory(path: &Path) -> io::Result<Metadata> {
    // Check ancestors before opening a directory. The checks cannot lock a live tree.
    let ancestors: Vec<_> = path.ancestors().collect();
    let mut result = None;
    for ancestor in ancestors.into_iter().rev().filter(|p| p.has_root()) {
        let meta = fs::symlink_metadata(ancestor)?;
        if kind(&meta) != Kind::Directory {
            return Err(io::Error::other(
                "expected a directory without symbolic links in its path",
            ));
        }
        result = Some(meta);
    }
    result.ok_or_else(|| io::Error::other("expected an absolute directory path"))
}

fn kind(meta: &Metadata) -> Kind {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Kind::Link;
        }
    }
    let ty = meta.file_type();
    if ty.is_symlink() {
        Kind::Link
    } else if ty.is_dir() {
        Kind::Directory
    } else if ty.is_file() {
        Kind::File
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileTypeExt;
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
    kind(before) == kind(after)
        && before.len() == after.len()
        && matches!((before.modified(), after.modified()), (Ok(a), Ok(b)) if a == b)
}

fn open_regular(path: &Path) -> io::Result<(File, Metadata)> {
    let before = fs::symlink_metadata(path)?;
    if kind(&before) != Kind::File {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    if !still_regular(path, &file, &before)? {
        return Err(io::Error::other("file changed during comparison"));
    }
    Ok((file, before))
}

fn still_regular(path: &Path, file: &File, before: &Metadata) -> io::Result<bool> {
    Ok(same_metadata(before, &file.metadata()?)
        && same_metadata(before, &fs::symlink_metadata(path)?))
}

fn inspect(path: &Path, inventory: &mut Scan, stopped: &impl Fn() -> bool) -> Entry {
    let Ok(before) = fs::symlink_metadata(path) else {
        return Entry::new(Kind::Unknown);
    };
    let mut entry = Entry::new(kind(&before));
    entry.digest = match entry.kind {
        Kind::File if inventory.can_read(before.len()) => {
            digest_file(path, &before, inventory, stopped)
                .ok()
                .flatten()
        }
        Kind::Link => fs::read_link(path)
            .ok()
            .filter(|target| bounded(target))
            .and_then(|target| {
                if !same_metadata(&before, &fs::symlink_metadata(path).ok()?) {
                    return None;
                }
                Some(Sha256::digest(target.to_str()?.as_bytes()).into())
            }),
        _ => None,
    };
    entry
}

fn digest_file(
    path: &Path,
    before: &Metadata,
    inventory: &mut Scan,
    stopped: &impl Fn() -> bool,
) -> io::Result<Option<[u8; 32]>> {
    let (mut file, opened) = open_regular(path)?;
    if !same_metadata(before, &opened) {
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
        inventory.remaining -= count as u64;
        hash.update(&buffer[..count]);
    }
    Ok((!stopped() && still_regular(path, &file, before)?).then(|| hash.finalize().into()))
}
