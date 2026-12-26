//! EDIT-001. One retained editor buffer bound to the originating Files panel and path.
use crate::files_panel::FilesPanel;
use crate::i18n::text as tr;
use crate::theme::{c, color};
use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyBinding,
    PromptButton, PromptLevel, Render, Styled, Window, div, px,
};
use gpui_component::input::{
    Editor, EditorState, Position, RangeDecoration, RangeDecorationCollection, Redo, Replace, Rope,
    RopeExt, Search, Undo,
};
use jettyterm_files::{EditorError, EditorRevision, join_remote};

mod comparison;
pub(crate) mod folder_copy;
mod local_file;
mod regex_search;
pub(crate) mod standalone;
use comparison::{Comparison, ComparisonView, view_button as button};

gpui::actions!(remote_editor, [SaveRemote]);

pub(crate) struct CloseApproved;
pub(crate) struct CloseCancelled;

#[derive(Clone, Copy, PartialEq, Eq)]
enum AfterSave {
    Stay,
    Reload,
    Close,
}

#[derive(Clone, Copy)]
enum Read {
    Buffer,
    Review,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    Lf,
    Crlf,
    Cr,
    Mixed,
}

impl Ending {
    fn label(self, cx: &App) -> String {
        match self {
            Self::Lf => "LF".into(),
            Self::Crlf => "CRLF".into(),
            Self::Cr => "CR".into(),
            Self::Mixed => tr(cx, "editor-status-mixed", "Mixed"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Format {
    bom: bool,
    ending: Ending,
}

impl Format {
    const UNSUPPORTED_ENCODING: &str = "Unsupported text encoding";
    const BINARY_FILE: &str = "Binary file";

    fn decode(bytes: &[u8]) -> Result<(String, Self), &'static str> {
        let raw = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let text = std::str::from_utf8(raw).map_err(|_| Self::UNSUPPORTED_ENCODING)?;
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n' | '\u{c}'))
        {
            return Err(Self::BINARY_FILE);
        }
        let crlf = text.matches("\r\n").count();
        let lf = text.bytes().filter(|&b| b == b'\n').count() - crlf;
        let cr = text.bytes().filter(|&b| b == b'\r').count() - crlf;
        let ending = match (crlf > 0, lf > 0, cr > 0) {
            (true, false, false) => Ending::Crlf,
            (false, false, true) => Ending::Cr,
            (false, _, false) => Ending::Lf,
            _ => Ending::Mixed,
        };
        Ok((
            text.replace("\r\n", "\n").replace('\r', "\n"),
            Self {
                bom: raw.len() != bytes.len(),
                ending,
            },
        ))
    }

    fn encode(self, text: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        if self.bom {
            bytes.extend_from_slice(b"\xef\xbb\xbf");
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        match self.ending {
            Ending::Crlf => bytes.extend_from_slice(normalized.replace('\n', "\r\n").as_bytes()),
            Ending::Cr => bytes.extend_from_slice(normalized.replace('\n', "\r").as_bytes()),
            _ => bytes.extend_from_slice(normalized.as_bytes()),
        }
        bytes
    }
}

/// Keep application messages independent of the active UI language until rendering.
#[derive(Default)]
enum EditorStatus {
    #[default]
    Empty,
    Disconnected,
    Reading,
    ReadInterrupted,
    Mixed,
    LocalReadOnly,
    Ready,
    ReviewFormatChanged,
    ReviewLimit,
    ReviewReady,
    Saving,
    SavedWithNewerEdits,
    Saved,
    ConflictRetained,
    SaveUnconfirmed,
    RegexTooLarge,
    RegexNoMatch,
    FileError(EditorError),
    DecodeError(&'static str),
    Diagnostic(String),
}

impl EditorStatus {
    fn text(&self, cx: &App, local: bool) -> String {
        if local {
            let key = match self {
                Self::Reading => Some(("editor-local-reading", "Reading local file…")),
                Self::ReviewFormatChanged => Some((
                    "editor-local-review-format",
                    "Encoding or line endings changed. Reload before editing.",
                )),
                Self::ReviewReady => Some((
                    "editor-local-review-ready",
                    "Compare the saved file with your unsaved edits",
                )),
                Self::ConflictRetained | Self::FileError(EditorError::Conflict) => Some((
                    "editor-local-conflict-retained",
                    "File changed on disk. Your edits are retained.",
                )),
                Self::FileError(EditorError::Unsupported) => Some((
                    "editor-local-unsupported",
                    "This file cannot be safely replaced.",
                )),
                Self::DecodeError(Format::UNSUPPORTED_ENCODING) => Some((
                    "editor-status-unsupported-encoding",
                    Format::UNSUPPORTED_ENCODING,
                )),
                Self::DecodeError(Format::BINARY_FILE) => {
                    Some(("editor-status-binary-file", Format::BINARY_FILE))
                }
                _ => None,
            };
            if let Some((key, fallback)) = key {
                return tr(cx, key, fallback);
            }
        }
        match self {
            Self::Empty => String::new(),
            Self::Disconnected => tr(
                cx,
                "editor-status-disconnected",
                "Disconnected · reconnect the source SSH session and retry",
            ),
            Self::Reading => tr(cx, "remote-reading", "Reading remote file…"),
            Self::ReadInterrupted => tr(
                cx,
                "editor-status-read-interrupted",
                "The read was interrupted. Retry after reconnecting.",
            ),
            Self::Mixed => tr(
                cx,
                "editor-status-mixed-read-only",
                "Mixed line endings · read only",
            ),
            Self::LocalReadOnly => tr(
                cx,
                "editor-local-read-only",
                "Local file · read only on this platform",
            ),
            Self::Ready => tr(cx, "editor-status-ready", "Ready"),
            Self::ReviewFormatChanged => tr(
                cx,
                "remote-diff-format-changed",
                "Remote encoding or line endings changed · reload before editing",
            ),
            Self::ReviewLimit => tr(
                cx,
                "remote-diff-too-many-lines",
                "Comparison limit reached · showing the full files",
            ),
            Self::ReviewReady => tr(
                cx,
                "remote-diff-ready",
                "Compare the reviewed remote version with your unsaved edits",
            ),
            Self::Saving => tr(cx, "editor-status-saving", "Saving…"),
            Self::SavedWithNewerEdits => tr(
                cx,
                "editor-status-saved-with-newer-edits",
                "Saved · newer edits are unsaved",
            ),
            Self::Saved => tr(cx, "editor-status-saved", "Saved"),
            Self::ConflictRetained => tr(
                cx,
                "remote-conflict-retained",
                "Remote file changed · your edits are retained",
            ),
            Self::SaveUnconfirmed => tr(
                cx,
                "editor-status-save-unconfirmed",
                "Save not confirmed · your edits are retained",
            ),
            Self::RegexTooLarge => tr(
                cx,
                "remote-regex-too-large",
                "Replacement exceeds the 2 MiB editor limit",
            ),
            Self::RegexNoMatch => tr(cx, "remote-regex-no-match", "No matches"),
            Self::FileError(error) => match error {
                EditorError::Conflict => tr(
                    cx,
                    "editor-status-error-conflict",
                    "The remote file changed. Reload before saving.",
                ),
                EditorError::TooLarge => tr(
                    cx,
                    "editor-status-error-too-large",
                    "The editor limit is 2 MiB.",
                ),
                EditorError::UnsafePath => tr(
                    cx,
                    "editor-status-error-unsafe-path",
                    "Editing requires a regular file, not a link or special file.",
                ),
                EditorError::Unsupported => tr(
                    cx,
                    "editor-status-error-unsupported",
                    "Editing requires SFTP with full file attributes and atomic replacement.",
                ),
                EditorError::Busy => tr(
                    cx,
                    "editor-status-error-busy",
                    "The editor queue is full. Retry shortly.",
                ),
                EditorError::Verification => tr(
                    cx,
                    "editor-status-error-verification",
                    "File contents or permissions could not be verified.",
                ),
                EditorError::Remote(reason) => reason.clone(),
            },
            Self::DecodeError(reason) => format!(
                "{} · {}",
                match *reason {
                    Format::UNSUPPORTED_ENCODING => tr(
                        cx,
                        "editor-status-unsupported-encoding",
                        Format::UNSUPPORTED_ENCODING,
                    ),
                    Format::BINARY_FILE => tr(cx, "editor-status-binary-file", Format::BINARY_FILE),
                    other => other.to_owned(),
                },
                tr(cx, "editor-status-open-with-hint", "use Open With in Files")
            ),
            Self::Diagnostic(reason) => reason.clone(),
        }
    }
}

#[derive(Clone)]
enum Revision {
    Remote(EditorRevision),
    Local(local_file::LocalRevision),
}

pub(crate) struct RemoteEditor {
    panel: Option<Entity<FilesPanel>>,
    state: Entity<EditorState>,
    review: Entity<EditorState>,
    brackets: RangeDecorationCollection,
    dir: String,
    name: String,
    path: String,
    language: &'static str,
    format: Option<Format>,
    saved: Rope,
    revision: Option<Revision>,
    reviewed: Option<Revision>,
    show_review: bool,
    comparison: Option<ComparisonView>,
    conflict: bool,
    busy: bool,
    reading_buffer: bool,
    prompting: bool,
    status: EditorStatus,
    wrap: bool,
    font_size: f32,
    line: Option<Entity<gpui_component::input::InputState>>,
    pending_line: Option<usize>,
    reveal_offset: Option<usize>,
    regex: Option<regex_search::RegexSearch>,
}

impl EventEmitter<CloseApproved> for RemoteEditor {}
impl EventEmitter<CloseCancelled> for RemoteEditor {}

pub(crate) fn init(cx: &mut App) {
    gpui_component::init(cx);
    register_config_grammars();
    cx.bind_keys([KeyBinding::new(
        if cfg!(target_os = "macos") {
            "cmd-s"
        } else {
            "ctrl-s"
        },
        SaveRemote,
        Some("RemoteEditor"),
    )]);
}

fn register_config_grammars() {
    use gpui_component::highlighter::{GrammarConfig, LanguageRegistry};
    for (key, name, grammar, highlights) in [
        (
            "dockerfile",
            "Dockerfile",
            tree_sitter_dockerfile_updated::language(),
            include_str!("remote_editor/dockerfile.scm"),
        ),
        (
            "nginx",
            "Nginx",
            tree_sitter_nginx::LANGUAGE.into(),
            include_str!("remote_editor/nginx.scm"),
        ),
        (
            "ini",
            "INI",
            tree_sitter_ini::LANGUAGE.into(),
            include_str!("remote_editor/ini.scm"),
        ),
        (
            "dotenv",
            "Dotenv",
            tree_sitter_dotenv::LANGUAGE.into(),
            include_str!("remote_editor/dotenv.scm"),
        ),
    ] {
        LanguageRegistry::singleton().register(
            key,
            &GrammarConfig::new(name, grammar, vec![], highlights, "", ""),
        );
    }
}

impl RemoteEditor {
    pub(crate) fn new(
        panel: Entity<FilesPanel>,
        dir: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path = join_remote(&dir, &name).expect("validated SFTP path");
        Self::open(Some(panel), dir, name, path, window, cx)
    }

    pub(crate) fn new_local(
        dir: String,
        name: String,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::open(None, dir, name, path, window, cx)
    }

    fn open(
        panel: Option<Entity<FilesPanel>>,
        dir: String,
        name: String,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if !cx.has_global::<gpui_component::Theme>() {
            init(cx);
        }
        let language = language(&dir, &name);
        let buffer = |cx: &mut Context<EditorState>| {
            EditorState::new(window, cx)
                .language(language)
                .line_number(true)
                .folding(true)
                .searchable(true)
                .replaceable(true)
                .soft_wrap(false)
        };
        let mut buffer = buffer;
        let state = cx.new(&mut buffer);
        let review = cx.new(buffer);
        let brackets = state.update(cx, |state, cx| {
            state.create_range_decorations_collection(Vec::new(), cx)
        });
        cx.observe(&state, |editor, state, cx| {
            let state = state.read(cx);
            let ranges: Vec<_> = bracket_pair(state.text(), state.cursor())
                .into_iter()
                .flatten()
                .map(|index| index..index + 1)
                .collect();
            if editor.brackets.get_ranges(cx) != ranges {
                editor
                    .brackets
                    .set(ranges.into_iter().map(RangeDecoration::new).collect(), cx);
            }
            cx.notify();
        })
        .detach();
        let mut editor = Self {
            panel,
            state,
            review,
            brackets,
            dir,
            name,
            path,
            language,
            format: None,
            saved: Rope::default(),
            revision: None,
            reviewed: None,
            show_review: false,
            comparison: None,
            conflict: false,
            busy: false,
            reading_buffer: false,
            prompting: false,
            status: EditorStatus::default(),
            wrap: false,
            font_size: 13.,
            line: None,
            pending_line: None,
            reveal_offset: None,
            regex: None,
        };
        editor.read(Read::Buffer, window, cx);
        editor
    }

    pub(crate) fn panel(&self) -> Option<&Entity<FilesPanel>> {
        self.panel.as_ref()
    }

    pub(crate) fn source_label(&self, cx: &App) -> String {
        self.panel().map_or_else(
            || tr(cx, "sftp-find-local-source", "This computer"),
            |panel| panel.read(cx).host_label().to_owned(),
        )
    }
    pub(crate) fn path(&self) -> &str {
        &self.path
    }
    pub(crate) fn title(&self, _cx: &App) -> String {
        self.name.clone()
    }
    pub(crate) fn dirty(&self, cx: &App) -> bool {
        self.revision.is_some() && self.state.read(cx).text() != &self.saved
    }
    pub(super) fn buffer(&self, cx: &App) -> Rope {
        self.state.read(cx).text().clone()
    }
    pub(crate) fn busy(&self) -> bool {
        self.busy || self.prompting
    }

    #[cfg(test)]
    pub(crate) fn test_input(&self) -> &Entity<EditorState> {
        &self.state
    }

    pub(crate) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(AfterSave::Close, window, cx);
    }

    fn leave(&mut self, after: AfterSave, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            if after == AfterSave::Close {
                cx.emit(CloseCancelled);
            }
        } else if !self.dirty(cx) {
            self.continue_after(after, window, cx);
        } else {
            let conflict_reload = self.conflict && after == AfterSave::Reload;
            let message = if conflict_reload && self.panel.is_some() {
                tr(
                    cx,
                    "remote-conflict-reload-confirm",
                    "Discard local edits and reload from remote?",
                )
            } else if conflict_reload {
                tr(
                    cx,
                    "editor-local-reload-confirm",
                    "Discard unsaved edits and reload the file from disk?",
                )
            } else {
                tr(cx, "remote-unsaved", "Unsaved changes")
            };
            let mut answers = vec![PromptButton::cancel(tr(cx, "remote-goto-cancel", "Cancel"))];
            if !conflict_reload {
                answers.push(PromptButton::new(tr(cx, "remote-save", "Save")));
            }
            answers.push(PromptButton::new(tr(cx, "remote-discard", "Discard")));
            let prompt = window.prompt(
                PromptLevel::Warning,
                &message,
                Some(&self.identity(cx)),
                &answers,
                cx,
            );
            self.prompting = true;
            cx.spawn_in(window, async move |this, cx| {
                let choice = prompt.await.ok();
                let _ = this.update_in(cx, |editor, window, cx| {
                    editor.prompting = false;
                    match (conflict_reload, choice) {
                        (false, Some(1)) => editor.save(after, false, window, cx),
                        (true, Some(1)) | (false, Some(2)) => {
                            editor.continue_after(after, window, cx);
                        }
                        _ => editor.cancel_close(after, cx),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn continue_after(&mut self, after: AfterSave, window: &mut Window, cx: &mut Context<Self>) {
        match after {
            AfterSave::Stay => {}
            AfterSave::Reload => self.read(Read::Buffer, window, cx),
            AfterSave::Close => cx.emit(CloseApproved),
        }
    }

    fn cancel_close(&self, after: AfterSave, cx: &mut Context<Self>) {
        if after == AfterSave::Close {
            cx.emit(CloseCancelled);
        }
    }

    fn identity(&self, cx: &App) -> String {
        let prefix = if self.prod(cx) { "PROD · " } else { "" };
        format!("{prefix}{} · {}", self.source_label(cx), self.path)
    }

    fn review_label(&self, cx: &App) -> String {
        if self.panel.is_some() {
            tr(cx, "remote-server-version", "Remote version")
        } else {
            tr(cx, "editor-local-saved-version", "Saved version")
        }
    }

    fn local_read_only(&self) -> bool {
        self.panel.is_none() && !cfg!(target_os = "macos")
    }

    fn prod(&self, cx: &App) -> bool {
        self.panel()
            .and_then(|panel| panel.read(cx).environment())
            .is_some_and(|env| jettyterm_sessions::is_prod_env(env))
    }

    fn read(&mut self, purpose: Read, window: &mut Window, cx: &mut Context<Self>) {
        let reply = if let Some(panel) = self.panel() {
            let Some(files) = panel.read(cx).editor_files(cx) else {
                self.status = EditorStatus::Disconnected;
                cx.notify();
                return;
            };
            Some(files.read_editor(self.path.clone()))
        } else {
            None
        };
        let path = self.path.clone();
        let local = matches!(purpose, Read::Review).then(|| self.buffer(cx));
        if local.is_some() {
            self.reviewed = None;
            self.comparison = None;
            self.show_review = false;
            self.line = None;
            self.regex = None;
        }
        self.reading_buffer = true;
        self.state
            .update(cx, |state, cx| state.set_readonly(true, cx));
        self.busy = true;
        self.status = EditorStatus::Reading;
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking::unblock(move || {
                let (bytes, revision) = if let Some(reply) = reply {
                    let file = reply
                        .recv()
                        .map_err(|_| EditorStatus::ReadInterrupted)?
                        .map_err(EditorStatus::FileError)?;
                    (file.bytes, Revision::Remote(file.revision))
                } else {
                    let (bytes, revision) = local_file::read(std::path::Path::new(&path))
                        .map_err(EditorStatus::FileError)?;
                    (bytes, Revision::Local(revision))
                };
                let (text, format) = Format::decode(&bytes).map_err(EditorStatus::DecodeError)?;
                let comparison =
                    local.and_then(|rope| Comparison::new(rope.to_string(), text.clone()));
                Ok::<_, EditorStatus>((text, format, revision, comparison))
            })
            .await;
            let _ = this.update_in(cx, |editor, window, cx| {
                editor.busy = false;
                editor.reading_buffer = false;
                match result {
                    Ok(loaded) => editor.loaded(purpose, loaded, window, cx),
                    Err(reason) => editor.status = reason,
                }
                let readonly = editor.local_read_only()
                    || editor.format.is_none_or(|f| f.ending == Ending::Mixed);
                editor
                    .state
                    .update(cx, |state, cx| state.set_readonly(readonly, cx));
                if editor.revision.is_some()
                    && let Some(line) = editor.pending_line.take()
                {
                    editor.jump_to_line(line, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn loaded(
        &mut self,
        purpose: Read,
        loaded: (String, Format, Revision, Option<Comparison>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, format, revision, comparison) = loaded;
        match purpose {
            Read::Buffer => {
                self.saved = Rope::from(text.as_str());
                self.format = Some(format);
                self.revision = Some(revision);
                self.reviewed = None;
                self.show_review = false;
                self.comparison = None;
                self.conflict = false;
                self.state
                    .update(cx, |state, cx| state.set_value(text, window, cx));
                self.status = if format.ending == Ending::Mixed {
                    EditorStatus::Mixed
                } else if self.local_read_only() {
                    EditorStatus::LocalReadOnly
                } else {
                    EditorStatus::Ready
                };
            }
            Read::Review => {
                self.review
                    .update(cx, |state, cx| state.set_value(text, window, cx));
                self.reviewed = (Some(format) == self.format).then_some(revision);
                self.show_review = true;
                self.comparison = comparison.map(ComparisonView::new);
                self.status = if self.reviewed.is_none() {
                    EditorStatus::ReviewFormatChanged
                } else if self.comparison.is_none() {
                    EditorStatus::ReviewLimit
                } else {
                    EditorStatus::ReviewReady
                };
            }
        }
    }

    fn save(
        &mut self,
        after: AfterSave,
        overwrite: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy() || self.conflict && !overwrite {
            self.cancel_close(after, cx);
            return;
        }
        if !self.dirty(cx) {
            self.continue_after(after, window, cx);
            return;
        }
        if overwrite || self.prod(cx) {
            let message = if overwrite {
                tr(
                    cx,
                    if self.panel.is_some() {
                        "remote-confirm-overwrite"
                    } else {
                        "editor-local-confirm-overwrite"
                    },
                    "Overwrite the reviewed file version?",
                )
            } else {
                tr(cx, "remote-confirm-prod", "Save changes to production?")
            };
            let answers = [
                PromptButton::cancel(tr(cx, "remote-goto-cancel", "Cancel")),
                PromptButton::new(tr(cx, "remote-save", "Save")),
            ];
            let prompt = window.prompt(
                PromptLevel::Warning,
                &message,
                Some(&self.identity(cx)),
                &answers,
                cx,
            );
            self.prompting = true;
            cx.spawn_in(window, async move |this, cx| {
                let choice = prompt.await.ok();
                let _ = this.update_in(cx, |editor, window, cx| {
                    editor.prompting = false;
                    if choice == Some(1) {
                        editor.write(after, overwrite, window, cx);
                    } else {
                        editor.cancel_close(after, cx);
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.write(after, overwrite, window, cx);
        }
    }

    fn write(
        &mut self,
        after: AfterSave,
        overwrite: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let expected = if overwrite {
            &self.reviewed
        } else {
            &self.revision
        };
        let (Some(expected), Some(format)) = (expected.clone(), self.format) else {
            self.cancel_close(after, cx);
            return;
        };
        let snapshot = self.buffer(cx);
        let bytes = format.encode(&snapshot.to_string());
        let path = self.path.clone();
        let (reply, local_save) = match expected {
            Revision::Remote(expected) => {
                let Some(files) = self.panel().and_then(|p| p.read(cx).editor_files(cx)) else {
                    self.status = EditorStatus::Disconnected;
                    self.cancel_close(after, cx);
                    cx.notify();
                    return;
                };
                (Some(files.save_editor(path, bytes, expected)), None)
            }
            Revision::Local(expected) => (None, Some((path, bytes, expected))),
        };
        self.busy = true;
        self.status = EditorStatus::Saving;
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking::unblock(move || {
                if let Some(reply) = reply {
                    reply
                        .recv()
                        .map(|result| result.map(|file| Revision::Remote(file.revision)))
                } else {
                    let (path, bytes, expected) = local_save.expect("local save payload");
                    Ok(
                        local_file::save(std::path::Path::new(&path), &bytes, &expected)
                            .map(Revision::Local),
                    )
                }
            })
            .await;
            let _ = this.update_in(cx, |editor, window, cx| {
                editor.busy = false;
                match result {
                    Ok(Ok(revision)) => {
                        editor.revision = Some(revision);
                        editor.saved = snapshot;
                        editor.conflict = false;
                        editor.show_review = false;
                        editor.comparison = None;
                        editor.reviewed = None;
                        if let Some(panel) = editor.panel() {
                            panel.update(cx, |panel, cx| panel.refresh_after_save(&editor.dir, cx));
                        }
                        if editor.dirty(cx) {
                            editor.status = EditorStatus::SavedWithNewerEdits;
                            editor.cancel_close(after, cx);
                        } else {
                            editor.status = EditorStatus::Saved;
                            editor.continue_after(after, window, cx);
                        }
                    }
                    Ok(Err(e)) => {
                        if e == EditorError::Conflict {
                            editor.conflict = true;
                            editor.reviewed = None;
                            editor.show_review = false;
                            editor.comparison = None;
                            editor.status = EditorStatus::ConflictRetained;
                        } else {
                            editor.status = EditorStatus::FileError(e);
                        }
                        editor.cancel_close(after, cx);
                    }
                    Err(_) => {
                        editor.status = EditorStatus::SaveUnconfirmed;
                        editor.cancel_close(after, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn jump_to_line(&mut self, line: usize, cx: &mut Context<Self>) {
        if line == 0 {
            return;
        }
        if self.revision.is_none() || self.reading_buffer {
            self.pending_line = Some(line);
            return;
        }
        // Show the current buffer in full-files view while keeping the reviewed revision.
        self.comparison = None;
        self.line = None;
        self.reveal_offset = Some(self.state.update(cx, |state, cx| {
            let row = (line - 1).min(state.text().lines_len().saturating_sub(1));
            let row = row.min(u32::MAX as usize);
            state.unfold_at(Position::new(row as u32, 0), cx);
            let offset = state.text().line_start_offset(row);
            // Moving the caret must not steal focus when an asynchronous read completes.
            state.set_selected_range(offset..offset, cx);
            offset
        }));
        cx.notify();
    }

    fn go_to_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::input::{InputEvent, InputState};
        let label = tr(cx, "remote-line-number", "Line number");
        let line = cx.new(|cx| InputState::new(window, cx).placeholder(label));
        cx.subscribe_in(
            &line,
            window,
            |editor, line, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event
                    && let Ok(number) = line.read(cx).value().trim().parse::<usize>()
                    && number > 0
                {
                    editor.jump_to_line(number, cx);
                    editor.focus_handle(cx).focus(window, cx);
                }
            },
        )
        .detach();
        line.update(cx, |line, cx| line.focus(window, cx));
        self.line = Some(line);
        cx.notify();
    }

    fn action(&self, action: impl gpui::Action, window: &mut Window, cx: &mut Context<Self>) {
        self.state.focus_handle(cx).focus(window, cx);
        window.dispatch_action(Box::new(action), cx);
    }
}

impl Focusable for RemoteEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.focus_handle(cx)
    }
}

pub(crate) fn sync_component_theme(window: &mut Window, cx: &mut App) {
    let dark = crate::theme::theme().is_dark();
    if gpui_component::Theme::global(cx).is_dark() != dark {
        use gpui_component::{Theme, ThemeMode};
        Theme::change(
            if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            Some(window),
            cx,
        );
    }
}

impl Render for RemoteEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(offset) = self.reveal_offset.take() {
            // A freshly loaded buffer may still have the empty viewport's scroll limits.
            let state = self.state.downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = state.update(cx, |state, cx| {
                    if state.selected_range() == (offset..offset) {
                        state.set_selected_range(offset..offset, cx);
                    }
                });
            });
        }
        sync_component_theme(window, cx);
        let ready = self.revision.is_some();
        let can_edit = !self.local_read_only()
            && ready
            && self.comparison.is_none()
            && self.format.is_some_and(|f| f.ending != Ending::Mixed);
        let idle = !self.busy();
        let dirty = self.dirty(cx);
        let prod = self.prod(cx);
        div()
            .id("remote-editor")
            .key_context("RemoteEditor TextInput")
            .on_action(cx.listener(|editor, _: &SaveRemote, window, cx| {
                editor.save(AfterSave::Stay, false, window, cx)
            }))
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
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
                    .child(self.identity(cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .child(button(
                        "remote-save",
                        "Save",
                        idle && dirty && !self.conflict,
                        cx,
                        |e, w, cx| e.save(AfterSave::Stay, false, w, cx),
                    ))
                    .child(button(
                        if self.conflict && self.panel.is_some() {
                            "remote-conflict-reload"
                        } else {
                            "remote-reload"
                        },
                        if self.conflict && self.panel.is_some() {
                            "Reload remote"
                        } else {
                            "Reload"
                        },
                        idle,
                        cx,
                        |e, w, cx| e.leave(AfterSave::Reload, w, cx),
                    ))
                    .when(self.panel.is_some(), |d| {
                        d.child(button(
                            "remote-open-external",
                            "Open externally",
                            idle && !dirty,
                            cx,
                            |e, _, cx| {
                                if let Some(panel) = e.panel() {
                                    panel.update(cx, |p, cx| {
                                        p.edit_external_default(&e.dir, &e.name, cx)
                                    });
                                }
                            },
                        ))
                    })
                    .child(button(
                        "remote-undo",
                        "Undo",
                        can_edit && idle,
                        cx,
                        |e, w, cx| e.action(Undo, w, cx),
                    ))
                    .child(button(
                        "remote-redo",
                        "Redo",
                        can_edit && idle,
                        cx,
                        |e, w, cx| e.action(Redo, w, cx),
                    ))
                    .child(button(
                        "remote-find",
                        "Find",
                        ready && self.comparison.is_none(),
                        cx,
                        |e, w, cx| e.action(Search, w, cx),
                    ))
                    .child(button(
                        "remote-replace",
                        "Replace",
                        can_edit && idle,
                        cx,
                        |e, w, cx| e.action(Replace, w, cx),
                    ))
                    .child(button(
                        "remote-regex",
                        "Regex",
                        ready && self.comparison.is_none(),
                        cx,
                        |e, w, cx| e.toggle_regex(w, cx),
                    ))
                    .child(button(
                        "remote-goto",
                        "Go to line",
                        ready && self.comparison.is_none(),
                        cx,
                        |e, w, cx| e.go_to_line(w, cx),
                    ))
                    .child(button(
                        if self.wrap {
                            "remote-wrap-on"
                        } else {
                            "remote-wrap-off"
                        },
                        if self.wrap { "Wrap on" } else { "Wrap off" },
                        ready,
                        cx,
                        |e, w, cx| {
                            e.wrap = !e.wrap;
                            for state in [&e.state, &e.review] {
                                state.update(cx, |s, cx| s.set_soft_wrap(e.wrap, w, cx));
                            }
                            cx.notify();
                        },
                    ))
                    .child(button(
                        "remote-font-smaller",
                        "A−",
                        self.font_size > 9.,
                        cx,
                        |e, _, cx| {
                            e.font_size -= 1.;
                            cx.notify();
                        },
                    ))
                    .child(button(
                        "remote-font-larger",
                        "A+",
                        self.font_size < 30.,
                        cx,
                        |e, _, cx| {
                            e.font_size += 1.;
                            cx.notify();
                        },
                    )),
            )
            .children(
                self.regex
                    .as_ref()
                    .map(|search| search.render(can_edit && idle, cx)),
            )
            .when_some(self.line.clone(), |d, line| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .child(gpui_component::input::Input::new(&line))
                        .child(button(
                            "remote-goto-cancel",
                            "Cancel",
                            true,
                            cx,
                            |e, window, cx| {
                                e.line = None;
                                e.focus_handle(cx).focus(window, cx);
                                cx.notify();
                            },
                        )),
                )
            })
            .when(self.conflict, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .text_color(c(color::WARN))
                        .child(tr(
                            cx,
                            if self.panel.is_some() {
                                "remote-conflict"
                            } else {
                                "editor-local-conflict"
                            },
                            "File changed on disk",
                        ))
                        .child(button(
                            if self.panel.is_some() {
                                "remote-review"
                            } else {
                                "editor-local-review"
                            },
                            "Compare with saved file",
                            idle,
                            cx,
                            |e, w, cx| e.read(Read::Review, w, cx),
                        ))
                        .when(self.comparison.is_some(), |d| {
                            d.child(button(
                                "remote-diff-full-files",
                                "Edit and view full files",
                                idle,
                                cx,
                                |editor, window, cx| {
                                    editor.comparison = None;
                                    cx.defer_in(window, |editor, window, cx| {
                                        editor.focus_handle(cx).focus(window, cx);
                                    });
                                    cx.notify();
                                },
                            ))
                        })
                        .child(button(
                            "remote-overwrite",
                            "Overwrite reviewed version",
                            idle && self.reviewed.is_some(),
                            cx,
                            |e, w, cx| e.save(AfterSave::Stay, true, w, cx),
                        )),
                )
            })
            .child(if let Some(comparison) = &self.comparison {
                comparison
                    .render(
                        self.font_size,
                        [
                            tr(cx, "remote-local-version", "Your edits"),
                            self.review_label(cx),
                        ],
                        cx,
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex_col()
                            .when(self.show_review, |d| {
                                d.child(div().px_3().child(tr(
                                    cx,
                                    "remote-local-version",
                                    "Your edits",
                                )))
                            })
                            .child(
                                Editor::new(&self.state)
                                    .appearance(false)
                                    .bordered(false)
                                    .h(gpui::relative(1.))
                                    .text_size(px(self.font_size))
                                    .readonly(!can_edit || self.reading_buffer),
                            ),
                    )
                    .when(self.show_review, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .border_l_1()
                                .border_color(c(color::BORDER))
                                .child(div().px_3().child(self.review_label(cx)))
                                .child(
                                    Editor::new(&self.review)
                                        .appearance(false)
                                        .bordered(false)
                                        .h(gpui::relative(1.))
                                        .text_size(px(self.font_size))
                                        .readonly(true),
                                ),
                        )
                    })
                    .into_any_element()
            })
            .child(
                div()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(c(color::BORDER))
                    .text_color(c(if prod {
                        color::PROD_TEXT
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .child(editor_status_line(
                        &self.status,
                        self.state.read(cx).cursor_position(),
                        self.format,
                        self.language,
                        dirty,
                        prod,
                        self.panel.is_none(),
                        cx,
                    )),
            )
    }
}

fn editor_status_line(
    status: &EditorStatus,
    cursor: Position,
    format: Option<Format>,
    language: &str,
    dirty: bool,
    prod: bool,
    local: bool,
    cx: &App,
) -> String {
    let format = format.map_or_else(String::new, |format| {
        format!(
            " · UTF-8{} · {}",
            if format.bom { " BOM" } else { "" },
            format.ending.label(cx)
        )
    });
    let unsaved = if dirty {
        format!(" · {}", tr(cx, "editor-status-unsaved", "Unsaved"))
    } else {
        String::new()
    };
    let line = tr(cx, "editor-status-line", "Ln");
    let column = tr(cx, "editor-status-column", "Col");
    format!(
        "{}{}{unsaved} · {line} {}, {column} {}{format} · {language}",
        if prod { "PROD · " } else { "" },
        status.text(cx, local),
        cursor.line + 1,
        cursor.character + 1,
    )
}

/// Scan at most 64 KiB around the caret for an ASCII bracket. The bound keeps
/// cursor movement responsive in large, malformed buffers.
fn bracket_pair(text: &Rope, cursor: usize) -> Option<[usize; 2]> {
    const LIMIT: usize = 64 * 1024;
    const OPEN: &[u8] = b"([{";
    const CLOSE: &[u8] = b")]}";
    for pos in [Some(cursor), cursor.checked_sub(1)].into_iter().flatten() {
        if pos >= text.len() {
            continue;
        }
        let start = text.byte(pos);
        let (starts, ends, forward) = if OPEN.contains(&start) {
            (OPEN, CLOSE, true)
        } else if CLOSE.contains(&start) {
            (CLOSE, OPEN, false)
        } else {
            continue;
        };
        let mut stack = vec![starts.iter().position(|&b| b == start)?];
        let mut bytes = text.bytes_at(if forward { pos + 1 } else { pos });
        for distance in 1..=LIMIT {
            let (byte, match_pos) = if forward {
                (bytes.next(), pos + distance)
            } else {
                (bytes.prev(), pos.saturating_sub(distance))
            };
            let Some(byte) = byte else { break };
            if let Some(kind) = starts.iter().position(|&b| b == byte) {
                stack.push(kind);
            } else if let Some(kind) = ends.iter().position(|&b| b == byte) {
                if stack.pop() != Some(kind) {
                    break;
                }
                if stack.is_empty() {
                    return Some([pos, match_pos]);
                }
            }
        }
    }
    None
}

fn language(dir: &str, name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    if name == ".env" || name.starts_with(".env.") || name.ends_with(".env") {
        return "dotenv";
    }
    if name == "nginx.conf" || name.ends_with(".nginx") || name.ends_with(".nginx.conf") {
        return "nginx";
    }
    // Generic .conf files need path context because the extension is shared by many services.
    let mut components = dir.split('/').filter(|part| !part.is_empty());
    if components.any(|part| part.eq_ignore_ascii_case("nginx")) {
        let site_dir = components.any(|part| matches!(part, "sites-enabled" | "sites-available"));
        if name.ends_with(".conf")
            || matches!(
                name.as_str(),
                "mime.types" | "fastcgi_params" | "proxy_params" | "scgi_params" | "uwsgi_params"
            )
            || (site_dir && !name.contains('.'))
        {
            return "nginx";
        }
    }
    if name == "dockerfile"
        || name.starts_with("dockerfile.")
        || name.ends_with(".dockerfile")
        || name == "containerfile"
        || name.starts_with("containerfile.")
    {
        return "dockerfile";
    }
    match name.as_str() {
        ".bashrc" | ".bash_profile" | ".bash_aliases" | ".profile" | ".zshrc" | ".zprofile" => {
            return "bash";
        }
        _ => {}
    }
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("yaml" | "yml") => "yaml",
        Some("json" | "jsonc") => "json",
        Some("sh" | "bash" | "zsh") => "bash",
        Some("ini") => "ini",
        Some("toml") => "toml",
        Some("py" | "pyw") => "python",
        Some("rs") => "rust",
        Some("go") => "go",
        Some("java") => "java",
        Some("c" | "h") => "c",
        Some("cpp" | "cc" | "cxx" | "hpp") => "cpp",
        Some("js" | "mjs" | "cjs" | "jsx") => "javascript",
        Some("ts" | "mts" | "cts") => "typescript",
        Some("md" | "markdown") => "markdown",
        Some("php") => "php",
        Some("lua") => "lua",
        Some("sql") => "sql",
        _ => "text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn editor_status_line_tracks_language_switches(cx: &mut gpui::TestAppContext) {
        use crate::i18n::{Language, change_language_in_memory, install_initial_language};
        cx.update(|cx| {
            install_initial_language(Language::English, cx);
            let status = EditorStatus::Saved;
            let cursor = Position::new(0, 18);
            let format = Some(Format {
                bom: true,
                ending: Ending::Mixed,
            });
            let remote = EditorStatus::FileError(EditorError::Remote("SSH_FX_FAILURE".into()));
            let diagnostic = EditorStatus::Diagnostic("invalid character class".into());
            for (language, expected, offline, verification, rejected_binary) in [
                (
                    Language::English,
                    "PROD · Saved · Unsaved · Ln 1, Col 19 · UTF-8 BOM · Mixed · yaml",
                    "Disconnected · reconnect the source SSH session and retry",
                    "File contents or permissions could not be verified.",
                    "Binary file · use Open With in Files",
                ),
                (
                    Language::SimplifiedChinese,
                    "PROD · 已保存 · 未保存 · 行 1, 列 19 · UTF-8 BOM · 混合换行 · yaml",
                    "连接已断开 · 请重新连接原 SSH 会话后重试",
                    "无法校验文件内容或权限。",
                    "二进制文件 · 请使用文件面板中的「打开方式」",
                ),
            ] {
                change_language_in_memory(language, cx);
                assert_eq!(
                    editor_status_line(&status, cursor, format, "yaml", true, true, false, cx),
                    expected
                );
                assert_eq!(EditorStatus::Disconnected.text(cx, false), offline);
                assert_eq!(
                    EditorStatus::FileError(EditorError::Verification).text(cx, false),
                    verification
                );
                assert_eq!(
                    EditorStatus::DecodeError(Format::BINARY_FILE).text(cx, false),
                    rejected_binary
                );
                assert_eq!(remote.text(cx, false), "SSH_FX_FAILURE");
                assert_eq!(diagnostic.text(cx, false), "invalid character class");
            }
        });
    }

    #[test]
    fn editor_preserves_supported_text_bytes() {
        for raw in [
            "",
            "明天\n",
            "no trailing newline",
            "\u{feff}a\r\nb\r\n",
            "a\rb",
        ] {
            let (text, format) = Format::decode(raw.as_bytes()).unwrap();
            assert_eq!(format.encode(&text), raw.as_bytes());
        }
        assert_eq!(Format::decode(b"a\r\nb\n").unwrap().1.ending, Ending::Mixed);
        assert!(Format::decode(b"a\0b").is_err());
        assert!(Format::decode(&[255, 254]).is_err());
    }

    #[test]
    fn editor_grammars_produce_highlighting_in_both_themes() {
        use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};
        use gpui_component::input::Rope;
        register_config_grammars();
        for (name, content) in [
            (
                "compose.yml",
                "services:\n  web:\n    image: 'nginx:alpine'\n",
            ),
            ("settings.json", r#"{"enabled": true}"#),
            (".bashrc", "# prompt\nexport EDITOR='vim'\n"),
            ("Dockerfile", "FROM alpine:latest\nRUN echo hello\n"),
        ] {
            let highlighter = &mut SyntaxHighlighter::new(language("/", name));
            assert!(highlighter.update(None, &Rope::from(content), None));
            let tree = highlighter.tree().expect(name);
            assert!(!tree.root_node().has_error(), "{name}");
            for theme in [
                HighlightTheme::default_dark(),
                HighlightTheme::default_light(),
            ] {
                let styles = highlighter.styles(&(0..content.len()), theme.as_ref());
                assert!(!styles.is_empty(), "{name}");
            }
        }
        let mut plain = SyntaxHighlighter::new(language("/", "app.log"));
        assert!(plain.update(None, &Rope::from("color: false"), None));
        assert!(plain.tree().is_none());
    }

    #[test]
    fn editor_config_grammars_color_tokens_in_both_themes() {
        use gpui_component::highlighter::{HighlightTheme, SyntaxHighlighter};

        register_config_grammars();
        let fixtures: [(&str, &str, &str, &[(&str, &str)]); 3] = [
            (
                "/etc/nginx",
                "nginx.conf",
                concat!(
                    "# nginx fixture\n",
                    "worker_processes 4;\n",
                    "env APP_ENV;\n",
                    "http {\n",
                    "  server {\n",
                    "    listen 8080;\n",
                    "    location /api {\n",
                    "      return 204;\n",
                    "    }\n",
                    "  }\n",
                    "}\n",
                ),
                &[
                    ("# nginx fixture", "comment"),
                    ("worker_processes", "keyword"),
                    ("APP_ENV", "variable.special"),
                    ("8080", "number"),
                    ("location", "keyword"),
                    ("/api", "string"),
                ],
            ),
            (
                "/settings",
                "app.ini",
                "; INI fixture\n[database]\nuser=操作员\nempty=\n",
                &[
                    ("; INI fixture", "comment"),
                    ("database", "type"),
                    ("user", "property"),
                    ("操作员", "string"),
                ],
            ),
            (
                "/app",
                ".env.production.local",
                concat!(
                    "# env fixture\n",
                    "export WORKERS=4\n",
                    "ACTIVE=true\n",
                    "EMPTY=\n",
                    "API_URL=\"https://example.test/${WORKERS}\"",
                ),
                &[
                    ("# env fixture", "comment"),
                    ("export", "keyword"),
                    ("WORKERS", "property"),
                    ("4", "number"),
                    ("true", "constant"),
                    ("https://example.test/", "string"),
                    ("${WORKERS}", "variable.special"),
                ],
            ),
        ];

        for (dir, name, content, tokens) in fixtures {
            let mut highlighter = SyntaxHighlighter::new(language(dir, name));
            assert!(highlighter.update(None, &Rope::from(content), None));
            let tree = highlighter.tree().expect(name);
            assert!(
                !tree.root_node().has_error(),
                "{name}: {}",
                tree.root_node().to_sexp()
            );
            for theme in [
                HighlightTheme::default_dark(),
                HighlightTheme::default_light(),
            ] {
                let styles = highlighter.styles(&(0..content.len()), theme.as_ref());
                for (token, capture) in tokens {
                    let start = content.find(token).unwrap();
                    let style = theme.style(capture).expect(capture);
                    assert!(
                        style.color.is_some(),
                        "{capture} has no color in {}",
                        theme.name
                    );
                    assert!(
                        styles.iter().any(|(range, actual)| range.start <= start
                            && range.end >= start + token.len()
                            && *actual == style),
                        "{name}: {token:?} must use @{capture} in {}; got {:?}",
                        theme.name,
                        styles.iter().find(|(range, _)| range.contains(&start)),
                    );
                }
            }
        }
    }

    #[test]
    fn editor_bracket_matching_uses_utf8_byte_positions() {
        let text = Rope::from("字{[a]}");
        assert_eq!(bracket_pair(&text, 3), Some([3, 7]));
        assert_eq!(bracket_pair(&text, 8), Some([7, 3]));
        assert_eq!(bracket_pair(&Rope::from("([)]"), 0), None);
    }

    #[test]
    fn editor_detects_config_and_source_languages() {
        assert_eq!(language("/", "compose.prod.yml"), "yaml");
        assert_eq!(language("/", ".bashrc"), "bash");
        assert_eq!(language("/", "main.RS"), "rust");
        assert_eq!(language("/", "service.log"), "text");
        assert_eq!(language("/opt/app", "Config.INI"), "ini");
        assert_eq!(language("/app", ".env"), "dotenv");
        assert_eq!(language("/app", ".env.local.example"), "dotenv");
        assert_eq!(language("/app", "staging.env"), "dotenv");
        assert_eq!(language("/app/.env", "README"), "text");
        assert_eq!(language("/app", "environment"), "text");
        assert_eq!(language("/tmp", "nginx.conf"), "nginx");
        assert_eq!(language("/tmp", "site.nginx.conf"), "nginx");
        assert_eq!(language("/tmp", "site.nginx"), "nginx");
        assert_eq!(language("/etc/nginx/conf.d", "site.conf"), "nginx");
        assert_eq!(language("/etc/nginx/sites-enabled", "default"), "nginx");
        assert_eq!(language("/etc/nginx", "fastcgi_params"), "nginx");
        assert_eq!(language("/etc/apache2", "mime.types"), "text");
        assert_eq!(language("/etc", "app.conf"), "text");
        assert_eq!(language("/etc/not-nginx", "app.conf"), "text");
        assert_eq!(language("/etc/nginx", "settings.yaml"), "yaml");
    }
}

#[cfg(all(test, unix))]
pub(crate) mod integration_tests;
