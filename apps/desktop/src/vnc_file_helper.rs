//! Finder file transfers for a macOS GUI session over a private Unix socket.
#![cfg(target_os = "macos")]

use crate::vnc_files::{Reply, Request, read_header, receive_files, send_files, write_header};
use std::fs::{self, DirBuilder, File, Metadata, Permissions};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::net::Shutdown;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const SOCKET_DIR: &str = ".jettyterm-vnc";
const SOCKET_NAME: &str = "files.sock";
const IO_TIMEOUT: Duration = Duration::from_secs(60);
const COPY_WAIT: Duration = Duration::from_secs(2);
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(3);

/// Runs the GUI-session listener or the SSH stdio proxy.
pub fn main(args: &[String]) -> io::Result<()> {
    let listen = match args {
        [mode] if mode == "listen" => true,
        [mode] if mode == "proxy" => false,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected listen or proxy",
            ));
        }
    };
    let uid = effective_uid()?;
    let home = checked_home(uid)?;
    let dir = home.join(SOCKET_DIR);
    if listen {
        create_private_dir(&dir)?;
    }
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o7777 != 0o700 {
        return Err(insecure_path(&dir));
    }

    if listen {
        serve(&home, &dir, uid)
    } else {
        let path = dir.join(SOCKET_NAME);
        socket_metadata(&path, uid)?;
        proxy(UnixStream::connect(path)?)
    }
}

fn effective_uid() -> io::Result<u32> {
    let output = Command::new("/usr/bin/id")
        .arg("-u")
        .stdin(Stdio::null())
        .output()?;
    if output.status.success()
        && let Ok(uid) = String::from_utf8_lossy(&output.stdout).trim().parse()
    {
        return Ok(uid);
    }
    Err(io::Error::other(
        "could not determine the effective user ID",
    ))
}

fn insecure_path(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("unsafe VNC helper path: {}", path.display()),
    )
}

fn checked_home(uid: u32) -> io::Result<PathBuf> {
    let home = crate::platform::home_dir().ok_or_else(|| io::Error::other("no home directory"))?;
    // Walk from the root so every parent is checked before traversing it.
    if !home.is_absolute() || home.parent().is_none() {
        return Err(insecure_path(&home));
    }
    let mut path = PathBuf::new();
    for component in home.components() {
        use std::path::Component;
        if !matches!(component, Component::RootDir | Component::Normal(_)) {
            return Err(insecure_path(&home));
        }
        path.push(component);
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_dir() || (meta.uid() != 0 && meta.uid() != uid) || meta.mode() & 0o022 != 0 {
            return Err(insecure_path(&path));
        }
    }
    if fs::symlink_metadata(&path)?.uid() != uid {
        return Err(insecure_path(&path));
    }
    Ok(path)
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

fn socket_metadata(path: &Path, uid: u32) -> io::Result<Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.uid() != uid {
        return Err(insecure_path(path));
    }
    Ok(meta)
}

fn bind_socket(path: &Path, uid: u32) -> io::Result<UnixListener> {
    match socket_metadata(path, uid) {
        Ok(_) => match UnixStream::connect(path) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "VNC file helper socket is already listening",
                ));
            }
            Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => fs::remove_file(path)?,
            Err(e) => return Err(e),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    UnixListener::bind(path)
}

fn serve(home: &Path, dir: &Path, uid: u32) -> io::Result<()> {
    // The directory persists across restarts, so competing listeners lock the same inode.
    let lock = File::open(dir)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "VNC file helper is already running",
            ));
        }
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    let path = dir.join(SOCKET_NAME);
    let listener = bind_socket(&path, uid)?;
    let result = (|| {
        fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        for stream in listener.incoming() {
            let stream = match stream {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if let Err(e) = handle(&stream, home, uid) {
                eprintln!("VNC file helper: {e}");
            }
        }
        Ok(())
    })();
    drop(listener);
    let _ = fs::remove_file(&path);
    result
}

fn proxy(stream: UnixStream) -> io::Result<()> {
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut upload = stream.try_clone()?;
    let (sent, input_result) = mpsc::sync_channel(1);
    // The CLI exits when the socket reaches EOF. Joining this thread could hang on open stdin.
    thread::Builder::new()
        .name("vnc-file-proxy-stdin".into())
        .spawn(move || {
            let result = io::copy(&mut io::stdin().lock(), &mut upload).map(|_| ());
            let _ = sent.send(result);
            let _ = upload.shutdown(Shutdown::Write);
        })?;

    // The listener enforces its own idle timeouts. A long upload can leave this direction
    // silent until the whole transfer is received.
    let result = relay_output(&stream, &mut io::stdout().lock());
    let _ = stream.shutdown(Shutdown::Both);
    result?;
    match input_result.try_recv().unwrap_or(Ok(())) {
        // The peer may finish before the SSH sender has closed stdin.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(())
        }
        result => result,
    }
}

fn relay_output(mut stream: &UnixStream, stdout: &mut impl Write) -> io::Result<()> {
    let mut buffer = [0; 32 * 1024];
    loop {
        let read = match stream.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if read == 0 {
            return Ok(());
        }
        stdout.write_all(&buffer[..read])?;
        // Ready can arrive alone and the client waits for it before sending Cmd+C.
        stdout.flush()?;
    }
}

fn handle(stream: &UnixStream, home: &Path, uid: u32) -> io::Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let mut reader = BufReader::new(stream);
    let mut writer = stream;
    let result = match read_header(&mut reader) {
        Ok(Request::Receive { paste }) => receive(&mut reader, home, uid, paste).map(|()| None),
        Ok(Request::Copy) => copy_selection(&mut reader, &mut writer).map(Some),
        Err(e) => Err(e),
    };
    match result {
        Ok(None) => reply(&mut writer, Reply::Done),
        Ok(Some(paths)) if paths.is_empty() => reply(&mut writer, Reply::Empty),
        Ok(Some(paths)) => {
            reply(&mut writer, Reply::Done)?;
            // Any subsequent error truncates the stream. A reply here would be read as file data.
            send_files(&mut writer, &paths)?;
            writer.flush()
        }
        Err(e) => {
            let _ = reply(&mut writer, Reply::Error);
            Err(e)
        }
    }
}

fn reply(writer: &mut impl Write, reply: Reply) -> io::Result<()> {
    write_header(writer, &reply)?;
    writer.flush()
}

fn receive(reader: &mut impl BufRead, home: &Path, uid: u32, paste: bool) -> io::Result<()> {
    if paste {
        let staging = crate::rdp_files::new_staging_dir()?;
        let result = receive_files(reader, &staging).and_then(|files| {
            crate::rdp_files::put_files_on_clipboard(&files).map_err(io::Error::other)
        });
        if result.is_err() {
            crate::rdp_files::remove_staged(&staging);
        }
        result
    } else {
        let downloads = home.join("Downloads");
        create_private_dir(&downloads)?;
        let meta = fs::symlink_metadata(&downloads)?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o022 != 0 {
            return Err(insecure_path(&downloads));
        }
        receive_files(reader, &downloads).map(|_| ())
    }
}

fn copy_selection(reader: &mut impl BufRead, writer: &mut impl Write) -> io::Result<Vec<PathBuf>> {
    let baseline = pasteboard_script(&[])?;
    let baseline = baseline.trim();
    if baseline == "inactive" {
        return Ok(Vec::new());
    }
    if baseline.parse::<i64>().is_err() {
        return Err(io::Error::other("invalid macOS pasteboard change count"));
    }
    reply(writer, Reply::Ready)?;
    if read_header::<Reply>(reader)? != Reply::Ready {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected confirmation of Finder copy",
        ));
    }
    let wait_ms = COPY_WAIT.as_millis().to_string();
    let output = pasteboard_script(&[baseline, &wait_ms])?;
    serde_json::from_str(&output).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

const PASTEBOARD_SCRIPT: &str = r#"
function run(argv) {
    ObjC.import('AppKit');
    var pb = $.NSPasteboard.generalPasteboard;
    function finderIsActive() {
        return ObjC.unwrap($.NSWorkspace.sharedWorkspace.frontmostApplication.bundleIdentifier)
            === 'com.apple.finder';
    }
    if (argv.length === 0) return finderIsActive() ? String(pb.changeCount) : 'inactive';
    var baseline = argv[0];
    var deadline = Date.now() + Number(argv[1]);
    var classes = $([$.NSURL]);
    var options = $({[ObjC.unwrap($.NSPasteboardURLReadingFileURLsOnlyKey)]: true});
    do {
        var change = String(pb.changeCount);
        if (!finderIsActive()) return '[]';
        if (change !== baseline) {
            var urls = pb.readObjectsForClassesOptions(classes, options);
            var paths = [];
            if (!urls.isNil()) {
                for (var i = 0; i < urls.count; i++) {
                    var url = urls.objectAtIndex(i).filePathURL;
                    if (url.isNil() || !url.isFileURL) continue;
                    var host = ObjC.unwrap(url.host);
                    var path = ObjC.unwrap(url.path);
                    if ((!host || host === 'localhost') && path && path[0] === '/') {
                        paths.push(path);
                    }
                }
            }
            if (paths.length && String(pb.changeCount) === change) return JSON.stringify(paths);
        }
        $.NSThread.sleepForTimeInterval(0.05);
    } while (Date.now() < deadline);
    return '[]';
}
"#;

fn pasteboard_script(args: &[&str]) -> io::Result<String> {
    // A temporary output file lets the child finish even if the selection exceeds a pipe buffer.
    let mut output = tempfile::tempfile()?;
    let mut child = Command::new("/usr/bin/osascript")
        .args(["-l", "JavaScript", "-e", PASTEBOARD_SCRIPT, "--"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let deadline = Instant::now() + SCRIPT_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                result?;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "macOS pasteboard script timed out",
                ));
            }
        }
    };
    if !status.success() {
        return Err(io::Error::other("macOS pasteboard script failed"));
    }
    output.rewind()?;
    let mut text = String::new();
    output.read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn companion_receives_multiple_files_through_its_socket() {
        let home = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        let paths = [
            source.path().join("一个文件.bin"),
            source.path().join("another.txt"),
        ];
        fs::write(&paths[0], [0, 255, 10]).unwrap();
        fs::write(&paths[1], b"hello").unwrap();
        let (server, mut client) = UnixStream::pair().unwrap();
        thread::scope(|scope| {
            let worker = scope.spawn(|| handle(&server, home.path(), effective_uid().unwrap()));
            write_header(&mut client, &Request::Receive { paste: false }).unwrap();
            send_files(&mut client, &paths).unwrap();
            client.shutdown(Shutdown::Write).unwrap();
            assert_eq!(
                read_header::<Reply>(&mut BufReader::new(&client)).unwrap(),
                Reply::Done
            );
            worker.join().unwrap().unwrap();
        });
        assert_eq!(
            fs::read(home.path().join("Downloads/一个文件.bin")).unwrap(),
            [0, 255, 10]
        );
        assert_eq!(
            fs::read(home.path().join("Downloads/another.txt")).unwrap(),
            b"hello"
        );
    }
}
