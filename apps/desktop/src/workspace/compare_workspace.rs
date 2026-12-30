//! EDIT-103. Select comparison sources without opening another remote connection.
use super::*;
use crate::file_conn::Conn;
use crate::remote_editor::standalone::ComparisonSource;
use gpui_component::input::{Input, InputState};
use jiff::{Timestamp, ZonedDateTime, civil::Date, tz::TimeZone};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    rc::Rc,
};

const HISTORY_LIMIT: usize = 32;
const HISTORY_DEFAULT_WIDTH: f32 = 248.0;
const MAX_HISTORY_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Text,
    Folder,
    Hex,
}

impl Kind {
    fn history_icon(self) -> &'static str {
        match self {
            Self::Text => "file",
            Self::Folder => "folder",
            Self::Hex => "columns",
        }
    }

    fn label(self, cx: &App) -> String {
        match self {
            Self::Text => text(cx, "compare-home-text", "Text comparison"),
            Self::Folder => text(cx, "compare-home-folder", "Folder comparison"),
            Self::Hex => text(cx, "hex-compare-title", "Hex comparison"),
        }
    }
}

/// The label guards against a saved session being repointed after a comparison.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Host {
    session_id: String,
    label: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Location {
    host: Option<Host>,
    path: String,
}

impl Location {
    fn history_origin(&self, cx: &App) -> String {
        self.host.as_ref().map_or_else(
            || text(cx, "remote-compare-local", "Local"),
            |host| crate::file_list::display_name(&host.label).into_owned(),
        )
    }

    fn history_name(&self) -> &str {
        self.short_name(&self.path)
    }

    fn short_name<'a>(&self, path: &'a str) -> &'a str {
        if self.host.is_some() {
            path.trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .unwrap_or(path)
        } else {
            Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(path)
        }
    }

    fn history_parent(&self) -> Option<&str> {
        let parent = if self.host.is_some() {
            let (parent, _) = self.path.trim_end_matches('/').rsplit_once('/')?;
            if parent.is_empty() { "/" } else { parent }
        } else {
            Path::new(&self.path).parent()?.to_str()?
        };
        Some(self.short_name(parent))
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Record {
    kind: Kind,
    sides: [Location; 2],
    ignore: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opened_at: Option<i64>,
}

impl Record {
    fn day(&self, zone: &TimeZone) -> Option<Date> {
        let timestamp = Timestamp::from_second(self.opened_at?).ok()?;
        Some(timestamp.to_zoned_datetime(zone.clone()).date())
    }

    fn history_names(&self, origins: &[String; 2]) -> [String; 2] {
        let names = self.sides.each_ref().map(Location::history_name);
        let show_parent = names[0] == names[1] && origins[0] == origins[1];
        std::array::from_fn(|side| {
            let name = crate::file_list::display_name(names[side]);
            if let Some(parent) = show_parent
                .then(|| self.sides[side].history_parent())
                .flatten()
            {
                let parent = crate::file_list::display_name(parent);
                format!("{name} ({parent})")
            } else {
                name.into_owned()
            }
        })
    }

    fn valid(&self) -> bool {
        self.ignore.len() <= 4096
            && self.sides.iter().all(|side| {
                side.path.len() <= 4096
                    && match &side.host {
                        Some(host) => {
                            !host.session_id.is_empty()
                                && host.session_id.len() <= 1024
                                && !host.label.is_empty()
                                && host.label.len() <= 1024
                                && side.path.starts_with('/')
                        }
                        None => Path::new(&side.path).is_absolute(),
                    }
            })
    }
}

fn history_path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    jettyterm_sessions::data_dir().map(|dir| dir.join("compare-history.json"))
}

fn parse_history(raw: Option<&[u8]>) -> io::Result<Vec<Record>> {
    let mut rows: Vec<Record> = raw
        .map(|raw| {
            if raw.len() as u64 > MAX_HISTORY_BYTES {
                return Err(io::Error::other(
                    "comparison history exceeds its size limit",
                ));
            }
            serde_json::from_slice(raw).map_err(io::Error::other)
        })
        .transpose()?
        .unwrap_or_default();
    rows.retain(Record::valid);
    rows.truncate(HISTORY_LIMIT);
    Ok(rows)
}

fn read_history(path: &Path) -> io::Result<Vec<Record>> {
    use io::Read as _;
    match std::fs::File::open(path) {
        Ok(file) => {
            let mut raw = Vec::new();
            file.take(MAX_HISTORY_BYTES + 1).read_to_end(&mut raw)?;
            parse_history(Some(&raw))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn push_history(rows: &mut Vec<Record>, record: &Record) {
    rows.retain(|row| {
        row.kind != record.kind || row.sides != record.sides || row.ignore != record.ignore
    });
    rows.insert(0, record.clone());
    rows.truncate(HISTORY_LIMIT);
}

fn write_history(path: &Path, record: &Record) -> io::Result<Vec<Record>> {
    use jettyterm_paths::store::{Fingerprint, OnDisk, save_checked};
    let mut rows = Vec::new();
    // Merge with the on-disk record under the profile store's write lock.
    save_checked(path, Fingerprint::of(None), false, |disk| {
        rows = parse_history(match &disk {
            OnDisk::Unchanged => None,
            OnDisk::Changed(raw) => raw.as_deref(),
        })?;
        push_history(&mut rows, record);
        serde_json::to_vec(&rows).map_err(io::Error::other)
    })?;
    Ok(rows)
}

fn history_days<'a>(
    records: &'a [Record],
    zone: &TimeZone,
) -> BTreeMap<Option<Date>, Vec<(usize, &'a Record)>> {
    let mut days = BTreeMap::<_, Vec<_>>::new();
    for (i, record) in records.iter().enumerate() {
        days.entry(record.day(zone)).or_default().push((i, record));
    }
    days
}

struct Source {
    conn: Entity<FileConn>,
    host: Option<Host>,
    title: String,
}

struct Form {
    kind: Kind,
    paths: [Entity<InputState>; 2],
    ignore: Entity<InputState>,
    sources: [Option<gpui::EntityId>; 2],
    source_picker: SourcePicker,
}

struct SourcePicker {
    open_side: Option<usize>,
    query: Entity<TextInput>,
    triggers: [FocusHandle; 2],
    cursor: usize,
    scroll: gpui::ScrollHandle,
    _query_change: Subscription,
}

#[derive(Default)]
pub(super) struct Page {
    form: Option<Form>,
    history: Vec<Record>,
    loaded: bool,
    history_error: bool,
    new_collapsed: bool,
    history_collapsed: bool,
    expanded_days: BTreeMap<Option<Date>, bool>,
}

struct Resolved {
    path: String,
    source: Option<Source>,
}

impl Resolved {
    fn file(self, cx: &App) -> ComparisonSource {
        match self.source {
            None => ComparisonSource::Local(PathBuf::from(self.path)),
            Some(source) => {
                let fc = source.conn.read(cx);
                ComparisonSource::Sftp(ComparisonFile {
                    connection: source.conn.downgrade(),
                    path: self.path,
                    host: fc.label.clone(),
                    environment: fc.environment.clone(),
                })
            }
        }
    }

    fn folder(self, cx: &App) -> FolderRoot {
        match self.source {
            None => FolderRoot::local(self.path),
            Some(source) => FolderRoot::remote(self.path, &source.conn, cx),
        }
    }

    fn location(&self) -> Option<Location> {
        Some(Location {
            host: match &self.source {
                None => None,
                Some(source) => Some(source.host.clone()?),
            },
            path: self.path.clone(),
        })
    }
}

impl Workspace {
    pub(super) fn show_comparison_history(&self) -> bool {
        matches!(
            self.tabs.get(self.active),
            Some(
                Tab::CompareHome
                    | Tab::FileComparison(_)
                    | Tab::FolderComparison(_)
                    | Tab::HexComparison(_)
            )
        )
    }

    pub(super) fn open_compare_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_comparison_history();
        let at = self
            .tabs
            .iter()
            .position(|t| matches!(t, Tab::CompareHome))
            .unwrap_or_else(|| {
                self.tabs.push(Tab::CompareHome);
                self.tabs.len() - 1
            });
        self.activate(at, window, cx);
    }

    fn load_comparison_history(&mut self) {
        if !self.comparison_page.loaded {
            self.comparison_page.loaded = true;
            if let Some(path) = history_path() {
                match read_history(&path) {
                    Ok(rows) => self.comparison_page.history = rows,
                    Err(_) => self.comparison_page.history_error = true,
                }
            }
        }
    }

    fn note_comparison(&mut self, kind: Kind, sides: &[Resolved; 2], ignore: &str) {
        let [Some(left), Some(right)] = sides.each_ref().map(Resolved::location) else {
            return;
        };
        let record = Record {
            kind,
            sides: [left, right],
            ignore: ignore.into(),
            opened_at: Some(Timestamp::now().as_second()),
        };
        if !record.valid() {
            return;
        }
        self.load_comparison_history();
        push_history(&mut self.comparison_page.history, &record);
        if let Some(path) = history_path() {
            match write_history(&path, &record) {
                Ok(rows) => {
                    self.comparison_page.history = rows;
                    self.comparison_page.history_error = false;
                }
                Err(_) => self.comparison_page.history_error = true,
            }
        }
    }

    pub(super) fn note_hex_from_folder(&mut self, files: &[ComparisonSource; 2], cx: &App) {
        let sources = self.comparison_sources(cx);
        let [left, right] = files.each_ref().map(|file| match file {
            ComparisonSource::Local(path) => Some(Resolved {
                path: path.to_str()?.into(),
                source: None,
            }),
            ComparisonSource::Sftp(file) => {
                let conn = file.live_connection(cx)?;
                let source = sources.iter().find(|source| source.conn == conn)?;
                Some(Resolved {
                    path: file.path.clone(),
                    source: Some(Source {
                        conn,
                        host: source.host.clone(),
                        title: source.title.clone(),
                    }),
                })
            }
        });
        if let [Some(left), Some(right)] = [left, right] {
            self.note_comparison(Kind::Hex, &[left, right], "");
        }
    }

    fn comparison_sources(&self, cx: &App) -> Vec<Source> {
        let mut sources = Vec::new();
        for tab in &self.tabs {
            let Tab::Terminal(tab) = tab else { continue };
            for pane in &tab.panes {
                let Some(conn) = &pane.conn else { continue };
                let fc = conn.read(cx);
                if fc.conn != Conn::Ready || fc.files().is_none() {
                    continue;
                }
                let entry = pane.session.as_deref().and_then(|id| self.entry_by_id(id));
                let title = entry.map_or_else(
                    || fc.label.clone(),
                    |entry| {
                        if entry.name == fc.label {
                            fc.label.clone()
                        } else {
                            format!("{} · {}", entry.name, fc.label)
                        }
                    },
                );
                sources.push(Source {
                    conn: conn.clone(),
                    host: entry.map(|entry| Host {
                        session_id: entry.id.clone(),
                        label: fc.label.clone(),
                    }),
                    title: crate::file_list::display_name(&title).into_owned(),
                });
            }
        }
        sources
    }

    fn select_compare_kind(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .comparison_page
            .form
            .as_ref()
            .is_none_or(|form| form.kind != kind)
        {
            let query = cx.new(|cx| TextInput::new("", "", cx).max_len(128));
            let query_change = cx.subscribe(
                &query,
                |ws: &mut Self, _, _: &crate::text_input::InputEvent, cx| {
                    if let Some(form) = &mut ws.comparison_page.form {
                        form.source_picker.cursor = 0;
                        form.source_picker.scroll.set_offset(Default::default());
                        cx.notify();
                    }
                },
            );
            self.comparison_page.form = Some(Form {
                kind,
                paths: std::array::from_fn(|_| cx.new(|cx| InputState::new(window, cx))),
                ignore: cx.new(|cx| InputState::new(window, cx)),
                sources: [None; 2],
                source_picker: SourcePicker {
                    open_side: None,
                    query,
                    triggers: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
                    cursor: 0,
                    scroll: gpui::ScrollHandle::new(),
                    _query_change: query_change,
                },
            });
        }
        if let Some(form) = &mut self.comparison_page.form {
            form.source_picker.open_side = None;
            window.focus(&form.paths[0].focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn drop_comparison_path(
        &mut self,
        side: usize,
        paths: &gpui::ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &self.comparison_page.form else {
            return;
        };
        if form.sources[side].is_some() {
            return;
        }

        let path = match paths.paths() {
            [path] => match path.to_str() {
                None => Err(text(
                    cx,
                    "compare-home-path-encoding",
                    "The selected path is not valid UTF-8.",
                )),
                Some(value)
                    if path.is_absolute()
                        && value.len() <= 4096
                        && !value.contains(['\0', '\r', '\n']) =>
                {
                    Ok(value)
                }
                Some(_) => Err(text(
                    cx,
                    "compare-home-drop-invalid",
                    "This path cannot be entered. Use an absolute path of at most 4096 bytes on one line.",
                )),
            },
            _ => Err(text(
                cx,
                "compare-home-drop-one",
                "Drop one file or folder onto each side.",
            )),
        };
        match path {
            Ok(path) => form.paths[side].update(cx, |input, cx| input.set_value(path, window, cx)),
            Err(message) => self.banner = Some(message),
        }
        cx.notify();
    }

    fn browse_comparison(&mut self, side: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.comparison_page.form else {
            return;
        };
        let kind = form.kind;
        let input = form.paths[side].clone();
        let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: kind != Kind::Folder,
            directories: kind == Kind::Folder,
            multiple: false,
            prompt: Some(text(cx, "compare-home-browse", "Browse…").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picker.await else {
                return;
            };
            let Some(path) = paths.first() else { return };
            let _ =
                this.update_in(cx, |ws, window, cx| {
                    if !ws.comparison_page.form.as_ref().is_some_and(|form| {
                        form.paths[side] == input && form.sources[side].is_none()
                    }) {
                        return;
                    }
                    if let Some(path) = path.to_str() {
                        input.update(cx, |input, cx| input.set_value(path, window, cx));
                    } else {
                        ws.banner = Some(text(
                            cx,
                            "compare-home-path-encoding",
                            "The selected path is not valid UTF-8.",
                        ));
                    }
                    cx.notify();
                });
        })
        .detach();
    }

    fn start_comparison_from_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &self.comparison_page.form else {
            return;
        };
        let kind = form.kind;
        let ignore = if kind == Kind::Folder {
            form.ignore.read(cx).value().to_string()
        } else {
            String::new()
        };
        let [left, right] = std::array::from_fn(|side| {
            let path = form.paths[side].read(cx).value().to_string();
            let source = match form.sources[side] {
                None => None,
                Some(id) => Some(
                    self.comparison_sources(cx)
                        .into_iter()
                        .find(|source| source.conn.entity_id() == id)?,
                ),
            };
            Some(Resolved { path, source })
        });
        if let [Some(left), Some(right)] = [left, right] {
            self.start_resolved_comparison(kind, [left, right], &ignore, window, cx);
        } else {
            self.banner = Some(text(
                cx,
                "compare-home-unavailable",
                "The selected SFTP connection is unavailable. Open Files on the corresponding host first.",
            ));
            cx.notify();
        }
    }

    fn start_resolved_comparison(
        &mut self,
        kind: Kind,
        sides: [Resolved; 2],
        ignore: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if sides.iter().any(|side| {
            side.path.len() > 4096
                || side.path.contains('\0')
                || match &side.source {
                    Some(_) => !side.path.starts_with('/'),
                    None => !Path::new(&side.path).is_absolute(),
                }
        }) {
            self.banner = Some(text(
                cx,
                "compare-home-invalid-path",
                "Choose an absolute path on both sides.",
            ));
            cx.notify();
            return;
        }
        if kind == Kind::Folder
            && (ignore.len() > 4096 || jettyterm_files::FolderScanOptions::new(ignore).is_err())
        {
            self.banner = Some(text(cx, "folder-compare-invalid", "Invalid ignore rules."));
            cx.notify();
            return;
        }
        self.note_comparison(kind, &sides, ignore);
        self.banner = None;
        match kind {
            Kind::Text => self.open_comparison_sources(sides.map(|side| side.file(cx)), window, cx),
            Kind::Hex => self.open_hex_comparison(sides.map(|side| side.file(cx)), window, cx),
            Kind::Folder => self.open_folder_comparison_with_rules(
                sides.map(|side| side.folder(cx)),
                Some(ignore),
                window,
                cx,
            ),
        }
    }

    fn reopen_comparison(&mut self, record: &Record, window: &mut Window, cx: &mut Context<Self>) {
        let sources = self.comparison_sources(cx);
        let [left, right] = record.sides.each_ref().map(|side| {
            let source = match &side.host {
                None => None,
                Some(host) => {
                    let matched = sources
                        .iter()
                        .find(|source| source.host.as_ref() == Some(host));
                    Some(matched.ok_or(host.clone()).map(|source| Source {
                        conn: source.conn.clone(),
                        host: source.host.clone(),
                        title: source.title.clone(),
                    })?)
                }
            };
            Ok::<_, Host>(Resolved {
                path: side.path.clone(),
                source,
            })
        });
        match (left, right) {
            (Ok(left), Ok(right)) => self.start_resolved_comparison(
                record.kind,
                [left, right],
                &record.ignore,
                window,
                cx,
            ),
            (Err(host), _) | (_, Err(host)) => {
                self.banner = Some(format!(
                    "{} · {}",
                    crate::file_list::display_name(&host.label),
                    text(
                        cx,
                        "compare-home-unavailable",
                        "The selected SFTP connection is unavailable. Open Files on the corresponding host first."
                    )
                ));
                cx.notify();
            }
        }
    }

    fn comparison_tree_row(
        id: impl Into<gpui::ElementId>,
        depth: f32,
    ) -> gpui::Stateful<gpui::Div> {
        focusable(div().id(id))
            .flex_none()
            .min_w_0()
            .h(px(26.))
            .flex()
            .items_center()
            .gap_1p5()
            .pl(px(6. + depth * 13.))
            .pr_1()
            .rounded(px(size::R_SM))
            .hover(|row| row.bg(c(color::HOVER)))
            .cursor_pointer()
    }

    fn comparison_tree_branch(
        id: impl Into<gpui::ElementId>,
        depth: f32,
        expanded: bool,
        glyph: &'static str,
        label: String,
    ) -> gpui::Stateful<gpui::Div> {
        Self::comparison_tree_row(id, depth)
            .font_weight(FontWeight::MEDIUM)
            .child(
                icon(
                    if expanded {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    11.,
                    color::TEXT_SECONDARY,
                )
                .flex_none(),
            )
            .child(icon(glyph, 13., color::ACCENT).flex_none())
            .child(div().min_w_0().truncate().child(label))
    }

    fn comparison_history_row(i: usize, record: &Record, cx: &Context<Self>) -> impl IntoElement {
        let origins = record.sides.each_ref().map(|side| side.history_origin(cx));
        let names = record.history_names(&origins);
        let tooltip = format!(
            "{}\n{} · {}\n{} · {}",
            record.kind.label(cx),
            origins[0],
            crate::file_list::display_name(&record.sides[0].path),
            origins[1],
            crate::file_list::display_name(&record.sides[1].path),
        );
        let [left, right] = names;
        let replay = record.clone();
        Self::comparison_tree_row(("compare-history-row", i), 3.)
            .debug_selector(move || format!("compare-history-row-{i}"))
            .child(icon(record.kind.history_icon(), 13., color::ACCENT).flex_none())
            .child(
                div()
                    .debug_selector(move || format!("compare-history-name-{i}"))
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .max_w(gpui::relative(0.46))
                            .min_w_0()
                            .truncate()
                            .child(left),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child("↔"),
                    )
                    .child(div().min_w_0().truncate().child(right)),
            )
            .tooltip(crate::files_panel::tip(tooltip, &[]))
            .on_click(
                cx.listener(move |ws, _, window, cx| ws.reopen_comparison(&replay, window, cx)),
            )
    }

    fn comparison_sidebar_width(&self, viewport: f32) -> f32 {
        self.compare_sidebar_width.map_or_else(
            || HISTORY_DEFAULT_WIDTH.min(viewport * 0.27),
            |width| clamp_sidebar_width(f32::from(width), viewport, self.navigation_rail_width()),
        )
    }

    pub(super) fn comparison_history(
        &mut self,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        self.load_comparison_history();
        let page = &self.comparison_page;
        let now = ZonedDateTime::now();
        let today = now.date();
        let yesterday = today.yesterday().ok();
        let days = history_days(&page.history, now.time_zone());
        let newest = days.last_key_value().map(|(&day, _)| day);
        div()
            .id("compare-history")
            .debug_selector(|| "compare-history".into())
            .w(px(self.comparison_sidebar_width(
                window.viewport_size().width.into(),
            )))
            .flex_none()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .border_r_1()
            .border_color(c(color::SEPARATOR))
            .child(
                div()
                    .px_3()
                    .py_3()
                    .border_b_1()
                    .border_color(c(color::SEPARATOR))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(text(cx, "menus-command-a-compare", "Compare")),
            )
            .when(page.history_error, |d| {
                d.child(div().px_3().py_1().text_color(c(color::WARN)).child(text(
                    cx,
                    "compare-home-history-error",
                    "Could not read or save comparison history.",
                )))
            })
            .child(
                div()
                    .id("compare-history-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .flex()
                    .flex_col()
                    .child(
                        Self::comparison_tree_branch(
                            "compare-tree-new",
                            0.,
                            !page.new_collapsed,
                            "plus",
                            text(cx, "compare-home-new", "New"),
                        )
                        .debug_selector(|| "compare-tree-new".into())
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.comparison_page.new_collapsed = !ws.comparison_page.new_collapsed;
                            cx.notify();
                        })),
                    )
                    .when(!page.new_collapsed, |d| {
                        d.children(
                            [
                                (Kind::Folder, "compare-tree-folder"),
                                (Kind::Text, "compare-tree-text"),
                                (Kind::Hex, "compare-tree-hex"),
                            ]
                            .map(|(kind, id)| {
                                let selected =
                                    matches!(self.tabs.get(self.active), Some(Tab::CompareHome))
                                        && page.form.as_ref().is_some_and(|form| form.kind == kind);
                                Self::comparison_tree_row(id, 2.)
                                    .debug_selector(move || id.into())
                                    .when(selected, |row| row.bg(c(color::SELECTED)))
                                    .child(
                                        icon(kind.history_icon(), 13., color::ACCENT).flex_none(),
                                    )
                                    .child(div().min_w_0().truncate().child(kind.label(cx)))
                                    .on_click(cx.listener(move |ws, _, window, cx| {
                                        ws.comparison_page.form = None;
                                        ws.open_compare_home(window, cx);
                                        ws.select_compare_kind(kind, window, cx);
                                    }))
                            }),
                        )
                    })
                    .child(
                        Self::comparison_tree_branch(
                            "compare-tree-history",
                            0.,
                            !page.history_collapsed,
                            "folder",
                            text(cx, "compare-home-history", "Comparison history"),
                        )
                        .debug_selector(|| "compare-tree-history".into())
                        .mt_1()
                        .on_click(cx.listener(|ws, _, _, cx| {
                            ws.comparison_page.history_collapsed =
                                !ws.comparison_page.history_collapsed;
                            cx.notify();
                        })),
                    )
                    .when(!page.history_collapsed, |d| {
                        d.when(days.is_empty(), |d| {
                            d.child(
                                div()
                                    .pl_6()
                                    .py_1()
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(text(
                                        cx,
                                        "compare-home-history-empty",
                                        "No comparisons yet.",
                                    )),
                            )
                        })
                        .children(
                            days.into_iter()
                                .rev()
                                .enumerate()
                                .map(|(i, (day, records))| {
                                    let expanded = page
                                        .expanded_days
                                        .get(&day)
                                        .copied()
                                        .unwrap_or(day == Some(today) || Some(day) == newest);
                                    let label = match day {
                                        Some(day) if day == today => {
                                            text(cx, "compare-history-today", "Today")
                                        }
                                        Some(day) if Some(day) == yesterday => {
                                            text(cx, "compare-history-yesterday", "Yesterday")
                                        }
                                        Some(day) => day.to_string(),
                                        None => text(cx, "compare-history-undated", "Unknown date"),
                                    };
                                    div()
                                        .flex_none()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            Self::comparison_tree_branch(
                                                format!(
                                                    "compare-tree-date-{}",
                                                    day.map_or_else(
                                                        || "undated".into(),
                                                        |day| day.to_string(),
                                                    )
                                                ),
                                                1.,
                                                expanded,
                                                "folder",
                                                label,
                                            )
                                            .debug_selector(move || {
                                                format!("compare-tree-date-{i}")
                                            })
                                            .on_click(
                                                cx.listener(move |ws, _, _, cx| {
                                                    ws.comparison_page
                                                        .expanded_days
                                                        .insert(day, !expanded);
                                                    cx.notify();
                                                }),
                                            ),
                                        )
                                        .when(expanded, |d| {
                                            d.children(records.into_iter().map(|(i, record)| {
                                                Self::comparison_history_row(i, record, cx)
                                            }))
                                        })
                                }),
                        )
                    }),
            )
    }

    pub(super) fn comparison_home(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        crate::remote_editor::sync_component_theme(window, cx);
        let heading = div()
            .text_size(px(21.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(text(cx, "menus-command-a-compare", "Compare"));
        let cards = div().flex().flex_wrap().gap_3().children(
            [
                (
                    Kind::Text,
                    "compare-home-text",
                    "file",
                    "compare-home-text-detail",
                    "Compare two text files side by side.",
                ),
                (
                    Kind::Folder,
                    "compare-home-folder",
                    "columns",
                    "compare-home-folder-detail",
                    "Find added, missing and changed files.",
                ),
                (
                    Kind::Hex,
                    "compare-home-hex",
                    "file",
                    "hex-compare-detail",
                    "Compare raw bytes by offset. Read-only, up to 2 MiB per file.",
                ),
            ]
            .map(|(kind, id, icon_name, detail_key, fallback)| {
                let selected = self
                    .comparison_page
                    .form
                    .as_ref()
                    .is_some_and(|form| form.kind == kind);
                focusable(div().id(id).debug_selector(move || id.to_string()))
                    .w(px(268.))
                    .max_w_full()
                    .px_3()
                    .py_3()
                    .rounded(px(size::R_MD))
                    .border_1()
                    .border_color(c(if selected {
                        color::ACCENT
                    } else {
                        color::BORDER
                    }))
                    .bg(c(if selected {
                        color::SELECTED
                    } else {
                        color::SURFACE
                    }))
                    .hover(|d| d.bg(c(color::HOVER)))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(icon(icon_name, 20., color::TEXT_SECONDARY))
                            .child(kind.label(cx)),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(text(cx, detail_key, fallback)),
                    )
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.select_compare_kind(kind, window, cx)
                    }))
            }),
        );
        div()
            .id("compare-home")
            .debug_selector(|| "compare-home".into())
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(heading)
                    .child(cards)
                    .when_some(self.comparison_page.form.as_ref(), |d, form| {
                        d.child(self.comparison_form(form, window, cx))
                    }),
            )
    }

    fn comparison_input(
        input: &Entity<InputState>,
        selector: &'static str,
        window: &Window,
        cx: &App,
    ) -> impl IntoElement {
        let focused = input.focus_handle(cx).is_focused(window);
        crate::text_input::field_box(
            div().id(selector).debug_selector(move || selector.into()),
            focused,
            focused,
        )
        .px_0()
        .flex()
        .items_center()
        .text_color(c(color::TEXT))
        .child(
            Input::new(input)
                .appearance(false)
                .text_color(c(color::TEXT)),
        )
    }

    fn toggle_comparison_source(
        &mut self,
        side: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = &mut self.comparison_page.form else {
            return;
        };
        let picker = &mut form.source_picker;
        if picker.open_side == Some(side) {
            picker.open_side = None;
            window.focus(&picker.triggers[side], cx);
        } else {
            picker.open_side = Some(side);
            let placeholder = text(cx, "compare-home-source-search", "Search sources");
            picker.query.update(cx, |query, cx| {
                query.set_placeholder(&placeholder);
                query.set_text("", cx);
            });
            window.focus(&picker.query.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn choose_comparison_source(
        &mut self,
        side: usize,
        id: Option<gpui::EntityId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(form) = &mut self.comparison_page.form {
            form.source_picker.open_side = None;
            if form.sources[side] != id {
                form.sources[side] = id;
                form.paths[side].update(cx, |input, cx| input.set_value("", window, cx));
            }
            window.focus(&form.source_picker.triggers[side], cx);
            cx.notify();
        }
    }

    fn comparison_source_picker(
        &self,
        form: &Form,
        side: usize,
        sources: &[Source],
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        const ROW: f32 = 28.;
        const GAP: f32 = 2.;
        const VISIBLE_ROWS: usize = 5;

        let picker = &form.source_picker;
        let selected = form.sources[side];
        let local = text(cx, "remote-compare-local", "Local");
        let (title, glyph) = match selected {
            None => (local.clone(), "monitor"),
            Some(id) => (
                sources
                    .iter()
                    .find(|source| source.conn.entity_id() == id)
                    .map(|source| source.title.clone())
                    .unwrap_or_else(|| {
                        text(cx, "compare-home-disconnected", "Disconnected source")
                    }),
                "server",
            ),
        };
        let trigger = div()
            .id(("compare-source", side))
            .debug_selector(move || format!("compare-source-{side}"))
            .role(gpui::Role::Button)
            .track_focus(&picker.triggers[side])
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .px_2()
            .h(px(30.))
            .rounded(px(size::R_MD))
            .border_1()
            .border_color(c(color::CONTROL_BORDER))
            .bg(c(crate::text_input::field_fill(theme::theme())))
            .hover(|d| d.bg(c(color::HOVER)))
            .focus_visible(|d| d.shadow(theme::focus_ring()))
            .cursor_pointer()
            .child(icon(glyph, 14., color::TEXT_SECONDARY))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(title),
            )
            .child(icon("chevron-down", 12., color::TEXT_SECONDARY))
            .on_click(
                cx.listener(move |ws, _, window, cx| ws.toggle_comparison_source(side, window, cx)),
            )
            .on_key_down(cx.listener(move |ws, event: &KeyDownEvent, window, cx| {
                if !event.keystroke.modifiers.modified()
                    && matches!(
                        event.keystroke.key.as_str(),
                        "enter" | "space" | "down" | "up"
                    )
                {
                    ws.toggle_comparison_source(side, window, cx);
                    cx.stop_propagation();
                }
            }));
        if picker.open_side != Some(side) {
            return div().relative().child(trigger);
        }
        let trigger_bounds = Rc::new(Cell::new(gpui::Bounds::default()));
        let bounds = trigger_bounds.clone();
        let trigger = trigger.relative().child(
            gpui::canvas(
                move |bounds_value, _, _| bounds.set(bounds_value),
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0(),
        );

        let query = picker.query.read(cx).text().to_lowercase();
        let choices: Vec<_> = std::iter::once((None, local.as_str(), "monitor"))
            .chain(sources.iter().map(|source| {
                (
                    Some(source.conn.entity_id()),
                    source.title.as_str(),
                    "server",
                )
            }))
            .enumerate()
            .filter(|(_, (_, label, _))| {
                let label = label.to_lowercase();
                query.split_whitespace().all(|word| label.contains(word))
            })
            .collect();
        let cursor = picker.cursor.min(choices.len().saturating_sub(1));
        let mut list = div()
            .id(("compare-source-list", side))
            .role(gpui::Role::Menu)
            .flex()
            .flex_col()
            .gap(px(GAP))
            .max_h(px((ROW + GAP) * VISIBLE_ROWS as f32 - GAP))
            .overflow_y_scroll()
            .track_scroll(&picker.scroll);
        if choices.is_empty() {
            list = list.child(
                div()
                    .p_2()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(text(
                        cx,
                        "compare-home-source-no-match",
                        "No matching sources",
                    )),
            );
        }
        for (position, &(i, (id, title, glyph))) in choices.iter().enumerate() {
            list = list.child(
                div()
                    .id(("compare-source-choice", i))
                    .debug_selector(move || format!("compare-source-{side}-choice-{i}"))
                    .role(gpui::Role::MenuItem)
                    .h(px(ROW))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .cursor_pointer()
                    .rounded(px(size::R_SM))
                    .when(position == cursor, |d| d.bg(c(color::SELECTED)))
                    .hover(|d| d.bg(c(color::HOVER)))
                    .text_size(px(size::UI_TEXT))
                    .child(icon(
                        if selected == id { "check" } else { glyph },
                        14.,
                        color::TEXT_SECONDARY,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(title.to_owned()),
                    )
                    .on_click(cx.listener(move |ws, _, window, cx| {
                        ws.choose_comparison_source(side, id, window, cx)
                    })),
            );
        }
        let ids: Vec<_> = choices.into_iter().map(|(_, (id, _, _))| id).collect();
        let popup = div()
            .id(("compare-source-popup", side))
            .debug_selector(move || format!("compare-source-popup-{side}"))
            .absolute()
            .top(px(34.))
            .left_0()
            .right_0()
            .occlude()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(size::R_MD))
            .border_1()
            .border_color(c(color::BORDER))
            .bg(c(color::RAISED))
            .shadow(theme::elevation(2))
            .on_mouse_down_out(cx.listener(move |ws, event: &MouseDownEvent, _, cx| {
                if !trigger_bounds.get().contains(&event.position)
                    && let Some(form) = &mut ws.comparison_page.form
                    && form.source_picker.open_side == Some(side)
                {
                    form.source_picker.open_side = None;
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |ws, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "escape" => ws.toggle_comparison_source(side, window, cx),
                    "enter" => {
                        if let Some(&id) = ids.get(cursor) {
                            ws.choose_comparison_source(side, id, window, cx);
                        }
                    }
                    "down" | "up" => {
                        if !ids.is_empty()
                            && let Some(form) = &mut ws.comparison_page.form
                        {
                            let picker = &mut form.source_picker;
                            let next = if event.keystroke.key == "down" {
                                (cursor + 1) % ids.len()
                            } else {
                                (cursor + ids.len() - 1) % ids.len()
                            };
                            picker.cursor = next;
                            let step = ROW + GAP;
                            let top = -f32::from(picker.scroll.offset().y);
                            let y = top.clamp(
                                next.saturating_sub(VISIBLE_ROWS - 1) as f32 * step,
                                next as f32 * step,
                            );
                            picker.scroll.set_offset(gpui::point(px(0.), px(-y)));
                            cx.notify();
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(picker.query.clone())
            .child(list);
        div()
            .relative()
            .child(trigger)
            .child(gpui::deferred(popup).priority(10))
    }

    fn comparison_form(
        &self,
        form: &Form,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let sources = self.comparison_sources(cx);
        let sides = div()
            .flex()
            .flex_wrap()
            .gap_3()
            .children([0usize, 1].map(|side| {
                let selected = form.sources[side];
                let (key, fallback) = match (selected.is_none(), form.kind) {
                    (true, Kind::Folder) => (
                        "compare-home-path-drop-folder",
                        "Drop a folder or enter its path",
                    ),
                    (true, _) => (
                        "compare-home-path-drop-file",
                        "Drop a file or enter its path",
                    ),
                    (false, _) => ("compare-home-path-remote", "Enter an absolute path"),
                };
                let placeholder = text(cx, key, fallback);
                let input = &form.paths[side];
                if input.read(cx).presentation().placeholder().as_ref() != placeholder {
                    input.update(cx, |input, cx| {
                        input.set_placeholder(placeholder, window, cx)
                    });
                }
                let active = sources
                    .iter()
                    .find(|source| Some(source.conn.entity_id()) == selected);
                let side_title = if side == 0 {
                    text(cx, "remote-merge-left", "Left")
                } else {
                    text(cx, "remote-merge-right", "Right")
                };
                div()
                    .id(("compare-side", side))
                    .debug_selector(move || format!("compare-side-{side}"))
                    .flex_1()
                    .min_w(px(240.))
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_1()
                    .border_color(c(color::BORDER))
                    .rounded(px(size::R_MD))
                    .bg(c(color::SURFACE))
                    .when(selected.is_none(), |d| {
                        d.drag_over::<gpui::ExternalPaths>(|style, _, _, _| {
                            style.bg(c(color::SELECTED)).border_color(c(color::ACCENT))
                        })
                        .on_drop(cx.listener(
                            move |ws, paths, window, cx| {
                                ws.drop_comparison_path(side, paths, window, cx);
                            },
                        ))
                    })
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(side_title))
                    .child(self.comparison_source_picker(form, side, &sources, cx))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(Self::comparison_input(
                                &form.paths[side],
                                ["compare-left-path", "compare-right-path"][side],
                                window,
                                cx,
                            )))
                            .when(selected.is_none(), |d| {
                                d.child(
                                    Self::button_kind(
                                        ("compare-browse", side),
                                        "folder",
                                        text(cx, "compare-home-browse", "Browse…"),
                                        ButtonKind::Secondary,
                                    )
                                    .on_click(cx.listener(
                                        move |ws, _, window, cx| {
                                            ws.browse_comparison(side, window, cx)
                                        },
                                    )),
                                )
                            }),
                    )
                    .when(active.is_some_and(|s| s.host.is_none()), |d| {
                        d.child(div().text_color(c(color::TEXT_SECONDARY)).child(text(
                            cx,
                            "compare-home-unsaved-source",
                            "Save this SSH session to reopen it from comparison history.",
                        )))
                    })
            }));
        div()
            .max_w(px(990.))
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_color(c(color::TEXT_SECONDARY)).child(text(
                cx,
                "compare-home-source-hint",
                "Enter absolute paths or drop a file or folder onto a local side. Remote sources appear after Files connects over SFTP.",
            )))
            .child(sides)
            .when(form.kind == Kind::Folder, |d| {
                d.child(div().text_color(c(color::TEXT_SECONDARY)).child(text(
                    cx,
                    "folder-compare-ignore",
                    "Optional ignore patterns, separated by commas. Example: .git, *.log",
                )))
                .child(Self::comparison_input(
                    &form.ignore,
                    "compare-ignore-rules",
                    window,
                    cx,
                ))
            })
            .child(
                div().flex().child(
                    Self::button(
                        "compare-start",
                        "columns",
                        text(cx, "compare-home-start", "Start comparison"),
                        true,
                    )
                    .debug_selector(|| "compare-start".into())
                    .on_click(
                        cx.listener(|ws, _, window, cx| ws.start_comparison_from_form(window, cx)),
                    ),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn compare_workspace_opens_results_and_replays_history() {
        super::super::hosts_ui_tests::in_profile(
            "workspace::compare_workspace::tests::compare_workspace_profile",
        );
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    #[ignore = "runs in an isolated profile via compare_workspace_opens_results_and_replays_history"]
    fn compare_workspace_profile(cx: &mut gpui::TestAppContext) {
        use crate::remote_editor::integration_tests::{LocalSftp, wait};
        use gpui::VisualTestContext;
        use std::sync::Arc;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let dirs = [root.join("left"), root.join("right")];
        let paths = dirs.each_ref().map(|dir| dir.join("config.txt"));
        for dir in &dirs {
            std::fs::create_dir(dir).unwrap();
        }
        std::fs::write(&paths[0], "head\nleft\n").unwrap();
        std::fs::write(&paths[1], "head\nright\n").unwrap();
        std::fs::write(dirs[0].join("generated.log"), "ignore").unwrap();

        cx.executor().allow_parking();
        cx.update(|cx| crate::remote_editor::init(cx));
        let (ws, cx) = super::super::hosts_ui_tests::open(cx, 2);
        cx.simulate_resize(gpui::size(px(1350.), px(720.)));
        let (terminal_keys, connections) = ws.update_in(cx, |ws, window, cx| {
            let mut keys = Vec::new();
            let mut connections = Vec::new();
            for (i, root) in dirs.iter().enumerate() {
                let entry = ws.session_entries()[i].clone();
                ws.open_local(window, cx);
                let tab = &mut ws.tabs[ws.active];
                keys.push(tab.key());
                let Tab::Terminal(terminal) = tab else {
                    panic!("terminal")
                };
                let target = crate::connect::SshTarget {
                    host: entry.host.clone(),
                    ..Default::default()
                };
                let conn = cx.new(|cx| FileConn::new(&target, None, None, cx));
                conn.update(cx, |conn, cx| {
                    conn.attach_test_channels(
                        Arc::new(LocalSftp {
                            program: "/usr/libexec/sftp-server".into(),
                            root: root.clone(),
                        }),
                        cx,
                    )
                });
                terminal.panes[0].session = Some(entry.id);
                terminal.panes[0].conn = Some(conn.clone());
                connections.push(conn);
            }
            (keys, connections)
        });
        let click = |cx: &mut VisualTestContext, id: &'static str| {
            let at = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("{id}"))
                .center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
        };
        cx.run_until_parked();
        click(cx, "nav-compare");
        let assert_history_layout = |cx: &mut VisualTestContext| {
            let history = cx.debug_bounds("compare-history").unwrap();
            let tabs = cx.debug_bounds("workspace-tab-bar").unwrap();
            let rail = cx.debug_bounds("navigation-rail").unwrap();
            let status = cx.debug_bounds("workspace-status-bar").unwrap();
            assert_eq!(history.left(), rail.right());
            assert_eq!(tabs.left(), rail.left());
            assert!(history.top() >= tabs.bottom());
            assert_eq!(history.bottom(), status.top());
            assert_eq!(status.left(), px(0.0));
            assert_eq!(status.right(), tabs.right());
            let divider = cx.debug_bounds("compare-sidebar-resize").unwrap();
            assert_eq!(divider.left(), history.right());
            assert_eq!(divider.top(), history.top());
            assert_eq!(divider.bottom(), history.bottom());
        };
        for open in [true, false] {
            ws.update_in(cx, |ws, _, cx| {
                ws.sidebar_open = open;
                cx.notify();
            });
            cx.run_until_parked();
            assert_history_layout(cx);
        }
        let drag_sidebar = |cx: &mut VisualTestContext, delta: f32| {
            let from = cx.debug_bounds("compare-sidebar-resize").unwrap().center();
            let to = gpui::point(from.x + px(delta), from.y);
            let mouse = gpui::Modifiers::none();
            cx.simulate_mouse_move(from, None, mouse);
            cx.simulate_mouse_down(from, MouseButton::Left, mouse);
            cx.simulate_mouse_move(
                gpui::point(from.x + px(20. * delta.signum()), from.y),
                MouseButton::Left,
                mouse,
            );
            cx.run_until_parked();
            cx.simulate_mouse_move(to, MouseButton::Left, mouse);
            cx.run_until_parked();
            cx.simulate_mouse_up(to, MouseButton::Left, mouse);
            cx.run_until_parked();
            assert!(!cx.update(|_, cx| cx.has_active_drag()));
            assert_history_layout(cx);
        };
        let history_width =
            |cx: &mut VisualTestContext| cx.debug_bounds("compare-history").unwrap().size.width;
        let session_width = ws.read_with(cx, |ws, _| ws.sidebar_width);
        assert_eq!(history_width(cx), px(HISTORY_DEFAULT_WIDTH));
        drag_sidebar(cx, -80.);
        assert_eq!(history_width(cx), px(SIDEBAR_MIN_W));
        drag_sidebar(cx, 300.);
        assert_eq!(history_width(cx), px(SIDEBAR_MAX_W));
        assert_eq!(ws.read_with(cx, |ws, _| ws.sidebar_width), session_width);
        let original_size = cx.update(|window, _| window.viewport_size());
        cx.simulate_resize(gpui::size(px(720.), original_size.height));
        cx.run_until_parked();
        assert_eq!(history_width(cx), px(340.));
        cx.simulate_resize(original_size);
        cx.run_until_parked();
        assert_eq!(history_width(cx), px(SIDEBAR_MAX_W));
        let reopened = cx.update(|window, cx| cx.new(|cx| Workspace::new(window, cx)));
        for (viewport, expected) in [(720., 340.), (1350., SIDEBAR_MAX_W)] {
            cx.simulate_resize(gpui::size(px(viewport), original_size.height));
            cx.run_until_parked();
            assert_eq!(
                reopened.read_with(cx, |ws, _| ws.comparison_sidebar_width(viewport)),
                expected,
            );
        }
        click(cx, "compare-tree-new");
        assert!(cx.debug_bounds("compare-tree-text").is_none());
        click(cx, "compare-tree-new");
        click(cx, "compare-tree-text");
        let placeholders = |cx: &VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                ws.comparison_page
                    .form
                    .as_ref()
                    .unwrap()
                    .paths
                    .each_ref()
                    .map(|input| input.read(cx).presentation().placeholder().to_string())
            })
        };
        ws.update_in(cx, |_, _, cx| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::SimplifiedChinese, cx);
        });
        cx.run_until_parked();
        assert_eq!(placeholders(cx), ["拖入文件或输入路径"; 2]);
        click(cx, "compare-tree-folder");
        assert_eq!(placeholders(cx), ["拖入文件夹或输入路径"; 2]);
        click(cx, "compare-tree-hex");
        assert_eq!(placeholders(cx), ["拖入文件或输入路径"; 2]);
        ws.update_in(cx, |_, _, cx| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::English, cx);
        });
        cx.run_until_parked();
        assert_eq!(placeholders(cx), ["Drop a file or enter its path"; 2]);
        click(cx, "compare-home-text");
        let left_path = cx.debug_bounds("compare-left-path").unwrap();
        let right_path = cx.debug_bounds("compare-right-path").unwrap();
        click(cx, "compare-source-0");
        let trigger = cx.debug_bounds("compare-source-0").unwrap();
        let popup = cx.debug_bounds("compare-source-popup-0").unwrap();
        assert_eq!(popup.left(), trigger.left());
        assert_eq!(popup.size.width, trigger.size.width);
        assert!(popup.top() > trigger.bottom());
        assert_eq!(cx.debug_bounds("compare-left-path"), Some(left_path));
        assert_eq!(cx.debug_bounds("compare-right-path"), Some(right_path));
        click(cx, "compare-source-1");
        assert!(cx.debug_bounds("compare-source-popup-0").is_none());
        assert!(cx.debug_bounds("compare-source-popup-1").is_some());
        click(cx, "compare-left-path");
        assert!(cx.debug_bounds("compare-source-popup-1").is_none());

        click(cx, "compare-source-0");
        cx.simulate_input("no-matching-source");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.debug_bounds("compare-source-popup-0").is_some());
        assert!(cx.debug_bounds("compare-source-0-choice-0").is_none());
        assert!(cx.debug_bounds("compare-source-0-choice-1").is_none());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("compare-source-popup-0").is_none());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.debug_bounds("compare-source-0-choice-0").is_some());
        click(cx, "compare-source-0");
        assert!(cx.debug_bounds("compare-source-popup-0").is_none());

        let (source_index, source_id) = ws.read_with(cx, |ws, cx| {
            ws.comparison_sources(cx)
                .iter()
                .enumerate()
                .find(|(_, source)| source.title.contains("imported-000"))
                .map(|(i, source)| (i, source.conn.entity_id()))
                .unwrap()
        });
        click(cx, "compare-source-0");
        cx.simulate_input("IMPORTED-000");
        cx.run_until_parked();
        let matching = ["compare-source-0-choice-1", "compare-source-0-choice-2"];
        assert!(cx.debug_bounds(matching[source_index]).is_some());
        assert!(cx.debug_bounds(matching[1 - source_index]).is_none());
        assert!(cx.debug_bounds("compare-source-0-choice-0").is_none());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(cx.debug_bounds("compare-source-popup-0").is_none());
        assert_eq!(
            ws.read_with(cx, |ws, _| ws
                .comparison_page
                .form
                .as_ref()
                .unwrap()
                .sources),
            [Some(source_id), None]
        );
        assert_eq!(
            placeholders(cx),
            ["Enter an absolute path", "Drop a file or enter its path"]
        );
        click(cx, "compare-source-0");
        click(cx, "compare-source-0-choice-0");
        assert_eq!(placeholders(cx), ["Drop a file or enter its path"; 2]);
        let fill = |cx: &mut VisualTestContext,
                    paths: [&Path; 2],
                    sources: [Option<gpui::EntityId>; 2],
                    rules: &str| {
            ws.update_in(cx, |ws, window, cx| {
                let form = ws.comparison_page.form.as_mut().unwrap();
                form.sources = sources;
                for (input, path) in form.paths.iter().zip(paths) {
                    input.update(cx, |input, cx| {
                        input.set_value(path.to_str().unwrap(), window, cx)
                    });
                }
                form.ignore
                    .update(cx, |input, cx| input.set_value(rules, window, cx));
                cx.notify();
            });
            cx.run_until_parked();
        };
        let active_text = |cx: &VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                let Tab::FileComparison(view) = &ws.tabs[ws.active] else {
                    panic!("text result")
                };
                view.clone()
            })
        };
        let drop_at = |cx: &mut VisualTestContext, selector, paths: &[PathBuf]| {
            let position = cx.debug_bounds(selector).unwrap().center();
            cx.simulate_event(gpui::FileDropEvent::Entered {
                position,
                paths: gpui::ExternalPaths(paths.iter().cloned().collect()),
            });
            cx.simulate_event(gpui::FileDropEvent::Pending { position });
            cx.simulate_event(gpui::FileDropEvent::Submit { position });
            cx.simulate_event(gpui::FileDropEvent::Ended);
            cx.run_until_parked();
        };
        let form_paths = |cx: &VisualTestContext| {
            ws.read_with(cx, |ws, cx| {
                assert!(matches!(ws.tabs[ws.active], Tab::CompareHome));
                ws.comparison_page
                    .form
                    .as_ref()
                    .unwrap()
                    .paths
                    .each_ref()
                    .map(|input| input.read(cx).value().to_string())
            })
        };
        let strings = |paths: &[PathBuf; 2]| {
            paths
                .each_ref()
                .map(|path| path.to_str().unwrap().to_owned())
        };
        drop_at(cx, "compare-side-0", &paths);
        assert_eq!(form_paths(cx), [String::new(), String::new()]);
        drop_at(cx, "compare-left-path", &paths[..1]);
        assert_eq!(form_paths(cx), [strings(&paths)[0].clone(), String::new()]);
        drop_at(cx, "compare-side-1", &paths[1..]);
        assert_eq!(form_paths(cx), strings(&paths));
        click(cx, "compare-start");
        let view = active_text(cx);
        assert_eq!(history_width(cx), px(SIDEBAR_MAX_W));
        drag_sidebar(cx, -155.);
        assert!(history_width(cx) < px(SIDEBAR_MAX_W));
        assert!(history_width(cx) > px(SIDEBAR_MIN_W));
        wait(cx, |cx| {
            view.read_with(cx, |view, _| view.test_position().is_some())
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.test_position()),
            Some((Some(0), 1))
        );
        let assert_history_row = |cx: &mut VisualTestContext| {
            let history = cx.debug_bounds("compare-history").unwrap();
            let row = cx.debug_bounds("compare-history-row-0").unwrap();
            let name = cx.debug_bounds("compare-history-name-0").unwrap();
            let group = cx.debug_bounds("compare-tree-date-0").unwrap();
            assert!(row.left() >= history.left() && row.right() <= history.right());
            assert!(row.top() >= group.bottom());
            assert!(name.right() <= row.right());
            assert_eq!(row.size.height, px(26.));
        };
        assert_history_layout(cx);
        assert_history_row(cx);
        click(cx, "compare-tree-date-0");
        assert!(cx.debug_bounds("compare-history-row-0").is_none());
        click(cx, "compare-tree-date-0");
        click(cx, "compare-tree-history");
        assert!(cx.debug_bounds("compare-tree-date-0").is_none());
        click(cx, "compare-tree-history");
        assert_history_row(cx);
        click(cx, "compare-tree-text");
        assert_eq!(form_paths(cx), [String::new(), String::new()]);
        ws.read_with(cx, |ws, _| {
            assert!(matches!(ws.tabs[ws.active], Tab::CompareHome));
            assert!(
                ws.tabs
                    .iter()
                    .any(|tab| matches!(tab, Tab::FileComparison(_)))
            );
        });
        // Reload history from disk and compare the current file bytes.
        std::fs::write(&paths[1], "head\nleft\n").unwrap();
        ws.update_in(cx, |ws, window, cx| {
            ws.comparison_page = Page::default();
            ws.open_compare_home(window, cx);
        });
        cx.run_until_parked();
        click(cx, "compare-history-row-0");
        let replay = active_text(cx);
        wait(cx, |cx| {
            replay.read_with(cx, |view, _| view.test_position().is_some())
        });
        assert_eq!(
            replay.read_with(cx, |view, _| view.test_position()),
            Some((None, 0))
        );

        let left = Some(connections[0].entity_id());
        let right = Some(connections[1].entity_id());
        std::fs::write(&paths[1], "head\nright\n").unwrap();
        click(cx, "nav-compare");
        click(cx, "compare-home-text");
        fill(cx, paths.each_ref().map(PathBuf::as_path), [left, left], "");
        click(cx, "compare-start");
        let view = active_text(cx);
        wait(cx, |cx| {
            view.read_with(cx, |view, _| view.test_position().is_some())
        });
        assert_eq!(
            view.read_with(cx, |view, _| view.test_position()),
            Some((Some(0), 1))
        );

        for sources in [[None, None], [None, right], [left, right]] {
            click(cx, "nav-compare");
            click(cx, "compare-home-folder");
            fill(cx, dirs.each_ref().map(PathBuf::as_path), sources, "*.log");
            if sources == [None, None] {
                assert!(cx.debug_bounds("compare-ignore-rules").is_some());
                drop_at(cx, "compare-left-path", &dirs[1..]);
                assert_eq!(
                    form_paths(cx),
                    std::array::from_fn(|_| strings(&dirs)[1].clone())
                );
                drop_at(cx, "compare-left-path", &dirs[..1]);
            } else {
                drop_at(cx, "compare-right-path", &dirs[..1]);
            }
            assert_eq!(form_paths(cx), strings(&dirs));
            click(cx, "compare-start");
            let view = ws.read_with(cx, |ws, _| {
                let Tab::FolderComparison(view) = &ws.tabs[ws.active] else {
                    panic!("folder result for {sources:?}, banner {:?}", ws.banner)
                };
                view.clone()
            });
            wait(cx, |cx| {
                view.read_with(cx, |view, _| view.test_result().is_some())
            });
            view.read_with(cx, |view, _| {
                let result = view.test_result().unwrap();
                assert!(!result.incomplete);
                assert_eq!(result.rows.len(), 1);
                assert_eq!(result.rows[0].path, "config.txt");
                assert_eq!(
                    result.rows[0].kind,
                    jettyterm_files::FolderDifferenceKind::Content
                );
            });
        }

        let original_size = cx.update(|window, _| window.viewport_size());
        cx.simulate_resize(gpui::size(px(720.), original_size.height));
        cx.run_until_parked();
        assert_history_layout(cx);
        assert_history_row(cx);
        cx.simulate_resize(original_size);
        cx.run_until_parked();
        ws.update_in(cx, |ws, _, cx| {
            use crate::i18n::{Language, change_language_in_memory};
            let sides = &ws
                .comparison_page
                .history
                .iter()
                .find(|record| {
                    record.kind == Kind::Text && record.sides.iter().all(|side| side.host.is_none())
                })
                .expect("local text history entry")
                .sides;
            change_language_in_memory(Language::SimplifiedChinese, cx);
            assert_eq!(
                sides.each_ref().map(|side| side.history_origin(cx)),
                ["本地", "本地"]
            );
            change_language_in_memory(Language::English, cx);
            assert_eq!(
                sides.each_ref().map(|side| side.history_origin(cx)),
                ["Local", "Local"]
            );
            assert_eq!(
                sides.each_ref().map(Location::history_name),
                ["config.txt", "config.txt"]
            );
            assert_eq!(
                sides.each_ref().map(Location::history_parent),
                [Some("left"), Some("right")]
            );
        });

        ws.update_in(cx, |ws, window, cx| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::SimplifiedChinese, cx);
            assert!(
                terminal_keys
                    .iter()
                    .all(|key| ws.tabs.iter().any(|tab| tab.key() == *key))
            );
            // Remove SFTP from the open terminals and reload the profile history.
            for tab in &mut ws.tabs {
                if let Tab::Terminal(terminal) = tab {
                    terminal.panes[0].conn = None;
                }
            }
            ws.comparison_page = Page::default();
            ws.open_compare_home(window, cx);
            assert_eq!(ws.tabs[ws.active].tool_title(cx), "比较");
            let record = &ws.comparison_page.history[0];
            assert_eq!(record.kind, Kind::Folder);
            assert_eq!(record.ignore, "*.log");
            assert!(record.sides.iter().all(|side| side.host.is_some()));
        });
        cx.run_until_parked();
        let total = ws.read_with(cx, |ws, _| ws.tabs.len());
        click(cx, "compare-history-row-0");
        ws.read_with(cx, |ws, cx| {
            assert_eq!(ws.tabs.len(), total);
            assert!(matches!(ws.tabs[ws.active], Tab::CompareHome));
            assert!(ws.banner.as_ref().unwrap().contains(&text(
                cx,
                "compare-home-unavailable",
                ""
            )));
        });
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn hex_comparison_uses_sources_navigation_and_history() {
        super::super::hosts_ui_tests::in_profile(
            "workspace::compare_workspace::tests::hex_comparison_profile",
        );
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    #[ignore = "runs in an isolated profile via hex_comparison_uses_sources_navigation_and_history"]
    fn hex_comparison_profile(cx: &mut gpui::TestAppContext) {
        use crate::remote_editor::integration_tests::{LocalSftp, wait};
        use gpui::VisualTestContext;
        use std::sync::Arc;

        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let dirs = [base.join("left"), base.join("right")];
        let paths = dirs.each_ref().map(|dir| dir.join("config.bin"));
        let left = vec![0; 1600];
        let mut right = left.clone();
        right[19] = 0xff;
        right[900..903].fill(0x80);
        right.push(b'Z');
        for (dir, (path, bytes)) in dirs.iter().zip(paths.iter().zip([&left, &right])) {
            std::fs::create_dir(dir).unwrap();
            std::fs::write(path, bytes).unwrap();
        }

        cx.executor().allow_parking();
        cx.update(|cx| crate::remote_editor::init(cx));
        let (ws, cx) = super::super::hosts_ui_tests::open(cx, 1);
        cx.simulate_resize(gpui::size(px(1350.), px(720.)));
        let conn = ws.update_in(cx, |ws, window, cx| {
            let entry = ws.session_entries()[0].clone();
            ws.open_local(window, cx);
            let Tab::Terminal(terminal) = &mut ws.tabs[ws.active] else {
                panic!("terminal")
            };
            let target = crate::connect::SshTarget {
                host: entry.host,
                ..Default::default()
            };
            let conn = cx.new(|cx| FileConn::new(&target, None, None, cx));
            conn.update(cx, |conn, cx| {
                conn.attach_test_channels(
                    Arc::new(LocalSftp {
                        program: "/usr/libexec/sftp-server".into(),
                        root: dirs[1].clone(),
                    }),
                    cx,
                )
            });
            terminal.panes[0].session = Some(entry.id);
            terminal.panes[0].conn = Some(conn.clone());
            conn
        });
        wait(cx, |cx| {
            conn.read_with(cx, |conn, _| conn.conn == Conn::Ready)
        });
        let click = |cx: &mut VisualTestContext, id: &'static str| {
            let at = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"))
                .center();
            cx.simulate_click(at, gpui::Modifiers::none());
            cx.run_until_parked();
        };
        let active_hex = |cx: &VisualTestContext| {
            ws.read_with(cx, |ws, _| {
                let Tab::HexComparison(view) = &ws.tabs[ws.active] else {
                    panic!("hex result")
                };
                view.clone()
            })
        };
        let assert_at = |cx: &mut VisualTestContext, span: std::ops::Range<usize>| {
            let view = active_hex(cx);
            wait(cx, |cx| {
                view.read_with(cx, |view, _| view.test_selection().is_some())
            });
            assert_eq!(
                view.read_with(cx, |view, _| view.test_selection()),
                Some(span)
            );
        };
        click(cx, "nav-compare");
        click(cx, "compare-home-hex");
        click(cx, "compare-source-1");
        click(cx, "compare-source-1-choice-1");
        ws.update_in(cx, |ws, window, cx| {
            let form = ws.comparison_page.form.as_ref().unwrap();
            assert_eq!(form.sources[1], Some(conn.entity_id()));
            for (input, path) in form.paths.iter().zip(&paths) {
                input.update(cx, |input, cx| {
                    input.set_value(path.to_str().unwrap(), window, cx)
                });
            }
        });
        click(cx, "compare-start");
        assert_at(cx, 19..20);
        assert!(cx.debug_bounds("hex-row-1").is_some());
        click(cx, "hex-next");
        assert_at(cx, 900..903);
        assert!(cx.debug_bounds("hex-row-56").is_some());
        click(cx, "hex-next");
        assert_at(cx, 1600..1601);
        assert!(cx.debug_bounds("hex-next").is_none());
        click(cx, "hex-previous");
        assert_at(cx, 900..903);

        cx.simulate_resize(gpui::size(px(800.), px(500.)));
        cx.run_until_parked();
        let view = active_hex(cx);
        view.read_with(cx, |view, _| {
            let scroll = view.test_horizontal();
            assert!(scroll.max_offset().x > px(200.));
            scroll.set_offset(gpui::point(-scroll.max_offset().x, px(0.)));
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert!(view.test_horizontal().offset().x < px(-200.));
        });
        cx.simulate_resize(gpui::size(px(1350.), px(720.)));
        cx.run_until_parked();

        let folder = ws.update_in(cx, |ws, window, cx| {
            crate::i18n::change_language_in_memory(crate::i18n::Language::SimplifiedChinese, cx);
            ws.open_folder_comparison_with_rules(
                [
                    FolderRoot::local(dirs[0].to_str().unwrap().into()),
                    FolderRoot::remote(dirs[1].to_str().unwrap().into(), &conn, cx),
                ],
                Some(""),
                window,
                cx,
            );
            let Tab::FolderComparison(view) = &ws.tabs[ws.active] else {
                panic!("folder result")
            };
            view.clone()
        });
        wait(cx, |cx| {
            folder.read_with(cx, |view, _| view.test_result().is_some())
        });
        click(cx, "folder-compare-hex-0");
        assert_at(cx, 19..20);
        ws.read_with(cx, |ws, cx| {
            assert!(
                ws.tab_title(&ws.tabs[ws.active], cx)
                    .starts_with("十六进制比较")
            )
        });
        assert_eq!(std::fs::read(&paths[0]).unwrap(), left);
        assert_eq!(std::fs::read(&paths[1]).unwrap(), right);

        std::fs::write(
            &paths[1],
            [right, vec![0; jettyterm_files::EDITOR_MAX_BYTES]].concat(),
        )
        .unwrap();
        ws.update_in(cx, |ws, window, cx| {
            ws.comparison_page = Page::default();
            ws.open_compare_home(window, cx);
            let record = &ws.comparison_page.history[0];
            assert_eq!(record.kind, Kind::Hex);
            assert!(record.sides[0].host.is_none());
            assert!(record.sides[1].host.is_some());
        });
        cx.run_until_parked();
        click(cx, "compare-history-row-0");
        let replay = active_hex(cx);
        wait(cx, |cx| {
            replay.read_with(cx, |view, cx| view.test_problem(cx).is_some())
        });
        replay.read_with(cx, |view, cx| {
            assert_eq!(
                view.test_problem(cx),
                Some((1, text(cx, "remote-compare-too-large", "")))
            );
        });
    }

    #[test]
    fn history_survives_reload_preserves_order_and_merges_writes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history.json");
        let host = Host {
            session_id: "fixture-id".into(),
            label: "user@fixture.invalid".into(),
        };
        let mut original = Record {
            kind: Kind::Folder,
            ignore: ".git,*.log".into(),
            opened_at: None,
            sides: [
                Location {
                    path: temp.path().display().to_string(),
                    host: None,
                },
                Location {
                    path: "/fixture".into(),
                    host: Some(host),
                },
            ],
        };
        let mut reversed = original.clone();
        reversed.sides.swap(0, 1);
        assert_eq!(write_history(&path, &original).unwrap(), [original.clone()]);
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("opened_at")
        );
        assert_eq!(read_history(&path).unwrap(), [original.clone()]);
        reversed.opened_at = Some(60);
        assert_eq!(
            write_history(&path, &reversed).unwrap(),
            [reversed.clone(), original.clone()]
        );
        original.opened_at = Some(86_400);
        assert_eq!(
            write_history(&path, &original).unwrap(),
            [original.clone(), reversed.clone()]
        );
        assert_eq!(
            read_history(&path).unwrap(),
            [original.clone(), reversed.clone()]
        );

        let mut legacy = original.clone();
        legacy.opened_at = None;
        let mut invalid_timestamp = original.clone();
        invalid_timestamp.opened_at = Some(i64::MAX);
        let records = [original, reversed, legacy, invalid_timestamp];
        let groups = history_days(&records, &TimeZone::UTC);
        assert_eq!(
            groups
                .iter()
                .rev()
                .map(|(day, rows)| {
                    (
                        day.map(|day| day.to_string()),
                        rows.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>(),
            [
                (Some("1970-01-02".into()), vec![0]),
                (Some("1970-01-01".into()), vec![1]),
                (None, vec![2, 3])
            ]
        );

        std::fs::write(&path, "broken").unwrap();
        assert!(read_history(&path).is_err());
        assert!(
            write_history(
                &path,
                &Record {
                    kind: Kind::Text,
                    sides: [
                        Location {
                            path: "/one".into(),
                            host: None
                        },
                        Location {
                            path: "/two".into(),
                            host: None
                        }
                    ],
                    ignore: String::new(),
                    opened_at: None,
                }
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken");
    }
}
