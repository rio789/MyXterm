//! Comparison and staged block merges for saved local or SFTP files.
use super::*;
use crate::files_panel::ComparisonFile;
use comparison::{ComparisonHost, comparison_headers, view_button};

#[derive(Clone)]
pub(crate) enum ComparisonSource {
    Local(std::path::PathBuf),
    Sftp(ComparisonFile),
}

type ReadReply = std::sync::mpsc::Receiver<Result<jettyterm_files::EditorFile, EditorError>>;

enum PendingRead {
    Local(std::path::PathBuf),
    Sftp(ReadReply),
}

type Worker = std::rc::Weak<jettyterm_files::Files>;

enum Revision {
    Local(local_file::LocalRevision),
    Sftp(EditorRevision),
}

struct Snapshot {
    text: String,
    format: Format,
    revision: Revision,
}

struct Draft {
    saved: Snapshot,
    text: String,
    worker: Option<Worker>,
}

impl Draft {
    fn dirty(&self) -> bool {
        self.text != self.saved.text
    }

    fn writable(&self) -> bool {
        self.saved.format.ending != Ending::Mixed
            && (cfg!(target_os = "macos") || matches!(self.saved.revision, Revision::Sftp(_)))
    }
}

enum WriteJob {
    Local(std::path::PathBuf, Vec<u8>, local_file::LocalRevision),
    Sftp(ReadReply),
}

impl WriteJob {
    fn finish(self) -> Result<Revision, ReadProblem> {
        match self {
            Self::Local(path, bytes, revision) => local_file::save(&path, &bytes, &revision)
                .map(Revision::Local)
                .map_err(ReadProblem::Engine),
            Self::Sftp(reply) => reply
                .recv()
                .map_err(|_| ReadProblem::Interrupted)?
                .map(|file| Revision::Sftp(file.revision))
                .map_err(ReadProblem::Engine),
        }
    }
}

impl ComparisonSource {
    fn host(&self, cx: &App) -> String {
        match self {
            Self::Local(_) => tr(cx, "sftp-find-local-source", "This computer"),
            Self::Sftp(file) => crate::file_list::display_name(&file.host).into_owned(),
        }
    }

    pub(crate) fn label(&self, cx: &App) -> String {
        match self {
            Self::Local(path) => format!(
                "{} · {}",
                self.host(cx),
                crate::file_list::display_name(&path.to_string_lossy())
            ),
            Self::Sftp(file) => file.label(),
        }
    }

    fn name(&self) -> String {
        let name = match self {
            Self::Local(path) => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy(),
            Self::Sftp(file) => file.path.rsplit('/').next().unwrap_or(&file.path).into(),
        };
        crate::file_list::display_name(&name).into_owned()
    }

    pub(crate) fn environment(&self) -> Option<&str> {
        match self {
            Self::Local(_) => None,
            Self::Sftp(file) => file.environment.as_deref(),
        }
    }

    fn worker(&self, cx: &App) -> Option<Worker> {
        match self {
            Self::Local(_) => None,
            Self::Sftp(file) => file.live_connection(cx)?.read(cx).sftp_worker(),
        }
    }

    fn start_write(&self, draft: &Draft, cx: &App) -> Result<WriteJob, ReadProblem> {
        let bytes = draft.saved.format.encode(&draft.text);
        match (self, &draft.saved.revision) {
            (Self::Local(path), Revision::Local(revision)) => {
                Ok(WriteJob::Local(path.clone(), bytes, revision.clone()))
            }
            (Self::Sftp(file), Revision::Sftp(revision)) => {
                let worker = self.worker(cx).ok_or(ReadProblem::Disconnected)?;
                if !draft
                    .worker
                    .as_ref()
                    .is_some_and(|saved| saved.ptr_eq(&worker))
                {
                    return Err(ReadProblem::Disconnected);
                }
                let worker = worker.upgrade().ok_or(ReadProblem::Disconnected)?;
                Ok(WriteJob::Sftp(worker.save_folder_copy(
                    file.path.clone(),
                    bytes,
                    revision.clone(),
                )))
            }
            _ => Err(ReadProblem::Engine(EditorError::Conflict)),
        }
    }

    fn start(&self, cx: &App) -> Result<PendingRead, ReadProblem> {
        match self {
            Self::Local(path) => Ok(PendingRead::Local(path.clone())),
            Self::Sftp(file) => {
                let connection = file.live_connection(cx).ok_or(ReadProblem::Disconnected)?;
                Ok(PendingRead::Sftp(
                    connection
                        .read(cx)
                        .files()
                        .ok_or(ReadProblem::Disconnected)?
                        .read_editor(file.path.clone()),
                ))
            }
        }
    }
}

impl PendingRead {
    fn read(self) -> Result<Snapshot, ReadProblem> {
        let (bytes, revision) = match self {
            Self::Local(path) => {
                local_file::read(&path).map(|(bytes, revision)| (bytes, Revision::Local(revision)))
            }
            Self::Sftp(reply) => reply
                .recv()
                .map_err(|_| ReadProblem::Interrupted)?
                .map(|file| (file.bytes, Revision::Sftp(file.revision))),
        }
        .map_err(ReadProblem::Engine)?;
        let (text, format) = Format::decode(&bytes).map_err(|reason| {
            if reason == Format::BINARY_FILE {
                ReadProblem::Binary
            } else {
                ReadProblem::Encoding
            }
        })?;
        Ok(Snapshot {
            text,
            format,
            revision,
        })
    }
}

struct LoadedPair {
    snapshots: [Snapshot; 2],
    comparison: Option<Comparison>,
}

enum MergeNotice {
    Limit,
    Saved(usize),
    Failed(usize, ReadProblem),
}

const UNDO_LIMIT: usize = 16;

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
            Self::Engine(other) => tr(
                cx,
                "remote-compare-read-failed",
                "Could not read the file. It may have moved or become unavailable. $detail",
            )
            .replace(
                "$detail",
                &crate::file_list::display_name(&other.to_string()),
            ),
        }
    }
}

pub(crate) struct RemoteComparison {
    files: [ComparisonSource; 2],
    environment: Option<String>,
    focus: FocusHandle,
    loading: bool,
    error: Option<(usize, ReadProblem)>,
    comparison: Option<ComparisonView>,
    buffers: Option<[Entity<EditorState>; 2]>,
    show_files: bool,
    drafts: Option<[Draft; 2]>,
    undo: Vec<(usize, String)>,
    working: bool,
    generation: u64,
    notice: Option<MergeNotice>,
}

impl RemoteComparison {
    pub(crate) fn new(
        files: [ComparisonSource; 2],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let environment = files
            .iter()
            .filter_map(ComparisonSource::environment)
            .find(|env| jettyterm_sessions::is_prod_env(env))
            .or_else(|| files.iter().find_map(ComparisonSource::environment))
            .map(str::to_owned);
        let mut view = Self {
            files,
            environment,
            focus: cx.focus_handle(),
            loading: false,
            error: None,
            comparison: None,
            buffers: None,
            show_files: false,
            drafts: None,
            undo: Vec::new(),
            working: false,
            generation: 0,
            notice: None,
        };
        view.load(window, cx);
        view
    }

    pub(crate) fn title(&self, cx: &App) -> String {
        let [left, right] = self.files.each_ref().map(ComparisonSource::name);
        format!(
            "{} · {left} ↔ {right}",
            tr(cx, "sftp-compare-files", "Compare files")
        )
    }

    pub(crate) fn host(&self, cx: &App) -> String {
        let [left, right] = &self.files;
        match (left, right) {
            (ComparisonSource::Sftp(a), ComparisonSource::Sftp(b))
                if a.connection.entity_id() == b.connection.entity_id() =>
            {
                left.host(cx)
            }
            _ => format!("{} ↔ {}", left.host(cx), right.host(cx)),
        }
    }

    pub(crate) fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    pub(crate) fn labels(&self, cx: &App) -> [String; 2] {
        self.files.each_ref().map(|file| file.label(cx))
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working || self.loading {
            return;
        }
        if self.dirty() {
            let prompt = window.prompt(
                PromptLevel::Warning,
                &tr(
                    cx,
                    "remote-merge-discard-reload",
                    "Discard both drafts and reload files?",
                ),
                Some(&self.labels(cx).join("\n")),
                &[
                    PromptButton::cancel(tr(cx, "remote-goto-cancel", "Cancel")),
                    PromptButton::new(tr(cx, "remote-discard", "Discard")),
                ],
                cx,
            );
            self.working = true;
            cx.notify();
            cx.spawn_in(window, async move |this, cx| {
                let confirmed = prompt.await.ok() == Some(1);
                let _ = this.update_in(cx, |view, window, cx| {
                    view.working = false;
                    if confirmed {
                        view.load_confirmed(window, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        self.load_confirmed(window, cx);
    }

    fn load_confirmed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        self.notice = None;
        self.drafts = None;
        self.undo.clear();
        let workers = self.files.each_ref().map(|file| file.worker(cx));
        let filter = self.comparison.take().map(|view| view.filter());
        self.buffers = None;
        self.show_files = false;
        let [left, right] = self.files.each_ref().map(|file| file.start(cx));
        let (left, right) = match (left, right) {
            (Ok(left), Ok(right)) => (left, right),
            (Err(err), _) => {
                self.error = Some((0, err));
                cx.notify();
                return;
            }
            (_, Err(err)) => {
                self.error = Some((1, err));
                cx.notify();
                return;
            }
        };
        self.loading = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking::unblock(move || {
                let left = left.read().map_err(|err| (0, err))?;
                let right = right.read().map_err(|err| (1, err))?;
                let comparison = Comparison::new(left.text.clone(), right.text.clone());
                Ok::<_, (usize, ReadProblem)>(LoadedPair {
                    snapshots: [left, right],
                    comparison,
                })
            })
            .await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.loading = false;
                match result {
                    Ok(pair) => {
                        view.comparison = pair.comparison.map(|diff| {
                            let mut comparison = ComparisonView::new(diff);
                            if let Some(filter) = filter {
                                comparison.set_filter(filter);
                            }
                            comparison
                        });
                        view.show_files = view.comparison.is_none();
                        // Full, selectable snapshots remain available when a long line is clipped in the diff.
                        view.buffers = Some(pair.snapshots.each_ref().map(|snapshot| {
                            let text = snapshot.text.clone();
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
                        let mut workers = workers.into_iter();
                        view.drafts = Some(pair.snapshots.map(|saved| Draft {
                            text: saved.text.clone(),
                            saved,
                            worker: workers.next().flatten(),
                        }));
                    }
                    Err(err) => view.error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn swap_sides(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let Some(buffers) = &mut self.buffers else {
            return;
        };
        self.files.swap(0, 1);
        buffers.swap(0, 1);
        if let Some(drafts) = &mut self.drafts {
            drafts.swap(0, 1);
        }
        for (side, _) in &mut self.undo {
            *side = 1 - *side;
        }
        if let Some(MergeNotice::Saved(side) | MergeNotice::Failed(side, _)) = &mut self.notice {
            *side = 1 - *side;
        }
        self.generation += 1;
        if let Some(comparison) = &mut self.comparison {
            comparison.swap_sides();
        }
        cx.notify();
    }

    pub(crate) fn busy(&self) -> bool {
        self.working
    }

    pub(crate) fn dirty(&self) -> bool {
        self.drafts
            .as_ref()
            .is_some_and(|sides| sides.iter().any(Draft::dirty))
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    fn recompute(
        &mut self,
        target: usize,
        text: String,
        block: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(drafts), Some(_)) = (&self.drafts, &self.comparison) else {
            return;
        };
        if self.working
            || drafts[target].saved.format.encode(&text).len() > jettyterm_files::EDITOR_MAX_BYTES
        {
            if !self.working {
                self.notice = Some(MergeNotice::Limit);
                cx.notify();
            }
            return;
        }
        let mut texts = drafts.each_ref().map(|side| side.text.clone());
        texts[target] = text.clone();
        self.working = true;
        self.notice = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking::unblock(move || {
                let [left, right] = texts;
                Comparison::new(left, right)
            })
            .await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.working = false;
                if let (Some(diff), Some(drafts), Some(buffers)) =
                    (result, &mut view.drafts, &view.buffers)
                {
                    let old = std::mem::replace(&mut drafts[target].text, text.clone());
                    if block.is_some() {
                        if view.undo.len() == UNDO_LIMIT {
                            view.undo.remove(0);
                        }
                        view.undo.push((target, old));
                    } else {
                        view.undo.pop();
                    }
                    let mut comparison = ComparisonView::new(diff);
                    comparison.select_nearest(block.unwrap_or(0));
                    if let Some(previous) = &view.comparison {
                        comparison.set_filter(previous.filter());
                    }
                    view.comparison = Some(comparison);
                    buffers[target].update(cx, |editor, cx| editor.set_value(text, window, cx));
                    view.generation += 1;
                } else {
                    view.notice = Some(MergeNotice::Limit);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn undo_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((side, text)) = self.undo.last().cloned() {
            self.recompute(side, text, None, window, cx);
        }
    }

    fn confirm_save(&mut self, target: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.working
            || !self
                .drafts
                .as_ref()
                .is_some_and(|sides| sides[target].writable() && sides[target].dirty())
        {
            return;
        }
        let source = &self.files[target];
        let prod = source
            .environment()
            .is_some_and(jettyterm_sessions::is_prod_env)
            || matches!(source, ComparisonSource::Sftp(file)
                if file.live_connection(cx).is_some_and(|conn| conn.read(cx).is_prod()));
        let label = format!("{}{}", if prod { "PROD · " } else { "" }, source.label(cx));
        let prompt = window.prompt(
            PromptLevel::Warning,
            &tr(cx, "remote-merge-confirm", "Save the draft to this file?"),
            Some(&label),
            &[
                PromptButton::cancel(tr(cx, "remote-goto-cancel", "Cancel")),
                PromptButton::new(tr(cx, "remote-save", "Save")),
            ],
            cx,
        );
        self.working = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let confirmed = prompt.await.ok() == Some(1);
            let job = this
                .update_in(cx, |view, _, cx| {
                    if confirmed {
                        view.drafts
                            .as_ref()
                            .map(|drafts| view.files[target].start_write(&drafts[target], cx))
                    } else {
                        view.working = false;
                        cx.notify();
                        None
                    }
                })
                .ok()
                .flatten();
            let Some(job) = job else { return };
            let result = match job {
                Ok(job) => blocking::unblock(move || job.finish()).await,
                Err(error) => Err(error),
            };
            let _ = this.update_in(cx, |view, _, cx| {
                view.working = false;
                match result {
                    Ok(revision) => {
                        if let Some(drafts) = &mut view.drafts {
                            let draft = &mut drafts[target];
                            draft.saved.revision = revision;
                            draft.saved.text.clone_from(&draft.text);
                        }
                        view.notice = Some(MergeNotice::Saved(target));
                        view.generation += 1;
                    }
                    Err(error) => view.notice = Some(MergeNotice::Failed(target, error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn notice(&self, cx: &App) -> Option<String> {
        let notice = match self.notice.as_ref()? {
            MergeNotice::Limit => tr(
                cx,
                "remote-merge-limit",
                "This merge exceeds the text comparison limits. The drafts are unchanged.",
            ),
            MergeNotice::Saved(side) => format!(
                "{} · {}",
                self.files[*side].label(cx),
                tr(cx, "remote-merge-saved", "Draft saved")
            ),
            MergeNotice::Failed(side, error) => {
                let reason = match error {
                    ReadProblem::Engine(EditorError::Conflict) => tr(
                        cx,
                        "remote-merge-conflict",
                        "The file changed outside this comparison. Your draft was kept.",
                    ),
                    ReadProblem::Engine(EditorError::UnsafePath | EditorError::Unsupported) => tr(
                        cx,
                        "remote-merge-unsafe",
                        "The destination cannot be replaced safely. Your draft was kept.",
                    ),
                    ReadProblem::Engine(_) | ReadProblem::Interrupted => tr(
                        cx,
                        "remote-merge-unconfirmed",
                        "Save was not confirmed. Your draft was kept. Check the destination before trying again.",
                    ),
                    _ => error.label(cx),
                };
                format!("{} · {reason}", self.files[*side].label(cx))
            }
        };
        Some(notice)
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_position(&self) -> Option<(Option<usize>, usize)> {
        self.comparison.as_ref().map(ComparisonView::test_position)
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_overview_viewport(&self) -> Option<std::ops::Range<f32>> {
        self.comparison.as_ref()?.test_overview_viewport()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_full_files(&self) -> Option<&[Entity<EditorState>; 2]> {
        self.buffers.as_ref()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_merge_conflict(&self) -> bool {
        matches!(
            self.notice,
            Some(MergeNotice::Failed(
                _,
                ReadProblem::Engine(EditorError::Conflict)
            ))
        )
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_error(&self) -> Option<String> {
        self.error
            .as_ref()
            .map(|(side, err)| format!("{side}: {err:?}"))
    }
}

impl ComparisonHost for RemoteComparison {
    const SHOW_OVERVIEW: bool = true;

    fn comparison(&self) -> Option<&ComparisonView> {
        self.comparison.as_ref()
    }

    fn comparison_mut(&mut self) -> Option<&mut ComparisonView> {
        self.comparison.as_mut()
    }
    fn merge_targets(&self) -> [bool; 2] {
        self.drafts
            .as_ref()
            .map_or([false; 2], |drafts| drafts.each_ref().map(Draft::writable))
    }

    fn merge_enabled(&self) -> bool {
        !self.working
    }

    fn merge_block(
        &mut self,
        block: usize,
        target: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.working
            && self.merge_targets()[target]
            && let Some(text) = self
                .comparison
                .as_ref()
                .and_then(|view| view.merge_text(block, target))
        {
            self.recompute(target, text, Some(block), window, cx);
        }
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
        let labels = self.labels(cx);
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
                        self.host(cx),
                        if self.dirty() {
                            tr(cx, "remote-merge-unsaved", "Unsaved merge drafts")
                        } else {
                            tr(cx, "remote-merge-title", "File comparison")
                        }
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .child(view_button(
                        "remote-compare-reload",
                        "Reload files",
                        !self.loading && !self.working,
                        cx,
                        Self::load,
                    ))
                    .child(view_button(
                        "remote-compare-swap",
                        "Swap sides",
                        self.buffers.is_some() && !self.working,
                        cx,
                        Self::swap_sides,
                    ))
                    .when(!self.undo.is_empty(), |d| {
                        d.child(view_button(
                            "remote-merge-undo",
                            "Undo merge",
                            !self.working,
                            cx,
                            Self::undo_merge,
                        ))
                    })
                    .children(
                        self.drafts
                            .iter()
                            .flat_map(|drafts| drafts.iter().enumerate())
                            .filter(|(_, draft)| draft.dirty())
                            .map(|(side, _)| {
                                let (id, label) = if side == 0 {
                                    ("remote-merge-save-left", "Save left draft")
                                } else {
                                    ("remote-merge-save-right", "Save right draft")
                                };
                                view_button(
                                    id,
                                    label,
                                    !self.working,
                                    cx,
                                    move |view: &mut Self, window, cx| {
                                        view.confirm_save(side, window, cx)
                                    },
                                )
                            }),
                    )
                    .when(self.comparison.is_some(), |d| {
                        let (id, text) = if self.show_files {
                            ("remote-compare-show-diff", "Back to comparison")
                        } else {
                            ("remote-compare-show-files", "View full files")
                        };
                        d.child(view_button(
                            id,
                            text,
                            !self.working,
                            cx,
                            |view: &mut Self, _, cx| {
                                view.show_files = !view.show_files;
                                cx.notify();
                            },
                        ))
                    }),
            );

        if self.working {
            view = view.child(div().px_3().child(tr(
                cx,
                "remote-merge-working",
                "Merge operation in progress…",
            )));
        }
        if let Some(notice) = self.notice(cx) {
            view = view.child(div().px_3().child(notice));
        }
        if self.comparison.is_some()
            && self
                .drafts
                .as_ref()
                .is_some_and(|sides| sides.iter().any(|side| !side.writable()))
        {
            view = view.child(div().px_3().child(tr(cx, "remote-merge-unsupported", "Merge is unavailable for targets with mixed line endings or unsupported local saves.")));
        }

        if self.loading || self.error.is_some() || self.show_files {
            view = view.child(comparison_headers(labels.clone()));
        }

        if self.loading {
            return view.child(div().p_3().child(tr(
                cx,
                "remote-compare-loading",
                "Reading both files…",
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
            return view
                .child(div().px_2().child(comparison.filter_buttons(cx)))
                .child(comparison.render(13., labels, cx));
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

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[gpui::test]
    fn local_merge_save_preserves_bom_and_crlf_and_refuses_stale_revision(
        cx: &mut gpui::TestAppContext,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().canonicalize().unwrap().join("target.txt");
        std::fs::write(&path, b"\xef\xbb\xbfone\r\ntwo\r\n").unwrap();
        let source = ComparisonSource::Local(path.clone());
        let saved = PendingRead::Local(path.clone()).read().unwrap();
        let mut draft = Draft {
            saved,
            text: "one\nupdated\n".into(),
            worker: None,
        };
        assert!(draft.writable());
        let write = cx.update(|cx| source.start_write(&draft, cx)).unwrap();
        draft.saved.revision = write.finish().unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"\xef\xbb\xbfone\r\nupdated\r\n"
        );
        draft.saved.text.clone_from(&draft.text);
        draft.text = "another draft\n".into();
        std::fs::write(&path, b"external edit").unwrap();
        let write = cx.update(|cx| source.start_write(&draft, cx)).unwrap();
        assert!(matches!(
            write.finish(),
            Err(ReadProblem::Engine(EditorError::Conflict))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), b"external edit");
        assert!(draft.dirty());
    }
}
