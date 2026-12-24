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
    Permissions,
    Delete,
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
            Delete => self.begin_delete(cx),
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
                Edit => {
                    self.edit.is_none()
                        && self
                            .list
                            .selected_entry()
                            .is_some_and(|e| !e.is_dir && !e.is_symlink)
                }
                Download => self.download_entry().is_some(),
                _ => true,
            };
            let fg = if action == Delete {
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

// Keep the private copy alive until the user finishes editing or closes the panel.
// The remote destination never follows navigation in the file browser.
pub(super) struct EditCopy {
    temp: tempfile::TempDir,
    name: String,
    dir: String,
    transfer: Option<u64>,
    discard: bool,
}
impl EditCopy {
    fn path(&self) -> PathBuf {
        self.temp.path().join(&self.name)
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
        if self.edit.is_some() || e.is_dir || e.is_symlink {
            return;
        }
        if jettyterm_files::local_name(&e.name).as_ref() != Some(&e.name) {
            self.notice = Some(text(cx, "sftp-menu-invalid", "Invalid name"));
            return;
        }
        let Some(remote) = join_remote(&self.list.path, &e.name) else {
            return;
        };
        let temp = match tempfile::tempdir() {
            Ok(t) => t,
            Err(err) => {
                self.notice = Some(err.to_string());
                return;
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(err) =
                std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o700))
            {
                self.notice = Some(err.to_string());
                return;
            }
        }
        let name = e.name.clone();
        let size = e.size;
        let id = self.fc.update(cx, |f, cx| {
            f.download(
                vec![(remote, name.clone(), size)],
                temp.path().into(),
                Mode::Copy,
                cx,
            )
        });
        if let Some(id) = id {
            self.edit = Some(EditCopy {
                temp,
                name,
                dir: self.list.path.clone(),
                transfer: Some(id),
                discard: false,
            });
        }
    }
    // A replacement connection can reuse transfer IDs. Never open a partial download
    // or associate a later transfer with an interrupted edit.
    pub(super) fn interrupt_edit(&mut self) {
        if let Some(copy) = &mut self.edit
            && copy.transfer.take().is_some()
            && !copy.path().is_file()
        {
            self.edit = None;
        }
    }

    pub(super) fn edit_transfer_ended(
        &mut self,
        end: &crate::file_conn::Ended,
        cx: &mut Context<Self>,
    ) {
        let Some(copy) = self.edit.as_mut() else {
            return;
        };
        if copy.transfer != Some(end.id) {
            return;
        }
        copy.transfer = None;
        if !end.upload {
            if !end.ok {
                self.edit = None;
                return;
            }
            if let Err(e) = copy.open() {
                self.notice = Some(e.to_string());
            }
        } else if end.ok {
            self.notice = Some(text(cx, "sftp-menu-saved", "Changes uploaded"));
        }
    }
    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some(copy) = self.edit.as_mut() else {
            return;
        };
        if copy.transfer.is_some() || self.conn != Conn::Ready {
            return;
        }
        let path = copy.path();
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            self.notice = Some(text(cx, "sftp-menu-missing", "Local copy unavailable"));
            return;
        }
        copy.discard = false;
        copy.transfer = self.fc.update(cx, |f, cx| {
            f.upload(vec![path], copy.dir.clone(), Mode::Copy, cx)
        });
        cx.notify();
    }
    pub(super) fn edit_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let copy = self.edit.as_ref()?;
        let path = join_remote(&copy.dir, &copy.name)?;
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .p_1()
                .gap_1()
                .child(
                    div()
                        .text_color(c(color::TEXT))
                        .text_size(px(size::UI_SECONDARY))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(display_name(&path).into_owned()),
                )
                .when(copy.transfer.is_none(), |row| {
                    row.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_1()
                            .child(
                                text_button("edit-open", text(cx, "sftp-menu-edit", "Edit"), false)
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        if let Some(copy) = &p.edit
                                            && let Err(err) = copy.open()
                                        {
                                            p.notice = Some(err.to_string());
                                            cx.notify();
                                        }
                                    })),
                            )
                            .when(self.conn == Conn::Ready, |d| {
                                d.child(
                                    text_button(
                                        "edit-save",
                                        text(cx, "sftp-menu-save", "Upload changes"),
                                        true,
                                    )
                                    .on_click(cx.listener(|p, _, _, cx| p.save_edit(cx))),
                                )
                            })
                            .child(
                                text_button(
                                    "edit-close",
                                    if copy.discard {
                                        text(cx, "sftp-menu-confirm", "Discard local copy?")
                                    } else {
                                        text(cx, "sftp-menu-close", "Close")
                                    },
                                    false,
                                )
                                .on_click(cx.listener(
                                    |p, _, _, cx| {
                                        if let Some(copy) = p.edit.as_mut()
                                            && copy.transfer.is_none()
                                        {
                                            if copy.discard {
                                                p.edit = None;
                                            } else {
                                                copy.discard = true;
                                            }
                                            cx.notify();
                                        }
                                    },
                                )),
                            ),
                    )
                }),
        )
    }
}
