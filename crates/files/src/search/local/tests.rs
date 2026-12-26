use super::*;
use crate::{TextSearchMatch, search::RESULTS};
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        Self::under(&std::env::temp_dir())
    }

    fn under(parent: &Path) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = parent.join(format!(
                "jettyterm-local-search-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("{error}"),
            }
        }
    }

    fn run(
        &self,
        text: &str,
        regex: bool,
        filename: &str,
    ) -> (Vec<TextSearchMatch>, TextSearchSummary) {
        collect(crate::search_local_text(
            self.0.clone(),
            query(text, regex, filename),
        ))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const WAIT: Duration = Duration::from_secs(10);

fn query(text: &str, regex: bool, filename: &str) -> TextSearchQuery {
    TextSearchQuery {
        text: text.into(),
        regex,
        filename: filename.into(),
    }
}

fn collect(job: TextSearchJob) -> (Vec<TextSearchMatch>, TextSearchSummary) {
    let mut matches = Vec::new();
    loop {
        match job.recv_timeout(WAIT).expect("local search event") {
            TextSearchEvent::Match(hit) => matches.push(hit),
            TextSearchEvent::Finished(result) => {
                assert_eq!(
                    job.recv_timeout(WAIT),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                );
                return (matches, result.expect("local search outcome"));
            }
        }
    }
}

#[test]
fn matches_literal_and_regex_with_filters_and_lossless_paths() {
    let temp = Temp::new();
    let nested = temp.0.join("项目 1");
    fs::create_dir(&nested).unwrap();
    let path = nested.join("配置.yaml");
    let data = format!(
        "alpha\r\n配置 = a.b and a.b\r\n配置 = axb\n{}a.b{}",
        "前".repeat(300),
        "后".repeat(300)
    );
    fs::write(&path, &data).unwrap();
    fs::write(nested.join("ignored.txt"), "配置 = a.b").unwrap();
    fs::write(nested.join("binary.yaml"), b"a.b\n\0").unwrap();
    fs::write(nested.join("invalid.yaml"), b"a.b\n\xff").unwrap();
    let (matches, done) = temp.run("a.b", false, "*.yaml");
    assert_eq!(
        matches.iter().map(|hit| hit.line).collect::<Vec<_>>(),
        [2, 4]
    );
    for hit in &matches {
        assert_eq!(Path::new(&hit.dir).join(&hit.name), path);
    }
    assert_eq!(matches[0].preview, "配置 = a.b and a.b");
    assert!(matches[1].preview.contains("a.b"));
    assert!(matches[1].preview.starts_with('…') && matches[1].preview.ends_with('…'));
    assert!(matches[1].preview.chars().count() <= 242);
    assert_eq!(done.dirs_scanned, 2);
    assert_eq!(done.files_scanned, 1);
    assert_eq!(done.files_skipped, 2);
    assert_eq!(done.bytes_read, data.len() + 10);
    assert_eq!(done.matches, 2);
    assert!(!done.truncated && !done.cancelled);
    assert_eq!(fs::read(&path).unwrap(), data.as_bytes());
    assert_eq!(temp.run(r"^配置 = a.b$", true, "配置").0[0].line, 3);
}

#[test]
fn anchored_matches_have_editor_line_numbers_for_bom_and_mixed_endings() {
    let temp = Temp::new();
    for (name, data, expected) in [
        ("cr.txt", "\u{feff}目标\r忽略\r目标\r", &[1, 3][..]),
        (
            "mixed.txt",
            "\u{feff}目标\r\n\r目标\n忽略\r目标\r\n",
            &[1, 3, 5][..],
        ),
    ] {
        fs::write(temp.0.join(name), data).unwrap();
        let (hits, done) = temp.run("^目标$", true, name);
        assert_eq!(
            hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
            expected
        );
        assert!(hits.iter().all(|hit| hit.preview == "目标"));
        assert_eq!(done.bytes_read, data.len());
        assert!(!done.truncated && !done.cancelled);
    }
}

#[cfg(unix)]
#[test]
fn skips_links_special_files_and_rejects_non_utf8_names() {
    use std::os::unix::{ffi::OsStringExt, fs::symlink, net::UnixListener};
    let temp = Temp::new();
    let outside = Temp::new();
    let external = outside.0.join("secret.txt");
    fs::write(&external, "needle").unwrap();
    fs::write(temp.0.join("found.txt"), "needle").unwrap();
    let invalid = std::ffi::OsString::from_vec(vec![b'f', 0xff]);
    let mut summary = TextSearchSummary::default();
    assert!(utf8_entry_name(&invalid, &mut summary).is_none());
    assert!(summary.truncated);
    // macOS local filesystems can reject this name at creation time.
    #[cfg(target_os = "linux")]
    fs::write(temp.0.join(invalid), "needle").unwrap();
    let link = temp.0.join("link.txt");
    symlink(&external, &link).unwrap();
    let linked_dir = temp.0.join("linked-dir");
    symlink(&outside.0, &linked_dir).unwrap();
    symlink(&temp.0, temp.0.join("cycle")).unwrap();
    // Use a short path because sockaddr_un limits socket path length.
    let socket_temp = Temp::under(Path::new("/tmp"));
    let socket_path = socket_temp.0.join("s");
    let listener = UnixListener::bind(&socket_path).unwrap();
    let (matches, done) = socket_temp.run("needle", false, "");
    assert!(matches.is_empty());
    assert_eq!(done.files_scanned + done.files_skipped, 0);
    assert!(!done.truncated);

    let (matches, done) = temp.run("needle", false, "");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].name, "found.txt");
    assert_eq!(done.dirs_scanned, 1);
    assert_eq!(done.files_scanned, 1);
    assert_eq!(done.truncated, cfg!(target_os = "linux"));
    assert!(matches!(
        search_local_text(linked_dir.join(""), query("needle", false, "")).recv_timeout(WAIT),
        Ok(TextSearchEvent::Finished(Err(_)))
    ));
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    assert!(open_read_only(&link).is_err());
    drop(listener);
}

#[test]
fn enforces_file_byte_and_result_caps() {
    let temp = Temp::new();
    for i in 0..9 {
        File::create(temp.0.join(format!("big{i}.txt")))
            .unwrap()
            .set_len(FILE_BYTES as u64)
            .unwrap();
    }
    File::create(temp.0.join("oversize.txt"))
        .unwrap()
        .set_len(FILE_BYTES as u64 + 1)
        .unwrap();
    let (matches, done) = temp.run("needle", false, "");
    assert!(matches.is_empty());
    assert_eq!(done.bytes_read, TOTAL_BYTES);
    assert_eq!(done.files_skipped, 10);
    assert!(done.truncated);

    fs::write(temp.0.join("hits.txt"), "needle\n".repeat(RESULTS + 1)).unwrap();
    let (matches, done) = temp.run("needle", false, "hits.txt");
    assert_eq!(matches.len(), RESULTS);
    assert_eq!(matches.last().unwrap().line, RESULTS);
    assert_eq!(done.matches, RESULTS);
    assert!(done.truncated);

    for i in 0..=FILES {
        fs::write(temp.0.join(format!("small{i}")), "other").unwrap();
    }
    let (_, done) = temp.run("needle", false, "small");
    assert_eq!(done.files_scanned, FILES);
    assert!(done.truncated);
}

#[test]
fn enforces_directory_depth_and_entry_caps() {
    let temp = Temp::new();
    let mut nested = temp.0.clone();
    for _ in 0..=DEPTH {
        nested.push("d");
        fs::create_dir(&nested).unwrap();
    }
    fs::write(nested.join("too-deep"), "needle").unwrap();
    let (matches, done) = temp.run("needle", false, "");
    assert!(matches.is_empty());
    assert_eq!(done.dirs_scanned, DEPTH + 1);
    assert!(done.truncated);

    let temp = Temp::new();
    for i in 0..DIRS {
        fs::create_dir(temp.0.join(format!("d{i}"))).unwrap();
    }
    let (_, done) = temp.run("needle", false, "");
    assert_eq!(done.dirs_scanned, DIRS);
    assert!(done.truncated);

    let temp = Temp::new();
    for i in 0..=ENTRIES {
        File::create(temp.0.join(format!("e{i}"))).unwrap();
    }
    let (_, done) = temp.run("needle", false, "excluded");
    assert_eq!(done.files_scanned, 0);
    assert_eq!(done.bytes_read, 0);
    assert!(done.truncated);
}

#[test]
fn validates_queries_and_observes_cancellation_and_deadline() {
    let temp = Temp::new();
    for bad in [query("", false, ""), query("[", true, "")] {
        let job = search_local_text(temp.0.clone(), bad);
        assert!(matches!(
            job.recv_timeout(WAIT),
            Ok(TextSearchEvent::Finished(Err(_)))
        ));
    }

    let (reply, cancel, handle) = search_channel();
    handle.cancel_handle().cancel();
    let good = query("needle", false, "");
    let done = scan(
        temp.0.clone(),
        &good,
        &cancel,
        &reply,
        Instant::now() + TIME,
    )
    .unwrap();
    assert!(done.cancelled);
    assert_eq!(done.dirs_scanned, 0);

    let (reply, cancel, _handle) = search_channel();
    let done = scan(temp.0.clone(), &good, &cancel, &reply, Instant::now()).unwrap();
    assert!(done.truncated && !done.cancelled);
    assert_eq!(done.dirs_scanned, 0);

    let (_reply, cancel, handle) = search_channel();
    drop(handle);
    assert!(*cancel.borrow());
}
