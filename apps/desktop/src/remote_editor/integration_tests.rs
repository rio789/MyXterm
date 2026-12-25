use super::*;
use crate::connect::SshTarget;
use crate::file_conn::FileConn;
use gpui::{TestAppContext, VisualTestContext};
use jettyterm_files::{BoxFuture, Channels, CommandOutput, OpenError, SftpIo};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) struct LocalSftp {
    pub(crate) program: PathBuf,
    pub(crate) root: PathBuf,
}

impl Channels for LocalSftp {
    fn is_ready(&self) -> bool {
        true
    }

    fn ready(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn open_sftp(&self) -> BoxFuture<'_, Result<Box<dyn SftpIo>, OpenError>> {
        Box::pin(async {
            use std::process::Stdio;
            let mut child = tokio::process::Command::new(&self.program)
                .arg("-d")
                .arg(&self.root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| OpenError::Failed(e.to_string()))?;
            let io = tokio::io::join(child.stdout.take().unwrap(), child.stdin.take().unwrap());
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
            Ok(Box::new(io) as Box<dyn SftpIo>)
        })
    }

    fn exec(
        &self,
        _: Vec<String>,
        _: Vec<u8>,
        _: usize,
    ) -> BoxFuture<'_, Result<CommandOutput, String>> {
        Box::pin(async { Err("The fixture only opens SFTP channels".into()) })
    }

    fn closed(&self) -> BoxFuture<'static, String> {
        Box::pin(std::future::pending())
    }
}

struct Harness {
    editor: Entity<RemoteEditor>,
}

impl Render for Harness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.editor.clone()
    }
}

pub(crate) fn wait(
    cx: &mut VisualTestContext,
    mut condition: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition(cx) {
        assert!(Instant::now() < deadline, "SFTP test operation timed out");
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
}

fn set_buffer(editor: &Entity<RemoteEditor>, cx: &mut VisualTestContext, value: &str) {
    editor.update_in(cx, |editor, window, cx| {
        editor
            .state
            .update(cx, |state, cx| state.set_value(value, window, cx));
    });
    cx.run_until_parked();
}

#[gpui::test]
fn editor_conflict_disconnect_confirmation_and_retry(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let Some(program) = [
        "/usr/libexec/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
    ]
    .into_iter()
    .map(Path::new)
    .find(|path| path.is_file()) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let name = "values.yaml";
    let path = root.join(name);
    std::fs::write(&path, b"\xef\xbb\xbfimage: alpine\r\n").unwrap();
    let provider = Arc::new(LocalSftp {
        program: program.into(),
        root: root.clone(),
    });
    let target = SshTarget {
        host: "fixture.invalid".into(),
        user: Some("fixture".into()),
        options: jettyterm_sessions::SshOptions {
            engine: jettyterm_sessions::Engine::Builtin,
            ..Default::default()
        },
        ..Default::default()
    };
    let (conn, panel) = cx.update(|cx| {
        let conn = cx.new(|cx| FileConn::new(&target, None, Some("PROD".into()), cx));
        conn.update(cx, |conn, cx| {
            conn.attach_test_channels(provider.clone(), cx)
        });
        let panel =
            cx.new(|cx| FilesPanel::new(conn.clone(), &target, None, Default::default(), None, cx));
        (conn, panel)
    });
    cx.update(|cx| {
        init(cx);
        crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
    });
    let (view, cx) = cx.add_window_view(|window, cx| {
        let editor = cx.new(|cx| {
            RemoteEditor::new(
                panel.clone(),
                root.display().to_string(),
                name.into(),
                window,
                cx,
            )
        });
        Harness { editor }
    });
    let editor = view.read_with(cx, |h, _| h.editor.clone());
    wait(cx, |cx| {
        cx.read(|cx| panel.read(cx).editor_files(cx).is_some())
    });
    editor.update_in(cx, |e, window, cx| e.read(Read::Buffer, window, cx));
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert_eq!(
        editor.read_with(cx, |e, cx| e.buffer(cx).to_string()),
        "image: alpine\n"
    );

    editor.update_in(cx, |e, window, cx| e.test_regex_interaction(window, cx));
    cx.run_until_parked();
    editor.update_in(cx, |e, window, cx| e.action(Undo, window, cx));
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |e, cx| e.buffer(cx).to_string()),
        "image: alpine\n"
    );
    assert!(!editor.read_with(cx, |e, cx| e.dirty(cx)));

    // Retained content survives a failed dirty-close save while the source is disconnected.
    set_buffer(&editor, cx, "image: local\n");
    conn.update(cx, |conn, cx| conn.disconnect(cx));
    editor.update_in(cx, |e, window, cx| e.request_close(window, cx));
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    assert!(editor.read_with(cx, |e, cx| e.dirty(cx)));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"\xef\xbb\xbfimage: alpine\r\n"
    );

    // Reconnection does not replace the saved revision. A concurrent change still conflicts.
    conn.update(cx, |conn, cx| conn.connect(cx));
    wait(cx, |cx| {
        cx.read(|cx| panel.read(cx).editor_files(cx).is_some())
    });
    std::fs::write(&path, b"\xef\xbb\xbfimage: remote\r\n").unwrap();
    editor.update_in(cx, |e, window, cx| e.focus_handle(cx).focus(window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-s"
    } else {
        "ctrl-s"
    });
    assert!(cx.pending_prompt().unwrap().1.contains("PROD"));
    cx.simulate_prompt_answer("Save");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert!(editor.read_with(cx, |e, cx| e.conflict && e.dirty(cx)));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"\xef\xbb\xbfimage: remote\r\n"
    );

    let click = |cx: &mut VisualTestContext, id| {
        let bounds = cx.debug_bounds(id).expect(id);
        cx.simulate_click(bounds.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    };
    cx.simulate_resize(gpui::size(px(1024.), px(700.)));
    cx.run_until_parked();
    click(cx, "remote-review");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert!(cx.debug_bounds("remote-comparison").is_some());
    click(cx, "remote-conflict-reload");
    assert!(
        cx.pending_prompt()
            .unwrap()
            .0
            .contains("Discard local edits")
    );
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(cx.debug_bounds("remote-comparison").is_some());
    assert_eq!(
        editor.read_with(cx, |e, cx| e.review.read(cx).value().to_string()),
        "image: remote\n"
    );
    click(cx, "remote-diff-full-files");
    assert!(cx.debug_bounds("remote-comparison").is_none());
    assert_eq!(
        editor.read_with(cx, |e, cx| e.buffer(cx).to_string()),
        "image: local\n"
    );
    click(cx, "remote-review");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    click(cx, "remote-overwrite");
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(cx.debug_bounds("remote-comparison").is_some());

    // If the reviewed version changes again, even explicit overwrite must stop.
    std::fs::write(&path, b"\xef\xbb\xbfimage: remote changed again\r\n").unwrap();
    click(cx, "remote-overwrite");
    assert!(cx.pending_prompt().unwrap().1.contains("PROD"));
    cx.simulate_prompt_answer("Save");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert!(editor.read_with(cx, |e, cx| e.dirty(cx)
        && e.conflict
        && e.reviewed.is_none()));
    assert!(cx.debug_bounds("remote-comparison").is_none());
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"\xef\xbb\xbfimage: remote changed again\r\n"
    );
    click(cx, "remote-review");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    click(cx, "remote-overwrite");
    cx.simulate_prompt_answer("Save");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"\xef\xbb\xbfimage: local\r\n"
    );
    assert!(!editor.read_with(cx, |e, cx| e.conflict || e.dirty(cx)));

    set_buffer(&editor, cx, "image: save snapshot\n");
    editor.update_in(cx, |e, window, cx| {
        e.write(AfterSave::Stay, false, window, cx);
        assert!(e.busy());
        e.state.update(cx, |state, cx| {
            state.set_value("image: newer\n", window, cx)
        });
    });
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        b"\xef\xbb\xbfimage: save snapshot\r\n"
    );
    assert!(editor.read_with(cx, |e, cx| e.dirty(cx)));

    // Cancel keeps local edits. Discard reloads the last server-confirmed bytes.
    editor.update_in(cx, |e, window, cx| e.leave(AfterSave::Reload, window, cx));
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |e, cx| e.buffer(cx).to_string()),
        "image: newer\n"
    );
    editor.update_in(cx, |e, window, cx| e.leave(AfterSave::Reload, window, cx));
    cx.simulate_prompt_answer("Discard");
    wait(cx, |cx| !editor.read_with(cx, |e, _| e.busy()));
    assert_eq!(
        editor.read_with(cx, |e, cx| e.buffer(cx).to_string()),
        "image: save snapshot\n"
    );
    assert!(!editor.read_with(cx, |e, cx| e.dirty(cx)));
}

#[cfg(target_os = "macos")]
mod builtin_loopback;
