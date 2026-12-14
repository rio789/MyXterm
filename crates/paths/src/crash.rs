//! Local crash reports (REG-015): a process-wide panic hook that writes one small text file per panic into
//! `<logs>/crash-reports/`, and the "closed unexpectedly" note of the next start.
//!
//! Rules:
//! - **Local only.** Nothing here opens a socket; the file is never sent anywhere. The user decides what to do with it.
//! - **No session data.** A report holds the app version, the OS, the thread's kind, the source location of the panic,
//!   a scrubbed panic message and a backtrace (function names and source positions; never arguments or memory).
//!   Messages built at run time may quote data, so quoted text, paths, addresses and host-like words are replaced
//!   ([`scrub`]); thread names are cut to their first word (some carry a tunnel or host label).
//! - **Bounded.** At most [`MAX_BYTES`] per report, [`MAX_PER_RUN`] reports per process (a task that panics in a loop
//!   can't fill the disk) and [`KEEP`] files in the folder (oldest removed).
//! - **Never makes things worse.** The hook never panics, and always runs the hook that was installed before it.
//!
//! A panic on the thread that called [`install`] (the app's main thread) ends the app unless something catches it:
//! the hook then leaves a `pending` note naming the report, [`clean_exit`] removes it again when the app quits
//! normally after all, and the next start takes it with [`take_pending`] to show "MyXterm closed unexpectedly".
//! A panic on any other thread is caught at its task boundary (one pane, one transfer); its report is written, with
//! no note. A crash that isn't a panic (abort, a signal, the OS killing the process) leaves no report.

use std::backtrace::Backtrace;
use std::fs;
use std::io::Write;
use std::panic::{self, AssertUnwindSafe, PanicHookInfo};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::ThreadId;
use std::time::{SystemTime, UNIX_EPOCH};

/// Reports kept in the folder.
pub const KEEP: usize = 10;
/// Reports one process writes.
pub const MAX_PER_RUN: usize = 5;
/// Size cap of one report.
pub const MAX_BYTES: usize = 64 * 1024;
/// The folder's name inside the logs folder.
pub const FOLDER: &str = "crash-reports";

const PENDING: &str = "pending";
const MESSAGE_CHARS: usize = 300;

/// What the report says about the build.
#[derive(Debug, Clone)]
pub struct Build {
    pub app: &'static str,
    pub version: String,
    pub commit: String,
}

/// Reports written by this process.
static WRITTEN: AtomicUsize = AtomicUsize::new(0);
/// This process left a `pending` note.
static NOTED: AtomicBool = AtomicBool::new(false);
static NOTE_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// Where this copy of the app keeps its crash reports (`<logs>/crash-reports`), if it has a logs folder.
pub fn dir() -> Option<PathBuf> {
    crate::logs_dir().map(|l| l.join(FOLDER))
}

/// Installs the hook for the whole process; the calling thread counts as the main thread. Call once, early.
/// The folder is created on the first report, not here.
pub fn install(dir: PathBuf, build: Build) {
    let main = std::thread::current().id();
    let _ = NOTE_DIR.set(dir.clone());
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        // A failure in here must never replace the panic being reported.
        let _ = panic::catch_unwind(AssertUnwindSafe(|| record(&dir, &build, main, info)));
        previous(info);
    }));
}

fn record(dir: &Path, build: &Build, main: ThreadId, info: &PanicHookInfo<'_>) {
    if WRITTEN.fetch_add(1, Ordering::AcqRel) >= MAX_PER_RUN {
        return;
    }
    let thread = std::thread::current();
    let fatal = thread.id() == main;
    let payload = info.payload();
    let message = if let Some(s) = payload.downcast_ref::<&'static str>() {
        // Text from the source code: nothing of the user's can be in it.
        clip(s, MESSAGE_CHARS)
    } else if let Some(s) = payload.downcast_ref::<String>() {
        scrub(s)
    } else {
        "(not text)".to_string()
    };
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let report = Report {
        build,
        unix_secs: now,
        thread: thread_kind(thread.name()),
        fatal,
        location: location.as_deref(),
        message: &message,
        backtrace: &Backtrace::force_capture().to_string(),
    };
    let Some(name) = write(dir, now, &report.render()) else {
        return;
    };
    rotate(dir, KEEP);
    if fatal && write_private(&dir.join(PENDING), name.as_bytes(), true).is_ok() {
        NOTED.store(true, Ordering::Release);
    }
}

struct Report<'a> {
    build: &'a Build,
    unix_secs: u64,
    thread: String,
    fatal: bool,
    location: Option<&'a str>,
    message: &'a str,
    backtrace: &'a str,
}

impl Report<'_> {
    fn render(&self) -> String {
        let mut s = String::with_capacity(4096);
        s.push_str(&format!("{} crash report\n", self.build.app));
        s.push_str(
            "This file stays on this computer: the app never sends it anywhere. It is written without terminal \
             output, host names, user names or passwords. Read it before you share it.\n\n",
        );
        s.push_str(&format!("time: {}\n", utc(self.unix_secs)));
        s.push_str(&format!(
            "version: {} ({})\n",
            self.build.version, self.build.commit
        ));
        s.push_str(&format!(
            "os: {} {}\n",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        s.push_str(&format!(
            "thread: {} ({})\n",
            self.thread,
            if self.fatal {
                "the main thread: the app closed"
            } else {
                "a background task: the app kept running"
            }
        ));
        s.push_str(&format!(
            "location: {}\n",
            self.location.unwrap_or("unknown")
        ));
        s.push_str(&format!("message: {}\n", self.message));
        s.push_str("backtrace:\n");
        s.push_str(self.backtrace);
        if s.len() > MAX_BYTES {
            let mut end = MAX_BYTES;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            s.truncate(end);
            s.push_str("\n(cut)\n");
        }
        s
    }
}

/// The first word of a thread's name, letters, digits, `-` and `_` only: names like "tunnel <name>" or
/// "files <host>" keep their kind and lose the rest.
fn thread_kind(name: Option<&str>) -> String {
    let word: String = name
        .unwrap_or("")
        .split_whitespace()
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(40)
        .collect();
    if word.is_empty() {
        "unnamed".into()
    } else {
        word
    }
}

fn clip(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

/// A panic message built at run time, made safe to keep: quoted text is replaced (`{:?}` of a string, a path or an
/// error quotes it), and so is every word that looks like a path, a URL, an address or a host name. Numbers and plain
/// words stay ("index out of bounds: the len is 20 but the index is 70").
pub fn scrub(message: &str) -> String {
    const GONE: &str = "[removed]";
    // Quoted spans first.
    let mut unquoted = String::with_capacity(message.len());
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for c in message.chars() {
        match quote {
            Some(q) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                    unquoted.push_str(GONE);
                }
            }
            None if c == '"' => quote = Some(c),
            None => unquoted.push(c),
        }
    }
    if quote.is_some() {
        // An unclosed quote: everything after it is suspect.
        unquoted.push_str(GONE);
    }
    let risky = |word: &str| {
        let w = word.trim_matches(|c: char| !c.is_alphanumeric());
        if w.is_empty() {
            return false;
        }
        if word.contains(['/', '\\', '@', '\'', '%', '~']) || word.contains("://") {
            return true;
        }
        // host.name, 10.0.0.1, fe80::1, name:port. A plain number ("1.5", "20") and a Rust path ("a::b") are not.
        let numeric =
            w.chars().all(|c| c.is_ascii_digit() || c == '.') && w.matches('.').count() <= 1;
        if numeric {
            return false;
        }
        let dotted = w.split('.').filter(|p| !p.is_empty()).count() > 1;
        let hex_colons = w.contains(':')
            && w.chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
            && w.chars().any(|c| c.is_ascii_digit());
        dotted || hex_colons
    };
    let mut out = String::with_capacity(unquoted.len());
    for (i, word) in unquoted.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        if risky(word) {
            out.push_str(GONE);
        } else {
            out.push_str(word);
        }
    }
    clip(&out, MESSAGE_CHARS)
}

/// `2026-12-02T10:11:12Z` for seconds since 1970 (UTC; no time-zone data needed inside a panic hook).
fn utc(secs: u64) -> String {
    let (y, m, d) = civil(secs / 86_400);
    let t = secs % 86_400;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        t / 3600,
        t % 3600 / 60,
        t % 60
    )
}

/// Days since 1970-01-01 → (year, month, day), proleptic Gregorian (Howard Hinnant's `civil_from_days`).
fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    (y, m, d)
}

fn file_name(secs: u64, n: u32) -> String {
    let stamp: String = utc(secs)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    format!("crash-{stamp}-{}-{n}.txt", std::process::id())
}

/// Whether `name` is one of our report files (and nothing else: no separators, no dots but the extension).
fn is_report_name(name: &str) -> bool {
    name.strip_prefix("crash-")
        .and_then(|r| r.strip_suffix(".txt"))
        .is_some_and(|mid| {
            !mid.is_empty()
                && mid.len() <= 80
                && mid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// Writes the report into a new file; returns its name.
fn write(dir: &Path, secs: u64, text: &str) -> Option<String> {
    create_private_dir(dir).ok()?;
    for n in 0..8 {
        let name = file_name(secs, n);
        match write_private(&dir.join(&name), text.as_bytes(), false) {
            Ok(()) => return Some(name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
    }
    None
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// A file only this user can read (Unix: 0600). `replace`: overwrite an existing one, else fail if it exists.
fn write_private(path: &Path, bytes: &[u8], replace: bool) -> std::io::Result<()> {
    let mut o = fs::OpenOptions::new();
    o.write(true);
    if replace {
        o.create(true).truncate(true);
    } else {
        o.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Our report files in `dir`, oldest first (the name starts with the UTC time).
fn reports(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_report_name(n))
        .collect();
    names.sort();
    names
}

/// Removes the oldest reports until `keep` are left. Only files with our name pattern are ever touched.
fn rotate(dir: &Path, keep: usize) {
    let names = reports(dir);
    let extra = names.len().saturating_sub(keep);
    for name in &names[..extra] {
        let _ = fs::remove_file(dir.join(name));
    }
}

/// The report of a run that ended with a panic on its main thread, if the last such run left one: takes the note
/// (so it is shown once) and returns the report's path. The note's content is only ever used as a file name inside
/// `dir`, and only if it is one of our report names and that file exists.
pub fn take_pending(dir: &Path) -> Option<PathBuf> {
    let note = dir.join(PENDING);
    let meta = fs::symlink_metadata(&note).ok()?;
    if !meta.is_file() || meta.len() > 200 {
        let _ = fs::remove_file(&note);
        return None;
    }
    let name = fs::read_to_string(&note).ok();
    let _ = fs::remove_file(&note);
    let name = name?;
    let name = name.trim();
    if !is_report_name(name) {
        return None;
    }
    let path = dir.join(name);
    fs::symlink_metadata(&path)
        .is_ok_and(|m| m.is_file())
        .then_some(path)
}

/// The app is quitting normally: a note this process left (a main-thread panic that was caught after all) is
/// withdrawn. Notes of other runs are left alone.
pub fn clean_exit() {
    if NOTED.swap(false, Ordering::AcqRel)
        && let Some(dir) = NOTE_DIR.get()
    {
        let _ = fs::remove_file(dir.join(PENDING));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_time_is_formatted_without_a_time_zone_database() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_796_206_272), "2026-12-02T10:11:12Z");
        assert_eq!(utc(4_102_444_799), "2099-12-31T23:59:59Z");
    }

    #[test]
    fn scrub_keeps_numbers_and_plain_words() {
        for keep in [
            "index out of bounds: the len is 20 but the index is 70",
            "attempt to subtract with overflow",
            "range end index 12 out of range for slice of length 4",
            "ratio 1.5 above 0.25",
        ] {
            assert_eq!(scrub(keep), keep);
        }
    }

    #[test]
    fn scrub_removes_quoted_text_paths_addresses_and_host_names() {
        let cases = [
            (
                r#"called `Result::unwrap()` on an `Err` value: Os { code: 2, kind: NotFound, message: "No such file: /Users/alice/secret.txt" }"#,
                vec!["alice", "secret", "No such file"],
            ),
            (
                r#"bad line "password=hunter2 \" still inside" after"#,
                vec!["hunter2", "still inside"],
            ),
            (
                "couldn't reach core-sw1.corp.example:22 as admin@10.20.30.40",
                vec!["core-sw1", "example", "admin", "10.20.30.40"],
            ),
            (
                "open /home/bob/.ssh/id_ed25519 failed",
                vec!["bob", "id_ed25519"],
            ),
            (r"open C:\Users\carol\keys failed", vec!["carol"]),
            ("peer fe80::1ff:fe23:4567:890a refused", vec!["fe80"]),
            ("unclosed \"quote with secret", vec!["secret"]),
            ("it's 'top secret'", vec!["secret"]),
            (
                "fetch https://intranet/x?token=abc",
                vec!["intranet", "abc"],
            ),
        ];
        for (message, gone) in cases {
            let s = scrub(message);
            for g in gone {
                assert!(!s.contains(g), "{g:?} left in {s:?}");
            }
            assert!(s.contains("[removed]"), "{s:?}");
        }
    }

    #[test]
    fn scrub_bounds_the_message() {
        let s = scrub(&"word ".repeat(1000));
        assert!(s.chars().count() <= MESSAGE_CHARS + 1);
    }

    #[test]
    fn thread_names_lose_everything_after_the_first_word() {
        assert_eq!(thread_kind(Some("tunnel prod-db to 10.0.0.5")), "tunnel");
        assert_eq!(thread_kind(Some("files core-sw1.corp")), "files");
        assert_eq!(
            thread_kind(Some("jettyterm-stream-read")),
            "jettyterm-stream-read"
        );
        assert_eq!(thread_kind(Some("a/b@c")), "abc");
        assert_eq!(thread_kind(None), "unnamed");
        assert_eq!(thread_kind(Some("   ")), "unnamed");
    }

    fn report(backtrace: &str) -> String {
        Report {
            build: &Build {
                app: "MyXterm",
                version: "0.1.0".into(),
                commit: "abc1234".into(),
            },
            unix_secs: 1_796_206_272,
            thread: "main".into(),
            fatal: true,
            location: Some("crates/terminal/src/lib.rs:10:5"),
            message: "boom",
            backtrace,
        }
        .render()
    }

    #[test]
    fn a_report_says_what_it_is_and_stays_under_the_size_cap() {
        let r = report("0: frame\n");
        assert!(r.starts_with("MyXterm crash report\n"));
        assert!(r.contains("never sends it anywhere"));
        assert!(r.contains("time: 2026-12-02T10:11:12Z\n"));
        assert!(r.contains("version: 0.1.0 (abc1234)\n"));
        assert!(r.contains("thread: main (the main thread: the app closed)\n"));
        assert!(r.contains("location: crates/terminal/src/lib.rs:10:5\n"));
        assert!(r.contains("message: boom\n"));
        let big = report(&"ż".repeat(MAX_BYTES));
        assert!(big.len() <= MAX_BYTES + 16);
        assert!(big.ends_with("(cut)\n"));
    }

    #[test]
    fn only_our_report_names_are_accepted() {
        assert!(is_report_name(&file_name(1_796_206_272, 0)));
        assert!(is_report_name("crash-20261202T101112Z-123-0.txt"));
        for bad in [
            "crash-.txt",
            "crash-../x.txt",
            "crash-a/b.txt",
            "crash-a\\b.txt",
            "crash-a.b.txt",
            "notes.txt",
            "crash-abc",
            "pending",
            "",
        ] {
            assert!(!is_report_name(bad), "{bad}");
        }
    }

    #[test]
    fn rotation_keeps_the_newest_reports_and_touches_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        for i in 0..15u64 {
            write(&dir, 1_796_206_272 + i, "x").unwrap();
        }
        fs::write(dir.join("my-notes.txt"), "keep").unwrap();
        fs::write(dir.join("crash-not.ours.txt"), "keep").unwrap();
        rotate(&dir, KEEP);
        let left = reports(&dir);
        assert_eq!(left.len(), KEEP);
        assert!(left[0].contains("20261202T101117Z"), "{left:?}");
        assert!(dir.join("my-notes.txt").exists());
        assert!(dir.join("crash-not.ours.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn reports_and_their_folder_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        let name = write(&dir, 1, "x").unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(name)), 0o600);
    }

    #[test]
    fn a_pending_note_is_taken_once_and_never_trusted_as_a_path() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(FOLDER);
        assert_eq!(take_pending(&dir), None, "no folder yet");
        let name = write(&dir, 1_796_206_272, "x").unwrap();
        fs::write(dir.join(PENDING), format!("{name}\n")).unwrap();
        assert_eq!(take_pending(&dir), Some(dir.join(&name)));
        assert_eq!(take_pending(&dir), None, "shown once");

        // A note that points somewhere else, at a missing report, or is huge: ignored and removed.
        let outside = tmp.path().join("crash-20261202T101112Z-1-0.txt");
        fs::write(&outside, "x").unwrap();
        for bad in [
            "../crash-20261202T101112Z-1-0.txt".to_string(),
            outside.display().to_string(),
            "crash-20261202T101112Z-999-0.txt".to_string(),
            "x".repeat(5000),
        ] {
            fs::write(dir.join(PENDING), &bad).unwrap();
            assert_eq!(take_pending(&dir), None, "{bad}");
            assert!(!dir.join(PENDING).exists());
        }
    }
}
