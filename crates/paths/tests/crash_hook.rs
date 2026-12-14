//! The panic hook end to end, in its own process (it is process-wide): one test, in order.

use jettyterm_paths::crash::{self, Build, FOLDER, KEEP, MAX_PER_RUN};
use std::fs;
use std::path::Path;

fn reports(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("crash-") && n.ends_with(".txt"))
        .collect();
    v.sort();
    v
}

#[test]
fn panics_leave_bounded_local_reports_and_only_a_main_thread_panic_leaves_a_note() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("logs").join(FOLDER);
    // This thread plays the app's main thread.
    crash::install(
        dir.clone(),
        Build {
            app: "MyXterm",
            version: "9.9.9".into(),
            commit: "abc1234".into(),
        },
    );
    assert!(!dir.exists(), "nothing is written before a panic");

    // 1. A background task panics with a message that quotes session data. The task's boundary catches it.
    let secret_host = "core-sw1.corp.example";
    let secret_text = "hunter2-on-screen";
    let joined = std::thread::Builder::new()
        .name(format!("files {secret_host}"))
        .spawn(move || {
            panic!(
                "could not list {secret_host}: got \"{secret_text}\" from /home/alice/x at index 7"
            );
        })
        .unwrap()
        .join();
    assert!(joined.is_err());
    let names = reports(&dir);
    assert_eq!(names.len(), 1);
    let text = fs::read_to_string(dir.join(&names[0])).unwrap();
    assert!(text.starts_with("MyXterm crash report\n"), "{text}");
    assert!(text.contains("version: 9.9.9 (abc1234)\n"));
    assert!(text.contains("thread: files (a background task: the app kept running)\n"));
    assert!(
        text.contains("crash_hook.rs:"),
        "the source location: {text}"
    );
    assert!(
        text.contains(
            "message: could not list [removed] got [removed] from [removed] at index 7\n"
        ),
        "{text}"
    );
    assert!(text.contains("backtrace:\n"));
    for gone in [secret_host, secret_text, "alice"] {
        assert!(!text.contains(gone), "{gone} in the report:\n{text}");
    }
    assert_eq!(
        crash::take_pending(&dir),
        None,
        "a caught background panic is no reason for a note at the next start"
    );

    // 2. A panic on the main thread that something catches after all, then a normal quit: the note is withdrawn.
    assert!(std::panic::catch_unwind(|| panic!("caught after all")).is_err());
    assert!(dir.join("pending").exists());
    crash::clean_exit();
    assert!(!dir.join("pending").exists());
    assert_eq!(crash::take_pending(&dir), None);

    // 3. A panic on the main thread and no clean exit: the next start gets the report, once.
    assert!(std::panic::catch_unwind(|| panic!("the app closed")).is_err());
    let report = crash::take_pending(&dir).expect("a note for the next start");
    let text = fs::read_to_string(&report).unwrap();
    assert!(
        text.contains("(the main thread: the app closed)\n"),
        "{text}"
    );
    assert!(text.contains("message: the app closed\n"));
    assert_eq!(report.parent(), Some(dir.as_path()));
    assert_eq!(crash::take_pending(&dir), None, "shown once");

    // 4. A task that panics again and again can't fill the disk: at most MAX_PER_RUN reports per process.
    for i in 0..(MAX_PER_RUN + KEEP + 5) {
        let _ = std::thread::spawn(move || panic!("again {i}")).join();
    }
    assert_eq!(reports(&dir).len(), MAX_PER_RUN);

    // Nothing but reports (and no note) is in the folder; on Unix only this user can read them.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for name in reports(&dir) {
            let mode = fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }
}
