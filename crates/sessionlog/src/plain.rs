//! The "plain" log format: a received VT byte stream reduced to the text a reader sees, one line per line.
//!
//! What it does (line-oriented output: shells, `show` commands, `ls --color`, `git log`, progress bars):
//! - drops every escape sequence: CSI (colours, cursor keys, modes), OSC (titles, hyperlinks, cwd reports, ended by
//!   BEL or ST), DCS / SOS / PM / APC strings (ended by ST), two- and three-byte ESC sequences; CAN and SUB abort a
//!   sequence the way the VT parser does;
//! - keeps a model of the line being written, as rows of the pane's width ([`PlainText::set_columns`]) with a
//!   cursor, the terminal's pending wrap at the right margin and a soft-wrap flag per row, so it treats every byte the
//!   way the screen does: a line longer than the row continues on the next row and is still **one** line in the log
//!   (joined, like a copy of the screen); CR goes to the start of the cursor's row (`10%\r20%\r100%` logs `100%`, and
//!   readline's " \r" after a wrapped character no longer sends the rest of a command over the prompt); BS, TAB (to
//!   the next multiple of 8, kept as a tab character like the screen copy) and the cursor and line-editing CSIs shells
//!   use act on the cursor's row: EL (`K`), ECH (`X`), DCH (`P`), ICH (`@`), CUF (`C`), CUB (`D`), CHA (`G`,
//!   `` ` ``), CUU / CUD (`A` / `B`, within the line), ED below (`J`). Double-width characters take two cells and
//!   combining marks stay on their character (the VT engine's `unicode-width` tables);
//! - LF, VT, FF and NEL leave the line, unless the cursor is on a row the line wrapped into further up (readline
//!   moves down that way); then every row is written, wrapped rows joined; trailing blanks are trimmed, as in a screen
//!   copy; UTF-8 is decoded across chunk boundaries, invalid bytes become U+FFFD; other C0 controls (BEL …) and DEL
//!   are dropped.
//!
//! The recorded bash and zsh line-editing streams in the tests, and random line-editing streams, give exactly the
//! text of the real VT engine's screen and scrollback.
//!
//! Limits (documented, by design): it is not a terminal emulator. Full-screen programs (vim, top, menus that move
//! the cursor with CUP or scroll regions) and progress displays that move up into lines already written produce
//! their text fragments in the order they were sent, not a picture of the screen; use the "raw" format and replay it
//! for those. Without a width (0) lines never wrap and CR goes to the start of the line. A resize while a line is
//! written re-cuts that line at the new width (like the screen's reflow), unless the model holds more than one line
//! then; that line keeps the old width. A line longer than [`MAX_LINE`] cells is split into several lines, and at most
//! [`MAX_LINE`] combining marks are kept per line (the line model stays bounded).

use std::time::SystemTime;
use unicode_width::UnicodeWidthChar;

/// Most cells kept in the line model; a longer line is written in pieces of at most this size.
pub const MAX_LINE: usize = 16 * 1024;

/// Default tab stops every 8 columns.
const TAB: usize = 8;

/// The second cell of a double-width character; never written out.
const WIDE_TAIL: char = '\u{1}';

/// The blank a double-width character leaves at the end of a row it doesn't fit in; never written out.
const WIDE_LEAD: char = '\u{2}';

/// [`WIDE_TAIL`] and [`WIDE_LEAD`] after a tab landed on them: still not written out, but blanks after them up to
/// the next tab stop belong to that tab, exactly as in the VT engine's screen copy.
const TAIL_TAB: char = '\u{3}';
const LEAD_TAB: char = '\u{4}';

fn is_tail(c: char) -> bool {
    matches!(c, WIDE_TAIL | TAIL_TAB)
}

fn is_lead(c: char) -> bool {
    matches!(c, WIDE_LEAD | LEAD_TAB)
}

/// A cell the screen copy leaves out.
fn is_filler(c: char) -> bool {
    matches!(c, WIDE_TAIL | WIDE_LEAD | TAIL_TAB | LEAD_TAB)
}

/// CSI parameters kept (more are ignored, as a VT parser does).
const MAX_PARAMS: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    /// ESC followed by intermediates (`ESC ( B`): waiting for the final byte.
    EscIntermediate,
    Csi,
    Osc,
    /// ESC seen inside an OSC: `\` ends it, anything else starts a new escape.
    OscEsc,
    /// DCS / SOS / PM / APC body, ended by ST.
    Str,
    StrEsc,
}

/// Streaming VT → text converter. Feed it chunks in order; it calls `emit` once per finished line.
pub struct PlainText {
    state: State,
    /// The line being written, as rows of `width` cells, flat: cell `row * width + col`. Cells past the end are
    /// blank. Only rows from the first row of the current line down are kept; what scrolled above was written out.
    cells: Vec<char>,
    /// One entry per row held: the row continues on the next one (it soft-wrapped). Never empty.
    wrapped: Vec<bool>,
    /// Zero-width characters (combining marks, variation selectors): (cell, arrival order, character).
    marks: Vec<(u32, u32, char)>,
    marks_seq: u32,
    /// The line has no tab, double-width or zero-width character: its text is its cells (the fast way out).
    simple: bool,
    /// The cursor: a cell index into `cells`' rows.
    pos: usize,
    /// A character was written in the last column: the next one goes to the next row first (DECAWM).
    pending: bool,
    /// Cells per row: the pane's columns, or [`MAX_LINE`] when unknown.
    width: usize,
    /// A width that waits for the end of the line (see [`PlainText::set_columns`]).
    next_width: Option<usize>,
    /// When the current line got its first byte.
    line_at: Option<SystemTime>,
    utf8: [u8; 4],
    utf8_len: usize,
    utf8_need: usize,
    params: [u16; MAX_PARAMS],
    nparams: usize,
    /// A digit was seen for the current parameter (or a separator closed it).
    param_open: bool,
    private: bool,
    intermediate: bool,
    out: String,
}

impl Default for PlainText {
    fn default() -> Self {
        Self::new()
    }
}

/// Cells per row for a pane `cols` wide (0: unknown, one row of [`MAX_LINE`] cells).
fn row_width(cols: u16) -> usize {
    match usize::from(cols) {
        0 => MAX_LINE,
        n => n.min(MAX_LINE),
    }
}

impl PlainText {
    pub fn new() -> PlainText {
        PlainText {
            state: State::Ground,
            cells: Vec::with_capacity(256),
            wrapped: vec![false],
            marks: Vec::new(),
            marks_seq: 0,
            simple: true,
            pos: 0,
            pending: false,
            width: MAX_LINE,
            next_width: None,
            line_at: None,
            utf8: [0; 4],
            utf8_len: 0,
            utf8_need: 0,
            params: [0; MAX_PARAMS],
            nparams: 0,
            param_open: false,
            private: false,
            intermediate: false,
            out: String::with_capacity(256),
        }
    }

    /// The pane's width in columns (0: unknown, lines never wrap). Bytes fed afterwards wrap at this width. The line
    /// being written is re-cut at the new width, as the screen reflows it; when the model holds more than one line
    /// (rare: a row was un-wrapped by an erase), or the line would not fit the bounded model at the new width, the
    /// new width applies from the next line on.
    pub fn set_columns(&mut self, cols: u16) {
        let w = row_width(cols);
        if w == self.width {
            self.next_width = None;
            return;
        }
        let one_line = self.wrapped[..self.wrapped.len() - 1].iter().all(|&r| r);
        let cap = (MAX_LINE / w) * w;
        if !one_line || self.cells.len() > cap || self.pos >= cap {
            self.next_width = Some(w);
            return;
        }
        self.next_width = None;
        self.width = w;
        if self.pending && !(self.pos + 1).is_multiple_of(w) {
            self.pending = false;
            self.pos += 1;
        }
        let rows = self.cells.len().div_ceil(w).max(self.pos / w + 1);
        self.wrapped.clear();
        self.wrapped.resize(rows, true);
        self.wrapped[rows - 1] = false;
    }

    /// Converts `bytes` (received at `at`). `emit(line, started_at)` gets each finished line without its newline.
    pub fn feed(&mut self, bytes: &[u8], at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        for &b in bytes {
            self.byte(b, at, emit);
        }
    }

    /// Emits the unfinished line, if it has any text (end of the log).
    pub fn finish(&mut self, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        if self.utf8_need > 0 {
            self.utf8_need = 0;
            self.utf8_len = 0;
            self.put('\u{FFFD}', at, emit);
        }
        if !self.marks.is_empty() || self.cells.iter().any(|&c| c != ' ') {
            self.newline(at, emit);
        }
        self.reset_line();
    }

    /// Drops the unfinished line and any half-read sequence (after a gap in the stream).
    pub fn reset(&mut self) {
        self.state = State::Ground;
        self.utf8_need = 0;
        self.utf8_len = 0;
        self.reset_line();
    }

    fn reset_line(&mut self) {
        self.cells.clear();
        self.wrapped.clear();
        self.wrapped.push(false);
        self.marks.clear();
        self.marks_seq = 0;
        self.simple = true;
        self.pos = 0;
        self.pending = false;
        self.line_at = None;
        if let Some(w) = self.next_width.take() {
            self.width = w;
        }
    }

    fn byte(&mut self, b: u8, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        // CAN / SUB abort any sequence; ESC starts a new one from (almost) anywhere.
        if matches!(b, 0x18 | 0x1A) {
            self.state = State::Ground;
            return;
        }
        match self.state {
            State::Ground => self.ground(b, at, emit),
            State::Esc => self.esc(b, at, emit),
            State::EscIntermediate => {
                if b == 0x1B {
                    self.state = State::Esc;
                } else if (0x30..=0x7E).contains(&b) {
                    self.state = State::Ground;
                } else if b < 0x20 {
                    self.control(b, at, emit);
                }
            }
            State::Csi => self.csi(b, at, emit),
            State::Osc => match b {
                0x07 => self.state = State::Ground,
                0x1B => self.state = State::OscEsc,
                _ => {}
            },
            State::OscEsc => {
                if b == b'\\' {
                    self.state = State::Ground;
                } else {
                    self.state = State::Esc;
                    self.esc(b, at, emit);
                }
            }
            State::Str => {
                if b == 0x1B {
                    self.state = State::StrEsc;
                }
            }
            State::StrEsc => {
                if b == b'\\' {
                    self.state = State::Ground;
                } else {
                    self.state = State::Esc;
                    self.esc(b, at, emit);
                }
            }
        }
    }

    fn ground(&mut self, b: u8, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        if self.utf8_need > 0 {
            if (0x80..0xC0).contains(&b) {
                self.utf8[self.utf8_len] = b;
                self.utf8_len += 1;
                if self.utf8_len == self.utf8_need {
                    let ch = std::str::from_utf8(&self.utf8[..self.utf8_len])
                        .ok()
                        .and_then(|s| s.chars().next())
                        .unwrap_or('\u{FFFD}');
                    self.utf8_need = 0;
                    self.utf8_len = 0;
                    self.put(ch, at, emit);
                }
                return;
            }
            // Truncated sequence: one replacement character, then the byte as itself.
            self.utf8_need = 0;
            self.utf8_len = 0;
            self.put('\u{FFFD}', at, emit);
        }
        match b {
            0x1B => self.state = State::Esc,
            0x00..=0x1F => self.control(b, at, emit),
            0x7F => {}
            0x20..=0x7E => {
                // Most output: a narrow character appended inside a row.
                let p = self.pos;
                if !self.pending && p == self.cells.len() && !(p + 1).is_multiple_of(self.width) {
                    self.cells.push(char::from(b));
                    self.pos = p + 1;
                    self.line_at.get_or_insert(at);
                } else {
                    self.put(char::from(b), at, emit);
                }
            }
            0xC2..=0xDF => self.utf8_start(b, 2),
            0xE0..=0xEF => self.utf8_start(b, 3),
            0xF0..=0xF4 => self.utf8_start(b, 4),
            _ => self.put('\u{FFFD}', at, emit),
        }
    }

    fn utf8_start(&mut self, b: u8, need: usize) {
        self.utf8[0] = b;
        self.utf8_len = 1;
        self.utf8_need = need;
    }

    fn control(&mut self, b: u8, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        match b {
            b'\r' => self.carriage_return(),
            b'\n' | 0x0B | 0x0C => self.linefeed(at, emit),
            0x08 => {
                self.pending = false;
                if self.col() > 0 {
                    self.pos -= 1;
                }
            }
            b'\t' => self.tab(at, emit),
            _ => {} // BEL, SO/SI, NUL …: nothing to show
        }
    }

    fn esc(&mut self, b: u8, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        self.state = State::Ground;
        match b {
            b'[' => {
                self.state = State::Csi;
                self.params = [0; MAX_PARAMS];
                self.nparams = 0;
                self.param_open = false;
                self.private = false;
                self.intermediate = false;
            }
            b']' => self.state = State::Osc,
            b'P' | b'X' | b'^' | b'_' => self.state = State::Str,
            0x1B => self.state = State::Esc,
            0x20..=0x2F => self.state = State::EscIntermediate,
            b'E' => {
                // NEL
                self.carriage_return();
                self.linefeed(at, emit);
            }
            0x00..=0x1F => {
                // A control inside an escape is executed; the escape continues.
                self.state = State::Esc;
                self.control(b, at, emit);
            }
            _ => {} // RIS, DECSC/DECRC, IND, RI, keypad modes …: nothing to log
        }
    }

    fn param(&self, i: usize, default: u16) -> usize {
        let n = if i < self.nparams { self.params[i] } else { 0 };
        usize::from(if n == 0 { default } else { n })
    }

    fn csi(&mut self, b: u8, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        match b {
            b'0'..=b'9' => {
                if self.nparams == 0 {
                    self.nparams = 1;
                }
                if self.nparams <= MAX_PARAMS {
                    let p = &mut self.params[self.nparams - 1];
                    *p = p.saturating_mul(10).saturating_add(u16::from(b - b'0'));
                }
                self.param_open = true;
            }
            b';' | b':' => {
                if self.nparams == 0 {
                    self.nparams = 1;
                }
                self.nparams = (self.nparams + 1).min(MAX_PARAMS + 1);
                self.param_open = false;
            }
            b'<'..=b'?' => self.private = true,
            0x20..=0x2F => self.intermediate = true,
            0x40..=0x7E => {
                self.state = State::Ground;
                self.nparams = self.nparams.min(MAX_PARAMS);
                if !self.private && !self.intermediate {
                    self.csi_final(b, at);
                }
            }
            0x1B => self.state = State::Esc,
            0x00..=0x1F => self.control(b, at, emit),
            _ => self.state = State::Ground, // not a valid CSI byte: the sequence is dropped
        }
    }

    // ---- the line model ------------------------------------------------------------------------------------------

    fn row(&self) -> usize {
        self.pos / self.width
    }

    fn col(&self) -> usize {
        self.pos % self.width
    }

    fn row_start(&self) -> usize {
        self.row() * self.width
    }

    /// Moves the cursor to `col` of its row (clamped to the last column); a pending wrap is dropped.
    fn set_col(&mut self, col: usize) {
        self.pos = self.row_start() + col.min(self.width - 1);
        self.pending = false;
    }

    fn csi_final(&mut self, f: u8, at: SystemTime) {
        let w = self.width;
        let (rs, col) = (self.row_start(), self.col());
        match f {
            b'K' => match self.param(0, 0) {
                // With a wrap pending the cursor is "past" the last column: nothing to its right (as the engine).
                0 if !self.pending => self.erase(self.pos, rs + w),
                1 => self.erase(rs, self.pos + 1),
                2 => self.erase(rs, rs + w),
                _ => {}
            },
            b'X' => self.erase(self.pos, self.pos + self.param(0, 1).min(w - col)),
            b'P' => self.delete_chars(self.param(0, 1)),
            b'@' => self.insert_blanks(self.param(0, 1)),
            b'C' => self.set_col(col.saturating_add(self.param(0, 1))),
            b'D' => self.set_col(col.saturating_sub(self.param(0, 1))),
            b'G' | b'`' => self.set_col(self.param(0, 1) - 1),
            b'A' => {
                // Up, but never above the line's first row: what is above was written out already.
                let row = self.row().saturating_sub(self.param(0, 1));
                self.pos = row * w + col;
                self.pending = false;
            }
            b'B' => {
                let row = (self.row() + self.param(0, 1)).min(self.wrapped.len() - 1);
                self.pos = row * w + col;
                self.pending = false;
            }
            b'J' if self.param(0, 0) == 0 => {
                // Erase below: the rest of this row and every row under it.
                self.truncate(self.pos);
                let row = self.row();
                self.wrapped.truncate(row + 1);
                self.wrapped[row] = false;
            }
            _ => {} // SGR, cursor position, scroll regions, modes …
        }
        if self.line_at.is_none() && !self.cells.is_empty() {
            self.line_at = Some(at);
        }
    }

    fn carriage_return(&mut self) {
        self.pos = self.row_start();
        self.pending = false;
    }

    /// LF: down a row while the line has rows below the cursor (it wrapped into them), else the line is done.
    fn linefeed(&mut self, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        if self.row() + 1 < self.wrapped.len() {
            self.pos += self.width;
        } else {
            self.newline(at, emit);
        }
    }

    /// Soft wrap to the start of the next row (a new row of this line, or one it already has).
    fn wrap(&mut self, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        self.pending = false;
        let row = self.row();
        if (row + 2) * self.width > MAX_LINE {
            // The bounded model is full: write the line so far and go on with a new one.
            self.newline(at, emit);
            return;
        }
        self.wrapped[row] = true;
        if row + 1 == self.wrapped.len() {
            self.wrapped.push(false);
        }
        self.pos = (row + 1) * self.width;
    }

    fn tab(&mut self, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        if self.pending {
            // A tab after the last column only wraps (as the engine does).
            self.wrap(at, emit);
            return;
        }
        let p = self.pos;
        self.simple = false;
        if p >= self.cells.len() {
            self.pad_to(p);
            self.cells.push('\t');
        } else {
            // Only a blank cell takes the tab (the engine marks the blank half of a wide character too).
            self.cells[p] = match self.cells[p] {
                ' ' => '\t',
                WIDE_TAIL => TAIL_TAB,
                WIDE_LEAD => LEAD_TAB,
                c => c,
            };
        }
        self.line_at.get_or_insert(at);
        let col = self.col();
        self.set_col(((col / TAB) + 1) * TAB);
    }

    fn pad_to(&mut self, len: usize) {
        if self.cells.len() < len {
            self.cells.resize(len, ' ');
        }
    }

    fn put(&mut self, ch: char, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        let w = self.width;
        let cw = match ch.width() {
            _ if ch.is_ascii() => 1,
            Some(0) => return self.zero_width(ch, at),
            Some(2) if w >= 2 => {
                self.simple = false;
                2
            }
            _ => 1,
        };
        if self.pending {
            self.wrap(at, emit);
        }
        if cw == 2 && self.col() + 1 >= w {
            // A double-width character that doesn't fit leaves a blank at the margin and goes to the next row.
            self.write(WIDE_LEAD);
            self.wrap(at, emit);
        }
        self.line_at.get_or_insert(at);
        self.write(ch);
        if cw == 2 {
            self.pos += 1;
            self.write(WIDE_TAIL);
        }
        if self.col() + 1 < w {
            self.pos += 1;
        } else {
            self.pending = true;
        }
    }

    /// Writes one cell at the cursor (the cursor doesn't move).
    fn write(&mut self, ch: char) {
        let (p, w) = (self.pos, self.width);
        if p >= self.cells.len() {
            self.pad_to(p);
            self.cells.push(ch);
        } else {
            // Overwriting half of a double-width character blanks the other half, and the blank it left at the end
            // of the row above becomes an ordinary one (as on the screen).
            // (Exactly the engine's rule, which keys on the cell overwritten: a tail can outlive its character, erased
            // by EL or ECH, and still blanks the cell before it.)
            let old = self.cells[p];
            let (wide, tail) = (old.width() == Some(2), is_tail(old));
            if wide || tail {
                if wide && p % w < w - 1 {
                    if self.cells.get(p + 1).is_some_and(|&c| is_tail(c)) {
                        self.cells[p + 1] = ' ';
                    }
                } else if p % w > 0 {
                    self.cells[p - 1] = ' ';
                    self.drop_marks(p - 1, p);
                }
                if p % w <= 1 && p >= w {
                    let lead = p - p % w - 1;
                    if is_lead(self.cells[lead]) {
                        self.cells[lead] = ' ';
                    }
                }
            }
            self.cells[p] = ch;
            self.drop_marks(p, p + 1);
        }
        if p % w == w - 1 {
            // Writing the last column clears the row's wrap flag; the wrap that follows sets it again.
            let row = p / w;
            self.wrapped[row] = false;
        }
    }

    /// A combining mark or other zero-width character: it belongs to the character before the cursor.
    fn zero_width(&mut self, ch: char, at: SystemTime) {
        let mut c = if self.pending || self.col() == 0 {
            self.pos
        } else {
            self.pos - 1
        };
        if c % self.width > 0 && self.cells.get(c).is_some_and(|&x| is_tail(x)) {
            c -= 1;
        }
        if self.marks.len() >= MAX_LINE {
            return;
        }
        self.pad_to(c + 1);
        self.simple = false;
        self.marks.push((c as u32, self.marks_seq, ch));
        self.marks_seq = self.marks_seq.wrapping_add(1);
        self.line_at.get_or_insert(at);
    }

    /// Removes the zero-width characters of cells `from..to`.
    fn drop_marks(&mut self, from: usize, to: usize) {
        if !self.marks.is_empty() {
            self.marks
                .retain(|m| (m.0 as usize) < from || (m.0 as usize) >= to);
        }
    }

    /// Cells `from..to` (within one row) become blank.
    fn erase(&mut self, from: usize, to: usize) {
        let w = self.width;
        let row_end = from - from % w + w;
        let to = to.min(row_end);
        if to == row_end {
            self.wrapped[from / w] = false;
        }
        if to >= self.cells.len() {
            self.truncate(from);
        } else {
            for c in &mut self.cells[from..to] {
                *c = ' ';
            }
            self.drop_marks(from, to);
        }
    }

    fn truncate(&mut self, len: usize) {
        if len < self.cells.len() {
            self.cells.truncate(len);
        }
        self.drop_marks(len, usize::MAX);
    }

    /// DCH: the rest of the row moves left, blanks come in at the margin. As the VT engine does it, a count that
    /// reaches the margin blanks that many cells back from the margin, even left of the cursor: the log shows what
    /// the screen showed. The work is bounded by the row's stored cells.
    fn delete_chars(&mut self, n: usize) {
        let w = self.width;
        let (rs, col) = (self.row_start(), self.col());
        let count = n.min(w);
        if col + count >= w {
            self.erase(rs + w - count, rs + w);
            return;
        }
        let stored = self.cells.len().min(rs + w);
        if rs + col < stored {
            let seg = &mut self.cells[rs + col..stored];
            let k = count.min(seg.len());
            seg.rotate_left(k);
            let len = seg.len();
            for c in &mut seg[len - k..] {
                *c = ' ';
            }
            if !self.marks.is_empty() {
                let (from, gone) = (rs + col, rs + col + count);
                self.marks
                    .retain(|m| !(from..gone).contains(&(m.0 as usize)));
                for m in &mut self.marks {
                    if (gone..rs + w).contains(&(m.0 as usize)) {
                        m.0 -= count as u32;
                    }
                }
            }
        }
        // The margin cell was blanked: the row no longer wraps.
        self.wrapped[rs / w] = false;
    }

    /// ICH: blanks at the cursor push the rest of the row right; what passes the margin is lost. The row no longer
    /// wraps (the engine moves its last cell away). The work is bounded by the row's stored cells.
    fn insert_blanks(&mut self, n: usize) {
        let w = self.width;
        let (rs, col) = (self.row_start(), self.col());
        let count = n.min(w - col);
        let stored = self.cells.len().min(rs + w);
        if rs + col < stored {
            let end = (stored + count).min(rs + w);
            self.pad_to(end);
            let seg = &mut self.cells[rs + col..end];
            let k = count.min(seg.len());
            seg.rotate_right(k);
            for c in &mut seg[..k] {
                *c = ' ';
            }
            if !self.marks.is_empty() {
                let lost = rs + w - count;
                self.marks
                    .retain(|m| !(lost..rs + w).contains(&(m.0 as usize)));
                for m in &mut self.marks {
                    if (rs + col..lost).contains(&(m.0 as usize)) {
                        m.0 += count as u32;
                    }
                }
            }
        }
        self.wrapped[rs / w] = false;
    }

    /// Writes every row held (wrapped rows joined into one line, each un-wrapped row ending one) and starts a new
    /// line.
    fn newline(&mut self, at: SystemTime, emit: &mut impl FnMut(&str, SystemTime)) {
        let w = self.width;
        let stamp = self.line_at.unwrap_or(at);
        if !self.marks.is_empty() {
            self.marks.sort_unstable_by_key(|m| (m.0, m.1));
        }
        let mut mi = 0;
        let rows = self.wrapped.len();
        self.out.clear();
        for r in 0..rows {
            let from = r * w;
            let to = (from + w).min(self.cells.len());
            if self.simple {
                if from < to {
                    self.out.extend(&self.cells[from..to]);
                }
                if r + 1 == rows || !self.wrapped[r] {
                    emit(self.out.trim_end_matches(' '), stamp);
                    self.out.clear();
                }
                continue;
            }
            // As the screen copy: after a tab, blanks up to the next tab stop belong to the tab.
            let mut in_tab = false;
            for i in from..to.max(from) {
                let c = self.cells[i];
                let mut shown = !is_filler(c);
                if in_tab {
                    if (i - from).is_multiple_of(TAB) || !matches!(c, ' ' | WIDE_TAIL | WIDE_LEAD) {
                        in_tab = false;
                    } else {
                        shown = false;
                    }
                }
                if matches!(c, '\t' | TAIL_TAB | LEAD_TAB) {
                    in_tab = true;
                }
                if shown {
                    self.out.push(c);
                }
                while let Some(&(cell, _, z)) = self.marks.get(mi) {
                    if cell as usize > i {
                        break;
                    }
                    if shown && cell as usize == i {
                        self.out.push(z);
                    }
                    mi += 1;
                }
            }
            if r + 1 == rows || !self.wrapped[r] {
                emit(self.out.trim_end_matches([' ', '\t']), stamp);
                self.out.clear();
            }
        }
        self.reset_line();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(input: &[u8]) -> Vec<String> {
        let mut p = PlainText::new();
        let mut lines = Vec::new();
        let t = SystemTime::UNIX_EPOCH;
        p.feed(input, t, &mut |l, _| lines.push(l.to_string()));
        p.finish(t, &mut |l, _| lines.push(l.to_string()));
        lines
    }

    #[test]
    fn colours_titles_and_hyperlinks_leave_only_text() {
        let out = plain(
            b"\x1b]0;user@host: ~\x07\x1b[1;32muser@host\x1b[0m:\x1b[34m~\x1b[0m$ ls\r\n\
              \x1b[38;2;10;20;30mtruecolor\x1b[0m \x1b]8;;https://example.invalid/\x1b\\link\x1b]8;;\x1b\\\r\n",
        );
        assert_eq!(out, ["user@host:~$ ls", "truecolor link"]);
        for l in &out {
            assert!(!l.contains('\x1b'));
        }
    }

    #[test]
    fn carriage_return_overwrites_and_erase_in_line_truncates() {
        assert_eq!(plain(b"10%\r20%\r100%\r\n"), ["100%"]);
        assert_eq!(plain(b"downloading 99%\r\x1b[Kdone\r\n"), ["done"]);
        assert_eq!(plain(b"abcdef\r\x1b[2Kxy\n"), ["xy"]);
        assert_eq!(plain(b"abcdef\x1b[3D\x1b[1K!\n"), ["   !ef"]);
    }

    #[test]
    fn backspace_tab_and_line_editing() {
        assert_eq!(plain(b"pass\x08\x08ssword\r\n"), ["password"]);
        assert_eq!(plain(b"a\tb\r\n"), ["a\tb"]);
        assert_eq!(plain(b"abcdef\r\x1b[2C\x1b[2P\n"), ["abef"]);
        assert_eq!(plain(b"abef\r\x1b[2C\x1b[2@cd\n"), ["abcdef"]);
        assert_eq!(plain(b"abcdef\x1b[3G\x1b[2X\n"), ["ab  ef"]);
    }

    #[test]
    fn utf8_survives_chunk_boundaries_and_bad_bytes_are_replaced() {
        let text = "Привет, мир · 日本語 · ü\r\n".as_bytes();
        for split in 1..text.len() {
            let mut p = PlainText::new();
            let mut lines = Vec::new();
            let t = SystemTime::UNIX_EPOCH;
            p.feed(&text[..split], t, &mut |l, _| lines.push(l.to_string()));
            p.feed(&text[split..], t, &mut |l, _| lines.push(l.to_string()));
            assert_eq!(lines, ["Привет, мир · 日本語 · ü"], "split at {split}");
        }
        assert_eq!(plain(b"a\xffb\xe2\x82\n"), ["a\u{FFFD}b\u{FFFD}"]);
    }

    #[test]
    fn dcs_and_private_modes_and_cancelled_sequences_are_dropped() {
        assert_eq!(
            plain(b"\x1bP1$r0m\x1b\\\x1b[?2004hok\x1b[?2004l\x1b(B\x1b=\r\n"),
            ["ok"]
        );
        // CAN aborts the CSI; the rest is text again.
        assert_eq!(plain(b"\x1b[31\x18x\r\n"), ["x"]);
        // An unterminated OSC swallows text, exactly as on screen.
        assert_eq!(plain(b"a\x1b]0;title"), ["a"]);
    }

    #[test]
    fn line_model_is_bounded() {
        let long = vec![b'x'; MAX_LINE * 2 + 5];
        let out = plain(&long);
        assert_eq!(out.len(), 3);
        assert!(out.iter().all(|l| l.chars().count() <= MAX_LINE));
        let big_move = plain(b"\x1b[65535Cx\n");
        assert_eq!(big_move.len(), 1);
        assert!(big_move[0].len() <= MAX_LINE);
    }

    #[test]
    fn blank_lines_are_kept_and_counted() {
        assert_eq!(plain(b"a\r\n\r\n\nb\n"), ["a", "", "", "b"]);
    }
}

/// Throughput probe for the writer thread's converter (not run by default):
/// `cargo test --profile fast -p jettyterm-sessionlog --lib plain_throughput -- --ignored --nocapture`.
#[cfg(test)]
mod throughput {
    use super::*;
    use std::time::Instant;

    fn corpus() -> Vec<(&'static str, Vec<u8>)> {
        let mut text = Vec::new();
        let mut colour = Vec::new();
        let mut wrapped = Vec::new();
        let mut i = 0u64;
        while text.len() < 32 << 20 {
            i += 1;
            for w in 0..(6 + i % 20) {
                text.extend_from_slice(b"lorem ipsum ");
                if w % 3 == 0 {
                    text.extend_from_slice(format!("{i} ").as_bytes());
                }
            }
            text.extend_from_slice(b"\r\n");
        }
        while colour.len() < 32 << 20 {
            i += 1;
            colour.extend_from_slice(
                format!(
                    "\x1b[0m\x1b[01;34mdir{i}\x1b[0m  \x1b[01;32mrun{i}.sh\x1b[0m  notes.txt\r\n"
                )
                .as_bytes(),
            );
        }
        while wrapped.len() < 32 << 20 {
            // A 300-character line (wraps twice at 120 columns), then a prompt that readline wraps at the margin.
            wrapped.extend_from_slice(&[b'w'; 300]);
            wrapped.extend_from_slice(b"\r\n");
            wrapped.extend_from_slice(&[b'p'; 119]);
            wrapped.extend_from_slice(b"e \rcho one; echo two\r\n");
        }
        vec![
            ("plain text", text),
            ("colour ls", colour),
            ("wrapped", wrapped),
        ]
    }

    #[test]
    #[ignore = "throughput probe, run by hand"]
    fn plain_throughput() {
        for (name, data) in corpus() {
            let mut runs = Vec::new();
            for _ in 0..3 {
                let mut p = PlainText::new();
                p.set_columns(120);
                let mut n = 0usize;
                let t = SystemTime::UNIX_EPOCH;
                let start = Instant::now();
                for chunk in data.chunks(64 * 1024) {
                    p.feed(chunk, t, &mut |l, _| n += l.len());
                }
                let secs = start.elapsed().as_secs_f64();
                assert!(n > 0);
                runs.push(data.len() as f64 / secs / f64::from(1u32 << 20));
            }
            runs.sort_by(f64::total_cmp);
            println!(
                "{name}: {} MiB, median {:.0} MiB/s (runs {:.0?})",
                data.len() >> 20,
                runs[1],
                runs
            );
        }
    }
}
