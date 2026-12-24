use super::*;
use crate::i18n::text;

pub(super) struct Popup {
    at: gpui::Point<gpui::Pixels>,
    dir: String,
    name: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Refresh,
    Copy,
    Home,
    Edit,
    Download,
    Upload,
    Folder,
    File,
    Rename,
    Delete,
    QuickDelete,
    Permissions,
}
use Action::*;

const BACKGROUND: &[Action] = &[Refresh, Copy, Home, Upload, Folder, File];
const ENTRY: &[Action] = &[
    Refresh,
    Copy,
    Edit,
    Download,
    Upload,
    Folder,
    File,
    Rename,
    Permissions,
    Delete,
    QuickDelete,
];

impl Action {
    fn details(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Refresh => ("sftp-menu-refresh", "Refresh", "refresh"),
            Copy => ("sftp-menu-copy", "Copy path", "copy"),
            Home => ("sftp-menu-home", "Set as start folder", "star"),
            Edit => ("sftp-menu-edit", "Edit", "file"),
            Download => ("sftp-menu-download", "Download", "download"),
            Upload => ("sftp-menu-upload", "Upload…", "upload"),
            Folder => ("sftp-menu-folder", "New folder", "folder-plus"),
            File => ("sftp-menu-file", "New file", "plus"),
            Rename => ("sftp-menu-rename", "Rename", "file"),
            Permissions => ("sftp-menu-permissions", "Permissions", "lock"),
            Delete => ("sftp-menu-delete", "Delete", "trash"),
            QuickDelete => ("sftp-menu-quick-delete", "Quick Delete (rm)", "trash"),
        }
    }
}

impl FilesPanel {
    pub(super) fn show_popup(
        &mut self,
        row: Option<usize>,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.conn != Conn::Ready
            || self.loading
            || self.list.path.is_empty()
            || self.error.is_some()
            || self.top_card(cx).is_some()
        {
            return;
        }
        self.list.selected = row;
        self.path_field = None;
        self.new_folder = None;
        self.rename = None;
        self.chmod = None;
        self.popup = Some(Popup {
            at: ev.position,
            dir: self.list.path.clone(),
            name: self.list.selected_entry().map(|e| e.name.clone()),
        });
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    fn run_popup(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.popup.take() else {
            return;
        };
        cx.notify();
        if self.conn != Conn::Ready
            || self.loading
            || self.top_card(cx).is_some()
            || menu.dir != self.list.path
            || menu.name.as_deref() != self.list.selected_entry().map(|e| e.name.as_str())
        {
            return;
        }
        window.focus(&self.list_focus, cx);
        match action {
            Refresh => self.refresh(cx),
            Copy => self.copy_path(cx),
            Home => {
                if self.follow {
                    self.toggle_follow(cx);
                }
                self.start_dir = Some(self.list.path.clone());
                cx.emit(FilesEvent::StartDirectory(self.list.path.clone()));
                self.notice = Some(text(cx, "sftp-menu-set", "Start folder set"));
            }
            Edit => self.begin_edit(cx),
            Download => self.download_selected(cx),
            Upload => self.upload_dialog(cx),
            Folder | File => {
                self.begin_new_folder(window, cx);
                self.creating_file = action == File;
            }
            Rename => self.begin_rename(window, cx),
            Permissions => self.begin_chmod(window, cx),
            Delete => self.begin_delete(false, cx),
            QuickDelete => self.begin_delete(true, cx),
        }
    }

    pub(super) fn popup_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let menu = self.popup.as_ref()?;
        let actions = if menu.name.is_some() {
            ENTRY
        } else {
            BACKGROUND
        };
        let mut body = div()
            .id("sftp-popup")
            .occlude()
            .w(px(196.))
            .p_1()
            .flex()
            .flex_col()
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .rounded(px(size::R_LG))
            .shadow(theme::elevation(2))
            .on_mouse_down_out(cx.listener(|p, _, _, cx| {
                p.popup = None;
                cx.notify();
            }));
        for &action in actions {
            if matches!(action, Edit | Folder | Rename | Delete)
                || (action == Upload && menu.name.is_none())
            {
                body = body.child(div().mx_1().my(px(3.)).h(px(1.)).bg(c(color::SEPARATOR)));
            }
            let (key, label, glyph) = action.details();
            let enabled = match action {
                Edit => self
                    .list
                    .selected_entry()
                    .is_some_and(|e| !e.is_dir && !e.is_symlink),
                Download => self.download_entry().is_some(),
                _ => true,
            };
            let fg = if matches!(action, Delete | QuickDelete) {
                color::ERROR
            } else {
                color::TEXT
            };
            body =
                body.child(
                    div()
                        .id(key)
                        .debug_selector(move || key.into())
                        .h(px(28.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(px(size::R_SM))
                        .text_size(px(size::UI_TEXT))
                        .text_color(c(fg))
                        .child(icon(glyph, 14., fg))
                        .child(text(cx, key, label))
                        .when(!enabled, |d| d.opacity(0.4))
                        .when(enabled, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.bg(c(color::HOVER)))
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.run_popup(action, window, cx)
                                }))
                        }),
                );
        }
        Some(gpui::deferred(
            gpui::anchored()
                .position(menu.at)
                .snap_to_window()
                .child(body),
        ))
    }

    pub(super) fn name_hint(&self, cx: &App) -> String {
        if self.creating_file {
            text(cx, "sftp-menu-filename", "Enter a file name…")
        } else {
            text(cx, "sftp-menu-foldername", "Enter a folder name…")
        }
    }
}

// Keep one private copy per remote path. Navigation never changes its destination.
pub(super) struct EditCopy {
    temp: Option<tempfile::TempDir>,
    name: String,
    dir: String,
    session: jettyterm_files::EditSession,
    transfer: Option<u64>,
    synced: Option<EditStamp>,
    pending: Option<(EditStamp, tempfile::TempDir)>,
    dirty: bool,
    preparing: bool,
    watch: Option<Task<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EditStamp {
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, i64, i64),
}

impl EditStamp {
    fn read(path: &std::path::Path) -> std::io::Result<Self> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() {
            return Err(std::io::Error::other("Not a regular file"));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            size: meta.len(),
            modified: meta.modified()?,
            #[cfg(unix)]
            identity: (meta.ino(), meta.ctime(), meta.ctime_nsec()),
        })
    }
}

impl Drop for EditCopy {
    fn drop(&mut self) {
        if self.synced.is_some()
            && (self.preparing || EditStamp::read(&self.path()).ok() != self.synced)
        {
            self.keep();
        }
    }
}

impl EditCopy {
    fn path(&self) -> PathBuf {
        self.temp
            .as_ref()
            .expect("edit directory")
            .path()
            .join(&self.name)
    }

    fn keep(&mut self) -> Option<PathBuf> {
        self.synced = None;
        self.temp.take().map(|temp| temp.keep().join(&self.name))
    }

    fn open(&self) -> std::io::Result<()> {
        let path = self.path();
        if !path.symlink_metadata()?.is_file() {
            return Err(std::io::Error::other("Not a regular file"));
        }
        // Never use the file association: a remote file may be executable.
        #[cfg(target_os = "macos")]
        let mut child = std::process::Command::new("/usr/bin/open")
            .arg("-e")
            .arg(path)
            .spawn()?;
        #[cfg(windows)]
        let mut child = std::process::Command::new("notepad.exe")
            .arg(path)
            .spawn()?;
        #[cfg(not(any(target_os = "macos", windows)))]
        let mut child = ["gedit", "kate", "mousepad", "xed", "gnome-text-editor"]
            .iter()
            .find_map(|app| std::process::Command::new(app).arg(&path).spawn().ok())
            .ok_or_else(|| std::io::Error::other("No text editor found"))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

impl FilesPanel {
    fn begin_edit(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.list.selected_entry() else {
            return;
        };
        if e.is_dir || e.is_symlink {
            return;
        }
        if jettyterm_files::local_name(&e.name).as_ref() != Some(&e.name) {
            self.notice = Some(text(cx, "sftp-menu-invalid", "Invalid name"));
            return;
        }
        let Some(remote) = join_remote(&self.list.path, &e.name) else {
            return;
        };
        if let Some(copy) = self.edits.get(&remote) {
            if copy.synced.is_some()
                && let Err(err) = copy.open()
            {
                self.notice = Some(err.to_string());
            }
            return;
        }
        let temp = match private_edit_dir() {
            Ok(t) => t,
            Err(err) => {
                self.notice = Some(err.to_string());
                return;
            }
        };
        let name = e.name.clone();
        let size = e.size;
        let started = self.fc.update(cx, |f, cx| {
            f.download_edit(remote.clone(), name.clone(), size, temp.path().into(), cx)
        });
        if let Some((id, session)) = started {
            self.edits.insert(
                remote,
                EditCopy {
                    temp: Some(temp),
                    name,
                    dir: self.list.path.clone(),
                    session,
                    transfer: Some(id),
                    synced: None,
                    pending: None,
                    dirty: false,
                    preparing: false,
                    watch: None,
                },
            );
        }
    }

    // A replacement connection can reuse transfer IDs. Stop every watch before it can queue a save.
    pub(super) fn interrupt_edits(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<_> = self
            .edits
            .drain()
            .filter_map(|(_, mut copy)| copy.synced.is_some().then(|| copy.keep()).flatten())
            .collect();
        if !paths.is_empty() {
            self.edit_recovery(paths, cx);
        }
    }

    fn edit_recovery(&mut self, paths: Vec<PathBuf>, cx: &App) {
        let paths = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        self.notice = Some(format!(
            "{} {}",
            text(cx, "sftp-edit-local-copy", "Local edit copy kept at"),
            paths
        ));
    }

    pub(super) fn edit_transfer_ended(
        &mut self,
        end: &crate::file_conn::Ended,
        cx: &mut Context<Self>,
    ) {
        let Some(remote) = self
            .edits
            .iter()
            .find(|(_, copy)| copy.transfer == Some(end.id))
            .map(|(remote, _)| remote.clone())
        else {
            return;
        };
        let copy = self.edits.get_mut(&remote).expect("active edit");
        copy.transfer = None;
        if !end.ok {
            let mut copy = self.edits.remove(&remote).expect("active edit");
            if end.upload
                && let Some(path) = copy.keep()
            {
                self.edit_recovery(vec![path], cx);
            }
            return;
        }
        if !end.upload {
            let result = (|| {
                let path = copy.path();
                copy.synced = Some(EditStamp::read(&path).map_err(|e| e.to_string())?);
                copy.watch = Some(watch_edit(path, remote.clone(), cx)?);
                copy.open().map_err(|e| e.to_string())
            })();
            if let Err(err) = result {
                self.edits.remove(&remote);
                self.notice = Some(err);
            }
        } else {
            if let Some((stamp, _snapshot)) = copy.pending.take() {
                copy.synced = Some(stamp);
            }
            self.queue_edit_save(&remote, cx);
        }
    }

    fn queue_edit_save(&mut self, remote: &str, cx: &mut Context<Self>) {
        let Some(copy) = self.edits.get_mut(remote) else {
            return;
        };
        if !copy.dirty || copy.transfer.is_some() || copy.preparing || self.conn != Conn::Ready {
            return;
        }
        let Some(synced) = copy.synced else { return };
        copy.dirty = false;
        copy.preparing = true;
        let path = copy.path();
        let remote = remote.to_string();
        cx.spawn(async move |this, cx| {
            let source = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { snapshot_edit(&source, synced) })
                .await;
            let _ = this.update(cx, |panel, cx| {
                let Some(copy) = panel.edits.get_mut(&remote).filter(|c| c.path() == path) else {
                    return;
                };
                copy.preparing = false;
                match result {
                    Ok(Some((stamp, snapshot))) => {
                        let local = snapshot.path().join(&copy.name);
                        let id = panel.fc.update(cx, |f, cx| {
                            f.upload_edit(
                                &copy.session,
                                local,
                                copy.name.clone(),
                                copy.dir.clone(),
                                stamp.size,
                                cx,
                            )
                        });
                        if let Some(id) = id {
                            copy.pending = Some((stamp, snapshot));
                            copy.transfer = Some(id);
                            return;
                        }
                        panel.stop_edit(&remote, cx);
                    }
                    Ok(None) => panel.queue_edit_save(&remote, cx),
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {
                        copy.dirty = true;
                        panel.queue_edit_save(&remote, cx);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        // An editor may temporarily remove the name before renaming its new file into place.
                        panel.queue_edit_save(&remote, cx);
                    }
                    Err(_) => panel.stop_edit(&remote, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_edit(&mut self, remote: &str, cx: &App) {
        if let Some(mut copy) = self.edits.remove(remote)
            && let Some(path) = copy.keep()
        {
            self.edit_recovery(vec![path], cx);
        }
    }
}

fn private_edit_dir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("jettyterm-edit-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}

fn snapshot_edit(
    path: &std::path::Path,
    synced: EditStamp,
) -> std::io::Result<Option<(EditStamp, tempfile::TempDir)>> {
    let stamp = EditStamp::read(path)?;
    if stamp == synced {
        return Ok(None);
    }
    let snapshot = private_edit_dir()?;
    let target = snapshot
        .path()
        .join(path.file_name().expect("edit filename"));
    std::fs::copy(path, &target)?;
    std::fs::File::open(target)?.set_modified(stamp.modified)?;
    if EditStamp::read(path)? != stamp {
        return Err(std::io::ErrorKind::Interrupted.into());
    }
    Ok(Some((stamp, snapshot)))
}

fn watch_edit(
    path: PathBuf,
    remote: String,
    cx: &mut Context<FilesPanel>,
) -> Result<Task<()>, String> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let watcher = start_edit_watch(&path, move || {
        let _ = tx.try_send(());
    })
    .map_err(|e| e.to_string())?;
    Ok(cx.spawn(async move |this, cx| {
        let _watcher = watcher;
        while rx.recv().await.is_some() {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(250))
                    .await;
                if rx.try_recv().is_err() {
                    break;
                }
            }
            let _ = this.update(cx, |panel, cx| {
                if let Some(copy) = panel.edits.get_mut(&remote).filter(|c| c.path() == path) {
                    copy.dirty = true;
                    panel.queue_edit_save(&remote, cx);
                }
            });
        }
    }))
}

fn start_edit_watch(
    path: &std::path::Path,
    changed: impl Fn() + Send + 'static,
) -> notify::Result<notify::RecommendedWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher};
    let parent = path.parent().expect("edit directory");
    // macOS may report /private/var for a temporary path originally spelled /var.
    let parent = parent.canonicalize()?;
    let watched = parent.join(path.file_name().expect("edit filename"));
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|event| {
            !matches!(event.kind, EventKind::Access(_))
                && (event.need_rescan() || event.paths.contains(&watched))
        }) {
            changed();
        }
    })?;
    // Watch the directory so replacing the file via an atomic rename does not detach the watch.
    watcher.watch(&parent, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_watch_survives_an_atomic_save() {
        use std::time::Duration;
        let temp = private_edit_dir().unwrap();
        let file = temp.path().join("edit.txt");
        std::fs::write(&file, "before").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _watch = start_edit_watch(&file, move || {
            let _ = tx.send(());
        })
        .unwrap();
        let replacement = temp.path().join("atomic-save.tmp");
        std::fs::write(&replacement, "first").unwrap();
        std::fs::rename(replacement, &file).unwrap();
        rx.recv_timeout(Duration::from_secs(5))
            .expect("replacement event");
        std::fs::write(&file, "second").unwrap();
        rx.recv_timeout(Duration::from_secs(5))
            .expect("next save event");
    }

    #[test]
    fn edit_snapshot_ignores_unchanged_file_and_preserves_each_saved_version() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("edit.txt");
        std::fs::write(&file, "before").unwrap();
        let initial = EditStamp::read(&file).unwrap();
        assert!(snapshot_edit(&file, initial).unwrap().is_none());

        let replacement = temp.path().join("atomic-save.tmp");
        std::fs::write(&replacement, "first save").unwrap();
        std::fs::rename(replacement, &file).unwrap();
        let (first, snapshot) = snapshot_edit(&file, initial).unwrap().unwrap();
        std::fs::write(&file, "second save").unwrap();
        let (second, next) = snapshot_edit(&file, first).unwrap().unwrap();

        assert_eq!(
            std::fs::read(snapshot.path().join("edit.txt")).unwrap(),
            b"first save"
        );
        assert_eq!(
            std::fs::read(next.path().join("edit.txt")).unwrap(),
            b"second save"
        );
        assert!(snapshot_edit(&file, second).unwrap().is_none());
    }
}
