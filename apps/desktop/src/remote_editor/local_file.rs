//! Bounded snapshots and staged replacement for files opened from local search.

use jettyterm_files::{EDITOR_MAX_BYTES, EditorError};
use std::{
    fmt,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

#[derive(Clone, PartialEq, Eq)]
pub(super) struct LocalRevision {
    path: PathBuf,
    stamp: Stamp,
    bytes: Arc<Vec<u8>>,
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

fn io_error(error: io::Error) -> EditorError {
    EditorError::Remote(error.to_string())
}

fn stamp(meta: Metadata) -> Result<Stamp, EditorError> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    #[cfg(windows)]
    use std::os::windows::fs::MetadataExt;

    if !meta.is_file() {
        return Err(EditorError::UnsafePath);
    }
    #[cfg(windows)]
    if meta.file_attributes() & 0x400 != 0 {
        // FILE_ATTRIBUTE_REPARSE_POINT includes more than symbolic links.
        return Err(EditorError::UnsafePath);
    }
    if meta.len() > EDITOR_MAX_BYTES as u64 {
        return Err(EditorError::TooLarge);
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

fn stat(path: &Path) -> Result<Stamp, EditorError> {
    stamp(fs::symlink_metadata(path).map_err(io_error)?)
}

fn open(path: &Path, write: bool) -> Result<File, EditorError> {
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

fn snapshot(path: &Path) -> Result<(Vec<u8>, Stamp), EditorError> {
    let before = stat(path)?;
    let mut file = open(path, false)?;
    if stamp(file.metadata().map_err(io_error)?)? != before {
        return Err(EditorError::Conflict);
    }
    let mut bytes = Vec::with_capacity(before.len as usize);
    (&mut file)
        .take(EDITOR_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() > EDITOR_MAX_BYTES {
        return Err(EditorError::TooLarge);
    }
    if bytes.len() as u64 != before.len
        || stamp(file.metadata().map_err(io_error)?)? != before
        || stat(path)? != before
    {
        return Err(EditorError::Conflict);
    }
    Ok((bytes, before))
}

fn resolved_path(path: &Path) -> Result<PathBuf, EditorError> {
    let name = path.file_name().ok_or(EditorError::UnsafePath)?;
    let parent = path.parent().ok_or(EditorError::UnsafePath)?;
    // Resolve directory aliases only. The final component must pass lstat
    // and the no-follow open in snapshot.
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    Ok(fs::canonicalize(parent).map_err(io_error)?.join(name))
}

pub(super) fn read(path: &Path) -> Result<(Vec<u8>, LocalRevision), EditorError> {
    stat(path)?;
    let resolved = resolved_path(path)?;
    let (bytes, stamp) = snapshot(&resolved)?;
    if stat(path)? != stamp || resolved_path(path)? != resolved {
        return Err(EditorError::Conflict);
    }
    let revision = LocalRevision {
        path: resolved,
        stamp,
        bytes: Arc::new(bytes.clone()),
    };
    Ok((bytes, revision))
}

pub(super) fn save(
    path: &Path,
    bytes: &[u8],
    expected: &LocalRevision,
) -> Result<LocalRevision, EditorError> {
    if bytes.len() > EDITOR_MAX_BYTES {
        return Err(EditorError::TooLarge);
    }
    replace(path, bytes, expected)
}

#[cfg(target_os = "macos")]
fn replace(
    path: &Path,
    bytes: &[u8],
    expected: &LocalRevision,
) -> Result<LocalRevision, EditorError> {
    use std::{io::Write, os::unix::fs::PermissionsExt, sync::Mutex};

    // Serialize our own saves. Other processes can still race a rename after
    // the last check because the OS has no replace-if-revision-matches call.
    static SAVES: Mutex<()> = Mutex::new(());
    let _guard = SAVES.lock().map_err(|_| EditorError::Busy)?;
    let target = &expected.path;
    let source = &expected.stamp.unix;
    check_expected(path, expected)?;
    if source.links != 1 || source.mode & 0o7000 != 0 || source.mode & 0o222 == 0 {
        return Err(EditorError::Unsupported);
    }
    // Verify ordinary file write access too. Directory rename permissions on
    // their own would allow replacing some files the user can't write.
    let writable = open(target, true)?;
    if stamp(writable.metadata().map_err(io_error)?)? != expected.stamp {
        return Err(EditorError::Conflict);
    }
    let provenance = mac_metadata(target)?;

    let mut staged = tempfile::Builder::new()
        .prefix(".jettyterm-edit-")
        .tempfile_in(target.parent().ok_or(EditorError::UnsafePath)?)
        .map_err(io_error)?;
    let initial = stamp(staged.as_file().metadata().map_err(io_error)?)?;
    if initial.unix.uid != source.uid
        || initial.unix.gid != source.gid
        || initial.unix.links != 1
        || initial.unix.mode & 0o7777 != 0o600
        || mac_metadata(staged.path())? != provenance
    {
        return Err(EditorError::Unsupported);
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
        || mac_metadata(staged.path())? != provenance
    {
        return Err(EditorError::Verification);
    }
    check_expected(path, expected)?;
    if stat(staged.path())? != ready {
        return Err(EditorError::Verification);
    }
    let installed = staged.persist(target).map_err(|err| io_error(err.error))?;
    // Rename can update ctime. Compare the installed descriptor with its
    // directory entry and capture the new revision for the next save.
    let current = stamp(installed.metadata().map_err(io_error)?)?;
    let (saved, at_path) = snapshot(target).map_err(|_| EditorError::Verification)?;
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
        return Err(EditorError::Verification);
    }
    Ok(LocalRevision {
        path: target.clone(),
        stamp: current,
        bytes: Arc::new(bytes.to_vec()),
    })
}

#[cfg(target_os = "macos")]
fn check_expected(path: &Path, expected: &LocalRevision) -> Result<(), EditorError> {
    if resolved_path(path)? != expected.path {
        return Err(EditorError::Conflict);
    }
    let (bytes, stamp) = snapshot(&expected.path)?;
    if stamp != expected.stamp || bytes != *expected.bytes || stat(path)? != stamp {
        return Err(EditorError::Conflict);
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn mac_metadata(path: &Path) -> Result<Option<Vec<u8>>, EditorError> {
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
        return Err(EditorError::Unsupported);
    }
    let mut lines = output.stdout.split(|&byte| byte == b'\n');
    let header = lines.next().ok_or(EditorError::Unsupported)?;
    let mut fields = header
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty());
    let mode = fields.next().ok_or(EditorError::Unsupported)?;
    if !mode.starts_with(b"-") || mode.ends_with(b"+") || fields.nth(3) != Some(b"-") {
        return Err(EditorError::Unsupported);
    }
    let mut provenance = false;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        // macOS can assign the same provenance tag to both files. Allow it
        // only if its value will survive unchanged. Refuse all other xattrs
        // and any ACL row rather than silently dropping them.
        if !line.starts_with(b"\tcom.apple.provenance\t") || provenance {
            return Err(EditorError::Unsupported);
        }
        provenance = true;
    }
    if mode.ends_with(b"@") != provenance {
        return Err(EditorError::Unsupported);
    }
    if !provenance {
        return Ok(None);
    }
    let value = Command::new("/usr/bin/xattr")
        .env_clear()
        .env("LC_ALL", "C")
        .args(["-spx", "com.apple.provenance"])
        .arg(path)
        .output()
        .map_err(io_error)?;
    if !value.status.success() || !value.stderr.is_empty() || value.stdout.is_empty() {
        return Err(EditorError::Unsupported);
    }
    Ok(Some(value.stdout))
}

#[cfg(not(target_os = "macos"))]
fn replace(_: &Path, _: &[u8], _: &LocalRevision) -> Result<LocalRevision, EditorError> {
    // Fail closed where we cannot verify ACLs, extended attributes, and other
    // permissions before replacing the inode.
    Err(EditorError::Unsupported)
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
        assert_eq!(read(dir.path()), Err(EditorError::UnsafePath));
        let (_, revision) = read(&path).unwrap();
        let huge = vec![0; EDITOR_MAX_BYTES + 1];
        assert_eq!(save(&path, &huge, &revision), Err(EditorError::TooLarge));
        assert_eq!(fs::read(&path).unwrap(), b"old");
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(EDITOR_MAX_BYTES as u64)
            .unwrap();
        assert_eq!(read(&path).unwrap().0.len(), EDITOR_MAX_BYTES);
        fs::write(&path, huge).unwrap();
        assert_eq!(read(&path), Err(EditorError::TooLarge));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_special_files() {
        let (dir, path) = file(b"old");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_eq!(read(&link), Err(EditorError::UnsafePath));
        assert_eq!(read(Path::new("/dev/null")), Err(EditorError::UnsafePath));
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
        assert_eq!(save(&path, b"edit", &revision), Err(EditorError::Conflict));
        assert_eq!(fs::read(&path).unwrap(), b"new");
        let (_, revision) = read(&path).unwrap();
        let moved = dir.path().join("moved");
        fs::rename(&path, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &path).unwrap();
        assert_eq!(
            save(&path, b"edit", &revision),
            Err(EditorError::UnsafePath)
        );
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
        assert_eq!(save(&path, b"edit", &revision), Err(EditorError::Conflict));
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
            Err(EditorError::Unsupported)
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
            Err(EditorError::Unsupported)
        );
        assert_eq!(fs::read(&path).unwrap(), b"old");
    }
}
