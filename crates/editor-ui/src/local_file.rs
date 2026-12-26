//! Bounded snapshots and checked saves for local editor documents.

use crate::EDITOR_MAX_BYTES;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalError {
    Busy,
    Conflict,
    Remote(String),
    TooLarge,
    UnsafePath,
    Unsupported,
    InPlaceRequired,
    Verification,
}

impl fmt::Display for LocalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("A file operation is already in progress."),
            Self::Conflict => f.write_str("The file changed on disk. Your edits are still open."),
            Self::Remote(message) => f.write_str(message),
            Self::TooLarge => f.write_str("The file exceeds the 2 MiB editor limit."),
            Self::UnsafePath => f.write_str("Only regular files are supported."),
            Self::Unsupported => f.write_str("This file cannot be safely replaced."),
            Self::InPlaceRequired => {
                f.write_str("This file has macOS access metadata that requires an in-place save.")
            }
            Self::Verification => f.write_str("The saved file could not be verified."),
        }
    }
}

impl std::error::Error for LocalError {}

use std::{
    fmt,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

#[derive(Clone, PartialEq, Eq)]
pub struct LocalRevision {
    path: PathBuf,
    stamp: Stamp,
    bytes: Arc<Vec<u8>>,
}

impl LocalRevision {
    pub fn byte_len(&self) -> u64 {
        self.stamp.len
    }

    pub fn modified(&self) -> SystemTime {
        self.stamp.modified
    }
}

impl fmt::Debug for LocalRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalRevision")
            .field("path", &self.path)
            .field("stamp", &self.stamp)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    unix: UnixStamp,
    #[cfg(windows)]
    windows: (u32, u64),
}

#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
struct UnixStamp {
    dev: u64,
    ino: u64,
    links: u64,
    changed: (i64, i64),
    mode: u32,
    uid: u32,
    gid: u32,
}

fn io_error(error: io::Error) -> LocalError {
    LocalError::Remote(error.to_string())
}

fn stamp(meta: Metadata) -> Result<Stamp, LocalError> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(windows)]
    use std::os::windows::fs::MetadataExt;

    if !meta.is_file() {
        return Err(LocalError::UnsafePath);
    }
    #[cfg(windows)]
    if meta.file_attributes() & 0x400 != 0 {
        // FILE_ATTRIBUTE_REPARSE_POINT includes more than symbolic links.
        return Err(LocalError::UnsafePath);
    }
    if meta.len() > EDITOR_MAX_BYTES as u64 {
        return Err(LocalError::TooLarge);
    }
    Ok(Stamp {
        len: meta.len(),
        modified: meta.modified().map_err(io_error)?,
        #[cfg(unix)]
        unix: UnixStamp {
            dev: meta.dev(),
            ino: meta.ino(),
            links: meta.nlink(),
            changed: (meta.ctime(), meta.ctime_nsec()),
            mode: meta.mode(),
            uid: meta.uid(),
            gid: meta.gid(),
        },
        #[cfg(windows)]
        windows: (meta.file_attributes(), meta.creation_time()),
    })
}

fn stat(path: &Path) -> Result<Stamp, LocalError> {
    stamp(fs::symlink_metadata(path).map_err(io_error)?)
}

fn open(path: &Path, write: bool) -> Result<File, LocalError> {
    let mut options = OpenOptions::new();
    options.read(true).write(write);
    // O_NOFOLLOW rejects a substituted final symlink. O_NONBLOCK keeps a
    // substituted FIFO from hanging open before fstat can reject it.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(target_os = "macos")]
        options.custom_flags(0x2000_0000 | 0x0004); // Also O_NOFOLLOW_ANY.
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        options.custom_flags(0x20000 | 0x0800);
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        options.custom_flags(0x8000 | 0x0800);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT.
        options.custom_flags(0x0020_0000);
    }
    options.open(path).map_err(io_error)
}

fn snapshot(path: &Path) -> Result<(Vec<u8>, Stamp), LocalError> {
    let before = stat(path)?;
    let mut file = open(path, false)?;
    if stamp(file.metadata().map_err(io_error)?)? != before {
        return Err(LocalError::Conflict);
    }
    let mut bytes = Vec::with_capacity(before.len as usize);
    (&mut file)
        .take(EDITOR_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() > EDITOR_MAX_BYTES {
        return Err(LocalError::TooLarge);
    }
    if bytes.len() as u64 != before.len
        || stamp(file.metadata().map_err(io_error)?)? != before
        || stat(path)? != before
    {
        return Err(LocalError::Conflict);
    }
    Ok((bytes, before))
}

fn resolved_path(path: &Path) -> Result<PathBuf, LocalError> {
    let name = path.file_name().ok_or(LocalError::UnsafePath)?;
    let parent = path.parent().ok_or(LocalError::UnsafePath)?;
    // Resolve directory aliases only. The final component must pass lstat
    // and the no-follow open in snapshot.
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    Ok(fs::canonicalize(parent).map_err(io_error)?.join(name))
}

pub fn read(path: &Path) -> Result<(Vec<u8>, LocalRevision), LocalError> {
    stat(path)?;
    let resolved = resolved_path(path)?;
    let (bytes, stamp) = snapshot(&resolved)?;
    if stat(path)? != stamp || resolved_path(path)? != resolved {
        return Err(LocalError::Conflict);
    }
    let revision = LocalRevision {
        path: resolved,
        stamp,
        bytes: Arc::new(bytes.clone()),
    };
    Ok((bytes, revision))
}

pub fn save(
    path: &Path,
    bytes: &[u8],
    expected: &LocalRevision,
) -> Result<LocalRevision, LocalError> {
    if bytes.len() > EDITOR_MAX_BYTES {
        return Err(LocalError::TooLarge);
    }
    replace(path, bytes, expected)
}

#[cfg(target_os = "macos")]
static SAVES: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(target_os = "macos")]
fn replace(
    path: &Path,
    bytes: &[u8],
    expected: &LocalRevision,
) -> Result<LocalRevision, LocalError> {
    use std::{io::Write, os::unix::fs::PermissionsExt};

    // Serialize our own saves. Other processes can still race a rename after
    // the last check because the OS has no replace-if-revision-matches call.
    let _guard = SAVES.lock().map_err(|_| LocalError::Busy)?;
    let target = &expected.path;
    let source = &expected.stamp.unix;
    check_expected(path, expected)?;
    if source.links != 1 || source.mode & 0o7000 != 0 || source.mode & 0o222 == 0 {
        return Err(LocalError::Unsupported);
    }
    // Verify ordinary file write access too. Directory rename permissions on
    // their own would allow replacing some files the user can't write.
    let writable = open(target, true)?;
    if stamp(writable.metadata().map_err(io_error)?)? != expected.stamp {
        return Err(LocalError::Conflict);
    }
    let metadata = mac_metadata(target)?;
    if metadata.macl.is_some() {
        return Err(LocalError::InPlaceRequired);
    }

    let mut staged = tempfile::Builder::new()
        .prefix(".jettyterm-edit-")
        .tempfile_in(target.parent().ok_or(LocalError::UnsafePath)?)
        .map_err(io_error)?;
    let initial = stamp(staged.as_file().metadata().map_err(io_error)?)?;
    if initial.unix.uid != source.uid
        || initial.unix.gid != source.gid
        || initial.unix.links != 1
        || initial.unix.mode & 0o7777 != 0o600
    {
        return Err(LocalError::Unsupported);
    }
    let staged_metadata = mac_metadata(staged.path())?;
    if staged_metadata.provenance != metadata.provenance || staged_metadata.last_used.is_some() {
        return Err(LocalError::Unsupported);
    }
    if let Some(value) = &metadata.last_used {
        let output = mac_xattr()
            .args(["-swx", LAST_USED])
            .arg(value)
            .arg(staged.path())
            .output()
            .map_err(io_error)?;
        if !output.status.success() || !output.stderr.is_empty() {
            return Err(LocalError::Unsupported);
        }
    }
    staged.write_all(bytes).map_err(io_error)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(source.mode & 0o777))
        .map_err(io_error)?;
    staged.as_file().sync_all().map_err(io_error)?;
    let ready = stamp(staged.as_file().metadata().map_err(io_error)?)?;
    if ready.unix.mode != source.mode
        || ready.unix.uid != source.uid
        || ready.unix.gid != source.gid
        || ready.unix.links != 1
        || ready.len != bytes.len() as u64
        || mac_metadata(staged.path())? != metadata
    {
        return Err(LocalError::Verification);
    }
    if mac_metadata(target)? != metadata {
        return Err(LocalError::Conflict);
    }
    check_expected(path, expected)?;
    if stat(staged.path())? != ready {
        return Err(LocalError::Verification);
    }
    let installed = staged.persist(target).map_err(|err| io_error(err.error))?;
    // Rename can update ctime. Compare the installed descriptor with its
    // directory entry and capture the new revision for the next save.
    let current = stamp(installed.metadata().map_err(io_error)?)?;
    let (saved, at_path) = snapshot(target).map_err(|_| LocalError::Verification)?;
    if at_path != current
        || stat(path).ok().as_ref() != Some(&current)
        || saved != bytes
        || current.unix.dev != ready.unix.dev
        || current.unix.ino != ready.unix.ino
        || current.unix.mode != ready.unix.mode
        || current.unix.uid != ready.unix.uid
        || current.unix.gid != ready.unix.gid
        || current.unix.links != 1
        || current.modified != ready.modified
        || current.len != ready.len
    {
        return Err(LocalError::Verification);
    }
    Ok(LocalRevision {
        path: target.clone(),
        stamp: current,
        bytes: Arc::new(bytes.to_vec()),
    })
}

/// Save through the original descriptor without replacing its inode.
/// An interrupted write can leave partial contents. Use only for a user-requested save.
pub fn save_in_place(
    path: &Path,
    bytes: &[u8],
    expected: &LocalRevision,
) -> Result<LocalRevision, LocalError> {
    if bytes.len() > EDITOR_MAX_BYTES {
        return Err(LocalError::TooLarge);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, expected);
        Err(LocalError::Unsupported)
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::{Seek, Write};

        let _guard = SAVES.lock().map_err(|_| LocalError::Busy)?;
        check_expected(path, expected)?;
        let target = &expected.path;
        let source = &expected.stamp.unix;
        if source.links != 1 || source.mode & 0o7000 != 0 || source.mode & 0o222 == 0 {
            return Err(LocalError::Unsupported);
        }
        let mut writable = open(target, true)?;
        let metadata = mac_metadata(target)?;
        if metadata.macl.is_none() {
            return Err(LocalError::Unsupported);
        }
        let mut previous = Vec::with_capacity(expected.stamp.len as usize);
        (&mut writable)
            .take(EDITOR_MAX_BYTES as u64 + 1)
            .read_to_end(&mut previous)
            .map_err(io_error)?;
        if previous != *expected.bytes
            || stamp(writable.metadata().map_err(io_error)?)? != expected.stamp
            || stat(path)? != expected.stamp
            || resolved_path(path)? != *target
        {
            return Err(LocalError::Conflict);
        }
        writable.rewind().map_err(io_error)?;
        // Avoid truncating first. A write failure can still leave a partial overwrite.
        writable.write_all(bytes).map_err(io_error)?;
        writable.set_len(bytes.len() as u64).map_err(io_error)?;
        writable.sync_all().map_err(io_error)?;

        let current = stamp(writable.metadata().map_err(io_error)?)?;
        let (saved, at_path) = snapshot(target).map_err(|_| LocalError::Verification)?;
        if at_path != current
            || stat(path).ok().as_ref() != Some(&current)
            || resolved_path(path).ok().as_ref() != Some(target)
            || saved != bytes
            || current.unix.dev != source.dev
            || current.unix.ino != source.ino
            || current.unix.mode != source.mode
            || current.unix.uid != source.uid
            || current.unix.gid != source.gid
            || current.unix.links != 1
            || mac_metadata(target)? != metadata
        {
            return Err(LocalError::Verification);
        }
        Ok(LocalRevision {
            path: target.clone(),
            stamp: current,
            bytes: Arc::new(bytes.to_vec()),
        })
    }
}

#[cfg(target_os = "macos")]
fn check_expected(path: &Path, expected: &LocalRevision) -> Result<(), LocalError> {
    if resolved_path(path)? != expected.path {
        return Err(LocalError::Conflict);
    }
    let (bytes, stamp) = snapshot(&expected.path)?;
    if stamp != expected.stamp || bytes != *expected.bytes || stat(path)? != stamp {
        return Err(LocalError::Conflict);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
const LAST_USED: &str = "com.apple.lastuseddate#PS";

#[cfg(target_os = "macos")]
#[derive(Debug, Default, PartialEq, Eq)]
struct MacMetadata {
    macl: Option<String>,
    provenance: Option<String>,
    last_used: Option<String>,
}

#[cfg(target_os = "macos")]
fn mac_xattr() -> std::process::Command {
    let mut command = std::process::Command::new("/usr/bin/xattr");
    command.env_clear().env("LC_ALL", "C");
    command
}

#[cfg(target_os = "macos")]
fn mac_metadata(path: &Path) -> Result<MacMetadata, LocalError> {
    use std::process::Command;

    // The desktop forbids unsafe code and has no ACL/xattr API. BSD ls can
    // inspect them without following the final symlink. Escape the filename
    // so control characters in it can't be mistaken for metadata rows.
    let output = Command::new("/bin/ls")
        .env_clear()
        .env("LC_ALL", "C")
        .args(["-ldneO@b", "--"])
        .arg(path)
        .output()
        .map_err(io_error)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(LocalError::Unsupported);
    }
    let mut lines = output.stdout.split(|&byte| byte == b'\n');
    let header = lines.next().ok_or(LocalError::Unsupported)?;
    let mut fields = header
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty());
    let mode = fields.next().ok_or(LocalError::Unsupported)?;
    if !mode.starts_with(b"-") || mode.ends_with(b"+") || fields.nth(3) != Some(b"-") {
        return Err(LocalError::Unsupported);
    }
    let mut metadata = MacMetadata::default();
    for line in lines.filter(|line| !line.is_empty()) {
        // Finder document opens can set a last-used timestamp. Copy that
        // attribute exactly and require the OS-managed provenance to match.
        // Unknown attributes and ACLs still require refusing the replacement.
        let (name, value) = if line.starts_with(b"\tcom.apple.provenance\t") {
            ("com.apple.provenance", &mut metadata.provenance)
        } else if line.starts_with(b"\tcom.apple.macl\t") {
            ("com.apple.macl", &mut metadata.macl)
        } else if line.starts_with(b"\tcom.apple.lastuseddate#PS\t") {
            (LAST_USED, &mut metadata.last_used)
        } else {
            return Err(LocalError::Unsupported);
        };
        if value.is_some() {
            return Err(LocalError::Unsupported);
        }
        let output = mac_xattr()
            .args(["-spx", name])
            .arg(path)
            .output()
            .map_err(io_error)?;
        let hex: Vec<_> = output
            .stdout
            .into_iter()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        if !output.status.success()
            || !output.stderr.is_empty()
            || hex.is_empty()
            || hex.len() % 2 != 0
            || !hex.iter().all(u8::is_ascii_hexdigit)
            || (name == LAST_USED && hex.len() != 32)
        {
            return Err(LocalError::Unsupported);
        }
        *value = Some(String::from_utf8(hex).map_err(|_| LocalError::Unsupported)?);
    }
    if mode.ends_with(b"@")
        != (metadata.provenance.is_some()
            || metadata.last_used.is_some()
            || metadata.macl.is_some())
    {
        return Err(LocalError::Unsupported);
    }
    Ok(metadata)
}

#[cfg(not(target_os = "macos"))]
fn replace(_: &Path, _: &[u8], _: &LocalRevision) -> Result<LocalRevision, LocalError> {
    // Fail closed where we cannot verify ACLs, extended attributes, and other
    // permissions before replacing the inode.
    Err(LocalError::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(contents: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.txt");
        fs::write(&path, contents).unwrap();
        (dir, path)
    }

    #[test]
    fn rejects_directories_and_bounds_reads_and_saves() {
        let (dir, path) = file(b"old");
        assert_eq!(read(dir.path()), Err(LocalError::UnsafePath));
        let (_, revision) = read(&path).unwrap();
        let huge = vec![0; EDITOR_MAX_BYTES + 1];
        assert_eq!(save(&path, &huge, &revision), Err(LocalError::TooLarge));
        assert_eq!(fs::read(&path).unwrap(), b"old");
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(EDITOR_MAX_BYTES as u64)
            .unwrap();
        assert_eq!(read(&path).unwrap().0.len(), EDITOR_MAX_BYTES);
        fs::write(&path, huge).unwrap();
        assert_eq!(read(&path), Err(LocalError::TooLarge));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_special_files() {
        let (dir, path) = file(b"old");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(read(&link), Err(LocalError::UnsafePath));
        assert_eq!(read(Path::new("/dev/null")), Err(LocalError::UnsafePath));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn replaces_file_and_keeps_permissions_for_repeated_saves() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let (dir, path) = file(b"old");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let before = fs::metadata(&path).unwrap();
        let (bytes, revision) = read(&path).unwrap();
        assert_eq!(bytes, b"old");
        let revision = save(&path, b"first", &revision).unwrap();
        assert_eq!(read(&path).unwrap(), (b"first".to_vec(), revision.clone()));
        let revision = save(&path, b"", &revision).unwrap();
        assert_eq!(read(&path).unwrap(), (vec![], revision));
        let after = fs::metadata(&path).unwrap();
        assert_ne!(before.ino(), after.ino());
        assert_eq!(after.mode(), before.mode());
        assert_eq!(after.uid(), before.uid());
        assert_eq!(after.gid(), before.gid());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn refuses_stale_content_and_symlink_swap() {
        let (dir, path) = file(b"old");
        let (_, revision) = read(&path).unwrap();
        fs::write(&path, b"new").unwrap();
        assert_eq!(save(&path, b"edit", &revision), Err(LocalError::Conflict));
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let (_, revision) = read(&path).unwrap();
        let moved = dir.path().join("moved");
        fs::rename(&path, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &path).unwrap();
        assert_eq!(save(&path, b"edit", &revision), Err(LocalError::UnsafePath));
        assert!(path.is_symlink());
        assert_eq!(fs::read(&moved).unwrap(), b"new");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn rejects_inode_replacement_even_with_identical_contents() {
        let (dir, path) = file(b"same");
        let (_, revision) = read(&path).unwrap();
        let swap = dir.path().join("replacement");
        fs::write(&swap, b"same").unwrap();
        fs::rename(&swap, &path).unwrap();
        assert_eq!(save(&path, b"edit", &revision), Err(LocalError::Conflict));
        assert_eq!(fs::read(&path).unwrap(), b"same");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn refuses_hard_links_and_read_only_files() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, path) = file(b"old");
        let hard_link = dir.path().join("hard");
        fs::hard_link(&path, &hard_link).unwrap();
        let (_, revision) = read(&path).unwrap();
        assert!(save(&path, b"edit", &revision).is_err());
        assert_eq!(fs::read(&hard_link).unwrap(), b"old");
        fs::remove_file(hard_link).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        let (_, revision) = read(&path).unwrap();
        assert!(save(&path, b"edit", &revision).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn preserves_finder_last_used_attribute() {
        let (_dir, path) = file(b"old");
        assert!(
            mac_xattr()
                .args(["-swx", LAST_USED, "53452F6B00000000CAA3FD2700000000"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let metadata = mac_metadata(&path).unwrap();
        assert!(metadata.last_used.is_some());
        let (_, revision) = read(&path).unwrap();
        save(&path, b"edited", &revision).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"edited");
        assert_eq!(mac_metadata(&path).unwrap(), metadata);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macl_saves_keep_the_inode_and_reject_stale_revisions() {
        let (_dir, path) = file(b"original content");
        assert!(
            mac_xattr()
                .args(["-swx", "com.apple.macl", &"00".repeat(72)])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let metadata = mac_metadata(&path).unwrap();
        assert!(metadata.macl.is_some());
        let (_, revision) = read(&path).unwrap();
        assert_eq!(
            save(&path, b"short", &revision),
            Err(LocalError::InPlaceRequired)
        );
        assert_eq!(fs::read(&path).unwrap(), b"original content");
        let updated = save_in_place(&path, b"short", &revision).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"short");
        assert_eq!(updated.stamp.unix.ino, revision.stamp.unix.ino);
        assert_eq!(mac_metadata(&path).unwrap(), metadata);
        assert_eq!(
            save_in_place(&path, b"stale", &revision),
            Err(LocalError::Conflict)
        );
        assert_eq!(fs::read(&path).unwrap(), b"short");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn refuses_extended_attributes_and_acls() {
        use std::process::Command;
        let (_dir, path) = file(b"old");
        let xattr = |args: &[&str]| {
            assert!(
                Command::new("/usr/bin/xattr")
                    .args(args)
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        xattr(&["-w", "com.jettyterm.test", "value"]);
        let (_, revision) = read(&path).unwrap();
        assert_eq!(
            save(&path, b"edit", &revision),
            Err(LocalError::Unsupported)
        );
        xattr(&["-d", "com.jettyterm.test"]);
        assert!(
            Command::new("/bin/chmod")
                .args(["+a", "everyone allow read"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let (_, revision) = read(&path).unwrap();
        assert_eq!(
            save(&path, b"edit", &revision),
            Err(LocalError::Unsupported)
        );
        assert_eq!(fs::read(&path).unwrap(), b"old");
    }
}
