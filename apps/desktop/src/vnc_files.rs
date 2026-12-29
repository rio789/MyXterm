//! File transfers between a VNC tab and its explicitly configured SSH companion.
use crate::rdp_files::{self, Offer};
use futures::channel::{mpsc, oneshot};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc as sync};
use std::thread;
use std::time::{Duration, Instant};

const MAX_FILES: usize = 200;
const MAX_BYTES: u64 = 2 << 30;
const MAX_HEADER: usize = 128 * 1024;
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const PROGRESS_INTERVAL: Duration = Duration::from_millis(500);
const MAC_PROXY: &str =
    "/Applications/JettyTerm.app/Contents/MacOS/JettyTerm --vnc-file-helper proxy";
const LINUX_PROXY: &str = "~/.local/bin/jettyterm-vnc-file-helper proxy";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Desktop {
    Macos,
    Linux,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum Companion {
    Mac(String),
    Desktop { ssh: String, desktop: Desktop },
}

impl Companion {
    fn destination(&self) -> &str {
        match self {
            Self::Mac(ssh) | Self::Desktop { ssh, .. } => ssh,
        }
    }

    pub(crate) fn desktop(&self) -> Desktop {
        match self {
            Self::Mac(_) => Desktop::Macos,
            Self::Desktop { desktop, .. } => *desktop,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Receive { paste: bool },
    Copy,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Reply {
    Ready,
    Done,
    Empty,
    Error,
}

#[derive(Serialize, Deserialize)]
struct FileHeader {
    name: String,
    size: u64,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn read_header<T: DeserializeOwned>(reader: &mut impl BufRead) -> io::Result<T> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_HEADER as u64)
        .read_until(b'\n', &mut bytes)?;
    if bytes.last() != Some(&b'\n') {
        return Err(invalid("missing or oversized VNC file transfer header"));
    }
    serde_json::from_slice(&bytes).map_err(|err| invalid(&err.to_string()))
}

pub(crate) fn write_header(writer: &mut impl Write, header: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(header)?;
    if bytes.len() >= MAX_HEADER {
        return Err(invalid("oversized VNC file transfer header"));
    }
    writer.write_all(&bytes)?;
    writer.write_all(b"\n")
}

fn validate(files: &[FileHeader]) -> io::Result<u64> {
    if files.is_empty() || files.len() > MAX_FILES {
        return Err(invalid("unsupported number of VNC files"));
    }
    let mut total = 0u64;
    for file in files {
        if rdp_files::clean_name(&file.name).as_deref() != Ok(file.name.as_str()) {
            return Err(invalid("unsupported VNC file name"));
        }
        total = total
            .checked_add(file.size)
            .filter(|n| *n <= MAX_BYTES)
            .ok_or_else(|| invalid("VNC transfer exceeds the size limit"))?;
    }
    Ok(total)
}

pub(crate) fn send_files(writer: &mut impl Write, paths: &[PathBuf]) -> io::Result<()> {
    send_files_with_progress(writer, paths, |_, _| {})
}

fn send_files_with_progress(
    writer: &mut impl Write,
    paths: &[PathBuf],
    mut progress: impl FnMut(u64, u64),
) -> io::Result<()> {
    if paths.is_empty() || paths.len() > MAX_FILES {
        return Err(invalid("unsupported number of VNC files"));
    }
    let (files, skipped) = rdp_files::open_for_offer(paths);
    if !skipped.is_empty() {
        return Err(invalid("only readable regular files can be sent"));
    }
    let headers: Vec<_> = files
        .iter()
        .map(|file| FileHeader {
            name: file.name.clone(),
            size: file.size,
        })
        .collect();
    let total = validate(&headers)?;
    let offer = Offer {
        generation: 0,
        since: Instant::now(),
        sending: rdp_files::Sending::new(&files),
        files,
    };
    write_header(writer, &headers)?;
    progress(0, total);
    let mut sent = 0;
    for (index, file) in headers.iter().enumerate() {
        let mut offset = 0;
        while offset < file.size {
            let length = (file.size - offset).min(u64::from(rdp_files::FETCH_CHUNK)) as u32;
            let bytes = offer
                .reader(0, index as u32, offset, length)
                .and_then(|reader| reader.read())
                .ok_or_else(|| invalid("file changed during VNC transfer"))?;
            writer.write_all(&bytes)?;
            offset += u64::from(length);
            sent += u64::from(length);
            progress(sent, total);
        }
    }
    Ok(())
}

pub(crate) fn receive_files(reader: &mut impl BufRead, dir: &Path) -> io::Result<Vec<PathBuf>> {
    receive_files_with_progress(reader, dir, |_, _| {})
}

fn receive_files_with_progress(
    reader: &mut impl BufRead,
    dir: &Path,
    mut progress: impl FnMut(u64, u64),
) -> io::Result<Vec<PathBuf>> {
    let headers: Vec<FileHeader> = read_header(reader)?;
    let total = validate(&headers)?;
    // Buffer the whole batch in a private folder on the destination filesystem before publishing names.
    let pending = tempfile::tempdir_in(dir)?;
    progress(0, total);
    let mut buffer = vec![0; rdp_files::FETCH_CHUNK as usize];
    let mut received = 0;
    for (index, file) in headers.iter().enumerate() {
        let part = pending.path().join(index.to_string());
        let mut output = fs::File::create(&part)?;
        let mut remaining = file.size;
        while remaining > 0 {
            let chunk = remaining.min(buffer.len() as u64) as usize;
            reader.read_exact(&mut buffer[..chunk])?;
            output.write_all(&buffer[..chunk])?;
            remaining -= chunk as u64;
            received += chunk as u64;
            progress(received, total);
        }
        rdp_files::mark_downloaded(&part);
    }
    let mut saved = Vec::with_capacity(headers.len());
    for (index, file) in headers.iter().enumerate() {
        saved.push(rdp_files::finish_part(
            &pending.path().join(index.to_string()),
            dir,
            &file.name,
        )?);
    }
    Ok(saved)
}

/// Explicit mapping from the VNC endpoint to the user's SSH destination. Demo mode cannot use it.
pub(crate) fn companion(endpoint: &str) -> Option<Companion> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    let path = jettyterm_sessions::data_dir()?.join("vnc-file-companions.json");
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_HEADER as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    let entries: std::collections::HashMap<String, serde_json::Value> =
        serde_json::from_slice(&bytes).ok()?;
    entries
        .get(endpoint)
        .and_then(|value| serde_json::from_value::<Companion>(value.clone()).ok())
        .filter(|companion| valid_destination(companion.destination()))
}

fn valid_destination(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && !value.ends_with('@')
        && value.matches('@').count() <= 1
        && value.len() <= 255
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'.' | b'-' | b'_' | b'@' | b':' | b'[' | b']' | b'%')
        })
}

pub(crate) enum Operation {
    Upload { paths: Vec<PathBuf>, paste: bool },
    Copy,
}

pub(crate) enum TransferEvent {
    CopyReady(oneshot::Sender<()>),
    Progress { completed: u64, total: u64 },
    Uploaded { paste: bool },
    Copied(Staged),
    Empty,
    CopyOutsideFileManager,
    Failed,
}

/// Temporary copies are deleted unless they were successfully put on the local clipboard.
pub(crate) struct Staged {
    dir: PathBuf,
    pub(crate) files: Vec<PathBuf>,
    keep: bool,
}

impl Staged {
    pub(crate) fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.keep {
            rdp_files::remove_staged(&self.dir);
        }
    }
}

/// Drops the active SSH process when the session ends or the view goes away.
pub(crate) struct Transfer(sync::Sender<()>);

impl Drop for Transfer {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

pub(crate) fn start(
    companion: Companion,
    operation: Operation,
) -> io::Result<(Transfer, mpsc::UnboundedReceiver<TransferEvent>)> {
    if !valid_destination(companion.destination()) {
        return Err(invalid("invalid SSH destination"));
    }
    let (events, rx) = mpsc::unbounded();
    let (cancel, cancelled) = sync::channel();
    thread::Builder::new()
        .name("vnc-files".into())
        .spawn(move || {
            let result = exchange(&companion, operation, cancelled, &events);
            let _ = events.unbounded_send(result.unwrap_or(TransferEvent::Failed));
        })?;
    Ok((Transfer(cancel), rx))
}

fn ssh(companion: &Companion) -> io::Result<Child> {
    Command::new("/usr/bin/ssh")
        .args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ForwardAgent=no",
            "-o",
            "ForwardX11=no",
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
            "-o",
            "ConnectTimeout=5",
            "-o",
            "ServerAliveInterval=5",
            "-o",
            "ServerAliveCountMax=2",
            "--",
            companion.destination(),
            match companion.desktop() {
                Desktop::Macos => MAC_PROXY,
                Desktop::Linux => LINUX_PROXY,
            },
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

fn exchange(
    companion: &Companion,
    operation: Operation,
    cancelled: sync::Receiver<()>,
    events: &mpsc::UnboundedSender<TransferEvent>,
) -> io::Result<TransferEvent> {
    let mut child = ssh(companion)?;
    let mut input = child.stdin.take().expect("piped SSH stdin");
    let mut output = BufReader::new(child.stdout.take().expect("piped SSH stdout"));
    let child = Arc::new(Mutex::new(child));
    let (finished, done) = sync::channel::<()>();
    let activity = Arc::new(Mutex::new(Instant::now()));
    let watchdog_activity = activity.clone();
    let watchdog_child = child.clone();
    let watchdog = thread::Builder::new()
        .name("vnc-files-timeout".into())
        .spawn(move || {
            loop {
                if done.try_recv().is_ok()
                    || cancelled.recv_timeout(Duration::from_millis(100))
                        != Err(sync::RecvTimeoutError::Timeout)
                    || watchdog_activity.lock().unwrap().elapsed() >= IDLE_TIMEOUT
                {
                    let _ = watchdog_child.lock().unwrap().kill();
                    break;
                }
            }
        });
    let Ok(watchdog) = watchdog else {
        let mut child = child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        return Err(io::Error::other("could not start the SSH watchdog"));
    };
    let mut last_update = Instant::now();
    let progress = |completed, total| {
        *activity.lock().unwrap() = Instant::now();
        if completed == 0 || last_update.elapsed() >= PROGRESS_INTERVAL || completed == total {
            last_update = Instant::now();
            let _ = events.unbounded_send(TransferEvent::Progress { completed, total });
        }
    };
    let result = match operation {
        Operation::Upload { paths, paste } => (|| {
            write_header(&mut input, &Request::Receive { paste })?;
            send_files_with_progress(&mut input, &paths, progress)?;
            drop(input);
            match read_header(&mut output)? {
                Reply::Done => Ok(TransferEvent::Uploaded { paste }),
                _ => Err(invalid("upload refused by VNC file helper")),
            }
        })(),
        Operation::Copy => (|| {
            write_header(&mut input, &Request::Copy)?;
            match read_header::<Reply>(&mut output)? {
                Reply::Ready => {}
                Reply::Empty => return Ok(TransferEvent::CopyOutsideFileManager),
                _ => return Err(invalid("VNC file helper not ready")),
            }
            let (respond, response) = oneshot::channel();
            events
                .unbounded_send(TransferEvent::CopyReady(respond))
                .map_err(|_| invalid("VNC view closed"))?;
            if futures::executor::block_on(response).is_err() {
                return Ok(TransferEvent::Empty);
            }
            write_header(&mut input, &Reply::Ready)?;
            drop(input);
            match read_header(&mut output)? {
                Reply::Empty => Ok(TransferEvent::Empty),
                Reply::Done => {
                    let mut staged = Staged {
                        dir: rdp_files::new_staging_dir()?,
                        files: Vec::new(),
                        keep: false,
                    };
                    staged.files = receive_files_with_progress(&mut output, &staged.dir, progress)?;
                    Ok(TransferEvent::Copied(staged))
                }
                _ => Err(invalid("copy refused by VNC file helper")),
            }
        })(),
    };
    let _ = finished.send(());
    let _ = watchdog.join();
    let _ = child.lock().unwrap().wait();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn linux_companion_and_existing_mac_mapping_select_their_desktops() {
        let mac: Companion = serde_json::from_str(r#""user@mac""#).unwrap();
        let linux: Companion =
            serde_json::from_str(r#"{"ssh":"debian-vnc","desktop":"linux"}"#).unwrap();
        assert_eq!(mac.destination(), "user@mac");
        assert_eq!(mac.desktop(), Desktop::Macos);
        assert_eq!(linux.destination(), "debian-vnc");
        assert_eq!(linux.desktop(), Desktop::Linux);
    }

    #[test]
    fn file_batches_round_trip_and_do_not_overwrite() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let file = source.path().join("文件.txt");
        let blank = source.path().join("empty");
        fs::write(&file, [0, 10, 255]).unwrap();
        fs::write(&blank, []).unwrap();
        fs::write(target.path().join("文件.txt"), b"existing").unwrap();
        let mut wire = Vec::new();
        send_files(&mut wire, &[file, blank]).unwrap();
        let paths = receive_files(&mut Cursor::new(wire), target.path()).unwrap();
        assert_eq!(paths[0].file_name().unwrap(), "文件 (1).txt");
        assert_eq!(fs::read(&paths[0]).unwrap(), [0, 10, 255]);
        assert_eq!(fs::metadata(&paths[1]).unwrap().len(), 0);
        assert_eq!(
            fs::read(target.path().join("文件.txt")).unwrap(),
            b"existing"
        );
    }

    #[test]
    fn invalid_and_truncated_batches_leave_no_files() {
        let target = tempfile::tempdir().unwrap();
        for bytes in [
            b"[{\"name\":\"../escape\",\"size\":0}]\n".as_slice(),
            b"[{\"name\":\"ok\",\"size\":1},{\"name\":\"truncated\",\"size\":2}]\nxy",
            b"[{\"name\":\"ok\",\"size\":2147483649}]\n",
        ] {
            assert!(receive_files(&mut Cursor::new(bytes), target.path()).is_err());
            assert_eq!(target.path().read_dir().unwrap().count(), 0);
        }
    }

    #[test]
    fn ssh_destinations_cannot_supply_command_options() {
        assert!(valid_destination("name@mac.local"));
        assert!(valid_destination("name@2001:db8::1"));
        for bad in [
            "-oProxyCommand=bad",
            "alias other",
            "host;command",
            "a@b@c",
            "",
        ] {
            assert!(!valid_destination(bad));
        }
    }
}
