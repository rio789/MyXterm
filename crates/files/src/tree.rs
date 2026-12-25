//! The transfer loop, and folder transfers (FTP_COMMANDER_R1 M1).
//!
//! Transfers run one at a time from the FIFO queue. A folder is one queue item that is *walked lazily*: one folder
//! listing at a time is held, and each regular file in it becomes a file transfer of its own (same temp-file,
//! verification, conflict and cleanup code as a single file), so a tree of any size is never capped by the
//! transfer queue and memory stays bounded by one listing plus the stack of folders still to visit.
//!
//! Rules of the walk: links are never followed (neither a link inside the tree nor a link that replaces a folder
//! while it is walked: every folder is checked to still be the real folder right before it is listed); sockets,
//! devices and pipes are skipped; names that can't exist on the other side are skipped and counted; the walk stops at
//! [`MAX_FOLDER_ENTRIES`] entries or [`MAX_FOLDER_DEPTH`] levels and says so. Empty folders are created. A target
//! folder that already exists requires one root confirmation for downloads and uploads that opt in. Other uploads
//! use the per-file conflict policy. A target that is a file or a link is refused for that folder.
//!
//! A move copies each file, verifies it, commits it and only then removes the source file, and only if it is still
//! the file that was copied. Source folders are removed at the end, deepest first, and only when empty, so anything
//! that failed, was skipped or appeared meanwhile keeps its folder ("moved 41 of 44, 3 left in place").

use super::*;
use std::collections::VecDeque;

/// Runs queued transfers until the queue closes (handle dropped or connection ended) and nothing waits for an answer.
pub(super) async fn run<F: RemoteFs>(
    ctx: &Ctx<'_, F>,
    mut queue_rx: mpsc::Receiver<TransferRequest>,
    mut answer_rx: mpsc::Receiver<Answer>,
    ended: &std::cell::Cell<bool>,
) {
    let mut l = Loop {
        ctx: *ctx,
        ended,
        parked: HashMap::new(),
        rerun: VecDeque::new(),
        trees: HashMap::new(),
        walking: None,
        pending_root: None,
    };
    let mut queue_open = true;
    let mut answers_open = true;
    loop {
        // Answers that arrived while a transfer or a walk step ran.
        while answers_open {
            match answer_rx.try_recv() {
                Ok(a) => l.answer(a).await,
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => answers_open = false,
            }
        }
        // Keep the FIFO walk slot reserved until the root decision. Browsing stays independent.
        if l.pending_root.is_some() {
            match answer_rx.recv().await {
                Some(a) => l.answer(a).await,
                None => break,
            }
            continue;
        }
        let t = if let Some(t) = l.rerun.pop_front() {
            t
        } else if let Some(t) = l.walk_next().await {
            t
        } else {
            if !queue_open && (l.parked.is_empty() || !answers_open) {
                break;
            }
            tokio::select! {
                t = queue_rx.recv(), if queue_open => match t {
                    Some(t) => t,
                    None => { queue_open = false; continue; }
                },
                a = answer_rx.recv(), if answers_open => {
                    match a {
                        None => answers_open = false,
                        Some(a) => l.answer(a).await,
                    }
                    continue;
                }
            }
        };
        l.run_one(t).await;
    }
    l.abandon().await;
}

/// One folder of a walk: its path on both sides.
#[derive(Debug, Clone)]
struct DirPair {
    remote: String,
    local: PathBuf,
    depth: usize,
}

#[derive(Debug)]
enum Item {
    File(String, Option<u64>),
    Dir(String),
}

/// A folder transfer in progress.
struct Tree {
    name: String,
    upload: bool,
    mode: Mode,
    /// Where it lands, for the summary.
    at: String,
    /// The folder being expanded and the entries of it not handed out yet.
    cursor: Option<(DirPair, VecDeque<Item>)>,
    /// Folders still to list (depth first).
    pending: Vec<DirPair>,
    /// Source folders visited, in walk order (a move removes them in reverse: children before parents).
    visited: Vec<DirPair>,
    walked: u64,
    walk_done: bool,
    /// Files handed out so far.
    seen: u64,
    total_bytes: u64,
    total_files: Option<u64>,
    /// Counts files as remote directories are listed. Discarded if part of the tree cannot be walked.
    download_discovered: Option<FolderTotals>,
    merge_approved: bool,
    summary: FolderSummary,
}

impl Tree {
    fn progress(&self, id: u64) -> Event {
        let s = &self.summary;
        Event::FolderProgress {
            id,
            name: self.name.clone(),
            files_done: s.files + s.skipped + s.failed,
            files_seen: self.seen,
            files_copied: s.files,
            files_total: self.total_files.filter(|total| *total >= self.seen),
            bytes_done: s.bytes,
        }
    }

    fn error(&mut self, message: String) {
        self.summary.failed += 1;
        self.note(message);
    }

    fn note(&mut self, message: String) {
        if self.summary.errors.len() < MAX_FOLDER_ERRORS {
            self.summary.errors.push(message);
        }
    }

    /// Ends the walk early (cancel, limit, connection gone); files already handed out still finish or fail.
    fn stop_walk(&mut self) {
        self.cursor = None;
        self.pending.clear();
        self.walk_done = true;
    }
}

struct Loop<'c, 'a, F> {
    ctx: Ctx<'a, F>,
    ended: &'c std::cell::Cell<bool>,
    /// Transfers waiting for an answer (they wait aside, the queue keeps moving), with the state the question showed.
    parked: HashMap<u64, (TransferRequest, (u64, Option<u32>))>,
    /// Answered ones, run before anything new.
    rerun: VecDeque<TransferRequest>,
    trees: HashMap<u64, Tree>,
    /// The folder transfer being walked. While it walks, nothing new is taken from the queue (FIFO).
    walking: Option<u64>,
    pending_root: Option<TransferRequest>,
}

impl<F: RemoteFs> Loop<'_, '_, F> {
    async fn answer(&mut self, a: Answer) {
        let control = self.ctx.control;
        let root_id = match &a {
            Answer::Cancel(id) | Answer::Resolve { id, .. } => *id,
        };
        if self
            .pending_root
            .as_ref()
            .is_some_and(|t| t.id() == root_id)
        {
            let Some(t) = self.pending_root.take() else {
                return;
            };
            if control.stopped(root_id) || self.ended.get() || matches!(a, Answer::Cancel(_)) {
                self.finished(t, Err(Stop::Cancelled)).await;
            } else if matches!(
                a,
                Answer::Resolve {
                    choice: ConflictChoice::Overwrite,
                    ..
                }
            ) {
                self.start_tree(t, true).await;
            } else {
                self.finished(t, Err(Stop::Skipped(SkipReason::FolderSkipped)))
                    .await;
            }
            return;
        }
        match a {
            Answer::Cancel(id) => {
                if let Some((t, _)) = self.parked.remove(&id) {
                    self.finished(t, Err(Stop::Cancelled)).await;
                } else if self.trees.contains_key(&id) {
                    // The folder: its waiting questions go away now; a running file stops before its next chunk.
                    let children: Vec<u64> = self
                        .parked
                        .keys()
                        .copied()
                        .filter(|k| control.parent_of(*k) == Some(id))
                        .collect();
                    for child in children {
                        if let Some((t, _)) = self.parked.remove(&child) {
                            self.finished(t, Err(Stop::Cancelled)).await;
                        }
                    }
                    let mut queued = Vec::new();
                    self.rerun.retain(|t| {
                        let mine = t.folder() == Some(id);
                        if mine {
                            queued.push(t.clone());
                        }
                        !mine
                    });
                    for t in queued {
                        self.finished(t, Err(Stop::Cancelled)).await;
                    }
                    if let Some(tree) = self.trees.get_mut(&id) {
                        tree.summary.cancelled = true;
                        tree.stop_walk();
                    }
                    if self.walking == Some(id) {
                        self.walking = None;
                    }
                    self.maybe_finish_tree(id).await;
                }
            }
            Answer::Resolve {
                id,
                choice,
                apply_all,
            } => {
                if let Some((mut t, shown)) = self.parked.remove(&id) {
                    if apply_all {
                        control.remember(id, choice);
                        // The rest of the batch that is already waiting takes the same answer.
                        let batch = control.batch_of(id);
                        let same: Vec<u64> = self
                            .parked
                            .keys()
                            .copied()
                            .filter(|other| control.batch_of(*other) == batch)
                            .collect();
                        for other in same {
                            if let Some((o, _)) = self.parked.remove(&other) {
                                self.rerun.push_back(o);
                            }
                        }
                    }
                    t.set_answer(Some((choice, shown)));
                    self.rerun.push_front(t);
                }
            }
        }
    }

    async fn run_one(&mut self, t: TransferRequest) {
        let ctx = self.ctx;
        let id = t.id();
        let result = if self.ended.get() {
            Err(Stop::Failed("the SSH connection ended".into()))
        } else if ctx.control.stopped(id) {
            Err(Stop::Cancelled)
        } else if matches!(
            &t,
            TransferRequest::Download { edit: Some(_), .. }
                | TransferRequest::Upload { edit: Some(_), .. }
        ) {
            self.transfer(&t).await
        } else if t.folder().is_none() {
            match self.folder_root(&t).await {
                Ok(true) if matches!(t, TransferRequest::Upload { direct: true, .. }) => Err(
                    Stop::Failed("in-place writes are chosen per file, never for a folder".into()),
                ),
                Ok(true) => {
                    self.start_tree(t, false).await;
                    return;
                }
                Ok(false) => self.transfer(&t).await,
                Err(message) => Err(Stop::Failed(message)),
            }
        } else {
            self.transfer(&t).await
        };
        if let Err(Stop::Park(shown)) = result {
            let mut t = t;
            t.set_answer(None);
            self.parked.insert(id, (t, shown));
            return;
        }
        self.finished(t, result).await;
    }

    /// Runs one file transfer. Files of a folder report their progress under the folder's id.
    async fn transfer(&self, t: &TransferRequest) -> Result<Done, Stop> {
        let name = t.name();
        let folder = t.folder();
        let notify = self.ctx.notify;
        // One child runs at a time. Parked conflicts have not written any data.
        let aggregate = folder
            .and_then(|id| self.trees.get(&id))
            .map(|tree| (tree.summary.bytes, tree.total_bytes));
        let remap = move |e: Event| match (e, folder) {
            (
                Event::TransferProgress {
                    name, done, total, ..
                },
                Some(parent),
            ) => notify(Event::TransferProgress {
                id: parent,
                name,
                done: aggregate.map_or(done, |(base, _)| base.saturating_add(done)),
                total: aggregate.map_or(total, |(_, size)| size),
            }),
            (e, _) => notify(e),
        };
        let ctx = Ctx {
            merge_approved: folder
                .and_then(|id| self.trees.get(&id))
                .is_some_and(|tree| tree.merge_approved),
            notify: &remap,
            ..self.ctx
        };
        let strict = folder.is_some();
        match t {
            TransferRequest::Download {
                id,
                remote,
                local_dir,
                answer,
                edit,
                ..
            } => {
                download(
                    &ctx,
                    remote,
                    local_dir,
                    *id,
                    &name,
                    *answer,
                    strict,
                    edit.as_ref(),
                )
                .await
            }
            TransferRequest::Upload {
                id,
                local,
                remote_dir,
                answer,
                direct,
                edit,
                ..
            } => {
                let kind = match (strict, *direct) {
                    (true, _) => UploadKind::InFolder,
                    (false, true) => UploadKind::InPlace,
                    (false, false) => UploadKind::File,
                };
                upload(
                    &ctx,
                    local,
                    remote_dir,
                    *id,
                    &name,
                    *answer,
                    kind,
                    edit.as_ref(),
                )
                .await
            }
        }
    }

    /// Whether a top-level request names a folder (`Ok(true)`), a file (`Ok(false)`), or a link to a folder (refused:
    /// folder copies never follow links).
    async fn folder_root(&self, t: &TransferRequest) -> Result<bool, String> {
        match t {
            TransferRequest::Download { remote, .. } => {
                let Ok(m) = self.ctx.fs.lstat(remote).await else {
                    return Ok(false); // the file transfer reports the error
                };
                if m.is_symlink() {
                    let follows_to_dir = self.ctx.fs.stat(remote).await.is_ok_and(|m| m.is_dir());
                    return if follows_to_dir {
                        Err(format!(
                            "{remote} is a link to a folder; links are not followed when copying folders (open it and copy what is inside)"
                        ))
                    } else {
                        Ok(false)
                    };
                }
                Ok(m.is_dir())
            }
            TransferRequest::Upload { local, .. } => {
                let Ok(m) = tokio::fs::symlink_metadata(local).await else {
                    return Ok(false);
                };
                if m.file_type().is_symlink() {
                    return if tokio::fs::metadata(local).await.is_ok_and(|m| m.is_dir()) {
                        Err(format!(
                            "{} is a link to a folder; links are not followed when copying folders (open it and copy what is inside)",
                            local.display()
                        ))
                    } else {
                        Ok(false)
                    };
                }
                Ok(m.is_dir())
            }
        }
    }

    async fn start_tree(&mut self, t: TransferRequest, merge_approved: bool) {
        let ctx = self.ctx;
        let id = t.id();
        let name = t.name();
        let upload = matches!(t, TransferRequest::Upload { .. });
        let root: Result<(DirPair, bool), String> = match &t {
            TransferRequest::Download {
                remote, local_dir, ..
            } => {
                async {
                    if merge_approved {
                        let source = ctx
                            .fs
                            .lstat(remote)
                            .await
                            .map_err(|e| format!("{remote}: {e}"))?;
                        if source.is_symlink() || !source.is_dir() {
                            return Err(format!(
                                "{remote} is no longer a regular folder; not copied"
                            ));
                        }
                    }
                    let canon = ctx
                        .fs
                        .canonicalize(remote)
                        .await
                        .map_err(|e| format!("{remote}: {e}"))?;
                    let local = local_name(&name)
                        .map(|n| local_dir.join(n))
                        .ok_or_else(|| {
                            format!("“{name}” can't be a folder name on this computer")
                        })?;
                    let created = ensure_local_dir(&local).await?;
                    Ok((
                        DirPair {
                            remote: canon,
                            local,
                            depth: 0,
                        },
                        created,
                    ))
                }
                .await
            }
            TransferRequest::Upload {
                local, remote_dir, ..
            } => {
                async {
                    let remote = join_remote(remote_dir, &name)
                        .ok_or_else(|| format!("“{name}” isn't a valid name on the server"))?;
                    let created = ensure_remote_dir(ctx.fs, &remote).await?;
                    Ok((
                        DirPair {
                            remote,
                            local: local.clone(),
                            depth: 0,
                        },
                        created,
                    ))
                }
                .await
            }
        };
        let (pair, created) = match root {
            Ok(r) => r,
            Err(message) => {
                self.finished(t, Err(Stop::Failed(message))).await;
                return;
            }
        };
        let at = if upload {
            pair.remote.clone()
        } else {
            pair.local.display().to_string()
        };
        let confirm_root = !upload
            || matches!(
                t,
                TransferRequest::Upload {
                    confirm_folder: true,
                    ..
                }
            );
        if !created && !merge_approved && confirm_root {
            (ctx.notify)(Event::Conflict {
                id,
                directory: true,
                name,
                upload,
                target: at,
                local_size: 0,
                remote_size: 0,
                local_mtime: None,
                remote_mtime: None,
                folder: None,
            });
            self.pending_root = Some(t);
            return;
        }
        let totals = if upload {
            upload_totals(&pair.local, || ctx.control.stopped(id) || self.ended.get()).await
        } else {
            None
        };
        let tree = Tree {
            merge_approved,
            total_bytes: totals.and_then(|totals| totals.bytes).unwrap_or(0),
            total_files: totals.map(|totals| totals.files),
            download_discovered: (!upload).then_some(FolderTotals {
                bytes: Some(0),
                files: 0,
            }),
            name,
            upload,
            mode: t.mode(),
            at,
            cursor: None,
            pending: vec![pair],
            visited: Vec::new(),
            walked: 0,
            walk_done: false,
            seen: 0,
            summary: FolderSummary {
                folders: 1,
                ..FolderSummary::default()
            },
        };
        (ctx.notify)(Event::TransferProgress {
            id,
            name: tree.name.clone(),
            done: 0,
            total: tree.total_bytes,
        });
        (ctx.notify)(tree.progress(id));
        self.trees.insert(id, tree);
        self.walking = Some(id);
    }

    /// The walking folder's next file transfer, expanding folders as needed. `None` when no folder is walking (or the
    /// walk just ended).
    async fn walk_next(&mut self) -> Option<TransferRequest> {
        let ctx = self.ctx;
        let tid = self.walking?;
        loop {
            let ended = self.ended.get();
            let Some(tree) = self.trees.get_mut(&tid) else {
                self.walking = None;
                return None;
            };
            if ended || ctx.control.stopped(tid) {
                if ended {
                    tree.summary.stopped = Some("the SSH connection ended".into());
                } else {
                    tree.summary.cancelled = true;
                }
                tree.stop_walk();
                self.walking = None;
                self.maybe_finish_tree(tid).await;
                return None;
            }
            if let Some((pair, items)) = tree.cursor.as_mut() {
                let Some(item) = items.pop_front() else {
                    tree.cursor = None;
                    continue;
                };
                let pair = pair.clone();
                match item {
                    Item::File(name, _) => {
                        let child = ctx.control.register_child(tid);
                        tree.seen += 1;
                        let (mode, upload) = (tree.mode, tree.upload);
                        return Some(if upload {
                            TransferRequest::Upload {
                                id: child,
                                local: pair.local.join(&name),
                                remote_dir: pair.remote,
                                answer: None,
                                mode,
                                folder: Some(tid),
                                confirm_folder: false,
                                direct: false,
                                edit: None,
                            }
                        } else {
                            match join_remote(&pair.remote, &name) {
                                Some(remote) => TransferRequest::Download {
                                    id: child,
                                    remote,
                                    local_dir: pair.local,
                                    answer: None,
                                    mode,
                                    folder: Some(tid),
                                    edit: None,
                                },
                                None => {
                                    ctx.control.finish(child);
                                    tree.summary.names_skipped += 1;
                                    continue;
                                }
                            }
                        });
                    }
                    Item::Dir(name) => {
                        if pair.depth + 1 > MAX_FOLDER_DEPTH {
                            tree.download_discovered = None;
                            tree.summary.stopped = Some(format!(
                                "folders nested deeper than {MAX_FOLDER_DEPTH} levels were not copied"
                            ));
                            continue;
                        }
                        let made = if tree.upload {
                            match join_remote(&pair.remote, &name) {
                                Some(remote) => {
                                    ensure_remote_dir(ctx.fs, &remote).await.map(|_| DirPair {
                                        remote,
                                        local: pair.local.join(&name),
                                        depth: pair.depth + 1,
                                    })
                                }
                                None => Err(format!("“{name}” isn't a valid name on the server")),
                            }
                        } else {
                            match (join_remote(&pair.remote, &name), local_name(&name)) {
                                (Some(remote), Some(local)) => {
                                    let local = pair.local.join(local);
                                    ensure_local_dir(&local).await.map(|_| DirPair {
                                        remote,
                                        local,
                                        depth: pair.depth + 1,
                                    })
                                }
                                _ => {
                                    Err(format!("“{name}” can't be a folder name on this computer"))
                                }
                            }
                        };
                        match made {
                            Ok(child) => {
                                tree.summary.folders += 1;
                                tree.pending.push(child);
                            }
                            Err(e) => {
                                tree.download_discovered = None;
                                tree.error(e);
                            }
                        }
                        continue;
                    }
                }
            }
            let Some(dir) = tree.pending.pop() else {
                tree.walk_done = true;
                self.walking = None;
                self.maybe_finish_tree(tid).await;
                return None;
            };
            let listed = if tree.upload {
                list_local_dir(&dir.local).await
            } else {
                list_remote_dir(ctx.fs, &dir.remote).await
            };
            match listed {
                Ok(listing) => {
                    tree.summary.links_skipped += listing.links;
                    tree.summary.special_skipped += listing.special;
                    tree.summary.names_skipped += listing.bad_names;
                    tree.walked += listing.links + listing.special + listing.bad_names;
                    let mut items = VecDeque::with_capacity(listing.items.len());
                    let mut has_dirs = false;
                    for item in listing.items {
                        tree.walked += 1;
                        if tree.walked > MAX_FOLDER_ENTRIES {
                            tree.summary.stopped = Some(format!(
                                "more than {MAX_FOLDER_ENTRIES} items; the rest was not copied"
                            ));
                            break;
                        }
                        match &item {
                            Item::Dir(_) => has_dirs = true,
                            Item::File(_, size) => {
                                if let Some(totals) = tree.download_discovered.as_mut() {
                                    totals.add_file(*size);
                                }
                            }
                        }
                        items.push_back(item);
                    }
                    let over = tree.walked > MAX_FOLDER_ENTRIES;
                    tree.visited.push(dir.clone());
                    tree.cursor = Some((dir, items));
                    if over {
                        tree.pending.clear();
                        tree.download_discovered = None;
                    }
                    // This is the last directory to list. All its files can now use the final denominator.
                    if !has_dirs
                        && tree.pending.is_empty()
                        && let Some(totals) = tree.download_discovered.take()
                    {
                        tree.total_files = Some(totals.files);
                        tree.total_bytes = totals.bytes.unwrap_or(0);
                        (ctx.notify)(Event::TransferProgress {
                            id: tid,
                            name: tree.name.clone(),
                            done: tree.summary.bytes,
                            total: tree.total_bytes,
                        });
                        (ctx.notify)(tree.progress(tid));
                    }
                }
                Err(e) => {
                    tree.download_discovered = None;
                    tree.error(e);
                }
            }
        }
    }

    /// A transfer ended: report it (top level) or count it into its folder.
    async fn finished(&mut self, t: TransferRequest, result: Result<Done, Stop>) {
        let ctx = self.ctx;
        let (id, name) = (t.id(), t.name());
        let notify = ctx.notify;
        let Some(parent) = t.folder() else {
            ctx.control.finish(id);
            notify(match result {
                Ok(done) => {
                    let source = if t.mode() == Mode::Move {
                        remove_source(ctx.fs, &t, done.source).await
                    } else {
                        SourceAfter::Kept
                    };
                    Event::TransferDone {
                        id,
                        name,
                        local_or_remote: done.at,
                        bytes: done.bytes,
                        verified: done.verified,
                        commit: done.commit,
                        source,
                    }
                }
                Err(Stop::Cancelled) => Event::TransferCancelled { id, name },
                Err(Stop::Skipped(reason)) => Event::TransferSkipped { id, name, reason },
                Err(Stop::Failed(message) | Stop::FailedKeep(message)) => {
                    Event::TransferFailed { id, name, message }
                }
                Err(Stop::NeedsDirect { target, reason }) => Event::NeedsDirectWrite {
                    id,
                    name,
                    target,
                    reason,
                },
                Err(Stop::Park(_)) => unreachable!("parked transfers are not finished"),
            });
            return;
        };
        let moved = match &result {
            Ok(done) if t.mode() == Mode::Move => {
                Some(remove_source(ctx.fs, &t, done.source).await)
            }
            _ => None,
        };
        ctx.control.finish(id);
        let Some(tree) = self.trees.get_mut(&parent) else {
            return;
        };
        match result {
            Ok(done) => {
                tree.summary.files += 1;
                tree.summary.bytes += done.bytes;
                match moved {
                    Some(SourceAfter::Removed) => bump_moved(&mut tree.summary, true),
                    Some(SourceAfter::KeptBecause(why)) => {
                        bump_moved(&mut tree.summary, false);
                        tree.note(format!("{name}: copied, source kept: {why}"));
                    }
                    _ => {}
                }
            }
            Err(stop) => {
                // A move leaves the source of every file that didn't arrive where it is.
                if tree.mode == Mode::Move {
                    bump_moved(&mut tree.summary, false);
                }
                match stop {
                    Stop::Cancelled => tree.summary.cancelled = true,
                    Stop::Skipped(_) => tree.summary.skipped += 1,
                    Stop::Failed(m) | Stop::FailedKeep(m) => tree.error(format!("{name}: {m}")),
                    Stop::NeedsDirect { reason, .. } => tree.error(format!(
                        "{name}: {reason}; nothing was written (in-place writes are chosen per file)"
                    )),

                    Stop::Park(_) => unreachable!("parked transfers are not finished"),
                }
            }
        }
        notify(tree.progress(parent));
        self.maybe_finish_tree(parent).await;
    }

    /// Reports a folder transfer once its walk is over and none of its files waits or runs.
    async fn maybe_finish_tree(&mut self, tid: u64) {
        let control = self.ctx.control;
        let Some(tree) = self.trees.get(&tid) else {
            return;
        };
        if !tree.walk_done || self.walking == Some(tid) {
            return;
        }
        let busy = self
            .parked
            .keys()
            .any(|k| control.parent_of(*k) == Some(tid))
            || self.rerun.iter().any(|t| t.folder() == Some(tid));
        if busy {
            return;
        }
        let Some(mut tree) = self.trees.remove(&tid) else {
            return;
        };
        if tree.mode == Mode::Move && !tree.summary.cancelled {
            // Deepest first; a folder that still holds anything (failed, skipped, links, new files) stays.
            let visited = std::mem::take(&mut tree.visited);
            for dir in visited.iter().rev() {
                let removed = if tree.upload {
                    remove_local_dir(&dir.local).await
                } else {
                    remove_remote_dir(self.ctx.fs, &dir.remote).await
                };
                bump_moved(&mut tree.summary, removed);
            }
        }
        control.finish(tid);
        (self.ctx.notify)(Event::FolderDone {
            id: tid,
            name: tree.name,
            upload: tree.upload,
            at: tree.at,
            summary: tree.summary,
        });
    }

    /// The handle or the connection is gone: nobody can answer the questions still waiting.
    async fn abandon(&mut self) {
        if let Some(t) = self.pending_root.take() {
            self.finished(t, Err(Stop::Cancelled)).await;
        }
        let parked: Vec<TransferRequest> = self.parked.drain().map(|(_, (t, _))| t).collect();
        for t in parked {
            self.finished(
                t,
                Err(Stop::Failed(
                    "the connection ended before the question was answered; nothing was written"
                        .into(),
                )),
            )
            .await;
        }
        let rest: Vec<TransferRequest> = self.rerun.drain(..).collect();
        for t in rest {
            self.finished(t, Err(Stop::Failed("the connection ended".into())))
                .await;
        }
        self.walking = None;
        let ids: Vec<u64> = self.trees.keys().copied().collect();
        for id in ids {
            if let Some(tree) = self.trees.get_mut(&id) {
                tree.stop_walk();
                if tree.summary.stopped.is_none() && !tree.summary.cancelled {
                    tree.summary.stopped = Some("the connection ended".into());
                }
            }
            self.maybe_finish_tree(id).await;
        }
    }
}

fn bump_moved(s: &mut FolderSummary, removed: bool) {
    let (r, l) = s.moved.unwrap_or((0, 0));
    s.moved = Some(if removed { (r + 1, l) } else { (r, l + 1) });
}

/// A folder, created if missing. `Ok(true)` = created, `Ok(false)` = it was already there (merged into). A file or a
/// link with that name is refused: nothing is written through a link.
async fn ensure_local_dir(path: &Path) -> Result<bool, String> {
    match tokio::fs::create_dir(path).await {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            match tokio::fs::symlink_metadata(path).await {
                Ok(m) if m.file_type().is_dir() => Ok(false),
                Ok(m) if m.file_type().is_symlink() => Err(format!(
                    "{} is a link; nothing was copied into it",
                    path.display()
                )),
                Ok(_) => Err(format!(
                    "a file named {} is in the way; that folder was not copied",
                    path.display()
                )),
                Err(e) => Err(format!("{}: {e}", path.display())),
            }
        }
        Err(e) => Err(format!("couldn't create {}: {e}", path.display())),
    }
}

/// Remote counterpart of [`ensure_local_dir`].
async fn ensure_remote_dir<F: RemoteFs>(fs: &F, path: &str) -> Result<bool, String> {
    if let Ok(m) = fs.lstat(path).await {
        return if m.is_symlink() {
            Err(format!("{path} is a link; nothing was copied into it"))
        } else if m.is_dir() {
            Ok(false)
        } else {
            Err(format!(
                "a file named {path} is in the way; that folder was not copied"
            ))
        };
    }
    match fs.mkdir(path).await {
        Ok(()) => Ok(true),
        Err(e) => match fs.lstat(path).await {
            // Created by someone else in the meantime: merge, unless it isn't a real folder.
            Ok(m) if m.is_dir() && !m.is_symlink() => Ok(false),
            _ => Err(format!("couldn't create {path}: {e}")),
        },
    }
}

struct Listing {
    items: Vec<Item>,
    links: u64,
    special: u64,
    bad_names: u64,
}

/// One remote folder's entries, after checking it is still the real folder the walk built the path for (not a link
/// swapped in: the walk only builds canonical paths, so a canonical path that differs means a link).
async fn list_remote_dir<F: RemoteFs>(fs: &F, path: &str) -> Result<Listing, String> {
    let m = fs.lstat(path).await.map_err(|e| format!("{path}: {e}"))?;
    let canon = fs
        .canonicalize(path)
        .await
        .map_err(|e| format!("{path}: {e}"))?;
    if !m.is_dir() || m.is_symlink() || canon != path {
        return Err(format!(
            "{path} is no longer the folder it was (a link?); not followed"
        ));
    }
    let mut out = Listing {
        items: Vec::new(),
        links: 0,
        special: 0,
        bad_names: 0,
    };
    for e in fs.list(path).await.map_err(|e| format!("{path}: {e}"))? {
        let name = e.name;
        if name == "." || name == ".." {
            continue;
        }
        if name.contains('/') || name.contains('\0') || name.is_empty() {
            out.bad_names += 1;
            continue;
        }
        let m = e.meta;
        if m.is_symlink() {
            out.links += 1;
        } else if m.is_dir() {
            out.items.push(Item::Dir(name));
        } else if m.is_regular() {
            out.items.push(Item::File(name, m.size));
        } else {
            out.special += 1;
        }
    }
    // Files first, then folders, each by name: a stable, predictable order.
    sort_items(&mut out.items);
    Ok(out)
}

#[derive(Clone, Copy)]
struct FolderTotals {
    bytes: Option<u64>,
    files: u64,
}

impl FolderTotals {
    fn add_file(&mut self, size: Option<u64>) {
        self.files += 1;
        self.bytes = self
            .bytes
            .zip(size)
            .and_then(|(n, size)| n.checked_add(size));
    }
}

/// Snapshot only. The actual transfer still validates every entry during its lazy walk.
/// Missing metadata or a limit leaves progress indeterminate without failing the upload.
async fn upload_totals(root: &Path, stopped: impl Fn() -> bool) -> Option<FolderTotals> {
    let mut pending = vec![(root.to_owned(), 0usize)];
    let mut bytes = 0u64;
    let mut files = 0;
    let mut remaining = MAX_FOLDER_ENTRIES;
    while let Some((dir, depth)) = pending.pop() {
        if stopped()
            || depth > MAX_FOLDER_DEPTH
            || !tokio::fs::symlink_metadata(&dir).await.ok()?.is_dir()
        {
            return None;
        }
        let mut entries = tokio::fs::read_dir(dir).await.ok()?;
        while let Some(entry) = entries.next_entry().await.ok()? {
            if stopped() {
                return None;
            }
            remaining = remaining.checked_sub(1)?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if join_remote("/", &name).is_none() {
                continue;
            }
            let meta = entry.metadata().await.ok()?;
            if meta.is_dir() {
                pending.push((entry.path(), depth + 1));
            } else if meta.is_file() {
                bytes = bytes.checked_add(meta.len())?;
                files += 1;
            }
        }
    }
    Some(FolderTotals {
        bytes: Some(bytes),
        files,
    })
}

/// One local folder's entries (no link is followed: `file_type` of a directory entry is the link's own type).
async fn list_local_dir(path: &Path) -> Result<Listing, String> {
    let m = tokio::fs::symlink_metadata(path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if !m.file_type().is_dir() {
        return Err(format!(
            "{} is no longer the folder it was (a link?); not followed",
            path.display()
        ));
    }
    let mut rd = tokio::fs::read_dir(path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Listing {
        items: Vec::new(),
        links: 0,
        special: 0,
        bad_names: 0,
    };
    loop {
        let e = match rd.next_entry().await {
            Ok(Some(e)) => e,
            Ok(None) => break,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let Ok(name) = e.file_name().into_string() else {
            out.bad_names += 1; // not UTF-8: can't be named on the server without guessing
            continue;
        };
        if join_remote("/", &name).is_none() {
            out.bad_names += 1;
            continue;
        }
        match e.file_type().await {
            Ok(ft) if ft.is_symlink() => out.links += 1,
            Ok(ft) if ft.is_dir() => out.items.push(Item::Dir(name)),
            Ok(ft) if ft.is_file() => out.items.push(Item::File(name, None)),
            Ok(_) => out.special += 1,
            Err(_) => out.bad_names += 1,
        }
    }
    sort_items(&mut out.items);
    Ok(out)
}

fn sort_items(items: &mut [Item]) {
    items.sort_by(|a, b| match (a, b) {
        (Item::File(x, _), Item::File(y, _)) | (Item::Dir(x), Item::Dir(y)) => x.cmp(y),
        (Item::File(..), Item::Dir(_)) => std::cmp::Ordering::Less,
        (Item::Dir(_), Item::File(..)) => std::cmp::Ordering::Greater,
    });
}

/// A move's last step for one file: remove the source, but only while it is still the regular file that was copied
/// (same size and modification time). Anything else keeps it and says why.
async fn remove_source<F: RemoteFs>(
    fs: &F,
    t: &TransferRequest,
    copied: (u64, Option<u32>),
) -> SourceAfter {
    match t {
        TransferRequest::Download { remote, .. } => match fs.lstat(remote).await {
            Ok(m) if m.is_symlink() => SourceAfter::KeptBecause(
                "it is a link; only the file it points to was copied".into(),
            ),
            Ok(m) if m.is_regular() && (m.size.unwrap_or(0), m.mtime) == copied => {
                match fs.remove(remote).await {
                    Ok(()) => SourceAfter::Removed,
                    Err(e) => SourceAfter::KeptBecause(format!("couldn't remove it: {e}")),
                }
            }
            Ok(_) => SourceAfter::KeptBecause("it changed after it was copied".into()),
            Err(e) => SourceAfter::KeptBecause(format!("couldn't check it: {e}")),
        },
        TransferRequest::Upload { local, .. } => match tokio::fs::symlink_metadata(local).await {
            Ok(m) if m.file_type().is_symlink() => SourceAfter::KeptBecause(
                "it is a link; only the file it points to was copied".into(),
            ),
            Ok(m) if m.file_type().is_file() && (m.len(), mtime_secs(&m)) == copied => {
                match tokio::fs::remove_file(local).await {
                    Ok(()) => SourceAfter::Removed,
                    Err(e) => SourceAfter::KeptBecause(format!("couldn't remove it: {e}")),
                }
            }
            Ok(_) => SourceAfter::KeptBecause("it changed after it was copied".into()),
            Err(e) => SourceAfter::KeptBecause(format!("couldn't check it: {e}")),
        },
    }
}

/// Removes a source folder of a move if it is empty (and still a real folder). `true` when removed.
async fn remove_local_dir(path: &Path) -> bool {
    match tokio::fs::symlink_metadata(path).await {
        Ok(m) if m.file_type().is_dir() => tokio::fs::remove_dir(path).await.is_ok(),
        _ => false,
    }
}

async fn remove_remote_dir<F: RemoteFs>(fs: &F, path: &str) -> bool {
    match fs.lstat(path).await {
        Ok(m) if m.is_dir() && !m.is_symlink() => fs.rmdir(path).await.is_ok(),

        _ => false,
    }
}
