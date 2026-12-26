use super::*;
use crate::app_settings::FileEditor;
use crate::folder_compare::FolderRoot;
use crate::i18n::text;

pub(super) struct Popup {
    at: gpui::Point<gpui::Pixels>,
    dir: String,
    name: Option<String>,
    open_with: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Refresh,
    Copy,
    Home,
    SearchFolder,
    Edit,
    OpenWith,
    CompareFiles,
    SelectComparisonBase,
    CompareWithBase,
    ClearComparisonBase,
    SelectFolderBase,
    CompareWithFolderBase,
    ClearFolderBase,
    Editor(FileEditor),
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

const BACKGROUND: &[Action] = &[
    Refresh,
    Copy,
    SearchFolder,
    ClearComparisonBase,
    SelectFolderBase,
    CompareWithFolderBase,
    ClearFolderBase,
    Upload,
    Folder,
    File,
];
const ENTRY: &[Action] = &[
    Refresh,
    Copy,
    SearchFolder,
    Home,
    Edit,
    OpenWith,
    CompareFiles,
    SelectComparisonBase,
    CompareWithBase,
    ClearComparisonBase,
    SelectFolderBase,
    CompareWithFolderBase,
    ClearFolderBase,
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
            SearchFolder => ("sftp-find-menu", "Find in folder…", "search"),
            Edit => ("sftp-menu-edit", "Edit", "file"),
            OpenWith => ("sftp-open-with", "Open With", "file"),
            CompareFiles => ("sftp-compare-files", "Compare files", "columns"),
            SelectComparisonBase => (
                "sftp-compare-select-base",
                "Select for comparison",
                "columns",
            ),
            CompareWithBase => ("sftp-compare-with-base", "Compare with baseline", "columns"),
            ClearComparisonBase => (
                "sftp-compare-clear-base",
                "Clear comparison baseline",
                "close",
            ),
            SelectFolderBase => (
                "folder-compare-select-base",
                "Use as folder baseline",
                "columns",
            ),
            CompareWithFolderBase => ("folder-compare-with-base", "Compare with folder", "columns"),
            ClearFolderBase => (
                "folder-compare-clear-base",
                "Clear selected folder",
                "close",
            ),
            Editor(editor) => editor.details(),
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

const MENU_WIDTH: f32 = 196.;
const MENU_ROW_HEIGHT: f32 = 28.;
const MENU_SEPARATOR_HEIGHT: f32 = 7.;
const MENU_INSET: f32 = 5.; // Four pixels of padding and one pixel of border.
const MENU_MARGIN: f32 = 4.;

struct MenuLayout {
    main: gpui::Bounds<gpui::Pixels>,
    submenu: Option<gpui::Bounds<gpui::Pixels>>,
}

impl MenuLayout {
    fn new(
        at: gpui::Point<gpui::Pixels>,
        viewport: gpui::Size<gpui::Pixels>,
        height: gpui::Pixels,
        can_open: bool,
        trigger_y: gpui::Pixels,
        editors: usize,
    ) -> Self {
        let margin = px(MENU_MARGIN);
        let available = (viewport.width - margin * 2.).max(px(0.));
        let width = px(MENU_WIDTH).min(if can_open { available / 2. } else { available });
        let right_edge = (viewport.width - margin).max(margin);
        let mut x = at.x.clamp(margin, (right_edge - width).max(margin));
        let y =
            at.y.clamp(margin, (viewport.height - margin - height).max(margin));
        let mut opens_left = false;
        if can_open && x + width * 2. > right_edge {
            let right_start = right_edge - width * 2.;
            let left_start = margin + width;
            opens_left = x >= left_start || x - right_start >= left_start - x;
            // Reserve side room before hover, so the parent never moves under the pointer.
            x = if opens_left {
                x.max(left_start)
            } else {
                right_start
            };
        }
        let main = gpui::Bounds::new(point(x, y), gpui::size(width, height));
        let submenu = (editors != 0).then(|| {
            let height = px(2. * MENU_INSET + MENU_ROW_HEIGHT * editors as f32);
            let x = if opens_left { x - width } else { x + width };
            let y = (y + trigger_y).clamp(margin, (viewport.height - margin - height).max(margin));
            gpui::Bounds::new(point(x, y), gpui::size(width, height))
        });
        Self { main, submenu }
    }
}

fn menu_surface(id: &'static str, width: gpui::Pixels) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .occlude()
        .w(width)
        .p(px(MENU_INSET - 1.))
        .flex()
        .flex_col()
        .bg(c(color::RAISED))
        .border_1()
        .border_color(c(color::BORDER))
        .rounded(px(size::R_LG))
        .shadow(theme::elevation(2))
}

fn menu_row(
    action: Action,
    enabled: bool,
    expanded: bool,
    parent_hover: Option<bool>,
    height: gpui::Pixels,
    cx: &Context<FilesPanel>,
) -> impl IntoElement + use<> {
    let (key, label, glyph) = action.details();
    let fg = if matches!(action, Delete | QuickDelete) {
        color::ERROR
    } else {
        color::TEXT
    };
    div()
        .id(key)
        .debug_selector(move || key.into())
        .h(height)
        .px_2()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(size::R_SM))
        .text_size(px(size::UI_TEXT))
        .text_color(c(fg))
        .child(div().flex_none().child(icon(glyph, 14., fg)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_ellipsis()
                .child(text(cx, key, label)),
        )
        .when(action == OpenWith, |d| {
            d.child(
                div()
                    .flex_none()
                    .child(icon("chevron-right", 12., color::TEXT_TERTIARY)),
            )
        })
        .when(expanded, |d| d.bg(c(color::HOVER)))
        .when(!enabled, |d| d.opacity(0.4))
        .when_some(parent_hover, |d, open| {
            d.on_hover(cx.listener(move |p, hovered: &bool, _, cx| {
                if *hovered
                    && let Some(menu) = &mut p.popup
                    && menu.open_with != open
                {
                    menu.open_with = open;
                    cx.notify();
                }
            }))
        })
        .when(enabled, |d| {
            d.cursor_pointer()
                .hover(|s| s.bg(c(color::HOVER)))
                .on_click(cx.listener(move |p, _, window, cx| p.run_popup(action, window, cx)))
        })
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
            open_with: false,
        });
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    fn folder_root(&self, menu: &Popup, cx: &App) -> Option<FolderRoot> {
        if self.conn != Conn::Ready || menu.dir.is_empty() {
            return None;
        }
        let path = match &menu.name {
            Some(name) => {
                let entry = self.list.selected_entry()?;
                if &entry.name != name || !entry.is_dir || entry.is_symlink {
                    return None;
                }
                join_remote(&menu.dir, name)?
            }
            None => menu.dir.clone(),
        };
        let root = FolderRoot::remote(path, &self.fc, cx);
        root.available(cx).then_some(root)
    }

    fn active_folder_base<'a>(&self, cx: &'a App) -> Option<&'a FolderRoot> {
        let root = self.comparison_baseline.read(cx).1.as_ref()?;
        root.available(cx).then_some(root)
    }

    fn folder_pair(&self, menu: &Popup, cx: &App) -> Option<[FolderRoot; 2]> {
        let left = self.active_folder_base(cx)?;
        let right = self.folder_root(menu, cx)?;
        (!left.same_location(&right)).then(|| [left.clone(), right])
    }

    pub(super) fn folder_base_status(&self, cx: &App) -> Option<impl IntoElement> {
        let root = self.active_folder_base(cx)?;
        let label = text(cx, "folder-compare-base-status", "Selected folder: $path")
            .replace("$path", &root.label(cx));
        Some(
            div()
                .id("folder-comparison-baseline")
                .h(px(FOOTER_H))
                .flex_none()
                .px(px(10.))
                .border_t_1()
                .border_color(c(color::SEPARATOR))
                .flex()
                .items_center()
                .text_size(px(11.))
                .text_color(c(color::TEXT_SECONDARY))
                .child(div().min_w_0().text_ellipsis().child(label.clone()))
                .tooltip(tip(label, &[])),
        )
    }

    fn comparison_paths(&self) -> Option<[String; 2]> {
        if self.list.marked.len() != 2
            || !self
                .list
                .selected_entry()
                .is_some_and(|e| self.list.marked.contains(&e.name))
        {
            return None;
        }
        let [left, right]: [FileEntry; 2] = self.list.targets().try_into().ok()?;
        if [&left, &right].iter().any(|e| e.is_dir || e.is_symlink) {
            return None;
        }
        Some([
            join_remote(&self.list.path, &left.name)?,
            join_remote(&self.list.path, &right.name)?,
        ])
    }

    fn selected_comparison_path(&self) -> Option<String> {
        let entry = self.list.selected_entry()?;
        if entry.is_dir || entry.is_symlink {
            return None;
        }
        join_remote(&self.list.path, &entry.name)
    }

    fn active_comparison_base<'a>(&self, cx: &'a App) -> Option<&'a ComparisonFile> {
        let base = self.comparison_baseline.read(cx).0.as_ref()?;
        base.live_connection(cx)?;
        Some(base)
    }

    fn comparison_with_base(&self, cx: &App) -> Option<[ComparisonFile; 2]> {
        let base = self.active_comparison_base(cx)?;
        let path = self.selected_comparison_path()?;
        (base.connection.entity_id() != self.fc.entity_id() || base.path != path)
            .then(|| [base.clone(), self.comparison_file(path)])
    }

    pub(super) fn comparison_base_status(&self, cx: &App) -> Option<impl IntoElement> {
        let base = self.active_comparison_base(cx)?;
        let label = text(cx, "sftp-compare-base-status", "Comparison baseline: $path")
            .replace("$path", &base.label());
        Some(
            div()
                .id("sftp-comparison-baseline")
                .debug_selector(|| "sftp-comparison-baseline".into())
                .h(px(FOOTER_H))
                .flex_none()
                .px(px(10.))
                .border_t_1()
                .border_color(c(color::SEPARATOR))
                .flex()
                .items_center()
                .text_size(px(11.))
                .text_color(c(color::TEXT_SECONDARY))
                .child(div().min_w_0().text_ellipsis().child(label.clone()))
                .tooltip(tip(label, &[])),
        )
    }

    fn run_popup(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut menu) = self.popup.take() else {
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
                let Some(path) = self
                    .list
                    .selected_entry()
                    .filter(|e| e.is_dir && !e.is_symlink)
                    .and_then(|e| join_remote(&menu.dir, &e.name))
                else {
                    return;
                };
                if self.follow {
                    self.toggle_follow(cx);
                }
                self.start_dir = Some(path.clone());
                cx.emit(FilesEvent::StartDirectory(path));
                self.notice = Some(text(cx, "sftp-menu-set", "Start folder set"));
            }
            SearchFolder => {
                let root = match self.list.selected_entry() {
                    Some(e) if e.is_dir && !e.is_symlink => join_remote(&menu.dir, &e.name),
                    None => Some(menu.dir),
                    _ => None,
                };
                if let Some(root) = root {
                    self.open_text_search(root, window, cx);
                }
            }
            Edit => self.begin_edit(FileEditor::preferred(cx), cx),
            Editor(editor) => self.begin_edit(editor, cx),
            OpenWith => {
                menu.open_with = true;
                self.popup = Some(menu);
            }
            CompareFiles => {
                if let Some(paths) = self.comparison_paths() {
                    cx.emit(FilesEvent::CompareFiles {
                        files: paths.map(|path| self.comparison_file(path)),
                    });
                }
            }
            SelectComparisonBase => {
                if let Some(path) = self.selected_comparison_path() {
                    self.set_comparison_baseline(Some(self.comparison_file(path)), cx);
                }
            }
            CompareWithBase => {
                if let Some(files) = self.comparison_with_base(cx) {
                    cx.emit(FilesEvent::CompareFiles { files });
                }
            }
            ClearComparisonBase => self.set_comparison_baseline(None, cx),
            SelectFolderBase => {
                if let Some(root) = self.folder_root(&menu, cx) {
                    self.set_folder_baseline(Some(root), cx);
                }
            }
            CompareWithFolderBase => {
                if let Some(pair) = self.folder_pair(&menu, cx) {
                    cx.emit(FilesEvent::CompareFolders(pair));
                }
            }
            ClearFolderBase => self.set_folder_baseline(None, cx),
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

    pub(super) fn popup_view(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let menu = self.popup.as_ref()?;
        let entry = self.list.selected_entry();
        let can_open = entry.is_some_and(|e| !e.is_dir && !e.is_symlink);
        let actions = if menu.name.is_some() {
            ENTRY
        } else {
            BACKGROUND
        };
        let mut rows = Vec::new();
        for &action in actions {
            let available = match action {
                CompareFiles => self.comparison_paths().is_some(),
                SelectComparisonBase => self.selected_comparison_path().is_some(),
                CompareWithBase => self.comparison_with_base(cx).is_some(),
                ClearComparisonBase => self.active_comparison_base(cx).is_some(),
                SelectFolderBase => self.folder_root(menu, cx).is_some(),
                CompareWithFolderBase => self.folder_pair(menu, cx).is_some(),
                ClearFolderBase => self.active_folder_base(cx).is_some(),
                _ => true,
            };
            if !available {
                continue;
            }
            if matches!(action, SearchFolder | Home)
                && entry.is_some_and(|e| !e.is_dir || e.is_symlink)
            {
                continue;
            }
            let separator = matches!(action, Edit | Folder | Rename | Delete)
                || (action == Upload && menu.name.is_none());
            rows.push((action, separator));
        }
        let viewport = window.viewport_size();
        let decorations = px(2. * MENU_INSET
            + MENU_SEPARATOR_HEIGHT
                * rows.iter().filter(|(_, separator)| *separator).count() as f32);
        let row_height = px(MENU_ROW_HEIGHT).min(
            ((viewport.height - px(2. * MENU_MARGIN) - decorations) / rows.len() as f32)
                .max(px(18.)),
        );
        let height = decorations + row_height * rows.len() as f32;
        let mut trigger_y = px(0.);
        for &(action, separator) in &rows {
            if separator {
                trigger_y += px(MENU_SEPARATOR_HEIGHT);
            }
            if action == OpenWith {
                break;
            }
            trigger_y += row_height;
        }
        let editors = if menu.open_with && can_open {
            FileEditor::available()
        } else {
            &[]
        };
        let layout = MenuLayout::new(
            menu.at,
            viewport,
            height,
            can_open,
            trigger_y,
            editors.len(),
        );
        let submenu = layout.submenu;
        let main = menu_surface("sftp-popup", layout.main.size.width)
            .on_mouse_down_out(cx.listener(move |p, event: &MouseDownEvent, _, cx| {
                if !submenu.is_some_and(|bounds| bounds.contains(&event.position)) {
                    p.popup = None;
                    cx.notify();
                }
            }))
            .children(rows.into_iter().map(|(action, separator)| {
                let enabled = match action {
                    Edit | OpenWith => can_open,
                    Download => self.download_entry().is_some(),
                    _ => true,
                };
                div()
                    .when(separator, |row| {
                        row.child(div().mx_1().my(px(3.)).h(px(1.)).bg(c(color::SEPARATOR)))
                    })
                    .child(menu_row(
                        action,
                        enabled,
                        action == OpenWith && submenu.is_some(),
                        Some(action == OpenWith && can_open),
                        row_height,
                        cx,
                    ))
            }));
        let secondary = submenu.map(|bounds| {
            gpui::deferred(gpui::anchored().position(bounds.origin).child(
                menu_surface("sftp-editor-submenu", bounds.size.width).children(
                    editors.iter().map(|&editor| {
                        menu_row(Editor(editor), true, false, None, px(MENU_ROW_HEIGHT), cx)
                    }),
                ),
            ))
        });
        Some(
            div()
                .absolute()
                .child(gpui::deferred(
                    gpui::anchored().position(layout.main.origin).child(main),
                ))
                .children(secondary),
        )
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
    editor: FileEditor,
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
        self.editor.launch(&path)
    }
}

impl FilesPanel {
    fn begin_edit(&mut self, editor: FileEditor, cx: &mut Context<Self>) {
        let Some(e) = self.list.selected_entry() else {
            return;
        };
        if e.is_dir || e.is_symlink {
            return;
        }
        let (dir, name, size) = (self.list.path.clone(), e.name.clone(), e.size);
        if editor == FileEditor::Builtin {
            cx.emit(FilesEvent::OpenEditor { dir, name });
        } else {
            self.edit_external(&dir, &name, size, editor, cx);
        }
    }

    pub(crate) fn edit_external_default(&mut self, dir: &str, name: &str, cx: &mut Context<Self>) {
        let preferred = FileEditor::preferred(cx);
        let editor = if preferred == FileEditor::Builtin {
            FileEditor::System
        } else {
            preferred
        };
        self.edit_external(dir, name, 0, editor, cx);
    }

    fn edit_external(
        &mut self,
        dir: &str,
        name: &str,
        size: u64,
        editor: FileEditor,
        cx: &mut Context<Self>,
    ) {
        if self.editor_files(cx).is_none() {
            self.notice = Some(text(
                cx,
                "sftp-editor-disconnected",
                "Reconnect the source SSH session and retry",
            ));
            cx.notify();
            return;
        }
        if !FileEditor::available().contains(&editor) {
            self.notice = Some(text(
                cx,
                "sftp-editor-unavailable",
                "Text editor unavailable",
            ));
            cx.notify();
            return;
        }
        let Some(remote) = join_remote(dir, name) else {
            return;
        };
        if jettyterm_files::local_name(name).as_deref() != Some(name) {
            self.notice = Some(text(cx, "sftp-menu-invalid", "Invalid name"));
            cx.notify();
            return;
        }
        if let Some(copy) = self.edits.get_mut(&remote) {
            copy.editor = editor;
            if copy.synced.is_some()
                && let Err(err) = copy.open()
            {
                self.notice = Some(err.to_string());
                cx.notify();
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
        let name = name.to_owned();
        let started = self.fc.update(cx, |f, cx| {
            f.download_edit(remote.clone(), name.clone(), size, temp.path().into(), cx)
        });
        if let Some((id, session)) = started {
            self.edits.insert(
                remote,
                EditCopy {
                    temp: Some(temp),
                    name,
                    dir: dir.to_owned(),
                    session,
                    editor,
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
                                &path,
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
    fn start_folder_requires_an_entry() {
        assert!(!BACKGROUND.contains(&Home));
        assert!(ENTRY.contains(&Home));
    }

    #[test]
    fn file_menu_offers_edit_and_open_with_on_files() {
        assert!(ENTRY.windows(2).any(|pair| pair == [Edit, OpenWith]));
        assert_eq!(Edit.details().0, "sftp-menu-edit");
        assert_eq!(OpenWith.details().0, "sftp-open-with");
        assert!(!BACKGROUND.iter().any(|a| matches!(a, Edit | OpenWith)));
    }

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

#[cfg(test)]
mod cascade_tests {
    use super::*;
    use crate::remote_editor::integration_tests::{LocalSftp, wait};
    use gpui::{AppContext, TestAppContext, VisualTestContext};
    use std::{path::Path, sync::Arc};

    #[test]
    fn cascade_stays_inside_window_at_the_bottom_edge() {
        let viewport = gpui::size(px(360.), px(460.));
        for x in [8., 160., 350.] {
            let layout =
                MenuLayout::new(point(px(x), px(440.)), viewport, px(340.), true, px(98.), 5);
            for bounds in [layout.main, layout.submenu.unwrap()] {
                assert!(bounds.origin.x >= px(MENU_MARGIN));
                assert!(bounds.origin.y >= px(MENU_MARGIN));
                assert!(bounds.right() <= viewport.width - px(MENU_MARGIN));
                assert!(bounds.bottom() <= viewport.height - px(MENU_MARGIN));
            }
        }
    }

    #[gpui::test]
    fn menu_compares_marked_files_and_keeps_a_baseline_across_folders_and_hosts(
        cx: &mut TestAppContext,
    ) {
        let Some(program) = [
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/lib/ssh/sftp-server",
        ]
        .into_iter()
        .map(Path::new)
        .find(|path| path.is_file()) else {
            return;
        };
        cx.executor().allow_parking();
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        std::fs::write(root.join("a.txt"), "hello").unwrap();
        std::fs::write(root.join("b.txt"), "world").unwrap();
        std::fs::write(root.join("c.txt"), "other").unwrap();
        let subdir = root.join("folder");
        std::fs::create_dir(&subdir).unwrap();
        std::fs::write(subdir.join("a.txt"), "other folder").unwrap();
        let baseline = cx.update(|cx| cx.new(|_| ComparisonBaseline::default()));
        let make_panel = |host: &str, cx: &mut Context<FilesPanel>| {
            crate::remote_editor::init(cx);
            let target = SshTarget {
                host: host.into(),
                ..Default::default()
            };
            let provider = Arc::new(LocalSftp {
                program: program.into(),
                root: root.clone(),
            });
            let conn = cx.new(|cx| FileConn::new(&target, None, None, cx));
            conn.update(cx, |conn, cx| conn.attach_test_channels(provider, cx));
            let mut panel = FilesPanel::new(
                conn,
                &target,
                Some(root.display().to_string()),
                Default::default(),
                None,
                cx,
            );
            panel.share_comparison_baseline(baseline.clone(), cx);
            panel
        };
        let (other_panel, other_cx) = cx.add_window_view(|_, cx| make_panel("second.test", cx));
        let mut other_cx = other_cx.clone();
        let other_cx = &mut other_cx;
        let (panel, cx) = cx.add_window_view(|_, cx| make_panel("first.test", cx));
        let opened_other = Rc::new(std::cell::RefCell::new(None));
        let opened_folders = Rc::new(std::cell::RefCell::new(None));
        other_panel.update(other_cx, |_, cx| {
            let opened = opened_other.clone();
            let folders = opened_folders.clone();
            cx.subscribe(&cx.entity(), move |_, _, event: &FilesEvent, _| {
                if let FilesEvent::CompareFiles { files } = event {
                    *opened.borrow_mut() = Some(files.clone());
                }
                if let FilesEvent::CompareFolders(roots) = event {
                    *folders.borrow_mut() = Some(roots.clone());
                }
            })
            .detach();
        });
        other_cx.simulate_resize(gpui::size(px(680.), px(530.)));
        wait(other_cx, |cx| {
            other_panel.read_with(cx, |p, _| {
                p.conn == Conn::Ready && !p.loading && p.list.path == root.to_string_lossy()
            })
        });
        let opened = Rc::new(std::cell::RefCell::new(None));
        panel.update(cx, |_, cx| {
            let opened = opened.clone();
            cx.subscribe(&cx.entity(), move |_, _, event: &FilesEvent, _| {
                if let FilesEvent::CompareFiles { files } = event {
                    *opened.borrow_mut() = Some(files.each_ref().map(|file| file.path.clone()));
                }
            })
            .detach();
        });
        cx.simulate_resize(gpui::size(px(680.), px(530.)));
        wait(cx, |cx| {
            panel.read_with(cx, |p, _| {
                p.conn == Conn::Ready && !p.loading && p.list.path == root.to_string_lossy()
            })
        });

        let row = |cx: &mut VisualTestContext, name| {
            let index = panel.read_with(cx, |p, _| p.list.position_of(name).unwrap());
            let id = [
                "file-row-0",
                "file-row-1",
                "file-row-2",
                "file-row-3",
                "file-row-4",
            ][index];
            cx.debug_bounds(id).unwrap().center()
        };
        let popup = |cx: &mut VisualTestContext, at| {
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
            cx.run_until_parked();
        };
        let a = row(cx, "a.txt");
        let b = row(cx, "b.txt");
        let c = row(cx, "c.txt");
        let folder = row(cx, "folder");
        let multi = Modifiers {
            platform: true,
            ..Modifiers::none()
        };
        cx.simulate_click(a, Modifiers::none());
        popup(cx, a);
        assert!(cx.debug_bounds("sftp-compare-files").is_none());
        cx.simulate_keystrokes("escape");
        cx.simulate_click(b, multi);
        panel.read_with(cx, |p, _| {
            assert_eq!(
                p.list.marked,
                ["a.txt".to_owned(), "b.txt".to_owned()].into()
            );
        });
        popup(cx, c);
        assert!(cx.debug_bounds("sftp-compare-files").is_none());
        cx.simulate_keystrokes("escape");
        popup(cx, b);
        let compare = cx.debug_bounds("sftp-compare-files").unwrap().center();
        cx.simulate_click(compare, Modifiers::none());
        assert_eq!(
            *opened.borrow(),
            Some([root.join("a.txt"), root.join("b.txt")].map(|path| path.display().to_string())),
        );
        cx.simulate_click(a, Modifiers::none());
        cx.simulate_click(folder, multi);
        popup(cx, folder);
        assert!(cx.debug_bounds("sftp-compare-files").is_none());
        assert!(cx.debug_bounds("sftp-compare-select-base").is_none());
        cx.simulate_keystrokes("escape");

        let choose = |cx: &mut VisualTestContext, id| {
            let pos = cx.debug_bounds(id).expect(id).center();
            cx.simulate_click(pos, Modifiers::none());
            cx.run_until_parked();
        };
        popup(cx, folder);
        choose(cx, "folder-compare-select-base");
        popup(cx, folder);
        assert!(cx.debug_bounds("folder-compare-with-base").is_none());
        cx.simulate_keystrokes("escape");
        other_cx.run_until_parked();
        let other_folder = other_cx.debug_bounds("file-row-1").unwrap().center();
        popup(other_cx, other_folder);
        choose(other_cx, "folder-compare-with-base");
        other_panel.read_with(other_cx, |_, cx| {
            let roots = opened_folders.borrow();
            let [left, right] = roots.as_ref().unwrap();
            assert_eq!(left.label(cx), format!("first.test · {}", subdir.display()));
            assert_eq!(
                right.label(cx),
                format!("second.test · {}", subdir.display())
            );
            assert!(!left.same_location(right));
        });
        popup(cx, a);
        assert!(cx.debug_bounds("sftp-compare-with-base").is_none());
        choose(cx, "sftp-compare-select-base");
        assert!(cx.debug_bounds("sftp-comparison-baseline").is_some());
        popup(cx, a);
        assert!(cx.debug_bounds("sftp-compare-with-base").is_none());
        cx.simulate_keystrokes("escape");

        other_cx.run_until_parked();
        assert!(other_cx.debug_bounds("sftp-comparison-baseline").is_some());
        let other_a = other_cx.debug_bounds("file-row-2").unwrap().center();
        popup(other_cx, other_a);
        choose(other_cx, "sftp-compare-with-base");
        {
            let opened = opened_other.borrow();
            let [left, right] = opened.as_ref().unwrap();
            assert_eq!((&*left.host, &*right.host), ("first.test", "second.test"));
            assert_eq!(left.path, root.join("a.txt").to_string_lossy());
            assert_eq!(left.path, right.path);
            assert_ne!(left.connection, right.connection);
        }

        panel.update(cx, |p, cx| {
            p.navigate(subdir.display().to_string(), Pending::Browse, cx);
        });
        wait(cx, |cx| {
            panel.read_with(cx, |p, _| {
                !p.loading && p.list.path == subdir.to_string_lossy()
            })
        });
        assert!(cx.debug_bounds("sftp-comparison-baseline").is_some());
        let other = row(cx, "a.txt");
        popup(cx, other);
        choose(cx, "sftp-compare-with-base");
        assert_eq!(
            *opened.borrow(),
            Some([root.join("a.txt"), subdir.join("a.txt")].map(|path| path.display().to_string())),
        );
        popup(cx, other);
        choose(cx, "sftp-compare-clear-base");
        assert!(cx.debug_bounds("sftp-comparison-baseline").is_none());
        popup(cx, other);
        assert!(cx.debug_bounds("sftp-compare-with-base").is_none());
        choose(cx, "sftp-compare-select-base");
        assert!(cx.debug_bounds("sftp-comparison-baseline").is_some());
        let conn = panel.read_with(cx, |p, _| p.fc.clone());
        conn.update(cx, |conn, cx| conn.disconnect(cx));
        cx.run_until_parked();
        assert!(panel.read_with(cx, |p, cx| {
            let baseline = p.comparison_baseline.read(cx);
            baseline.0.is_none() && baseline.1.is_none()
        }));
        assert!(cx.debug_bounds("sftp-comparison-baseline").is_none());
        other_cx.run_until_parked();
        assert!(other_cx.debug_bounds("sftp-comparison-baseline").is_none());
    }

    #[gpui::test]
    fn open_with_cascades_on_either_side_and_selects_the_bound_file(cx: &mut TestAppContext) {
        let Some(program) = [
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/lib/ssh/sftp-server",
        ]
        .into_iter()
        .map(Path::new)
        .find(|path| path.is_file()) else {
            return;
        };
        cx.executor().allow_parking();
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let filename = "open-with.yaml";
        std::fs::write(root.join(filename), "test: value\n").unwrap();
        let (panel, cx) = cx.add_window_view(|_, cx| {
            crate::remote_editor::init(cx);
            cx.set_global(FileEditor::System);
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
        let opened = Rc::new(std::cell::RefCell::new(None::<(String, String)>));
        panel.update(cx, |_, cx| {
            let opened = opened.clone();
            cx.subscribe(&cx.entity(), move |_, _, event: &FilesEvent, _| {
                if let FilesEvent::OpenEditor { dir, name } = event {
                    *opened.borrow_mut() = Some((dir.clone(), name.clone()));
                }
            })
            .detach();
        });
        cx.simulate_resize(gpui::size(px(480.), px(300.)));
        wait(cx, |cx| {
            panel.read_with(cx, |p, _| {
                p.conn == Conn::Ready && !p.loading && p.list.path == root.to_string_lossy()
            })
        });

        let open = |cx: &mut VisualTestContext, right| {
            let row = cx.debug_bounds("file-row-1").unwrap();
            let x = if right {
                row.right() - px(12.)
            } else {
                row.origin.x + px(12.)
            };
            let at = point(x, row.center().y);
            cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
            cx.run_until_parked();
            cx.debug_bounds("sftp-open-with").unwrap().center()
        };

        let trigger = open(cx, false);
        cx.update(|window, cx| window.simulate_mouse_move(trigger, cx));
        cx.run_until_parked();
        let main = cx.debug_bounds("sftp-popup").unwrap();
        let submenu = cx.debug_bounds("sftp-editor-submenu").unwrap();
        assert_eq!(main.right(), submenu.origin.x);
        assert!(main.bottom() <= px(300.));
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("sftp-popup").is_none());
        assert!(cx.debug_bounds("sftp-editor-submenu").is_none());

        let trigger = open(cx, true);
        cx.simulate_click(trigger, Modifiers::none());
        cx.run_until_parked();
        let main = cx.debug_bounds("sftp-popup").unwrap();
        let submenu = cx.debug_bounds("sftp-editor-submenu").unwrap();
        assert_eq!(submenu.right(), main.origin.x);
        let builtin = cx
            .debug_bounds("settings-choice-built-in")
            .unwrap()
            .center();
        cx.update(|window, cx| window.simulate_mouse_move(builtin, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("sftp-popup").is_some());
        cx.simulate_click(builtin, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            *opened.borrow(),
            Some((root.display().to_string(), filename.into()))
        );
        assert!(cx.debug_bounds("sftp-popup").is_none());
        assert!(cx.debug_bounds("sftp-editor-submenu").is_none());
        assert_eq!(cx.read(|cx| *cx.global::<FileEditor>()), FileEditor::System);
    }
}
