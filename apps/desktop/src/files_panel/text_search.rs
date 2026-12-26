//! EDIT-101. Search results stay bound to the Files panel and the directory chosen in its menu.
use super::*;
use crate::i18n::text;
use gpui::{Focusable, UniformListScrollHandle, uniform_list};
use gpui_component::input::{Input, InputEvent, InputState};
use jettyterm_files::{
    TextSearchCancel, TextSearchEvent, TextSearchJob, TextSearchMatch, TextSearchQuery,
    TextSearchSummary,
};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

enum Status {
    Idle,
    Running,
    Cancelled,
    Disconnected,
    Finished(TextSearchSummary),
    Failed(String),
}

pub(crate) struct FolderSearch {
    root: String,
    local: bool,
    pattern: Entity<InputState>,
    filename: Entity<InputState>,
    regex: bool,
    results: Vec<TextSearchMatch>,
    scroll: UniformListScrollHandle,
    task: Option<Task<()>>,
    cancel: Option<TextSearchCancel>,
    status: Status,
}

pub(crate) trait SearchHost: Sized + 'static {
    fn folder_search(&self) -> &Option<FolderSearch>;
    fn folder_search_mut(&mut self) -> &mut Option<FolderSearch>;
    fn search_job(&self, root: &str, query: TextSearchQuery, cx: &App) -> Option<TextSearchJob>;
    fn search_result(&mut self, hit: TextSearchMatch, window: &mut Window, cx: &mut Context<Self>);
    fn search_closed(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

impl FolderSearch {
    pub(crate) fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.pattern.focus_handle(cx)
    }

    fn stop(&mut self, status: Status) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.task = None;
        self.status = status;
    }

    pub(crate) fn render<H: SearchHost>(
        &self,
        ready: bool,
        source: &str,
        cx: &mut Context<H>,
    ) -> impl IntoElement {
        let running = matches!(self.status, Status::Running);
        let status = match &self.status {
            Status::Idle => text(
                cx,
                "sftp-find-idle",
                "Enter text to search this folder and its subfolders.",
            ),
            Status::Running => text(cx, "sftp-find-running", "Searching…"),
            Status::Cancelled => text(
                cx,
                "sftp-find-cancelled",
                "Search cancelled. Showing results found so far.",
            ),
            Status::Disconnected => text(
                cx,
                "sftp-find-disconnected",
                "Connection lost. Reconnect and search again.",
            ),
            Status::Finished(summary) if summary.truncated => text(
                cx,
                "sftp-find-limited",
                "Results are incomplete because a limit was reached or a folder could not be read.",
            ),
            Status::Finished(summary) if summary.files_skipped > 0 => {
                text(cx, "sftp-find-skipped", "Skipped %count% files.")
                    .replace("%count%", &summary.files_skipped.to_string())
            }
            Status::Finished(_) if self.results.is_empty() => {
                text(cx, "sftp-find-empty", "No matching lines.")
            }
            Status::Finished(_) => text(cx, "sftp-find-done", "Search complete."),
            Status::Failed(error) => text(cx, "sftp-find-error", "Search failed: %error%")
                .replace("%error%", &safe_label(error)),
        };
        let count = text(cx, "sftp-find-count", "Matching lines: %count%")
            .replace("%count%", &self.results.len().to_string());
        let location = format!("{} · {}", safe_label(source), safe_label(&self.root));
        let has_pattern = !self.pattern.read(cx).value().is_empty();
        div()
            .debug_selector(|| "sftp-find-panel".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .on_key_down(cx.listener(|panel, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    close(panel, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(text(
                        cx,
                        "sftp-find-title",
                        "Find in folder",
                    )))
                    .child(
                        div()
                            .text_color(c(color::TEXT_SECONDARY))
                            .text_ellipsis()
                            .child(location),
                    )
                    .child(
                        div()
                            .debug_selector(|| "sftp-find-query".into())
                            .child(Input::new(&self.pattern).disabled(running)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "sftp-find-filename".into())
                            .child(Input::new(&self.filename).disabled(running)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(action(
                                "sftp-find-regex",
                                "Regex",
                                !running,
                                self.regex,
                                cx,
                                |p, _, cx| {
                                    if let Some(search) = p.folder_search_mut() {
                                        search.regex = !search.regex;
                                        cx.notify();
                                    }
                                },
                            ))
                            .child(action(
                                "sftp-find-start",
                                "Search",
                                ready && !running && has_pattern,
                                false,
                                cx,
                                |p, _, cx| start(p, cx),
                            ))
                            .when(running, |d| {
                                d.child(action(
                                    "sftp-find-stop",
                                    "Cancel search",
                                    true,
                                    false,
                                    cx,
                                    |p, _, cx| {
                                        if let Some(search) = p.folder_search_mut() {
                                            search.stop(Status::Cancelled);
                                            cx.notify();
                                        }
                                    },
                                ))
                            })
                            .child(action("sftp-find-close", "Close", true, false, cx, close)),
                    )
                    .child(div().text_color(c(color::TEXT_SECONDARY)).child(status))
                    .when(!matches!(self.status, Status::Idle), |d| {
                        d.child(div().text_color(c(color::TEXT_SECONDARY)).child(count))
                    }),
            )
            .child(
                div().flex_1().min_h_0().overflow_hidden().child(
                    uniform_list(
                        "sftp-find-results",
                        self.results.len(),
                        cx.processor(move |panel, range: std::ops::Range<usize>, _, cx| {
                            let Some(search) = panel.folder_search() else {
                                return Vec::new();
                            };
                            range.map(|index| search.row(index, ready, cx)).collect()
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .size_full(),
                ),
            )
    }

    fn row<H: SearchHost>(
        &self,
        index: usize,
        ready: bool,
        cx: &Context<H>,
    ) -> impl IntoElement + use<H> {
        let hit = &self.results[index];
        let path = if self.local {
            std::path::Path::new(&hit.dir)
                .strip_prefix(&self.root)
                .unwrap_or_else(|_| std::path::Path::new(&hit.dir))
                .join(&hit.name)
                .to_string_lossy()
                .into_owned()
        } else {
            let dir = hit
                .dir
                .strip_prefix(&self.root)
                .filter(|rest| rest.is_empty() || rest.starts_with('/') || self.root.ends_with('/'))
                .unwrap_or(&hit.dir);
            if dir.trim_matches('/').is_empty() {
                hit.name.clone()
            } else {
                format!("{}/{}", dir.trim_matches('/'), hit.name)
            }
        };
        let heading = safe_label(&path);
        div()
            .id(("sftp-find-result", index))
            .debug_selector(move || format!("sftp-find-result-{index}"))
            .w_full()
            .h(px(54.))
            .border_b_1()
            .border_color(c(color::BORDER))
            .gap_1()
            .px_2()
            .flex()
            .flex_col()
            .justify_center()
            .min_w_0()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(icon("file", 14., color::TEXT_SECONDARY))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(heading),
                    )
                    .child(
                        div()
                            .flex_none()
                            .rounded(px(4.))
                            .px_1()
                            .bg(c(color::ACCENT).opacity(0.12))
                            .text_color(c(color::ACCENT))
                            .text_size(px(11.))
                            .font_family(theme::MONO_FONT)
                            .child(format!("L{}", hit.line)),
                    ),
            )
            .child(
                div()
                    .pl(px(22.))
                    .text_color(c(color::TEXT_SECONDARY))
                    .font_family(theme::MONO_FONT)
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(safe_label(&hit.preview)),
            )
            .when(ready, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |host, _, window, cx| {
                        if let Some(hit) = host
                            .folder_search()
                            .as_ref()
                            .and_then(|search| search.results.get(index))
                            .cloned()
                        {
                            host.search_result(hit, window, cx);
                        }
                    }))
            })
    }
}

impl FilesPanel {
    pub(super) fn open_text_search(
        &mut self,
        root: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        FolderSearch::open(self, root, false, window, cx);
    }

    pub(super) fn interrupt_text_search(&mut self) {
        if let Some(search) = &mut self.text_search
            && matches!(search.status, Status::Running)
        {
            search.stop(Status::Disconnected);
        }
    }
}

impl SearchHost for FilesPanel {
    fn folder_search(&self) -> &Option<FolderSearch> {
        &self.text_search
    }
    fn folder_search_mut(&mut self) -> &mut Option<FolderSearch> {
        &mut self.text_search
    }
    fn search_job(&self, root: &str, query: TextSearchQuery, cx: &App) -> Option<TextSearchJob> {
        Some(self.editor_files(cx)?.search_text(root.into(), query))
    }
    fn search_result(&mut self, hit: TextSearchMatch, _: &mut Window, cx: &mut Context<Self>) {
        if self.editor_files(cx).is_some() {
            cx.emit(FilesEvent::OpenSearchHit {
                dir: hit.dir,
                name: hit.name,
                line: hit.line,
            });
        }
    }
    fn search_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.list_focus, cx);
    }
}

impl FolderSearch {
    pub(crate) fn open<H: SearchHost>(
        host: &mut H,
        root: String,
        local: bool,
        window: &mut Window,
        cx: &mut Context<H>,
    ) {
        if let Some(search) = host.folder_search_mut() {
            search.stop(Status::Cancelled);
        }
        let hint = text(cx, "sftp-find-pattern", "Search text");
        let pattern = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let hint = text(
            cx,
            "sftp-find-filter",
            "Filename contains or matches * / ? (optional)",
        );
        let filename = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        for input in [&pattern, &filename] {
            cx.subscribe_in(input, window, |panel, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::PressEnter { .. } => start(panel, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            })
            .detach();
        }
        pattern.focus_handle(cx).focus(window, cx);
        *host.folder_search_mut() = Some(FolderSearch {
            root,
            local,
            pattern,
            filename,
            regex: false,
            results: Vec::new(),
            scroll: UniformListScrollHandle::new(),
            task: None,
            cancel: None,
            status: Status::Idle,
        });
        cx.notify();
    }
}

fn close<H: SearchHost>(host: &mut H, window: &mut Window, cx: &mut Context<H>) {
    if let Some(mut search) = host.folder_search_mut().take() {
        search.stop(Status::Cancelled);
    }
    host.search_closed(window, cx);
    cx.notify();
}

fn start<H: SearchHost>(host: &mut H, cx: &mut Context<H>) {
    let Some(search) = host.folder_search().as_ref() else {
        return;
    };
    let pattern = search.pattern.read(cx).value();
    if matches!(search.status, Status::Running) || pattern.is_empty() {
        return;
    }
    let Some(mut job) = host.search_job(
        &search.root,
        TextSearchQuery {
            text: pattern.to_string(),
            regex: search.regex,
            filename: search.filename.read(cx).value().to_string(),
        },
        cx,
    ) else {
        return;
    };
    let cancel = job.cancel_handle();
    let task = cx.spawn(async move |this, cx| {
        loop {
            let (next_job, matches, done) = blocking::unblock(move || {
                let until = Instant::now() + Duration::from_millis(80);
                let mut matches = Vec::new();
                let mut done = None;
                while matches.len() < 32 {
                    match job.recv_timeout(until.saturating_duration_since(Instant::now())) {
                        Ok(TextSearchEvent::Match(hit)) => matches.push(hit),
                        Ok(TextSearchEvent::Finished(result)) => {
                            done = Some(result);
                            break;
                        }
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => {
                            done = Some(Err("Search worker disconnected".into()));
                            break;
                        }
                    }
                }
                (job, matches, done)
            })
            .await;
            job = next_job;
            if matches.is_empty() && done.is_none() {
                continue;
            }
            let terminal = done.is_some();
            if this
                .update(cx, |panel, cx| {
                    if let Some(search) = panel.folder_search_mut() {
                        search.results.extend(matches);
                        if let Some(done) = done {
                            search.cancel = None;
                            search.status = match done {
                                Ok(summary) if summary.cancelled => Status::Cancelled,
                                Ok(summary) => Status::Finished(summary),
                                Err(err) => Status::Failed(err),
                            };
                        }
                        cx.notify();
                    }
                })
                .is_err()
                || terminal
            {
                break;
            }
        }
    });
    let search = host
        .folder_search_mut()
        .as_mut()
        .expect("search exists during its action");
    search.results.clear();
    search.scroll = UniformListScrollHandle::new();
    search.status = Status::Running;
    search.cancel = Some(cancel);
    search.task = Some(task);
    cx.notify();
}

fn action<H: SearchHost>(
    key: &'static str,
    fallback: &'static str,
    enabled: bool,
    selected: bool,
    cx: &Context<H>,
    callback: impl Fn(&mut H, &mut Window, &mut Context<H>) + 'static,
) -> impl IntoElement {
    div()
        .id(key)
        .debug_selector(move || key.into())
        .px_2()
        .py_1()
        .rounded_sm()
        .border_1()
        .border_color(c(color::BORDER))
        .when(selected, |d| d.bg(c(color::SELECTED)))
        .when(!enabled, |d| d.text_color(c(color::TEXT_TERTIARY)))
        .child(text(cx, key, fallback))
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |panel, _, window, cx| callback(panel, window, cx)))
        })
}

fn safe_label(value: &str) -> String {
    value
        .chars()
        .take(512)
        .map(|ch| match ch {
            '\t' => ' ',
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '�',
            ch if ch.is_control() => '�',
            ch => ch,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote_editor::integration_tests::{LocalSftp, wait};
    use gpui::{AppContext, TestAppContext, VisualTestContext};
    use std::{path::Path, sync::Arc};

    #[test]
    fn diagnostic_and_path_labels_cannot_embed_control_characters() {
        assert_eq!(safe_label("a\tb\nc\u{202e}d"), "a b�c�d");
        assert_eq!(safe_label(&"中".repeat(900)).chars().count(), 512);
    }

    #[gpui::test]
    fn folder_search_menu_streams_filtered_hits_and_opens_bound_path(cx: &mut TestAppContext) {
        let Some(program) = [
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/lib/ssh/sftp-server",
        ]
        .iter()
        .map(Path::new)
        .find(|path| path.is_file()) else {
            return;
        };
        cx.executor().allow_parking();
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let nested = root.join("conf.d");
        std::fs::create_dir(&nested).unwrap();
        let bytes = b"mode: off\nlisten: 8080\n";
        std::fs::write(nested.join("app.yaml"), bytes).unwrap();
        std::fs::write(nested.join("ignore.ini"), bytes).unwrap();
        std::fs::write(nested.join("binary.yaml"), b"listen: 8080\n\0").unwrap();

        type Opened = (String, String, usize);
        let opened = Rc::new(std::cell::RefCell::new(None::<Opened>));
        let (panel, cx) = cx.add_window_view(|_, cx| {
            crate::remote_editor::init(cx);
            crate::i18n::install_initial_language(Language::English, cx);
            let target = SshTarget::default();
            let provider = Arc::new(LocalSftp {
                program: program.into(),
                root: root.clone(),
            });
            let conn = cx.new(|cx| FileConn::new(&target, None, None, cx));
            conn.update(cx, |conn, cx| conn.attach_test_channels(provider, cx));
            FilesPanel::new(
                conn,
                &target,
                Some(root.display().to_string()),
                Default::default(),
                None,
                cx,
            )
        });
        panel.update(cx, |_, cx| {
            let entity = cx.entity();
            let opened = opened.clone();
            cx.subscribe(&entity, move |_, _, event: &FilesEvent, _| {
                if let FilesEvent::OpenSearchHit { dir, name, line } = event {
                    *opened.borrow_mut() = Some((dir.clone(), name.clone(), *line));
                }
            })
            .detach();
        });
        cx.simulate_resize(gpui::size(px(480.), px(620.)));
        wait(cx, |cx| {
            panel.read_with(cx, |p, _| {
                p.conn == Conn::Ready && !p.loading && p.list.path == root.to_string_lossy()
            })
        });
        let bounds = cx.debug_bounds("files-list-area").unwrap();
        // Use the blank area below the only folder row.
        let at = point(
            bounds.center().x,
            bounds.origin.y + bounds.size.height - px(12.),
        );
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        let click = |cx: &mut VisualTestContext, id: &'static str| {
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            cx.simulate_click(bounds.center(), Modifiers::none());
            cx.run_until_parked();
        };
        assert!(cx.debug_bounds("sftp-menu-home").is_none());
        click(cx, "sftp-find-menu");
        assert!(cx.debug_bounds("sftp-find-panel").is_some());
        cx.simulate_input("listen: 8[0-9]+");
        click(cx, "sftp-find-filename");
        cx.simulate_input(".yaml");
        click(cx, "sftp-find-regex");
        click(cx, "sftp-find-start");
        wait(cx, |cx| {
            panel.read_with(cx, |p, _| {
                p.text_search
                    .as_ref()
                    .is_some_and(|s| !matches!(s.status, Status::Running))
            })
        });
        panel.read_with(cx, |p, _| {
            let search = p.text_search.as_ref().unwrap();
            assert!(matches!(search.status, Status::Finished(_)));
            assert_eq!(search.results.len(), 1);
            assert_eq!(search.results[0].preview.trim(), "listen: 8080");
        });
        click(cx, "sftp-find-result-0");
        assert_eq!(
            *opened.borrow(),
            Some((nested.display().to_string(), "app.yaml".into(), 2))
        );
        assert_eq!(std::fs::read(nested.join("app.yaml")).unwrap(), bytes);
        click(cx, "sftp-find-close");
        assert!(cx.debug_bounds("files-list-area").is_some());
        let folder = cx.debug_bounds("file-row-1").unwrap().center();
        cx.simulate_mouse_down(folder, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(folder, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        click(cx, "sftp-menu-home");
        panel.read_with(cx, |p, _| {
            assert_eq!(p.start_dir.as_deref(), nested.to_str());
        });
        let folder = cx.debug_bounds("file-row-1").unwrap().center();
        cx.simulate_mouse_down(folder, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(folder, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        click(cx, "sftp-find-menu");
        panel.read_with(cx, |p, _| {
            assert_eq!(
                p.text_search.as_ref().unwrap().root,
                nested.to_string_lossy()
            );
        });
        cx.simulate_input("[");
        click(cx, "sftp-find-regex");
        click(cx, "sftp-find-start");
        wait(cx, |cx| {
            panel.read_with(cx, |p, _| {
                matches!(p.text_search.as_ref().unwrap().status, Status::Failed(_))
            })
        });
        panel.read_with(cx, |p, _| {
            assert!(p.text_search.as_ref().unwrap().results.is_empty())
        });
    }
}
