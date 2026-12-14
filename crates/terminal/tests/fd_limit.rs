//! BUG-045: a macOS app started from Finder inherits a soft open-file limit of 256, and ~47 tabs exhausted it. The
//! startup raise lifts the limit; local PTY sessions cost a known, small number of descriptors each; and 70 local PTY
//! sessions open without "Too many open files" (REG-106).
//!
//! One test in its own binary on purpose: it lowers and raises the process-wide limit and counts the process's open
//! descriptors, which other tests running in parallel threads would disturb.
#![cfg(unix)]

use jettyterm_terminal::{Command, Session, Size, fd_limit};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// Local PTY tabs the test opens (the product target is 10–100 tabs): more than fit under a soft limit of 256 even at
/// today's 4 descriptors per session, so the test fails without the raise.
const SESSIONS: usize = 70;

/// Descriptors one local PTY session holds: the master, alacritty's SIGCHLD socket pair (2) and its event loop's
/// poller (kqueue on macOS; epoll + eventfd + timerfd on Linux). The PTY tap used to add a duplicate of the master.
#[cfg(target_os = "macos")]
const PER_SESSION: usize = 4;
#[cfg(not(target_os = "macos"))]
const PER_SESSION: usize = 6;

fn size() -> Size {
    Size {
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
    }
}

fn open_fds() -> usize {
    std::fs::read_dir("/dev/fd").expect("/dev/fd").count()
}

fn waiting_child() -> Command {
    Command {
        program: Some("/bin/sh".into()),
        args: vec!["-c".into(), "read _".into()],
        ..Default::default()
    }
}

#[test]
fn the_raised_limit_holds_seventy_local_pty_sessions() {
    // Start from what Finder gives a macOS app: soft 256 (lowering the soft limit needs no privilege).
    let hard = getrlimit(Resource::Nofile).maximum;
    if hard.is_some_and(|h| h < 256) {
        eprintln!("skipped: hard open-file limit {hard:?} is below 256");
        return;
    }
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(256),
            maximum: hard,
        },
    )
    .expect("lower the soft limit to 256");

    let limits = fd_limit::raise();
    assert_eq!(limits.soft_before, Some(256));
    let want = fd_limit::wanted(Some(256), hard).expect("hard limit above 256");
    assert_eq!(limits.soft_after, Some(want), "{limits:?}");
    assert_eq!(fd_limit::soft_limit(), Some(want));
    assert_eq!(limits.hard, hard, "the hard limit is never changed");
    // A second call changes nothing.
    assert_eq!(fd_limit::raise().soft_after, Some(want));

    // Descriptors per session, measured on one.
    let before = open_fds();
    let first = Session::spawn(&waiting_child(), size(), |_| {}).expect("spawn");
    let per_session = open_fds().saturating_sub(before);
    eprintln!("descriptors held by one local PTY session: {per_session}");
    assert!(
        per_session <= PER_SESSION,
        "one local PTY session holds {per_session} descriptors, budget {PER_SESSION}"
    );

    let mut sessions = vec![first];
    for i in 1..SESSIONS {
        match Session::spawn(&waiting_child(), size(), |_| {}) {
            Ok(s) => sessions.push(s),
            Err(e) => panic!(
                "session {} of {SESSIONS} failed (exhausted: {}): {e}",
                i + 1,
                fd_limit::is_exhausted(&e)
            ),
        }
    }
    let in_use = open_fds();
    eprintln!("{SESSIONS} local PTY sessions: {in_use} descriptors open, soft limit {want}");
    assert!(in_use < want as usize);
    drop(sessions);
}
