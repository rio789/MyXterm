//! F-SEC-3: quitting the app (`flush_all`) loses nothing a pane received: every logger, open or closed just before,
//! ends its file with what was received and the footer. Its own test binary: `flush_all` stops every logger of the
//! process.

use jettyterm_sessionlog::{Config, Event, Format, IfExists, Names, Timestamps, flush_all, start};
use std::sync::mpsc::channel;
use std::time::Duration;

fn config(root: &std::path::Path, host: &str) -> (Config, Names) {
    (
        Config {
            root: root.to_path_buf(),
            template: "{host}.log".into(),
            format: Format::Plain,
            timestamps: Timestamps::Off,
            rotate_bytes: None,
            input_lock: None,
            if_exists: IfExists::New,
            header: true,
            resume: None,
        },
        Names {
            folder: String::new(),
            host: host.into(),
            user: "ops".into(),
            session: host.into(),
            port: "22".into(),
        },
    )
}

#[test]
fn quitting_writes_every_log_to_the_end() {
    let dir = tempfile::tempdir().expect("tmp");
    let mut loggers = Vec::new();
    let mut paths = Vec::new();
    for host in ["open-pane", "closed-pane"] {
        let (cfg, names) = config(dir.path(), host);
        let (tx, rx) = channel();
        let tx = std::sync::Mutex::new(tx);
        let logger = start(cfg, names, move |e| {
            let _ = tx.lock().unwrap().send(e);
        })
        .expect("start");
        let path = loop {
            match rx.recv_timeout(Duration::from_secs(10)).expect("event") {
                Event::Opened { path } => break path,
                Event::Failed(f) => panic!("{f}"),
                _ => {}
            }
        };
        let mut tap = logger.tap();
        for i in 0..50_000u32 {
            tap.observe(format!("{host} line {i}\n").as_bytes());
        }
        tap.observe(format!("{host} the last line").as_bytes());
        paths.push((host, path));
        loggers.push(logger);
    }
    // The second pane was closed a moment before the quit: its writer is still draining in the background.
    drop(loggers.pop());
    // The app quits now; the first pane's logger is still alive (views are not dropped before the process ends).
    assert_eq!(
        flush_all(Duration::from_secs(10)),
        0,
        "every writer finished"
    );
    for (host, path) in paths {
        let text = std::fs::read_to_string(&path).expect("read");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines.len(),
            50_000 + 3,
            "{host}: header, every line, footer"
        );
        assert_eq!(lines[lines.len() - 2], format!("{host} the last line"));
        assert!(lines[lines.len() - 1].starts_with("=== MyXterm log · ended "));
    }
    drop(loggers);
}
