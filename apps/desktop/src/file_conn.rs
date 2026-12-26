//! One SFTP connection's model (FTP_COMMANDER_R1 M2): the engine handle, its state, and the transfer queue, history
//! and conflict questions. The Files dock and any Commander tab on the same SSH connection observe this one entity,
//! so there is one engine, one queue and one conflict policy per host: a question answered in one view is gone from
//! the other, and both show the same transfers.
//!
//! Listings, errors and counts are requested by the views with their own generation numbers (handed out here, so
//! they never collide) and come back as [`ConnEvent`]s; each view keeps only its own.

use crate::connect::SshTarget;
use futures::StreamExt;
use gpui::{Context, EventEmitter, Task};
use jettyterm_files::{
    Channels, ConflictChoice, EditSession, Event, FileEntry, Files, FolderSummary, Mode, Remote,
    SkipReason, SourceAfter, Verified,
};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;

/// Finished/failed transfers kept for the strip (bounded: ENGINEERING_RULES §4).
pub(crate) const HISTORY_CAP: usize = 50;
/// Open "replace in place?" questions kept at most (more are reported in the strip only).
pub(crate) const IN_PLACE_CAP: usize = 20;

/// The "replace in place?" questions, oldest first; only the oldest is shown, and only it can be answered.
#[derive(Debug, Default, Clone)]
pub(crate) struct InPlaceQueue {
    asks: Vec<InPlaceAsk>,
}

impl InPlaceQueue {
    /// Adds a question (one per transfer; beyond [`IN_PLACE_CAP`] the strip's "not replaced" line is all there is).
    pub(crate) fn push(&mut self, ask: InPlaceAsk) {
        if self.asks.len() < IN_PLACE_CAP && !self.asks.iter().any(|a| a.id == ask.id) {
            self.asks.push(ask);
        }
    }

    /// The question on screen.
    pub(crate) fn shown(&self) -> Option<&InPlaceAsk> {
        self.asks.first()
    }

    pub(crate) fn len(&self) -> usize {
        self.asks.len()
    }

    /// Removes and returns the shown question if it is `id`'s; anything else (an old or repeated click) is ignored.
    pub(crate) fn take_shown(&mut self, id: u64) -> Option<InPlaceAsk> {
        (self.asks.first()?.id == id).then(|| self.asks.remove(0))
    }

    pub(crate) fn clear(&mut self) {
        self.asks.clear();
    }
}

/// An upload that would replace a file in place (SCP has no temporary file): waits for an explicit answer. Never
/// answered automatically, never remembered.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InPlaceAsk {
    /// The transfer the question is about: answers name it, never a list position (review R1 M1).
    pub id: u64,
    pub name: String,
    /// The remote file that would be overwritten.
    pub target: String,
    pub reason: String,
    pub local: PathBuf,
    pub remote_dir: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Conn {
    Starting,
    Waiting,
    Ready,
    Unavailable(String),
    /// The server has no SFTP (switch, router, firewall): a calm state, not an error.
    NoSftp(String),
    /// No SFTP, but single-file transfers by typed path over SCP (SFTP-002). No browsing. The reason SFTP failed.
    Scp(String),
    /// Files can't run for this tab on this platform/setup at all (no reconnect offered).
    Unsupported(String),
}

/// How the connection reaches its bound host: always through the terminal's own connection.
#[derive(Clone)]
pub(crate) enum Source {
    /// The system ssh tab's control master.
    System(Remote),
    /// New channels on the built-in engine tab's connection (SSH-013).
    Engine(std::sync::Arc<dyn Channels>),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Transfer {
    /// Stable local edit copy, shared by its upload snapshots.
    edit_copy: Option<PathBuf>,
    pub id: u64,
    pub name: String,
    pub upload: bool,
    pub mode: Mode,
    /// Upload: the remote folder; download: the local folder (views refresh it when the last transfer into it ends).
    pub dir: String,
    pub sending_since: Option<std::time::Instant>,
    pub queued_at: std::time::Instant,
    pub done: u64,
    pub total: u64,
    /// Transfers started together share a batch ("apply to all").
    pub batch: u64,
    pub folder: Option<FolderCounts>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FolderCounts {
    done: u64,
    total: Option<u64>,
}

impl Transfer {
    pub(crate) fn folder_count_label(&self, zh: bool) -> Option<String> {
        let counts = self.folder?;
        let total = counts.total.map_or_else(|| "—".into(), |n| n.to_string());
        let unit = if zh { "个文件" } else { "files" };
        Some(format!("{} / {total} {unit}", counts.done))
    }
}

/// A transfer waiting for the user's answer: its target already exists (XFER-102).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ConflictCard {
    pub directory: bool,
    pub edit: bool,
    pub id: u64,
    pub name: String,
    pub upload: bool,
    pub target: String,
    pub local: (u64, Option<u32>),
    pub remote: (u64, Option<u32>),
    /// The folder transfer the file belongs to ("apply to all" then covers the rest of that folder).
    pub folder: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Outcome {
    /// Destination, verification result and what happened to the source.
    Done(String, Verified, SourceAfter),
    /// Where the folder landed and its result, formatted in the active language by each view.
    Folder(String, Rc<FolderSummary>),
    Failed(String),
    Skipped(SkipReason),
    DirectWritePending(String),
    Cancelled,
}

pub(crate) fn folder_history_summary(summary: &FolderSummary, zh: bool) -> String {
    if !zh {
        return summary.describe();
    }
    let mut parts = vec![match summary.moved {
        Some((removed, 0)) => format!("已移动 {removed} 项"),
        Some((removed, left)) => format!("已移动 {removed} 项，{left} 项留在原处"),
        None => format!("{} 个文件，{} 个文件夹", summary.files, summary.folders),
    }];
    if summary.cancelled {
        parts.push("已取消".into());
    }
    for (count, label) in [
        (summary.failed, "项失败"),
        (summary.skipped, "项已存在，已跳过"),
        (summary.links_skipped, "个符号链接未跟随"),
        (summary.special_skipped, "个特殊文件已跳过"),
        (summary.names_skipped, "个名称无法在目标端表示"),
    ] {
        if count > 0 {
            parts.push(format!("{count} {label}"));
        }
    }
    if let Some(reason) = &summary.stopped {
        parts.push(format!("已停止：{reason}"));
    }
    parts.join(" · ")
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Finished {
    pub name: String,
    pub upload: bool,
    pub elapsed: std::time::Duration,
    pub outcome: Outcome,
    edit_copy: Option<PathBuf>,
}

impl Outcome {
    /// Shared presentation for the Files dock and Commander. Format at render time so old rows
    /// follow language changes. Paths and backend diagnostics stay intact.
    pub(crate) fn detail(&self, zh: bool) -> String {
        match self {
            Self::Done(at, verified, source) => {
                let check = check_label(verified, zh);
                match source {
                    SourceAfter::Kept => format!("{check} · {at}"),
                    SourceAfter::Removed => {
                        let moved = if zh { "已移动" } else { "moved" };
                        format!("{check} · {moved} · {at}")
                    }
                    SourceAfter::KeptBecause(why) if zh => {
                        format!("{check} · 已复制，源文件已保留（{why}） · {at}")
                    }
                    SourceAfter::KeptBecause(why) => {
                        format!("{check} · copied, source kept ({why}) · {at}")
                    }
                }
            }
            Self::Folder(at, summary) => format!("{} · {at}", folder_history_summary(summary, zh)),
            Self::Failed(m) if zh => format!("传输失败：{m}"),
            Self::Failed(m) => format!("transfer failed: {m}"),
            Self::Skipped(reason) => {
                let (en, cn) = match reason {
                    SkipReason::TargetExists => ("it already exists", "目标已存在"),
                    SkipReason::ExistingNewer => (
                        "the existing file is as new or newer",
                        "目标文件的修改时间相同或更新",
                    ),
                    SkipReason::DatesIncomparable => (
                        "the dates can't be compared, so nothing was replaced",
                        "无法比较修改时间，未覆盖",
                    ),
                    SkipReason::FileInNewFolder => (
                        "a file already exists in the new download folder",
                        "新下载目录中已有同名文件",
                    ),
                    SkipReason::TargetChanged => (
                        "the target appeared or changed during the download",
                        "下载期间目标文件出现或发生变化",
                    ),
                    SkipReason::EditOverwriteDeclined => ("edit overwrite declined", "未确认覆盖"),
                    SkipReason::FolderSkipped => {
                        return if zh {
                            "已跳过文件夹".into()
                        } else {
                            "skipped: folder skipped".into()
                        };
                    }
                };
                if zh {
                    format!("已跳过：{cn}")
                } else {
                    format!("skipped: {en}")
                }
            }
            Self::DirectWritePending(at) if zh => {
                format!("已跳过：{at} 已存在，确认后才会覆盖")
            }
            Self::DirectWritePending(at) => {
                format!("skipped: {at} exists; not replaced unless you choose to")
            }
            Self::Cancelled if zh => "已取消".into(),
            Self::Cancelled => "cancelled".into(),
        }
    }
}

/// What the strip says about a finished transfer's verification (XFER-002).
fn check_label(v: &Verified, zh: bool) -> String {
    let label = if zh {
        match v {
            Verified::Sha256(_) => "SHA-256 校验通过",
            Verified::Size { .. } => "文件大小校验通过",
            Verified::ByName {
                sha256: Some(_), ..
            } => "SHA-256 校验通过（按文件名）",
            Verified::ByName { sha256: None, .. } => "文件大小校验通过（按文件名）",
            Verified::NotVerified { .. } => "已写入，未校验",
        }
    } else {
        v.label()
    };
    match v {
        Verified::Size {
            checksum_unavailable: Some(why),
        }
        | Verified::ByName {
            sha256: None,
            checksum_unavailable: Some(why),
        } if zh => {
            format!("{label}（未核对校验和：{why}）")
        }
        Verified::Size {
            checksum_unavailable: Some(why),
        }
        | Verified::ByName {
            sha256: None,
            checksum_unavailable: Some(why),
        } => {
            format!("{label} (no checksum: {why})")
        }
        Verified::NotVerified { reason } if zh => format!("{label}：{reason}"),
        Verified::NotVerified { reason } => format!("{label}: {reason}"),
        _ => label.into(),
    }
}

/// The transfer queue, history and questions of one connection. Plain state, unit-tested.
#[derive(Debug, Default, Clone)]
pub(crate) struct TransferModel {
    pub active: Vec<Transfer>,
    pub history: VecDeque<Finished>,
    /// Questions about existing targets, oldest first.
    pub conflicts: Vec<ConflictCard>,
    /// "Apply to all in this batch" on the shown conflict card.
    pub apply_all: bool,
    next_batch: u64,
}

/// A transfer that ended (views refresh the folder it went into).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Ended {
    pub id: u64,
    pub upload: bool,
    pub dir: String,
    /// Nothing of this connection's queue goes into `dir` any more.
    pub last_into_dir: bool,
    pub ok: bool,
}

impl TransferModel {
    /// Records transfers just started as one batch: `items` are (id, name, size if known).
    pub(crate) fn started(
        &mut self,
        items: Vec<(u64, String, u64)>,
        upload: bool,
        mode: Mode,
        dir: String,
    ) {
        self.next_batch += 1;
        for (id, name, total) in items {
            self.active.push(Transfer {
                edit_copy: None,
                id,
                name,
                upload,
                mode,
                dir: dir.clone(),
                sending_since: None,
                queued_at: std::time::Instant::now(),
                done: 0,
                total,
                batch: self.next_batch,
                folder: None,
            });
        }
    }

    /// Applies an engine event. Returns the transfer that ended, if this event ended one.
    pub(crate) fn on_event(&mut self, e: &Event) -> Option<Ended> {
        match e {
            Event::TransferProgress {
                id, done, total, ..
            } => {
                if let Some(t) = self.active.iter_mut().find(|t| t.id == *id) {
                    t.sending_since.get_or_insert_with(std::time::Instant::now);
                    t.done = *done;
                    t.total = *total;
                }
                None
            }
            Event::FolderProgress {
                id,
                files_copied,
                files_total,
                bytes_done,
                ..
            } => {
                if let Some(t) = self.active.iter_mut().find(|t| t.id == *id) {
                    t.done = *bytes_done;
                    t.folder = Some(FolderCounts {
                        done: *files_copied,
                        total: *files_total,
                    });
                }
                None
            }
            Event::TransferDone {
                id,
                local_or_remote,
                verified,
                source,
                ..
            } => self.end(
                *id,
                Outcome::Done(local_or_remote.clone(), verified.clone(), source.clone()),
            ),
            Event::FolderDone {
                id, at, summary, ..
            } => self.end(*id, Outcome::Folder(at.clone(), Rc::new(summary.clone()))),
            Event::TransferFailed { id, message, .. } => {
                self.end(*id, Outcome::Failed(message.clone()))
            }
            Event::TransferCancelled { id, .. } => self.end(*id, Outcome::Cancelled),
            Event::TransferSkipped { id, reason, .. } => self.end(*id, Outcome::Skipped(*reason)),
            // Nothing was written; the question is the connection's (it knows the local file).
            Event::NeedsDirectWrite { id, target, .. } => {
                self.end(*id, Outcome::DirectWritePending(target.clone()))
            }
            Event::Conflict {
                directory,
                id,
                name,
                upload,
                target,
                local_size,
                local_mtime,
                remote_size,
                remote_mtime,
                folder,
            } => {
                // Only for transfers started on this connection (bounded by `active`): a file of a folder transfer
                // is known through its folder.
                let known = self
                    .active
                    .iter()
                    .find(|t| t.id == *id || Some(t.id) == *folder);
                if let Some(transfer) = known
                    && !self.conflicts.iter().any(|c| c.id == *id)
                {
                    if self.conflicts.is_empty() {
                        self.apply_all = false;
                    }
                    self.conflicts.push(ConflictCard {
                        directory: *directory,
                        edit: transfer.edit_copy.is_some(),
                        id: *id,
                        name: name.clone(),
                        upload: *upload,
                        target: target.clone(),
                        local: (*local_size, *local_mtime),
                        remote: (*remote_size, *remote_mtime),
                        folder: *folder,
                    });
                }
                None
            }
            _ => None,
        }
    }

    fn end(&mut self, id: u64, outcome: Outcome) -> Option<Ended> {
        let pos = self.active.iter().position(|t| t.id == id)?;
        let t = self.active.remove(pos);
        // A folder's questions go with it.
        self.conflicts
            .retain(|c| c.id != id && c.folder != Some(id));
        let ok = matches!(outcome, Outcome::Done(..) | Outcome::Folder(..));
        self.record_finished(&t, outcome);
        let last_into_dir = !self
            .active
            .iter()
            .any(|o| o.upload == t.upload && o.dir == t.dir);
        Some(Ended {
            id,
            upload: t.upload,
            dir: t.dir,
            last_into_dir,
            ok,
        })
    }

    fn record_finished(&mut self, transfer: &Transfer, outcome: Outcome) {
        // A private edit copy is unique even if the same remote path is reopened after reconnecting.
        if let Some(copy) = &transfer.edit_copy {
            self.history
                .retain(|row| row.edit_copy.as_ref() != Some(copy));
        }
        self.history.push_front(Finished {
            elapsed: transfer.queued_at.elapsed(),
            name: transfer.name.clone(),
            upload: transfer.upload,
            outcome,
            edit_copy: transfer.edit_copy.clone(),
        });
        self.history.truncate(HISTORY_CAP);
    }

    /// The question for `id` was answered (here or in the other view): it disappears everywhere.
    pub(crate) fn answered(&mut self, id: u64) {
        self.conflicts.retain(|c| c.id != id);
        self.apply_all = false;
    }

    /// Other transfers of `id`'s batch still waiting or running (what "apply to all" would cover). For a file of a
    /// folder transfer, the rest of its folder counts as one more.
    pub(crate) fn batch_rest(&self, card: &ConflictCard) -> usize {
        if card.directory || card.edit {
            return 0;
        }
        let key = card.folder.unwrap_or(card.id);
        let Some(batch) = self.active.iter().find(|t| t.id == key).map(|t| t.batch) else {
            return 0;
        };
        let others = self
            .active
            .iter()
            .filter(|t| t.batch == batch && t.id != key)
            .count();
        others + usize::from(card.folder.is_some())
    }

    /// The connection went away: everything still running failed, and nobody can answer the questions.
    pub(crate) fn connection_lost(&mut self, why: &str) {
        for t in std::mem::take(&mut self.active) {
            self.record_finished(&t, Outcome::Failed(why.to_string()));
        }
        self.conflicts.clear();
    }
}

/// What the connection tells the views. Listing-type events carry the requesting view's generation.
#[derive(Debug, Clone)]
pub(crate) enum ConnEvent {
    /// The connection's state or engine changed (Ready, lost, reconnected). Views re-read [`FileConn::conn`].
    State,
    /// The server said its own host name (for OSC 7 matching).
    RemoteHost(String),
    /// Where the terminal on this connection is, read from the server's `/proc` (shells without OSC 7).
    TermFolder(jettyterm_files::TermFolder),
    Listing {
        generation: u64,
        path: String,
        entries: Vec<FileEntry>,
    },
    Error {
        generation: u64,
        message: String,
    },
    NotADirectory {
        generation: u64,
        path: String,
        size: u64,
    },
    Counted {
        generation: u64,
        items: u64,
        truncated: bool,
    },
    /// A file operation requested with `generation` failed (its fresh listing follows).
    OperationFailed {
        generation: u64,
        message: String,
    },
    /// A transfer ended.
    TransferEnded(Ended),
}

pub(crate) struct FileConn {
    source: Option<Source>,
    /// `user@host:port` as the session names it.
    pub label: String,
    /// The bound session's environment (`prod`, `staging` …).
    pub environment: Option<String>,
    client: Option<Rc<Files>>,
    pub conn: Conn,
    /// SFTP was up at least once (a later loss keeps the dock open to show it: files_auto).
    pub ever_ready: bool,
    pub home: String,
    pub transfers: TransferModel,
    /// Verify transfers by SHA-256 too (off: size + mtime).
    pub checksum: bool,
    /// What `hostname` printed on the bound host.
    pub remote_host: Option<String>,
    next_generation: u64,
    /// Generations of file operations in flight, oldest first (their failures name the requester).
    ops: VecDeque<u64>,
    /// Local file and remote folder of each running top-level upload (for an in-place question); removed when it
    /// ends, so bounded by the engine's queue cap.
    upload_sources: std::collections::HashMap<u64, (PathBuf, String)>,
    /// Uploads waiting for "replace in place?" (SCP mode), oldest first.
    pub in_place: InPlaceQueue,
    /// Stopped by the user's Disconnect of the terminal (see [`FileConn::disconnect`]).
    pub user_disconnected: bool,
    _task: Task<()>,
}

impl EventEmitter<ConnEvent> for FileConn {}

impl FileConn {
    /// The connection of `target`'s pane. Built-in-engine tabs pass their pane's `link` (SFTP opens on that
    /// connection); system ssh tabs pass `None` and share the control master.
    pub(crate) fn new(
        target: &SshTarget,
        link: Option<jettyterm_sshterm::EngineLink>,
        environment: Option<String>,
        cx: &mut Context<Self>,
    ) -> FileConn {
        let source = if target.is_builtin() {
            link.map(|l| Source::Engine(std::sync::Arc::new(l)))
        } else {
            target.files_remote().map(Source::System)
        };
        let mut c = FileConn {
            source,
            label: target.label(),
            environment,
            client: None,
            conn: Conn::Starting,
            ever_ready: false,
            home: String::new(),
            transfers: TransferModel::default(),
            checksum: true, // B1: SHA-256 by default; "size verified" where the server can't run it
            remote_host: None,
            next_generation: 0,
            ops: VecDeque::new(),
            upload_sources: std::collections::HashMap::new(),
            in_place: InPlaceQueue::default(),
            user_disconnected: false,
            _task: Task::ready(()),
        };
        c.connect(cx);
        c
    }

    #[cfg(all(test, unix))]
    pub(crate) fn attach_test_channels(
        &mut self,
        channels: std::sync::Arc<dyn jettyterm_files::Channels>,
        cx: &mut Context<Self>,
    ) {
        self.source = Some(Source::Engine(channels));
        self.connect(cx);
    }

    /// The pane's built-in-engine connection was replaced (reconnect): SFTP moves to the new one.
    pub(crate) fn rebind(&mut self, link: jettyterm_sshterm::EngineLink, cx: &mut Context<Self>) {
        self.source = Some(Source::Engine(std::sync::Arc::new(link)));
        self.connect(cx);
    }

    pub(crate) fn rebind_system(
        &mut self,
        remote: Option<jettyterm_files::Remote>,
        cx: &mut Context<Self>,
    ) {
        self.source = remote.map(Source::System);
        self.connect(cx);
    }

    /// The terminal this connection rides on was disconnected by the user: transfers in flight are cancelled (the
    /// engine is dropped, which stops them and removes their partial files) and Files says why. A reconnect of the
    /// terminal rebinds it ([`FileConn::rebind`]); Files' own Reconnect starts it again.
    pub(crate) fn disconnect(&mut self, cx: &mut Context<Self>) {
        let why = "the terminal was disconnected";
        self.transfers.connection_lost(why);
        self.client = None;
        self.ops.clear();
        self.in_place.clear();
        self.upload_sources.clear();
        self._task = Task::ready(());
        self.conn =
            Conn::Unavailable("Disconnected: reconnect the terminal to use Files again.".into());
        self.user_disconnected = true;
        cx.emit(ConnEvent::State);
    }

    /// File operations (delete, move, chmod, new folder …) sent and not yet answered: a Disconnect stops them
    /// part-way.
    pub(crate) fn ops_in_flight(&self) -> usize {
        self.ops.len()
    }

    pub(crate) fn can_reconnect(&self) -> bool {
        self.source.is_some()
    }

    pub(crate) fn is_prod(&self) -> bool {
        self.environment
            .as_deref()
            .is_some_and(jettyterm_sessions::is_prod_env)
    }

    /// The pane's saved session has another environment now (BUG-072): the Files dock and any Commander on this
    /// connection re-read it, so their PROD confirmations follow the session as it is.
    pub(crate) fn set_environment(&mut self, environment: Option<String>, cx: &mut Context<Self>) {
        if self.environment != environment {
            self.environment = environment;
            cx.emit(ConnEvent::State);
            cx.notify();
        }
    }

    /// The engine, for views to send requests (listings, operations) with their own generations.
    pub(crate) fn files(&self) -> Option<&Files> {
        self.client
            .as_deref()
            .filter(|_| matches!(self.conn, Conn::Ready | Conn::Scp(_)))
    }

    /// Bind a multi-step operation to the current SFTP worker without keeping it alive.
    pub(crate) fn sftp_worker(&self) -> Option<std::rc::Weak<Files>> {
        (self.conn == Conn::Ready)
            .then(|| self.client.as_ref().map(Rc::downgrade))
            .flatten()
    }

    /// A generation number for a request; unique across all views of this connection.
    pub(crate) fn generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    /// Starts (or restarts, after a disconnect) the engine for the bound host. The old engine, if any, is dropped,
    /// which stops its thread, transfers and `ssh` child.
    pub(crate) fn connect(&mut self, cx: &mut Context<Self>) {
        self.user_disconnected = false;
        self.transfers.connection_lost("the connection ended");
        self.client = None;
        self.ops.clear();
        let Some(source) = self.source.clone() else {
            // Windows OpenSSH has no ControlMaster, so a system ssh tab has no connection to share.
            self.conn = Conn::Unsupported(if cfg!(windows) {
                "On Windows, Files share the connection of built-in-engine tabs: tick \"Built-in SSH engine\" in this session's Advanced SSH settings. The terminal works as usual.".into()
            } else {
                "There's no private control-socket directory, so Files can't share the terminal's sign-in. The terminal works as usual."
                    .into()
            });
            cx.emit(ConnEvent::State);
            return;
        };
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Event>();
        let notify = move |e| {
            let _ = tx.unbounded_send(e);
        };
        let client = match source {
            Source::System(remote) => Files::start(remote, notify),
            Source::Engine(channels) => Files::start_on(channels, self.label.clone(), notify),
        };
        client.set_checksum(self.checksum);
        self.client = Some(Rc::new(client));
        self.in_place.clear();
        self.upload_sources.clear();
        self.conn = Conn::Starting;
        cx.emit(ConnEvent::State);
        self._task = cx.spawn(async move |this, cx| {
            while let Some(e) = rx.next().await {
                if this.update(cx, |c, cx| c.handle(e, cx)).is_err() {
                    break;
                }
            }
        });
    }

    fn handle(&mut self, e: Event, cx: &mut Context<Self>) {
        match e {
            Event::Waiting => {
                self.conn = Conn::Waiting;
                cx.emit(ConnEvent::State);
            }
            Event::Ready { home } => {
                self.conn = Conn::Ready;
                self.ever_ready = true;
                self.home = home;
                cx.emit(ConnEvent::State);
            }
            Event::RemoteHost { name } => {
                self.remote_host = Some(name.clone());
                cx.emit(ConnEvent::RemoteHost(name));
            }
            Event::TermFolder(t) => cx.emit(ConnEvent::TermFolder(t)),
            Event::Unavailable { reason } => {
                self.transfers.connection_lost(&reason);
                self.in_place.clear();
                self.upload_sources.clear();
                self.conn = Conn::Unavailable(reason);
                self.ops.clear();
                cx.emit(ConnEvent::State);
            }
            Event::NoSftp { reason } => {
                self.conn = Conn::NoSftp(reason);
                cx.emit(ConnEvent::State);
            }
            Event::ScpMode { reason } => {
                self.conn = Conn::Scp(reason);
                cx.emit(ConnEvent::State);
            }
            Event::Listing {
                generation,
                path,
                entries,
            } => {
                self.ops.retain(|g| *g != generation);
                cx.emit(ConnEvent::Listing {
                    generation,
                    path,
                    entries,
                });
            }
            Event::Error {
                generation,
                message,
            } => {
                self.ops.retain(|g| *g != generation);
                cx.emit(ConnEvent::Error {
                    generation,
                    message,
                });
            }
            Event::NotADirectory {
                generation,
                path,
                size,
            } => cx.emit(ConnEvent::NotADirectory {
                generation,
                path,
                size,
            }),
            Event::Counted {
                generation,
                items,
                truncated,
            } => cx.emit(ConnEvent::Counted {
                generation,
                items,
                truncated,
            }),
            Event::OperationFailed { message } => {
                // Operations are served in order and each is followed by its listing: the oldest one in flight.
                let generation = self.ops.front().copied().unwrap_or(0);
                cx.emit(ConnEvent::OperationFailed {
                    generation,
                    message,
                });
            }
            other => {
                if let Event::NeedsDirectWrite {
                    id,
                    name,
                    target,
                    reason,
                } = &other
                    && let Some((local, remote_dir)) = self.upload_sources.remove(id)
                {
                    self.in_place.push(InPlaceAsk {
                        id: *id,
                        name: name.clone(),
                        target: target.clone(),
                        reason: reason.clone(),
                        local,
                        remote_dir,
                    });
                }
                if let Some(ended) = self.transfers.on_event(&other) {
                    self.upload_sources.remove(&ended.id);
                    cx.emit(ConnEvent::TransferEnded(ended));
                }
            }
        }
        cx.notify();
    }

    // ---- Requests (each view passes its own generation) ----

    pub(crate) fn list(&mut self, path: String, generation: u64) -> bool {
        match self.files() {
            Some(f) => {
                f.list(path, generation);
                true
            }
            None => false,
        }
    }

    /// Asks the server where the terminal on this connection is (answered with [`ConnEvent::TermFolder`]).
    pub(crate) fn probe_terminal_folder(&mut self) {
        if let Some(f) = self.files() {
            f.probe_terminal_folder();
        }
    }

    pub(crate) fn mkdir(&mut self, dir: String, name: String, generation: u64) {
        if let Some(f) = self.files() {
            f.mkdir(dir, name, generation);
            self.ops.push_back(generation);
        }
    }

    pub(crate) fn operate(&mut self, dir: String, op: jettyterm_files::Op, generation: u64) {
        if let Some(f) = self.files() {
            f.operate(dir, op, generation);
            self.ops.push_back(generation);
        }
    }

    pub(crate) fn count(&mut self, dir: String, names: Vec<String>, generation: u64) {
        if let Some(f) = self.files() {
            f.count(dir, names, generation);
        }
    }

    /// Downloads remote files or folders into `local_dir` as one batch.
    pub(crate) fn download(
        &mut self,
        items: Vec<(String, String, u64)>,
        local_dir: PathBuf,
        mode: Mode,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let f = self.files()?;
        let remotes: Vec<String> = items.iter().map(|(r, _, _)| r.clone()).collect();
        let ids = f.download_batch_as(remotes, local_dir.clone(), mode);
        let first = ids.first().copied();
        let started = ids
            .into_iter()
            .zip(items)
            .map(|(id, (_, name, size))| (id, name, size))
            .collect();
        self.transfers
            .started(started, false, mode, local_dir.display().to_string());
        cx.notify();
        first
    }

    pub(crate) fn download_edit(
        &mut self,
        remote: String,
        name: String,
        size: u64,
        local_dir: PathBuf,
        cx: &mut Context<Self>,
    ) -> Option<(u64, EditSession)> {
        let destination = local_dir.display().to_string();
        let (id, edit) = self.files()?.download_edit(remote, local_dir);
        self.transfers
            .started(vec![(id, name, size)], false, Mode::Copy, destination);
        cx.notify();
        Some((id, edit))
    }

    pub(crate) fn upload_edit(
        &mut self,
        edit: &EditSession,
        local: PathBuf,
        edit_copy: &std::path::Path,
        dir: String,
        size: u64,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let name = edit_copy.file_name()?.to_str()?.to_owned();
        let id = self.files()?.upload_edit(edit, local, self.is_prod())?;
        self.transfers
            .started(vec![(id, name, size)], true, Mode::Copy, dir);
        if let Some(transfer) = self.transfers.active.last_mut() {
            transfer.edit_copy = Some(edit_copy.to_owned());
        }
        cx.notify();
        Some(id)
    }

    /// Uploads local files or folders into `remote_dir` as one batch.
    pub(crate) fn upload(
        &mut self,
        paths: Vec<PathBuf>,
        remote_dir: String,
        mode: Mode,
        cx: &mut Context<Self>,
    ) -> Option<u64> {
        let f = self.files()?;
        if paths.is_empty() || remote_dir.is_empty() {
            return None;
        }
        let names: Vec<String> = paths
            .iter()
            .map(|p| {
                p.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        let ids = if mode == Mode::Copy {
            f.upload_confirm_folders(paths.clone(), remote_dir.clone())
        } else {
            f.upload_batch_as(paths.clone(), remote_dir.clone(), mode)
        };
        for (id, path) in ids.iter().zip(paths) {
            self.upload_sources.insert(*id, (path, remote_dir.clone()));
        }
        let first = ids.first().copied();
        let started = ids
            .into_iter()
            .zip(names)
            .map(|(id, name)| (id, name, 0))
            .collect();
        self.transfers.started(started, true, mode, remote_dir);
        cx.notify();
        first
    }

    /// The user chose to replace the file of the shown in-place question `id` (SCP): the upload runs again, written
    /// straight onto the file. The conflict policy still applies to the existing file. An id that isn't the shown
    /// question any more (answered, or a double click) does nothing.
    pub(crate) fn replace_in_place(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.files().is_none() {
            return;
        }
        let Some(ask) = self.in_place.take_shown(id) else {
            return;
        };
        let Some(f) = self.files() else { return };
        let id = f.upload_direct(ask.local.clone(), ask.remote_dir.clone());
        self.upload_sources
            .insert(id, (ask.local, ask.remote_dir.clone()));
        self.transfers
            .started(vec![(id, ask.name, 0)], true, Mode::Copy, ask.remote_dir);
        cx.notify();
    }

    /// The user kept the existing file of the shown in-place question `id`: nothing is written.
    pub(crate) fn keep_in_place(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.in_place.take_shown(id).is_some() {
            cx.notify();
        }
    }

    /// Answers the conflict card for `id`. On PROD "apply to all" never extends an Overwrite to other files (B3).
    pub(crate) fn resolve(&mut self, id: u64, choice: ConflictChoice, cx: &mut Context<Self>) {
        let all =
            self.transfers.apply_all && !(self.is_prod() && choice == ConflictChoice::Overwrite);
        if let Some(f) = &self.client {
            f.resolve(id, choice, all);
        }
        self.transfers.answered(id);
        cx.notify();
    }

    pub(crate) fn cancel(&mut self, id: u64) {
        if let Some(f) = &self.client {
            f.cancel(id);
        }
    }

    pub(crate) fn toggle_checksum(&mut self, cx: &mut Context<Self>) {
        self.checksum = !self.checksum;
        if let Some(f) = &self.client {
            f.set_checksum(self.checksum);
        }
        cx.notify();
    }

    pub(crate) fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.transfers.history.clear();
        cx.notify();
    }

    pub(crate) fn toggle_apply_all(&mut self, cx: &mut Context<Self>) {
        self.transfers.apply_all = !self.transfers.apply_all;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_history_localizes_move_and_partial_results() {
        let summary = FolderSummary {
            moved: Some((1, 2)),
            cancelled: true,
            failed: 1,
            skipped: 2,
            links_skipped: 3,
            special_skipped: 4,
            names_skipped: 5,
            stopped: Some("test diagnostic".into()),
            ..FolderSummary::default()
        };
        assert_eq!(
            folder_history_summary(&summary, true),
            "已移动 1 项，2 项留在原处 · 已取消 · 1 项失败 · 2 项已存在，已跳过 · 3 个符号链接未跟随 · 4 个特殊文件已跳过 · 5 个名称无法在目标端表示 · 已停止：test diagnostic"
        );
        assert_eq!(
            folder_history_summary(&summary, false),
            "moved 1 of 3, 2 left in place · cancelled · 1 failed · 2 skipped (already there) · 3 links not followed · 4 special files skipped · 5 names not representable · stopped: test diagnostic"
        );
    }

    fn conflict(id: u64, folder: Option<u64>) -> Event {
        Event::Conflict {
            directory: false,
            id,
            name: format!("f{id}"),
            upload: true,
            target: format!("/srv/f{id}"),
            local_size: 1,
            local_mtime: None,
            remote_size: 2,
            remote_mtime: None,
            folder,
        }
    }

    #[test]
    fn transfers_start_progress_and_end_into_history() {
        let mut m = TransferModel::default();
        m.started(
            vec![(1, "a".into(), 10), (2, "b".into(), 20)],
            true,
            Mode::Copy,
            "/srv".into(),
        );
        m.on_event(&Event::TransferProgress {
            id: 1,
            name: "a".into(),
            done: 5,
            total: 10,
        });
        m.on_event(&Event::FolderProgress {
            id: 1,
            name: "a".into(),
            files_done: 2,
            files_seen: 2,
            files_copied: 1,
            files_total: Some(10),
            bytes_done: 7,
        });
        assert_eq!((m.active[0].done, m.active[0].total), (7, 10));
        assert_eq!(
            m.active[0].folder_count_label(true).as_deref(),
            Some("1 / 10 个文件")
        );
        assert_eq!(
            m.active[0].folder_count_label(false).as_deref(),
            Some("1 / 10 files")
        );
        m.active[0].queued_at -= std::time::Duration::from_secs(2);

        let ended = m
            .on_event(&Event::TransferFailed {
                id: 1,
                name: "a".into(),
                message: "nope".into(),
            })
            .expect("ended");
        assert!(m.history[0].elapsed.as_secs() >= 2);
        assert!(!ended.ok && !ended.last_into_dir, "b still goes into /srv");
        let ended = m
            .on_event(&Event::TransferSkipped {
                id: 2,
                name: "b".into(),
                reason: SkipReason::TargetExists,
            })
            .expect("ended");
        assert!(ended.last_into_dir);
        assert!(m.active.is_empty());
        assert_eq!(m.history.len(), 2);
        assert!(
            m.on_event(&Event::TransferCancelled {
                id: 9,
                name: "x".into()
            })
            .is_none()
        );
    }

    #[test]
    fn download_progress_counts_only_copied_files_and_retains_elapsed_time() {
        let mut m = TransferModel::default();
        m.started(vec![(7, "dir".into(), 0)], false, Mode::Copy, "/tmp".into());
        m.on_event(&Event::TransferProgress {
            id: 7,
            name: "dir".into(),
            done: 10,
            total: 30,
        });
        for (total, label) in [(Some(3), "1 / 3 个文件"), (None, "1 / — 个文件")] {
            m.on_event(&Event::FolderProgress {
                id: 7,
                name: "dir".into(),
                files_done: 2,
                files_seen: 2,
                files_copied: 1,
                files_total: total,
                bytes_done: 12,
            });
            let row = &m.active[0];
            assert_eq!(row.folder_count_label(true).as_deref(), Some(label));
            assert_eq!((row.done, row.total), (12, 30));
            assert!(row.sending_since.is_some());
        }
        m.active[0].queued_at -= std::time::Duration::from_secs(3);
        m.on_event(&Event::FolderDone {
            id: 7,
            name: "dir".into(),
            upload: false,
            at: "/tmp/dir".into(),
            summary: FolderSummary::default(),
        });
        assert!(!m.history[0].upload);
        assert!(m.history[0].elapsed.as_secs() >= 3);
    }

    #[test]
    fn one_answer_clears_the_question_for_every_view() {
        // Both views render this one model: a card answered in one is gone from the other by construction.
        let mut m = TransferModel::default();
        m.started(vec![(7, "dir".into(), 0)], true, Mode::Copy, "/srv".into());
        m.on_event(&conflict(70, Some(7)));
        m.on_event(&conflict(71, Some(7)));
        m.on_event(&conflict(70, Some(7)));
        assert_eq!(m.conflicts.len(), 2, "a repeated question is shown once");
        assert_eq!(
            m.batch_rest(&m.conflicts[0].clone()),
            1,
            "the rest of the folder"
        );
        m.answered(70);
        assert_eq!(m.conflicts.len(), 1);
        // Questions about transfers this connection didn't start are ignored.
        m.on_event(&conflict(99, None));
        assert_eq!(m.conflicts.len(), 1);
        // The folder ends: its remaining questions go with it.
        m.on_event(&Event::FolderDone {
            id: 7,
            name: "dir".into(),
            upload: true,
            at: "/srv/dir".into(),
            summary: FolderSummary {
                files: 2,
                folders: 1,
                ..FolderSummary::default()
            },
        });
        assert!(m.conflicts.is_empty());
        match &m.history[0].outcome {
            Outcome::Folder(at, summary) => {
                assert_eq!(at, "/srv/dir");
                assert_eq!(folder_history_summary(summary, false), "2 files, 1 folder");
                assert_eq!(
                    folder_history_summary(summary, true),
                    "2 个文件，1 个文件夹"
                );
                assert!(summary.complete());
            }
            other => panic!("{other:?}"),
        }
    }

    fn ask(id: u64, name: &str) -> InPlaceAsk {
        InPlaceAsk {
            id,
            name: name.into(),
            target: format!("/cfg/{name}"),
            reason: "SCP writes straight onto the file name".into(),
            local: PathBuf::from(format!("/tmp/{name}")),
            remote_dir: "/cfg".into(),
        }
    }

    #[test]
    fn in_place_answers_name_the_file_not_a_list_position() {
        let mut q = InPlaceQueue::default();
        q.push(ask(10, "a.cfg"));
        q.push(ask(11, "b.cfg"));
        q.push(ask(10, "a.cfg"));
        assert_eq!(q.len(), 2, "one question per transfer");
        assert_eq!(q.take_shown(10).map(|a| a.name), Some("a.cfg".into()));
        // A double click (or a click that lands after the list moved) is a no-op, never an answer for b.cfg.
        assert!(q.take_shown(10).is_none());
        assert_eq!(q.shown().map(|a| a.id), Some(11));
        // Only the question on screen can be answered.
        q.push(ask(12, "c.cfg"));
        assert!(q.take_shown(12).is_none());
        assert_eq!(q.take_shown(11).map(|a| a.id), Some(11));
        assert_eq!(q.take_shown(12).map(|a| a.id), Some(12));
        for i in 0..100 {
            q.push(ask(100 + i, "x"));
        }
        assert_eq!(q.len(), IN_PLACE_CAP, "bounded");
    }

    #[test]
    fn transfer_history_renders_existing_rows_in_either_language() {
        let mut model = TransferModel::default();
        model.started(
            vec![(1, "配置.yml".into(), 5), (2, "other.yml".into(), 5)],
            true,
            Mode::Copy,
            "/cfg".into(),
        );
        model.on_event(&Event::TransferSkipped {
            id: 1,
            name: "配置.yml".into(),
            reason: SkipReason::TargetExists,
        });
        model.on_event(&Event::TransferDone {
            id: 2,
            name: "other.yml".into(),
            local_or_remote: "/cfg/other.yml".into(),
            bytes: 5,
            verified: Verified::Sha256("hash".into()),
            commit: jettyterm_files::Commit::Local,
            source: SourceAfter::Kept,
        });

        assert_eq!(
            model.history[0].outcome.detail(true),
            "SHA-256 校验通过 · /cfg/other.yml"
        );
        assert_eq!(
            model.history[0].outcome.detail(false),
            "SHA-256 verified · /cfg/other.yml"
        );
        assert_eq!(model.history[1].outcome.detail(true), "已跳过：目标已存在");
        assert_eq!(
            model.history[1].outcome.detail(false),
            "skipped: it already exists"
        );
        assert_eq!(Outcome::Cancelled.detail(true), "已取消");
        assert_eq!(Outcome::Cancelled.detail(false), "cancelled");
        assert_eq!(
            Outcome::Failed("Permission denied".into()).detail(true),
            "传输失败：Permission denied"
        );
    }

    #[test]
    fn verification_labels_distinguish_scope_and_keep_diagnostics() {
        assert_eq!(
            check_label(
                &Verified::Size {
                    checksum_unavailable: Some("exec denied".into())
                },
                true
            ),
            "文件大小校验通过（未核对校验和：exec denied）"
        );
        assert_eq!(
            check_label(
                &Verified::ByName {
                    sha256: Some("hash".into()),
                    checksum_unavailable: None
                },
                true
            ),
            "SHA-256 校验通过（按文件名）"
        );
        assert_eq!(
            check_label(
                &Verified::NotVerified {
                    reason: "read-back failed".into()
                },
                true
            ),
            "已写入，未校验：read-back failed"
        );
    }

    #[test]
    fn an_unverified_scp_upload_never_reads_as_verified() {
        let label = check_label(
            &Verified::NotVerified {
                reason: "read-back over SCP failed".into(),
            },
            false,
        );
        assert!(label.starts_with("written, not verified"), "{label}");
        assert!(!label.contains("size verified"), "{label}");
    }

    #[test]
    fn an_in_place_question_ends_the_upload_without_writing() {
        // SCP mode: the device has the file and SCP can only write in place, so the engine stopped before writing.
        let mut m = TransferModel::default();
        m.started(
            vec![(3, "fw.bin".into(), 0)],
            true,
            Mode::Copy,
            "flash:".into(),
        );
        let ended = m
            .on_event(&Event::NeedsDirectWrite {
                id: 3,
                name: "fw.bin".into(),
                target: "flash:/fw.bin".into(),
                reason: "SCP writes straight onto the file name".into(),
            })
            .expect("ended");
        assert!(!ended.ok);
        assert!(m.active.is_empty(), "nothing keeps spinning in the strip");
        assert!(
            matches!(&m.history[0].outcome, Outcome::DirectWritePending(w) if w == "flash:/fw.bin"),
            "{:?}",
            m.history[0].outcome
        );
    }

    #[test]
    fn a_lost_connection_fails_what_runs_and_drops_questions() {
        let mut m = TransferModel::default();
        m.started(vec![(1, "a".into(), 1)], false, Mode::Move, "/tmp".into());
        m.on_event(&conflict(1, None));
        m.connection_lost("the SSH connection ended");
        assert!(m.active.is_empty() && m.conflicts.is_empty());
        assert_eq!(
            m.history[0].outcome,
            Outcome::Failed("the SSH connection ended".into())
        );
    }

    #[test]
    fn moves_say_whether_the_source_went() {
        let mut m = TransferModel::default();
        m.started(
            vec![(1, "a".into(), 1), (2, "b".into(), 1)],
            false,
            Mode::Move,
            "/tmp".into(),
        );
        let done = |id, source| Event::TransferDone {
            id,
            name: "x".into(),
            local_or_remote: "/tmp/x".into(),
            bytes: 1,
            verified: Verified::Sha256("ab".into()),
            commit: jettyterm_files::Commit::Local,
            source,
        };
        m.on_event(&done(1, SourceAfter::Removed));
        m.on_event(&done(2, SourceAfter::KeptBecause("it changed".into())));
        let lines: Vec<String> = m.history.iter().map(|f| f.outcome.detail(false)).collect();
        assert_eq!(
            lines,
            [
                "SHA-256 verified · copied, source kept (it changed) · /tmp/x",
                "SHA-256 verified · moved · /tmp/x"
            ]
        );
    }

    #[test]
    fn history_keeps_the_download_and_latest_upload_for_each_external_edit_copy() {
        let mut model = TransferModel::default();
        let first_copy = PathBuf::from("/tmp/first/config.yml");
        let second_copy = PathBuf::from("/tmp/second/config.yml");
        let start = |model: &mut TransferModel, id, upload, copy: Option<&PathBuf>| {
            model.started(
                vec![(id, "config.yml".into(), 10)],
                upload,
                Mode::Copy,
                "/cfg".into(),
            );
            model.active.last_mut().unwrap().edit_copy = copy.cloned();
        };
        let done = |path: &str| {
            Outcome::Done(
                path.into(),
                Verified::Sha256("hash".into()),
                SourceAfter::Kept,
            )
        };

        start(&mut model, 1, false, None);
        model.end(1, done("/tmp/first/config.yml"));
        for id in [2, 3, 4] {
            start(&mut model, id, true, Some(&first_copy));
            model.end(id, done("/cfg/config.yml"));
        }
        assert_eq!(model.history.len(), 2);
        assert!(model.history[0].upload);
        assert!(!model.history[1].upload);

        // A different edit copy and an ordinary upload to the same remote path stay separate.
        start(&mut model, 5, true, Some(&second_copy));
        model.end(5, done("/cfg/config.yml"));
        start(&mut model, 6, true, None);
        model.end(6, done("/cfg/config.yml"));
        assert_eq!(model.history.len(), 4);

        start(&mut model, 7, true, Some(&first_copy));
        model.connection_lost("connection ended");
        assert_eq!(model.history.len(), 4);
        assert_eq!(
            model.history[0].outcome,
            Outcome::Failed("connection ended".into())
        );
        assert_eq!(model.history[0].edit_copy.as_ref(), Some(&first_copy));
        assert!(model.history[1].edit_copy.is_none());
        assert_eq!(model.history[2].edit_copy.as_ref(), Some(&second_copy));
        assert!(!model.history[3].upload);
    }

    #[test]
    fn history_is_bounded() {
        let mut m = TransferModel::default();
        for i in 0..(HISTORY_CAP as u64 + 10) {
            m.started(vec![(i, "f".into(), 0)], true, Mode::Copy, "/".into());
            m.on_event(&Event::TransferCancelled {
                id: i,
                name: "f".into(),
            });
        }
        assert_eq!(m.history.len(), HISTORY_CAP);
    }
}
