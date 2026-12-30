//! Small app preferences stored as JSON in the profile database. No secrets ever.
//!
//! - A save merges only the keys this window changed, inside the database update. Other keys keep their
//!   stored values, including preferences from newer builds.
//! - A damaged record is left untouched (F-SEC-2). MyXterm uses defaults for this run and shows a banner.
//!   A valid JSON object with unreadable values keeps every preference this build can read.

use jettyterm_paths::profile_db;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    io,
    path::{Path, PathBuf},
};

/// Files toolbar preferences keyed by saved SSH session ID.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilesPreferences {
    pub follow: bool,
    pub show_hidden: bool,
}

/// User's theme choice. `System` follows the OS light/dark appearance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeChoice {
    #[default]
    System,
    Dark,
    Light,
    HighContrast,
}

/// Which program opens RDP sessions left on "As in Settings".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RdpClient {
    /// A MyXterm tab (the bundled RDP engine). Without the engine the system app opens instead.
    #[default]
    Builtin,
    /// The system's RDP app (Windows App, mstsc, Remmina, FreeRDP). Without one, a MyXterm tab opens instead.
    System,
}

fn is_system_vnc(c: &VncClient) -> bool {
    *c == VncClient::System
}

/// Which program opens VNC sessions left on "As in Settings" (PROTO-004). The system app stays the default while the
/// built-in tab is new; Settings offers Built-in only where the VNC engine is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum VncClient {
    /// The system's VNC app (Screen Sharing, TigerVNC, Remmina...).
    #[default]
    System,
    /// A MyXterm tab (the bundled VNC engine). Without the engine the system app opens instead.
    Builtin,
}

/// "Option as Meta" (S14.02): which Option (Alt) key sends ESC + key in a terminal instead of its composed character
/// (Option+B: ESC b, not ∫). Off by default: Option then types the layout's characters (@, €, [ on many layouts).
/// Left and Right are macOS only (the app can tell the sides apart there); elsewhere the setting is Off or Both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum OptionAsMeta {
    #[default]
    Off,
    Left,
    Right,
    Both,
}

/// "Paste with the mouse" (TERM-124): which mouse button pastes the clipboard into a terminal, as PuTTY's right
/// click and the X11 middle click do. Off by default on every OS; never active in PROD panes (UI_SPEC §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum MousePaste {
    #[default]
    Off,
    RightClick,
    MiddleClick,
    Both,
}

impl MousePaste {
    pub fn action(self, right: bool) -> MouseAction {
        if self.pastes_on(right) {
            MouseAction::Paste
        } else {
            MouseAction::Off
        }
    }

    /// Whether this choice pastes on a right click (`right`) or on a middle click (`!right`).
    pub fn pastes_on(self, right: bool) -> bool {
        match self {
            MousePaste::Off => false,
            MousePaste::RightClick => right,
            MousePaste::MiddleClick => !right,
            MousePaste::Both => true,
        }
    }
}

/// Action assigned to a terminal's middle or right mouse button (TERM-124).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum MouseAction {
    #[default]
    Off,
    Copy,
    Paste,
    PasteSelection,
    ContextMenu,
}

impl MouseAction {
    pub const ALL: [MouseAction; 5] = [
        MouseAction::Off,
        MouseAction::Copy,
        MouseAction::Paste,
        MouseAction::PasteSelection,
        MouseAction::ContextMenu,
    ];
}

/// Only fixed text editors can be selected. Never interpret a setting as a command.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileEditor {
    #[default]
    Builtin,
    System,
    VsCode,
    Cursor,
    Zed,
}

impl gpui::Global for FileEditor {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub terminal_font: String,
    #[serde(default = "default_toast_seconds")]
    pub toast_seconds: u8,
    #[serde(default = "default_toolbar_seconds")]
    pub toolbar_seconds: u8,
    #[serde(default)]
    pub theme: ThemeChoice,
    #[serde(default)]
    pub tray_left_click_menu: bool,
    #[serde(default)]
    pub language: crate::i18n::Language,
    /// The command bar is a layout row (pinned) or hidden until asked for (unpinned). Pinned on first run.
    #[serde(default = "yes")]
    pub command_bar_pinned: bool,
    /// Words beside the command bar's icons.
    #[serde(default = "yes")]
    pub command_bar_labels: bool,
    /// Words below the icons in the left navigation rail.
    #[serde(default = "yes")]
    pub navigation_labels: bool,
    /// Preferred session tree width in logical pixels. Follow the window until the first drag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_width: Option<u16>,
    /// Preferred comparison sidebar width in logical pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_sidebar_width: Option<u16>,
    /// Whether the session sidebar is shown.
    #[serde(default = "yes")]
    pub session_sidebar_open: bool,
    /// Ids of the sessions opened most recently, newest first (at most [`RECENT_MAX`]). Ids only, no secrets.
    #[serde(default)]
    pub recent: Vec<String>,
    /// SSH tabs open the Files dock by themselves once SFTP is up on their connection (MobaXterm behaviour). Devices
    /// without SFTP (switches, routers) keep it closed and quiet.
    #[serde(default = "yes")]
    pub files_auto_open: bool,
    #[serde(default)]
    pub default_editor: FileEditor,
    /// Ids of the saved sessions whose server had SFTP the last time it answered (at most
    /// `files_auto::SEEN_MAX`): their tabs open with the Files column already in place, so it never appears
    /// under a running program. Ids only, no host names, no secrets.
    #[serde(default)]
    pub files_seen: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub files_start_dirs: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub files_preferences: std::collections::BTreeMap<String, FilesPreferences>,
    /// Keyword highlighting of terminal output (TERM-015): errors, warnings, state changes, quiet timestamps.
    #[serde(default = "yes")]
    pub highlight_output: bool,
    /// The Rich profile (ENV_COLOUR_R1 §4.2): also addresses, interface names, URLs and generic success words.
    #[serde(default)]
    pub highlight_rich: bool,
    /// Session logging (TERM-014), the `logging` object.
    #[serde(default)]
    pub logging: LogSettings,
    /// Sessions-tree folders the user collapsed (paths). View state is per user and machine, never in
    /// the saved session tree (SESSION_TREE_R1 §1.1). `None` until the user first collapses or expands a folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collapsed_folders: Option<Vec<Vec<String>>>,
    /// "Lock arrangement" (SESSION_TREE_R1 §2.3): no drag, cut/paste, rename or delete in the Sessions tree.
    #[serde(default)]
    pub lock_arrangement: bool,
    /// "RDP client" (PROTO-003): MyXterm's own RDP tab (default) or the system's RDP app. A session's own "Open in"
    /// choice wins over this. The older `rdp_in_tab` switch (default off) is no longer read.
    #[serde(default)]
    pub rdp_client: RdpClient,
    /// "VNC client" (PROTO-004): the system's VNC app (default) or MyXterm's own VNC tab. A session's own "Open in"
    /// choice wins over this.
    #[serde(default, skip_serializing_if = "is_system_vnc")]
    pub vnc_client: VncClient,
    /// "Copy on select" (TERM-124, PuTTY style): text selected with the mouse in a terminal goes to the clipboard
    /// when the button is released. Off by default.
    #[serde(default)]
    pub copy_on_select: bool,
    /// Legacy combined mouse-paste preference (TERM-124).
    #[serde(default)]
    pub mouse_paste: MousePaste,
    /// Per-button actions. An unset button inherits the legacy mouse-paste preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mouse_middle_action: Option<MouseAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mouse_right_action: Option<MouseAction>,
    /// "Clipboard in RDP tabs" (docs/design/RDP_CLIPBOARD.md §6). Off: the clipboard channel isn't registered.
    #[serde(default = "yes")]
    pub rdp_clipboard: bool,
    #[serde(default)]
    pub show_more_session_types: bool,
    /// Workspaces (WS-001): reopen the tabs of the last run as cold tabs (nothing connects). Off by default; turning it
    /// off deletes `last-session.toml`.
    #[serde(default)]
    pub restore_last_session: bool,
    /// "Option as Meta" (macOS) / "Alt as Meta" (Windows, Linux) in terminals. Off by default.
    #[serde(default)]
    pub option_as_meta: OptionAsMeta,
    /// Restored and bulk-opened cold tabs that are eligible (no PROD, no startup command, saved sessions only) connect
    /// by themselves, a few at a time. Off by default; PROD never connects by itself.
    #[serde(default)]
    pub connect_restored: bool,
    /// "Open all" / "Open selected" (SESS-102) open cold tabs instead of connecting. Off by default.
    #[serde(default)]
    pub open_many_cold: bool,
}

impl Settings {
    pub fn mouse_action(&self, right: bool) -> MouseAction {
        let action = if right {
            self.mouse_right_action
        } else {
            self.mouse_middle_action
        };
        action.unwrap_or_else(|| self.mouse_paste.action(right))
    }
}

/// Session log format (see `jettyterm_sessionlog::Format`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LogFormat {
    #[default]
    Plain,
    Raw,
}

/// Per-line timestamps in plain logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LogStamps {
    #[default]
    Off,
    Local,
    Utc,
}

/// Rotation sizes offered in Settings, in MB (0 = never rotate).
pub const LOG_ROTATE_MB: [u32; 4] = [0, 10, 100, 1000];

/// Session logging preferences. Off by default; nothing here is a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogSettings {
    /// Every new terminal pane starts logging (Pane → Start or stop logging works either way).
    pub enabled: bool,
    /// Log folder; empty = `<data dir>/logs`. `~/` means the home folder.
    pub folder: String,
    pub template: String,
    pub format: LogFormat,
    pub timestamps: LogStamps,
    /// Start a new file after this many MB (0 = never).
    pub rotate_mb: u32,
    /// While logging is failed, nothing typed reaches the session until the user retries or stops logging.
    pub lock_input: bool,
    /// When the expanded file name exists: a new numbered file (default) or append (TERM-014, PuTTY parity).
    pub if_exists: jettyterm_sessions::LogIfExists,
    /// Plain logs: header and footer lines (session, host, start and end time). On by default, so a new-file log is
    /// framed like an appended one (BUG-050); always on for appended logs. Stored as `header_footer`: the old key
    /// `header` holds the old default (`false`, saved in every settings file) that nobody chose, so it is ignored.
    #[serde(rename = "header_footer")]
    pub header: bool,
    /// A saved session's own folder inside the log folder (`[session.log] folder`, relative). Never saved here.
    #[serde(skip)]
    pub sub_folder: Option<String>,
    /// Continue this file (a reconnect of an appending pane). Never saved here.
    #[serde(skip)]
    pub resume: Option<PathBuf>,
}

impl Default for LogSettings {
    fn default() -> Self {
        LogSettings {
            enabled: false,
            folder: String::new(),
            template: jettyterm_sessionlog::DEFAULT_TEMPLATE.to_string(),
            format: LogFormat::Plain,
            timestamps: LogStamps::Off,
            rotate_mb: 0,
            lock_input: false,
            if_exists: jettyterm_sessions::LogIfExists::New,
            header: true,
            sub_folder: None,
            resume: None,
        }
    }
}

/// Where logs go when the folder setting is empty: `<data dir>/logs`, or `data/logs` beside a portable executable.
pub fn default_log_folder() -> Option<PathBuf> {
    jettyterm_paths::logs_dir()
}

impl LogSettings {
    /// The log folder: [`LogSettings::base_root`], and inside it a saved session's own relative folder, if any.
    /// The home folder itself is never a log folder (a session file must not aim logs at `~`; review R1 M1).
    pub fn root(&self) -> Result<PathBuf, String> {
        let mut root = self.base_root()?;
        if let Some(sub) = &self.sub_folder {
            for piece in sub.split(['/', '\\']) {
                let p = jettyterm_sessionlog::sanitize_piece(
                    piece.trim(),
                    jettyterm_sessionlog::Os::CURRENT,
                );
                if !p.is_empty() && p != "." && p != ".." {
                    root.push(p);
                }
            }
        }
        if crate::platform::home_dir().is_some_and(|h| h == root) {
            return Err(
                "The log folder can't be the home folder itself: choose a folder inside it.".into(),
            );
        }
        Ok(root)
    }

    /// The folder the setting names (`~/` expanded; must be a full path) or the default under the data folder.
    pub fn base_root(&self) -> Result<PathBuf, String> {
        let f = self.folder.trim();
        if f.is_empty() {
            if jettyterm_paths::ensure_writable().is_err() {
                return Err(
                    "The portable data folder is read-only, so logs can't be written there: choose a log folder in Settings."
                        .into(),
                );
            }
            return default_log_folder()
                .ok_or_else(|| "No home folder: choose a log folder in Settings.".to_string());
        }
        let p = match f.strip_prefix("~/").or_else(|| f.strip_prefix("~\\")) {
            Some(rest) => crate::platform::home_dir()
                .ok_or_else(|| "No home folder to expand ~ in the log folder.".to_string())?
                .join(rest),
            None => PathBuf::from(f),
        };
        if !p.is_absolute() {
            return Err("The log folder must be a full path (or start with ~/).".into());
        }
        Ok(p)
    }

    /// The logger configuration for a pane (the input lock is the pane session's own).
    pub fn config(
        &self,
        input_lock: Option<jettyterm_terminal::InputLock>,
    ) -> Result<jettyterm_sessionlog::Config, String> {
        jettyterm_sessionlog::validate(&self.template).map_err(|e| {
            format!("Can't start logging: the file name template is invalid ({e}).")
        })?;
        Ok(jettyterm_sessionlog::Config {
            root: self
                .root()
                .map_err(|e| format!("Can't start logging: {e}"))?,
            template: self.template.clone(),
            format: match self.format {
                LogFormat::Plain => jettyterm_sessionlog::Format::Plain,
                LogFormat::Raw => jettyterm_sessionlog::Format::Raw,
            },
            timestamps: match self.timestamps {
                LogStamps::Off => jettyterm_sessionlog::Timestamps::Off,
                LogStamps::Local => jettyterm_sessionlog::Timestamps::Local,
                LogStamps::Utc => jettyterm_sessionlog::Timestamps::Utc,
            },
            rotate_bytes: (self.rotate_mb > 0).then(|| u64::from(self.rotate_mb) * 1_000_000),
            input_lock: if self.lock_input { input_lock } else { None },
            if_exists: match self.if_exists {
                jettyterm_sessions::LogIfExists::New => jettyterm_sessionlog::IfExists::New,
                jettyterm_sessions::LogIfExists::Append => jettyterm_sessionlog::IfExists::Append,
            },
            header: self.header,
            resume: self.resume.clone(),
        })
    }
}

/// Whether this run may write session logs: demo mode never does.
pub fn logging_allowed() -> Result<(), &'static str> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        Err("Demo mode never writes session logs.")
    } else {
        Ok(())
    }
}

/// How many recent sessions the Hosts page shows.
pub const RECENT_MAX: usize = 6;

/// `id` becomes the newest recent session (deduplicated, capped).
pub fn push_recent(list: &mut Vec<String>, id: &str) {
    list.retain(|x| x != id);
    list.insert(0, id.to_string());
    list.truncate(RECENT_MAX);
}

fn yes() -> bool {
    true
}

pub(crate) const TOAST_SECONDS_OPTIONS: [u8; 5] = [3, 5, 10, 30, 0];

pub(crate) const TOOLBAR_SECONDS_OPTIONS: [u8; 5] = [1, 3, 5, 10, 30];

pub(crate) const fn default_toolbar_seconds() -> u8 {
    5
}

const fn default_toast_seconds() -> u8 {
    5
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            terminal_font: String::new(),
            toast_seconds: default_toast_seconds(),
            toolbar_seconds: default_toolbar_seconds(),
            theme: ThemeChoice::default(),
            tray_left_click_menu: false,
            language: crate::i18n::Language::default(),
            command_bar_pinned: true,
            command_bar_labels: true,
            navigation_labels: true,
            sidebar_width: None,
            compare_sidebar_width: None,
            session_sidebar_open: true,
            files_auto_open: true,
            default_editor: FileEditor::default(),
            files_seen: Vec::new(),
            files_start_dirs: Default::default(),
            files_preferences: Default::default(),
            highlight_output: true,
            highlight_rich: false,
            recent: Vec::new(),
            logging: LogSettings::default(),
            collapsed_folders: None,
            lock_arrangement: false,
            rdp_client: RdpClient::Builtin,
            vnc_client: VncClient::System,
            copy_on_select: false,
            mouse_paste: MousePaste::Off,
            mouse_middle_action: None,
            mouse_right_action: None,
            rdp_clipboard: true,
            restore_last_session: false,
            show_more_session_types: false,
            option_as_meta: OptionAsMeta::Off,
            connect_restored: false,
            open_many_cold: false,
        }
    }
}

const KEY: &str = profile_db::SETTINGS_KEY;
type Table = Map<String, Value>;

fn path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None; // demo mode never persists preferences
    }
    jettyterm_sessions::data_dir().map(|d| d.join(profile_db::FILE_NAME))
}

/// Settings as this process last read or wrote them.
pub struct SettingsFile {
    path: PathBuf,
    /// Last stored record, including keys this build doesn't know, in case the record disappears.
    disk_table: Option<Table>,
    /// What this window's preferences were when last read or written. Unchanged keys keep their stored values.
    base: Table,
    /// An unreadable record blocks saves for the run.
    blocked: bool,
}

fn to_table(s: &Settings) -> io::Result<Table> {
    match serde_json::to_value(s).map_err(io::Error::other)? {
        Value::Object(table) => Ok(table),
        _ => Err(io::Error::other("Preferences must be a JSON object")),
    }
}

/// Every key of `disk` that this build can read, and the unreadable keys as `key` or `object.key`.
fn lenient(disk: &Table) -> (Settings, Vec<String>) {
    let mut good = Table::new();
    let mut bad = Vec::new();
    let decode = |t: Table| serde_json::from_value::<Settings>(Value::Object(t));
    for (k, v) in disk {
        let mut candidate = good.clone();
        candidate.insert(k.clone(), v.clone());
        if decode(candidate.clone()).is_ok() {
            good = candidate;
            continue;
        }
        // If this setting accepts an object (such as logging), keep each of its readable keys.
        candidate.insert(k.clone(), Value::Object(Table::new()));
        if let Some(sub) = v.as_object()
            && decode(candidate).is_ok()
        {
            let mut kept = Table::new();
            for (sk, sv) in sub {
                let mut t = kept.clone();
                t.insert(sk.clone(), sv.clone());
                let mut candidate = good.clone();
                candidate.insert(k.clone(), Value::Object(t.clone()));
                if decode(candidate).is_ok() {
                    kept = t;
                } else {
                    bad.push(format!("{k}.{sk}"));
                }
            }
            good.insert(k.clone(), Value::Object(kept));
        } else {
            bad.push(k.clone());
        }
    }
    (decode(good).unwrap_or_default(), bad)
}

/// Three-way merge of preference objects: theirs (stored now), with every key ours changed since `base` set to
/// ours. Objects merge key by key.
fn merge_tables(base: &Table, ours: &Table, theirs: &Table) -> Table {
    let mut out = theirs.clone();
    // Cleared here (an `Option` set back to `None` serializes as nothing): clear it there too, unless changed there.
    for (k, bv) in base {
        if !ours.contains_key(k) && theirs.get(k) == Some(bv) {
            out.remove(k);
        }
    }
    for (k, ov) in ours {
        let bv = base.get(k);
        if bv == Some(ov) {
            continue; // not changed here: the stored value stays
        }
        match (ov, bv, theirs.get(k)) {
            (Value::Object(o), Some(Value::Object(b)), Some(Value::Object(t))) => {
                out.insert(k.clone(), Value::Object(merge_tables(b, o, t)));
            }
            _ => {
                out.insert(k.clone(), ov.clone());
            }
        }
    }
    out
}

fn parse_table(bytes: &[u8]) -> io::Result<Table> {
    match serde_json::from_slice(bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
    {
        Value::Object(table) => Ok(table),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Preferences must be a JSON object",
        )),
    }
}

fn read_table(path: &Path) -> io::Result<Option<Table>> {
    profile_db::read(path, KEY)?
        .as_deref()
        .map(parse_table)
        .transpose()
}

/// "Some preferences couldn't be read…", naming session logging when one of its keys is among them.
fn unreadable_notice(name: &str, bad: &[String]) -> String {
    let logging = if bad
        .iter()
        .any(|k| k == "logging" || k.starts_with("logging."))
    {
        " Session logging settings are among them: check Settings → Logging."
    } else {
        ""
    };
    format!(
        "Some preferences in {name} couldn't be read and use their defaults here: {}. The database keeps them.{logging}",
        bad.join(", ")
    )
}

impl SettingsFile {
    /// Reads the preferences from the profile database and returns a banner notice if something went wrong.
    pub fn open(path: PathBuf) -> (SettingsFile, Settings, Option<String>) {
        let loaded = read_table(&path).and_then(|disk_table| {
            let (settings, bad) = disk_table.as_ref().map(lenient).unwrap_or_default();
            Ok((to_table(&settings)?, disk_table, settings, bad))
        });
        match loaded {
            Ok((base, disk_table, settings, bad)) => {
                let notice =
                    (!bad.is_empty()).then(|| unreadable_notice(&path.display().to_string(), &bad));
                (
                    SettingsFile {
                        path,
                        disk_table,
                        base,
                        blocked: false,
                    },
                    settings,
                    notice,
                )
            }
            Err(e) => {
                let notice = format!(
                    "Preferences couldn't be read ({}: {e}). JettyTerm started with defaults and won't save preferences in this run, so the stored data stays as it is. Session logging is off unless a session turns it on.",
                    path.display()
                );
                (
                    SettingsFile {
                        path,
                        disk_table: None,
                        base: Table::new(),
                        blocked: true,
                    },
                    Settings::default(),
                    Some(notice),
                )
            }
        }
    }

    /// Writes the workspace's changed keys. Language has its own explicit write path.
    pub fn save(&mut self, s: &Settings) -> io::Result<()> {
        let mut ours = to_table(s)?;
        if let Some(language) = self.base.get("language") {
            ours.insert("language".into(), language.clone());
        }
        self.save_table(ours, self.base.clone())
    }

    fn save_language(&mut self, language: crate::i18n::Language) -> io::Result<()> {
        if self.blocked {
            return Err(io::Error::other("The settings database is read-only"));
        }
        let mut base = self.base.clone();
        let value = serde_json::to_value(language).map_err(io::Error::other)?;
        let mut ours = base.clone();
        ours.insert("language".into(), value);
        // An explicit user selection wins even if another process edited the value.
        base.remove("language");
        self.save_table(ours, base)
    }

    fn save_table(&mut self, ours: Table, base: Table) -> io::Result<()> {
        if self.blocked {
            return Ok(()); // the lasting banner says why
        }
        let mut written = None;
        profile_db::update(&self.path, KEY, |on_disk| {
            let table = match on_disk {
                Some(bytes) => {
                    let theirs = parse_table(bytes).map_err(|e| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "Preferences in {} can't be read ({e}); the record was left as it is",
                                self.path.display()
                            ),
                        )
                    })?;
                    merge_tables(&base, &ours, &theirs)
                }
                // A previously stored record disappeared. Restore all local preferences, plus unknown keys.
                None => match &self.disk_table {
                    Some(previous) => {
                        let mut table = ours.clone();
                        for (k, v) in previous {
                            table.entry(k.clone()).or_insert_with(|| v.clone());
                        }
                        table
                    }
                    None => merge_tables(&base, &ours, &Table::new()),
                },
            };
            let bytes = serde_json::to_vec(&table).map_err(io::Error::other)?;
            written = Some(table);
            Ok::<_, io::Error>(bytes)
        })?;
        self.disk_table = written;
        self.base = ours;
        Ok(())
    }
}

static FILE: std::sync::Mutex<Option<SettingsFile>> = std::sync::Mutex::new(None);

/// Loads the preferences at start-up (once). The notice, if any, goes into a banner that stays until dismissed.
pub fn load() -> (Settings, Option<String>) {
    let Some(p) = path() else {
        return (Settings::default(), None);
    };
    let (f, s, notice) = SettingsFile::open(p);
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
    (s, notice)
}

/// The theme saved on disk (read only, for "follow system" re-checks). Defaults on any problem.
pub fn saved_theme() -> ThemeChoice {
    path()
        .and_then(|p| read_table(&p).ok().flatten())
        .map(|t| lenient(&t).0.theme)
        .unwrap_or_default()
}

/// Writes preferences to the profile database. A read-only portable folder saves nothing (the startup banner says so).
pub fn save(s: &Settings) -> io::Result<()> {
    if std::env::var_os("MYXTERM_DEMO").is_some() || jettyterm_paths::ensure_writable().is_err() {
        return Ok(());
    }
    let mut g = FILE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        let Some(p) = path() else { return Ok(()) };
        *g = Some(SettingsFile::open(p).0);
    }
    g.as_mut().map_or(Ok(()), |f| f.save(s))
}

/// Changes only the application-wide language, merging with other preferences on disk.
pub(crate) fn save_language(language: crate::i18n::Language) -> Result<(), String> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return Ok(());
    }
    jettyterm_paths::ensure_writable()?;
    let mut g = FILE.lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        let path = path().ok_or("No settings folder")?;
        *g = Some(SettingsFile::open(path).0);
    }
    g.as_mut()
        .expect("settings file initialized")
        .save_language(language)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_record(path: &Path, value: &[u8]) {
        profile_db::update(path, KEY, |_| Ok::<_, io::Error>(value.to_vec())).expect("write");
    }

    #[test]
    fn tray_left_click_defaults_to_show_and_survives_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(profile_db::FILE_NAME);
        write_record(&path, br#"{"theme":"dark"}"#);
        let (mut file, mut settings, _) = SettingsFile::open(path.clone());
        assert!(!settings.tray_left_click_menu);
        for menu in [true, false] {
            settings.tray_left_click_menu = menu;
            file.save(&settings).unwrap();
            assert_eq!(
                SettingsFile::open(path.clone()).1.tray_left_click_menu,
                menu
            );
        }
    }

    #[test]
    fn language_preference_defaults_and_merges_with_external_settings() {
        use crate::i18n::Language;

        let dir = tempfile::tempdir().expect("temp settings directory");
        let path = dir.path().join(profile_db::FILE_NAME);
        write_record(&path, br#"{"theme":"dark"}"#);
        let (mut file, mut settings, notice) = SettingsFile::open(path.clone());
        assert_eq!(settings.language, Language::SimplifiedChinese);
        assert!(notice.is_none());

        write_record(
            &path,
            br#"{"theme":"light","other_tool":7,"language":"zh-CN"}"#,
        );
        file.save_language(Language::English)
            .expect("explicit default overrides the stored language");
        assert_eq!(read_table(&path).unwrap().unwrap()["language"], "en-US");
        file.save_language(Language::SimplifiedChinese)
            .expect("save Chinese");
        settings.highlight_rich = true;
        file.save(&settings).expect("save stale workspace settings");

        let (_, settings, _) = SettingsFile::open(path.clone());
        assert_eq!(settings.language, Language::SimplifiedChinese);
        assert_eq!(settings.theme, ThemeChoice::Light);
        assert!(settings.highlight_rich);
        assert_eq!(read_table(&path).unwrap().unwrap()["other_tool"], 7);

        write_record(&path, br#"{"language":"unknown","theme":"light"}"#);
        let (_, settings, notice) = SettingsFile::open(path);
        assert_eq!(settings.language, Language::SimplifiedChinese);
        assert_eq!(settings.theme, ThemeChoice::Light);
        assert!(notice.expect("invalid value notice").contains("language"));
    }

    #[test]
    fn toolbar_seconds_default_and_round_trip() {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.toolbar_seconds, 5);
        settings.toolbar_seconds = 10;
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), settings);
    }

    #[test]
    fn theme_choice_round_trips_and_defaults_to_system() {
        let s: Settings = serde_json::from_str("{}").expect("empty");
        assert_eq!(s.theme, ThemeChoice::System);
        let s: Settings = serde_json::from_str(r#"{"theme":"high-contrast"}"#).expect("hc");
        assert_eq!(s.theme, ThemeChoice::HighContrast);
        let back = serde_json::to_string(&s).expect("ser");
        assert!(back.contains("high-contrast"));
    }

    /// Discussion #89: RDP opens in the built-in client by default; a file from before the setting (with or without
    /// the old experimental switch) reads as built-in, and the choice round-trips.
    #[test]
    fn vnc_client_defaults_to_the_system_app_and_round_trips() {
        assert_eq!(Settings::default().vnc_client, VncClient::System);
        let back = serde_json::to_string(&Settings::default()).expect("write");
        assert!(
            !back.contains("vnc_client"),
            "the default is not written: {back}"
        );
        let s: Settings = serde_json::from_str(r#"{"vnc_client":"builtin"}"#).expect("builtin");
        assert_eq!(s.vnc_client, VncClient::Builtin);
        let back = serde_json::to_string(&s).expect("write");
        assert_eq!(serde_json::from_str::<Settings>(&back).expect("read"), s);
    }

    #[test]
    fn rdp_client_defaults_to_built_in_and_round_trips() {
        assert_eq!(Settings::default().rdp_client, RdpClient::Builtin);
        let s: Settings = serde_json::from_str(r#"{"rdp_in_tab":false}"#).expect("old file");
        assert_eq!(s.rdp_client, RdpClient::Builtin);
        let s: Settings = serde_json::from_str(r#"{"rdp_client":"system"}"#).expect("system");
        assert_eq!(s.rdp_client, RdpClient::System);
        let back = serde_json::to_string(&s).expect("ser");
        assert_eq!(serde_json::from_str::<Settings>(&back).expect("read"), s);
        assert!(!back.contains("rdp_in_tab"));
    }

    #[test]
    fn copy_on_select_and_mouse_paste_are_off_by_default_and_round_trip() {
        let d = Settings::default();
        assert!(!d.copy_on_select);
        assert_eq!(d.mouse_paste, MousePaste::Off);
        let s: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("old file");
        assert!(!s.copy_on_select && s.mouse_paste == MousePaste::Off);
        let s: Settings =
            serde_json::from_str(r#"{"copy_on_select":true,"mouse_paste":"right-click"}"#)
                .expect("on");
        assert!(s.copy_on_select);
        assert_eq!(s.mouse_paste, MousePaste::RightClick);
        assert_eq!(s.mouse_action(false), MouseAction::Off);
        assert_eq!(s.mouse_action(true), MouseAction::Paste);
        let back = serde_json::to_string(&s).expect("ser");
        assert!(back.contains(r#""mouse_paste":"right-click""#), "{back}");
        // Which button pastes.
        assert!(!MousePaste::Off.pastes_on(true) && !MousePaste::Off.pastes_on(false));
        assert!(MousePaste::RightClick.pastes_on(true) && !MousePaste::RightClick.pastes_on(false));
        assert!(
            !MousePaste::MiddleClick.pastes_on(true) && MousePaste::MiddleClick.pastes_on(false)
        );
        assert!(MousePaste::Both.pastes_on(true) && MousePaste::Both.pastes_on(false));
    }

    #[test]
    fn mouse_button_actions_migrate_and_round_trip_independently() {
        let old: Settings = serde_json::from_str(r#"{"mouse_paste":"middle-click"}"#).unwrap();
        assert_eq!(old.mouse_action(false), MouseAction::Paste);
        assert_eq!(old.mouse_action(true), MouseAction::Off);

        let mut settings = Settings::default();
        settings.mouse_middle_action = Some(MouseAction::Copy);
        settings.mouse_right_action = Some(MouseAction::ContextMenu);
        let encoded = serde_json::to_string(&settings).unwrap();
        let loaded: Settings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(loaded.mouse_action(false), MouseAction::Copy);
        assert_eq!(loaded.mouse_action(true), MouseAction::ContextMenu);

        let dir = tempfile::tempdir().expect("temp settings directory");
        let path = dir.path().join(profile_db::FILE_NAME);
        let (mut file, _, _) = SettingsFile::open(path.clone());
        file.save(&settings).expect("save mouse actions");
        let (_, stored, _) = SettingsFile::open(path);
        assert_eq!(stored.mouse_action(false), MouseAction::Copy);
        assert_eq!(stored.mouse_action(true), MouseAction::ContextMenu);
    }

    #[test]
    fn recent_sessions_are_newest_first_unique_and_capped() {
        let mut r = Vec::new();
        for id in ["a", "b", "c", "a", "d", "e", "f", "g"] {
            push_recent(&mut r, id);
        }
        assert_eq!(r, ["g", "f", "e", "d", "a", "c"]);
        let s: Settings = serde_json::from_str("{}").expect("empty");
        assert!(s.recent.is_empty());
    }

    #[test]
    fn command_bar_is_pinned_with_labels_by_default_and_round_trips() {
        let s: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("old file");
        assert!(
            s.command_bar_pinned && s.command_bar_labels,
            "files from before the bar keep it visible"
        );
        assert_eq!(
            Settings::default(),
            serde_json::from_str("{}").expect("empty")
        );
        let off = Settings {
            command_bar_pinned: false,
            command_bar_labels: false,
            ..Settings::default()
        };
        let back: Settings =
            serde_json::from_str(&serde_json::to_string(&off).expect("ser")).expect("de");
        assert_eq!(back, off);
    }

    #[test]
    fn navigation_labels_default_on_and_round_trip() {
        let old: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("old settings");
        assert!(old.navigation_labels);
        let hidden = Settings {
            navigation_labels: false,
            ..Settings::default()
        };
        let back: Settings =
            serde_json::from_str(&serde_json::to_string(&hidden).expect("serialize"))
                .expect("deserialize");
        assert_eq!(back, hidden);
    }

    #[test]
    fn session_sidebar_visibility_defaults_open_and_round_trips() {
        let old: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("old settings");
        assert!(old.session_sidebar_open);
        assert_eq!(old.language, crate::i18n::Language::SimplifiedChinese);

        let hidden = Settings {
            session_sidebar_open: false,
            ..Settings::default()
        };
        let back: Settings =
            serde_json::from_str(&serde_json::to_string(&hidden).expect("serialize settings"))
                .expect("deserialize settings");
        assert_eq!(back, hidden);

        let dir = tempfile::tempdir().expect("temp settings directory");
        let path = dir.path().join(profile_db::FILE_NAME);
        let (mut file, _, _) = SettingsFile::open(path.clone());
        file.save(&hidden).expect("save hidden sidebar state");
        let (_, stored, _) = SettingsFile::open(path);
        assert!(!stored.session_sidebar_open);
    }

    #[test]
    fn comparison_sidebar_width_round_trips_separately_from_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(profile_db::FILE_NAME);
        write_record(&path, br#"{"sidebar_width":285}"#);
        let (mut file, mut settings, notice) = SettingsFile::open(path.clone());
        assert!(notice.is_none());
        assert_eq!(settings.compare_sidebar_width, None);

        settings.compare_sidebar_width = Some(380);
        file.save(&settings).unwrap();
        let (_, restored, notice) = SettingsFile::open(path);
        assert!(notice.is_none());
        assert_eq!(restored.compare_sidebar_width, Some(380));
        assert_eq!(restored.sidebar_width, Some(285));
    }

    #[test]
    fn collapsed_folders_are_absent_until_used_and_round_trip() {
        let old: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("old file");
        assert_eq!(old.collapsed_folders, None);
        assert!(
            !serde_json::to_string(&old)
                .expect("ser")
                .contains("collapsed")
        );
        let s = Settings {
            collapsed_folders: Some(vec![
                vec!["DC-East".into()],
                vec!["DC-East".into(), "Firewalls".into()],
            ]),
            ..Settings::default()
        };
        let back: Settings =
            serde_json::from_str(&serde_json::to_string(&s).expect("ser")).expect("de");
        assert_eq!(back, s);
    }

    #[test]
    fn file_editor_defaults_to_builtin_and_round_trips() {
        let old: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.default_editor, FileEditor::Builtin);
        let settings = Settings {
            default_editor: FileEditor::VsCode,
            ..old
        };
        let bytes = serde_json::to_vec(&settings).unwrap();
        assert_eq!(
            serde_json::from_slice::<Settings>(&bytes).unwrap(),
            settings
        );
        assert!(serde_json::from_str::<FileEditor>(r#""/tmp/command""#).is_err());
    }

    #[test]
    fn files_auto_open_is_on_by_default_and_round_trips() {
        let old: Settings = serde_json::from_str(r#"{"theme":"dark","command_bar_pinned":false}"#)
            .expect("old file");
        assert!(
            old.files_auto_open,
            "files from before the setting open Files automatically"
        );
        assert!(Settings::default().files_auto_open);
        let off = Settings {
            files_auto_open: false,
            ..Settings::default()
        };
        let text = serde_json::to_string(&off).expect("ser");
        assert!(text.contains(r#""files_auto_open":false"#), "{text}");
        let back: Settings = serde_json::from_str(&text).expect("de");
        assert_eq!(back, off);
    }

    #[test]
    fn logging_is_off_by_default_and_round_trips() {
        let old: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("old file");
        assert!(
            !old.logging.enabled,
            "files from before logging never start logging"
        );
        assert_eq!(old.logging, LogSettings::default());
        assert_eq!(old.logging.template, jettyterm_sessionlog::DEFAULT_TEMPLATE);
        let on = Settings {
            logging: LogSettings {
                enabled: true,
                folder: "~/MyXterm logs".into(),
                template: "{host}_{date}.log".into(),
                format: LogFormat::Raw,
                timestamps: LogStamps::Utc,
                rotate_mb: 100,
                lock_input: true,
                if_exists: jettyterm_sessions::LogIfExists::Append,
                header: true,
                ..LogSettings::default()
            },
            ..Settings::default()
        };
        let text = serde_json::to_string(&on).expect("ser");
        assert!(text.contains(r#""logging":{"#), "{text}");
        let back: Settings = serde_json::from_str(&text).expect("de");
        assert_eq!(back, on);
        // A partial table keeps the defaults for the rest.
        let partial: Settings =
            serde_json::from_str(r#"{"logging":{"enabled":true}}"#).expect("partial");
        assert!(partial.logging.enabled);
        assert_eq!(
            partial.logging.template,
            jettyterm_sessionlog::DEFAULT_TEMPLATE
        );
    }

    #[test]
    fn the_log_folder_is_a_full_path_and_the_config_follows_the_settings() {
        let mut l = LogSettings {
            folder: "relative/logs".into(),
            ..LogSettings::default()
        };
        assert!(l.root().is_err());
        if crate::platform::home_dir().is_some() {
            l.folder = "~/logs".into();
            assert!(l.root().expect("home").ends_with("logs"));
        }
        let abs = std::env::temp_dir().join("jettyterm-logs");
        l.folder = abs.to_string_lossy().into_owned();
        assert_eq!(l.root().expect("abs"), abs);
        let lock = jettyterm_terminal::InputLock::default();
        let c = l.config(Some(lock.clone())).expect("config");
        assert!(c.input_lock.is_none(), "lock only when asked for");
        assert_eq!(c.rotate_bytes, None);
        l.lock_input = true;
        l.rotate_mb = 10;
        l.format = LogFormat::Raw;
        let c = l.config(Some(lock)).expect("config");
        assert!(c.input_lock.is_some());
        assert_eq!(c.rotate_bytes, Some(10_000_000));
        assert_eq!(c.format, jettyterm_sessionlog::Format::Raw);
        l.template = "{nope}".into();
        assert!(
            l.config(None)
                .expect_err("bad template")
                .contains("template")
        );
    }

    /// Plain logs are framed by a header and a footer line in every "if the file exists" mode, not only when
    /// appending (QA S9.01: a "New file with a number" log had neither). Files saved by earlier versions stored the
    /// old default (`header = false`, never shown as a choice anyone made) under the old key; that value is not
    /// carried over. A choice saved under the new key is kept.
    #[test]
    fn plain_logs_have_header_and_footer_lines_in_every_mode() {
        let abs = std::env::temp_dir().join("jettyterm-logs");
        for if_exists in [
            jettyterm_sessions::LogIfExists::New,
            jettyterm_sessions::LogIfExists::Append,
        ] {
            let l = LogSettings {
                folder: abs.to_string_lossy().into_owned(),
                if_exists,
                ..LogSettings::default()
            };
            assert!(
                l.config(None).expect("config").writes_header(),
                "{if_exists:?}"
            );
        }
        let old: Settings = serde_json::from_str(r#"{"logging":{"enabled":true,"header":false}}"#)
            .expect("old file");
        assert!(old.logging.header, "the old default is not carried over");
        let off = Settings {
            logging: LogSettings {
                header: false,
                ..LogSettings::default()
            },
            ..Settings::default()
        };
        let text = serde_json::to_string(&off).expect("ser");
        let back: Settings = serde_json::from_str(&text).expect("de");
        assert!(!back.logging.header, "a choice made now is kept: {text}");
        // Raw logs stay byte-identical: no header there.
        let raw = LogSettings {
            folder: abs.to_string_lossy().into_owned(),
            format: LogFormat::Raw,
            ..LogSettings::default()
        };
        assert!(!raw.config(None).expect("config").writes_header());
    }

    /// A saved session's relative folder lands inside the log folder and can't climb out; the home folder itself is
    /// refused (SESSION_LOGGING_R1 M1).
    #[test]
    fn a_session_folder_stays_inside_the_log_folder() {
        let abs = std::env::temp_dir().join("jettyterm-logs");
        let mut l = LogSettings {
            folder: abs.to_string_lossy().into_owned(),
            sub_folder: Some("../../DC-East/./Core/..".into()),
            ..LogSettings::default()
        };
        assert_eq!(l.root().expect("root"), abs.join("DC-East").join("Core"));
        if let Some(h) = crate::platform::home_dir() {
            l.folder = h.to_string_lossy().into_owned();
            l.sub_folder = None;
            assert!(l.root().is_err(), "the home folder itself");
            l.sub_folder = Some("logs".into());
            assert_eq!(l.root().expect("inside home"), h.join("logs"));
        }
    }

    #[test]
    fn legacy_settings_files_are_ignored_and_left_untouched() {
        let dir = tempfile::tempdir().expect("temp settings directory");
        let path = dir.path().join(profile_db::FILE_NAME);
        let old_files = ["settings.toml", "settings.toml.bak"];
        for name in old_files {
            std::fs::write(dir.path().join(name), "theme = 'dark'").expect("legacy settings");
        }

        let (mut file, mut settings, notice) = SettingsFile::open(path.clone());
        assert_eq!(settings, Settings::default());
        assert!(notice.is_none());
        settings.theme = ThemeChoice::Light;
        file.save(&settings).expect("save");
        assert_eq!(SettingsFile::open(path).1.theme, ThemeChoice::Light);
        for name in old_files {
            assert_eq!(
                std::fs::read_to_string(dir.path().join(name)).expect("legacy settings"),
                "theme = 'dark'"
            );
        }
    }

    /// F-SEC-2: an invalid settings record blocks saves and remains in place.
    #[test]
    fn a_damaged_record_is_kept_and_reported_never_overwritten() {
        use crate::i18n::Language;

        let dir = tempfile::tempdir().expect("temp settings directory");
        let path = dir.path().join(profile_db::FILE_NAME);
        for damaged in [b"{".as_slice(), b"null", b"[]"] {
            write_record(&path, damaged);
            let (mut file, mut settings, notice) = SettingsFile::open(path.clone());
            assert_eq!(settings, Settings::default());
            let notice = notice.expect("a banner");
            assert!(
                notice.contains("couldn't be read") && notice.contains("logging"),
                "{notice}"
            );

            settings.theme = ThemeChoice::Light;
            file.save(&settings).expect("blocked save");
            assert!(file.save_language(Language::SimplifiedChinese).is_err());
            assert_eq!(
                profile_db::read(&path, KEY).unwrap().as_deref(),
                Some(damaged)
            );
        }
    }

    #[test]
    fn damage_after_open_aborts_the_update_and_keeps_the_pending_change() {
        let dir = tempfile::tempdir().expect("temp settings directory");
        let path = dir.path().join(profile_db::FILE_NAME);
        let (mut file, mut settings, _) = SettingsFile::open(path.clone());
        settings.theme = ThemeChoice::Dark;
        write_record(&path, b"not JSON");
        assert_eq!(
            file.save(&settings).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(profile_db::read(&path, KEY).unwrap().unwrap(), b"not JSON");

        write_record(&path, br#"{"logging":{"enabled":true}}"#);
        file.save(&settings).expect("retry after repair");
        let (_, disk, _) = SettingsFile::open(path);
        assert_eq!(disk.theme, ThemeChoice::Dark);
        assert!(disk.logging.enabled);
    }

    /// Group B R1 H2: a record that went away meanwhile is rewritten whole.
    #[test]
    fn a_missing_record_is_restored_with_local_preferences_and_unknown_keys() {
        let dir = tempfile::tempdir().expect("temp settings directory");
        let path = dir.path().join(profile_db::FILE_NAME);
        write_record(&path, br#"{"logging":{"enabled":true},"future-key":3}"#);
        let (mut file, mut settings, _) = SettingsFile::open(path.clone());
        std::fs::remove_file(&path).expect("remove database");
        settings.highlight_rich = true;
        file.save(&settings)
            .expect("save after the record went away");
        let (_, again, _) = SettingsFile::open(path.clone());
        assert!(again.logging.enabled && again.highlight_rich);
        assert_eq!(read_table(&path).unwrap().unwrap()["future-key"], 3);
    }

    /// An unreadable value costs that key only. The database keeps the original value.
    #[test]
    fn an_unreadable_value_costs_only_that_key() {
        let dir = tempfile::tempdir().expect("temp settings directory");
        let path = dir.path().join(profile_db::FILE_NAME);
        write_record(
            &path,
            br#"{"theme":{},"files_auto_open":null,"future-key":3,"logging":{"enabled":true,"format":"xml","rotate_mb":10}}"#,
        );
        let (mut file, mut settings, notice) = SettingsFile::open(path.clone());
        let notice = notice.expect("a notice");
        assert!(
            notice.contains("theme")
                && notice.contains("files_auto_open")
                && notice.contains("logging.format"),
            "{notice}"
        );
        assert!(settings.logging.enabled, "logging stays on");
        assert_eq!(settings.logging.rotate_mb, 10);
        assert_eq!(settings.theme, ThemeChoice::System);
        assert!(settings.files_auto_open);
        settings.files_auto_open = false;
        file.save(&settings).expect("save");

        let stored = read_table(&path).unwrap().unwrap();
        assert!(stored["theme"].is_object());
        assert_eq!(stored["future-key"], 3);
        assert_eq!(stored["logging"]["format"], "xml");
        assert_eq!(stored["files_auto_open"], false);
    }

    /// F-SEC-1: two windows changing different preferences keep both; the same one: the last change wins.
    #[test]
    fn two_windows_keep_each_others_changes() {
        let dir = tempfile::tempdir().expect("temp settings directory");
        let p = dir.path().join(profile_db::FILE_NAME);
        let (mut a, mut sa, _) = SettingsFile::open(p.clone());
        a.save(&sa).expect("first save");
        let (mut b, mut sb, _) = SettingsFile::open(p.clone());
        sa.logging.enabled = true;
        sa.logging.rotate_mb = 100;
        sb.theme = ThemeChoice::Dark;
        let start = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                a.save(&sa).expect("a turns logging on");
            });
            start.wait();
            b.save(&sb).expect("b changes the theme");
        });
        let (_, disk, notice) = SettingsFile::open(p.clone());
        assert!(notice.is_none());
        assert!(disk.logging.enabled, "b's save turned a's logging off");
        assert_eq!(disk.logging.rotate_mb, 100);
        assert_eq!(disk.theme, ThemeChoice::Dark);
        // b changes another logging key: a's keys in the same table stay.
        sb.logging.lock_input = true;
        sb.theme = ThemeChoice::Light;
        sa.theme = ThemeChoice::HighContrast;
        a.save(&sa).expect("a changes the theme");
        b.save(&sb).expect("b");
        let (_, disk, _) = SettingsFile::open(p);
        assert!(disk.logging.enabled && disk.logging.lock_input);
        assert_eq!(disk.logging.rotate_mb, 100);
        assert_eq!(disk.theme, ThemeChoice::Light);
    }
}
