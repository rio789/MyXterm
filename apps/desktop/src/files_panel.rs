//! Files panel (SFTP) shares the SSH tab's sign-in and stays bound to its host.
//! The toolbar sits above the breadcrumbs and never follows a nested SSH session silently.
//!
//! The connection, its transfer queue and its conflict questions live in [`FileConn`] (shared with a Commander tab
//! on the same SSH tab, FTP_COMMANDER_R1 M2); the list is the shared [`FileList`] (M3).
//!
//! Performance: the list is virtualized (`uniform_list`); sorting and filtering run only when a listing, the sort or the
//! hidden-files toggle changes; nothing animates or polls, so an idle panel costs nothing. All SFTP work runs on the
//! engine's own thread (`jettyterm-files`); the UI thread only receives events. Focus moves only on a user action.

mod context_menu;
mod editors;
pub(crate) mod text_search;
use crate::assets::icon;
use crate::connect::SshTarget;
use crate::file_conn::{ConflictCard, Conn, ConnEvent, FileConn, Outcome};
use crate::file_list::{
    Columns, FileList, ListHost, MONO_CHAR_PX, Side, UI_CHAR_PX, crumbs, display_name, fit_crumbs,
    human_size, middle_ellipsis, modified_label, now_secs, path_ellipsis, perms_label, tail_cols,
};
use crate::i18n::{Language, language, text as tr};
use crate::theme::{self, c, color, size};
use crate::workspace::{keycap, plate};
use gpui::{
    AnyView, App, Bounds, ClipboardItem, ContentMask, Context, Entity, ExternalPaths, FocusHandle,
    FontWeight, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent, PathPromptOptions,
    SharedString, Subscription, Task, TextAlign, TextRun, Window, canvas, div, fill, point,
    prelude::*, px, relative,
};
use jettyterm_files::{ConflictChoice, FileEntry, Mode, Op, join_remote, parent_remote};
use jettyterm_terminal::{WorkingDir, same_host};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use unicode_width::UnicodeWidthStr;

const HEADER_H: f32 = 36.0;
const BAR_H: f32 = 28.0;
const FOOTER_H: f32 = 24.0;
/// The dock's default width until the first layout measures it.
const DEFAULT_W: f32 = 340.0;

/// Files-list shortcuts per platform (macOS ⌘; Windows/Linux Ctrl, and Alt+arrows for folder moves like Explorer).
/// Matched against [`combo`]; the lead switches these to `platform::key` at merge.
pub(crate) mod keys {
    const MAC: bool = cfg!(target_os = "macos");
    pub const PARENT: &str = if MAC { "cmd-up" } else { "alt-up" };
    pub const OPEN: &str = if MAC { "cmd-down" } else { "alt-down" };
    pub const REFRESH: &str = if MAC { "cmd-r" } else { "ctrl-r" };
    pub const EDIT_PATH: &str = if MAC { "cmd-l" } else { "ctrl-l" };
    pub const NEW_FOLDER: &str = if MAC { "cmd-shift-n" } else { "ctrl-shift-n" };
    pub const TOGGLE_HIDDEN: &str = if MAC { "cmd-shift-." } else { "ctrl-shift-." };
    pub const PERMISSIONS: &str = if MAC { "cmd-i" } else { "ctrl-i" };
    pub const DELETE: &str = if MAC { "cmd-backspace" } else { "delete" };
    pub const SELECT_ALL: &str = if MAC { "cmd-a" } else { "ctrl-a" };
    /// Clipboard keys inside a text field (BUG-057). Off macOS also the app's Ctrl+Shift chords and the
    /// Ctrl/Shift+Insert, Shift+Delete conventions.
    pub const FIELD_COPY: &[&str] = if MAC {
        &["cmd-c"]
    } else {
        &["ctrl-c", "ctrl-shift-c", "ctrl-insert"]
    };
    pub const FIELD_CUT: &[&str] = if MAC {
        &["cmd-x"]
    } else {
        &["ctrl-x", "shift-delete"]
    };
    pub const FIELD_PASTE: &[&str] = if MAC {
        &["cmd-v"]
    } else {
        &["ctrl-v", "ctrl-shift-v", "shift-insert"]
    };
    pub const REFRESH_CAPS: &[&str] = if MAC { &["⌘", "R"] } else { &["Ctrl", "R"] };
    pub const PARENT_CAPS: &[&str] = if MAC {
        &["⌘", "↑"]
    } else {
        &["Alt", "↑"]
    };
    pub const EDIT_PATH_CAPS: &[&str] = if MAC { &["⌘", "L"] } else { &["Ctrl", "L"] };
    pub const NEW_FOLDER_CAPS: &[&str] = if MAC {
        &["⇧", "⌘", "N"]
    } else {
        &["Ctrl", "Shift", "N"]
    };
    pub const TOGGLE_HIDDEN_CAPS: &[&str] = if MAC {
        &["⇧", "⌘", "."]
    } else {
        &["Ctrl", "Shift", "."]
    };
    /// Word-wise caret moves and deletes in text fields: ⌥ on macOS, Ctrl elsewhere.
    pub fn word(m: &gpui::Modifiers) -> bool {
        if MAC { m.alt } else { m.control }
    }
    /// Line-wise (to start / end) caret moves and deletes: ⌘ on macOS only.
    pub fn line(m: &gpui::Modifiers) -> bool {
        MAC && m.platform
    }
}

/// A keystroke as `ctrl-alt-shift-cmd-key` (only the modifiers that are down), for matching [`keys`].
pub(crate) fn combo(k: &gpui::Keystroke) -> String {
    let m = &k.modifiers;
    // ⇧. arrives as ">" on some layouts: fold it back so one binding string matches.
    let (key, shift) = match k.key.as_str() {
        ">" => (".", true),
        other => (other, m.shift),
    };
    let mut s = String::with_capacity(24);
    for (on, name) in [
        (m.control, "ctrl-"),
        (m.alt, "alt-"),
        (m.platform, "cmd-"),
        (shift, "shift-"),
    ] {
        if on {
            s.push_str(name);
        }
    }
    // Canonical order used by the constants: cmd/ctrl/alt first, then shift.
    s.push_str(key);
    s
}

/// What the in-flight listing request was for, so its answer is handled right.
#[derive(Debug, Clone, PartialEq)]
enum Pending {
    Browse,
    /// Same folder again: keep the selection.
    Refresh,
    /// A symlink was opened: a folder is entered, a file is downloaded.
    OpenLink,
}

/// The editing state of a [`Field`]: text, caret, and "everything selected" (Select All), the only selection it has.
/// Kept apart from the focus handle so the keys can be tested without a window.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct LineEdit {
    pub(crate) text: String,
    pub(crate) caret: usize,
    /// The whole text is selected (Select All): typing or pasting replaces it, Backspace/Delete clear it, Copy and Cut
    /// take it, a caret move ends it.
    all: bool,
}

/// A minimal single-line text field (path bar, new-folder name, rename): caret, editing keys, Select All, clipboard.
/// Every key it uses stops at the field, so the list or panel around it never acts on it (BUG-057).
pub(crate) struct Field {
    pub(crate) edit: LineEdit,
    pub(crate) focus: FocusHandle,
}

impl std::ops::Deref for Field {
    type Target = LineEdit;
    fn deref(&self) -> &LineEdit {
        &self.edit
    }
}

impl std::ops::DerefMut for Field {
    fn deref_mut(&mut self) -> &mut LineEdit {
        &mut self.edit
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum FieldKey {
    Edited,
    Submit,
    Cancel,
    Ignored,
}

/// A clipboard key in a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clip {
    Copy,
    Cut,
    Paste,
}

/// The clipboard command of a keystroke in a field ([`combo`] form), if any.
pub(crate) fn clip_for(combo: &str) -> Option<Clip> {
    if keys::FIELD_COPY.contains(&combo) {
        Some(Clip::Copy)
    } else if keys::FIELD_CUT.contains(&combo) {
        Some(Clip::Cut)
    } else if keys::FIELD_PASTE.contains(&combo) {
        Some(Clip::Paste)
    } else {
        None
    }
}

impl LineEdit {
    pub(crate) fn new(text: String) -> LineEdit {
        let caret = text.len();
        LineEdit {
            text,
            caret,
            all: false,
        }
    }

    /// Replaces the text (caret at the end, nothing selected).
    pub(crate) fn set_text(&mut self, text: String) {
        *self = LineEdit::new(text);
    }

    /// Everything is selected (and there is something to select).
    pub(crate) fn all_selected(&self) -> bool {
        self.all && !self.text.is_empty()
    }

    fn prev(&self) -> usize {
        self.text[..self.caret]
            .chars()
            .next_back()
            .map_or(0, |ch| self.caret - ch.len_utf8())
    }

    fn next(&self) -> usize {
        self.text[self.caret..]
            .chars()
            .next()
            .map_or(self.text.len(), |ch| self.caret + ch.len_utf8())
    }

    /// Start of the previous word (path separators, spaces and punctuation end a word).
    fn prev_word(&self) -> usize {
        let sep = |ch: char| !ch.is_alphanumeric();
        let before = &self.text[..self.caret];
        let trimmed = before.trim_end_matches(sep);
        trimmed
            .char_indices()
            .rev()
            .find(|&(_, ch)| sep(ch))
            .map_or(0, |(i, ch)| i + ch.len_utf8())
    }

    /// End of the next word.
    fn next_word(&self) -> usize {
        let sep = |ch: char| !ch.is_alphanumeric();
        let after = &self.text[self.caret..];
        let skipped = after.len() - after.trim_start_matches(sep).len();
        after[skipped..]
            .char_indices()
            .find(|&(_, ch)| sep(ch))
            .map_or(self.text.len(), |(i, _)| self.caret + skipped + i)
    }

    /// Drops a selected text (Select All) before an edit replaces it. True if something was selected.
    fn take_all(&mut self) -> bool {
        let had = self.all_selected();
        if had {
            self.text.clear();
            self.caret = 0;
        }
        self.all = false;
        had
    }

    /// Inserts at the caret, replacing everything if it is selected. Control characters are dropped.
    pub(crate) fn insert(&mut self, s: &str) {
        self.take_all();
        let clean: String = s.chars().filter(|ch| !ch.is_control()).collect();
        self.text.insert_str(self.caret, &clean);
        self.caret += clean.len();
    }

    /// Copy (`cut` false) or Cut: the selected text, if any. A field without a selection copies nothing.
    pub(crate) fn take_selection(&mut self, cut: bool) -> Option<String> {
        if !self.all_selected() {
            return None;
        }
        let text = self.text.clone();
        if cut {
            self.take_all();
        }
        Some(text)
    }

    /// One keystroke (clipboard keys excluded: [`Field::edit_key`] handles those with the clipboard).
    pub(crate) fn key(&mut self, k: &gpui::Keystroke) -> FieldKey {
        let m = &k.modifiers;
        if combo(k) == keys::SELECT_ALL {
            self.all = true;
            self.caret = self.text.len();
            return FieldKey::Edited;
        }
        let selected = self.all_selected();
        match k.key.as_str() {
            "enter" => return FieldKey::Submit,
            "escape" => return FieldKey::Cancel,
            // A caret move ends the selection at its start or end, like every text field.
            "left" | "home" | "up" if selected => self.caret = 0,
            "right" | "end" | "down" if selected => self.caret = self.text.len(),
            "backspace" | "delete" if selected => {
                self.take_all();
            }
            "left" if keys::line(m) => self.caret = 0,
            "right" if keys::line(m) => self.caret = self.text.len(),
            "left" if keys::word(m) => self.caret = self.prev_word(),
            "right" if keys::word(m) => self.caret = self.next_word(),
            "left" => self.caret = self.prev(),
            "right" => self.caret = self.next(),
            "home" | "up" => self.caret = 0,
            "end" | "down" => self.caret = self.text.len(),
            "backspace" if keys::line(m) => {
                self.text.replace_range(..self.caret, "");
                self.caret = 0;
            }
            "backspace" if keys::word(m) => {
                let p = self.prev_word();
                self.text.replace_range(p..self.caret, "");
                self.caret = p;
            }
            "backspace" => {
                let p = self.prev();
                self.text.replace_range(p..self.caret, "");
                self.caret = p;
            }
            "delete" => {
                let n = self.next();
                self.text.replace_range(self.caret..n, "");
            }
            _ if !m.platform && !m.control => match k.key_char.as_deref() {
                Some(ch) if !ch.chars().any(char::is_control) => self.insert(ch),
                _ => return FieldKey::Ignored,
            },
            _ => return FieldKey::Ignored,
        }
        self.all = false;
        FieldKey::Edited
    }

    /// The visible text when the whole field is selected.
    fn selection_display(&self, cols: usize) -> String {
        let cols = cols.max(4);
        if self.text.width() < cols {
            self.text.clone()
        } else {
            format!("…{}", tail_cols(&self.text, cols - 2))
        }
    }
}

impl Field {
    pub(crate) fn new(text: String, focus: FocusHandle) -> Field {
        Field {
            edit: LineEdit::new(text),
            focus,
        }
    }

    /// Editing keys without the clipboard (see [`Field::edit_key`]).
    pub(crate) fn key(&mut self, ev: &KeyDownEvent) -> FieldKey {
        self.edit.key(&ev.keystroke)
    }

    /// Every editing key of the field, clipboard included: Copy/Cut/Paste here, the rest through [`LineEdit::key`].
    /// Callers stop the event unless this returns [`FieldKey::Ignored`], so the panel never sees these keys.
    pub(crate) fn edit_key(&mut self, ev: &KeyDownEvent, cx: &mut App) -> FieldKey {
        match clip_for(&combo(&ev.keystroke)) {
            Some(Clip::Paste) => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    self.insert(text.lines().next().unwrap_or_default());
                }
                FieldKey::Edited
            }
            Some(op) => {
                if let Some(text) = self.take_selection(op == Clip::Cut) {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                FieldKey::Edited
            }
            None => self.key(ev),
        }
    }

    /// The field's text element: highlighted while everything is selected.
    pub(crate) fn text_element(&self, focused: bool, cols: usize) -> gpui::AnyElement {
        if !focused {
            return self.text.clone().into_any_element();
        }
        if self.all_selected() {
            return div()
                .bg(c(color::SELECTED))
                .child(self.selection_display(cols))
                .into_any_element();
        }
        // Remote names can contain line breaks. Keep the display on one line and preserve byte offsets.
        let text = SharedString::from(self.text.replace(['\r', '\n'], " "));
        let caret = self.caret;
        // Shape the original text as one line, then paint the caret over it without advancing the text.
        canvas(
            move |_, window, _| {
                let style = window.text_style();
                let font_size = style.font_size.to_pixels(window.rem_size());
                let run = TextRun {
                    len: text.len(),
                    font: style.font(),
                    color: style.color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window
                    .text_system()
                    .shape_line(text, font_size, &[run], None);
                (line, window.line_height(), font_size, style.color)
            },
            move |bounds, (line, line_height, font_size, color), window, cx| {
                let caret_width = px(1.);
                let caret_x = line.x_for_index(caret);
                let visible_x = caret_x.min((bounds.size.width - caret_width).max(px(0.)));
                let origin = point(
                    bounds.left() + visible_x - caret_x,
                    bounds.top() + (bounds.size.height - line_height) / 2.,
                );
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let _ = line.paint(origin, line_height, TextAlign::Left, None, window, cx);
                    window.paint_quad(fill(
                        Bounds::new(
                            point(
                                bounds.left() + visible_x,
                                bounds.top() + (bounds.size.height - font_size) / 2.,
                            ),
                            gpui::size(caret_width, font_size),
                        ),
                        color,
                    ));
                });
            },
        )
        .flex_1()
        .min_w_0()
        .h_full()
        .into_any_element()
    }
}

pub struct FilesPanel {
    /// The connection this panel shows (shared with a Commander on the same tab).
    fc: Entity<FileConn>,
    /// Mirrors of the connection's state, refreshed on [`ConnEvent::State`].
    conn: Conn,
    ever_ready: bool,
    home: String,
    label: String,
    environment: Option<String>,
    list: FileList,
    generation: u64,
    loading: bool,
    pending: Pending,
    requested: String,
    /// A failed listing: (path, message). The previous listing stays in the list.
    error: Option<(String, String)>,
    /// A non-blocking message (a failed new folder, "this is a file"), dismissable.
    notice: Option<String>,
    reselect: Option<String>,
    list_focus: FocusHandle,
    path_field: Option<Field>,
    popup: Option<context_menu::Popup>,
    comparison_baseline: Entity<ComparisonBaseline>,
    text_search: Option<text_search::FolderSearch>,
    edits: std::collections::HashMap<String, context_menu::EditCopy>,
    creating_file: bool,
    start_dir: Option<String>,
    new_folder: Option<Field>,
    /// SCP mode (SFTP-002): the typed path on the device (a file to download, or the folder to upload into).
    scp_field: Option<Field>,
    /// Names of the bound host: the session's host and what `hostname` prints there (OSC 7 matching, SFTP-003).
    bound_hosts: Vec<String>,
    /// The host as the session names it (alias, name or IP).
    target_host: String,
    /// Follow the terminal's folder (OSC 7) while the terminal is on the bound host. Off by default.
    follow: bool,
    /// The pane's last OSC 7 report, or what the server's `/proc` said (see [`Self::probe_soon`]).
    term_cwd: Option<WorkingDir>,
    /// The shell sends OSC 7: its reports are used and the server is never asked.
    osc7_seen: bool,
    /// The server answered "can't tell" (not Linux, no `/proc`, `sudo -i` …): shown while following.
    probe_unknown: bool,
    /// "Go to terminal folder" was pressed before the server answered: go there when it does.
    goto_pending: bool,
    /// The debounced probe after Enter (dropping it cancels it).
    transfer_tick: Option<Task<()>>,
    probe_task: Option<Task<()>>,
    /// Inline rename (F2): the entry being renamed and the field.
    rename: Option<(String, Field)>,
    /// Delete confirmation for the selected entry.
    confirm_delete: Option<DeleteConfirm>,
    /// Permissions dialog for the selected entry.
    chmod: Option<Chmod>,
    /// chmod waiting for confirmation (old → new mode).
    confirm_chmod: Option<ChmodConfirm>,
    /// Keyboard state of the card that owns the keyboard (conflict, delete, chmod).
    nav: CardNav,
    width: Rc<Cell<f32>>,
    _subs: Vec<Subscription>,
}

/// A confirmed delete is scoped to the entry and folder shown by this card.
#[derive(Debug, Clone, PartialEq)]
struct DeleteConfirm {
    name: String,
    is_dir: bool,
    generation: u64,
    dir: String,
    quick: bool,
}

/// "Change permissions of … from 644 to 755?" (design review R1 B3: chmod is confirmed like delete).
#[derive(Debug, Clone, PartialEq)]
struct ChmodConfirm {
    name: String,
    old: u32,
    new: u32,
}

/// A button on a confirmation or conflict card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardAction {
    Skip,
    Rename,
    NewerOnly,
    Overwrite,
    Delete,
    ChmodApply,
    Cancel,
    /// Commander: copy / move to the other panel (FTP_COMMANDER_R1 Q4).
    Copy,
    Move,
    /// Commander, local panel: move to the OS trash; `Delete` there is permanent (no trash on that volume).
    Trash,
}

impl CardAction {
    /// Replaces or removes something: on PROD it needs a second, deliberate press. Copy is listed too, because a
    /// copy onto PROD writes there (the Commander decides per card whether PROD is involved).
    pub(crate) fn destructive(self) -> bool {
        matches!(
            self,
            CardAction::Overwrite
                | CardAction::Delete
                | CardAction::ChmodApply
                | CardAction::Copy
                | CardAction::Move
                | CardAction::Trash
        )
    }
}

/// Which card currently owns the keyboard (one at a time: a pending delete or chmod first, then the oldest conflict).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CardId {
    Conflict(u64),
    FolderMerge(u64),
    Delete(u64),
    Chmod,
}

/// The card's buttons in Tab order; the first is the safe one (Escape presses it too).
fn card_actions(id: CardId) -> &'static [CardAction] {
    match id {
        CardId::Conflict(_) => CONFLICT_ACTIONS,
        CardId::FolderMerge(_) => MERGE_ACTIONS,
        CardId::Delete(_) => &[CardAction::Cancel, CardAction::Delete],
        CardId::Chmod => &[CardAction::Cancel, CardAction::ChmodApply],
    }
}

/// Esc pressed in the Files list: the card on screen (if any) gets its safe first button: Skip, Cancel (S8.05).
fn list_escape(top: Option<CardId>) -> Option<CardAction> {
    top.map(|id| card_actions(id)[0])
}

/// A conflict card's buttons in Tab order (the dock and the Commander show the same card).
pub(crate) const MERGE_ACTIONS: &[CardAction] = &[CardAction::Skip, CardAction::Overwrite];
pub(crate) const CONFLICT_ACTIONS: &[CardAction] = &[
    CardAction::Skip,
    CardAction::Rename,
    CardAction::NewerOnly,
    CardAction::Overwrite,
];

/// The answer a conflict card button gives.
pub(crate) fn conflict_choice(a: CardAction) -> ConflictChoice {
    match a {
        CardAction::Rename => ConflictChoice::Rename,
        CardAction::NewerOnly => ConflictChoice::NewerOnly,
        CardAction::Overwrite => ConflictChoice::Overwrite,
        _ => ConflictChoice::Skip,
    }
}

/// The safe default is selected so Enter never destroys anything; on PROD nothing is selected (no Enter default).
pub(crate) fn default_selection(prod: bool) -> Option<usize> {
    (!prod).then_some(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavKey {
    Move(isize),
    Press,
    Cancel,
    ToggleAll,
    Ignored,
}

/// Keys on a focused card: Tab / Shift-Tab / arrows move between buttons, Enter or Space press the selected one,
/// Escape takes the safe way out, A toggles "apply to all".
pub(crate) fn nav_key(key: &str, shift: bool) -> NavKey {
    match key {
        "tab" if shift => NavKey::Move(-1),
        "tab" | "right" | "down" => NavKey::Move(1),
        "left" | "up" => NavKey::Move(-1),
        "enter" | "space" => NavKey::Press,
        "escape" => NavKey::Cancel,
        "a" => NavKey::ToggleAll,
        _ => NavKey::Ignored,
    }
}

/// The key hint under a card. The keys work only while the keyboard is on the card or the Files list (a card never
/// takes it from the terminal), so otherwise the hint says how to get them (S8.05).
pub(crate) fn card_hint_text(prod: bool, keys_here: bool) -> &'static str {
    match (keys_here, prod) {
        (false, _) => {
            "Click the card (or the file list) to answer from the keyboard; Esc is the safe choice."
        }
        (true, true) => {
            "Tab to choose, Enter or Space to press; destructive buttons need a second press on PROD. Esc is the safe choice."
        }
        (true, false) => {
            "Tab or arrows to choose, Enter or Space to press, Esc is the safe choice."
        }
    }
}

/// Moves a selection over `n` buttons, wrapping; from "nothing selected" forward lands on the first, back on the last.
pub(crate) fn move_selection(selected: Option<usize>, delta: isize, n: usize) -> Option<usize> {
    if n == 0 {
        return None;
    }
    let n = n as isize;
    let next = match selected {
        Some(i) => (i as isize + delta).rem_euclid(n),
        None if delta > 0 => 0,
        None => n - 1,
    };
    Some(next as usize)
}

/// What pressing `action` does: on PROD a destructive button arms first and acts on the second press (B3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PressOutcome {
    Arm,
    Execute,
}

pub(crate) fn press_outcome(
    action: CardAction,
    prod: bool,
    armed: Option<CardAction>,
) -> PressOutcome {
    if action.destructive() && prod && armed != Some(action) {
        PressOutcome::Arm
    } else {
        PressOutcome::Execute
    }
}

/// Keyboard state of the card that owns the keyboard.
struct CardNav {
    id: Option<CardId>,
    selected: Option<usize>,
    armed: Option<CardAction>,
    focus: FocusHandle,
    /// Move focus into the card at the next render, but only if the panel already has it (never steal focus).
    want_focus: bool,
    /// At the last render the keyboard was on the card or the Files list, so Esc / Enter reach the card (its key
    /// hint says so only then; otherwise it says to click the card).
    keys_here: bool,
}

/// The permissions dialog: the bits as checkboxes plus an octal field, kept in sync.
struct Chmod {
    name: String,
    /// The mode when the dialog opened (shown as "old → new" in the confirmation).
    old: u32,
    mode: u32,
    field: Field,
}

/// A saved remote file, bound to the connection from which it was selected.
#[derive(Clone)]
pub struct ComparisonFile {
    pub(crate) connection: gpui::WeakEntity<FileConn>,
    pub(crate) path: String,
    pub(crate) host: String,
    pub(crate) environment: Option<String>,
}

impl ComparisonFile {
    pub(crate) fn live_connection(&self, cx: &App) -> Option<Entity<FileConn>> {
        let connection = self.connection.upgrade()?;
        let fc = connection.read(cx);
        (fc.conn == Conn::Ready && fc.files().is_some()).then_some(connection)
    }

    pub(crate) fn label(&self) -> String {
        format!(
            "{} · {}",
            display_name(&self.host),
            display_name(&self.path)
        )
    }
}

/// The baseline is shared by the Files panels in one workspace.
#[derive(Default)]
pub(crate) struct ComparisonBaseline(
    Option<ComparisonFile>,
    Option<crate::folder_compare::FolderRoot>,
);

/// What the Files panel asks the workspace to do.
pub enum FilesEvent {
    StartDirectory(String),
    Follow(bool),
    ShowHidden(bool),
    /// [`FilesPanel::sftp`] changed (the dock follows it: files_auto).
    SftpChanged,
    /// Open a built-in editor on this panel's connection, independent of subsequent navigation.
    OpenEditor {
        dir: String,
        name: String,
    },
    CompareFolders([crate::folder_compare::FolderRoot; 2]),
    CompareFiles {
        files: [ComparisonFile; 2],
    },
    OpenSearchHit {
        dir: String,
        name: String,
        line: usize,
    },
    /// "Open in Commander" was pressed in the dock header.
    OpenCommander,
}

impl gpui::EventEmitter<FilesEvent> for FilesPanel {}

/// Whether the terminal's reported folder can be used by this panel.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TermFolder<'a> {
    Unknown,
    /// On the bound host.
    Here(&'a str),
    /// The shell says it's on another host (nested ssh, su to a container …): never followed.
    Elsewhere(&'a str),
}

/// How long after Enter the server is asked where the terminal is (the command, `cd` included, runs first; a burst of
/// Enter presses makes one question).
const PROBE_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

/// What OSC 7 reports are matched against once the server said its own name: that name, plus the address the user
/// connected to if it is an IP literal (a typed alias is dropped: it may be a short name a nested host also has).
fn bound_after_hostname(target_host: &str, hostname: String) -> Vec<String> {
    let mut v = vec![hostname];
    if target_host.parse::<std::net::IpAddr>().is_ok() && !v.contains(&target_host.to_string()) {
        v.push(target_host.to_string());
    }
    v
}

fn term_folder<'a>(cwd: Option<&'a WorkingDir>, bound: &[String]) -> TermFolder<'a> {
    let Some(wd) = cwd else {
        return TermFolder::Unknown;
    };
    let bound: Vec<&str> = bound.iter().map(String::as_str).collect();
    if same_host(&wd.host, &bound) {
        TermFolder::Here(&wd.path)
    } else {
        TermFolder::Elsewhere(&wd.host)
    }
}

/// `0o755` → `"755"`; a typed octal string → mode bits (at most 4 digits, `0o7777`).
fn parse_octal(s: &str) -> Option<u32> {
    let s = s.trim();
    if s.is_empty() || s.len() > 4 {
        return None;
    }
    u32::from_str_radix(s, 8).ok().filter(|m| *m <= 0o7777)
}

impl ListHost for FilesPanel {
    fn row_context(
        &mut self,
        row: usize,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        if self.list.entry_at(row).is_some() {
            self.show_popup(Some(row), ev, window, cx);
        }
    }

    fn file_list(&self, _: Side) -> &FileList {
        &self.list
    }

    fn file_list_mut(&mut self, _: Side) -> &mut FileList {
        &mut self.list
    }

    fn row_name_editor(
        &self,
        _: Side,
        name: &str,
        columns: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (from, field) = self.rename.as_ref()?;
        if from != name {
            return None;
        }
        let focused = field.focus.is_focused(window);
        let editor = Self::field_row("files-rename", field, focused, columns.saturating_sub(2))
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|p, _, window, cx| {
                    if let Some((_, field)) = &p.rename {
                        window.focus(&field.focus, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down_out(cx.listener(|p, _, window, cx| {
                if let Some((_, field)) = p.rename.take() {
                    if field.focus.is_focused(window) {
                        window.focus(&p.list_focus, cx);
                    }
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::rename_key))
            .on_action(cx.listener(|p, _: &crate::Paste, _, cx| {
                if let (Some((_, field)), Some(text)) = (
                    p.rename.as_mut(),
                    cx.read_from_clipboard().and_then(|i| i.text()),
                ) {
                    field.insert(text.lines().next().unwrap_or_default());
                    cx.notify();
                }
            }));
        Some(editor.into_any_element())
    }

    fn row_pressed(
        &mut self,
        _: Side,
        vi: usize,
        click_count: usize,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.list_focus, cx);
        self.path_field = None;
        if modifiers.platform || modifiers.control {
            if let Some(name) = self.list.entry_at(vi).map(|entry| entry.name.clone()) {
                if self.list.marked.is_empty()
                    && let Some(previous) = self.list.selected_entry().filter(|e| e.name != name)
                {
                    self.list.marked.insert(previous.name.clone());
                }
                if !self.list.marked.remove(&name) {
                    self.list.marked.insert(name);
                }
            }
        } else {
            self.list.marked.clear();
        }
        self.list.selected = Some(vi);
        if click_count >= 2 && !(modifiers.platform || modifiers.control) {
            self.open(vi, cx);
        }
        cx.notify();
    }

    fn external_drop(
        &mut self,
        _: Side,
        dir_name: String,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if let Some(dir) = join_remote(&self.list.path, &dir_name) {
            self.upload_paths(paths, dir, cx);
            cx.notify();
        }
    }

    fn accepts_external(&self, _: Side) -> bool {
        self.conn == Conn::Ready
    }
}

impl FilesPanel {
    /// A panel showing `fc`, the connection of the SSH pane `target` (created by the workspace and shared with any
    /// Commander on the same tab).
    pub fn new(
        fc: Entity<FileConn>,
        target: &SshTarget,
        start_dir: Option<String>,
        prefs: crate::app_settings::FilesPreferences,
        cwd: Option<WorkingDir>,
        cx: &mut Context<Self>,
    ) -> FilesPanel {
        let subs = vec![
            cx.subscribe(&fc, |p: &mut FilesPanel, _, ev: &ConnEvent, cx| {
                p.on_conn(ev, cx)
            }),
            cx.observe(&fc, |_, _, cx| cx.notify()),
        ];
        let (label, remote_host) = {
            let f = fc.read(cx);
            (f.label.clone(), f.remote_host.clone())
        };
        let mut list = FileList::new();
        list.show_hidden = prefs.show_hidden;
        let mut panel = FilesPanel {
            fc,
            conn: Conn::Starting,
            ever_ready: false,
            home: String::new(),
            label,
            environment: None,
            list,
            generation: 0,
            loading: false,
            pending: Pending::Browse,
            requested: String::new(),
            error: None,
            notice: None,
            reselect: None,
            list_focus: cx.focus_handle(),
            path_field: None,
            popup: None,
            comparison_baseline: cx.new(|_| ComparisonBaseline::default()),
            text_search: None,
            edits: Default::default(),
            creating_file: false,
            start_dir,
            new_folder: None,
            scp_field: None,
            bound_hosts: vec![target.host.clone()],
            target_host: target.host.clone(),
            follow: prefs.follow,
            osc7_seen: cwd.is_some(),
            term_cwd: cwd,
            probe_unknown: false,
            goto_pending: false,
            transfer_tick: None,
            probe_task: None,
            rename: None,
            confirm_delete: None,
            chmod: None,
            confirm_chmod: None,
            nav: CardNav {
                id: None,
                selected: None,
                armed: None,
                focus: cx.focus_handle(),
                want_focus: false,
                keys_here: false,
            },
            width: Rc::new(Cell::new(DEFAULT_W)),
            _subs: subs,
        };
        if let Some(name) = remote_host {
            panel.bound_hosts = bound_after_hostname(&panel.target_host, name);
        }
        panel.sync_state(cx);
        panel
    }

    /// Re-reads the connection's state; a connection that just became ready lists its start folder.
    fn sync_state(&mut self, cx: &mut Context<Self>) {
        let before = self.sftp();
        let (conn, home, ever_ready, environment) = {
            let f = self.fc.read(cx);
            (
                f.conn.clone(),
                f.home.clone(),
                f.ever_ready,
                f.environment.clone(),
            )
        };
        let was_ready = self.conn == Conn::Ready;
        self.conn = conn;
        self.popup = None;
        self.home = home;
        if self.conn != Conn::Ready {
            if self
                .comparison_baseline
                .read(cx)
                .0
                .as_ref()
                .is_some_and(|base| base.connection.entity_id() == self.fc.entity_id())
            {
                self.set_comparison_baseline(None, cx);
            }
            if self
                .comparison_baseline
                .read(cx)
                .1
                .as_ref()
                .is_some_and(|base| base.from_connection(&self.fc))
            {
                self.set_folder_baseline(None, cx);
            }
            self.interrupt_text_search();
            self.interrupt_edits(cx);
        }
        self.ever_ready = ever_ready;
        self.environment = environment;
        match &self.conn {
            Conn::Ready if !was_ready => {
                self.loading = false;
                let start = match term_folder(self.term_cwd.as_ref(), &self.bound_hosts) {
                    TermFolder::Here(p) if self.follow => p.to_string(),
                    _ if self.list.path.is_empty() => {
                        self.start_dir.clone().unwrap_or_else(|| self.home.clone())
                    }
                    _ => self.list.path.clone(), // reconnected: stay where the user was
                };
                self.navigate(start, Pending::Browse, cx);
                if self.follow {
                    self.probe_now(cx);
                }
            }
            Conn::Ready => {}
            Conn::Starting | Conn::Waiting => self.loading = false,
            _ => {
                self.loading = false;
                self.path_field = None;
                self.new_folder = None;
                self.rename = None;
                self.confirm_delete = None;
                self.chmod = None;
            }
        }
        if matches!(self.conn, Conn::Scp(_)) && self.scp_field.is_none() {
            self.scp_field = Some(Field::new(String::new(), cx.focus_handle()));
        }
        if self.sftp() != before {
            cx.emit(FilesEvent::SftpChanged);
        }
    }

    /// Restarts the connection after a disconnect (shared: a Commander on the same tab reconnects too).
    fn reconnect(&mut self, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| c.connect(cx));
    }

    /// This panel's SFTP for the dock rule (files_auto). Once SFTP was up, any later state counts as `Lost`, so a
    /// disconnect or a Reconnect never makes the dock vanish under the user.
    pub fn sftp(&self) -> crate::files_auto::Sftp {
        use crate::files_auto::Sftp;
        match &self.conn {
            Conn::Ready => Sftp::Up,
            _ if self.ever_ready => Sftp::Lost,
            Conn::Starting | Conn::Waiting => Sftp::Pending,
            // SCP mode is for when the user opens Files on a network device: the dock never opens by itself for it.
            Conn::NoSftp(_) | Conn::Scp(_) => Sftp::Missing,
            Conn::Unavailable(_) | Conn::Unsupported(_) => Sftp::Failed,
        }
    }

    fn on_conn(&mut self, e: &ConnEvent, cx: &mut Context<Self>) {
        match e.clone() {
            ConnEvent::State => self.sync_state(cx),
            ConnEvent::RemoteHost(name) => {
                self.bound_hosts = bound_after_hostname(&self.target_host, name);
                // A report that didn't match the session's host name may match the server's own name.
                if self.follow {
                    self.go_to_terminal_folder(cx);
                }
            }
            ConnEvent::TermFolder(t) => self.on_term_folder(t, cx),
            ConnEvent::Counted { .. } => {}
            ConnEvent::Listing {
                generation,
                path,
                entries,
            } if generation == self.generation => {
                self.popup = None;
                let changed_dir = path != self.list.path;
                if changed_dir {
                    self.new_folder = None;
                    self.rename = None;
                    self.confirm_delete = None;
                    self.chmod = None;
                }
                self.loading = false;
                self.error = None;
                let select = self.reselect.take();
                self.list.set_listing(path, entries, select);
                if self
                    .rename
                    .as_ref()
                    .is_some_and(|(name, _)| self.list.position_of(name).is_none())
                {
                    self.rename = None;
                }
            }
            ConnEvent::Error {
                generation,
                message,
            } if generation == self.generation => {
                self.loading = false;
                self.reselect = None;
                self.rename = None;
                if self.list.path.is_empty()
                    && self.start_dir.as_ref() == Some(&self.requested)
                    && self.requested != self.home
                {
                    self.notice = Some(message);
                    self.navigate(self.home.clone(), Pending::Browse, cx);
                } else {
                    self.error = Some((self.requested.clone(), message));
                }
            }
            ConnEvent::NotADirectory {
                generation,
                path,
                size,
            } if generation == self.generation => {
                self.loading = false;
                if self.pending == Pending::OpenLink {
                    let name = path.rsplit('/').next().unwrap_or_default().to_string();
                    self.start_download(path, name, size, cx);
                } else {
                    self.notice = Some(format!("{path} is a file, not a folder"));
                }
            }
            ConnEvent::OperationFailed {
                generation,
                message,
            } if generation == self.generation => self.notice = Some(message),
            // Stale responses after fast navigation, and answers to the other view, are ignored (REG-004).
            ConnEvent::Listing { .. }
            | ConnEvent::Error { .. }
            | ConnEvent::NotADirectory { .. }
            | ConnEvent::OperationFailed { .. } => {}
            ConnEvent::TransferEnded(ended) => {
                self.edit_transfer_ended(&ended, cx);
                if ended.upload && ended.ok && ended.last_into_dir {
                    self.refresh_after_save(&ended.dir, cx);
                }
            }
        }
        cx.notify();
    }

    fn navigate(&mut self, path: String, pending: Pending, cx: &mut Context<Self>) {
        if self.conn != Conn::Ready {
            return;
        }
        let generation = self.fc.update(cx, |c, _| {
            let g = c.generation();
            c.list(path.clone(), g).then_some(g)
        });
        let Some(generation) = generation else { return };
        self.generation = generation;
        self.loading = true;
        self.notice = None;
        self.pending = pending;
        self.requested = path;
    }

    pub(crate) fn share_comparison_baseline(
        &mut self,
        baseline: Entity<ComparisonBaseline>,
        cx: &mut Context<Self>,
    ) {
        self._subs
            .push(cx.observe(&baseline, |_, _, cx| cx.notify()));
        self.comparison_baseline = baseline;
    }

    fn set_comparison_baseline(&mut self, file: Option<ComparisonFile>, cx: &mut Context<Self>) {
        self.comparison_baseline.update(cx, |baseline, cx| {
            baseline.0 = file;
            cx.notify();
        });
    }

    fn set_folder_baseline(
        &mut self,
        root: Option<crate::folder_compare::FolderRoot>,
        cx: &mut Context<Self>,
    ) {
        self.comparison_baseline.update(cx, |baseline, cx| {
            baseline.1 = root;
            cx.notify();
        });
    }

    pub(crate) fn comparison_file(&self, path: String) -> ComparisonFile {
        ComparisonFile {
            connection: self.fc.downgrade(),
            path,
            host: self.label.clone(),
            environment: self.environment.clone(),
        }
    }

    pub(crate) fn host_label(&self) -> &str {
        &self.label
    }

    pub(crate) fn environment(&self) -> Option<&str> {
        self.environment.as_deref()
    }

    pub(crate) fn connection(&self) -> &Entity<FileConn> {
        &self.fc
    }

    /// Resolve the live SFTP handle for each request, including after reconnect. SCP cannot edit.
    pub(crate) fn editor_files<'a>(&'a self, cx: &'a App) -> Option<&'a jettyterm_files::Files> {
        let fc = self.connection().read(cx);
        if fc.conn != Conn::Ready {
            return None;
        }
        fc.files()
    }

    /// Never redirect an in-progress browse when a background editor finishes saving.
    pub(crate) fn refresh_after_save(&mut self, dir: &str, cx: &mut Context<Self>) {
        if self.conn == Conn::Ready && !self.loading && self.list.path == dir {
            self.navigate(dir.to_owned(), Pending::Refresh, cx);
            cx.notify();
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let path = if self.list.path.is_empty() {
            self.home.clone()
        } else {
            self.list.path.clone()
        };
        self.navigate(path, Pending::Refresh, cx);
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        if self.list.path.is_empty() || self.list.path == "/" {
            return;
        }
        // Select the folder we came from, like every file manager.
        self.reselect = self.list.path.rsplit('/').next().map(str::to_string);
        self.navigate(parent_remote(&self.list.path), Pending::Browse, cx);
    }

    fn open(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.list.is_parent_row(i) {
            // `..`: the same as the Up button and Backspace.
            self.go_up(cx);
            return;
        }
        let Some(e) = self.list.entry_at(i).cloned() else {
            return;
        };
        let Some(full) = join_remote(&self.list.path, &e.name) else {
            return;
        };
        if e.is_dir {
            self.navigate(full, Pending::Browse, cx);
        } else if e.is_symlink {
            self.navigate(full, Pending::OpenLink, cx);
        } else {
            self.start_download(full, e.name, e.size, cx);
        }
    }

    fn download_entry(&self) -> Option<&FileEntry> {
        if self.conn != Conn::Ready
            || self.loading
            || self.error.is_some()
            || self.list.path.is_empty()
        {
            return None;
        }
        self.list.selected_entry()
    }

    fn download_selected(&mut self, cx: &mut Context<Self>) {
        let Some(e) = self.download_entry().cloned() else {
            return;
        };
        if let Some(full) = join_remote(&self.list.path, &e.name) {
            if e.is_symlink {
                self.navigate(full, Pending::OpenLink, cx);
            } else {
                self.start_download(full, e.name, if e.is_dir { 0 } else { e.size }, cx);
            }
        }
    }

    fn start_download(&mut self, remote: String, name: String, size: u64, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| {
            c.download(vec![(remote, name, size)], downloads_dir(), Mode::Copy, cx)
        });
    }

    fn upload_paths(&mut self, paths: Vec<PathBuf>, remote_dir: String, cx: &mut Context<Self>) {
        if !matches!(self.conn, Conn::Ready | Conn::Scp(_))
            || remote_dir.is_empty()
            || paths.is_empty()
        {
            return;
        }
        // One drop or one dialog = one batch: "apply to all" covers exactly these files.
        self.fc
            .update(cx, |c, cx| c.upload(paths, remote_dir, Mode::Copy, cx));
    }

    /// Answers the conflict card for `id` (the question disappears from every view of this connection).
    fn resolve_conflict(&mut self, id: u64, choice: ConflictChoice, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| c.resolve(id, choice, cx));
    }

    fn is_prod(&self) -> bool {
        self.environment
            .as_deref()
            .is_some_and(jettyterm_sessions::is_prod_env)
    }

    #[cfg(test)]
    pub(crate) fn test_upload_conflict(&mut self, directory: bool, cx: &mut Context<Self>) {
        self.fc.update(cx, |conn, cx| {
            conn.transfers.conflicts.push(ConflictCard {
                edit: false,
                directory,
                id: 42,
                name: "example.txt".into(),
                target: "/root/example.txt".into(),
                upload: true,
                local: (10, None),
                remote: (20, None),
                folder: None,
            });
            cx.notify();
        });
        cx.notify();
    }

    /// The card that owns the keyboard: a pending delete or chmod first, then the oldest conflict.
    fn top_card(&self, cx: &App) -> Option<CardId> {
        if let Some(d) = &self.confirm_delete {
            return Some(CardId::Delete(d.generation));
        }
        if self.confirm_chmod.is_some() {
            return Some(CardId::Chmod);
        }
        if self.new_folder.is_some() {
            return None;
        }
        self.fc.read(cx).transfers.conflicts.first().map(|c| {
            if c.directory || c.edit {
                CardId::FolderMerge(c.id)
            } else {
                CardId::Conflict(c.id)
            }
        })
    }

    /// Called at render: a new card gets the safe default (none on PROD) and, if the panel has focus, the focus.
    fn sync_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let top = self.top_card(cx);
        if self.nav.id != top {
            let had_card_focus = self.nav.focus.is_focused(window);
            self.nav.id = top;
            self.nav.selected = default_selection(self.is_prod());
            self.nav.armed = None;
            self.nav.want_focus = top.is_some();
            if top.is_none() && had_card_focus {
                window.focus(&self.list_focus, cx);
            }
        }
        if self.nav.want_focus {
            self.nav.want_focus = false;
            // Modal conflicts must capture keys even when a transfer finishes in the background.
            let panel_has_focus = self.list_focus.is_focused(window)
                || self
                    .chmod
                    .as_ref()
                    .is_some_and(|c| c.field.focus.is_focused(window))
                || self.nav.focus.is_focused(window);
            if panel_has_focus || matches!(top, Some(CardId::Conflict(_) | CardId::FolderMerge(_)))
            {
                window.focus(&self.nav.focus, cx);
            }
        }
        self.nav.keys_here = self.nav.id.is_some()
            && (self.nav.focus.is_focused(window) || self.list_focus.is_focused(window));
    }

    fn card_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.id else { return };
        let actions = card_actions(id);
        let k = &ev.keystroke;
        match nav_key(k.key.as_str(), k.modifiers.shift) {
            NavKey::Ignored => return,
            NavKey::Move(d) => {
                self.nav.selected = move_selection(self.nav.selected, d, actions.len());
                self.nav.armed = None;
            }
            NavKey::Press => {
                if let Some(&action) = self.nav.selected.and_then(|i| actions.get(i)) {
                    self.press(action, window, cx);
                }
            }
            NavKey::Cancel => self.press(actions[0], window, cx),
            NavKey::ToggleAll => {
                if matches!(id, CardId::Conflict(_)) {
                    self.fc.update(cx, |c, cx| c.toggle_apply_all(cx));
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Presses a card button (click or keyboard). Destructive ones on PROD arm first (B3).
    fn press(&mut self, action: CardAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.nav.id else { return };
        if press_outcome(action, self.is_prod(), self.nav.armed) == PressOutcome::Arm {
            self.nav.armed = Some(action);
            self.nav.selected = card_actions(id).iter().position(|&a| a == action);
            return;
        }
        let refocus = self.nav.focus.is_focused(window);
        match (id, action) {
            (CardId::Conflict(cid) | CardId::FolderMerge(cid), a) => {
                self.resolve_conflict(cid, conflict_choice(a), cx)
            }
            (CardId::Delete(_), CardAction::Delete) => self.delete_confirmed(cx),
            (CardId::Delete(_), _) => self.confirm_delete = None,
            (CardId::Chmod, CardAction::ChmodApply) => {
                if let Some(c) = self.confirm_chmod.take() {
                    self.reselect = Some(c.name.clone());
                    self.operate(
                        Op::Chmod {
                            name: c.name,
                            mode: c.new,
                        },
                        cx,
                    );
                }
            }
            (CardId::Chmod, _) => self.confirm_chmod = None,
        }
        self.nav.armed = None;
        if refocus {
            window.focus(&self.list_focus, cx);
        }
    }

    // ---- Follow the terminal folder (SFTP-003) ----

    /// The pane's shell reported a folder (OSC 7). Followed only when "Follow terminal folder" is on and the report
    /// names the bound host; otherwise it is only remembered (and a different host is shown, never followed).
    pub fn set_terminal_cwd(&mut self, wd: WorkingDir, cx: &mut Context<Self>) {
        // From now on the shell's own reports are the source: no more asking the server.
        self.osc7_seen = true;
        self.probe_unknown = false;
        self.probe_task = None;
        if self.term_cwd.as_ref() == Some(&wd) {
            return;
        }
        self.term_cwd = Some(wd);
        if self.follow {
            self.go_to_terminal_folder(cx);
        }
        cx.notify();
    }

    fn go_to_terminal_folder(&mut self, cx: &mut Context<Self>) {
        if let TermFolder::Here(p) = term_folder(self.term_cwd.as_ref(), &self.bound_hosts)
            && p != self.list.path
            && self.conn == Conn::Ready
        {
            let p = p.to_string();
            self.navigate(p, Pending::Browse, cx);
        }
    }

    #[cfg(test)]
    pub(crate) fn test_preferences(&self) -> (bool, bool) {
        (self.follow, self.list.show_hidden)
    }

    fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.list.toggle_hidden();
        cx.emit(FilesEvent::ShowHidden(self.list.show_hidden));
    }

    fn toggle_follow(&mut self, cx: &mut Context<Self>) {
        self.follow = !self.follow;
        cx.emit(FilesEvent::Follow(self.follow));
        if self.follow {
            self.go_to_terminal_folder(cx);
            self.probe_now(cx);
        } else {
            self.probe_task = None;
            self.probe_unknown = false;
        }
    }

    /// The user pressed Enter in this pane. A shell without OSC 7 (most servers, network appliances) never says where
    /// it is, so while following, the server is asked once the command had a moment to run.
    pub fn terminal_submitted(&mut self, cx: &mut Context<Self>) {
        if self.follow && !self.osc7_seen {
            self.probe_soon(cx);
        }
    }

    /// Asks the server after [`PROBE_DELAY`]; a newer Enter restarts the wait (one question per burst of commands).
    fn probe_soon(&mut self, cx: &mut Context<Self>) {
        self.probe_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PROBE_DELAY).await;
            let _ = this.update(cx, |p, cx| p.probe_now(cx));
        }));
    }

    /// Asks the server where the terminal is (its `/proc`, through the terminal's own connection; nothing is typed
    /// into the terminal). Only when the shell sends no OSC 7.
    fn probe_now(&mut self, cx: &mut Context<Self>) {
        self.probe_task = None;
        if self.osc7_seen || self.conn != Conn::Ready {
            return;
        }
        self.fc.update(cx, |c, _| c.probe_terminal_folder());
    }

    fn on_term_folder(&mut self, t: jettyterm_files::TermFolder, cx: &mut Context<Self>) {
        if self.osc7_seen {
            return;
        }
        let goto = std::mem::take(&mut self.goto_pending);
        match t {
            jettyterm_files::TermFolder::Here(path) => {
                self.probe_unknown = false;
                // The answer comes from the bound host's own /proc over the bound connection: it is on this host.
                let host = self.bound_hosts.first().cloned().unwrap_or_default();
                self.term_cwd = Some(WorkingDir { host, path });
                if self.follow || goto {
                    self.go_to_terminal_folder(cx);
                }
            }
            jettyterm_files::TermFolder::Elsewhere(program) => {
                self.probe_unknown = false;
                self.term_cwd = Some(WorkingDir {
                    host: format!("via {program}"),
                    path: "/".into(),
                });
            }
            jettyterm_files::TermFolder::Unknown => self.probe_unknown = true,
        }
        cx.notify();
    }

    /// "Go to terminal folder": the last known folder, or (no OSC 7) ask the server first and go when it answers.
    fn go_to_terminal_click(&mut self, cx: &mut Context<Self>) {
        if self.osc7_seen {
            self.go_to_terminal_folder(cx);
        } else {
            self.goto_pending = true;
            self.probe_now(cx);
        }
    }

    // ---- File operations (SFTP-004) ----

    fn operate(&mut self, op: Op, cx: &mut Context<Self>) {
        if self.conn != Conn::Ready {
            return;
        }
        let path = self.list.path.clone();
        let generation = self.fc.update(cx, |c, _| {
            let g = c.generation();
            c.operate(path, op, g);
            g
        });
        self.generation = generation;
        self.loading = true;
        self.notice = None;
        self.pending = Pending::Refresh;
        self.requested = self.list.path.clone();
    }

    fn begin_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.conn != Conn::Ready || self.loading {
            return;
        }
        let Some(row) = self.list.selected else {
            return;
        };
        let Some(name) = self.list.entry_at(row).map(|e| e.name.clone()) else {
            return;
        };
        self.list.select(row);
        let mut field = Field::new(name.clone(), cx.focus_handle());
        // Select the stem like every file manager: the caret goes before the extension.
        if let Some((stem, _)) = name.rsplit_once('.')
            && !stem.is_empty()
        {
            field.caret = stem.len();
        }
        window.focus(&field.focus, cx);
        self.rename = Some((name, field));
        cx.notify();
    }

    fn rename_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((from, field)) = self.rename.as_mut() else {
            return;
        };
        match field.edit_key(ev, cx) {
            FieldKey::Ignored => return,
            FieldKey::Edited => {}
            FieldKey::Cancel => {
                self.rename = None;
                window.focus(&self.list_focus, cx);
            }
            FieldKey::Submit => {
                let to = field.text.trim().to_string();
                let from = from.clone();
                if to.is_empty() || to == from {
                    self.rename = None;
                    window.focus(&self.list_focus, cx);
                } else if join_remote(&self.list.path, &to).is_none() {
                    self.notice = Some(format!("“{to}” isn't a valid name (no “/”, “.” or “..”)"));
                } else {
                    self.reselect = Some(to.clone());
                    self.operate(Op::Rename { from, to }, cx);
                    self.rename = None;
                    window.focus(&self.list_focus, cx);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn begin_delete(&mut self, quick: bool, cx: &mut Context<Self>) {
        let Some(e) = self.list.selected_entry() else {
            return;
        };
        if self.conn != Conn::Ready
            || self.loading
            || join_remote(&self.list.path, &e.name).is_none()
        {
            return;
        }
        self.confirm_delete = Some(DeleteConfirm {
            name: e.name.clone(),
            is_dir: e.is_dir,
            generation: self.fc.update(cx, |c, _| c.generation()),
            dir: self.list.path.clone(),
            quick,
        });
    }

    fn delete_confirmed(&mut self, cx: &mut Context<Self>) {
        let Some(c) = self.confirm_delete.take() else {
            return;
        };
        if self.list.path != c.dir || self.loading || self.conn != Conn::Ready {
            return;
        }
        let op = if c.quick {
            Op::QuickDelete {
                name: c.name,
                recursive: c.is_dir,
            }
        } else {
            // The engine counts folders now, before its bounded recursive delete.
            Op::Delete {
                names: vec![c.name],
                recursive: c.is_dir,
            }
        };
        self.operate(op, cx);
    }

    fn begin_chmod(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.list.selected_entry().cloned() else {
            return;
        };
        if self.conn != Conn::Ready {
            return;
        }
        let mode = e.permissions.unwrap_or(0o644) & 0o7777;
        let field = Field::new(format!("{mode:o}"), cx.focus_handle());
        window.focus(&field.focus, cx);
        self.chmod = Some(Chmod {
            name: e.name,
            old: mode,
            mode,
            field,
        });
        cx.notify();
    }

    fn toggle_bit(&mut self, bit: u32) {
        if let Some(c) = self.chmod.as_mut() {
            c.mode ^= bit;
            c.field.set_text(format!("{:o}", c.mode));
        }
    }

    fn chmod_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.chmod.as_mut() else { return };
        match c.field.edit_key(ev, cx) {
            FieldKey::Ignored => return,
            FieldKey::Edited => {
                if let Some(m) = parse_octal(&c.field.text) {
                    c.mode = m;
                }
            }
            FieldKey::Cancel => {
                self.chmod = None;
                window.focus(&self.list_focus, cx);
            }
            FieldKey::Submit => self.apply_chmod(window, cx),
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn apply_chmod(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.chmod.as_ref() else { return };
        match parse_octal(&c.field.text) {
            Some(mode) if mode == c.old => {
                self.chmod = None;
                window.focus(&self.list_focus, cx);
            }
            // B3: nothing changes until the old → new confirmation is pressed.
            Some(mode) => {
                self.confirm_chmod = Some(ChmodConfirm {
                    name: c.name.clone(),
                    old: c.old,
                    new: mode,
                });
                self.chmod = None;
                window.focus(&self.nav.focus, cx);
            }
            None => {
                self.notice = Some("Permissions are 3 or 4 octal digits, like 644 or 0755".into())
            }
        }
    }

    fn copy_path(&self, cx: &mut Context<Self>) {
        let path = match self.list.selected_entry() {
            Some(e) => join_remote(&self.list.path, &e.name),
            None => (!self.list.path.is_empty()).then(|| self.list.path.clone()),
        };
        if let Some(path) = path {
            cx.write_to_clipboard(ClipboardItem::new_string(path));
        }
    }

    fn toggle_checksum(&mut self, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, cx| c.toggle_checksum(cx));
    }

    fn upload_dialog(&mut self, cx: &mut Context<Self>) {
        if self.conn != Conn::Ready {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        let remote_dir = self.list.path.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |p, cx| {
                p.upload_paths(paths, remote_dir, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn cancel_transfer(&mut self, id: u64, cx: &mut Context<Self>) {
        self.fc.update(cx, |c, _| c.cancel(id));
    }

    #[cfg(test)]
    pub(crate) fn edit_test_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.conn = Conn::Ready;
        self.list.set_listing(
            "/root".into(),
            vec![
                FileEntry {
                    name: "sample.txt".into(),
                    is_dir: false,
                    is_symlink: false,
                    size: 1,
                    mtime: None,
                    permissions: Some(0o644),
                },
                FileEntry {
                    name: "sample-folder".into(),
                    is_dir: true,
                    is_symlink: false,
                    size: 0,
                    mtime: None,
                    permissions: Some(0o755),
                },
            ],
            None,
        );
        self.begin_path_edit(window, cx);
    }

    fn begin_path_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.conn != Conn::Ready {
            return;
        }
        let field = Field::new(self.list.path.clone(), cx.focus_handle());
        window.focus(&field.focus, cx);
        self.path_field = Some(field);
        cx.notify();
    }

    fn begin_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.conn != Conn::Ready || self.loading {
            return;
        }
        let field = Field::new(String::new(), cx.focus_handle());
        window.focus(&field.focus, cx);
        self.creating_file = false;
        self.new_folder = Some(field);
        cx.notify();
    }

    fn path_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.path_field.as_mut() else {
            return;
        };
        match field.edit_key(ev, cx) {
            FieldKey::Ignored => return,
            FieldKey::Edited => {}
            FieldKey::Cancel => {
                self.path_field = None;
                window.focus(&self.list_focus, cx);
            }
            FieldKey::Submit => {
                let typed = field.text.trim().to_string();
                self.path_field = None;
                window.focus(&self.list_focus, cx);
                if let Some(target) = resolve_typed_path(&typed, &self.list.path, &self.home) {
                    self.navigate(target, Pending::Browse, cx);
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn folder_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.new_folder.as_mut() else {
            return;
        };
        match field.edit_key(ev, cx) {
            FieldKey::Ignored => return,
            FieldKey::Edited => {}
            FieldKey::Cancel => {
                self.new_folder = None;
                window.focus(&self.list_focus, cx);
            }
            FieldKey::Submit => {
                self.submit_name(window, cx);
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn file_name_error(&self, cx: &App) -> Option<String> {
        let name = self.new_folder.as_ref()?.text.trim();
        if name.is_empty() {
            return None;
        }
        if join_remote(&self.list.path, name).is_none() {
            return Some(tr(cx, "sftp-menu-invalid", "Invalid name"));
        }
        if self.list.entries.iter().any(|item| item.name == name) {
            return Some(tr(cx, "sftp-new-exists", "That name is already in use."));
        }
        None
    }

    fn submit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = &self.new_folder else {
            return;
        };
        let name = field.text.trim().to_string();
        if name.is_empty()
            || self.file_name_error(cx).is_some()
            || self.loading
            || self.conn != Conn::Ready
        {
            window.focus(&field.focus, cx);
            return;
        }
        if self.creating_file {
            self.reselect = Some(name.clone());
            self.operate(Op::CreateFile { name }, cx);
        } else {
            let dir = self.list.path.clone();
            let new = name.clone();
            self.generation = self.fc.update(cx, |c, _| {
                let g = c.generation();
                c.mkdir(dir, new, g);
                g
            });
            self.loading = true;
            self.notice = None;
            self.pending = Pending::Refresh;
            self.requested = self.list.path.clone();
            self.reselect = Some(name);
        }
        self.new_folder = None;
        window.focus(&self.list_focus, cx);
        cx.notify();
    }

    fn list_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup.take().is_some() {
            cx.notify();
            if ev.keystroke.key == "escape" {
                cx.stop_propagation();
                return;
            }
        }
        let page = 10;
        let cur = self.list.selected;
        match combo(&ev.keystroke).as_str() {
            k if k == keys::PARENT => self.go_up(cx),
            k if k == keys::OPEN || k == "enter" => {
                if let Some(i) = cur {
                    self.open(i, cx);
                }
            }
            k if k == keys::REFRESH || k == "f5" => self.refresh(cx),
            k if k == keys::EDIT_PATH => self.begin_path_edit(window, cx),
            k if k == keys::NEW_FOLDER => self.begin_new_folder(window, cx),
            k if k == keys::TOGGLE_HIDDEN => self.toggle_hidden(cx),
            k if k == keys::PERMISSIONS => self.begin_chmod(window, cx),
            k if k == keys::DELETE => self.begin_delete(false, cx),
            "f2" => self.begin_rename(window, cx),
            "space" | "insert" => self.list.toggle_mark_and_advance(),
            "down" => self.list.select(cur.map_or(0, |i| i + 1)),
            "up" => self.list.select(cur.map_or(0, |i| i.saturating_sub(1))),
            "pagedown" => self.list.select(cur.map_or(0, |i| i + page)),
            "pageup" => self.list.select(cur.map_or(0, |i| i.saturating_sub(page))),
            "home" => self.list.select(0),
            "end" => self.list.select(usize::MAX),
            "backspace" => self.go_up(cx),
            // A pending card (delete, chmod, conflict) is answered first with its safe button, even though the
            // keyboard is on the list and not on the card (S8.05); Enter never confirms it. Otherwise Esc clears the
            // selection.
            "escape" => match list_escape(self.nav.id) {
                Some(safe) => self.press(safe, window, cx),
                None if self.confirm_delete.is_some() => self.confirm_delete = None,
                None => {
                    self.list.marked.clear();
                    self.list.selected = None;
                }
            },
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

/// The user's Downloads folder (`%USERPROFILE%\Downloads` on Windows, `~/Downloads` elsewhere). Local paths are only
/// ever built with `Path::join`, never by string concatenation; remote paths stay POSIX.
fn downloads_dir() -> PathBuf {
    crate::platform::home_dir()
        .map(|h| h.join("Downloads"))
        .unwrap_or_else(std::env::temp_dir)
}

/// A path typed in the path bar: absolute, `~`-relative (the remote home) or relative to the current folder.
fn resolve_typed_path(typed: &str, current: &str, home: &str) -> Option<String> {
    if typed.is_empty() || typed.contains('\0') {
        return None;
    }
    Some(if typed.starts_with('/') {
        typed.to_string()
    } else if typed == "~" {
        home.to_string()
    } else if let Some(rest) = typed.strip_prefix("~/") {
        format!("{}/{rest}", home.trim_end_matches('/'))
    } else {
        format!("{}/{typed}", current.trim_end_matches('/'))
    })
}

/// Text of a conflict card: what is where, so the user sees exactly what would be replaced.
pub(crate) struct ConflictLines {
    pub(crate) headline: String,
    pub(crate) existing: String,
    pub(crate) incoming: String,
}

pub(crate) fn folder_conflict_lines(card: &ConflictCard, host: &str, zh: bool) -> ConflictLines {
    let name = display_name(&card.name);
    let (headline, existing, incoming) = match (zh, card.upload) {
        (true, true) => (
            format!("{host} 上已存在文件夹“{name}”"),
            "是否覆盖此目录及其子目录中的同名文件？",
            "仅远端存在的文件会保留。选择跳过将不上传整个目录。",
        ),
        (true, false) => (
            format!("本机已存在来自 {host} 的文件夹“{name}”"),
            "是否覆盖此目录及其子目录中的同名文件？",
            "仅本机存在的文件会保留。选择跳过将不下载整个目录。",
        ),
        (false, true) => (
            format!("Folder “{name}” already exists on {host}"),
            "Overwrite matching files in this folder and all subfolders?",
            "Remote-only files are kept. Skip leaves the entire folder unchanged.",
        ),
        (false, false) => (
            format!("Folder “{name}” from {host} already exists on your computer"),
            "Overwrite matching files in this folder and all subfolders?",
            "Local-only files are kept. Skip leaves the entire folder unchanged.",
        ),
    };
    ConflictLines {
        headline,
        existing: existing.into(),
        incoming: incoming.into(),
    }
}

pub(crate) fn conflict_lines(card: &ConflictCard, host: &str, now: u64) -> ConflictLines {
    let side = |label: &str, (size, mtime): (u64, Option<u32>)| {
        let when = if mtime.is_some() {
            modified_label(mtime, now)
        } else {
            "date unknown".into()
        };
        format!("{label}: {} · {when}", human_size(size))
    };
    // Remote names are data: control and bidi characters are shown, never interpreted (display_name).
    let name = display_name(&card.name);
    if card.upload {
        ConflictLines {
            headline: format!("“{name}” already exists on {host}"),
            existing: side(&format!("On {host}"), card.remote),
            incoming: side("Uploading from this computer", card.local),
        }
    } else {
        // S8.05: a download names the host it comes from, not only "your computer".
        ConflictLines {
            headline: format!("“{name}” from {host} already exists on your computer"),
            existing: side("On this computer", card.local),
            incoming: side(&format!("Downloading from {host}"), card.remote),
        }
    }
}

/// The conflict card's destination line: the full path when it fits in `cols`, otherwise its folder part shortened
/// in the middle so the file name stays whole (S8.05: the user must see where the file goes). The full path is in
/// the line's tooltip.
pub(crate) fn conflict_target_line(card: &ConflictCard, cols: usize) -> String {
    path_ellipsis(&display_name(&card.target), cols)
}

fn transfer_clock(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    }
}

fn transfer_eta(done: u64, total: u64, seconds: f64) -> Option<String> {
    if done == 0 || done >= total || seconds < 1.0 {
        return None;
    }
    Some(transfer_clock(
        ((total - done) as f64 / done as f64 * seconds).ceil() as u64,
    ))
}

fn transfer_speed(done: u64, seconds: f64, zh: bool) -> Option<String> {
    if done == 0 || seconds < 1.0 {
        return None;
    }
    let rate = human_size((done as f64 / seconds).round() as u64);
    let label = if zh { "平均速度" } else { "Avg speed" };
    Some(format!("{label} {rate}/s"))
}

fn transfer_bytes_label(done: u64, total: u64, fraction: f32) -> String {
    if total > 0 {
        let percent = (fraction * 100.).floor() as u32;
        format!("{} / {} · {percent}%", human_size(done), human_size(total))
    } else {
        human_size(done)
    }
}

/// Columns of 11 px mono text on the dock's conflict card at dock width `w` (card margins and padding: 28 px).
fn card_path_cols(w: f32) -> usize {
    ((w - 28.0) / (MONO_CHAR_PX * 11.0 / 12.0)).max(16.0) as usize
}

// ---------- Shared chrome (mirrors workspace.rs: plate, band, env colour; one definition each per DES-004) ----------

/// Environment colour and whether the band is solid (PROD, production-like labels), dashed (staging) or dotted
/// (lab, custom labels, other): the workspace's one rule, so the Files header and the strip always agree.
fn env_style(env: &str) -> (u32, f32, f32) {
    use crate::workspace::Pattern;
    match crate::workspace::env_style(Some(env)) {
        Some((col, Pattern::Solid)) => (col, 0.0, 0.0),
        Some((col, Pattern::Hatched)) => (col, 6.0, 3.0),
        Some((col, Pattern::Dotted)) => (col, 3.0, 3.0),
        None => (color::TEXT_TERTIARY, 3.0, 3.0),
    }
}

fn env_label(env: &str) -> String {
    crate::workspace::env_label(env)
}

/// The 3 px vertical environment band on the toolbar's left edge (DES-004 §4.2).
fn band(env: &str) -> gpui::Div {
    let (col, on, off) = env_style(env);
    let base = div()
        .w(px(size::BAND))
        .h_full()
        .flex_none()
        .overflow_hidden();
    if on == 0.0 {
        return base.bg(c(col));
    }
    let mut d = base.flex().flex_col().gap(px(off));
    for _ in 0..8 {
        d = d.child(div().w_full().h(px(on)).flex_none().bg(c(col)));
    }
    d
}

/// Tooltip: one line of text plus optional keycaps, on the raised plane.
pub(crate) struct Tip {
    text: SharedString,
    keys: &'static [&'static str],
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .rounded(px(size::R_SM))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(self.text.clone())
            .child(
                div()
                    .flex()
                    .gap(px(2.0))
                    .children(self.keys.iter().map(|k| keycap(k))),
            )
    }
}

pub(crate) fn tip(
    text: impl Into<SharedString>,
    keys: &'static [&'static str],
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| {
        let text = text.clone();
        cx.new(|_| Tip { text, keys }).into()
    }
}

fn tool_button(
    id: &'static str,
    icon_name: &'static str,
    enabled: bool,
    on: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .size(px(24.0))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(size::R_SM))
        .when(on, |d| d.bg(c(color::HOVER)))
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(c(color::HOVER)))
        })
        .when(!enabled, |d| d.opacity(0.4))
        .child(icon(
            icon_name,
            16.0,
            if on {
                color::TEXT
            } else {
                color::TEXT_SECONDARY
            },
        ))
}

fn text_button(
    id: &'static str,
    label: impl Into<SharedString>,
    primary: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .h(px(24.0))
        .px(px(10.0))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(size::R_SM))
        .cursor_pointer()
        .text_size(px(size::UI_SECONDARY))
        .when(primary, |d| {
            d.bg(c(color::ACCENT))
                .text_color(c(color::ON_FILL))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!primary, |d| {
            d.border_1()
                .border_color(c(color::BORDER))
                .text_color(c(color::TEXT))
                .hover(|s| s.bg(c(color::HOVER)))
        })
        .child(label.into())
}

// ---------- Rendering ----------

pub(crate) fn hidden_count(cx: &App, n: usize) -> String {
    crate::i18n::text(cx, "file-list-hidden", "$count hidden").replace("$count", &n.to_string())
}

impl FilesPanel {
    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let separator = || {
            div()
                .w(px(1.0))
                .h(px(14.0))
                .mx(px(4.0))
                .bg(c(color::SEPARATOR))
        };
        let compact = self.width.get() < 360.0;
        let button = |id, icon, enabled, on| {
            tool_button(id, icon, enabled, on).when(compact, |d| d.w(px(22.0)))
        };
        let ready = self.conn == Conn::Ready;
        let checksum = self.fc.read(cx).checksum;
        let can_up = ready && !self.list.path.is_empty() && self.list.path != "/";
        let download_entry = self.download_entry();
        let can_download = download_entry.is_some();
        let download_keys: &[&str] = if download_entry.is_some_and(|e| !e.is_dir) {
            &["↵"]
        } else {
            &[]
        };
        div()
            .id("files-toolbar")
            .debug_selector(|| "files-toolbar".into())
            .min_h(px(HEADER_H))
            .flex_wrap()
            .flex_none()
            .px(px(6.0))
            .flex()
            .items_center()
            .gap(px(if compact { 0.0 } else { 2.0 }))
            .when_some(self.environment.as_deref(), |d, env| {
                d.child(band(env).absolute().left_0().top_0())
            })
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .child(
                button("files-up", "arrow-up", can_up, false)
                    .tooltip(tip(crate::i18n::text(cx, "sftp-toolbar-up", "Up one folder"), keys::PARENT_CAPS))
                    .when(can_up, |d| {
                        d.on_click(cx.listener(|p, _, _, cx| {
                            p.go_up(cx);
                            cx.notify();
                        }))
                    }),
            )
            .child(
                button("files-refresh", "refresh", ready, false)
                    .tooltip(tip(crate::i18n::text(cx, "sftp-toolbar-refresh", "Refresh"), keys::REFRESH_CAPS))
                    .when(ready, |d| {
                        d.on_click(cx.listener(|p, _, _, cx| {
                            p.refresh(cx);
                            cx.notify();
                        }))
                    }),
            )
            .when(!compact, |d| d.child(separator()))
            .child(
                button("files-mkdir", "folder-plus", ready, false)
                    .tooltip(tip(crate::i18n::text(cx, "sftp-toolbar-mkdir", "New folder"), keys::NEW_FOLDER_CAPS))
                    .when(ready, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| p.begin_new_folder(window, cx)))
                    }),
            )
            .child(
                button("files-upload", "upload", ready, false)
                    .tooltip(tip(crate::i18n::text(cx, "sftp-toolbar-upload", "Upload files… (or drop them on the list)"), &[]))
                    .when(ready, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| {
                            // A transfer started here may ask a question: the keyboard comes to this panel, like a
                            // row click, so the question can take it (S8.05).
                            window.focus(&p.list_focus, cx);
                            p.upload_dialog(cx)
                        }))
                    }),
            )
            .child(
                button("files-download", "download", can_download, false)
                    .tooltip(tip(crate::i18n::text(cx, "sftp-toolbar-download", "Download to your Downloads folder"), download_keys))
                    .when(can_download, |d| {
                        d.on_click(cx.listener(|p, _, window, cx| {
                            window.focus(&p.list_focus, cx);
                            p.download_selected(cx);
                            cx.notify();
                        }))
                    }),
            )
            .when(!compact, |d| d.child(separator()))
            .child(
                button("files-follow", "link", true, self.follow)
                    .tooltip(tip(
                        if self.follow && self.probe_unknown {
                            crate::i18n::text(cx, "sftp-toolbar-unknown", "Following the terminal folder, but this server doesn't show where the terminal is (Linux /proc or OSC 7 needed: see docs/user/OSC7.md). Click to stop")
                        } else if self.follow {
                            crate::i18n::text(cx, "sftp-toolbar-stop", "Following the terminal folder (click to stop)")
                        } else {
                            crate::i18n::text(cx, "sftp-toolbar-follow", "Follow terminal folder (only on this host)")
                        },
                        &[],
                    ))
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.toggle_follow(cx);
                        cx.notify();
                    })),
            )
            .child({
                // Without OSC 7 the button asks the server, so it works before any folder is known.
                let here = ready
                    && match term_folder(self.term_cwd.as_ref(), &self.bound_hosts) {
                        TermFolder::Here(_) => true,
                        TermFolder::Unknown => !self.osc7_seen,
                        TermFolder::Elsewhere(_) => false,
                    };
                button("files-goto-term", "terminal", here, false)
                    .tooltip(tip(
                        match term_folder(self.term_cwd.as_ref(), &self.bound_hosts) {
                            TermFolder::Here(p) => crate::i18n::text(cx, "sftp-toolbar-here", "Go to terminal folder: $path").replace("$path", &p),
                            TermFolder::Elsewhere(_) => {
                                crate::i18n::text(cx, "sftp-toolbar-other", "The terminal is on a different host")
                            }
                            TermFolder::Unknown if self.probe_unknown => {
                                crate::i18n::text(cx, "sftp-toolbar-missing", "Go to terminal folder (this server doesn't show where the terminal is: see docs/user/OSC7.md)")
                            }
                            TermFolder::Unknown => crate::i18n::text(cx, "sftp-toolbar-goto", "Go to terminal folder"),
                        },
                        &[],
                    ))
                    .when(here, |d| {
                        d.on_click(cx.listener(|p, _, _, cx| {
                            p.go_to_terminal_click(cx);
                            cx.notify();
                        }))
                    })
            })
            .child(
                button("files-checksum", "check", true, checksum)
                    .tooltip(tip(
                        if checksum {
                            crate::i18n::text(cx, "sftp-toolbar-verified", "Transfers are verified with SHA-256 (click for size + date only)")
                        } else {
                            crate::i18n::text(cx, "sftp-toolbar-verify", "Also verify transfers with SHA-256 (needs a shell on the server)")
                        },
                        &[],
                    ))
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.toggle_checksum(cx);
                        cx.notify();
                    })),
            )
            .child(
                button(
                    "files-hidden",
                    if self.list.show_hidden { "eye" } else { "eye-off" },
                    true,
                    self.list.show_hidden,
                )
                .tooltip(tip(
                    if self.list.show_hidden {
                        crate::i18n::text(cx, "sftp-toolbar-hide", "Hide hidden files")
                    } else {
                        crate::i18n::text(cx, "sftp-toolbar-show", "Show hidden files")
                    },
                    keys::TOGGLE_HIDDEN_CAPS,
                ))
                .on_click(cx.listener(|p, _, _, cx| {
                    p.toggle_hidden(cx);
                    cx.notify();
                })),
            )
            .child(div().flex_1())
            .when_some(self.environment.as_deref(), |d, env| {
                d.child(plate(env_label(env), env_style(env).0, true))
            })
            .when(!compact, |d| d.child(plate("SFTP".into(), color::TEXT_TERTIARY, false)))
            .child(
                button("files-commander", "columns", ready, false)
                    .tooltip(tip(
                        crate::i18n::text(cx, "sftp-toolbar-commander", "Open in Commander: this computer and this host side by side, on this connection"),
                        &[],
                    ))
                    .when(ready, |d| {
                        d.on_click(cx.listener(|_, _, _, cx| cx.emit(FilesEvent::OpenCommander)))
                    }),
            )
    }

    fn path_row(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let inner = (self.width.get() - 16.0).max(80.0);
        let row = div()
            .id("files-path")
            .relative()
            .h(px(BAR_H))
            .flex_none()
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .border_b_1()
            .border_color(c(color::SEPARATOR))
            .font_family(theme::MONO_FONT)
            .text_size(px(size::UI_SECONDARY));
        let row = if let Some(field) = &self.path_field {
            let focused = field.focus.is_focused(window);
            row.child(
                div()
                    .id("files-path-field")
                    .debug_selector(|| "files-path-field".into())
                    .on_mouse_down_out(cx.listener(|p, _, window, cx| {
                        if let Some(field) = p.path_field.take() {
                            if field.focus.is_focused(window) {
                                window.focus(&p.list_focus, cx);
                            }
                            cx.notify();
                        }
                    }))
                    .track_focus(&field.focus)
                    // Its editing keys (Select All, clipboard, arrows) belong to the field, not the panel (BUG-057).
                    .key_context("TextInput")
                    .on_key_down(cx.listener(Self::path_key))
                    .on_action(cx.listener(|p, _: &crate::Paste, _, cx| {
                        if let (Some(f), Some(text)) = (
                            p.path_field.as_mut(),
                            cx.read_from_clipboard().and_then(|i| i.text()),
                        ) {
                            f.insert(text.lines().next().unwrap_or_default());
                            cx.notify();
                        }
                    }))
                    .flex_1()
                    .min_w_0()
                    .h(px(22.0))
                    .px(px(6.0))
                    .flex()
                    .items_center()
                    .rounded(px(size::R_SM))
                    .bg(c(color::APP))
                    .border_1()
                    .border_color(c(if focused {
                        color::ACCENT
                    } else {
                        color::SEPARATOR_STRONG
                    }))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(c(color::TEXT))
                    .child(field.text_element(focused, ((inner - 14.0) / MONO_CHAR_PX) as usize)),
            )
            .child(
                div()
                    .flex_none()
                    .pl(px(4.0))
                    .flex()
                    .gap(px(2.0))
                    .child(keycap("↵"))
                    .child(keycap("esc")),
            )
        } else if self.list.path.is_empty() {
            row.child(div().text_color(c(color::TEXT_TERTIARY)).child("—"))
        } else {
            let all = crumbs(&self.list.path);
            let (start, collapsed) = fit_crumbs(&all, inner - 24.0);
            let last = all.len() - 1;
            let mut row = row
                .cursor_text()
                .tooltip(tip(
                    crate::i18n::text(cx, "sftp-toolbar-edit-path", "Edit path"),
                    keys::EDIT_PATH_CAPS,
                ))
                .on_click(cx.listener(|p, _, window, cx| p.begin_path_edit(window, cx)));
            let mut shown: Vec<usize> = vec![0];
            shown.extend(start..all.len());
            for (n, &i) in shown.iter().enumerate() {
                if n == 1 && collapsed {
                    row = row.child(
                        div()
                            .id("crumb-more")
                            .px(px(4.0))
                            .rounded(px(size::R_SM))
                            .cursor_pointer()
                            .text_color(c(color::TEXT_TERTIARY))
                            .hover(|s| s.bg(c(color::HOVER)))
                            .on_click(cx.listener(|p, _, window, cx| {
                                cx.stop_propagation();
                                p.begin_path_edit(window, cx);
                            }))
                            .child("…"),
                    );
                }
                if i > 0 {
                    row = row.child(icon("chevron-right", 12.0, color::TEXT_TERTIARY));
                }
                let (label, target) = all[i].clone();
                let is_last = i == last;
                let label = if is_last {
                    let room = ((inner - 60.0) / MONO_CHAR_PX).max(6.0) as usize;
                    middle_ellipsis(&label, room).unwrap_or(label)
                } else {
                    label
                };
                row = row.child(
                    div()
                        .id(("crumb", i))
                        .flex_none()
                        .px(px(4.0))
                        .rounded(px(size::R_SM))
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .text_color(c(if is_last {
                            color::TEXT
                        } else {
                            color::TEXT_SECONDARY
                        }))
                        .when(is_last, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .on_click(cx.listener(move |p, _, _, cx| {
                            cx.stop_propagation();
                            p.navigate(target.clone(), Pending::Browse, cx);
                            cx.notify();
                        }))
                        .child(label),
                );
            }
            row
        };
        // Loading: a thin static line along the bottom edge (no animation, so nothing redraws while waiting).
        row.when(
            self.loading || matches!(self.conn, Conn::Starting | Conn::Waiting),
            |d| {
                d.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(-1.0))
                        .h(px(2.0))
                        .bg(c(color::ACCENT).opacity(0.7)),
                )
            },
        )
    }

    fn notice_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let text = self.notice.clone()?;
        Some(
            div()
                .flex_none()
                .px(px(8.0))
                .py(px(5.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .bg(c(color::RAISED))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon("status-error", 14.0, color::WARN))
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    div()
                        .id("notice-close")
                        .size(px(20.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(color::HOVER)))
                        .on_click(cx.listener(|p, _, _, cx| {
                            p.notice = None;
                            cx.notify();
                        }))
                        .child(icon("close", 12.0, color::TEXT_TERTIARY)),
                ),
        )
    }

    /// Shown while the terminal's shell reports another host (nested ssh …): the panel stays bound and never follows.
    fn hop_row(&self) -> Option<impl IntoElement> {
        let TermFolder::Elsewhere(host) = term_folder(self.term_cwd.as_ref(), &self.bound_hosts)
        else {
            return None;
        };
        let host = if host.is_empty() {
            "an unnamed host".to_string()
        } else {
            host.to_string()
        };
        Some(
            div()
                .flex_none()
                .px(px(8.0))
                .py(px(4.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .bg(c(color::RAISED))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(11.0))
                .text_color(c(color::TEXT_SECONDARY))
                .child(icon("info", 14.0, color::WARN))
                .child(div().flex_1().min_w_0().child(format!(
                    "The terminal is on a different host ({host}); Files stays on {}",
                    self.label
                ))),
        )
    }

    /// A one-line field row (rename, permissions) in the style of the new-folder row.
    fn field_row(
        id: &'static str,
        field: &Field,
        focused: bool,
        cols: usize,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .track_focus(&field.focus)
            // Its editing keys (Select All, clipboard, arrows) belong to the field, not the panel (BUG-057).
            .key_context("TextInput")
            .flex_1()
            .min_w_0()
            .h(px(22.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .rounded(px(size::R_SM))
            .bg(c(color::APP))
            .border_1()
            .border_color(c(if focused {
                color::ACCENT
            } else {
                color::SEPARATOR_STRONG
            }))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
            .child(field.text_element(focused, cols))
    }

    /// One card button: the selected one has a focus ring; a destructive one armed on PROD says what the second press
    /// will do (B3, M7: everything here works from the keyboard too).
    fn card_button(
        &self,
        index: usize,
        action: CardAction,
        label: String,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let selected = self.nav.selected == Some(index);
        let armed = self.nav.armed == Some(action);
        let danger = action.destructive();
        let label = if armed && action != CardAction::Delete {
            if language(cx) == Language::SimplifiedChinese {
                format!("再次点击以在 PROD 上执行“{label}”")
            } else {
                format!("Press again: {label} on PROD")
            }
        } else {
            label
        };
        div()
            .id(("card-button", index))
            .h(px(24.0))
            .px(px(10.0))
            .flex_none()
            .flex()
            .items_center()
            .rounded(px(size::R_SM))
            .text_size(px(size::UI_SECONDARY))
            .border_1()
            .border_color(c(if danger {
                color::ERROR
            } else {
                color::SEPARATOR_STRONG
            }))
            .text_color(c(if danger { color::ERROR } else { color::TEXT }))
            .when(armed, |d| {
                d.bg(c(color::ERROR))
                    .text_color(c(color::ON_FILL))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(selected, |d| d.border_2().border_color(c(color::ACCENT)))
            .when(!enabled, |d| d.opacity(0.4))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(move |s| {
                        if action == CardAction::Delete {
                            s.opacity(0.85)
                        } else {
                            s.bg(c(color::HOVER))
                        }
                    })
                    .on_click(cx.listener(move |p, _, window, cx| {
                        p.nav.selected = Some(index);
                        p.press(action, window, cx);
                        cx.notify();
                    }))
            })
            .child(label)
    }

    /// The frame shared by confirmation cards: focusable, keyboard-driven, PROD plate when bound to PROD.
    fn card_frame(
        &self,
        id: &'static str,
        border: u32,
        owns: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .when(owns, |d| {
                d.track_focus(&self.nav.focus)
                    .on_key_down(cx.listener(Self::card_key))
            })
            .flex_none()
            .mx_1()
            .px(px(8.0))
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(border).opacity(0.6))
            .rounded(px(size::R_SM))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT))
    }

    fn card_header(&self, icon_name: &'static str, col: u32, text: String) -> gpui::Div {
        div()
            .flex()
            .gap(px(6.0))
            .items_center()
            .child(icon(icon_name, 14.0, col))
            .when(self.is_prod(), |d| {
                d.child(plate("PROD".into(), color::PROD, true))
            })
            .child(div().flex_1().min_w_0().child(text))
    }

    fn card_hint(&self, cx: &App) -> gpui::Div {
        let hint = if language(cx) == Language::SimplifiedChinese {
            match (self.nav.keys_here, self.is_prod()) {
                (false, _) => "点击确认框或文件列表后可用键盘操作，Esc 取消。",
                (true, true) => {
                    "Tab 选择，回车或空格确认。生产环境的危险操作需再次确认，Esc 取消。"
                }
                _ => "Tab 或方向键选择，回车或空格确认，Esc 取消。",
            }
        } else {
            card_hint_text(self.is_prod(), self.nav.keys_here)
        };
        div()
            .text_size(px(11.0))
            .text_color(c(color::TEXT_TERTIARY))
            .child(hint)
    }

    fn delete_dialog(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let target = self.confirm_delete.as_ref()?;
        let name = display_name(&target.name);
        let path = join_remote(&target.dir, &target.name)?;
        let question = if target.is_dir {
            tr(
                cx,
                "sftp-delete-folder",
                "Delete “$name” and all its contents?",
            )
        } else {
            tr(cx, "sftp-delete-file", "Delete “$name”?")
        }
        .replace("$name", &name);
        let detail = if target.quick {
            tr(
                cx,
                "sftp-delete-quick-warning",
                "Runs rm on the remote host. This cannot be undone.",
            )
        } else {
            tr(cx, "sftp-delete-warning", "This cannot be undone.")
        };
        let armed = self.nav.armed == Some(CardAction::Delete);
        let confirm = if armed {
            tr(cx, "sftp-delete-again", "Confirm again")
        } else {
            tr(cx, "sftp-delete-confirm", "Confirm")
        };
        let width = (f32::from(window.viewport_size().width) - 32.).clamp(180., 296.);
        let dialog = div()
            .id("files-delete-card")
            .debug_selector(|| "files-delete-card".into())
            .track_focus(&self.nav.focus)
            .on_key_down(cx.listener(Self::card_key))
            .w(px(width))
            .p(px(18.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(12.))
            .rounded(px(12.))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(2))
            .text_color(c(color::TEXT))
            .text_size(px(13.))
            .text_center()
            .child(icon("trash", 20., color::ACCENT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if target.quick {
                        tr(cx, "sftp-menu-quick-delete", "Quick Delete (rm)")
                    } else {
                        tr(cx, "sftp-delete-title", "Confirm deletion")
                    })
                    .when(self.is_prod(), |d| {
                        d.child(plate("PROD".into(), color::PROD, true))
                    }),
            )
            .child(
                div()
                    .id("delete-question")
                    .w_full()
                    .font_weight(FontWeight::SEMIBOLD)
                    .tooltip(tip(
                        format!("{} · {}", self.label, display_name(&path)),
                        &[],
                    ))
                    .child(question),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(detail),
            )
            .child(
                div()
                    .flex()
                    .w_full()
                    .gap(px(8.))
                    .child(
                        self.card_button(
                            0,
                            CardAction::Cancel,
                            tr(cx, "sftp-menu-cancel", "Cancel"),
                            true,
                            cx,
                        )
                        .debug_selector(|| "delete-cancel".into())
                        .flex_1()
                        .border_2()
                        .min_w_0()
                        .justify_center()
                        .h(px(28.))
                        .rounded(px(6.))
                        .bg(c(color::BORDER)),
                    )
                    .child(
                        self.card_button(1, CardAction::Delete, confirm, true, cx)
                            .debug_selector(|| "delete-confirm".into())
                            .flex_1()
                            .border_2()
                            .min_w_0()
                            .justify_center()
                            .h(px(28.))
                            .rounded(px(6.))
                            .bg(c(if armed {
                                color::ERROR
                            } else {
                                color::ACCENT_FILL
                            }))
                            .text_color(c(if armed {
                                color::ON_FILL
                            } else {
                                color::ON_ACCENT
                            }))
                            .border_color(c(if self.nav.selected == Some(1) {
                                color::TEXT
                            } else {
                                color::ACCENT_FILL
                            })),
                    ),
            );
        Some(Self::modal_overlay(window, dialog))
    }

    fn chmod_confirm_row(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let ch = self.confirm_chmod.as_ref()?;
        let full = join_remote(&self.list.path, &ch.name).unwrap_or_else(|| ch.name.clone());
        let special = ch.new & 0o7000 != 0 && ch.new & 0o7000 != ch.old & 0o7000;
        let full = display_name(&full);
        let question = if language(cx) == Language::SimplifiedChinese {
            format!(
                "将 {} 上的 {full} 的权限从 {:o}（{}）改为 {:o}（{}）？{}",
                self.label,
                ch.old,
                perms_label(Some(ch.old)),
                ch.new,
                perms_label(Some(ch.new)),
                if special {
                    "此操作将设置 setuid、setgid 或 sticky 特殊权限位。"
                } else {
                    ""
                }
            )
        } else {
            format!(
                "Change permissions of {full} on {} from {:o} ({}) to {:o} ({})?{}",
                self.label,
                ch.old,
                perms_label(Some(ch.old)),
                ch.new,
                perms_label(Some(ch.new)),
                if special {
                    " This sets setuid/setgid/sticky bits."
                } else {
                    ""
                }
            )
        };
        Some(
            self.card_frame(
                "files-chmod-card",
                color::WARN,
                self.nav.id == Some(CardId::Chmod),
                cx,
            )
            .child(self.card_header("lock", color::WARN, question))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(self.card_button(
                        0,
                        CardAction::Cancel,
                        tr(cx, "sftp-menu-cancel", "Cancel"),
                        true,
                        cx,
                    ))
                    .child(self.card_button(
                        1,
                        CardAction::ChmodApply,
                        if language(cx) == Language::SimplifiedChinese {
                            format!("改为 {:o}", ch.new)
                        } else {
                            format!("Change to {:o}", ch.new)
                        },
                        true,
                        cx,
                    )),
            )
            .child(self.card_hint(cx)),
        )
    }

    fn chmod_row(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let ch = self.chmod.as_ref()?;
        let focused = ch.field.focus.is_focused(window);
        let mut grid = div().flex().flex_col().gap(px(2.0));
        let zh = language(cx) == Language::SimplifiedChinese;
        let users = if zh {
            ["所有者", "用户组", "其他"]
        } else {
            ["Owner", "Group", "Others"]
        };
        let bits = if zh {
            ["读", "写", "执行"]
        } else {
            ["read", "write", "run"]
        };
        for (row, who) in users.iter().enumerate() {
            let mut line = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(48.0)).child(*who));
            for (col, what) in bits.iter().enumerate() {
                let bit = 1u32 << (8 - (row * 3 + col));
                let on = ch.mode & bit != 0;
                line = line.child(
                    div()
                        .id(("chmod-bit", row * 3 + col))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |p, _, _, cx| {
                            p.toggle_bit(bit);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .size(px(12.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(2.0))
                                .border_1()
                                .border_color(c(if on {
                                    color::ACCENT
                                } else {
                                    color::SEPARATOR_STRONG
                                }))
                                .when(on, |d| {
                                    d.bg(c(color::ACCENT)).child(icon(
                                        "check",
                                        10.0,
                                        color::ON_FILL,
                                    ))
                                }),
                        )
                        .child(*what),
                );
            }
            grid = grid.child(line);
        }
        Some(
            div()
                .flex_none()
                .mx_1()
                .px(px(8.0))
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .border_b_1()
                .border_color(c(color::SEPARATOR))
                .text_size(px(11.0))
                .text_color(c(color::TEXT_SECONDARY))
                .child(format!(
                    "{} {} ({})",
                    if zh { "文件权限" } else { "Permissions of" },
                    display_name(&ch.name),
                    perms_label(Some(ch.mode))
                ))
                .child(grid)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(if zh { "八进制" } else { "Octal" })
                        .child(
                            Self::field_row("files-chmod", &ch.field, focused, 6)
                                .max_w(px(80.0))
                                .font_family(theme::MONO_FONT)
                                .on_key_down(cx.listener(Self::chmod_key)),
                        )
                        .child(
                            text_button(
                                "files-chmod-apply",
                                tr(cx, "sftp-menu-apply", "Apply"),
                                true,
                            )
                            .on_click(cx.listener(
                                |p, _, window, cx| {
                                    p.apply_chmod(window, cx);
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            text_button(
                                "files-chmod-cancel",
                                tr(cx, "sftp-menu-cancel", "Cancel"),
                                false,
                            )
                            .on_click(cx.listener(
                                |p, _, window, cx| {
                                    p.chmod = None;
                                    window.focus(&p.list_focus, cx);
                                    cx.notify();
                                },
                            )),
                        ),
                ),
        )
    }

    fn create_dialog(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let field = self.new_folder.as_ref()?;
        let focused = field.focus.is_focused(window);
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 32.).clamp(180., 400.);
        let cols = ((width - 64.) / UI_CHAR_PX) as usize;
        let input = div()
            .id("files-new-folder")
            .debug_selector(|| "files-new-folder".into())
            .track_focus(&field.focus)
            // Its editing keys (Select All, clipboard, arrows) belong to the field, not the panel (BUG-057).
            .key_context("TextInput")
            .on_key_down(cx.listener(Self::folder_key))
            .on_action(cx.listener(|p, _: &crate::Paste, _, cx| {
                if let (Some(f), Some(text)) = (
                    p.new_folder.as_mut(),
                    cx.read_from_clipboard().and_then(|i| i.text()),
                ) {
                    f.insert(text.lines().next().unwrap_or_default());
                    cx.notify();
                }
            }))
            .w_full()
            .h(px(34.))
            .px(px(6.0))
            .flex()
            .items_center()
            .rounded(px(size::R_SM))
            .bg(c(color::APP))
            .border_1()
            .border_color(c(if focused {
                color::ACCENT
            } else {
                color::SEPARATOR_STRONG
            }))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(if field.text.is_empty() {
                color::TEXT_TERTIARY
            } else {
                color::TEXT
            }))
            .child(if field.text.is_empty() {
                div()
                    .flex()
                    .items_center()
                    .when(focused, |d| {
                        d.child(div().w(px(1.)).h(px(16.)).bg(c(color::TEXT)))
                    })
                    .child(self.name_hint(cx))
                    .into_any_element()
            } else {
                field.text_element(focused, cols)
            });
        let error = self.file_name_error(cx);
        let enabled = !field.text.trim().is_empty()
            && error.is_none()
            && !self.loading
            && self.conn == Conn::Ready;
        let (id, title, location) = if self.creating_file {
            (
                "new-file-dialog",
                tr(cx, "sftp-menu-file", "New file"),
                tr(cx, "sftp-new-location", "Create a file in $path"),
            )
        } else {
            (
                "new-folder-dialog",
                tr(cx, "sftp-menu-folder", "New folder"),
                tr(cx, "sftp-new-folder-location", "Create a folder in $path"),
            )
        };
        let subtitle = location.replace("$path", &display_name(&self.list.path));
        let dialog = div()
            .id(id)
            .debug_selector(move || id.into())
            .w(px(width))
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(16.))
            .rounded(px(12.))
            .bg(c(color::RAISED))
            .shadow(theme::elevation(2))
            .text_color(c(color::TEXT))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .id("new-file-location")
                            .text_size(px(13.))
                            .text_color(c(color::TEXT_SECONDARY))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .tooltip(tip(subtitle.clone(), &[]))
                            .child(subtitle),
                    ),
            )
            .child(input)
            .when_some(error, |d, msg| {
                d.child(
                    div()
                        .text_color(c(color::ERROR))
                        .text_size(px(12.))
                        .child(msg),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(12.))
                    .child(
                        text_button(
                            "new-file-cancel",
                            tr(cx, "sftp-menu-cancel", "Cancel"),
                            false,
                        )
                        .debug_selector(|| "new-file-cancel".into())
                        .h(px(28.))
                        .on_click(cx.listener(|p, _, window, cx| {
                            p.new_folder = None;
                            window.focus(&p.list_focus, cx);
                            cx.notify();
                        })),
                    )
                    .child(
                        text_button("new-file-submit", tr(cx, "sftp-new-create", "Create"), true)
                            .debug_selector(|| "new-file-submit".into())
                            .h(px(28.))
                            .when(!enabled, |d| d.opacity(0.55))
                            .when(enabled, |d| {
                                d.on_click(
                                    cx.listener(|p, _, window, cx| p.submit_name(window, cx)),
                                )
                            }),
                    ),
            );
        Some(Self::modal_overlay(window, dialog))
    }

    fn modal_overlay(window: &Window, dialog: impl IntoElement) -> gpui::AnyElement {
        let viewport = window.viewport_size();
        let overlay = div()
            .id("files-modal-overlay")
            .occlude()
            .w(viewport.width)
            .h(viewport.height)
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x00000066))
            .child(dialog);
        gpui::deferred(
            gpui::anchored()
                .position(gpui::point(px(0.), px(0.)))
                .child(overlay),
        )
        .priority(10)
        .into_any_element()
    }

    /// A centred message for the empty / error / disconnected / waiting states.
    fn state_message(
        icon_name: &'static str,
        icon_col: u32,
        title: String,
        lines: Vec<(String, bool)>,
    ) -> gpui::Div {
        let mut d = div()
            .px(px(20.0))
            .pt(px(28.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .text_size(px(size::UI_SECONDARY))
            .child(icon(icon_name, 24.0, icon_col))
            .child(
                div()
                    .pt(px(2.0))
                    .text_size(px(size::UI_TEXT))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c(color::TEXT))
                    .child(title),
            );
        for (line, mono) in lines {
            d = d.child(
                div()
                    .max_w_full()
                    .text_center()
                    .text_color(c(if mono {
                        color::TEXT_TERTIARY
                    } else {
                        color::TEXT_SECONDARY
                    }))
                    .when(mono, |d| {
                        d.font_family(theme::MONO_FONT).text_size(px(11.0))
                    })
                    .child(line),
            );
        }
        d
    }

    /// SCP mode: the typed path, Download / Upload, and the oldest "replace in place?" question.
    fn scp_body(
        &self,
        reason: &str,
        field_focused: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let ask = self.fc.read(cx).in_place.shown().cloned();
        let waiting = self.fc.read(cx).in_place.len();
        let cols = ((self.width.get().min(420.0) - 60.0) / MONO_CHAR_PX).max(8.0) as usize;
        let mut d = Self::state_message(
            "info",
            color::TEXT_TERTIARY,
            "SCP mode: no browsing".into(),
            vec![
                (
                    "This device has no SFTP, so its folders can't be listed. Files are copied one at a time over SCP."
                        .into(),
                    false,
                ),
                (
                    "Type a path on the device. Download copies that file into your Downloads folder; Upload sends the files you pick into that folder."
                        .into(),
                    false,
                ),
                ("The terminal is not affected.".into(), false),
                (reason.to_string(), true),
            ],
        );
        if let Some(field) = &self.scp_field {
            let empty = field.text.is_empty();
            d = d.child(
                div().pt(px(8.0)).w_full().max_w(px(420.0)).child(
                    div()
                        .id("files-scp-path")
                        .track_focus(&field.focus)
                        // Its editing keys (Select All, clipboard, arrows) belong to the field, not the panel (BUG-057).
                        .key_context("TextInput")
                        .on_key_down(cx.listener(Self::scp_key))
                        .on_action(cx.listener(|p, _: &crate::Paste, _, cx| {
                            if let (Some(f), Some(text)) = (
                                p.scp_field.as_mut(),
                                cx.read_from_clipboard().and_then(|i| i.text()),
                            ) {
                                f.insert(text.lines().next().unwrap_or_default());
                                cx.notify();
                            }
                        }))
                        .on_click(cx.listener(|p, _, window, cx| {
                            if let Some(f) = &p.scp_field {
                                window.focus(&f.focus, cx);
                            }
                            cx.stop_propagation();
                        }))
                        .h(px(24.0))
                        .px(px(6.0))
                        .flex()
                        .items_center()
                        .rounded(px(size::R_SM))
                        .bg(c(color::APP))
                        .border_1()
                        .border_color(c(if field_focused {
                            color::ACCENT
                        } else {
                            color::SEPARATOR_STRONG
                        }))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(size::UI_SECONDARY))
                        .cursor_text()
                        .map(|d| {
                            if empty && !field_focused {
                                d.text_color(c(color::TEXT_TERTIARY))
                                    .child("/path/on/device or flash:/image.bin")
                            } else {
                                d.text_color(c(color::TEXT))
                                    .child(field.text_element(field_focused, cols))
                            }
                        }),
                ),
            );
        }
        d = d.child(
            div()
                .pt(px(6.0))
                .flex()
                .gap(px(6.0))
                .child(
                    text_button(
                        "files-scp-download",
                        tr(cx, "sftp-menu-download", "Download"),
                        true,
                    )
                    .tooltip(tip(
                        tr(
                            cx,
                            "sftp-scp-download-tip",
                            "Copies the typed file into your Downloads folder",
                        ),
                        &["↵"],
                    ))
                    .on_click(cx.listener(|p, _, _, cx| p.scp_download(cx))),
                )
                .child(
                    text_button(
                        "files-scp-upload",
                        tr(cx, "sftp-scp-upload", "Upload files…"),
                        false,
                    )
                    .tooltip(tip(
                        tr(
                            cx,
                            "sftp-scp-upload-tip",
                            "Sends the files you pick into the typed folder",
                        ),
                        &[],
                    ))
                    .on_click(cx.listener(|p, _, _, cx| p.scp_upload(cx))),
                ),
        );
        if let Some(ask) = ask {
            let ask_id = ask.id;
            // No default button (UI_SPEC §5): replacing in place destroys the old file if the upload is interrupted.
            let mut lines = vec![(ask.target.clone(), true), (ask.reason.clone(), false)];
            if waiting > 1 {
                lines.push((
                    format!("{} more uploads wait for an answer.", waiting - 1),
                    false,
                ));
            }
            d = d.child(
                div()
                    .mt(px(12.0))
                    .p(px(10.0))
                    .w_full()
                    .max_w(px(420.0))
                    .rounded(px(size::R_SM))
                    .border_1()
                    .border_color(c(color::WARN))
                    .bg(c(color::RAISED))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        Self::state_message(
                            "warning",
                            color::WARN,
                            format!("Replace {} on {}?", ask.name, self.label),
                            lines,
                        )
                        .pt(px(0.0)),
                    )
                    .child(
                        div()
                            .pt(px(8.0))
                            .flex()
                            .gap(px(6.0))
                            .child(
                                text_button("files-scp-replace", "Replace in place", false)
                                    .on_click(cx.listener(move |p, _, _, cx| {
                                        p.fc.update(cx, |c, cx| c.replace_in_place(ask_id, cx));
                                    })),
                            )
                            .child(
                                text_button("files-scp-keep", "Keep the existing file", false)
                                    .on_click(cx.listener(move |p, _, _, cx| {
                                        p.fc.update(cx, |c, cx| c.keep_in_place(ask_id, cx));
                                    })),
                            ),
                    ),
            );
        }
        d.into_any_element()
    }

    fn scp_typed(&self) -> String {
        self.scp_field
            .as_ref()
            .map(|f| f.text.trim().to_string())
            .unwrap_or_default()
    }

    /// SCP mode: downloads the typed remote file into Downloads.
    fn scp_download(&mut self, cx: &mut Context<Self>) {
        let remote = self.scp_typed();
        if remote.is_empty() || remote.ends_with('/') || remote.ends_with(':') {
            self.notice = Some("Type the path of a file on the device to download it.".into());
            cx.notify();
            return;
        }
        let name = remote
            .rsplit(['/', ':'])
            .next()
            .unwrap_or(&remote)
            .to_string();
        self.notice = None;
        self.start_download(remote, name, 0, cx);
        cx.notify();
    }

    /// SCP mode: picks local files and uploads them into the typed remote folder.
    fn scp_upload(&mut self, cx: &mut Context<Self>) {
        let remote_dir = self.scp_typed();
        if remote_dir.is_empty() {
            self.notice = Some(
                "Type the folder on the device to upload into (for example /tmp or flash:).".into(),
            );
            cx.notify();
            return;
        }
        self.notice = None;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Upload".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = this.update(cx, |p, cx| {
                p.upload_paths(paths, remote_dir, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn scp_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.scp_field.as_mut() else {
            return;
        };
        match field.edit_key(ev, cx) {
            FieldKey::Ignored => return,
            FieldKey::Edited => {}
            FieldKey::Cancel => field.set_text(String::new()),
            FieldKey::Submit => self.scp_download(cx),
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn body(&self, focused: bool, scp_focused: bool, cx: &mut Context<Self>) -> gpui::AnyElement {
        match &self.conn {
            Conn::Scp(reason) => self.scp_body(reason, scp_focused, cx),
            Conn::Starting | Conn::Waiting => Self::state_message(
                "server",
                color::TEXT_TERTIARY,
                crate::i18n::text(cx, "ssh-auth-files-waiting", "Waiting for the terminal to sign in"),
                vec![(
                    crate::i18n::text(cx, "ssh-auth-files-reuse", "Files uses the same connection, so you won't be asked again."),
                    false,
                )],
            )
            .into_any_element(),
            Conn::Unavailable(reason) => {
                let can_retry = self.fc.read(cx).can_reconnect();
                Self::state_message(
                    "disconnected",
                    color::TEXT_TERTIARY,
                    crate::i18n::text(cx, "file-list-disconnected", "Files disconnected"),
                    vec![(
                        crate::reconnect::ReasonText::new(cx).describe_file_disconnect(reason),
                        false,
                    )],
                )
                .when(can_retry, |d| {
                    d.child(
                        div().pt(px(8.0)).child(
                            text_button("files-reconnect", crate::i18n::text(cx, "file-list-reconnect", "Reconnect"), true)
                                .tooltip(tip(
                                    crate::i18n::text(cx, "file-list-reuse", "Reuses the terminal's sign-in; it never asks again"),
                                    &[],
                                ))
                                .on_click(cx.listener(|p, _, _, cx| {
                                    p.reconnect(cx);
                                    cx.notify();
                                })),
                        ),
                    )
                })
                .into_any_element()
            }
            Conn::NoSftp(_) => Self::state_message(
                "info",
                color::TEXT_TERTIARY,
                crate::i18n::text(cx, "file-list-unsupported", "This device has no SFTP"),
                vec![
                    (
                        crate::i18n::text(cx, "file-list-device", "It doesn't offer file transfer, as usual for switches, routers and firewalls."),
                        false,
                    ),
                    (crate::i18n::text(cx, "file-list-works", "The terminal works as usual."), false),
                ],
            )
            .child(
                div().pt(px(8.0)).child(
                    text_button("files-retry", crate::i18n::text(cx, "file-list-again", "Try again"), false)
                        .tooltip(tip(crate::i18n::text(cx, "file-list-request", "Asks the server for SFTP again on the same connection"), &[]))
                        .on_click(cx.listener(|p, _, _, cx| {
                            p.reconnect(cx);
                            cx.notify();
                        })),
                ),
            )
            .into_any_element(),
            Conn::Unsupported(reason) => Self::state_message(
                "info",
                color::TEXT_TERTIARY,
                crate::i18n::text(cx, "file-list-unavailable", "Files aren't available for this tab yet"),
                vec![(reason.clone(), false)],
            )
            .into_any_element(),
            Conn::Ready => {
                if let Some((path, message)) = &self.error {
                    let denied = message.to_lowercase().contains("permission");
                    let has_listing = !self.list.path.is_empty();
                    let retry = path.clone();
                    let parent = parent_remote(path);
                    Self::state_message(
                        if denied { "lock" } else { "status-error" },
                        if denied { color::WARN } else { color::ERROR },
                        if denied {
                            crate::i18n::text(cx, "file-list-denied", "Permission denied")
                        } else {
                            crate::i18n::text(cx, "file-list-failed", "Couldn't open this folder")
                        },
                        vec![(path.clone(), true), (message.clone(), false)],
                    )
                    .child(
                        div()
                            .pt(px(8.0))
                            .flex()
                            .gap(px(8.0))
                            .child(
                                text_button("files-retry", crate::i18n::text(cx, "file-list-retry", "Retry"), true).on_click(cx.listener(
                                    move |p, _, _, cx| {
                                        p.navigate(retry.clone(), Pending::Browse, cx);
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(if has_listing {
                                text_button("files-back", crate::i18n::text(cx, "file-list-back", "Back"), false).on_click(cx.listener(
                                    |p, _, _, cx| {
                                        p.error = None;
                                        cx.notify();
                                    },
                                ))
                            } else {
                                text_button("files-parent", crate::i18n::text(cx, "file-list-parent", "Open parent"), false).on_click(
                                    cx.listener(move |p, _, _, cx| {
                                        p.navigate(parent.clone(), Pending::Browse, cx);
                                        cx.notify();
                                    }),
                                )
                            }),
                    )
                    .into_any_element()
                } else if self.list.view.is_empty() && !self.list.path.is_empty() && !self.loading {
                    let mut lines = vec![(crate::i18n::text(cx, "file-list-drop", "Drop files here to upload them."), false)];
                    if self.list.hidden_count > 0 && !self.list.show_hidden {
                        lines.insert(
                            0,
                            (
                                hidden_count(cx, self.list.hidden_count),
                                false,
                            ),
                        );
                    }
                    let show = self.list.hidden_count > 0 && !self.list.show_hidden;
                    let message = Self::state_message(
                        "folder",
                        color::TEXT_TERTIARY,
                        crate::i18n::text(cx, "file-list-empty", "This folder is empty"),
                        lines,
                    )
                    .when(show, |d| {
                        d.child(div().pt(px(8.0)).child(
                            text_button("files-show-hidden", crate::i18n::text(cx, "file-list-show", "Show hidden files"), false).on_click(
                                cx.listener(|p, _, _, cx| {
                                    p.toggle_hidden(cx);
                                    cx.notify();
                                }),
                            ),
                        ))
                    })
                    .into_any_element();
                    self.list.empty_with_parent_row(
                        "files-list",
                        Side::Remote,
                        focused,
                        self.width.get(),
                        message,
                        cx,
                    )
                } else {
                    self.list.list_element(
                        "files-list",
                        Side::Remote,
                        focused,
                        self.width.get(),
                        cx,
                    )
                }
            }
        }
    }

    fn footer(&self, cx: &App) -> impl IntoElement {
        let ready = self.conn == Conn::Ready && !self.list.path.is_empty();
        let n = self.list.view.len();
        let left = if !ready {
            String::new()
        } else {
            let count = crate::file_list::item_count(cx, n);
            if self.list.hidden_count > 0 && !self.list.show_hidden {
                format!("{count} · {}", hidden_count(cx, self.list.hidden_count))
            } else {
                count
            }
        };
        let right = if self.loading {
            crate::i18n::text(cx, "file-list-loading", "Loading…")
        } else {
            self.list
                .selected_entry()
                .filter(|e| !e.is_dir)
                .map(|e| human_size(e.size))
                .unwrap_or_default()
        };
        div()
            .h(px(FOOTER_H))
            .flex_none()
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(c(color::SEPARATOR))
            .text_size(px(11.0))
            .text_color(c(color::TEXT_TERTIARY))
            .child(left)
            .child(div().font_family(theme::MONO_FONT).child(right))
    }

    /// The modal question for the oldest conflict: what exists where (size and date on both sides), the four answers
    /// and "apply to all" for the rest of the batch. Nothing is replaced until a button is pressed.
    fn conflict_dialog(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let Some(CardId::Conflict(id) | CardId::FolderMerge(id)) = self.nav.id else {
            return None;
        };
        let tm = &self.fc.read(cx).transfers;
        let width = (f32::from(window.viewport_size().width) - 32.).clamp(180., 460.);
        let zh = language(cx) == Language::SimplifiedChinese;
        let card = &tm.conflicts.first()?.clone();
        let on = tm.apply_all;
        let waiting = tm.conflicts.len() - 1;
        if card.id != id {
            return None;
        }
        let rest = tm.batch_rest(card);
        let lines = if card.directory {
            folder_conflict_lines(card, &self.label, zh)
        } else if zh {
            let name = display_name(&card.name);
            let host = &self.label;
            let side = |label: &str, (bytes, time): (u64, Option<u32>)| {
                let date = if time.is_some() {
                    crate::file_list::modified_for_language(
                        time,
                        now_secs(),
                        Language::SimplifiedChinese,
                    )
                } else {
                    "日期未知".into()
                };
                format!("{label}：{} · {date}", human_size(bytes))
            };
            if card.upload {
                ConflictLines {
                    headline: format!("{host} 上已存在“{name}”"),
                    existing: side(host, card.remote),
                    incoming: side("从本机上传", card.local),
                }
            } else {
                ConflictLines {
                    headline: format!("本机已存在来自 {host} 的“{name}”"),
                    existing: side("本机", card.local),
                    incoming: side(&format!("从 {host} 下载"), card.remote),
                }
            }
        } else {
            conflict_lines(card, &self.label, now_secs())
        };
        let renamed = jettyterm_files::numbered(&card.name, 1);

        let mut d = div()
            .id("conflict-card")
            .debug_selector(|| "conflict-card".into())
            .track_focus(&self.nav.focus)
            .on_key_down(cx.listener(Self::card_key))
            .w(px(width))
            .max_h((window.viewport_size().height - px(24.)).max(px(100.)))
            .overflow_y_scroll()
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(12.))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(2))
            .text_color(c(color::TEXT))
            .text_size(px(size::UI_SECONDARY))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon("status-error", 14.0, color::WARN))
                    .when(self.is_prod(), |d| {
                        d.child(plate("PROD".into(), color::PROD, true))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c(color::TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(lines.headline),
                    ),
            )
            .child(
                // Where it goes, whole or shortened in the folder part only (the name always shows; a name wider
                // than the dialog wraps rather than hides). The full path is in the tooltip.
                div()
                    .id("conflict-target")
                    .font_family(theme::MONO_FONT)
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_TERTIARY))
                    .tooltip(tip(display_name(&card.target).into_owned(), &[]))
                    .child(conflict_target_line(card, card_path_cols(width - 10.))),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(lines.existing),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .child(lines.incoming),
            );
        if card.directory || card.edit {
            let buttons = div()
                .flex()
                .gap_2()
                .flex_wrap()
                .child(
                    self.card_button(
                        0,
                        CardAction::Skip,
                        tr(cx, "sftp-menu-skip", "Skip"),
                        true,
                        cx,
                    )
                    .debug_selector(|| "merge-skip".into()),
                )
                .child(
                    self.card_button(
                        1,
                        CardAction::Overwrite,
                        tr(cx, "sftp-menu-overwrite", "Overwrite"),
                        true,
                        cx,
                    )
                    .debug_selector(|| "merge-overwrite".into()),
                );
            return Some(Self::modal_overlay(
                window,
                d.child(buttons).child(self.card_hint(cx)),
            ));
        }
        d = d
            .child(
                div()
                    .pt(px(2.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        self.card_button(
                            0,
                            CardAction::Skip,
                            tr(cx, "sftp-menu-skip", "Skip"),
                            true,
                            cx,
                        )
                        .tooltip(tip(if zh { "保留已有文件，跳过本次传输（Esc）" } else { "Keep the existing file; nothing is written (Esc)" }, &[])),
                    )
                    .child(
                        self.card_button(
                            1,
                            CardAction::Rename,
                            tr(cx, "sftp-menu-rename", "Rename"),
                            true,
                            cx,
                        )
                        .tooltip(tip(
                            if zh { format!("保留两份，新文件另存为“{renamed}”或下一个可用名称") } else { format!(
                                "Keep both: save the new one as “{renamed}” (or the next free name)"
                            ) },
                            &[],
                        )),
                    )
                    .child(
                        self.card_button(
                            2,
                            CardAction::NewerOnly,
                            tr(cx, "sftp-menu-newer", "Newer only"),
                            true,
                            cx,
                        )
                        .tooltip(tip(
                            if zh { "仅在新文件较新时覆盖，否则跳过" } else { "Replace only if the new file is newer; otherwise skip" },
                            &[],
                        )),
                    )
                    .child(
                        self.card_button(
                            3,
                            CardAction::Overwrite,
                            tr(cx, "sftp-menu-overwrite", "Overwrite"),
                            true,
                            cx,
                        )
                        .tooltip(tip(
                            format!(
                                "{}{}", if zh { "仅覆盖此处显示的版本：" } else { "Replace only the displayed version of " },
                                display_name(&card.target)
                            ),
                            &[],
                        )),
                    ),
            )
            .child(self.card_hint(cx));
        if rest > 0 {
            d = d.child(
                div()
                    .id("conflict-apply-all")
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_SECONDARY))
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.fc.update(cx, |c, cx| c.toggle_apply_all(cx));
                    }))
                    .child(
                        div()
                            .size(px(12.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(2.0))
                            .border_1()
                            .border_color(c(if on {
                                color::ACCENT
                            } else {
                                color::SEPARATOR_STRONG
                            }))
                            .when(on, |d| d.bg(c(color::ACCENT)))
                            .when(on, |d| d.child(icon("check", 10.0, color::ON_FILL))),
                    )
                    .child(if zh && self.is_prod() {
                        format!("应用到本批其余 {rest} 项（A），生产环境仍需逐项确认覆盖")
                    } else if zh {
                        format!("应用到本批其余 {rest} 项（A），新批次会再次询问")
                    } else if self.is_prod() {
                        format!(
                            "Apply to the other {rest} in this batch (A); on PROD each overwrite is still asked"
                        )
                    } else {
                        format!("Apply to the other {rest} in this batch (A; asks again for a new batch)")
                    }),
            );
        }
        if waiting > 0 {
            d = d.child(
                div()
                    .text_size(px(11.0))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(if zh {
                        format!("另有 {waiting} 项等待处理")
                    } else {
                        format!("{waiting} more waiting")
                    }),
            );
        }
        Some(Self::modal_overlay(window, d))
    }

    fn transfers(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        // A snapshot of the shared queue (bounded: queue cap, 50 history rows), so listeners can borrow `cx`.
        let tm = self.fc.read(cx).transfers.clone();
        let zh = language(cx) == Language::SimplifiedChinese;
        if tm.active.is_empty() {
            self.transfer_tick = None;
        } else if self.transfer_tick.is_none() {
            self.transfer_tick = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let _ = this.update(cx, |p, cx| {
                    p.transfer_tick = None;
                    cx.notify();
                });
            }));
        }
        if tm.active.is_empty() && tm.history.is_empty() {
            return None;
        }
        let mut list = div().flex().flex_col();
        for t in &tm.active {
            let id = t.id;
            let frac = if t.total > 0 {
                (t.done as f32 / t.total as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let count = t.folder_count_label(zh);
            let bytes =
                if count.is_none() && t.sending_since.is_none() && t.total == 0 && t.done == 0 {
                    if zh { "等待中" } else { "Pending" }.to_string()
                } else {
                    transfer_bytes_label(t.done, t.total, frac)
                };
            list = list.child(
                div()
                    .px(px(10.0))
                    .py(px(4.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon(
                                if t.upload { "arrow-up" } else { "arrow-down" },
                                14.0,
                                color::TEXT_SECONDARY,
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(44.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(size::UI_SECONDARY))
                                    .text_color(c(color::TEXT))
                                    .child(t.name.clone()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .justify_end()
                                    .gap_x(px(8.))
                                    .text_size(px(11.0))
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(div().whitespace_nowrap().child(bytes))
                                    .when_some(count, |d, count| {
                                        d.child(
                                            div()
                                                .font_family(theme::MONO_FONT)
                                                .whitespace_nowrap()
                                                .child(count),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id(("cancel-transfer", id as usize))
                                    .size(px(20.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(c(color::HOVER)))
                                    .tooltip(tip(
                                        tr(cx, "sftp-transfer-cancel", "Cancel transfer"),
                                        &[],
                                    ))
                                    .on_click(cx.listener(move |p, _, _, cx| {
                                        p.cancel_transfer(id, cx);
                                        cx.notify();
                                    }))
                                    .child(icon("close", 12.0, color::TEXT_SECONDARY)),
                            ),
                    )
                    .child(
                        div()
                            .h(px(4.))
                            .w_full()
                            .rounded(px(1.0))
                            .bg(c(color::SEPARATOR))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(frac))
                                    .rounded(px(1.0))
                                    .bg(c(color::ACCENT)),
                            ),
                    )
                    .child({
                        let elapsed = transfer_clock(t.queued_at.elapsed().as_secs());
                        let sending_seconds =
                            t.sending_since.map(|start| start.elapsed().as_secs_f64());
                        let mut details = sending_seconds
                            .and_then(|seconds| transfer_speed(t.done, seconds, zh))
                            .map_or_else(String::new, |speed| format!("{speed} · "));
                        details.push_str(&if zh {
                            format!("已用 {elapsed}")
                        } else {
                            format!("Elapsed {elapsed}")
                        });
                        if let Some(eta) = sending_seconds
                            .and_then(|seconds| transfer_eta(t.done, t.total, seconds))
                        {
                            details.push_str(&if zh {
                                format!(" · 预计剩余 {eta}")
                            } else {
                                format!(" · ETA {eta}")
                            });
                        }
                        div()
                            .min_w_0()
                            .text_size(px(11.))
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(details)
                    }),
            );
        }
        for (i, f) in tm.history.iter().enumerate() {
            let (icon_name, icon_col) = match &f.outcome {
                Outcome::Done(..) => ("status-ok", color::OK),
                Outcome::Folder(_, summary) if summary.complete() => ("status-ok", color::OK),
                Outcome::Folder(..) => ("status-error", color::WARN),
                Outcome::Failed(_) => ("status-error", color::ERROR),
                Outcome::Skipped(_) | Outcome::DirectWritePending(_) => {
                    ("info", color::TEXT_TERTIARY)
                }
                Outcome::Cancelled => ("close", color::TEXT_TERTIARY),
            };
            let detail = f.outcome.detail(zh);
            let reveal = match &f.outcome {
                Outcome::Done(at, ..) | Outcome::Folder(at, ..) if !f.upload => {
                    Some(PathBuf::from(at))
                }
                _ => None,
            };
            let direction = match (f.upload, zh) {
                (true, true) => "上传",
                (false, true) => "下载",
                (true, false) => "Upload",
                (false, false) => "Download",
            };
            let full = if zh {
                format!("{direction} {}：{detail}", f.name)
            } else {
                format!("{direction} {}: {detail}", f.name)
            };
            list = list.child(
                div()
                    .id(("transfer-done", i))
                    .h(px(22.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(11.0))
                    .tooltip(tip(
                        if reveal.is_some() {
                            let hint =
                                tr(cx, "sftp-transfer-reveal", "Click to open in file manager");
                            format!("{full} — {hint}")
                        } else {
                            full
                        },
                        &[],
                    ))
                    .when_some(reveal, |d, path| {
                        d.cursor_pointer()
                            .hover(|s| s.bg(c(color::HOVER)))
                            .on_click(cx.listener(move |_, _, _, cx| cx.reveal_path(&path)))
                    })
                    .child(div().flex_none().child(icon(
                        if f.upload { "arrow-up" } else { "arrow-down" },
                        14.0,
                        color::TEXT_SECONDARY,
                    )))
                    .child(icon(icon_name, 14.0, icon_col))
                    .child({
                        let duration = if f.elapsed.as_secs() == 0 {
                            if zh { "<1 秒" } else { "<1s" }.to_string()
                        } else {
                            transfer_clock(f.elapsed.as_secs())
                        };
                        div()
                            .flex_none()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(if zh {
                                format!("耗时 {duration}")
                            } else {
                                format!("Total {duration}")
                            })
                    })
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(140.0))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(f.name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c(color::TEXT_TERTIARY))
                            .child(detail),
                    ),
            );
        }
        let active = tm.active.len();
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(c(color::SEPARATOR))
                .bg(c(color::SURFACE))
                .child(
                    div()
                        .h(px(FOOTER_H))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(if zh { "传输" } else { "TRANSFERS" })
                        .when(active > 0, |d| {
                            d.child(if zh {
                                format!("{active} 项进行中")
                            } else {
                                format!("{active} ACTIVE")
                            })
                        })
                        .child(div().flex_1())
                        .when(!tm.history.is_empty(), |d| {
                            d.child(
                                div()
                                    .id("transfers-clear")
                                    .px(px(6.0))
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_size(px(11.0))
                                    .hover(|s| s.bg(c(color::HOVER)).text_color(c(color::TEXT)))
                                    .on_click(cx.listener(|p, _, _, cx| {
                                        p.fc.update(cx, |c, cx| c.clear_history(cx));
                                    }))
                                    .child(if zh { "清空记录" } else { "Clear" }),
                            )
                        }),
                )
                .child(
                    div()
                        .id("transfers-list")
                        .max_h(px(150.0))
                        .overflow_y_scroll()
                        .pb(px(4.0))
                        .child(list),
                ),
        )
    }
}

impl Render for FilesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_card(window, cx);
        if self.text_search.is_some() {
            crate::remote_editor::sync_component_theme(window, cx);
        }
        let ready = self.conn == Conn::Ready;
        let width = self.width.clone();
        let entity = cx.entity().downgrade();
        let list_focused = self.list_focus.is_focused(window);
        let scp_focused = self
            .scp_field
            .as_ref()
            .is_some_and(|f| f.focus.is_focused(window));
        let current = self.list.path.clone();
        let show_list_chrome = ready && self.error.is_none() && self.text_search.is_none();
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .font_family(theme::UI_FONT)
            .text_size(px(size::UI_TEXT))
            // Measures the dock once per layout change (no per-frame work when the width is stable).
            .child(
                div().absolute().top_0().left_0().size_full().child(
                    canvas(
                        move |bounds, _, cx| {
                            let w = f32::from(bounds.size.width);
                            if (w - width.get()).abs() > 0.5 {
                                width.set(w);
                                let _ = entity.update(cx, |_, cx| cx.notify());
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                ),
            )
            .child(self.toolbar(cx))
            .child(self.path_row(window, cx))
            .children(self.notice_row(cx))
            .children(self.create_dialog(window, cx))
            .children(self.delete_dialog(window, cx))
            .children(self.conflict_dialog(window, cx))
            .children(self.chmod_confirm_row(cx))
            .children(self.chmod_row(window, cx))
            .children(self.hop_row())
            .when(show_list_chrome, |d| {
                d.child(self.list.column_headers(
                    Side::Remote,
                    Columns::for_width(self.width.get()),
                    cx,
                ))
            })
            .child(if let Some(search) = &self.text_search {
                search.render(ready, &self.label, cx).into_any_element()
            } else {
                div()
                    .id("files-list-area")
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|p, ev: &MouseDownEvent, window, cx| {
                            p.show_popup(None, ev, window, cx)
                        }),
                    )
                    .debug_selector(|| "files-list-area".into())
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .pt(px(2.0))
                    .track_focus(&self.list_focus)
                    .key_context("FilesList")
                    .on_key_down(cx.listener(Self::list_key))
                    .on_action(cx.listener(|p, _: &crate::Copy, _, cx| p.copy_path(cx)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|p, _: &MouseDownEvent, window, cx| {
                            window.focus(&p.list_focus, cx);
                            cx.notify();
                        }),
                    )
                    .when(ready, |d| {
                        d.drag_over::<ExternalPaths>(|s, _, _, _| {
                            s.border_1()
                                .border_dashed()
                                .border_color(c(color::ACCENT))
                                .bg(c(color::SELECTED).opacity(0.35))
                        })
                        .on_drop(cx.listener(
                            move |p, paths: &ExternalPaths, window, cx| {
                                // A drop is the user's action here: its questions may take the keyboard (S8.05).
                                window.focus(&p.list_focus, cx);
                                p.upload_paths(paths.paths().to_vec(), current.clone(), cx);
                                cx.notify();
                            },
                        ))
                    })
                    // A stale listing stays readable while the next one loads.
                    .when(self.loading, |d| d.opacity(0.6))
                    .child(self.body(list_focused, scp_focused, cx))
                    .into_any_element()
            })
            .when(self.text_search.is_none(), |d| {
                d.children(self.comparison_base_status(cx))
                    .children(self.folder_base_status(cx))
                    .child(self.footer(cx))
            })
            .children(self.transfers(cx))
            .children(self.popup_view(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_list::{Sort, SortKey, build_view, civil_from_days};
    use jettyterm_files::FileEntry;

    /// A keystroke from its `combo` form ("ctrl-a", "cmd-shift-left", "x"); a plain printable key types itself.
    fn stroke(combo: &str) -> gpui::Keystroke {
        let mut modifiers = Modifiers::default();
        let mut parts: Vec<&str> = combo.split('-').collect();
        let key = parts.pop().unwrap_or_default();
        for m in parts {
            match m {
                "ctrl" => modifiers.control = true,
                "alt" => modifiers.alt = true,
                "cmd" => modifiers.platform = true,
                "shift" => modifiers.shift = true,
                other => panic!("modifier {other}"),
            }
        }
        let typed = key.chars().count() == 1 && !modifiers.control && !modifiers.platform;
        gpui::Keystroke {
            modifiers,
            key: key.into(),
            key_char: typed.then(|| key.to_string()),
        }
    }

    /// BUG-057: F2, then Select All (⌘A / Ctrl+A), then typing replaces the old name instead of appending to it.
    #[test]
    fn select_all_then_typing_replaces_the_name() {
        let mut f = LineEdit::new("report.txt".into());
        f.caret = "report".len(); // F2 puts the caret before the extension
        assert_eq!(f.key(&stroke(keys::SELECT_ALL)), FieldKey::Edited);
        assert!(f.all_selected());
        assert_eq!(
            f.selection_display(40),
            "report.txt",
            "no caret while all is selected"
        );
        f.key(&stroke("n"));
        f.key(&stroke("e"));
        f.key(&stroke("w"));
        assert_eq!(f.text, "new");
        assert!(!f.all_selected());

        // Backspace / Delete clear a selection; a paste replaces it.
        for clear in ["backspace", "delete"] {
            let mut f = LineEdit::new("old-name".into());
            f.key(&stroke(keys::SELECT_ALL));
            f.key(&stroke(clear));
            assert_eq!((f.text.as_str(), f.caret), ("", 0), "{clear}");
        }
        let mut f = LineEdit::new("old-name".into());
        f.key(&stroke(keys::SELECT_ALL));
        f.insert("pasted");
        assert_eq!(f.text, "pasted");
    }

    #[test]
    fn caret_keys_end_the_selection_at_its_edges() {
        for (key, caret) in [
            ("left", 0),
            ("home", 0),
            ("up", 0),
            ("right", 8),
            ("end", 8),
        ] {
            let mut f = LineEdit::new("old-name".into());
            f.key(&stroke(keys::SELECT_ALL));
            assert_eq!(f.key(&stroke(key)), FieldKey::Edited);
            assert!(!f.all_selected(), "{key}");
            assert_eq!(f.caret, caret, "{key}");
            f.key(&stroke("x"));
            assert_eq!(f.text.len(), 9, "{key}: typing inserts, nothing replaced");
        }
        // Enter and Escape still submit and cancel with everything selected.
        let mut f = LineEdit::new("a".into());
        f.key(&stroke(keys::SELECT_ALL));
        assert_eq!(f.key(&stroke("enter")), FieldKey::Submit);
        assert_eq!(f.key(&stroke("escape")), FieldKey::Cancel);
    }

    #[test]
    fn copy_and_cut_take_the_selection_only() {
        let mut f = LineEdit::new("name.log".into());
        assert_eq!(
            f.take_selection(false),
            None,
            "nothing selected, nothing copied"
        );
        f.key(&stroke(keys::SELECT_ALL));
        assert_eq!(f.take_selection(false).as_deref(), Some("name.log"));
        assert_eq!(f.text, "name.log", "copy keeps the text");
        assert_eq!(f.take_selection(true).as_deref(), Some("name.log"));
        assert_eq!(f.text, "", "cut removes it");
        let mut empty = LineEdit::new(String::new());
        empty.key(&stroke(keys::SELECT_ALL));
        assert!(!empty.all_selected());
        assert_eq!(empty.take_selection(false), None);
    }

    /// The clipboard keys of a field per platform; the panel's own list keys never collide with them.
    #[test]
    fn field_clipboard_keys() {
        let (copy, cut, paste) = if cfg!(target_os = "macos") {
            ("cmd-c", "cmd-x", "cmd-v")
        } else {
            ("ctrl-c", "ctrl-x", "ctrl-v")
        };
        assert_eq!(clip_for(copy), Some(Clip::Copy));
        assert_eq!(clip_for(cut), Some(Clip::Cut));
        assert_eq!(clip_for(paste), Some(Clip::Paste));
        assert_eq!(clip_for(&combo(&stroke(paste))), Some(Clip::Paste));
        if !cfg!(target_os = "macos") {
            assert_eq!(clip_for("shift-insert"), Some(Clip::Paste));
            assert_eq!(clip_for("ctrl-insert"), Some(Clip::Copy));
            assert_eq!(clip_for("shift-delete"), Some(Clip::Cut));
        }
        assert_eq!(clip_for(keys::SELECT_ALL), None);
        assert_eq!(clip_for("x"), None);
        // A clipboard chord never types its letter into the field.
        let mut f = LineEdit::new("a".into());
        assert_eq!(f.key(&stroke(copy)), FieldKey::Ignored);
        assert_eq!(f.text, "a");
    }

    fn entry(name: &str, is_dir: bool, size: u64, mtime: u32) -> FileEntry {
        FileEntry {
            name: name.into(),
            is_dir,
            is_symlink: false,
            size,
            mtime: Some(mtime),
            permissions: Some(0o644),
        }
    }

    fn names(entries: &[FileEntry], view: &[usize]) -> Vec<String> {
        view.iter().map(|&i| entries[i].name.clone()).collect()
    }

    #[test]
    fn view_puts_folders_first_and_sorts_by_each_column() {
        let e = vec![
            entry("b.log", false, 300, 10),
            entry("Zeta", true, 0, 50),
            entry("a.txt", false, 100, 30),
            entry(".hidden", false, 999, 99),
            entry("alpha", true, 0, 20),
            entry("C.bin", false, 200, 20),
        ];
        let by = |key, ascending, hidden| {
            let (v, h) = build_view(&e, hidden, Sort { key, ascending });
            (names(&e, &v), h)
        };
        assert_eq!(
            by(SortKey::Name, true, false),
            (
                vec!["alpha", "Zeta", "a.txt", "b.log", "C.bin"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                1
            )
        );
        assert_eq!(
            by(SortKey::Name, false, false).0,
            vec!["Zeta", "alpha", "C.bin", "b.log", "a.txt"]
        );
        assert_eq!(
            by(SortKey::Size, false, false).0,
            vec!["Zeta", "alpha", "b.log", "C.bin", "a.txt"],
            "folders stay first; sizes biggest first"
        );
        assert_eq!(
            by(SortKey::Modified, false, true).0,
            vec!["Zeta", "alpha", ".hidden", "a.txt", "C.bin", "b.log"]
        );
        assert_eq!(by(SortKey::Name, true, true).1, 0);
    }

    #[test]
    fn sizes_are_short_and_human() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(4300), "4.2 KB");
        assert_eq!(human_size(187 << 20), "187 MB");
        assert_eq!(human_size(64 << 20), "64 MB");
        assert_eq!(human_size((13 << 30) / 10), "1.3 GB");
    }

    #[test]
    fn modified_is_relative_within_a_week_then_a_date() {
        let now = 1_764_000_000; // 2025-11-24
        assert_eq!(modified_label(Some(now as u32), now), "now");
        assert_eq!(modified_label(Some((now - 125) as u32), now), "2 min");
        assert_eq!(modified_label(Some((now - 3 * 3600) as u32), now), "3 h");
        assert_eq!(modified_label(Some((now - 6 * 86_400) as u32), now), "6 d");
        assert_eq!(modified_label(Some(1_700_000_000), now), "Nov 2023");
        assert_eq!(modified_label(Some(0), now), "Jan 1970");
        assert_eq!(
            modified_label(Some(1_750_000_000), now),
            "Jun 15",
            "same year: month and day"
        );
        assert_eq!(
            modified_label(Some((now + 86_400) as u32), now),
            "Nov 25",
            "future (clock skew) shows the date"
        );
        assert_eq!(modified_label(None, now), "");
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    #[test]
    fn permissions_render_like_ls() {
        assert_eq!(perms_label(Some(0o755)), "rwxr-xr-x");
        assert_eq!(perms_label(Some(0o100_644)), "rw-r--r--");
        assert_eq!(perms_label(Some(0o4755)), "rwsr-xr-x");
        assert_eq!(perms_label(Some(0o2750)), "rwxr-s---");
        assert_eq!(perms_label(Some(0o1777)), "rwxrwxrwt");
        assert_eq!(perms_label(Some(0o1666)), "rw-rw-rwT");
        assert_eq!(perms_label(None), "");
    }

    #[test]
    fn middle_ellipsis_keeps_both_ends_and_the_extension() {
        assert_eq!(middle_ellipsis("short.txt", 20), None);
        let s = middle_ellipsis("very_long_report_for_2026.tar.gz", 18).expect("shortened");
        assert_eq!(s.width(), 18);
        assert!(
            s.starts_with("very_lon") && s.ends_with(".tar.gz") && s.contains('…'),
            "{s}"
        );
        let wide = middle_ellipsis("日本語のとても長いファイル名.txt", 12).expect("shortened");
        assert!(wide.width() <= 12 && wide.ends_with(".txt"), "{wide}");
    }

    #[test]
    fn breadcrumbs_collapse_the_middle_and_keep_the_last() {
        let all = crumbs("/var/log/nginx");
        assert_eq!(
            all.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(),
            vec!["/", "/var", "/var/log", "/var/log/nginx"]
        );
        assert_eq!(fit_crumbs(&all, 1000.0), (1, false));
        let deep = crumbs("/srv/data/projects/customer-a/releases/2026/november/build-42");
        let (start, collapsed) = fit_crumbs(&deep, 260.0);
        assert!(collapsed && start > 1 && start < deep.len());
        let (start, _) = fit_crumbs(&deep, 10.0);
        assert_eq!(start, deep.len() - 1, "the last segment is always shown");
        assert_eq!(crumbs("/"), vec![("/".to_string(), "/".to_string())]);
    }

    #[test]
    fn typed_paths_resolve_against_home_and_current() {
        assert_eq!(
            resolve_typed_path("/etc", "/home/u", "/home/u").as_deref(),
            Some("/etc")
        );
        assert_eq!(
            resolve_typed_path("~", "/tmp", "/home/u").as_deref(),
            Some("/home/u")
        );
        assert_eq!(
            resolve_typed_path("~/logs", "/tmp", "/home/u/").as_deref(),
            Some("/home/u/logs")
        );
        assert_eq!(
            resolve_typed_path("sub", "/", "/home/u").as_deref(),
            Some("/sub")
        );
        assert_eq!(resolve_typed_path("", "/", "/"), None);
        assert_eq!(resolve_typed_path("a\0b", "/", "/"), None);
    }

    #[test]
    fn platform_shortcuts_match_their_keystrokes() {
        for k in [
            keys::PARENT,
            keys::OPEN,
            keys::REFRESH,
            keys::EDIT_PATH,
            keys::NEW_FOLDER,
            keys::TOGGLE_HIDDEN,
            "enter",
            "f5",
            "backspace",
        ] {
            let ks = gpui::Keystroke::parse(k).expect("parse");
            assert_eq!(combo(&ks), k);
        }
        if cfg!(target_os = "macos") {
            assert_eq!(keys::PARENT, "cmd-up");
        } else {
            assert_eq!((keys::PARENT, keys::REFRESH), ("alt-up", "ctrl-r"));
        }
    }

    #[test]
    fn selection_display_shows_the_end_of_a_long_name() {
        let f = LineEdit::new("项目/very-long-file.yaml".into());
        assert_eq!(f.selection_display(12), "…-file.yaml");
    }

    #[test]
    fn terminal_folder_is_used_only_on_the_bound_host() {
        let wd = |host: &str, path: &str| WorkingDir {
            host: host.into(),
            path: path.into(),
        };
        let bound = vec!["10.0.0.5".to_string()];
        assert_eq!(term_folder(None, &bound), TermFolder::Unknown);
        // Connected by IP: the shell's name only matches once `hostname` on the server is known.
        let here = wd("web01", "/var/log");
        assert_eq!(
            term_folder(Some(&here), &bound),
            TermFolder::Elsewhere("web01")
        );
        let bound = vec!["10.0.0.5".to_string(), "web01".to_string()];
        assert_eq!(
            term_folder(Some(&here), &bound),
            TermFolder::Here("/var/log")
        );
        // A nested ssh to another machine is never followed.
        let nested = wd("db02", "/root");
        assert_eq!(
            term_folder(Some(&nested), &bound),
            TermFolder::Elsewhere("db02")
        );
        let anonymous = wd("", "/tmp");
        assert_eq!(
            term_folder(Some(&anonymous), &bound),
            TermFolder::Elsewhere("")
        );
    }

    #[test]
    fn the_servers_own_hostname_replaces_a_typed_alias() {
        // Design review R1 M5: after `hostname` answers, an alias like "web01" no longer matches a nested web01.dev shell.
        assert_eq!(
            bound_after_hostname("web01", "web01.prod.example".into()),
            vec!["web01.prod.example".to_string()]
        );
        // An IP the user connected to stays valid next to the server's name.
        assert_eq!(
            bound_after_hostname("10.0.0.5", "web01".into()),
            vec!["web01".to_string(), "10.0.0.5".to_string()]
        );
        assert_eq!(
            bound_after_hostname("::1", "box".into()),
            vec!["box".to_string(), "::1".to_string()]
        );
        let bound = bound_after_hostname("10.0.0.5", "web01".into());
        let short = WorkingDir {
            host: "10".into(),
            path: "/x".into(),
        };
        assert_eq!(
            term_folder(Some(&short), &bound),
            TermFolder::Elsewhere("10")
        );
    }

    #[test]
    fn cards_are_keyboard_operable_with_a_safe_default() {
        // Tab / arrows move, Enter / Space press, Escape cancels, A toggles apply-to-all.
        assert_eq!(nav_key("tab", false), NavKey::Move(1));
        assert_eq!(nav_key("tab", true), NavKey::Move(-1));
        assert_eq!(nav_key("right", false), NavKey::Move(1));
        assert_eq!(nav_key("left", false), NavKey::Move(-1));
        assert_eq!(nav_key("enter", false), NavKey::Press);
        assert_eq!(nav_key("space", false), NavKey::Press);
        assert_eq!(nav_key("escape", false), NavKey::Cancel);
        assert_eq!(nav_key("a", false), NavKey::ToggleAll);
        assert_eq!(nav_key("x", false), NavKey::Ignored);
        assert_eq!(move_selection(Some(3), 1, 4), Some(0), "wraps");
        assert_eq!(move_selection(Some(0), -1, 4), Some(3));
        assert_eq!(move_selection(None, 1, 2), Some(0));
        assert_eq!(move_selection(None, -1, 2), Some(1));
        // The first button of every card is the safe one (Escape presses it), and it is the default off PROD.
        for id in [CardId::Conflict(1), CardId::Delete(1), CardId::Chmod] {
            let first = card_actions(id)[0];
            assert!(!first.destructive(), "{id:?}");
            assert!(card_actions(id).iter().any(|a| a.destructive()), "{id:?}");
        }
        assert_eq!(default_selection(false), Some(0), "Enter = the safe button");
        assert_eq!(default_selection(true), None, "no Enter default on PROD");
    }

    #[test]
    fn prod_needs_a_second_deliberate_press_for_destructive_actions() {
        for action in [
            CardAction::Overwrite,
            CardAction::Delete,
            CardAction::ChmodApply,
        ] {
            assert_eq!(press_outcome(action, false, None), PressOutcome::Execute);
            assert_eq!(press_outcome(action, true, None), PressOutcome::Arm);
            assert_eq!(
                press_outcome(action, true, Some(action)),
                PressOutcome::Execute
            );
            // Arming one button doesn't arm another.
            assert_eq!(
                press_outcome(action, true, Some(CardAction::Skip)),
                PressOutcome::Arm
            );
        }
        for safe in [
            CardAction::Skip,
            CardAction::Rename,
            CardAction::NewerOnly,
            CardAction::Cancel,
        ] {
            assert_eq!(press_outcome(safe, true, None), PressOutcome::Execute);
        }
    }

    #[test]
    fn permissions_parse_as_octal_only() {
        assert_eq!(parse_octal("755"), Some(0o755));
        assert_eq!(parse_octal(" 0644 "), Some(0o644));
        assert_eq!(parse_octal("4755"), Some(0o4755));
        assert_eq!(parse_octal("888"), None);
        assert_eq!(parse_octal("77777"), None);
        assert_eq!(parse_octal(""), None);
        assert_eq!(parse_octal("rwx"), None);
    }

    #[test]
    fn transfer_time_uses_bytes_and_handles_missing_totals() {
        assert_eq!(transfer_eta(25, 100, 20.).as_deref(), Some("01:00"));
        assert_eq!(transfer_eta(0, 100, 10.), None);
        assert_eq!(transfer_eta(20, 0, 10.), None);
        assert_eq!(transfer_eta(100, 100, 10.), None);
        assert_eq!(transfer_clock(3661), "1:01:01");
    }

    #[test]
    fn transfer_bytes_label_shows_percentage_only_when_total_is_known() {
        assert_eq!(
            transfer_bytes_label(1 << 20, 4 << 20, 0.25),
            "1.0 MB / 4.0 MB · 25%"
        );
        assert_eq!(transfer_bytes_label(229 << 10, 0, 0.), "229 KB");
    }

    #[test]
    fn transfer_speed_uses_cumulative_bytes_without_requiring_a_total() {
        assert_eq!(transfer_speed(0, 3., true), None);
        assert_eq!(transfer_speed(1024, 0.5, true), None);
        assert_eq!(
            transfer_speed(4096, 2., true).as_deref(),
            Some("平均速度 2.0 KB/s")
        );
        assert_eq!(
            transfer_speed(4 << 20, 2., false).as_deref(),
            Some("Avg speed 2.0 MB/s")
        );
        assert_eq!(
            transfer_speed(4096, 4., true).as_deref(),
            Some("平均速度 1.0 KB/s")
        );
    }

    #[test]
    fn folder_download_conflict_names_the_local_destination_in_both_languages() {
        let card = ConflictCard {
            edit: false,
            directory: true,
            id: 1,
            name: "docs".into(),
            upload: false,
            target: "/Downloads/docs".into(),
            local: (0, None),
            remote: (0, None),
            folder: None,
        };
        let en = folder_conflict_lines(&card, "example.test", false);
        assert_eq!(
            en.headline,
            "Folder “docs” from example.test already exists on your computer"
        );
        assert!(en.existing.contains("all subfolders"));
        assert!(en.incoming.starts_with("Local-only files are kept."));
        let zh = folder_conflict_lines(&card, "example.test", true);
        assert_eq!(zh.headline, "本机已存在来自 example.test 的文件夹“docs”");
        assert!(zh.existing.contains("子目录"));
        assert!(zh.incoming.contains("选择跳过将不下载整个目录"));
    }

    #[test]
    fn conflict_cards_name_both_sides_and_the_host() {
        let now = 1_800_000_000u64;
        let card = ConflictCard {
            edit: false,
            directory: false,
            id: 1,
            name: "app.conf".into(),
            upload: true,
            target: "/etc/app.conf".into(),
            local: (2048, Some((now - 120) as u32)),
            remote: (10, None),
            folder: None,
        };
        let l = conflict_lines(&card, "root@web01:22", now);
        assert_eq!(l.headline, "“app.conf” already exists on root@web01:22");
        assert!(
            l.existing.starts_with("On root@web01:22: 10 B"),
            "{}",
            l.existing
        );
        assert!(l.existing.ends_with("date unknown"), "{}", l.existing);
        assert!(
            l.incoming
                .starts_with("Uploading from this computer: 2.0 KB"),
            "{}",
            l.incoming
        );
        let down = ConflictCard {
            upload: false,
            ..card
        };
        // S8.05 (BUG-043): a download names the host it comes from.
        let l = conflict_lines(&down, "root@web01:22", now);
        assert_eq!(
            l.headline,
            "“app.conf” from root@web01:22 already exists on your computer"
        );
        assert!(
            l.existing.starts_with("On this computer: 2.0 KB"),
            "{}",
            l.existing
        );
        assert!(
            l.incoming
                .starts_with("Downloading from root@web01:22: 10 B"),
            "{}",
            l.incoming
        );
    }

    /// Remote names are data: a bidi override in a file name can't reorder the card's question.
    #[test]
    fn conflict_cards_show_control_and_bidi_characters_in_names() {
        let card = ConflictCard {
            edit: false,
            directory: false,
            id: 1,
            name: "invoice\u{202E}fdp.exe".into(),
            upload: false,
            target: "/Users/me/Downloads/invoice\u{202E}fdp.exe".into(),
            local: (1, None),
            remote: (1, None),
            folder: None,
        };
        let l = conflict_lines(&card, "u@h:22", 0);
        assert!(!l.headline.contains('\u{202E}'), "{}", l.headline);
        assert!(!conflict_target_line(&card, 200).contains('\u{202E}'));
    }

    /// S8.05 (BUG-043): the destination keeps the file name whole and shortens only the folder part.
    #[test]
    fn the_conflict_destination_keeps_the_file_name_whole() {
        let card = ConflictCard {
            edit: false,
            directory: false,
            id: 1,
            name: "small.txt".into(),
            upload: false,
            target: "/Users/someone/Library/Mobile Documents/Downloads/2026/small.txt".into(),
            local: (1, None),
            remote: (1, None),
            folder: None,
        };
        // Fits: shown whole.
        assert_eq!(conflict_target_line(&card, 200), card.target);
        // A narrow dock: folder shortened in the middle, name whole, exactly the budget.
        let short = conflict_target_line(&card, 30);
        assert!(short.ends_with("/small.txt"), "{short}");
        assert!(short.starts_with("/Users"), "{short}");
        assert!(short.contains('…'), "{short}");
        assert_eq!(short.width(), 30, "{short}");
        // Narrower than the name plus a little folder: the name still shows whole.
        assert_eq!(conflict_target_line(&card, 12), "…/small.txt");
        assert_eq!(conflict_target_line(&card, 4), "…/small.txt");
        // Windows local paths split at backslashes too.
        let win = ConflictCard {
            target: r"C:\Users\someone\Downloads\nested\folder\report-final.xlsx".into(),
            ..card
        };
        let w = conflict_target_line(&win, 32);
        assert!(
            w.ends_with(r"\report-final.xlsx") && w.starts_with("C:"),
            "{w}"
        );
        // The dock's column budget grows with its width and never collapses.
        assert!(card_path_cols(600.0) > card_path_cols(300.0));
        assert_eq!(card_path_cols(0.0), 16);
    }

    /// S8.05 (BUG-043): Esc is the safe choice for every card, also while the keyboard is on the list.
    #[test]
    fn escape_in_the_list_answers_the_card_with_its_safe_button() {
        assert_eq!(list_escape(None), None, "no card: Esc clears the selection");
        assert_eq!(
            list_escape(Some(CardId::Conflict(7))),
            Some(CardAction::Skip)
        );
        assert_eq!(
            list_escape(Some(CardId::Delete(1))),
            Some(CardAction::Cancel)
        );
        assert_eq!(list_escape(Some(CardId::Chmod)), Some(CardAction::Cancel));
        for id in [CardId::Conflict(1), CardId::Delete(1), CardId::Chmod] {
            let safe = list_escape(Some(id)).expect("a card");
            assert!(!safe.destructive(), "{id:?}");
            // On PROD too, Esc acts at once: it never arms.
            assert_eq!(press_outcome(safe, true, None), PressOutcome::Execute);
            assert_eq!(conflict_choice(safe), ConflictChoice::Skip);
        }
    }

    /// The card's key hint promises Esc only where Esc reaches it; elsewhere it says how to get the keys.
    #[test]
    fn the_card_hint_says_where_the_keys_work() {
        for prod in [false, true] {
            assert!(card_hint_text(prod, true).contains("Esc is the safe choice"));
            let away = card_hint_text(prod, false);
            assert!(away.starts_with("Click the card"), "{away}");
        }
        assert!(card_hint_text(true, true).contains("second press on PROD"));
    }
}
