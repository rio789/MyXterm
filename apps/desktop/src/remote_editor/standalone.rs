//! Read-only comparison of two saved files on their originating SFTP connections.
use super::*;
use crate::files_panel::ComparisonFile;
use comparison::{ComparisonHost, comparison_headers, view_button};

struct LoadedPair {
    texts: [String; 2],
    comparison: Option<Comparison>,
}

#[derive(Debug)]
enum ReadProblem {
    Disconnected,
    Interrupted,
    Binary,
    Encoding,
    Engine(EditorError),
}

impl ReadProblem {
    fn label(&self, cx: &App) -> String {
        match self {
            Self::Disconnected => tr(
                cx,
                "remote-compare-disconnected",
                "The source SFTP connection is unavailable.",
            ),
            Self::Interrupted => tr(
                cx,
                "remote-compare-interrupted",
                "The file read was interrupted.",
            ),
            Self::Binary => tr(
                cx,
                "remote-compare-binary",
                "Binary files cannot be compared as text.",
            ),
            Self::Encoding => tr(
                cx,
                "remote-compare-encoding",
                "This comparison requires UTF-8 text.",
            ),
            Self::Engine(EditorError::TooLarge) => tr(
                cx,
                "remote-compare-too-large",
                "Each file must be 2 MiB or smaller.",
            ),
            Self::Engine(EditorError::UnsafePath) => tr(
                cx,
                "remote-compare-unsafe",
                "Comparison requires regular files. Symbolic links are not followed.",
            ),
            Self::Engine(EditorError::Conflict) => tr(
                cx,
                "remote-compare-changed",
                "The file changed while it was being read. Retry the comparison.",
            ),
            Self::Engine(EditorError::Unsupported) => tr(
                cx,
                "remote-compare-attributes",
                "The server did not provide the attributes needed to read this file safely.",
            ),
            Self::Engine(EditorError::Busy) => tr(
                cx,
                "remote-compare-busy",
                "The SFTP editor queue is full. Try again shortly.",
            ),
            Self::Engine(other) => other.to_string(),
        }
    }
}

pub(crate) struct RemoteComparison {
    files: [ComparisonFile; 2],
    hosts: String,
    environment: Option<String>,
    focus: FocusHandle,
    loading: bool,
    error: Option<(usize, ReadProblem)>,
    comparison: Option<ComparisonView>,
    buffers: Option<[Entity<EditorState>; 2]>,
    show_files: bool,
}

impl RemoteComparison {
    pub(crate) fn new(
        files: [ComparisonFile; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let [left, right] = &files;
        let hosts = if left.connection.entity_id() == right.connection.entity_id() {
            left.host.clone()
        } else {
            format!("{} ↔ {}", left.host, right.host)
        };
        let environment = files
            .iter()
            .filter_map(|file| file.environment.as_deref())
            .find(|env| jettyterm_sessions::is_prod_env(env))
            .map(str::to_owned)
            .or_else(|| left.environment.clone())
            .or_else(|| right.environment.clone());
        let mut view = Self {
            files,
            hosts,
            environment,
            focus: cx.focus_handle(),
            loading: false,
            error: None,
            comparison: None,
            buffers: None,
            show_files: false,
        };
        view.load(window, cx);
        view
    }

    pub(crate) fn title(&self, cx: &App) -> String {
        let [left, right] = self.files.each_ref().map(|file| {
            let path = file.path.as_str();
            crate::file_list::display_name(path.rsplit('/').next().unwrap_or(path)).into_owned()
        });
        format!(
            "{} · {left} ↔ {right}",
            tr(cx, "sftp-compare-files", "Compare files")
        )
    }

    pub(crate) fn host(&self) -> &str {
        &self.hosts
    }

    pub(crate) fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    pub(crate) fn labels(&self) -> [String; 2] {
        self.files.each_ref().map(ComparisonFile::label)
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.comparison = None;
        self.buffers = None;
        self.show_files = false;
        let [left, right] = self.files.each_ref().map(|file| file.live_connection(cx));
        let (Some(left), Some(right)) = (&left, &right) else {
            let side = usize::from(left.is_some());
            self.error = Some((side, ReadProblem::Disconnected));
            cx.notify();
            return;
        };
        let replies = std::array::from_fn(|index| {
            [left, right][index]
                .read(cx)
                .files()
                .expect("live SFTP connection checked above")
                .read_editor(self.files[index].path.clone())
        });
        self.loading = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking::unblock(move || {
                let [left, right] = replies;
                let read = |reply: std::sync::mpsc::Receiver<
                    Result<jettyterm_files::EditorFile, EditorError>,
                >| {
                    let file = reply
                        .recv()
                        .map_err(|_| ReadProblem::Interrupted)?
                        .map_err(ReadProblem::Engine)?;
                    Format::decode(&file.bytes)
                        .map(|(text, _)| text)
                        .map_err(|reason| {
                            if reason == Format::BINARY_FILE {
                                ReadProblem::Binary
                            } else {
                                ReadProblem::Encoding
                            }
                        })
                };
                let left = read(left).map_err(|err| (0, err))?;
                let right = read(right).map_err(|err| (1, err))?;
                let comparison = Comparison::new(left.clone(), right.clone());
                Ok::<_, (usize, ReadProblem)>(LoadedPair {
                    texts: [left, right],
                    comparison,
                })
            })
            .await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.loading = false;
                match result {
                    Ok(pair) => {
                        view.comparison = pair.comparison.map(ComparisonView::new);
                        view.show_files = view.comparison.is_none();
                        // Full, selectable snapshots remain available when a long line is clipped in the diff.
                        view.buffers = Some(pair.texts.map(|text| {
                            cx.new(|cx| {
                                let mut state = EditorState::new(window, cx)
                                    .line_number(true)
                                    .searchable(true)
                                    .soft_wrap(false);
                                state.set_value(text, window, cx);
                                state.set_readonly(true, cx);
                                state
                            })
                        }));
                    }
                    Err(err) => view.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_position(&self) -> Option<(Option<usize>, usize)> {
        self.comparison.as_ref().map(ComparisonView::test_position)
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_full_files(&self) -> Option<&[Entity<EditorState>; 2]> {
        self.buffers.as_ref()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_error(&self) -> Option<String> {
        self.error
            .as_ref()
            .map(|(side, err)| format!("{side}: {err:?}"))
    }
}

impl ComparisonHost for RemoteComparison {
    fn comparison(&self) -> Option<&ComparisonView> {
        self.comparison.as_ref()
    }

    fn comparison_mut(&mut self) -> Option<&mut ComparisonView> {
        self.comparison.as_mut()
    }
}

impl Focusable for RemoteComparison {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RemoteComparison {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sync_component_theme(window, cx);
        let labels = self.labels();
        let prod = self
            .environment()
            .is_some_and(jettyterm_sessions::is_prod_env);
        let mut view = div()
            .id("remote-standalone-comparison")
            .track_focus(&self.focus)
            .size_full()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .bg(c(color::TERMINAL))
            .text_color(c(color::TEXT))
            .text_sm()
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(c(color::BORDER))
                    .when(prod, |d| {
                        d.border_l_4()
                            .border_color(c(color::PROD))
                            .text_color(c(color::PROD_TEXT))
                    })
                    .child(format!(
                        "{}{} · {}",
                        if prod { "PROD · " } else { "" },
                        self.hosts,
                        tr(cx, "remote-compare-read-only", "Read-only comparison")
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .child(view_button(
                        "remote-compare-reload",
                        "Reload files",
                        !self.loading,
                        cx,
                        Self::load,
                    ))
                    .when(self.comparison.is_some(), |d| {
                        let (id, text) = if self.show_files {
                            ("remote-compare-show-diff", "Show differences")
                        } else {
                            ("remote-compare-show-files", "View full files")
                        };
                        d.child(view_button(id, text, true, cx, |view: &mut Self, _, cx| {
                            view.show_files = !view.show_files;
                            cx.notify();
                        }))
                    }),
            );

        if self.loading || self.error.is_some() || self.show_files {
            view = view.child(comparison_headers(labels.clone()));
        }

        if self.loading {
            return view.child(div().p_3().child(tr(
                cx,
                "remote-compare-loading",
                "Reading both remote files…",
            )));
        }
        if let Some((side, error)) = &self.error {
            let label = error.label(cx);
            return view.child(
                div()
                    .p_3()
                    .text_color(c(color::ERROR))
                    .child(format!("{} · {label}", labels[*side])),
            );
        }
        if !self.show_files
            && let Some(comparison) = &self.comparison
        {
            return view.child(comparison.render(13., labels, cx));
        }
        if self.comparison.is_none() && self.buffers.is_some() {
            view = view.child(div().px_3().py_1().child(tr(
                cx,
                "remote-diff-too-many-lines",
                "Comparison limit reached · showing the full files",
            )));
        }
        if let Some(buffers) = &self.buffers {
            view = view.child(div().flex().flex_1().min_h_0().overflow_hidden().children(
                buffers.iter().enumerate().map(|(index, buffer)| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .h_full()
                        .when(index == 1, |d| {
                            d.border_l_1().border_color(c(color::BORDER))
                        })
                        .child(
                            Editor::new(buffer)
                                .appearance(false)
                                .bordered(false)
                                .h(gpui::relative(1.))
                                .text_size(px(13.))
                                .readonly(true),
                        )
                }),
            ));
        }
        view
    }
}
