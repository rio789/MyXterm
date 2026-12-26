use super::*;
use crate::{TextSearchEvent, TextSearchJob, TextSearchMatch, TextSearchQuery, TextSearchSummary};
use std::sync::mpsc;

const WAIT: Duration = Duration::from_secs(5);

fn query(text: &str, regex: bool, filename: &str) -> TextSearchQuery {
    TextSearchQuery {
        text: text.into(),
        regex,
        filename: filename.into(),
    }
}

fn collect(job: &TextSearchJob) -> (Vec<TextSearchMatch>, TextSearchSummary) {
    let mut hits = Vec::new();
    loop {
        match job.recv_timeout(WAIT).expect("search event") {
            TextSearchEvent::Match(hit) => hits.push(hit),
            TextSearchEvent::Finished(result) => {
                assert_eq!(
                    job.recv_timeout(WAIT),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                );
                return (hits, result.expect("search outcome"));
            }
        }
    }
}

#[test]
fn remote_search_filters_and_skips_non_text_in_an_sftp_tree() {
    let Some(h) = Harness::start("remote-search") else {
        return;
    };
    let root = h.dir.join("remote");
    let real = root.join("nested");
    std::fs::create_dir(&real).unwrap();
    let original = "first\r\n配置 = a.b\r\n配置 = axb\n配置 = a.b and a.b";
    std::fs::write(real.join("settings.yaml"), original).unwrap();
    std::fs::write(root.join("excluded.txt"), "配置 = a.b").unwrap();
    std::fs::write(root.join("binary.yaml"), b"a.b\n\0").unwrap();
    std::fs::write(root.join("invalid.yaml"), b"a.b\n\xff").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(real.join("settings.yaml"), root.join("file.yaml")).unwrap();
        std::os::unix::fs::symlink(real, root.join("linked")).unwrap();
        std::os::unix::fs::symlink(&root, root.join("loop")).unwrap();
    }

    let job = h
        .files
        .search_text(h.remote(), query("a.b", false, "*.yaml"));
    let (hits, done) = collect(&job);
    assert_eq!(hits.iter().map(|hit| hit.line).collect::<Vec<_>>(), [2, 4]);
    assert_eq!(hits[0].preview, "配置 = a.b");
    assert!(
        hits.iter()
            .all(|hit| hit.dir.ends_with("/nested") && hit.name == "settings.yaml")
    );
    assert_eq!(done.dirs_scanned, 2);
    assert_eq!(done.files_scanned, 1);
    assert_eq!(done.files_skipped, 2);
    assert_eq!(done.bytes_read, original.len() + 10);
    assert_eq!(done.matches, 2);
    assert!(!done.truncated && !done.cancelled);
    assert_eq!(
        std::fs::read(root.join("nested/settings.yaml")).unwrap(),
        original.as_bytes()
    );

    let regex_hits = h
        .files
        .search_text(h.remote(), query(r"^配置 = a.b$", true, "settings"));
    assert_eq!(
        collect(&regex_hits)
            .0
            .iter()
            .map(|hit| hit.line)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    #[cfg(unix)]
    assert!(matches!(
        h.files
            .search_text(format!("{}/linked/", h.remote()), query("配置", false, ""))
            .recv_timeout(WAIT),
        Ok(TextSearchEvent::Finished(Err(_)))
    ));
}

#[test]
fn remote_search_matches_editor_lines_with_bom_and_mixed_endings() {
    let Some(h) = Harness::start("remote-search-line-endings") else {
        return;
    };
    let data = "\u{feff}needle\r\n\rneedle\nignore\rneedle\r\n";
    std::fs::write(h.dir.join("remote/mixed.txt"), data).unwrap();
    let (hits, done) = collect(
        &h.files
            .search_text(h.remote(), query("^needle$", true, "mixed.txt")),
    );
    assert_eq!(
        hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
        [1, 3, 5]
    );
    assert!(hits.iter().all(|hit| hit.preview == "needle"));
    assert_eq!(done.bytes_read, data.len());
    assert!(!done.truncated && !done.cancelled);
}

#[test]
fn remote_search_limits_results_and_keeps_late_unicode_hits_in_preview() {
    let Some(h) = Harness::start("remote-search-limits") else {
        return;
    };
    let root = h.dir.join("remote");
    let huge = std::fs::File::create(root.join("large.conf")).unwrap();
    huge.set_len(crate::EDITOR_MAX_BYTES as u64 + 1).unwrap();
    let content = format!("{}needle{}\n", "前".repeat(350), "后".repeat(350));
    std::fs::write(root.join("large-preview.conf"), &content).unwrap();
    let (hits, summary) = collect(
        &h.files
            .search_text(h.remote(), query("needle", false, "*.conf")),
    );
    assert_eq!(hits.len(), 1);
    assert!(hits[0].preview.contains("needle"));
    assert!(hits[0].preview.starts_with('…') && hits[0].preview.ends_with('…'));
    assert!(hits[0].preview.chars().count() <= 242);
    assert!(summary.truncated);
    assert_eq!(summary.files_skipped, 1);
    assert_eq!(summary.bytes_read, content.len());

    std::fs::write(root.join("many.txt"), "needle\n".repeat(1100)).unwrap();
    let (hits, summary) = collect(
        &h.files
            .search_text(h.remote(), query("needle", false, "many.txt")),
    );
    assert_eq!(hits.len(), 1000);
    assert_eq!(hits.last().unwrap().line, 1000);
    assert_eq!(summary.matches, 1000);
    assert!(summary.truncated);
}

#[test]
fn remote_search_rejects_invalid_queries() {
    let Some(h) = Harness::start("remote-search-invalid") else {
        return;
    };
    for (root, query) in [
        (h.remote(), query("[", true, "")),
        (h.remote(), query("", false, "")),
        ("../fixture".into(), query("a", false, "")),
    ] {
        assert!(matches!(
            h.files.search_text(root, query).recv_timeout(WAIT),
            Ok(TextSearchEvent::Finished(Err(_)))
        ));
    }
}

struct StalledSearch {
    server: PathBuf,
    opens: AtomicU64,
    started: mpsc::Sender<()>,
    stopped: mpsc::Sender<()>,
}

struct OnDrop(mpsc::Sender<()>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(());
    }
}

impl Channels for StalledSearch {
    fn is_ready(&self) -> bool {
        true
    }
    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async {
            match self.opens.fetch_add(1, Ordering::Relaxed) {
                1 | 2 => {
                    let _guard = OnDrop(self.stopped.clone());
                    self.started.send(()).unwrap();
                    std::future::pending().await
                }
                _ => Ok(Box::new(
                    ChildIo::spawn(tokio::process::Command::new(&self.server))
                        .map_err(OpenError::Failed)?,
                ) as Box<dyn SftpIo>),
            }
        })
    }
    fn exec(
        &self,
        argv: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        assert_eq!(argv, ["hostname"], "search must never use an exec channel");
        Box::pin(async { Err("no shell".into()) })
    }
    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
}

#[test]
fn remote_search_cancel_interrupts_a_stalled_channel_and_drop_unblocks_the_worker() {
    let Some(server) = sftp_server() else { return };
    let (started_tx, started) = mpsc::channel();
    let (stopped_tx, stopped) = mpsc::channel();
    let h = Harness::over(
        "remote-search-cancel",
        Transport::Channels(Arc::new(StalledSearch {
            server,
            opens: AtomicU64::new(0),
            started: started_tx,
            stopped: stopped_tx,
        })),
        Options::default(),
    );
    assert!(matches!(h.next(), Event::Ready { .. }));

    let first = h.files.search_text(h.remote(), query("a", false, ""));
    started.recv_timeout(WAIT).unwrap();
    let cancel = first.cancel_handle().clone();
    std::thread::spawn(move || cancel.cancel()).join().unwrap();
    let (hits, summary) = collect(&first);
    assert!(hits.is_empty() && summary.cancelled && !summary.truncated);
    stopped.recv_timeout(WAIT).unwrap();

    let second = h.files.search_text(h.remote(), query("a", false, ""));
    started.recv_timeout(WAIT).unwrap();
    drop(second);
    stopped.recv_timeout(WAIT).unwrap();

    std::fs::write(h.dir.join("remote").join("test.txt"), "a").unwrap();
    let (_, done) = collect(&h.files.search_text(h.remote(), query("a", false, "")));
    assert_eq!(done.matches, 1);
}

#[tokio::test(start_paused = true)]
async fn remote_search_bounds_time_even_while_opening_the_subsystem() {
    let (started_tx, started) = mpsc::channel();
    let (stopped_tx, stopped) = mpsc::channel();
    let transport = Transport::Channels(Arc::new(StalledSearch {
        server: PathBuf::new(),
        opens: AtomicU64::new(1),
        started: started_tx,
        stopped: stopped_tx,
    }));
    let (pending, handle) = crate::search::Job::new("/synthetic".into(), query("a", false, ""));
    let before = tokio::time::Instant::now();
    pending.run(&transport).await;
    assert_eq!(before.elapsed(), Duration::from_secs(20));
    started.try_recv().unwrap();
    stopped.try_recv().unwrap();
    let (hits, done) = collect(&handle);
    assert!(hits.is_empty() && done.truncated && !done.cancelled);
}

#[test]
fn remote_search_bounds_directory_count_and_depth() {
    let Some(h) = Harness::start("remote-search-walk") else {
        return;
    };
    let root = h.dir.join("remote");
    let broad = root.join("broad");
    std::fs::create_dir(&broad).unwrap();
    for i in 0..128 {
        std::fs::create_dir(broad.join(i.to_string())).unwrap();
    }
    let (_, summary) = collect(&h.files.search_text(
        broad.to_string_lossy().into_owned(),
        query("match", false, ""),
    ));
    assert_eq!(summary.dirs_scanned, 128);
    assert!(summary.truncated);

    let deep = root.join("deep");
    std::fs::create_dir(&deep).unwrap();
    let mut level = deep.clone();
    for _ in 0..17 {
        level.push("nested");
        std::fs::create_dir(&level).unwrap();
    }
    std::fs::write(level.join("deep.txt"), "match").unwrap();
    let (hits, summary) = collect(&h.files.search_text(
        deep.to_string_lossy().into_owned(),
        query("match", false, ""),
    ));
    assert!(hits.is_empty());
    assert_eq!(summary.dirs_scanned, 17);
    assert!(summary.truncated);
}

#[test]
fn remote_search_bounds_candidate_files_and_total_content_bytes() {
    let Some(h) = Harness::start("remote-search-files") else {
        return;
    };
    let root = h.dir.join("remote");
    for i in 0..513 {
        std::fs::write(root.join(format!("{i}.txt")), "sample").unwrap();
    }
    let (_, summary) = collect(
        &h.files
            .search_text(h.remote(), query("absent", false, "*.txt")),
    );
    assert_eq!(summary.files_scanned, 512);
    assert_eq!(summary.bytes_read, 512 * "sample".len());
    assert!(summary.truncated);

    let payload = vec![b'x'; crate::EDITOR_MAX_BYTES];
    for i in 0..9 {
        std::fs::write(root.join(format!("{i}.conf")), &payload).unwrap();
    }
    let (_, summary) = collect(
        &h.files
            .search_text(h.remote(), query("absent", false, "*.conf")),
    );
    assert_eq!(summary.files_scanned, 8);
    assert_eq!(summary.files_skipped, 1);
    assert_eq!(summary.bytes_read, 16 * 1024 * 1024);
    assert!(summary.truncated);
}
