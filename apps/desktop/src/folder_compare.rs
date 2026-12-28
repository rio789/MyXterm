//! EDIT-102. Compare directory roots and copy a reviewed file between their original sources.

use crate::file_conn::{Conn, FileConn};
use crate::file_list::display_name;
use crate::files_panel::{ComparisonFile, tip};
use crate::i18n::text;
use crate::remote_editor::{
    folder_copy::{CopyError, Endpoint},
    standalone::ComparisonSource,
};
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, PromptButton, PromptLevel, Task,
    UniformListScrollHandle, WeakEntity, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::input::{Input, InputEvent, InputState};
use jettyterm_files::{
    EditorError, FolderComparison, FolderDifferenceKind, FolderScanCancel, FolderScanJob,
    FolderScanOptions, FolderSnapshot, compare_folders, join_remote, scan_local_folder,
};
use std::{path::PathBuf, time::Duration};

#[derive(Clone)]
enum Source {
    Local,
    Sftp {
        connection: WeakEntity<FileConn>,
        host: String,
        environment: Option<String>,
    },
}

/// A root never follows the selection or reconnects to a different host.
#[derive(Clone)]
pub struct FolderRoot {
    path: String,
    source: Source,
}

impl FolderRoot {
    pub(crate) fn local(path: String) -> Self {
        Self {
            path,
            source: Source::Local,
        }
    }

    pub(crate) fn remote(path: String, connection: &Entity<FileConn>, cx: &App) -> Self {
        Self {
            path,
            source: Source::Sftp {
                connection: connection.downgrade(),
                host: connection.read(cx).label.clone(),
                environment: connection.read(cx).environment.clone(),
            },
        }
    }

    pub(crate) fn same_location(&self, other: &Self) -> bool {
        if self.path.trim_end_matches('/') != other.path.trim_end_matches('/') {
            return false;
        }
        match (&self.source, &other.source) {
            (Source::Local, Source::Local) => true,
            (
                Source::Sftp {
                    connection: left, ..
                },
                Source::Sftp {
                    connection: right, ..
                },
            ) => left.entity_id() == right.entity_id(),
            _ => false,
        }
    }

    pub(crate) fn from_connection(&self, connection: &Entity<FileConn>) -> bool {
        matches!(&self.source, Source::Sftp { connection: weak, .. }
            if weak.entity_id() == connection.entity_id())
    }

    pub(crate) fn available(&self, cx: &App) -> bool {
        match &self.source {
            Source::Local => true,
            Source::Sftp { connection, .. } => connection.upgrade().is_some_and(|conn| {
                let conn = conn.read(cx);
                conn.conn == Conn::Ready && conn.files().is_some()
            }),
        }
    }

    pub(crate) fn source_label(&self, cx: &App) -> String {
        match &self.source {
            Source::Local => text(cx, "remote-compare-local", "Local"),
            Source::Sftp { host, .. } => display_name(host).into_owned(),
        }
    }

    pub(crate) fn label(&self, cx: &App) -> String {
        format!("{} · {}", self.source_label(cx), display_name(&self.path))
    }

    fn comparison_source(&self, relative: &str) -> Option<ComparisonSource> {
        match &self.source {
            Source::Local => {
                let mut path = PathBuf::from(&self.path);
                for name in relative.split('/') {
                    let mut components = std::path::Path::new(name).components();
                    if !matches!(components.next(), Some(std::path::Component::Normal(_)))
                        || components.next().is_some()
                    {
                        return None;
                    }
                    path.push(name);
                }
                Some(ComparisonSource::Local(path))
            }
            Source::Sftp {
                connection,
                host,
                environment,
            } => {
                let path = relative
                    .split('/')
                    .try_fold(self.path.clone(), |dir, name| join_remote(&dir, name))?;
                Some(ComparisonSource::Sftp(ComparisonFile {
                    connection: connection.clone(),
                    path,
                    host: host.clone(),
                    environment: environment.clone(),
                }))
            }
        }
    }

    fn start(&self, options: FolderScanOptions, cx: &App) -> Option<FolderScanJob> {
        match &self.source {
            Source::Local => Some(scan_local_folder(PathBuf::from(&self.path), options)),
            Source::Sftp { connection, .. } => {
                let conn = connection.upgrade()?;
                let conn = conn.read(cx);
                if conn.conn != Conn::Ready {
                    return None;
                }
                Some(conn.files()?.scan_folder(self.path.clone(), options))
            }
        }
    }
}

pub(crate) struct CompareFolders(pub [FolderRoot; 2]);

enum State {
    Idle,
    Scanning(usize),
    Cancelled,
    Invalid(String),
    Unavailable(usize),
    Failed(usize, String),
    Done(FolderComparison),
}

pub(crate) struct FolderCompareView {
    roots: [FolderRoot; 2],
    ignore: Entity<InputState>,
    state: State,
    task: Option<Task<()>>,
    cancel: Option<FolderScanCancel>,
    scroll: UniformListScrollHandle,
    copy: CopyStatus,
}

#[derive(Debug)]
enum CopyStatus {
    Idle,
    Preparing,
    Copying,
    ReviewingDelete,
    Deleting,
    Deleted,
    DeleteFailed(CopyError),
    Equal,
    AlreadyEqual,
    Different,
    Failed(CopyError),
    VerifyFailed(CopyError),
}

impl CopyStatus {
    fn busy(&self) -> bool {
        matches!(
            self,
            Self::Preparing | Self::Copying | Self::ReviewingDelete | Self::Deleting
        )
    }

    fn message(&self, cx: &App) -> String {
        match self {
            Self::Idle => String::new(),
            Self::Preparing => text(cx, "folder-compare-copy-preparing", "Checking both files…"),
            Self::ReviewingDelete => text(
                cx,
                "folder-compare-delete-checking",
                "Checking the selected file…",
            ),
            Self::Deleting => text(
                cx,
                "folder-compare-delete-running",
                "Deleting and checking the selected file…",
            ),
            Self::Deleted => text(cx, "folder-compare-delete-done", "File deleted."),
            Self::Copying => text(
                cx,
                "folder-compare-copy-running",
                "Copying and checking the files…",
            ),
            Self::AlreadyEqual => text(
                cx,
                "folder-compare-copy-already-equal",
                "Both files already match.",
            ),
            Self::Equal => text(
                cx,
                "folder-compare-copy-equal",
                "Copied. Both files now match.",
            ),
            Self::Different => text(
                cx,
                "folder-compare-copy-different",
                "Copied, but the files still differ.",
            ),
            Self::Failed(error) | Self::VerifyFailed(error) | Self::DeleteFailed(error) => {
                let deleting = matches!(self, Self::DeleteFailed(_));
                let message = if deleting {
                    text(
                        cx,
                        "folder-compare-delete-failed",
                        "Deletion could not be confirmed. $reason",
                    )
                } else if matches!(self, Self::VerifyFailed(_)) {
                    text(
                        cx,
                        "folder-compare-copy-verify-failed",
                        "File copied, but the comparison could not be refreshed. $reason",
                    )
                } else {
                    text(
                        cx,
                        "folder-compare-copy-failed",
                        "Copy could not be confirmed. $reason",
                    )
                };
                let reason = match error {
                    CopyError::Disconnected => text(
                        cx,
                        "folder-compare-copy-disconnected",
                        "A file connection is unavailable or was replaced.",
                    ),
                    CopyError::Unconfirmed | CopyError::File(EditorError::Verification) => text(
                        cx,
                        "folder-compare-copy-unconfirmed",
                        "Check the files before retrying.",
                    ),
                    CopyError::File(EditorError::Conflict) if deleting => text(
                        cx,
                        "folder-compare-delete-conflict",
                        "The selected file changed during review. Compare again before deleting.",
                    ),
                    CopyError::File(EditorError::Conflict) => text(
                        cx,
                        "folder-compare-copy-conflict",
                        "A file changed during review. Compare again before copying.",
                    ),
                    CopyError::File(EditorError::TooLarge) => text(
                        cx,
                        "remote-compare-too-large",
                        "Each file must be 2 MiB or smaller.",
                    ),
                    CopyError::File(EditorError::UnsafePath) => text(
                        cx,
                        "remote-compare-unsafe",
                        "Comparison requires regular files. Symbolic links are not followed.",
                    ),
                    CopyError::File(EditorError::Unsupported) if deleting => text(
                        cx,
                        "folder-compare-delete-unsupported",
                        "The file attributes needed to verify deletion are unavailable.",
                    ),
                    CopyError::File(EditorError::Unsupported) => text(
                        cx,
                        "folder-compare-copy-unsupported",
                        "The destination does not support a safe copy.",
                    ),
                    CopyError::File(EditorError::Busy) => text(
                        cx,
                        "remote-compare-busy",
                        "The SFTP editor queue is full. Try again shortly.",
                    ),
                    CopyError::File(EditorError::Remote(detail)) => {
                        display_name(detail).into_owned()
                    }
                };
                message.replace("$reason", &reason)
            }
        }
    }
}

pub(crate) struct OpenDifference(pub(crate) [ComparisonSource; 2]);

impl EventEmitter<OpenDifference> for FolderCompareView {}

pub(crate) struct OpenHexDifference(pub(crate) [ComparisonSource; 2]);

impl EventEmitter<OpenHexDifference> for FolderCompareView {}

impl FolderCompareView {
    pub(crate) fn new(roots: [FolderRoot; 2], window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ignore = cx.new(|cx| InputState::new(window, cx));
        cx.subscribe_in(&ignore, window, |view, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.start(cx);
            }
        })
        .detach();
        Self {
            roots,
            ignore,
            state: State::Idle,
            task: None,
            cancel: None,
            scroll: UniformListScrollHandle::new(),
            copy: CopyStatus::Idle,
        }
    }

    #[cfg(test)]
    pub(crate) fn test_result(&self) -> Option<&FolderComparison> {
        match &self.state {
            State::Done(result) => Some(result),
            State::Unavailable(_) | State::Failed(_, _) | State::Invalid(_) => {
                panic!("folder fixture did not complete")
            }
            _ => None,
        }
    }

    pub(crate) fn title(&self, cx: &App) -> String {
        text(cx, "folder-compare-title", "Compare folders")
    }

    pub(crate) fn hosts(&self, cx: &App) -> String {
        format!(
            "{} · {}",
            self.roots[0].source_label(cx),
            self.roots[1].source_label(cx)
        )
    }

    pub(crate) fn compare_with_rules(
        &mut self,
        rules: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ignore
            .update(cx, |input, cx| input.set_value(rules, window, cx));
        self.start(cx);
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, State::Scanning(_)) || self.copy.busy() {
            return;
        }
        self.scroll = UniformListScrollHandle::new();
        self.copy = CopyStatus::Idle;
        match FolderScanOptions::new(self.ignore.read(cx).value().as_ref()) {
            Ok(options) => self.scan(0, options, None, cx),
            Err(reason) => {
                self.state = State::Invalid(reason);
                cx.notify();
            }
        }
    }

    fn scan(
        &mut self,
        side: usize,
        options: FolderScanOptions,
        left: Option<FolderSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self.roots[side].start(options.clone(), cx) else {
            self.state = State::Unavailable(side);
            cx.notify();
            return;
        };
        self.state = State::Scanning(side);
        self.cancel = Some(job.cancel_handle());
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = blocking::unblock(move || {
                let result = job
                    .recv_timeout(Duration::from_secs(40))
                    .map_err(|err| err.to_string())
                    .and_then(|result| result)?;
                Ok::<_, String>(match left {
                    Some(left) => ScanResult::Combined(compare_folders(left, result)),
                    None => ScanResult::Left(result),
                })
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                view.cancel = None;
                view.task = None;
                match result {
                    Ok(ScanResult::Left(left)) => view.scan(1, options, Some(left), cx),
                    Ok(ScanResult::Combined(result)) => view.state = State::Done(result),
                    Err(reason) => view.state = State::Failed(side, reason),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn cancel(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.task = None;
        self.state = State::Cancelled;
    }

    fn side(side: usize, cx: &App) -> String {
        if side == 0 {
            text(cx, "folder-compare-left", "Left")
        } else {
            text(cx, "folder-compare-right", "Right")
        }
    }

    fn status(&self, cx: &App) -> String {
        match &self.state {
            State::Idle => text(
                cx,
                "folder-compare-idle",
                "Compare names and file contents recursively. Files will not change.",
            ),
            State::Scanning(side) => text(cx, "folder-compare-scanning", "Scanning $source…")
                .replace("$source", &self.roots[*side].label(cx)),
            State::Cancelled => text(cx, "folder-compare-cancelled", "Comparison cancelled."),
            State::Invalid(_) => text(cx, "folder-compare-invalid", "Invalid ignore rules."),
            State::Unavailable(side) | State::Failed(side, _) => {
                text(cx, "folder-compare-failed", "Could not scan $source.")
                    .replace("$source", &self.roots[*side].label(cx))
            }
            State::Done(result) if result.incomplete => text(
                cx,
                "folder-compare-incomplete",
                "Comparison incomplete. A limit was reached or some entries could not be verified.",
            ),
            State::Done(result) if result.rows.is_empty() => {
                text(cx, "folder-compare-equal", "No differences found.")
            }
            State::Done(_) => text(cx, "folder-compare-done", "Comparison complete."),
        }
    }

    fn open_difference(&self, index: usize, hex: bool, cx: &mut Context<Self>) {
        let State::Done(result) = &self.state else {
            return;
        };
        let Some(row) = result.rows.get(index) else {
            return;
        };
        if row.regular_file_pair
            && let [Some(left), Some(right)] = self
                .roots
                .each_ref()
                .map(|root| root.comparison_source(&row.path))
        {
            if hex {
                cx.emit(OpenHexDifference([left, right]));
            } else {
                cx.emit(OpenDifference([left, right]));
            }
        }
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn test_copy_status(&self, cx: &App) -> String {
        self.copy.message(cx)
    }

    fn copy_difference(
        &mut self,
        index: usize,
        target: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.copy.busy() {
            return;
        }
        let State::Done(result) = &self.state else {
            return;
        };
        let Some(row) = result.rows.get(index) else {
            return;
        };
        let create = row.missing_file_target == Some(target);
        if !row.regular_file_pair && !create {
            return;
        }
        let [Some(left), Some(right)] = self
            .roots
            .each_ref()
            .map(|root| root.comparison_source(&row.path))
        else {
            return;
        };
        let (source, destination) = if target == 0 {
            (right, left)
        } else {
            (left, right)
        };
        let job = (|| {
            Ok::<_, CopyError>((
                Endpoint::bind(&source, cx)?,
                Endpoint::bind(&destination, cx)?,
            ))
        })();
        let (from, to) = match job {
            Ok(job) => job,
            Err(err) => {
                self.copy = CopyStatus::Failed(err);
                cx.notify();
                return;
            }
        };
        self.copy = CopyStatus::Preparing;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let run = async {
                let source_read = from.read()?;
                let target_read = if create { None } else { Some(to.read()?) };
                let (original, reviewed) = blocking::unblock(move || {
                    Ok::<_, CopyError>((
                        source_read.take()?,
                        target_read.map(|read| read.take()).transpose()?,
                    ))
                })
                .await?;
                if reviewed
                    .as_ref()
                    .is_some_and(|file| original.bytes == file.bytes)
                {
                    return Ok(CopyStatus::AlreadyEqual);
                }
                let prompt = this
                    .update_in(cx, |_, window, cx| {
                        let dest_label = destination.label(cx);
                        let prod = destination
                            .environment()
                            .is_some_and(jettyterm_sessions::is_prod_env);
                        let detail = format!(
                            "{}\n{}\n\n{}\n{}{}",
                            text(cx, "folder-compare-copy-source", "Source"),
                            source.label(cx),
                            text(cx, "folder-compare-copy-destination", "Destination"),
                            if prod { "PROD · " } else { "" },
                            dest_label,
                        );
                        window.prompt(
                            PromptLevel::Warning,
                            &if create {
                                text(
                                    cx,
                                    "folder-compare-copy-create-confirm",
                                    "Copy to the missing destination?",
                                )
                            } else {
                                text(
                                    cx,
                                    "folder-compare-copy-confirm",
                                    "Overwrite the destination file with the source file?",
                                )
                            },
                            Some(&detail),
                            &[
                                PromptButton::cancel(text(cx, "folder-compare-cancel", "Cancel")),
                                PromptButton::new(if create {
                                    text(cx, "folder-compare-copy-create", "Copy file")
                                } else {
                                    text(cx, "folder-compare-copy-overwrite", "Overwrite file")
                                }),
                            ],
                            cx,
                        )
                    })
                    .map_err(|_| CopyError::Unconfirmed)?;
                if prompt.await.ok() != Some(1) {
                    return Ok(CopyStatus::Idle);
                }
                let recheck = from.read()?;
                let latest = blocking::unblock(move || recheck.take()).await?;
                if !original.unchanged(&latest) {
                    return Err(EditorError::Conflict.into());
                }
                let write = this
                    .update_in(cx, |view, _, cx| {
                        view.copy = CopyStatus::Copying;
                        cx.notify();
                        match reviewed {
                            Some(expected) => to.replace(original.bytes, expected),
                            None => to.create(original.bytes),
                        }
                    })
                    .map_err(|_| CopyError::Unconfirmed)??;
                blocking::unblock(move || write.finish()).await?;
                let verified = async {
                    let source = from.read()?;
                    let target = to.read()?;
                    blocking::unblock(move || {
                        Ok::<_, CopyError>(source.take()?.bytes == target.take()?.bytes)
                    })
                    .await
                }
                .await;
                Ok(match verified {
                    Ok(true) => CopyStatus::Equal,
                    Ok(false) => CopyStatus::Different,
                    Err(err) => CopyStatus::VerifyFailed(err),
                })
            }
            .await;
            let _ = this.update_in(cx, |view, _, cx| {
                view.copy = run.unwrap_or_else(CopyStatus::Failed);
                if let State::Done(result) = &mut view.state {
                    match view.copy {
                        CopyStatus::Equal | CopyStatus::AlreadyEqual => {
                            result.rows.remove(index);
                        }
                        CopyStatus::Different if create => {
                            let row = &mut result.rows[index];
                            row.kind = FolderDifferenceKind::Content;
                            row.regular_file_pair = true;
                            row.missing_file_target = None;
                            row.deletable = [true; 2];
                        }
                        CopyStatus::VerifyFailed(_) => {
                            let row = &mut result.rows[index];
                            row.kind = FolderDifferenceKind::Unverified;
                            row.regular_file_pair = false;
                            row.missing_file_target = None;
                            row.deletable = [false; 2];
                            result.incomplete = true;
                        }
                        _ => {}
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn delete_difference(
        &mut self,
        index: usize,
        side: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.copy.busy() {
            return;
        }
        let State::Done(result) = &self.state else {
            return;
        };
        let Some(row) = result.rows.get(index).filter(|row| row.deletable[side]) else {
            return;
        };
        let Some(source) = self.roots[side].comparison_source(&row.path) else {
            return;
        };
        let endpoint = match Endpoint::bind(&source, cx) {
            Ok(endpoint) => endpoint,
            Err(error) => {
                self.copy = CopyStatus::DeleteFailed(error);
                cx.notify();
                return;
            }
        };
        self.copy = CopyStatus::ReviewingDelete;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let run = async {
                let read = endpoint.read()?;
                let reviewed = blocking::unblock(move || read.take()).await?;
                let prompt = this
                    .update_in(cx, |_, window, cx| {
                        let prod = source
                            .environment()
                            .is_some_and(jettyterm_sessions::is_prod_env);
                        let detail = format!(
                            "{}\n{}{}",
                            Self::side(side, cx),
                            if prod { "PROD · " } else { "" },
                            source.label(cx),
                        );
                        window.prompt(
                            PromptLevel::Warning,
                            &text(
                                cx,
                                "folder-compare-delete-confirm",
                                "Permanently delete this file?",
                            ),
                            Some(&detail),
                            &[
                                PromptButton::cancel(text(cx, "folder-compare-cancel", "Cancel")),
                                PromptButton::new(text(
                                    cx,
                                    "folder-compare-delete-file",
                                    "Delete file",
                                )),
                            ],
                            cx,
                        )
                    })
                    .map_err(|_| CopyError::Unconfirmed)?;
                if prompt.await.ok() != Some(1) {
                    return Ok(CopyStatus::Idle);
                }
                let write = this
                    .update_in(cx, |view, _, cx| {
                        endpoint.check_binding(&source, cx)?;
                        view.copy = CopyStatus::Deleting;
                        cx.notify();
                        endpoint.delete(reviewed)
                    })
                    .map_err(|_| CopyError::Unconfirmed)??;
                blocking::unblock(move || write.finish()).await?;
                Ok(CopyStatus::Deleted)
            }
            .await;
            let _ = this.update_in(cx, |view, _, cx| {
                view.copy = run.unwrap_or_else(CopyStatus::DeleteFailed);
                if let State::Done(result) = &mut view.state {
                    let row = &mut result.rows[index];
                    match view.copy {
                        CopyStatus::Deleted if row.regular_file_pair => {
                            row.kind = if side == 0 {
                                FolderDifferenceKind::RightOnly
                            } else {
                                FolderDifferenceKind::LeftOnly
                            };
                            row.regular_file_pair = false;
                            row.missing_file_target = Some(side);
                            row.deletable[side] = false;
                        }
                        CopyStatus::Deleted => {
                            result.rows.remove(index);
                        }
                        CopyStatus::DeleteFailed(
                            CopyError::Unconfirmed | CopyError::File(EditorError::Verification),
                        ) => {
                            row.kind = FolderDifferenceKind::Unverified;
                            row.regular_file_pair = false;
                            row.missing_file_target = None;
                            row.deletable = [false; 2];
                            result.incomplete = true;
                        }
                        _ => {}
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn result_row(&self, index: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let State::Done(result) = &self.state else {
            unreachable!()
        };
        let row = &result.rows[index];
        let (key, fallback, accent) = match row.kind {
            FolderDifferenceKind::LeftOnly => {
                ("folder-compare-left-only", "Left only", color::PROD_TEXT)
            }
            FolderDifferenceKind::RightOnly => {
                ("folder-compare-right-only", "Right only", color::OK)
            }
            FolderDifferenceKind::Content => {
                ("folder-compare-content", "Contents differ", color::ACCENT)
            }
            FolderDifferenceKind::Type => ("folder-compare-type", "Types differ", color::WARN),
            FolderDifferenceKind::Unverified => {
                ("folder-compare-unverified", "Unverified", color::WARN)
            }
        };
        let path = display_name(&row.path).into_owned();
        div()
            .id(("folder-compare-row", index))
            .debug_selector(move || format!("folder-compare-row-{index}"))
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .h(px(30.))
            .px_3()
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .child(
                div()
                    .w(px(135.))
                    .flex_none()
                    .text_color(c(accent))
                    .child(text(cx, key, fallback)),
            )
            .child(
                div()
                    .id(("folder-compare-path", index))
                    .debug_selector(move || format!("folder-compare-path-{index}"))
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .font_family(theme::MONO_FONT)
                    .text_ellipsis()
                    .child(path.clone()),
            )
            .tooltip(tip(path, &[]))
            .when(row.regular_file_pair, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(c(color::HOVER)))
                    .on_click(cx.listener(move |view, event: &gpui::ClickEvent, _, cx| {
                        if event.click_count() >= 2 {
                            view.open_difference(index, false, cx);
                        }
                    }))
                    .child(
                        Workspace::button_kind(
                            ("folder-compare-open", index),
                            "",
                            text(cx, "folder-compare-view-diff", "View differences"),
                            ButtonKind::Ghost,
                        )
                        .debug_selector(move || format!("folder-compare-open-{index}"))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.open_difference(index, false, cx);
                        })),
                    )
                    .child(
                        Workspace::button_kind(
                            ("folder-compare-hex", index),
                            "",
                            text(cx, "hex-compare-short", "Hex"),
                            ButtonKind::Ghost,
                        )
                        .px_2()
                        .debug_selector(move || format!("folder-compare-hex-{index}"))
                        .tooltip(tip(text(cx, "hex-compare-open", "Compare as hex"), &[]))
                        .on_click(cx.listener(move |view, _, _, cx| {
                            cx.stop_propagation();
                            view.open_difference(index, true, cx);
                        })),
                    )
            })
            .children(
                (0..2)
                    .filter(|&target| {
                        !self.copy.busy()
                            && (row.regular_file_pair || row.missing_file_target == Some(target))
                    })
                    .map(|target| {
                        let label = if target == 0 {
                            text(cx, "folder-compare-copy-left", "Copy to left")
                        } else {
                            text(cx, "folder-compare-copy-right", "Copy to right")
                        };
                        Workspace::button_kind(
                            ("folder-copy", index * 2 + target),
                            "",
                            label,
                            ButtonKind::Ghost,
                        )
                        .debug_selector(move || format!("folder-copy-{index}-{target}"))
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.copy_difference(index, target, window, cx);
                            },
                        ))
                    }),
            )
            .children(
                (0..2)
                    .filter(|&side| !self.copy.busy() && row.deletable[side])
                    .map(|side| {
                        let label = if side == 0 {
                            text(cx, "folder-compare-delete-left", "Delete left")
                        } else {
                            text(cx, "folder-compare-delete-right", "Delete right")
                        };
                        Workspace::button_kind(
                            ("folder-delete", index * 2 + side),
                            "",
                            label,
                            ButtonKind::Danger,
                        )
                        .debug_selector(move || format!("folder-delete-{index}-{side}"))
                        .on_click(cx.listener(
                            move |view, _, window, cx| {
                                cx.stop_propagation();
                                view.delete_difference(index, side, window, cx);
                            },
                        ))
                    }),
            )
    }
}

enum ScanResult {
    Left(FolderSnapshot),
    Combined(FolderComparison),
}

impl Drop for FolderCompareView {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
    }
}

impl Focusable for FolderCompareView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.ignore.focus_handle(cx)
    }
}

impl Render for FolderCompareView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let running = matches!(self.state, State::Scanning(_));
        let copying = self.copy.busy();
        let count = match &self.state {
            State::Done(result) => Some(result.rows.len()),
            _ => None,
        };
        let diagnostic = match &self.state {
            State::Invalid(reason) | State::Failed(_, reason) => {
                Some(display_name(reason).into_owned())
            }
            _ => None,
        };
        let mut header = div()
            .flex()
            .items_stretch()
            .border_b_1()
            .border_color(c(color::SEPARATOR));
        for (side, root) in self.roots.iter().enumerate() {
            let label = root.label(cx);
            header = header.child(
                div()
                    .id(("folder-compare-root", side))
                    .debug_selector(move || format!("folder-compare-root-{side}"))
                    .flex_1()
                    .min_w_0()
                    .p_3()
                    .when(side == 1, |d| {
                        d.border_l_1().border_color(c(color::SEPARATOR))
                    })
                    .child(
                        div()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(Self::side(side, cx)),
                    )
                    .child(div().text_ellipsis().child(label.clone()))
                    .tooltip(tip(label, &[])),
            );
        }
        div()
            .debug_selector(|| "folder-compare-view".into())
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(c(color::SURFACE))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            .text_color(c(color::TEXT))
            .child(header)
            .child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .flex_none()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.ignore).disabled(running || copying)),
                            )
                            .when(!running && !copying, |d| {
                                d.child(
                                    Workspace::button_kind(
                                        "folder-compare-start",
                                        "columns",
                                        self.title(cx),
                                        ButtonKind::Primary,
                                    )
                                    .debug_selector(|| "folder-compare-start".into())
                                    .on_click(cx.listener(|view, _, _, cx| view.start(cx))),
                                )
                            })
                            .when(running, |d| {
                                d.child(
                                    Workspace::button_kind(
                                        "folder-compare-cancel",
                                        "close",
                                        text(cx, "folder-compare-cancel", "Cancel"),
                                        ButtonKind::Secondary,
                                    )
                                    .debug_selector(|| "folder-compare-cancel".into())
                                    .on_click(cx.listener(
                                        |view, _, _, cx| {
                                            view.cancel();
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    )
                    .child(div().text_color(c(color::TEXT_SECONDARY)).child(text(
                        cx,
                        "folder-compare-ignore",
                        "Optional ignore patterns, separated by commas. Example: .git, *.log",
                    )))
                    .child(
                        div()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(self.status(cx)),
                    )
                    .when(!matches!(self.copy, CopyStatus::Idle), |d| {
                        d.child(
                            div()
                                .debug_selector(|| "folder-copy-status".into())
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(self.copy.message(cx)),
                        )
                    })
                    .children(diagnostic.map(|detail| {
                        div()
                            .text_ellipsis()
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(detail)
                    }))
                    .when_some(count, |d, count| {
                        d.child(
                            text(cx, "folder-compare-count", "Entries shown: $count")
                                .replace("$count", &count.to_string()),
                        )
                    }),
            )
            .when_some(count, |d, count| {
                d.child(
                    div().flex_1().min_h_0().overflow_hidden().child(
                        uniform_list(
                            "folder-compare-results",
                            count,
                            cx.processor(|view, range: std::ops::Range<usize>, _, cx| {
                                range.map(|index| view.result_row(index, cx)).collect()
                            }),
                        )
                        .track_scroll(&self.scroll)
                        .size_full(),
                    ),
                )
            })
    }
}
