//! Comparison and staged block merges for saved local or SFTP files.
use super::*;
use crate::files_panel::ComparisonFile;
use comparison::{
    ComparisonHost, RowFilter, comparison_button, comparison_column,
    comparison_headers_with_overview, overview_inset, view_button,
};
use encoding_rs::Encoding;
use gpui_component::{
    Disableable, Sizable, WindowExt,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::{DropdownMenu, PopupMenuItem},
};
use jettyterm_compare_core::text::TextRules;

const COMPARISON_FONT_SIZE: f32 = 13.;

gpui::actions!(file_comparison, [SaveComparisonDraft]);

pub(super) fn bind_save_keys(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("ctrl-s", SaveComparisonDraft, Some("FileComparison")),
        gpui::KeyBinding::new(
            "ctrl-a",
            gpui_component::input::SelectAll,
            Some("ComparisonInlineEditor > Input"),
        ),
    ]);
    #[cfg(target_os = "macos")]
    cx.bind_keys([gpui::KeyBinding::new(
        "cmd-s",
        SaveComparisonDraft,
        Some("FileComparison"),
    )]);
}

mod hex;
mod inline_edit;
mod live_edit;
mod panes;
pub(crate) use hex::HexCompareView;

#[derive(Clone)]
pub(crate) enum ComparisonSource {
    Local(std::path::PathBuf),
    Sftp(ComparisonFile),
}

#[derive(Clone, Copy)]
enum ComparisonConfirmation {
    ExternalChange { dirty: bool },
    DiscardOnClose,
    SaveDraft { prod: bool },
}

type ReadReply = std::sync::mpsc::Receiver<Result<jettyterm_files::EditorFile, EditorError>>;

enum PendingRead {
    Local(std::path::PathBuf),
    Sftp(ReadReply),
}

type Worker = std::rc::Weak<jettyterm_files::Files>;

#[derive(PartialEq, Eq)]
enum Revision {
    Local(local_file::LocalRevision),
    Sftp(EditorRevision),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum EncodingChoice {
    #[default]
    Auto,
    Utf8,
    Gb18030,
    Other(&'static Encoding),
}

struct EncodingGroup {
    label_key: &'static str,
    label_fallback: &'static str,
    choices: &'static [EncodingChoice],
}

const ENCODING_GROUPS: &[EncodingGroup] = &[
    EncodingGroup {
        label_key: "remote-compare-encoding-group-unicode",
        label_fallback: "Unicode",
        choices: &[
            EncodingChoice::Utf8,
            EncodingChoice::Other(encoding_rs::UTF_16LE),
            EncodingChoice::Other(encoding_rs::UTF_16BE),
        ],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-arabic",
        label_fallback: "Arabic",
        choices: &[
            EncodingChoice::Other(encoding_rs::ISO_8859_6),
            EncodingChoice::Other(encoding_rs::WINDOWS_1256),
        ],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-baltic",
        label_fallback: "Baltic",
        choices: &[
            EncodingChoice::Other(encoding_rs::ISO_8859_4),
            EncodingChoice::Other(encoding_rs::WINDOWS_1257),
        ],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-central-european",
        label_fallback: "Central European",
        choices: &[
            EncodingChoice::Other(encoding_rs::ISO_8859_2),
            EncodingChoice::Other(encoding_rs::WINDOWS_1250),
        ],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-simplified-chinese",
        label_fallback: "Simplified Chinese",
        choices: &[EncodingChoice::Gb18030],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-traditional-chinese",
        label_fallback: "Traditional Chinese",
        choices: &[EncodingChoice::Other(encoding_rs::BIG5)],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-cyrillic",
        label_fallback: "Cyrillic",
        choices: &[
            EncodingChoice::Other(encoding_rs::IBM866),
            EncodingChoice::Other(encoding_rs::ISO_8859_5),
            EncodingChoice::Other(encoding_rs::KOI8_R),
            EncodingChoice::Other(encoding_rs::KOI8_U),
            EncodingChoice::Other(encoding_rs::WINDOWS_1251),
        ],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-greek",
        label_fallback: "Greek",
        choices: &[
            EncodingChoice::Other(encoding_rs::ISO_8859_7),
            EncodingChoice::Other(encoding_rs::WINDOWS_1253),
        ],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-hebrew",
        label_fallback: "Hebrew",
        choices: &[
            EncodingChoice::Other(encoding_rs::ISO_8859_8),
            EncodingChoice::Other(encoding_rs::WINDOWS_1255),
        ],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-japanese",
        label_fallback: "Japanese",
        choices: &[
            EncodingChoice::Other(encoding_rs::EUC_JP),
            EncodingChoice::Other(encoding_rs::SHIFT_JIS),
            EncodingChoice::Other(encoding_rs::ISO_2022_JP),
        ],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-korean",
        label_fallback: "Korean",
        choices: &[EncodingChoice::Other(encoding_rs::EUC_KR)],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-thai",
        label_fallback: "Thai",
        choices: &[EncodingChoice::Other(encoding_rs::WINDOWS_874)],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-turkish",
        label_fallback: "Turkish",
        choices: &[EncodingChoice::Other(encoding_rs::WINDOWS_1254)],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-vietnamese",
        label_fallback: "Vietnamese",
        choices: &[EncodingChoice::Other(encoding_rs::WINDOWS_1258)],
    },
    EncodingGroup {
        label_key: "remote-compare-encoding-group-western",
        label_fallback: "Western European",
        choices: &[
            EncodingChoice::Other(encoding_rs::ISO_8859_15),
            EncodingChoice::Other(encoding_rs::WINDOWS_1252),
        ],
    },
];

impl EncodingChoice {
    fn label(self, cx: &App) -> String {
        match self {
            Self::Auto => tr(
                cx,
                "remote-compare-encoding-auto",
                "No override (auto detect)",
            ),
            Self::Utf8 => "UTF-8".into(),
            Self::Gb18030 => "GB18030".into(),
            Self::Other(codec) => codec.name().into(),
        }
    }

    fn encode(self, format: Format, text: &str) -> Result<Vec<u8>, ReadProblem> {
        if format.ending == Ending::Mixed {
            return Err(ReadProblem::Engine(EditorError::Unsupported));
        }
        let bytes = match self {
            Self::Utf8 => format.encode(text),
            Self::Gb18030 => {
                let normalized = Format {
                    bom: false,
                    ..format
                }
                .encode(text);
                let utf8 = std::str::from_utf8(&normalized).expect("Format encodes UTF-8");
                let (encoded, _, had_errors) = encoding_rs::GB18030.encode(utf8);
                // Some compatibility mappings can encode without round-tripping.
                if had_errors
                    || encoding_rs::GB18030
                        .decode_without_bom_handling_and_without_replacement(&encoded)
                        .as_deref()
                        != Some(utf8)
                {
                    return Err(ReadProblem::MergeEncoding);
                }
                encoded.into_owned()
            }
            _ => return Err(ReadProblem::Engine(EditorError::Unsupported)),
        };
        if bytes.len() > jettyterm_files::EDITOR_MAX_BYTES {
            return Err(ReadProblem::Engine(EditorError::TooLarge));
        }
        Ok(bytes)
    }

    fn decode(self, bytes: &[u8]) -> Result<(String, Format, Self), ReadProblem> {
        let map_error = |reason| match reason {
            Format::BINARY_FILE => ReadProblem::Binary,
            _ => ReadProblem::Encoding,
        };
        let choice = match (self, Encoding::for_bom(bytes)) {
            (Self::Auto, Some((codec, _))) if codec != encoding_rs::UTF_8 => Self::Other(codec),
            (Self::Auto | Self::Utf8, bom) => match Format::decode(bytes) {
                Ok((text, format)) => return Ok((text, format, Self::Utf8)),
                Err(Format::UNSUPPORTED_ENCODING) if self == Self::Auto && bom.is_none() => {
                    Self::Gb18030
                }
                Err(error) => return Err(map_error(error)),
            },
            (choice, _) => choice,
        };
        let codec = match choice {
            Self::Gb18030 => encoding_rs::GB18030,
            Self::Other(codec) => codec,
            _ => unreachable!(),
        };
        if codec != encoding_rs::UTF_16LE && codec != encoding_rs::UTF_16BE && bytes.contains(&0) {
            return Err(ReadProblem::Binary);
        }
        let bom_len = Encoding::for_bom(bytes)
            .filter(|(detected, _)| *detected == codec)
            .map_or(0, |(_, len)| len);
        let decoded = codec
            .decode_without_bom_handling_and_without_replacement(&bytes[bom_len..])
            .ok_or(ReadProblem::Encoding)?;
        let (mut text, mut format) = Format::decode(decoded.as_bytes()).map_err(map_error)?;
        // Preserve a leading U+FEFF from decoded content. Only a BOM in the source bytes
        // is metadata.
        if format.bom {
            text.insert(0, '\u{feff}');
        }
        format.bom = bom_len != 0;
        Ok((text, format, choice))
    }
}

impl Revision {
    fn file_info(&self) -> (u64, Option<i64>) {
        match self {
            Self::Local(revision) => (
                revision.byte_len(),
                revision
                    .modified()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .and_then(|stamp| i64::try_from(stamp.as_secs()).ok()),
            ),
            Self::Sftp(revision) => (revision.byte_len(), Some(revision.modified_unix_seconds())),
        }
    }
}

struct Snapshot {
    text: String,
    format: Format,
    encoding: EncodingChoice,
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
        matches!(
            self.saved.encoding,
            EncodingChoice::Utf8 | EncodingChoice::Gb18030
        ) && self.saved.format.ending != Ending::Mixed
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
            Self::Local(path, bytes, revision) => {
                let result = match jettyterm_editor_ui::local_file::save(&path, &bytes, &revision) {
                    // Replacement has not touched the target. Recheck the
                    // revision and preserve the access metadata in place.
                    Err(local_file::LocalError::InPlaceRequired) => {
                        local_file::save_in_place(&path, &bytes, &revision)
                    }
                    result => result,
                };
                result
                    .map(Revision::Local)
                    .map_err(|error| ReadProblem::Engine(local_file::editor_error(error)))
            }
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
        self.label_with_local(|| self.host(cx))
    }

    fn label_with_local(&self, local: impl FnOnce() -> String) -> String {
        match self {
            Self::Local(path) => format!(
                "{} · {}",
                local(),
                crate::file_list::display_name(&path.to_string_lossy())
            ),
            Self::Sftp(file) => file.label(),
        }
    }

    fn path_text(&self) -> Option<&str> {
        match self {
            Self::Local(path) => path.to_str(),
            Self::Sftp(file) => Some(&file.path),
        }
    }

    fn with_path(&self, path: &str) -> Option<Self> {
        if path.len() > 4096 || path.contains(['\0', '\r', '\n']) {
            return None;
        }
        match self {
            Self::Local(_) if std::path::Path::new(path).is_absolute() => {
                Some(Self::Local(path.into()))
            }
            Self::Sftp(file) if path.starts_with('/') => {
                let mut file = file.clone();
                file.path = path.to_owned();
                Some(Self::Sftp(file))
            }
            _ => None,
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
        if !draft.writable() {
            return Err(ReadProblem::Engine(EditorError::Unsupported));
        }
        let bytes = draft
            .saved
            .encoding
            .encode(draft.saved.format, &draft.text)?;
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
    fn read_bytes(self) -> Result<(Vec<u8>, Revision), ReadProblem> {
        match self {
            Self::Local(path) => {
                local_file::read(&path).map(|(bytes, revision)| (bytes, Revision::Local(revision)))
            }
            Self::Sftp(reply) => reply
                .recv()
                .map_err(|_| ReadProblem::Interrupted)?
                .map(|file| (file.bytes, Revision::Sftp(file.revision))),
        }
        .map_err(ReadProblem::Engine)
    }

    fn read(self, choice: EncodingChoice) -> Result<Snapshot, ReadProblem> {
        let (bytes, revision) = self.read_bytes()?;
        let (text, format, encoding) = choice.decode(&bytes)?;
        Ok(Snapshot {
            text,
            format,
            encoding,
            revision,
        })
    }
}

struct LoadedPair {
    snapshots: [Snapshot; 2],
    elapsed: std::time::Duration,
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
    MergeEncoding,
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
                "Could not decode this file. Choose another encoding or use hex comparison for raw bytes.",
            ),
            Self::MergeEncoding => tr(
                cx,
                "remote-merge-encoding",
                "The destination encoding cannot preserve this text. Your drafts were kept.",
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

struct PathEdit {
    side: usize,
    input: Entity<InputState>,
    invalid: bool,
    _subscription: gpui::Subscription,
}

pub(crate) struct ComparisonPathsChanged;

pub(crate) struct RemoteComparison {
    files: [ComparisonSource; 2],
    path_edit: Option<PathEdit>,
    external: [Option<Revision>; 2],
    ignored_external: [Option<Revision>; 2],
    environment: Option<String>,
    focus: FocusHandle,
    loading: bool,
    error: Option<(usize, ReadProblem)>,
    encodings: [EncodingChoice; 2],
    elapsed: Option<std::time::Duration>,
    comparison: Option<ComparisonView>,
    rules: TextRules,
    updating_rules: bool,
    buffers: Option<[Entity<EditorState>; 2]>,
    show_files: bool,
    wrap: bool,
    editing: bool,
    inline_side: Option<usize>,
    inline_drag: bool,
    inspection_side: usize,
    left_share: f32,
    live_diff: Option<gpui::Task<()>>,
    live_diff_failed: bool,
    drafts: Option<[Draft; 2]>,
    undo: Vec<(usize, String)>,
    working: bool,
    generation: u64,
    notice: Option<MergeNotice>,
}

impl EventEmitter<ComparisonPathsChanged> for RemoteComparison {}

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
            path_edit: None,
            external: [None, None],
            ignored_external: [None, None],
            environment,
            focus: cx.focus_handle(),
            loading: false,
            error: None,
            encodings: [EncodingChoice::Auto; 2],
            elapsed: None,
            comparison: None,
            rules: TextRules::default(),
            updating_rules: false,
            buffers: None,
            show_files: false,
            wrap: false,
            editing: false,
            inline_side: None,
            inline_drag: false,
            inspection_side: 0,
            left_share: 0.5,
            live_diff: None,
            live_diff_failed: false,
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
        self.files
            .each_ref()
            .map(|file| Self::source_label(file, cx))
    }

    fn source_label(file: &ComparisonSource, cx: &App) -> String {
        file.label_with_local(|| tr(cx, "remote-compare-local", "Local"))
    }

    const CHANGE_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

    pub(crate) fn start_change_watch(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        is_current: impl Fn(&App) -> bool + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Self::CHANGE_CHECK_INTERVAL)
                    .await;
                let check = this.update_in(cx, |view, _, cx| {
                    (is_current(cx) && !view.loading && !view.working && view.drafts.is_some())
                        .then(|| {
                            (
                                view.generation,
                                view.files.each_ref().map(|file| file.start(cx).ok()),
                            )
                        })
                });
                let (generation, reads) = match check {
                    Ok(Some(check)) => check,
                    Ok(None) => continue,
                    Err(_) => break,
                };
                let revisions = blocking::unblock(move || {
                    reads.map(|read| {
                        read.and_then(|read| read.read_bytes().ok().map(|(_, revision)| revision))
                    })
                })
                .await;
                let prompt = this.update_in(cx, |view, window, cx| {
                    if !is_current(cx)
                        || view.generation != generation
                        || view.loading
                        || view.working
                        || window.has_active_dialog(cx)
                    {
                        return None;
                    }
                    view.record_external_changes(revisions);
                    view.open_external_change_dialog(window, cx)
                });
                let prompt = match prompt {
                    Ok(Some(prompt)) => prompt,
                    Ok(None) => continue,
                    Err(_) => break,
                };
                let reload = prompt.await.unwrap_or(false);
                if this
                    .update_in(cx, |view, window, cx| {
                        if view.generation != generation || view.loading || view.working {
                            return;
                        }
                        if reload {
                            // The popup already confirms discarding unsaved drafts when needed.
                            view.load_confirmed(window, cx);
                        } else {
                            view.ignore_external_changes();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn open_external_change_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<futures::channel::oneshot::Receiver<bool>> {
        let paths = self
            .external
            .iter()
            .enumerate()
            .filter(|(_, revision)| revision.is_some())
            .map(|(side, _)| self.files[side].label(cx))
            .collect::<Vec<_>>();
        if paths.is_empty() {
            return None;
        }
        Some(Self::open_confirmation(
            paths,
            ComparisonConfirmation::ExternalChange {
                dirty: self.dirty(),
            },
            window,
            cx,
        ))
    }

    pub(crate) fn open_discard_close_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> futures::channel::oneshot::Receiver<bool> {
        Self::open_confirmation(
            self.labels(cx).into(),
            ComparisonConfirmation::DiscardOnClose,
            window,
            cx,
        )
    }

    fn open_confirmation(
        paths: Vec<String>,
        kind: ComparisonConfirmation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> futures::channel::oneshot::Receiver<bool> {
        let (send, receive) = futures::channel::oneshot::channel();
        let decision = std::rc::Rc::new(std::cell::RefCell::new(Some(send)));
        window.open_dialog(cx, move |dialog, _, cx| {
            let cancel = decision.clone();
            let confirm = decision.clone();
            let dismiss = decision.clone();
            let (title, cancel_label, action, id, cancel_id, confirm_id) = match kind {
                ComparisonConfirmation::ExternalChange { dirty } => (
                    tr(
                        cx,
                        "remote-compare-external-change",
                        "Files changed outside this comparison. Reload?",
                    ),
                    tr(cx, "remote-compare-external-ignore", "Ignore"),
                    if dirty {
                        tr(
                            cx,
                            "remote-compare-external-discard-reload",
                            "Discard drafts and reload",
                        )
                    } else {
                        tr(cx, "remote-compare-external-reload", "Reload files")
                    },
                    "compare-external-dialog",
                    "compare-external-dialog-ignore",
                    "compare-external-dialog-reload",
                ),
                ComparisonConfirmation::DiscardOnClose => (
                    tr(
                        cx,
                        "remote-merge-discard-close",
                        "Discard the unsaved comparison drafts?",
                    ),
                    tr(cx, "remote-goto-cancel", "Cancel"),
                    tr(cx, "remote-discard", "Discard"),
                    "compare-discard-dialog",
                    "compare-discard-dialog-cancel",
                    "compare-discard-dialog-confirm",
                ),
                ComparisonConfirmation::SaveDraft { .. } => (
                    tr(cx, "remote-merge-confirm", "Save the draft to this file?"),
                    tr(cx, "remote-goto-cancel", "Cancel"),
                    tr(cx, "remote-save", "Save"),
                    "compare-save-dialog",
                    "compare-save-dialog-cancel",
                    "compare-save-dialog-confirm",
                ),
            };
            dialog
                .centered()
                .w(px(560.))
                .close_button(false)
                .overlay_closable(false)
                .title(title)
                .on_ok(|_, _, _| false)
                .on_close(move |_, _, _| {
                    if let Some(send) = dismiss.borrow_mut().take() {
                        let _ = send.send(false);
                    }
                })
                .child(
                    div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .flex()
                        .flex_col()
                        .gap_2()
                        .min_w_0()
                        .max_h(px(160.))
                        .overflow_y_scroll()
                        .children(paths.iter().map(|path| {
                            div()
                                .min_w_0()
                                .whitespace_normal()
                                .text_color(c(color::TEXT_SECONDARY))
                                .child(path.clone())
                        }))
                        .when(
                            matches!(kind, ComparisonConfirmation::ExternalChange { dirty: true }),
                            |d| {
                                d.child(div().text_color(c(color::TEXT)).child(tr(
                                    cx,
                                    "remote-compare-external-dirty",
                                    "Reloading will discard unsaved drafts.",
                                )))
                            },
                        ),
                )
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(div().debug_selector(move || cancel_id.into()).child(
                            Button::new(cancel_id).label(cancel_label).on_click(
                                move |_, window, cx| {
                                    if let Some(send) = cancel.borrow_mut().take() {
                                        let _ = send.send(false);
                                    }
                                    window.close_dialog(cx);
                                },
                            ),
                        ))
                        .child(
                            div().debug_selector(move || confirm_id.into()).child(
                                Button::new(confirm_id)
                                    .map(|button| {
                                        if matches!(
                                            kind,
                                            ComparisonConfirmation::ExternalChange { dirty: false }
                                                | ComparisonConfirmation::SaveDraft { prod: false }
                                        ) {
                                            button.primary()
                                        } else {
                                            button.danger()
                                        }
                                    })
                                    .label(action)
                                    .on_click(move |_, window, cx| {
                                        if let Some(send) = confirm.borrow_mut().take() {
                                            let _ = send.send(true);
                                        }
                                        window.close_dialog(cx);
                                    }),
                            ),
                        ),
                )
        });
        receive
    }

    fn record_external_changes(&mut self, revisions: [Option<Revision>; 2]) {
        let Some(drafts) = &self.drafts else { return };
        for (side, revision) in revisions.into_iter().enumerate() {
            // A failed check may be a temporary disconnect or an in-progress write.
            let Some(revision) = revision else { continue };
            let ignored = self.ignored_external[side].as_ref() == Some(&revision);
            if !ignored {
                self.ignored_external[side] = None;
            }
            self.external[side] =
                (revision != drafts[side].saved.revision && !ignored).then_some(revision);
        }
    }

    fn ignore_external_changes(&mut self) {
        for side in 0..2 {
            if let Some(revision) = self.external[side].take() {
                self.ignored_external[side] = Some(revision);
            }
        }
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
        self.path_edit = None;
        self.external = [None, None];
        self.ignored_external = [None, None];
        self.generation += 1;
        self.error = None;
        self.elapsed = None;
        let [left_encoding, right_encoding] = self.encodings;
        let started = std::time::Instant::now();
        self.notice = None;
        self.drafts = None;
        self.undo.clear();
        let workers = self.files.each_ref().map(|file| file.worker(cx));
        let filter = self.comparison.take().map(|view| view.filter());
        let rules = self.rules;
        self.buffers = None;
        self.live_diff.take();
        self.live_diff_failed = false;
        self.editing = false;
        self.inline_side = None;
        self.inline_drag = false;
        self.inspection_side = 0;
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
                let left = left.read(left_encoding).map_err(|err| (0, err))?;
                let right = right.read(right_encoding).map_err(|err| (1, err))?;
                let comparison =
                    Comparison::with_rules(left.text.clone(), right.text.clone(), rules).ok();
                Ok::<_, (usize, ReadProblem)>(LoadedPair {
                    snapshots: [left, right],
                    elapsed: started.elapsed(),
                    comparison,
                })
            })
            .await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.loading = false;
                match result {
                    Ok(pair) => {
                        view.elapsed = Some(pair.elapsed);
                        view.comparison = pair.comparison.map(|diff| {
                            let mut comparison = ComparisonView::new(diff);
                            if let Some(filter) = filter {
                                comparison.set_filter(filter);
                            }
                            comparison.set_wrap(view.wrap);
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
                                    .soft_wrap(view.wrap);
                                state.set_value(text, window, cx);
                                state.set_readonly(true, cx);
                                state
                            })
                        }));
                        for buffer in view.buffers.as_ref().unwrap() {
                            view.watch_draft(buffer, window, cx);
                        }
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

    fn swap_sides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working || self.live_diff.is_some() {
            return;
        }
        let Some(buffers) = &mut self.buffers else {
            return;
        };
        if self.path_edit.take().is_some() {
            self.focus.focus(window, cx);
        }
        self.files.swap(0, 1);
        self.external.swap(0, 1);
        self.ignored_external.swap(0, 1);
        self.encodings.swap(0, 1);
        buffers.swap(0, 1);
        self.inspection_side = 1 - self.inspection_side;
        self.inline_side = self.inline_side.map(|side| 1 - side);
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
        cx.emit(ComparisonPathsChanged);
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
        if self.working {
            return;
        }
        let format = drafts[target].saved.format;
        let encoding = drafts[target].saved.encoding;
        let mut texts = drafts.each_ref().map(|side| side.text.clone());
        texts[target] = text.clone();
        let rules = self.rules;
        self.working = true;
        self.notice = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = blocking::unblock(move || {
                let [left, right] = texts;
                encoding.encode(format, [&left, &right][target])?;
                Comparison::with_rules(left, right, rules)
                    .map_err(|_| ReadProblem::Engine(EditorError::TooLarge))
            })
            .await;
            let _ = this.update_in(cx, |view, window, cx| {
                view.working = false;
                match (result, &mut view.drafts, &view.buffers) {
                    (Ok(diff), Some(drafts), Some(buffers)) => {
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
                        comparison.set_wrap(view.wrap);
                        view.comparison = Some(comparison);
                        buffers[target].update(cx, |editor, cx| editor.set_value(text, window, cx));
                        view.generation += 1;
                    }
                    (Err(error @ ReadProblem::MergeEncoding), _, _) => {
                        view.notice = Some(MergeNotice::Failed(target, error));
                    }
                    _ => view.notice = Some(MergeNotice::Limit),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn update_rules(&mut self, rules: TextRules, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(drafts), Some(_)) = (&self.drafts, &self.comparison) else {
            return;
        };
        if self.loading || self.working || self.live_diff.is_some() || rules == self.rules {
            return;
        }
        let [left, right] = drafts.each_ref().map(|side| side.text.clone());
        self.working = true;
        self.updating_rules = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let diff = blocking::unblock(move || Comparison::with_rules(left, right, rules)).await;
            let _ = this.update_in(cx, |view, _, cx| {
                view.working = false;
                view.updating_rules = false;
                if let Ok(diff) = diff {
                    let mut comparison = ComparisonView::new(diff);
                    if let Some(previous) = &view.comparison {
                        let filter = previous.filter();
                        if filter != RowFilter::Minor || rules != TextRules::default() {
                            comparison.set_filter(filter);
                        }
                    }
                    comparison.set_wrap(view.wrap);
                    view.comparison = Some(comparison);
                    view.rules = rules;
                } else {
                    view.notice = Some(MergeNotice::Limit);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn rules_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let rules = self.rules;
        let active = rules != TextRules::default();
        let view = cx.entity().downgrade();
        div().debug_selector(|| "remote-diff-rules".into()).child(
            Button::new("remote-diff-rules")
                .small()
                .compact()
                .ghost()
                .when(active, |button| button.bg(c(color::RAISED)))
                .icon(gpui_component::Icon::empty().path("icons/gear.svg"))
                .label(tr(cx, "remote-diff-rules", "Rules"))
                .dropdown_caret(true)
                .disabled(self.loading || self.working)
                .dropdown_menu(move |menu, _, cx| {
                    let choices = [
                        (
                            "remote-diff-rule-trailing",
                            "Ignore trailing whitespace",
                            rules.ignore_trailing_whitespace,
                            TextRules {
                                ignore_trailing_whitespace: !rules.ignore_trailing_whitespace,
                                ..rules
                            },
                        ),
                        (
                            "remote-diff-rule-space",
                            "Ignore whitespace changes",
                            rules.ignore_whitespace_changes,
                            TextRules {
                                ignore_whitespace_changes: !rules.ignore_whitespace_changes,
                                ..rules
                            },
                        ),
                        (
                            "remote-diff-rule-case",
                            "Ignore case",
                            rules.ignore_case,
                            TextRules {
                                ignore_case: !rules.ignore_case,
                                ..rules
                            },
                        ),
                    ];
                    let item = |key, fallback, next| {
                        let view = view.clone();
                        PopupMenuItem::new(tr(cx, key, fallback)).on_click(move |_, window, cx| {
                            let _ = view.update(cx, |view, cx| view.update_rules(next, window, cx));
                        })
                    };
                    let menu =
                        choices
                            .into_iter()
                            .fold(menu, |menu, (key, label, checked, next)| {
                                menu.item(item(key, label, next).checked(checked))
                            });
                    menu.separator().item(
                        item(
                            "remote-diff-rule-reset",
                            "Reset rules",
                            TextRules::default(),
                        )
                        .disabled(!active),
                    )
                }),
        )
    }

    fn undo_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing || self.live_diff.is_some() || self.live_diff_failed {
            return;
        }
        if let Some((side, text)) = self.undo.last().cloned() {
            self.recompute(side, text, None, window, cx);
        }
    }

    fn save_from_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.buffers.as_ref().and_then(|buffers| {
            buffers
                .iter()
                .position(|buffer| buffer.read(cx).focus_handle(cx).is_focused(window))
        });
        let target = focused.unwrap_or_else(|| {
            match self
                .drafts
                .as_ref()
                .map(|drafts| drafts.each_ref().map(Draft::dirty))
            {
                Some([true, false]) => 0,
                Some([false, true]) => 1,
                _ => self.inspection_side,
            }
        });
        self.save_changes(target, window, cx);
    }

    fn save_changes(&mut self, target: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.working
            || !self
                .drafts
                .as_ref()
                .is_some_and(|sides| sides[target].writable() && sides[target].dirty())
        {
            return;
        }
        let remote_prompt = match &self.files[target] {
            source @ ComparisonSource::Sftp(file) => {
                let prod = source
                    .environment()
                    .is_some_and(jettyterm_sessions::is_prod_env)
                    || file
                        .live_connection(cx)
                        .is_some_and(|conn| conn.read(cx).is_prod());
                let label = format!(
                    "{}{}",
                    if prod { "PROD · " } else { "" },
                    Self::source_label(source, cx),
                );
                Some(Self::open_confirmation(
                    vec![label],
                    ComparisonConfirmation::SaveDraft { prod },
                    window,
                    cx,
                ))
            }
            ComparisonSource::Local(_) => None,
        };
        self.working = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            if let Some(prompt) = remote_prompt
                && !prompt.await.unwrap_or(false)
            {
                let _ = this.update_in(cx, |view, _, cx| {
                    view.working = false;
                    cx.notify();
                });
                return;
            }

            let job = this
                .update_in(cx, |view, _, cx| {
                    view.drafts.as_ref().map(|drafts| {
                        let draft = &drafts[target];
                        (
                            view.files[target].start_write(draft, cx),
                            draft.text.clone(),
                        )
                    })
                })
                .ok()
                .flatten();
            let Some((job, submitted)) = job else { return };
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
                            draft.saved.text = submitted;
                        }
                        view.external[target] = None;
                        view.ignored_external[target] = None;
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

    fn can_change_path(&self) -> bool {
        !self.loading && !self.working && !self.dirty()
    }

    fn begin_path_edit(&mut self, side: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_path() {
            return;
        }
        let path = self.files[side].path_text().unwrap_or_default().to_owned();
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            if !path.contains(['\r', '\n']) {
                input.set_value(path, window, cx);
            }
            input
        });
        let subscription = cx.subscribe_in(&input, window, |view, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                view.apply_path_edit(window, cx);
            }
        });
        input.focus_handle(cx).focus(window, cx);
        self.path_edit = Some(PathEdit {
            side,
            input,
            invalid: false,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn cancel_path_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.path_edit = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn apply_path_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_change_path() {
            return;
        }
        let Some(edit) = self.path_edit.as_mut() else {
            return;
        };
        let side = edit.side;
        let path = edit.input.read(cx).value();
        let Some(source) = self.files[side].with_path(&path) else {
            edit.invalid = true;
            cx.notify();
            return;
        };
        let changed = self.files[side].path_text() != Some(path.as_ref());
        self.cancel_path_edit(window, cx);
        if changed {
            self.files[side] = source;
            self.encodings[side] = EncodingChoice::Auto;
            cx.emit(ComparisonPathsChanged);
            self.load_confirmed(window, cx);
        }
    }

    fn source_control(
        &self,
        side: usize,
        label: &str,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let enabled = self.can_change_path();
        if let Some(edit) = self.path_edit.as_ref().filter(|edit| edit.side == side) {
            let focused = edit.input.focus_handle(cx).is_focused(window);
            return div()
                .flex()
                .flex_col()
                .gap_1()
                .capture_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        view.cancel_path_edit(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(
                    div().flex().items_center().gap_1()
                        .child(
                            crate::text_input::field_box(div().id(("compare-path-input", side))
                                .debug_selector(move || format!("compare-path-input-{side}")), focused, focused)
                                .flex_1().min_w_0().px_0()
                                .child(Input::new(&edit.input).appearance(false).disabled(!enabled).text_color(c(color::TEXT))),
                        )
                        .child(view_button("remote-compare-apply-path", "Apply", enabled, cx, Self::apply_path_edit))
                        .child(view_button("remote-goto-cancel", "Cancel", true, cx, Self::cancel_path_edit)),
                )
                .when(edit.invalid, |d| d.child(div().text_color(c(color::ERROR)).child(tr(
                    cx, "compare-home-drop-invalid",
                    "This path cannot be entered. Use an absolute path of at most 4096 bytes on one line.",
                ))))
                .into_any_element();
        }
        let hint = if enabled {
            tr(cx, "remote-compare-edit-path", "Edit path")
        } else {
            tr(
                cx,
                "remote-compare-edit-path-disabled",
                "Finish the current operation or resolve unsaved drafts before changing paths.",
            )
        };
        div()
            .id(("compare-path-edit", side))
            .debug_selector(move || format!("compare-path-edit-{side}"))
            .flex()
            .items_center()
            .gap_2()
            .min_w_0()
            .px_2()
            .py_1()
            .rounded_sm()
            .border_1()
            .border_color(c(color::BORDER))
            .bg(c(color::SURFACE))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label.to_owned()),
            )
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(c(color::HOVER)))
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(hint.clone()),
                    )
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.begin_path_edit(side, window, cx)
                    }))
            })
            .tooltip(crate::files_panel::tip(format!("{label}\n{hint}"), &[]))
            .into_any_element()
    }

    fn set_encoding(
        &mut self,
        side: usize,
        encoding: EncodingChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.loading && !self.working && !self.dirty() && self.encodings[side] != encoding {
            self.encodings[side] = encoding;
            self.load(window, cx);
        }
    }

    fn encoding_details(&self, side: usize, cx: &Context<Self>) -> gpui::AnyElement {
        let snapshot = self.drafts.as_ref().map(|drafts| &drafts[side].saved);
        let choice = self.encodings[side];
        let editable = !self.loading && !self.working && !self.dirty();
        let encoding = snapshot.map_or_else(
            || choice.label(cx),
            |snapshot| {
                let label = snapshot.encoding.label(cx);
                if snapshot.format.bom {
                    format!("{label} BOM")
                } else {
                    label
                }
            },
        );
        let hint = if editable {
            tr(cx, "remote-compare-choose-encoding", "Choose file encoding")
        } else {
            tr(
                cx,
                "remote-compare-encoding-disabled",
                "Encoding can be changed when both drafts are clean and the comparison is idle.",
            )
        };
        div()
            .px_3()
            .py_1()
            .flex()
            .flex_col()
            .gap_1()
            .border_t_1()
            .border_color(c(color::BORDER))
            .text_xs()
            .text_color(c(color::TEXT_SECONDARY))
            .bg(c(color::SURFACE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .when_some(snapshot, |d, snapshot| {
                        let (bytes, modified) = snapshot.revision.file_info();
                        let ending = if !snapshot.text.contains('\n') {
                            tr(cx, "remote-compare-no-line-ending", "No line breaks")
                        } else {
                            match snapshot.format.ending {
                                Ending::Lf => "LF".to_owned(),
                                Ending::Crlf => "CRLF".to_owned(),
                                Ending::Cr => "CR".to_owned(),
                                Ending::Mixed => {
                                    tr(cx, "remote-compare-mixed-endings", "Mixed line endings")
                                }
                            }
                        };
                        d.when_some(
                            modified.and_then(|time| jiff::Timestamp::from_second(time).ok()),
                            |d, timestamp| {
                                d.child(
                                    timestamp
                                        .to_zoned_datetime(jiff::tz::TimeZone::system())
                                        .strftime("%Y-%m-%d %H:%M:%S")
                                        .to_string(),
                                )
                            },
                        )
                        .child(
                            tr(cx, "remote-compare-byte-count", "%bytes% bytes")
                                .replace("%bytes%", &bytes.to_string()),
                        )
                        .child(ending)
                    })
                    .child(
                        div()
                            .debug_selector(move || format!("compare-encoding-{side}"))
                            .child(
                                Button::new(("compare-encoding", side))
                                    .small()
                                    .compact()
                                    .ghost()
                                    .label(encoding)
                                    .dropdown_caret(true)
                                    .tooltip(hint)
                                    .disabled(!editable)
                                    .dropdown_menu({
                                        let view = cx.entity().downgrade();
                                        move |menu, window, cx| {
                                            let build_item = |encoding, label| {
                                                let view = view.clone();
                                                PopupMenuItem::new(label)
                                                    .checked(encoding == choice)
                                                    .on_click(move |_, window, cx| {
                                                        let _ = view.update(cx, |view, cx| {
                                                            view.set_encoding(
                                                                side, encoding, window, cx,
                                                            );
                                                        });
                                                    })
                                            };
                                            let mut menu = menu
                                                .scrollable(true)
                                                .max_h(
                                                    (window.viewport_size().height * 0.65)
                                                        .min(px(480.)),
                                                )
                                                .item(build_item(
                                                    EncodingChoice::Auto,
                                                    EncodingChoice::Auto.label(cx),
                                                ));
                                            for group in ENCODING_GROUPS {
                                                menu = menu.separator();
                                                let name =
                                                    tr(cx, group.label_key, group.label_fallback);
                                                for &encoding in group.choices {
                                                    let label =
                                                        format!("{name} ({})", encoding.label(cx));
                                                    menu = menu.item(build_item(encoding, label));
                                                }
                                            }
                                            menu
                                        }
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn status_bar(&self, cx: &App) -> impl IntoElement {
        let progress = self.working.then(|| {
            if self.updating_rules {
                tr(
                    cx,
                    "remote-diff-rules-working",
                    "Updating comparison rules…",
                )
            } else {
                tr(cx, "remote-merge-working", "Merge operation in progress…")
            }
        });
        let notice = progress.clone().or_else(|| self.notice(cx));
        div()
            .id("compare-result-status")
            .debug_selector(|| "compare-result-status".into())
            .flex()
            .items_center()
            .flex_none()
            .gap_3()
            .px_3()
            .py_1()
            .border_t_1()
            .border_color(c(color::BORDER))
            .bg(c(color::SURFACE))
            .text_xs()
            .text_color(c(color::TEXT_SECONDARY))
            .child(div().max_w_full().child(self.comparison.as_ref().map_or_else(
                || {
                    tr(
                        cx,
                        "remote-diff-too-many-lines",
                        "Comparison limit reached · showing the full files",
                    )
                },
                |comparison| comparison.status(cx),
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(
                        notice.is_none()
                            && self.comparison.is_some()
                            && self.drafts.as_ref().is_some_and(|sides| {
                                sides.iter().any(|side| !side.writable())
                            }),
                        |d| {
                            d.debug_selector(|| "compare-merge-limitation".into())
                                .child(tr(
                                    cx,
                                    "remote-merge-unsupported",
                                    "Merge requires a writable UTF-8 or GB18030 destination without mixed line endings.",
                                ))
                        },
                    )
                    .when_some(notice, |d, notice| {
                        d.child(
                            div()
                                .id("compare-merge-notice")
                                .debug_selector(|| "compare-merge-notice".into())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .when(progress.is_some(), |d| {
                                    d.debug_selector(|| "compare-operation-progress".into())
                                })
                                .when(progress.is_none() && matches!(self.notice, Some(MergeNotice::Failed(..))), |d| {
                                    d.text_color(c(color::ERROR))
                                })
                                .tooltip(crate::files_panel::tip(notice.clone(), &[]))
                                .child(notice),
                        )
                    }),
            )
            .when_some(self.elapsed, |d, elapsed| {
                d.child(
                    div().flex_none().child(
                        tr(cx, "remote-compare-elapsed", "Load time: %time% s")
                            .replace("%time%", &format!("{:.2}", elapsed.as_secs_f64())),
                    ),
                )
            })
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
                Self::source_label(&self.files[*side], cx),
                if matches!(self.files[*side], ComparisonSource::Local(_)) {
                    tr(cx, "local-compare-saved", "Saved")
                } else {
                    tr(cx, "remote-merge-saved", "Draft saved")
                }
            ),
            MergeNotice::Failed(side, error) => {
                let local = matches!(self.files[*side], ComparisonSource::Local(_));
                let reason = match error {
                    ReadProblem::Engine(EditorError::Conflict) if local => tr(
                        cx,
                        "local-compare-conflict",
                        "The file changed outside this comparison. Your edits were kept.",
                    ),
                    ReadProblem::Engine(EditorError::UnsafePath | EditorError::Unsupported)
                        if local =>
                    {
                        tr(
                            cx,
                            "local-compare-unsafe",
                            "The destination cannot be replaced safely. Your edits were kept.",
                        )
                    }
                    ReadProblem::Engine(EditorError::TooLarge) => error.label(cx),
                    ReadProblem::Engine(_) | ReadProblem::Interrupted if local => tr(
                        cx,
                        "local-compare-unconfirmed",
                        "Save was not confirmed. Your edits were kept. Check the destination before trying again.",
                    ),
                    ReadProblem::MergeEncoding if local => tr(
                        cx,
                        "local-compare-encoding",
                        "The destination encoding cannot preserve this text. Your edits were kept.",
                    ),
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
                format!("{} · {reason}", Self::source_label(&self.files[*side], cx))
            }
        };
        Some(notice)
    }

    fn draft_actions(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let dirty = self.dirty();
        let local_dirty = self.drafts.as_ref().is_some_and(|drafts| {
            (0..2).any(|side| {
                matches!(self.files[side], ComparisonSource::Local(_)) && drafts[side].dirty()
            })
        });
        let local_only = self
            .files
            .iter()
            .all(|file| matches!(file, ComparisonSource::Local(_)));
        let can_edit = !self.editing && (0..2).any(|side| self.draft_writable(side));
        let can_undo = !self.undo.is_empty() && !self.editing;
        (dirty || can_edit || can_undo).then(|| {
            div()
                .debug_selector(|| "compare-draft-actions".into())
                .ml_auto()
                .max_w_full()
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .justify_end()
                .gap_2()
                .when(dirty, |d| {
                    d.child(
                        div()
                            .debug_selector(|| "compare-draft-unsaved".into())
                            .px_2()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(if local_dirty {
                                tr(cx, "local-compare-unsaved", "Unsaved changes")
                            } else {
                                tr(cx, "remote-merge-unsaved", "Unsaved drafts")
                            }),
                    )
                })
                .children(
                    self.drafts
                        .iter()
                        .flat_map(|drafts| drafts.iter().enumerate())
                        .filter(|(_, draft)| draft.dirty())
                        .map(|(side, _)| {
                            let (id, label) = match (&self.files[side], side) {
                                (ComparisonSource::Local(_), 0) => {
                                    ("local-compare-save-left", "Save left file")
                                }
                                (ComparisonSource::Local(_), _) => {
                                    ("local-compare-save-right", "Save right file")
                                }
                                (_, 0) => ("remote-merge-save-left", "Save left draft"),
                                _ => ("remote-merge-save-right", "Save right draft"),
                            };
                            view_button(
                                id,
                                label,
                                !self.working,
                                cx,
                                move |view: &mut Self, window, cx| {
                                    view.save_changes(side, window, cx)
                                },
                            )
                        }),
                )
                .when(can_undo, |d| {
                    d.child(view_button(
                        "remote-merge-undo",
                        "Undo merge",
                        !self.working,
                        cx,
                        Self::undo_merge,
                    ))
                })
                .when(can_edit, |d| {
                    let (key, label) = if local_only {
                        ("local-compare-edit", "Edit files")
                    } else {
                        ("remote-compare-edit", "Edit drafts")
                    };
                    d.child(view_button(
                        key,
                        label,
                        !self.working,
                        cx,
                        Self::edit_drafts,
                    ))
                })
        })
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

    fn left_share(&self) -> f32 {
        self.left_share
    }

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
        !self.working && !self.editing && self.live_diff.is_none() && !self.live_diff_failed
    }

    fn inspectable(&self) -> bool {
        true
    }

    fn code_cell(
        &self,
        side: usize,
        line: Option<usize>,
        text: &str,
        code: gpui::StyledText,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        if let Some(line) = line.filter(|_| self.buffers.is_some()) {
            self.inline_line(side, line, text, code, cx)
        } else {
            code.into_any_element()
        }
    }

    fn inspect_line(
        &mut self,
        side: usize,
        line: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inspection_side = side;
        if let Some(diff) = &mut self.comparison
            && let Some(line) = line
        {
            diff.inspect(side, line);
        }
        self.inline_side = None;
        self.inline_drag = false;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn merge_block(
        &mut self,
        block: usize,
        target: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.working
            && self.live_diff.is_none()
            && !self.live_diff_failed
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
            .key_context("FileComparison")
            .on_action(cx.listener(|view, _: &SaveComparisonDraft, window, cx| {
                view.save_from_keyboard(window, cx);
            }))
            .capture_any_mouse_up(cx.listener(|view, _, _, _| view.inline_drag = false))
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
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .bg(c(color::SURFACE))
                    .border_b_1()
                    .border_color(c(color::BORDER))
                    .when(prod, |d| {
                        d.child(div().px_2().text_color(c(color::PROD_TEXT)).child("PROD"))
                    })
                    .when(!self.show_files, |d| {
                        d.children(self.comparison.as_ref().map(|comparison| {
                            comparison.filter_buttons(self.rules != TextRules::default(), cx)
                        }))
                    })
                    .child(view_button(
                        "remote-compare-reload",
                        "Reload",
                        !self.loading && !self.working,
                        cx,
                        Self::load,
                    ))
                    .child(view_button(
                        "remote-compare-swap",
                        "Swap sides",
                        self.buffers.is_some() && !self.working && self.live_diff.is_none(),
                        cx,
                        Self::swap_sides,
                    ))
                    .when(self.comparison.is_some() && !self.show_files, |d| {
                        d.child(self.rules_menu(cx))
                    })
                    .when(!self.show_files, |d| {
                        d.children(
                            self.comparison
                                .as_ref()
                                .map(|comparison| comparison.navigation(cx)),
                        )
                    })
                    .when(self.comparison.is_some() || self.editing, |d| {
                        let (id, text) = if self.show_files {
                            if self.editing && self.comparison.is_none() {
                                ("remote-compare-stop-editing", "Finish editing")
                            } else {
                                ("remote-compare-show-diff", "Back to comparison")
                            }
                        } else {
                            ("remote-compare-show-files", "View full files")
                        };
                        d.child(view_button(
                            id,
                            text,
                            !self.working && self.live_diff.is_none(),
                            cx,
                            |view: &mut Self, window, cx| {
                                if view.editing {
                                    view.editing = false;
                                    view.show_files = view.comparison.is_none();
                                    if let (Some(diff), Some(buffers)) =
                                        (&mut view.comparison, &view.buffers)
                                    {
                                        let side = view.inspection_side;
                                        let line = buffers[side].read(cx).cursor_position().line;
                                        diff.inspect(side, line as usize);
                                    }
                                    view.focus.focus(window, cx);
                                } else {
                                    view.inline_side = None;
                                    view.focus.focus(window, cx);
                                    view.show_files = !view.show_files;
                                }
                                cx.notify();
                            },
                        ))
                    })
                    .when(self.buffers.is_some(), |d| {
                        d.child(comparison_button(
                            "remote-compare-wrap",
                            "Word wrap",
                            true,
                            self.wrap,
                            cx,
                            |view: &mut Self, window, cx| {
                                view.wrap = !view.wrap;
                                if let Some(comparison) = &mut view.comparison {
                                    comparison.set_wrap(view.wrap);
                                }
                                if let Some(buffers) = &view.buffers {
                                    for buffer in buffers {
                                        buffer.update(cx, |editor, cx| {
                                            editor.set_soft_wrap(view.wrap, window, cx);
                                        });
                                    }
                                }
                                cx.notify();
                            },
                        ))
                    })
                    .children(self.draft_actions(cx)),
            );

        if self.live_diff.is_some() && self.show_files {
            view = view.child(div().px_3().child(tr(
                cx,
                "remote-compare-updating-drafts",
                "Updating draft comparison…",
            )));
        }
        let details = [0, 1].map(|side| Some(self.encoding_details(side, cx)));
        let controls =
            [0, 1].map(|side| Some(self.source_control(side, &labels[side], window, cx)));
        let show_diff =
            !self.loading && self.error.is_none() && !self.show_files && self.comparison.is_some();
        let header = comparison_headers_with_overview(
            labels.clone(),
            details,
            controls,
            show_diff,
            self.left_share,
        );
        if let Some(comparison) = self.comparison.as_ref().filter(|_| show_diff) {
            return view
                .children(self.inline_keyboard_host())
                .child(self.resizable_panes(
                    true,
                    comparison.render_with_header(
                        COMPARISON_FONT_SIZE,
                        header,
                        self.merge_targets(),
                        cx,
                    ),
                    cx,
                ))
                .children(self.inspection_footer(true, cx))
                .child(self.status_bar(cx));
        }

        if self.loading {
            return view.child(header).child(div().p_3().child(tr(
                cx,
                "remote-compare-loading",
                "Reading both files…",
            )));
        }
        if let Some((side, error)) = &self.error {
            let label = error.label(cx);
            return view.child(header).child(
                div()
                    .p_3()
                    .text_color(c(color::ERROR))
                    .child(format!("{} · {label}", labels[*side])),
            );
        }
        if let Some(buffers) = &self.buffers {
            let editors = div().flex().flex_1().min_h_0().overflow_hidden().children(
                buffers.iter().enumerate().map(|(index, buffer)| {
                    comparison_column(index, self.left_share)
                        .debug_selector(move || format!("compare-editor-pane-{index}"))
                        .min_h_0()
                        .h_full()
                        .when(index == 1, |d| {
                            d.border_l_1().border_color(c(color::BORDER))
                        })
                        .child(editor(
                            buffer,
                            13.,
                            !self.editing || self.working || !self.draft_writable(index),
                        ))
                }),
            );
            view = view
                .child(
                    self.resizable_panes(
                        false,
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .child(header)
                            .child(editors),
                        cx,
                    ),
                )
                .children(self.inspection_footer(false, cx))
                .child(self.status_bar(cx));
        } else {
            view = view.child(header);
        }
        view
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn open_comparison_with_dialogs(
        cx: &mut gpui::TestAppContext,
        sources: [ComparisonSource; 2],
    ) -> (Entity<RemoteComparison>, &mut gpui::VisualTestContext) {
        let mut comparison = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| RemoteComparison::new(sources, window, cx));
            comparison = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        (comparison.unwrap(), cx)
    }

    #[gpui::test]
    fn comparison_divider_resizes_headers_diff_and_editors(cx: &mut gpui::TestAppContext) {
        use super::super::integration_tests::wait;
        use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, point};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let files = ["left.txt", "right.txt"].map(|name| root.join(name));
        std::fs::write(&files[0], "left\n").unwrap();
        std::fs::write(&files[1], "right\n").unwrap();
        cx.executor().allow_parking();
        cx.update(super::super::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            RemoteComparison::new(files.map(ComparisonSource::Local), window, cx)
        });
        cx.simulate_resize(gpui::size(px(1180.), px(620.)));
        wait(cx, |cx| view.read_with(cx, |view, _| !view.loading));
        cx.run_until_parked();
        let divider = cx.debug_bounds("compare-divider").unwrap();
        let start = divider.center();
        let right = cx.debug_bounds("comparison-right-source").unwrap();
        let row = cx.debug_bounds("compare-inspect-1-0").unwrap();
        let footer = cx.debug_bounds("compare-line-position-1").unwrap();
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: start,
            click_count: 1,
            modifiers: Modifiers::none(),
            first_mouse: false,
        });
        for delta in [20., 85., 160., 200.] {
            cx.simulate_mouse_move(
                point(start.x + px(delta), start.y),
                MouseButton::Left,
                Modifiers::none(),
            );
            cx.run_until_parked();
        }
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: point(start.x + px(200.), start.y),
            click_count: 1,
            modifiers: Modifiers::none(),
        });
        cx.run_until_parked();
        let dx = cx.debug_bounds("compare-divider").unwrap().center().x - start.x;
        assert!(dx > px(150.), "divider moved {dx:?}");
        for (id, before) in [
            ("comparison-right-source", right),
            ("compare-inspect-1-0", row),
            ("compare-line-position-1", footer),
        ] {
            let moved = cx.debug_bounds(id).unwrap().left() - before.left();
            assert!(
                (moved - dx).abs() <= px(2.),
                "{id} moved {moved:?}, expected {dx:?}"
            );
        }
        let share = view.read_with(cx, |view, _| view.left_share);
        let edit = cx.debug_bounds("local-compare-edit").unwrap().center();
        cx.simulate_click(edit, Modifiers::none());
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.editing && view.left_share == share));
        let split = cx.debug_bounds("compare-divider").unwrap().center();
        let pane = cx.debug_bounds("compare-editor-pane-1").unwrap();
        assert!((pane.left() - split.x).abs() <= px(2.));
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: split,
            click_count: 2,
            modifiers: Modifiers::none(),
            first_mouse: false,
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.left_share), 0.5);
    }

    #[gpui::test]
    fn comparison_overview_drags_the_viewport_in_both_wrap_modes(cx: &mut gpui::TestAppContext) {
        use super::super::integration_tests::wait;
        use gpui::{
            Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
            VisualTestContext, point, size,
        };

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let files = ["left.txt", "right.txt"].map(|name| root.join(name));
        let shared = (1..160)
            .map(|i| format!("{i:03} {}\n", "shared text ".repeat(14)))
            .collect::<String>();
        std::fs::write(&files[0], format!("start left\n{shared}end left\n")).unwrap();
        std::fs::write(&files[1], format!("start right\n{shared}end right\n")).unwrap();
        cx.executor().allow_parking();
        cx.update(super::super::init);
        let (view, cx) = open_comparison_with_dialogs(cx, files.map(ComparisonSource::Local));
        cx.simulate_resize(size(px(1000.), px(540.)));
        wait(cx, |cx| view.read_with(cx, |view, _| !view.loading));
        let viewport = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.test_overview_viewport())
                .unwrap()
        };
        for wrap in [false, true] {
            cx.run_until_parked();
            if wrap {
                let button = cx.debug_bounds("remote-compare-wrap").unwrap();
                cx.simulate_click(button.center(), Modifiers::none());
                cx.run_until_parked();
            }
            let rail = cx.debug_bounds("remote-diff-overview").unwrap();
            let initial = viewport(cx);
            assert_eq!(initial.start, 0.);
            let start = point(rail.center().x, rail.top() + px(6.));
            let outside = point(rail.right() + px(50.), rail.center().y);
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                click_count: 1,
                modifiers: Modifiers::none(),
                first_mouse: false,
            });
            cx.simulate_event(MouseMoveEvent {
                position: outside,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            });
            cx.run_until_parked();
            let middle = viewport(cx);
            assert!(
                (70. ..85.).contains(&middle.start),
                "{middle:?}, wrap={wrap}"
            );
            let left = cx.debug_bounds("compare-inspect-0-80").unwrap();
            let right = cx.debug_bounds("compare-inspect-1-80").unwrap();
            assert_eq!(left.top(), right.top());
            let bottom = point(outside.x, rail.bottom() + px(30.));
            cx.simulate_event(MouseMoveEvent {
                position: bottom,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::none(),
            });
            cx.run_until_parked();
            assert_eq!(viewport(cx).end, 161.);
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: bottom,
                click_count: 1,
                modifiers: Modifiers::none(),
            });
            cx.run_until_parked();
            let released = viewport(cx);
            cx.simulate_event(MouseMoveEvent {
                position: start,
                ..Default::default()
            });
            cx.run_until_parked();
            assert_eq!(viewport(cx), released);
            assert_eq!(
                view.read_with(cx, |view, _| view.test_position()),
                Some((Some(0), 2))
            );
            cx.simulate_click(
                point(rail.center().x, rail.bottom() - px(2.)),
                Modifiers::none(),
            );
            cx.run_until_parked();
            assert_eq!(
                view.read_with(cx, |view, _| view.test_position()),
                Some((Some(1), 2))
            );
            cx.simulate_click(start, Modifiers::none());
            cx.run_until_parked();
            assert_eq!(viewport(cx).start, 0.);
        }
    }

    #[gpui::test]
    fn comparison_word_wrap_keeps_rows_aligned_and_editable(cx: &mut gpui::TestAppContext) {
        use super::super::integration_tests::wait;
        use gpui::{Modifiers, VisualTestContext, point};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let files = ["left.txt", "right.txt"].map(|name| root.join(name));
        let shared = (0..60).map(|n| format!("shared {n}\n")).collect::<String>();
        let left = format!("{}\n{shared}last left\n", "中文 long line ".repeat(45));
        let right = format!("short\n{shared}last right\n");
        for (path, text) in files.iter().zip([&left, &right]) {
            std::fs::write(path, text).unwrap();
        }
        cx.executor().allow_parking();
        cx.update(super::super::init);
        let (view, cx) =
            open_comparison_with_dialogs(cx, files.clone().map(ComparisonSource::Local));
        cx.simulate_resize(gpui::size(px(1100.), px(620.)));
        wait(cx, |cx| view.read_with(cx, |view, _| !view.loading));
        let click = |cx: &mut VisualTestContext, id| {
            cx.run_until_parked();
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            cx.simulate_click(bounds.center(), Modifiers::none());
            cx.run_until_parked();
        };
        cx.run_until_parked();
        let original = cx.debug_bounds("compare-edit-0-0").unwrap().size.height;
        click(cx, "remote-compare-wrap");
        let wrapped = cx.debug_bounds("compare-edit-0-0").unwrap();
        assert!(wrapped.size.height >= original * 3., "{wrapped:?}");
        assert_eq!(
            cx.debug_bounds("compare-inspect-0-1").unwrap().top(),
            cx.debug_bounds("compare-inspect-1-1").unwrap().top(),
        );
        let right_short = cx.debug_bounds("compare-edit-1-0").unwrap();
        assert_eq!(wrapped.top(), right_short.top());
        let row = cx.debug_bounds("compare-inspect-0-1").unwrap().top();
        cx.simulate_resize(gpui::size(px(800.), px(620.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("compare-inspect-0-1").unwrap().top() > row);
        let wrapped = cx.debug_bounds("compare-edit-0-0").unwrap();
        cx.simulate_click(
            point(wrapped.left() + px(4.), wrapped.top() + original * 1.5),
            Modifiers::none(),
        );
        cx.run_until_parked();
        let buffer = view.read_with(cx, |view, _| {
            assert!(!view.show_files);
            view.buffers.as_ref().unwrap()[0].clone()
        });
        let offset = buffer.read_with(cx, |editor, _| editor.cursor());
        assert!(offset > 10 && offset < left.find('\n').unwrap());
        cx.simulate_keystrokes("unknown->Z");
        let mut edited = left.clone();
        edited.insert(offset, 'Z');
        assert_eq!(
            buffer.read_with(cx, |editor, _| editor.text().to_string()),
            edited
        );
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(160));
        wait(cx, |cx| {
            view.read_with(cx, |view, _| view.live_diff.is_none())
        });
        click(cx, "remote-diff-next");
        assert!(cx.debug_bounds("compare-inspect-0-61").is_some());
        click(cx, "remote-diff-previous");
        click(cx, "remote-compare-wrap");
        assert_eq!(
            cx.debug_bounds("compare-edit-0-0").unwrap().size.height,
            original
        );
        assert_eq!(std::fs::read_to_string(&files[0]).unwrap(), left);
        assert_eq!(std::fs::read_to_string(&files[1]).unwrap(), right);
    }

    #[gpui::test]
    fn comparison_selects_multiline_text_and_scrolls_each_pane(cx: &mut gpui::TestAppContext) {
        use super::super::integration_tests::wait;
        use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, point};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let files = ["left.txt", "right.txt"].map(|name| root.join(name));
        let left = format!("first\n\nthird\n{}\n", "left ".repeat(100));
        let right = format!("first\n\nthird\n{}\n", "right ".repeat(100));
        let mixed = right.replacen('\n', "\r\n", 1);
        for (path, text) in files.iter().zip([&left, &mixed]) {
            std::fs::write(path, text).unwrap();
        }
        cx.executor().allow_parking();
        cx.update(super::super::init);
        let (view, cx) = open_comparison_with_dialogs(cx, files.map(ComparisonSource::Local));
        cx.simulate_resize(gpui::size(px(1100.), px(620.)));
        wait(cx, |cx| view.read_with(cx, |view, _| !view.loading));
        cx.run_until_parked();
        let buffers = view.read_with(cx, |view, _| view.buffers.clone().unwrap());
        let mut at_start = |id| {
            let row = cx.debug_bounds(id).unwrap();
            point(row.left() + px(1.), row.center().y)
        };
        let first = at_start("compare-edit-0-0");
        let third = at_start("compare-edit-0-2");
        for (start, end, reversed) in [(first, third, false), (third, first, true)] {
            cx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                click_count: 1,
                modifiers: Modifiers::none(),
                first_mouse: false,
            });
            cx.run_until_parked();
            cx.simulate_event(MouseMoveEvent {
                pressed_button: Some(MouseButton::Left),
                position: end,
                modifiers: Modifiers::none(),
            });
            cx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position: end,
                modifiers: Modifiers::none(),
                click_count: 1,
            });
            cx.run_until_parked();
            buffers[0].read_with(cx, |editor, _| {
                assert_eq!(editor.selected_range(), 0..7);
                assert_eq!(editor.is_selection_reversed(), reversed);
            });
        }
        cx.simulate_keystrokes("ctrl-a");
        assert_eq!(
            buffers[0].read_with(cx, |s, _| s.selected_range()),
            0..left.len()
        );
        assert_eq!(buffers[1].read_with(cx, |s, _| s.selected_range()), 0..0);
        let track = cx.debug_bounds("compare-horizontal-scroll-1").unwrap();
        let gutter = cx.debug_bounds("compare-inspect-1-3").unwrap();
        let code = cx.debug_bounds("compare-edit-1-3").unwrap();
        let thumb = point(track.left() + px(20.), track.center().y);
        let end = point(track.right() - px(8.), track.center().y);
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: thumb,
            click_count: 1,
            modifiers: Modifiers::none(),
            first_mouse: false,
        });
        cx.simulate_event(MouseMoveEvent {
            pressed_button: Some(MouseButton::Left),
            position: end,
            modifiers: Modifiers::none(),
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: end,
            click_count: 1,
            modifiers: Modifiers::none(),
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let diff = view.comparison.as_ref().unwrap();
            assert_eq!(diff.test_horizontal_offset(0), px(0.));
            assert!(diff.test_horizontal_offset(1) < px(0.));
        });
        assert_eq!(cx.debug_bounds("compare-inspect-1-3").unwrap(), gutter);
        let moved = cx.debug_bounds("compare-edit-1-3").unwrap();
        assert!(moved.left() < code.left());
        cx.simulate_click(
            point(gutter.right() - px(12.), moved.center().y),
            Modifiers::none(),
        );
        assert!(buffers[1].read_with(cx, |s, _| s.cursor_position().character) > 100);
        cx.simulate_keystrokes("ctrl-a");
        assert_eq!(
            buffers[1].read_with(cx, |s, _| s.selected_range()),
            0..right.len()
        );
        #[cfg(target_os = "macos")]
        {
            cx.simulate_keystrokes("left cmd-a");
            assert_eq!(
                buffers[1].read_with(cx, |s, _| s.selected_range()),
                0..right.len()
            );
        }
        #[cfg(target_os = "macos")]
        cx.simulate_keystrokes("cmd-c");
        #[cfg(not(target_os = "macos"))]
        cx.simulate_keystrokes("ctrl-c");
        cx.update(|_, cx| {
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(right.as_str())
            )
        });
        cx.simulate_keystrokes("unknown->Z backspace");
        buffers[1].read_with(cx, |state, _| {
            assert!(!state.is_editable());
            assert_eq!(state.text().to_string(), right);
        });
        let wrap = cx.debug_bounds("remote-compare-wrap").unwrap();
        cx.simulate_click(wrap.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("compare-horizontal-scroll-1").is_none());
    }

    #[gpui::test]
    fn comparison_edits_both_drafts_from_the_aligned_view(cx: &mut gpui::TestAppContext) {
        use super::super::integration_tests::wait;
        use gpui::VisualTestContext;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let files = ["left.txt", "right.txt"].map(|name| root.join(name));
        std::fs::write(&files[0], b"header\r\n\xd6\xd0\xce\xc4\r\n").unwrap();
        std::fs::write(&files[1], "header\nother\n").unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| {
            super::super::init(cx);
            crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
        });
        let (view, cx) =
            open_comparison_with_dialogs(cx, files.clone().map(ComparisonSource::Local));
        cx.simulate_resize(gpui::size(px(1180.), px(620.)));
        wait(cx, |cx| view.read_with(cx, |view, _| !view.loading));
        let click = |cx: &mut VisualTestContext, id| {
            cx.run_until_parked();
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        cx.run_until_parked();
        let left = cx.debug_bounds("compare-edit-0-1").unwrap();
        assert!(cx.debug_bounds("compare-line-inspection").unwrap().top() > left.bottom());
        cx.simulate_click(
            gpui::point(left.left() + px(1.), left.center().y),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        let buffers = view.read_with(cx, |view, cx| {
            assert!(!view.show_files);
            assert_eq!(view.inline_side, Some(0));
            let buffers = view.buffers.as_ref().unwrap();
            assert_eq!(buffers[0].read(cx).cursor_position(), Position::new(1, 0));
            buffers.clone()
        });
        cx.update(|window, cx| {
            let state = buffers[0].read(cx);
            assert!(state.focus_handle(cx).is_focused(window));
            assert!(state.is_editable());
        });
        cx.simulate_keystrokes("unknown->新");
        assert_eq!(
            buffers[0].read_with(cx, |state, _| state.text().to_string()),
            "header\n新中文\n"
        );
        // The right side's displayed row still maps to the current draft.
        let right = cx.debug_bounds("compare-edit-1-1").unwrap();
        cx.simulate_click(
            gpui::point(right.left() + px(100.), right.center().y),
            gpui::Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(
            buffers[1].read_with(cx, |state, _| state.cursor_position()),
            Position::new(1, 5)
        );
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_keystrokes("unknown->header");
        cx.simulate_keystrokes("enter unknown->新中文 enter");
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let drafts = view.drafts.as_ref().unwrap();
            assert_eq!(drafts[0].text, "header\n新中文\n");
            assert_eq!(drafts[1].text, drafts[0].text);
            assert!(view.dirty());
            assert!(view.live_diff.is_some());
        });
        assert_eq!(
            std::fs::read(&files[0]).unwrap(),
            b"header\r\n\xd6\xd0\xce\xc4\r\n"
        );
        assert_eq!(
            std::fs::read_to_string(&files[1]).unwrap(),
            "header\nother\n"
        );

        cx.executor()
            .advance_clock(std::time::Duration::from_millis(160));
        wait(cx, |cx| {
            view.read_with(cx, |view, _| view.live_diff.is_none())
        });
        view.read_with(cx, |view, _| {
            assert!(!view.editing && !view.show_files);
            assert_eq!(view.test_position(), Some((None, 0)));
        });
        let row = cx.debug_bounds("compare-inspect-0-1").unwrap();
        assert!(cx.debug_bounds("compare-line-inspection").unwrap().top() > row.bottom());
        click(cx, "compare-edit-0-1");
        assert_eq!(view.read_with(cx, |view, _| view.inline_side), Some(0));
        cx.simulate_keystrokes("ctrl-s");
        assert!(cx.debug_bounds("compare-save-dialog").is_none());
        wait(cx, |cx| view.read_with(cx, |view, _| !view.working));
        assert_eq!(
            std::fs::read(&files[0]).unwrap(),
            b"header\r\n\xd0\xc2\xd6\xd0\xce\xc4\r\n"
        );
        assert_eq!(
            std::fs::read_to_string(&files[1]).unwrap(),
            "header\nother\n"
        );
        view.read_with(cx, |view, _| {
            let drafts = view.drafts.as_ref().unwrap();
            assert!(!drafts[0].dirty());
            assert!(drafts[1].dirty());
        });
    }

    #[gpui::test]
    fn comparison_edits_empty_files_and_undoes_without_leaving_alignment(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::integration_tests::wait;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let files = ["empty.txt", "right.txt"].map(|name| root.join(name));
        std::fs::write(&files[0], "").unwrap();
        std::fs::write(&files[1], "one\ntwo\n").unwrap();
        cx.executor().allow_parking();
        cx.update(super::super::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            RemoteComparison::new(files.clone().map(ComparisonSource::Local), window, cx)
        });
        cx.simulate_resize(gpui::size(px(1180.), px(620.)));
        let aligned = |cx: &mut gpui::VisualTestContext| {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(160));
            wait(cx, |cx| {
                view.read_with(cx, |view, _| !view.loading && view.live_diff.is_none())
            });
            assert!(cx.debug_bounds("remote-comparison").is_some());
            assert!(cx.debug_bounds("compare-editor-pane-0").is_none());
        };
        aligned(cx);
        let empty = cx.debug_bounds("compare-edit-0-0").unwrap();
        let right = cx.debug_bounds("compare-edit-1-0").unwrap();
        cx.simulate_click(right.center(), gpui::Modifiers::none());
        cx.simulate_click(
            gpui::point(empty.center().x, right.center().y),
            gpui::Modifiers::none(),
        );
        cx.simulate_keystrokes("unknown->x");
        assert!(view.read_with(cx, |view, _| !view.dirty()));
        cx.simulate_click(empty.center(), gpui::Modifiers::none());
        cx.simulate_keystrokes("unknown->one enter unknown->two");
        aligned(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.drafts.as_ref().unwrap()[0].text, "one\ntwo");
        });
        cx.simulate_keystrokes("cmd-z");
        aligned(cx);
        view.read_with(cx, |view, _| {
            assert_eq!(view.drafts.as_ref().unwrap()[0].text, "one\n");
        });
        assert!(std::fs::read(&files[0]).unwrap().is_empty());
    }

    #[gpui::test]
    fn comparison_path_can_be_changed_inline_without_touching_the_other_file(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::integration_tests::wait;
        use gpui::VisualTestContext;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let [left, right, replacement] =
            ["left.txt", "right.txt", "替换 文件.txt"].map(|name| root.join(name));
        for (path, value) in [(&left, "one\n"), (&right, "two\n"), (&replacement, "two\n")] {
            std::fs::write(path, value).unwrap();
        }
        cx.executor().allow_parking();
        cx.update(super::super::init);
        let (view, cx) = cx.add_window_view(|window, cx| {
            RemoteComparison::new(
                [left.clone(), right.clone()].map(ComparisonSource::Local),
                window,
                cx,
            )
        });
        let ready = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| !view.loading);
        let click = |cx: &mut VisualTestContext, selector| {
            cx.run_until_parked();
            let bounds = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        wait(cx, ready);
        click(cx, "compare-path-edit-0");
        assert!(cx.debug_bounds("compare-path-input-0").is_some());
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |view, _| view.path_edit.is_none()));
        click(cx, "compare-path-edit-0");
        let set_path = |cx: &mut VisualTestContext, path: &str| {
            view.update_in(cx, |view, window, cx| {
                view.path_edit
                    .as_ref()
                    .unwrap()
                    .input
                    .update(cx, |input, cx| input.set_value(path, window, cx));
            });
        };
        set_path(cx, "relative.txt");
        cx.simulate_keystrokes("enter");
        assert!(view.read_with(cx, |view, _| view.path_edit.as_ref().unwrap().invalid));
        set_path(cx, replacement.to_str().unwrap());
        cx.simulate_keystrokes("enter");
        wait(cx, ready);
        view.read_with(cx, |view, _| {
            assert!(view.path_edit.is_none());
            assert_eq!(view.files[0].path_text(), replacement.to_str());
            assert_eq!(view.files[1].path_text(), right.to_str());
            assert_eq!(view.test_position(), Some((None, 0)));
        });
        assert_eq!(std::fs::read_to_string(left).unwrap(), "one\n");
    }

    #[gpui::test]
    fn external_change_prompts_repeat_for_new_revisions_and_protect_dirty_drafts(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::integration_tests::wait;
        use gpui::VisualTestContext;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let [left, right] = ["left.txt", "right.txt"].map(|name| root.join(name));
        std::fs::write(&left, "one\n").unwrap();
        std::fs::write(&right, "two\n").unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| {
            super::super::init(cx);
            crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
        });
        let mut comparison = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                RemoteComparison::new(
                    [left.clone(), right].map(ComparisonSource::Local),
                    window,
                    cx,
                )
            });
            comparison = Some(view.clone());
            gpui_component::Root::new(view, window, cx)
        });
        let view = comparison.unwrap();
        let click = |cx: &mut VisualTestContext, selector| {
            cx.run_until_parked();
            let bounds = cx.debug_bounds(selector).unwrap();
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        let ready = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| !view.loading && !view.working)
        };
        let pending =
            |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.external[0].is_some());
        let tick = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.executor()
                .advance_clock(RemoteComparison::CHANGE_CHECK_INTERVAL);
            cx.run_until_parked();
        };
        wait(cx, ready);
        view.update_in(cx, |view, window, cx| {
            view.start_change_watch(window, cx, |_| true)
        });
        std::fs::write(&left, "new\n").unwrap();
        tick(cx);
        wait(cx, pending);
        click(cx, "compare-external-dialog-ignore");
        wait(cx, |cx| !pending(cx));
        let (unchanged, _) = local_file::read(&left).unwrap();
        assert_eq!(unchanged, b"new\n");
        view.update_in(cx, |view, _, _| {
            let (_, revision) = local_file::read(&left).unwrap();
            view.record_external_changes([Some(Revision::Local(revision)), None]);
            assert!(view.external[0].is_none());
            assert_eq!(view.drafts.as_ref().unwrap()[0].saved.text, "one\n");
            view.drafts.as_mut().unwrap()[0].text = "draft\n".into();
            assert!(!view.can_change_path());
        });
        std::fs::write(&left, "latest\n").unwrap();
        tick(cx);
        wait(cx, pending);
        cx.simulate_keystrokes("escape");
        wait(cx, |cx| !pending(cx));
        assert!(view.read_with(cx, |view, _| view.dirty()));

        std::fs::write(&left, "final\n").unwrap();
        tick(cx);
        wait(cx, pending);
        click(cx, "compare-external-dialog-reload");
        wait(cx, |cx| !pending(cx) && ready(cx));
        view.read_with(cx, |view, _| {
            assert!(view.external[0].is_none());
            assert_eq!(view.drafts.as_ref().unwrap()[0].saved.text, "final\n");
            assert!(!view.dirty());
        });
    }

    #[test]
    fn strict_comparison_decoding() {
        let legacy = b"@echo off\r\n:: \xd6\xd0\xce\xc4\r\n";
        let (text, format, encoding) = EncodingChoice::Auto.decode(legacy).unwrap();
        assert_eq!(text, "@echo off\n:: 中文\n");
        assert_eq!(format.ending, Ending::Crlf);
        assert_eq!(encoding, EncodingChoice::Gb18030);
        assert_eq!(
            EncodingChoice::Auto.decode(b"\xef\xbb\xbfHello").unwrap().2,
            EncodingChoice::Utf8
        );
        assert!(matches!(
            EncodingChoice::Utf8.decode(legacy),
            Err(ReadProblem::Encoding)
        ));
        assert!(matches!(
            EncodingChoice::Auto.decode(b"\xef\xbb\xbf\xff"),
            Err(ReadProblem::Encoding)
        ));
        assert!(matches!(
            EncodingChoice::Gb18030.decode(b"\x81"),
            Err(ReadProblem::Encoding)
        ));
        assert!(matches!(
            EncodingChoice::Auto.decode(b"\x81\x40\0"),
            Err(ReadProblem::Binary)
        ));
    }

    #[test]
    fn comparison_decodes_utf16_and_legacy_encodings_strictly() {
        for (codec, bom, data) in [
            (
                encoding_rs::UTF_16LE,
                [0xff, 0xfe],
                [0x2d, 0x4e, 13, 0, 10, 0],
            ),
            (
                encoding_rs::UTF_16BE,
                [0xfe, 0xff],
                [0x4e, 0x2d, 0, 13, 0, 10],
            ),
        ] {
            let choice = EncodingChoice::Other(codec);
            let with_bom = [bom.as_slice(), data.as_slice()].concat();
            let (text, format, effective) = EncodingChoice::Auto.decode(&with_bom).unwrap();
            assert_eq!(text, "中\n");
            assert_eq!(
                format,
                Format {
                    bom: true,
                    ending: Ending::Crlf
                }
            );
            assert_eq!(effective, choice);
            assert_eq!(
                choice.decode(&with_bom).unwrap(),
                (text.clone(), format, choice)
            );
            assert_eq!(
                choice.decode(&data).unwrap(),
                (
                    text,
                    Format {
                        bom: false,
                        ..format
                    },
                    choice
                )
            );
            assert!(matches!(
                EncodingChoice::Auto.decode(&with_bom[..3]),
                Err(ReadProblem::Encoding)
            ));
            assert!(matches!(choice.decode(&[0, 0]), Err(ReadProblem::Binary)));
            let leading_scalar = [bom.as_slice(), bom.as_slice(), data.as_slice()].concat();
            assert_eq!(choice.decode(&leading_scalar).unwrap().0, "\u{feff}中\n");
        }

        for (codec, bytes, expected) in [
            (encoding_rs::WINDOWS_1252, b"caf\xe9".as_slice(), "café"),
            (
                encoding_rs::SHIFT_JIS,
                b"\x93\xfa\x96\x7b".as_slice(),
                "日本",
            ),
        ] {
            let choice = EncodingChoice::Other(codec);
            let (text, format, actual) = choice.decode(bytes).unwrap();
            assert_eq!(text, expected);
            assert_eq!(actual, choice);
            assert!(!format.bom);
        }
        assert!(matches!(
            EncodingChoice::Other(encoding_rs::SHIFT_JIS).decode(b"\x93"),
            Err(ReadProblem::Encoding)
        ));
    }

    #[gpui::test]
    fn legacy_batch_comparison_selects_encoding_per_side(cx: &mut gpui::TestAppContext) {
        use super::super::integration_tests::wait;
        use gpui::VisualTestContext;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let [left, right] = ["left.bat", "right.bat"].map(|name| root.join(name));
        let legacy = b"@echo off\r\n:: \xd6\xd0\xce\xc4\r\n";
        std::fs::write(&left, legacy).unwrap();
        std::fs::write(&right, "@echo off\n:: 中文\n").unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| {
            super::super::init(cx);
            crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
        });
        let sources = [left.clone(), right].map(ComparisonSource::Local);
        let (view, cx) =
            cx.add_window_view(|window, cx| RemoteComparison::new(sources, window, cx));
        cx.simulate_resize(gpui::size(px(1180.), px(620.)));
        let ready = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| !view.loading && !view.working)
        };
        let click = |cx: &mut VisualTestContext, id| {
            cx.run_until_parked();
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };

        wait(cx, ready);
        view.read_with(cx, |view, cx| {
            assert_eq!(view.test_position(), Some((None, 0)));
            assert_eq!(
                view.comparison.as_ref().unwrap().status(cx),
                "No text differences"
            );
            let drafts = view.drafts.as_ref().unwrap();
            assert_eq!(drafts[0].saved.revision.file_info().0, legacy.len() as u64);
            assert_eq!(drafts[0].saved.encoding, EncodingChoice::Gb18030);
            assert!(drafts[0].writable());
            assert!(drafts[1].writable());
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("compare-result-status").is_some());
        assert!(cx.debug_bounds("compare-merge-limitation").is_none());
        click(cx, "compare-encoding-0");
        cx.simulate_keystrokes("escape down enter");
        assert_eq!(
            view.read_with(cx, |view, _| view.encodings),
            [EncodingChoice::Auto; 2]
        );
        click(cx, "compare-encoding-0");
        cx.simulate_keystrokes("down down enter");
        wait(cx, ready);
        assert!(view.read_with(cx, |view, _| matches!(
            view.error,
            Some((0, ReadProblem::Encoding))
        )));
        click(cx, "compare-encoding-0");
        let gb18030_position = 2 + ENCODING_GROUPS
            .iter()
            .flat_map(|group| group.choices)
            .position(|choice| *choice == EncodingChoice::Gb18030)
            .unwrap();
        cx.simulate_keystrokes(&format!("{}enter", "down ".repeat(gb18030_position)));
        wait(cx, ready);
        click(cx, "remote-compare-swap");
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.encodings,
                [EncodingChoice::Auto, EncodingChoice::Gb18030]
            );
            assert_eq!(view.test_position(), Some((None, 0)));
            assert!(view.drafts.as_ref().unwrap()[1].writable());
        });
        assert_eq!(std::fs::read(left).unwrap(), legacy);
    }

    #[gpui::test]
    fn comparison_rules_filter_navigate_and_merge_original_text(cx: &mut gpui::TestAppContext) {
        use super::super::integration_tests::wait;
        use crate::i18n::{Language, change_language_in_memory, install_initial_language};
        use gpui::VisualTestContext;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let [left, right] = ["left.txt", "right.txt"].map(|name| root.join(name));
        let original_left = "Head \nold\nLAST  \n";
        let original_right = "head\nnew\nlast\n";
        std::fs::write(&left, original_left).unwrap();
        std::fs::write(&right, original_right).unwrap();
        cx.executor().allow_parking();
        cx.update(|cx| {
            super::super::init(cx);
            install_initial_language(Language::English, cx);
        });
        let sources = [left.clone(), right.clone()].map(ComparisonSource::Local);
        let (view, cx) = open_comparison_with_dialogs(cx, sources);
        cx.simulate_resize(gpui::size(px(1180.), px(620.)));
        let click = |cx: &mut VisualTestContext, id: &'static str| {
            cx.run_until_parked();
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        let ready = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| !view.loading && !view.working)
        };
        let position =
            |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.test_position());
        wait(cx, ready);
        assert_eq!(position(cx), Some((Some(0), 1)));
        assert!(cx.debug_bounds("remote-diff-filter-minor").is_none());
        assert!(cx.debug_bounds("compare-merge-limitation").is_none());

        let header = cx.debug_bounds("comparison-left-source").unwrap();
        click(cx, "remote-diff-rules");
        assert_eq!(cx.debug_bounds("comparison-left-source"), Some(header));
        cx.simulate_keystrokes("escape");
        assert_eq!(
            view.read_with(cx, |view, _| view.rules),
            TextRules::default()
        );
        let choose_rule = |cx: &mut VisualTestContext, keystrokes| {
            click(cx, "remote-diff-rules");
            cx.simulate_keystrokes(keystrokes);
            wait(cx, ready);
        };
        choose_rule(cx, "down down down enter");
        choose_rule(cx, "down enter");
        assert_eq!(position(cx), Some((Some(0), 3)));
        cx.update(|_, cx| {
            change_language_in_memory(Language::SimplifiedChinese, cx);
            assert_eq!(
                tr(cx, "remote-diff-filter-minor", "Minor differences"),
                "次要差异"
            );
        });
        click(cx, "remote-diff-filter-major");
        assert_eq!(position(cx), Some((Some(1), 3)));
        click(cx, "remote-diff-filter-minor");
        assert_eq!(position(cx), Some((Some(0), 3)));
        click(cx, "remote-diff-next");
        assert_eq!(position(cx), Some((Some(2), 3)));
        click(cx, "remote-diff-previous");
        assert_eq!(position(cx), Some((Some(0), 3)));

        click(cx, "remote-merge-block-0-1");
        wait(cx, ready);
        let drafts = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.drafts
                    .as_ref()
                    .unwrap()
                    .each_ref()
                    .map(|draft| draft.text.clone())
            })
        };
        assert_eq!(drafts(cx), [original_left, "Head \nnew\nlast\n"]);
        assert_eq!(std::fs::read_to_string(&right).unwrap(), original_right);
        // Resetting and re-enabling a rule works on the drafts and preserves undo.
        choose_rule(cx, "up enter");
        assert_eq!(drafts(cx), [original_left, "Head \nnew\nlast\n"]);
        assert!(cx.debug_bounds("remote-diff-filter-minor").is_none());
        click(cx, "remote-merge-undo");
        wait(cx, ready);
        assert_eq!(drafts(cx), [original_left, original_right]);

        cx.update(|_, cx| change_language_in_memory(Language::English, cx));
        choose_rule(cx, "down down down enter");
        choose_rule(cx, "down enter");
        click(cx, "remote-diff-filter-minor");
        click(cx, "remote-merge-block-0-0");
        wait(cx, ready);
        assert_eq!(drafts(cx), ["head\nold\nLAST  \n", original_right]);
        assert_eq!(std::fs::read_to_string(&left).unwrap(), original_left);
        click(cx, "local-compare-save-left");
        assert!(cx.debug_bounds("compare-save-dialog").is_none());
        wait(cx, ready);
        assert_eq!(
            std::fs::read_to_string(&left).unwrap(),
            "head\nold\nLAST  \n"
        );
        assert_eq!(std::fs::read_to_string(&right).unwrap(), original_right);
        click(cx, "remote-compare-swap");
        click(cx, "remote-compare-reload");
        wait(cx, ready);
        assert_eq!(drafts(cx), [original_right, "head\nold\nLAST  \n"]);
        assert!(view.read_with(cx, |view, _| view.rules.ignore_case
            && view.rules.ignore_trailing_whitespace));
    }

    #[gpui::test]
    fn gb18030_merge_arrows_copy_either_direction_and_save_only_the_target(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::integration_tests::wait;
        use gpui::VisualTestContext;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let files = ["left.txt", "right.txt"].map(|name| root.join(name));
        let [left_bytes, right_bytes] = [
            &b"header\r\n\xd6\xd0\xce\xc4\r\nend"[..],
            &b"header\r\n\xd6\xd0\xce\xc4 update\r\nend"[..],
        ];
        std::fs::write(&files[0], left_bytes).unwrap();
        std::fs::write(&files[1], right_bytes).unwrap();

        cx.executor().allow_parking();
        cx.update(|cx| {
            super::super::init(cx);
            crate::i18n::install_initial_language(crate::i18n::Language::English, cx);
        });
        let (view, cx) =
            open_comparison_with_dialogs(cx, files.clone().map(ComparisonSource::Local));
        cx.simulate_resize(gpui::size(px(1180.), px(620.)));
        let ready = |cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| !view.loading && !view.working)
        };
        let click = |cx: &mut VisualTestContext, id| {
            cx.run_until_parked();
            let center = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"))
                .center();
            cx.simulate_click(center, gpui::Modifiers::none());
            cx.run_until_parked();
        };
        let current_bytes = || files.each_ref().map(|file| std::fs::read(file).unwrap());
        wait(cx, ready);
        cx.run_until_parked();
        assert!(cx.debug_bounds("compare-merge-limitation").is_none());

        for (direction, target) in [("remote-merge-block-0-0", 0), ("remote-merge-block-0-1", 1)] {
            click(cx, direction);
            wait(cx, ready);
            assert_eq!(current_bytes(), [left_bytes, right_bytes]);
            view.read_with(cx, |view, _| {
                let drafts = view.drafts.as_ref().unwrap();
                assert!(drafts[target].dirty());
                assert!(!drafts[1 - target].dirty());
                assert_eq!(drafts[target].text, drafts[1 - target].saved.text);
            });
            if target == 0 {
                click(cx, "remote-merge-undo");
                wait(cx, ready);
                assert!(!view.read_with(cx, |view, _| view.dirty()));
            }
        }

        for width in [1600., 760.] {
            cx.simulate_resize(gpui::size(px(width), px(620.)));
            cx.run_until_parked();
            let drafts = cx.debug_bounds("compare-draft-actions").unwrap();
            assert!(drafts.right() >= px(width - 16.));
            for id in [
                "compare-draft-unsaved",
                "local-compare-save-right",
                "local-compare-edit",
            ] {
                let action = cx.debug_bounds(id).unwrap();
                assert!(
                    drafts.contains(&action.center()),
                    "{id} belongs in the draft group"
                );
            }
        }
        cx.simulate_resize(gpui::size(px(1180.), px(620.)));

        // Exercise the unsafe-replacement notice without depending on filesystem behavior.
        view.update_in(cx, |view, _, cx| {
            view.notice = Some(MergeNotice::Failed(
                1,
                ReadProblem::Engine(EditorError::UnsafePath),
            ));
            assert_eq!(
                view.notice(cx).unwrap(),
                format!(
                    "Local · {} · The destination cannot be replaced safely. Your edits were kept.",
                    files[1].display()
                )
            );
            crate::i18n::change_language_in_memory(crate::i18n::Language::SimplifiedChinese, cx);
            assert!(view.notice(cx).unwrap().starts_with("本地 · "));
            crate::i18n::change_language_in_memory(crate::i18n::Language::English, cx);
            cx.notify();
        });
        cx.run_until_parked();
        let status = cx.debug_bounds("compare-result-status").unwrap();
        let notice = cx.debug_bounds("compare-merge-notice").unwrap();
        assert!(status.contains(&notice.center()));
        assert_eq!(current_bytes(), [left_bytes, right_bytes]);
        assert!(view.read_with(cx, |view, _| view.dirty()));

        click(cx, "local-compare-save-right");
        assert!(cx.debug_bounds("compare-save-dialog").is_none());
        wait(cx, ready);
        assert_eq!(current_bytes(), [left_bytes, left_bytes]);
        assert!(!view.read_with(cx, |view, _| view.dirty()));
    }

    #[gpui::test]
    fn comparison_saves_macl_in_place_without_prompt_and_keeps_gb18030(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::super::integration_tests::wait;
        use std::{os::unix::fs::MetadataExt, process::Command};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let files = ["left.bat", "right.bat"].map(|name| root.join(name));
        let original = b"echo \xd6\xd0\xce\xc4 right\r\n";
        let edited = b"echo \xd6\xd0\xce\xc4 left\r\n";
        std::fs::write(&files[0], edited).unwrap();
        std::fs::write(&files[1], original).unwrap();
        assert!(
            Command::new("/usr/bin/xattr")
                .args(["-swx", "com.apple.macl", &"00".repeat(72)])
                .arg(&files[1])
                .status()
                .unwrap()
                .success()
        );
        let macl = || {
            let value = Command::new("/usr/bin/xattr")
                .args(["-spx", "com.apple.macl"])
                .arg(&files[1])
                .output()
                .unwrap();
            assert!(value.status.success());
            value.stdout
        };
        let before = macl();
        let inode = std::fs::metadata(&files[1]).unwrap().ino();

        cx.executor().allow_parking();
        cx.update(super::super::init);
        let (view, cx) =
            open_comparison_with_dialogs(cx, files.clone().map(ComparisonSource::Local));
        cx.simulate_resize(gpui::size(px(1180.), px(620.)));
        let ready = |cx: &mut gpui::VisualTestContext| {
            view.read_with(cx, |view, _| !view.loading && !view.working)
        };
        let click = |cx: &mut gpui::VisualTestContext, id| {
            cx.run_until_parked();
            let at = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            cx.simulate_click(at.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        wait(cx, ready);
        click(cx, "remote-merge-block-0-1");
        wait(cx, ready);
        assert_eq!(std::fs::read(&files[1]).unwrap(), original);
        cx.update(|window, cx| view.read(cx).focus_handle(cx).focus(window, cx));
        cx.simulate_keystrokes("cmd-s");
        cx.run_until_parked();
        assert!(cx.debug_bounds("compare-save-dialog").is_none());
        assert!(cx.debug_bounds("compare-in-place-dialog").is_none());
        wait(cx, ready);
        assert!(!view.read_with(cx, |view, _| view.dirty()));
        assert_eq!(std::fs::read(&files[0]).unwrap(), edited);
        assert_eq!(std::fs::read(&files[1]).unwrap(), edited);
        assert_eq!(std::fs::metadata(&files[1]).unwrap().ino(), inode);
        assert_eq!(macl(), before);
    }

    #[test]
    fn compare_merge_encoding_rejects_unsafe_formats_and_unmappable_text() {
        let format = Format {
            bom: false,
            ending: Ending::Crlf,
        };
        assert!(matches!(
            EncodingChoice::Gb18030.encode(format, "\u{e5e5}"),
            Err(ReadProblem::MergeEncoding)
        ));
        assert!(matches!(
            EncodingChoice::Gb18030
                .encode(format, &"a".repeat(jettyterm_files::EDITOR_MAX_BYTES + 1)),
            Err(ReadProblem::Engine(EditorError::TooLarge))
        ));
        for (encoding, format) in [
            (EncodingChoice::Other(encoding_rs::UTF_16LE), format),
            (
                EncodingChoice::Gb18030,
                Format {
                    ending: Ending::Mixed,
                    ..format
                },
            ),
        ] {
            assert!(matches!(
                encoding.encode(format, "text"),
                Err(ReadProblem::Engine(EditorError::Unsupported))
            ));
        }
    }

    #[gpui::test]
    fn gb18030_merge_save_refuses_stale_revision(cx: &mut gpui::TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().canonicalize().unwrap().join("target.txt");
        let original = b"\xd6\xd0\xce\xc4\r\n";
        std::fs::write(&path, original).unwrap();
        let source = ComparisonSource::Local(path.clone());
        let draft = Draft {
            saved: PendingRead::Local(path.clone())
                .read(EncodingChoice::Auto)
                .unwrap(),
            text: "中文 update\n".into(),
            worker: None,
        };
        let replacement = b"\xd6\xd0\xce\xc4 external\r\n";
        std::fs::write(&path, replacement).unwrap();
        let job = cx.update(|cx| source.start_write(&draft, cx)).unwrap();
        assert!(matches!(
            job.finish(),
            Err(ReadProblem::Engine(EditorError::Conflict))
        ));
        assert_eq!(std::fs::read(path).unwrap(), replacement);
        assert!(draft.dirty());
    }

    #[gpui::test]
    fn local_merge_save_preserves_bom_and_crlf_and_refuses_stale_revision(
        cx: &mut gpui::TestAppContext,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().canonicalize().unwrap().join("target.txt");
        std::fs::write(&path, b"\xef\xbb\xbfone\r\ntwo\r\n").unwrap();
        let source = ComparisonSource::Local(path.clone());
        let saved = PendingRead::Local(path.clone())
            .read(EncodingChoice::Utf8)
            .unwrap();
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
