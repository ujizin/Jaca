//! The multi-line text editor (textarea.go).

use std::collections::HashMap;

use crate::*;

/// TextArea is a multi-line plain text editor: the override body. Lines don't wrap; the view
/// scrolls to keep the cursor in sight. Shift with a movement key selects, and typing or deleting
/// replaces the selection.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextArea {
    pub lines: Vec<Vec<char>>,
    /// the cursor: a line and a position in it, 0..len
    pub row: i64,
    pub col: i64,
    /// the first line drawn
    pub top: i64,
    /// the first cell drawn
    pub left: i64,

    /// text is selected: from the anchor to the cursor
    pub selecting: bool,
    /// the anchor
    pub sel_row: i64,
    pub sel_col: i64,

    pub undo: Vec<TextSnapshot>,
    pub redo: Vec<TextSnapshot>,
    /// the kind of the last change, so a run of typing undoes as one step
    pub last_edit: String,
}

/// TextSnapshot is the text and cursor at one point, to go back to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextSnapshot {
    pub text: String,
    pub row: i64,
    pub col: i64,
}

/// UNDO_LIMIT bounds the undo history.
pub const UNDO_LIMIT: i64 = 200;

/// idx is a position as an index, for a position already known to be inside its list.
fn idx(i: i64) -> usize {
    usize::try_from(i).unwrap_or(0)
}

/// len64 is a list's length as a position.
fn len64<T>(v: &[T]) -> i64 {
    v.len() as i64
}

/// span is v[from..to] with both ends kept inside v (an empty slice when they cross).
fn span<T>(v: &[T], from: i64, to: i64) -> &[T] {
    let n = len64(v);
    let (from, to) = (from.clamp(0, n), to.clamp(0, n));
    if from >= to {
        return &[];
    }
    &v[idx(from)..idx(to)]
}

impl TextArea {
    /// line is line r, empty when there is none.
    fn line(&self, r: i64) -> &[char] {
        usize::try_from(r).ok().and_then(|r| self.lines.get(r)).map_or(&[], Vec::as_slice)
    }

    fn line_mut(&mut self, r: i64) -> Option<&mut Vec<char>> {
        usize::try_from(r).ok().and_then(|r| self.lines.get_mut(r))
    }

    fn line_count(&self) -> i64 {
        len64(&self.lines)
    }

    pub fn snapshot(&self) -> TextSnapshot {
        TextSnapshot { text: self.string(), row: self.row, col: self.col }
    }

    pub fn restore(&mut self, s: TextSnapshot) {
        self.set_text(&s.text);
        (self.row, self.col, self.selecting) = (s.row, s.col, false);
        self.ensure();
    }

    /// checkpoint records the text as an undo step before a change of the given kind. Consecutive
    /// changes of the same kind ("type", "delete") share one step; "" always starts a new one.
    pub fn checkpoint(&mut self, kind: &str) {
        if !kind.is_empty() && kind == self.last_edit {
            return;
        }
        self.undo.push(self.snapshot());
        let over = len64(&self.undo) - UNDO_LIMIT;
        if over > 0 {
            self.undo.drain(..idx(over));
        }
        self.redo.clear();
        self.last_edit = kind.to_string();
    }

    /// step_back undoes the last step; step_forward redoes it. Each reports whether there was one.
    pub fn step_back(&mut self) -> bool {
        let Some(last) = self.undo.pop() else { return false };
        self.redo.push(self.snapshot());
        self.restore(last);
        self.last_edit.clear();
        true
    }

    pub fn step_forward(&mut self) -> bool {
        let Some(next) = self.redo.pop() else { return false };
        self.undo.push(self.snapshot());
        self.restore(next);
        self.last_edit.clear();
        true
    }

    /// replace sets the whole text as one undoable step (Format).
    pub fn replace(&mut self, text: &str) {
        self.checkpoint("");
        self.set_text(text);
        (self.row, self.col, self.selecting) = (0, 0, false);
        self.last_edit.clear();
    }

    /// set loads a text to edit, with a fresh undo history.
    pub fn set(&mut self, text: &str) {
        self.set_text(text);
        (self.row, self.col, self.top, self.left, self.selecting) = (0, 0, 0, 0, false);
        self.undo.clear();
        self.redo.clear();
        self.last_edit.clear();
    }

    pub fn set_text(&mut self, text: &str) {
        self.lines = text.replace("\r\n", "\n").split('\n').map(|line| line.chars().collect()).collect();
    }

    /// string is the text (Go's String method).
    pub fn string(&self) -> String {
        let parts: Vec<String> = self.lines.iter().map(|line| line.iter().collect()).collect();
        parts.join("\n")
    }

    /// ensure keeps the area editable: at least one line, the cursor and the anchor inside the
    /// text.
    pub fn ensure(&mut self) {
        if self.lines.is_empty() {
            self.lines = vec![Vec::new()];
        }
        let last = self.line_count() - 1;
        self.row = self.row.min(last).max(0);
        self.col = self.col.min(len64(self.line(self.row))).max(0);
        self.sel_row = self.sel_row.min(last).max(0);
        self.sel_col = self.sel_col.min(len64(self.line(self.sel_row))).max(0);
    }

    /// selection is the selected range in reading order (r0, c0, r1, c1), None when nothing is
    /// selected.
    pub fn selection(&self) -> Option<(i64, i64, i64, i64)> {
        if !self.selecting || (self.sel_row == self.row && self.sel_col == self.col) {
            return None;
        }
        if self.sel_row < self.row || (self.sel_row == self.row && self.sel_col < self.col) {
            return Some((self.sel_row, self.sel_col, self.row, self.col));
        }
        Some((self.row, self.col, self.sel_row, self.sel_col))
    }

    /// selected_text is the selection's text, "" when there is none.
    pub fn selected_text(&self) -> String {
        let Some((r0, c0, r1, c1)) = self.selection() else { return String::new() };
        if r0 == r1 {
            return span(self.line(r0), c0, c1).iter().collect();
        }
        let first = self.line(r0);
        let mut parts: Vec<String> = vec![span(first, c0, len64(first)).iter().collect()];
        for r in r0 + 1..r1 {
            parts.push(self.line(r).iter().collect());
        }
        parts.push(span(self.line(r1), 0, c1).iter().collect());
        parts.join("\n")
    }

    /// delete_selection removes the selected text and leaves the cursor where it was. It reports
    /// whether there was a selection.
    pub fn delete_selection(&mut self) -> bool {
        let selection = self.selection();
        self.selecting = false;
        let Some((r0, c0, r1, c1)) = selection else { return false };
        if r0 < 0 || r1 >= self.line_count() {
            return false;
        }
        let first = self.line(r0);
        let mut joined: Vec<char> = span(first, 0, c0).to_vec();
        let last = self.line(r1);
        joined.extend_from_slice(span(last, c1, len64(last)));
        self.lines.splice(idx(r0)..=idx(r1), [joined]);
        (self.row, self.col) = (r0, c0);
        true
    }

    pub fn select_all(&mut self) {
        self.ensure();
        (self.selecting, self.sel_row, self.sel_col) = (true, 0, 0);
        self.row = self.line_count() - 1;
        self.col = len64(self.line(self.row));
    }

    pub fn insert(&mut self, r: char) {
        let col = self.col;
        let Some(line) = self.line_mut(self.row) else { return };
        let at = col.clamp(0, len64(line));
        line.insert(idx(at), r);
        self.col += 1;
    }

    pub fn newline(&mut self) {
        let (row, col) = (self.row, self.col);
        let Some(line) = self.line_mut(row) else { return };
        let at = idx(col.clamp(0, len64(line)));
        let rest = line.split_off(at);
        self.lines.insert(idx(row + 1), rest);
        (self.row, self.col) = (row + 1, 0);
    }
}

/// NavKey is a movement or delete key with its modifiers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NavKey {
    /// up, down, left, right, home, end, pgup, pgdn, delete
    pub dir: String,
    /// extends the selection
    pub shift: bool,
    /// by word (Alt or Ctrl)
    pub word: bool,
}

/// nav is a NavKey for dir with the given modifiers.
fn nav(dir: &str, shift: bool, word: bool) -> NavKey {
    NavKey { dir: dir.to_string(), shift, word }
}

/// decode_nav reads a cursor key as terminals send it: plain (ESC [ A), or with a modifier
/// (ESC [ 1 ; m A, ESC [ 5 ; m ~), where m is 2 for Shift, 3 Alt, 5 Ctrl and one more with
/// Shift. Alt+Left and Alt+Right also come as ESC b and ESC f.
pub fn decode_nav(k: &[u8]) -> Option<NavKey> {
    match k {
        b"\x1bb" => return Some(nav("left", false, true)),
        b"\x1bf" => return Some(nav("right", false, true)),
        _ => {}
    }
    if k.len() < 3 || k[0] != 0x1b || (k[1] != b'[' && k[1] != b'O') {
        return None;
    }
    let (body, final_) = (&k[2..k.len() - 1], k[k.len() - 1]);
    let (number, modifier): (&[u8], &[u8]) = match body.iter().position(|&b| b == b';') {
        Some(at) => (&body[..at], &body[at + 1..]),
        None => (body, b""),
    };
    let mut key = NavKey::default();
    match modifier {
        b"" | b"1" => {}
        b"2" => key.shift = true,
        b"3" | b"5" => key.word = true,
        b"4" | b"6" => (key.shift, key.word) = (true, true),
        _ => return None,
    }
    key.dir = match final_ {
        b'A' => "up",
        b'B' => "down",
        b'C' => "right",
        b'D' => "left",
        b'H' => "home",
        b'~' if number == b"1" || number == b"7" => "home",
        b'F' => "end",
        b'~' if number == b"4" || number == b"8" => "end",
        b'~' if number == b"5" => "pgup",
        b'~' if number == b"6" => "pgdn",
        b'~' if number == b"3" => "delete",
        _ => return None,
    }
    .to_string();
    Some(key)
}

pub fn is_word_rune(r: char) -> bool {
    r == '_' || is_letter_or_digit(r)
}

/// is_letter_or_digit is unicode.IsLetter(r) || unicode.IsDigit(r): the general categories L and
/// Nd, which Rust's char methods don't give apart (is_alphabetic takes in marks and Nl).
fn is_letter_or_digit(r: char) -> bool {
    let c = r as u32;
    if c < 0x80 {
        return r.is_ascii_alphanumeric();
    }
    WORD_RANGES
        .binary_search_by(|&(lo, hi)| {
            if hi < c {
                std::cmp::Ordering::Less
            } else if lo > c {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

impl TextArea {
    /// word_left and word_right are the cursor column a word away on the current line.
    pub fn word_left(&self) -> i64 {
        let (line, mut c) = (self.line(self.row), self.col.min(len64(self.line(self.row))));
        while c > 0 && !is_word_rune(line[idx(c - 1)]) {
            c -= 1;
        }
        while c > 0 && is_word_rune(line[idx(c - 1)]) {
            c -= 1;
        }
        c
    }

    pub fn word_right(&self) -> i64 {
        let (line, mut c) = (self.line(self.row), self.col.max(0));
        while c < len64(line) && !is_word_rune(line[idx(c)]) {
            c += 1;
        }
        while c < len64(line) && is_word_rune(line[idx(c)]) {
            c += 1;
        }
        c
    }

    /// move_ moves the cursor. With Shift the selection extends from where it started; without,
    /// any selection is dropped.
    pub fn move_(&mut self, key: &NavKey, page: i64) {
        if key.shift && !self.selecting {
            (self.selecting, self.sel_row, self.sel_col) = (true, self.row, self.col);
        } else if !key.shift {
            self.selecting = false;
        }
        let line_len = len64(self.line(self.row));
        match key.dir.as_str() {
            "up" => self.row -= 1,
            "down" => self.row += 1,
            "pgup" => self.row -= page.max(1),
            "pgdn" => self.row += page.max(1),
            "home" => self.col = 0,
            "end" => self.col = line_len,
            "left" => {
                if key.word && self.col > 0 {
                    self.col = self.word_left();
                } else if self.col > 0 {
                    self.col -= 1;
                } else if self.row > 0 {
                    self.row -= 1;
                    self.col = len64(self.line(self.row));
                }
            }
            "right" => {
                if key.word && self.col < line_len {
                    self.col = self.word_right();
                } else if self.col < line_len {
                    self.col += 1;
                } else if self.row < self.line_count() - 1 {
                    (self.row, self.col) = (self.row + 1, 0);
                }
            }
            _ => {}
        }
        self.row = self.row.min(self.line_count() - 1).max(0);
        self.col = self.col.min(len64(self.line(self.row))).max(0);
        self.last_edit.clear(); // moving the cursor ends a run of typing
    }
}

// The keys that undo and redo. A terminal keeps ⌘Z for itself by default, so Ctrl+Z is the undo
// key. When the terminal is set to pass ⌘ keys on, Herdr sends them to a pane in the Kitty
// keyboard form (ESC [ code ; 9 u, 10 with Shift), which is taken too.
pub fn is_undo_key(k: &[u8]) -> bool {
    k == [0x1a] || k == b"\x1b[122;9u"
}

pub fn is_redo_key(k: &[u8]) -> bool {
    k == [0x19] || k == b"\x1b[122;10u" || k == b"\x1b[90;10u"
}

impl TextArea {
    /// handle applies a key and reports whether the text changed.
    ///
    /// Text and pasted text (with its line breaks) insert, replacing a selection. Enter breaks the
    /// line. Backspace and Delete remove the selection, else a character; Alt+Backspace or Ctrl+W
    /// a word. The arrows, Home, End, PgUp and PgDn move, by word with Alt or Ctrl, and select
    /// with Shift. Tab indents (every selected line, when several are) and Shift+Tab takes a level
    /// off. Ctrl+A selects everything, Ctrl+E goes to the line's end. Ctrl+Z undoes, Ctrl+Y
    /// redoes. page is how many lines a page key moves.
    pub fn handle(&mut self, k: &[u8], page: i64) -> bool {
        self.ensure();
        let Some(&k0) = k.first() else { return false };
        if is_undo_key(k) {
            return self.step_back();
        }
        if is_redo_key(k) {
            return self.step_forward();
        }
        if let Some(key) = decode_nav(k) {
            if key.dir != "delete" {
                self.move_(&key, page);
                return false;
            }
            return self.remove(false, key.word);
        }
        if k0 == 0x1b {
            match k {
                b"\x1b[Z" => return self.shift(true),          // Shift+Tab
                b"\x1b\x7f" => return self.remove(true, true), // Alt+Backspace
                b"\x1b[97;9u" => {
                    // ⌘A, where the terminal passes it on
                    self.select_all();
                    self.last_edit.clear();
                }
                _ => {}
            }
            return false; // else a sequence this editor has no use for
        }
        if k.len() == 1 {
            match k0 {
                0x7f | 0x08 => return self.remove(true, false),
                0x17 => return self.remove(true, true), // Ctrl-W
                0x01 => {
                    // Ctrl-A
                    self.select_all();
                    self.last_edit.clear();
                    return false;
                }
                0x05 => {
                    // Ctrl-E
                    self.move_(&nav("end", false, false), page);
                    return false;
                }
                b'\t' => {
                    // Over several selected lines Tab indents them all; else it inserts a level at
                    // the cursor.
                    let (first, last) = self.block_rows();
                    if last > first {
                        return self.shift(false);
                    }
                }
                _ => {}
            }
        }
        // One typed character joins the run of typing before it; a line break, a paste or typing
        // over a selection is its own step.
        let mut kind = "type";
        if self.selection().is_some() || utf8_rune_count(k) != 1 || k0 < 0x20 {
            kind = "";
        }
        let (before, last_edit, steps) = (self.snapshot(), self.last_edit.clone(), self.undo.len());
        self.checkpoint(kind);
        self.delete_selection();
        let mut rest = k;
        while !rest.is_empty() {
            let (r, size) = utf8_decode_rune(rest);
            rest = rest.get(size.max(1)..).unwrap_or(&[]);
            let c = r as u32;
            if r == '\r' || r == '\n' {
                self.newline();
            } else if r == '\t' {
                for _ in 0..INDENT_WIDTH {
                    self.insert(' ');
                }
            } else if r == '\u{FFFD}' || c < 0x20 || c == 0x7f {
            } else {
                self.insert(r);
            }
        }
        if self.string() == before.text {
            // nothing was inserted after all
            self.undo.truncate(steps);
            self.last_edit = last_edit;
            return false;
        }
        true
    }

    /// remove deletes the selection if there is one; else the character before the cursor (back)
    /// or under it, or with word the word on that side. It reports whether the text changed.
    pub fn remove(&mut self, back: bool, word: bool) -> bool {
        if self.selection().is_some() {
            self.checkpoint("");
            self.delete_selection();
            self.last_edit.clear();
            return true;
        }
        self.selecting = false;
        let (row, col) = (self.row, self.col);
        if row < 0 || row >= self.line_count() {
            return false;
        }
        let line_len = len64(self.line(row));
        if back && col > 0 {
            self.checkpoint("delete");
            let from = if word { self.word_left() } else { col - 1 };
            if let Some(line) = self.line_mut(row) {
                let (from_at, to_at) = (from.clamp(0, line_len), col.clamp(0, line_len));
                if from_at < to_at {
                    line.drain(idx(from_at)..idx(to_at));
                }
            }
            self.col = from;
        } else if back && row > 0 {
            self.checkpoint("delete");
            let line = if row < self.line_count() { self.lines.remove(idx(row)) } else { Vec::new() };
            if let Some(prev) = self.line_mut(row - 1) {
                let prev_len = len64(prev);
                prev.extend(line);
                self.col = prev_len;
            }
            self.row -= 1;
        } else if !back && col < line_len {
            self.checkpoint("delete");
            let to = if word { self.word_right() } else { col + 1 };
            if let Some(line) = self.line_mut(row) {
                let (from_at, to_at) = (col.clamp(0, line_len), to.clamp(0, line_len));
                if from_at < to_at {
                    line.drain(idx(from_at)..idx(to_at));
                }
            }
        } else if !back && row < self.line_count() - 1 {
            self.checkpoint("delete");
            let next = self.lines.remove(idx(row + 1));
            if let Some(line) = self.line_mut(row) {
                line.extend(next);
            }
        } else {
            return false;
        }
        true
    }
}

/// INDENT_WIDTH is how many spaces Tab adds and Shift+Tab takes away.
pub const INDENT_WIDTH: i64 = 2;

impl TextArea {
    /// block_rows is the lines a block indent acts on: the selected ones (not a last line the
    /// selection only reaches the start of), else the cursor's.
    pub fn block_rows(&self) -> (i64, i64) {
        let Some((r0, _, mut r1, c1)) = self.selection() else { return (self.row, self.row) };
        if c1 == 0 && r1 > r0 {
            r1 -= 1;
        }
        (r0, r1)
    }

    /// shift moves the block's lines right by a level, or left by up to one (never past the
    /// text), keeping the cursor and the selection on the same text. It reports whether anything
    /// changed.
    pub fn shift(&mut self, out: bool) -> bool {
        let (first, last) = self.block_rows();
        let mut delta: HashMap<i64, i64> = HashMap::new();
        for r in first..=last {
            if !out {
                delta.insert(r, INDENT_WIDTH);
                continue;
            }
            let line = self.line(r);
            let mut n = 0;
            while n < INDENT_WIDTH && n < len64(line) && line[idx(n)] == ' ' {
                *delta.entry(r).or_insert(0) -= 1;
                n += 1;
            }
        }
        let changed = delta.values().any(|&d| d != 0);
        if !changed {
            return false;
        }
        self.checkpoint("");
        for (&r, &d) in &delta {
            let Some(line) = self.line_mut(r) else { continue };
            if d > 0 {
                let mut indented: Vec<char> = " ".repeat(idx(d)).chars().collect();
                indented.append(line);
                *line = indented;
            } else {
                let cut = idx((-d).min(len64(line)));
                line.drain(..cut);
            }
        }
        self.col = (self.col + delta.get(&self.row).copied().unwrap_or(0)).max(0);
        self.sel_col = (self.sel_col + delta.get(&self.sel_row).copied().unwrap_or(0)).max(0);
        self.last_edit.clear();
        true
    }

    /// cut removes the selection and returns its text, "" when there is none.
    pub fn cut(&mut self) -> String {
        let text = self.selected_text();
        if !text.is_empty() {
            self.remove(true, false);
        }
        text
    }

    /// at is the text position under a cell of the area as last drawn (0-based row and column).
    pub fn at(&mut self, row: i64, col: i64) -> (i64, i64) {
        self.ensure();
        let r = (self.top + row).min(self.line_count() - 1).max(0);
        let line = self.line(r);
        let mut c = len64(line);
        let mut cell = 0;
        for (i, &ch) in line.iter().enumerate() {
            if cell >= self.left + col {
                c = i as i64;
                break;
            }
            cell += rune_width(ch);
        }
        (r, c)
    }

    /// click puts the cursor at a cell of the area and drops the selection; drag_to extends a
    /// selection from there to another cell.
    pub fn click(&mut self, row: i64, col: i64) {
        (self.row, self.col) = self.at(row, col);
        self.selecting = false;
        self.last_edit.clear();
    }

    pub fn drag_to(&mut self, row: i64, col: i64) {
        if !self.selecting {
            (self.selecting, self.sel_row, self.sel_col) = (true, self.row, self.col);
        }
        (self.row, self.col) = self.at(row, col);
    }

    /// view draws the area w cells wide and h rows tall: the selection reversed, and when focused
    /// with nothing selected the cursor as a reversed cell.
    pub fn view(&mut self, w: i64, h: i64, focused: bool) -> Vec<String> {
        self.ensure();
        if w <= 0 || h <= 0 {
            return Vec::new();
        }
        // Keep the cursor inside the window.
        if self.row < self.top {
            self.top = self.row;
        }
        if self.row >= self.top + h {
            self.top = self.row - h + 1;
        }
        self.top = self.top.min((self.line_count() - h).max(0)).max(0);
        let cursor_cell = cell_width(&span(self.line(self.row), 0, self.col).iter().collect::<String>());
        if cursor_cell < self.left {
            self.left = cursor_cell;
        }
        if cursor_cell >= self.left + w {
            self.left = cursor_cell - w + 1;
        }
        let selection = self.selection();
        let selected = selection.is_some();
        let in_selection = |row: i64, col: i64| -> bool {
            let Some((r0, c0, r1, c1)) = selection else { return false };
            if row < r0 || row > r1 {
                return false;
            }
            (row > r0 || col >= c0) && (row < r1 || col < c1)
        };
        let mut out: Vec<String> = Vec::new();
        for i in self.top..self.top + h {
            if i >= self.line_count() {
                out.push(" ".repeat(idx(w)));
                continue;
            }
            let line = self.line(i);
            let mut b = String::new();
            let (mut cell, mut used) = (0, 0);
            let mut drew_cursor = false;
            for (j, &ch) in line.iter().enumerate() {
                let j = j as i64;
                let (mut r, mut rw) = (ch, rune_width(ch));
                if (r as u32) < 0x20 || r as u32 == 0x7f {
                    (r, rw) = (' ', 1);
                }
                if cell >= self.left && used + rw <= w {
                    let cursor = focused && !selected && i == self.row && j == self.col;
                    if cursor || in_selection(i, j) {
                        b.push_str(SGR_REV);
                        b.push(r);
                        b.push_str(SGR_RESET);
                        drew_cursor = drew_cursor || cursor;
                    } else {
                        b.push(r);
                    }
                    used += rw;
                }
                cell += rw;
            }
            // The end of a line: the cursor's cell there, or a selected line break.
            if used < w {
                let at_end = focused && !selected && i == self.row && !drew_cursor;
                if at_end || in_selection(i, len64(line)) {
                    b.push_str(SGR_REV);
                    b.push(' ');
                    b.push_str(SGR_RESET);
                    used += 1;
                }
            }
            b.push_str(&" ".repeat(idx((w - used).max(0))));
            out.push(b);
        }
        out
    }
}

impl std::fmt::Display for TextArea {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.string())
    }
}

/// WORD_RANGES are the letters (L) and decimal digits (Nd) of Go's unicode package, Unicode
/// 17.0.0, as inclusive ranges in order (generated with unicode.IsLetter and unicode.IsDigit).
#[rustfmt::skip]
const WORD_RANGES: &[(u32, u32)] = &[
    (0x30, 0x39), (0x41, 0x5A), (0x61, 0x7A), (0xAA, 0xAA), (0xB5, 0xB5), (0xBA, 0xBA), (0xC0, 0xD6),
    (0xD8, 0xF6), (0xF8, 0x2C1), (0x2C6, 0x2D1), (0x2E0, 0x2E4), (0x2EC, 0x2EC), (0x2EE, 0x2EE),
    (0x370, 0x374), (0x376, 0x377), (0x37A, 0x37D), (0x37F, 0x37F), (0x386, 0x386), (0x388, 0x38A),
    (0x38C, 0x38C), (0x38E, 0x3A1), (0x3A3, 0x3F5), (0x3F7, 0x481), (0x48A, 0x52F), (0x531, 0x556),
    (0x559, 0x559), (0x560, 0x588), (0x5D0, 0x5EA), (0x5EF, 0x5F2), (0x620, 0x64A), (0x660, 0x669),
    (0x66E, 0x66F), (0x671, 0x6D3), (0x6D5, 0x6D5), (0x6E5, 0x6E6), (0x6EE, 0x6FC), (0x6FF, 0x6FF),
    (0x710, 0x710), (0x712, 0x72F), (0x74D, 0x7A5), (0x7B1, 0x7B1), (0x7C0, 0x7EA), (0x7F4, 0x7F5),
    (0x7FA, 0x7FA), (0x800, 0x815), (0x81A, 0x81A), (0x824, 0x824), (0x828, 0x828), (0x840, 0x858),
    (0x860, 0x86A), (0x870, 0x887), (0x889, 0x88F), (0x8A0, 0x8C9), (0x904, 0x939), (0x93D, 0x93D),
    (0x950, 0x950), (0x958, 0x961), (0x966, 0x96F), (0x971, 0x980), (0x985, 0x98C), (0x98F, 0x990),
    (0x993, 0x9A8), (0x9AA, 0x9B0), (0x9B2, 0x9B2), (0x9B6, 0x9B9), (0x9BD, 0x9BD), (0x9CE, 0x9CE),
    (0x9DC, 0x9DD), (0x9DF, 0x9E1), (0x9E6, 0x9F1), (0x9FC, 0x9FC), (0xA05, 0xA0A), (0xA0F, 0xA10),
    (0xA13, 0xA28), (0xA2A, 0xA30), (0xA32, 0xA33), (0xA35, 0xA36), (0xA38, 0xA39), (0xA59, 0xA5C),
    (0xA5E, 0xA5E), (0xA66, 0xA6F), (0xA72, 0xA74), (0xA85, 0xA8D), (0xA8F, 0xA91), (0xA93, 0xAA8),
    (0xAAA, 0xAB0), (0xAB2, 0xAB3), (0xAB5, 0xAB9), (0xABD, 0xABD), (0xAD0, 0xAD0), (0xAE0, 0xAE1),
    (0xAE6, 0xAEF), (0xAF9, 0xAF9), (0xB05, 0xB0C), (0xB0F, 0xB10), (0xB13, 0xB28), (0xB2A, 0xB30),
    (0xB32, 0xB33), (0xB35, 0xB39), (0xB3D, 0xB3D), (0xB5C, 0xB5D), (0xB5F, 0xB61), (0xB66, 0xB6F),
    (0xB71, 0xB71), (0xB83, 0xB83), (0xB85, 0xB8A), (0xB8E, 0xB90), (0xB92, 0xB95), (0xB99, 0xB9A),
    (0xB9C, 0xB9C), (0xB9E, 0xB9F), (0xBA3, 0xBA4), (0xBA8, 0xBAA), (0xBAE, 0xBB9), (0xBD0, 0xBD0),
    (0xBE6, 0xBEF), (0xC05, 0xC0C), (0xC0E, 0xC10), (0xC12, 0xC28), (0xC2A, 0xC39), (0xC3D, 0xC3D),
    (0xC58, 0xC5A), (0xC5C, 0xC5D), (0xC60, 0xC61), (0xC66, 0xC6F), (0xC80, 0xC80), (0xC85, 0xC8C),
    (0xC8E, 0xC90), (0xC92, 0xCA8), (0xCAA, 0xCB3), (0xCB5, 0xCB9), (0xCBD, 0xCBD), (0xCDC, 0xCDE),
    (0xCE0, 0xCE1), (0xCE6, 0xCEF), (0xCF1, 0xCF2), (0xD04, 0xD0C), (0xD0E, 0xD10), (0xD12, 0xD3A),
    (0xD3D, 0xD3D), (0xD4E, 0xD4E), (0xD54, 0xD56), (0xD5F, 0xD61), (0xD66, 0xD6F), (0xD7A, 0xD7F),
    (0xD85, 0xD96), (0xD9A, 0xDB1), (0xDB3, 0xDBB), (0xDBD, 0xDBD), (0xDC0, 0xDC6), (0xDE6, 0xDEF),
    (0xE01, 0xE30), (0xE32, 0xE33), (0xE40, 0xE46), (0xE50, 0xE59), (0xE81, 0xE82), (0xE84, 0xE84),
    (0xE86, 0xE8A), (0xE8C, 0xEA3), (0xEA5, 0xEA5), (0xEA7, 0xEB0), (0xEB2, 0xEB3), (0xEBD, 0xEBD),
    (0xEC0, 0xEC4), (0xEC6, 0xEC6), (0xED0, 0xED9), (0xEDC, 0xEDF), (0xF00, 0xF00), (0xF20, 0xF29),
    (0xF40, 0xF47), (0xF49, 0xF6C), (0xF88, 0xF8C), (0x1000, 0x102A), (0x103F, 0x1049), (0x1050, 0x1055),
    (0x105A, 0x105D), (0x1061, 0x1061), (0x1065, 0x1066), (0x106E, 0x1070), (0x1075, 0x1081),
    (0x108E, 0x108E), (0x1090, 0x1099), (0x10A0, 0x10C5), (0x10C7, 0x10C7), (0x10CD, 0x10CD),
    (0x10D0, 0x10FA), (0x10FC, 0x1248), (0x124A, 0x124D), (0x1250, 0x1256), (0x1258, 0x1258),
    (0x125A, 0x125D), (0x1260, 0x1288), (0x128A, 0x128D), (0x1290, 0x12B0), (0x12B2, 0x12B5),
    (0x12B8, 0x12BE), (0x12C0, 0x12C0), (0x12C2, 0x12C5), (0x12C8, 0x12D6), (0x12D8, 0x1310),
    (0x1312, 0x1315), (0x1318, 0x135A), (0x1380, 0x138F), (0x13A0, 0x13F5), (0x13F8, 0x13FD),
    (0x1401, 0x166C), (0x166F, 0x167F), (0x1681, 0x169A), (0x16A0, 0x16EA), (0x16F1, 0x16F8),
    (0x1700, 0x1711), (0x171F, 0x1731), (0x1740, 0x1751), (0x1760, 0x176C), (0x176E, 0x1770),
    (0x1780, 0x17B3), (0x17D7, 0x17D7), (0x17DC, 0x17DC), (0x17E0, 0x17E9), (0x1810, 0x1819),
    (0x1820, 0x1878), (0x1880, 0x1884), (0x1887, 0x18A8), (0x18AA, 0x18AA), (0x18B0, 0x18F5),
    (0x1900, 0x191E), (0x1946, 0x196D), (0x1970, 0x1974), (0x1980, 0x19AB), (0x19B0, 0x19C9),
    (0x19D0, 0x19D9), (0x1A00, 0x1A16), (0x1A20, 0x1A54), (0x1A80, 0x1A89), (0x1A90, 0x1A99),
    (0x1AA7, 0x1AA7), (0x1B05, 0x1B33), (0x1B45, 0x1B4C), (0x1B50, 0x1B59), (0x1B83, 0x1BA0),
    (0x1BAE, 0x1BE5), (0x1C00, 0x1C23), (0x1C40, 0x1C49), (0x1C4D, 0x1C7D), (0x1C80, 0x1C8A),
    (0x1C90, 0x1CBA), (0x1CBD, 0x1CBF), (0x1CE9, 0x1CEC), (0x1CEE, 0x1CF3), (0x1CF5, 0x1CF6),
    (0x1CFA, 0x1CFA), (0x1D00, 0x1DBF), (0x1E00, 0x1F15), (0x1F18, 0x1F1D), (0x1F20, 0x1F45),
    (0x1F48, 0x1F4D), (0x1F50, 0x1F57), (0x1F59, 0x1F59), (0x1F5B, 0x1F5B), (0x1F5D, 0x1F5D),
    (0x1F5F, 0x1F7D), (0x1F80, 0x1FB4), (0x1FB6, 0x1FBC), (0x1FBE, 0x1FBE), (0x1FC2, 0x1FC4),
    (0x1FC6, 0x1FCC), (0x1FD0, 0x1FD3), (0x1FD6, 0x1FDB), (0x1FE0, 0x1FEC), (0x1FF2, 0x1FF4),
    (0x1FF6, 0x1FFC), (0x2071, 0x2071), (0x207F, 0x207F), (0x2090, 0x209C), (0x2102, 0x2102),
    (0x2107, 0x2107), (0x210A, 0x2113), (0x2115, 0x2115), (0x2119, 0x211D), (0x2124, 0x2124),
    (0x2126, 0x2126), (0x2128, 0x2128), (0x212A, 0x212D), (0x212F, 0x2139), (0x213C, 0x213F),
    (0x2145, 0x2149), (0x214E, 0x214E), (0x2183, 0x2184), (0x2C00, 0x2CE4), (0x2CEB, 0x2CEE),
    (0x2CF2, 0x2CF3), (0x2D00, 0x2D25), (0x2D27, 0x2D27), (0x2D2D, 0x2D2D), (0x2D30, 0x2D67),
    (0x2D6F, 0x2D6F), (0x2D80, 0x2D96), (0x2DA0, 0x2DA6), (0x2DA8, 0x2DAE), (0x2DB0, 0x2DB6),
    (0x2DB8, 0x2DBE), (0x2DC0, 0x2DC6), (0x2DC8, 0x2DCE), (0x2DD0, 0x2DD6), (0x2DD8, 0x2DDE),
    (0x2E2F, 0x2E2F), (0x3005, 0x3006), (0x3031, 0x3035), (0x303B, 0x303C), (0x3041, 0x3096),
    (0x309D, 0x309F), (0x30A1, 0x30FA), (0x30FC, 0x30FF), (0x3105, 0x312F), (0x3131, 0x318E),
    (0x31A0, 0x31BF), (0x31F0, 0x31FF), (0x3400, 0x4DBF), (0x4E00, 0xA48C), (0xA4D0, 0xA4FD),
    (0xA500, 0xA60C), (0xA610, 0xA62B), (0xA640, 0xA66E), (0xA67F, 0xA69D), (0xA6A0, 0xA6E5),
    (0xA717, 0xA71F), (0xA722, 0xA788), (0xA78B, 0xA7DC), (0xA7F1, 0xA801), (0xA803, 0xA805),
    (0xA807, 0xA80A), (0xA80C, 0xA822), (0xA840, 0xA873), (0xA882, 0xA8B3), (0xA8D0, 0xA8D9),
    (0xA8F2, 0xA8F7), (0xA8FB, 0xA8FB), (0xA8FD, 0xA8FE), (0xA900, 0xA925), (0xA930, 0xA946),
    (0xA960, 0xA97C), (0xA984, 0xA9B2), (0xA9CF, 0xA9D9), (0xA9E0, 0xA9E4), (0xA9E6, 0xA9FE),
    (0xAA00, 0xAA28), (0xAA40, 0xAA42), (0xAA44, 0xAA4B), (0xAA50, 0xAA59), (0xAA60, 0xAA76),
    (0xAA7A, 0xAA7A), (0xAA7E, 0xAAAF), (0xAAB1, 0xAAB1), (0xAAB5, 0xAAB6), (0xAAB9, 0xAABD),
    (0xAAC0, 0xAAC0), (0xAAC2, 0xAAC2), (0xAADB, 0xAADD), (0xAAE0, 0xAAEA), (0xAAF2, 0xAAF4),
    (0xAB01, 0xAB06), (0xAB09, 0xAB0E), (0xAB11, 0xAB16), (0xAB20, 0xAB26), (0xAB28, 0xAB2E),
    (0xAB30, 0xAB5A), (0xAB5C, 0xAB69), (0xAB70, 0xABE2), (0xABF0, 0xABF9), (0xAC00, 0xD7A3),
    (0xD7B0, 0xD7C6), (0xD7CB, 0xD7FB), (0xF900, 0xFA6D), (0xFA70, 0xFAD9), (0xFB00, 0xFB06),
    (0xFB13, 0xFB17), (0xFB1D, 0xFB1D), (0xFB1F, 0xFB28), (0xFB2A, 0xFB36), (0xFB38, 0xFB3C),
    (0xFB3E, 0xFB3E), (0xFB40, 0xFB41), (0xFB43, 0xFB44), (0xFB46, 0xFBB1), (0xFBD3, 0xFD3D),
    (0xFD50, 0xFD8F), (0xFD92, 0xFDC7), (0xFDF0, 0xFDFB), (0xFE70, 0xFE74), (0xFE76, 0xFEFC),
    (0xFF10, 0xFF19), (0xFF21, 0xFF3A), (0xFF41, 0xFF5A), (0xFF66, 0xFFBE), (0xFFC2, 0xFFC7),
    (0xFFCA, 0xFFCF), (0xFFD2, 0xFFD7), (0xFFDA, 0xFFDC), (0x10000, 0x1000B), (0x1000D, 0x10026),
    (0x10028, 0x1003A), (0x1003C, 0x1003D), (0x1003F, 0x1004D), (0x10050, 0x1005D), (0x10080, 0x100FA),
    (0x10280, 0x1029C), (0x102A0, 0x102D0), (0x10300, 0x1031F), (0x1032D, 0x10340), (0x10342, 0x10349),
    (0x10350, 0x10375), (0x10380, 0x1039D), (0x103A0, 0x103C3), (0x103C8, 0x103CF), (0x10400, 0x1049D),
    (0x104A0, 0x104A9), (0x104B0, 0x104D3), (0x104D8, 0x104FB), (0x10500, 0x10527), (0x10530, 0x10563),
    (0x10570, 0x1057A), (0x1057C, 0x1058A), (0x1058C, 0x10592), (0x10594, 0x10595), (0x10597, 0x105A1),
    (0x105A3, 0x105B1), (0x105B3, 0x105B9), (0x105BB, 0x105BC), (0x105C0, 0x105F3), (0x10600, 0x10736),
    (0x10740, 0x10755), (0x10760, 0x10767), (0x10780, 0x10785), (0x10787, 0x107B0), (0x107B2, 0x107BA),
    (0x10800, 0x10805), (0x10808, 0x10808), (0x1080A, 0x10835), (0x10837, 0x10838), (0x1083C, 0x1083C),
    (0x1083F, 0x10855), (0x10860, 0x10876), (0x10880, 0x1089E), (0x108E0, 0x108F2), (0x108F4, 0x108F5),
    (0x10900, 0x10915), (0x10920, 0x10939), (0x10940, 0x10959), (0x10980, 0x109B7), (0x109BE, 0x109BF),
    (0x10A00, 0x10A00), (0x10A10, 0x10A13), (0x10A15, 0x10A17), (0x10A19, 0x10A35), (0x10A60, 0x10A7C),
    (0x10A80, 0x10A9C), (0x10AC0, 0x10AC7), (0x10AC9, 0x10AE4), (0x10B00, 0x10B35), (0x10B40, 0x10B55),
    (0x10B60, 0x10B72), (0x10B80, 0x10B91), (0x10C00, 0x10C48), (0x10C80, 0x10CB2), (0x10CC0, 0x10CF2),
    (0x10D00, 0x10D23), (0x10D30, 0x10D39), (0x10D40, 0x10D65), (0x10D6F, 0x10D85), (0x10E80, 0x10EA9),
    (0x10EB0, 0x10EB1), (0x10EC2, 0x10EC7), (0x10F00, 0x10F1C), (0x10F27, 0x10F27), (0x10F30, 0x10F45),
    (0x10F70, 0x10F81), (0x10FB0, 0x10FC4), (0x10FE0, 0x10FF6), (0x11003, 0x11037), (0x11066, 0x1106F),
    (0x11071, 0x11072), (0x11075, 0x11075), (0x11083, 0x110AF), (0x110D0, 0x110E8), (0x110F0, 0x110F9),
    (0x11103, 0x11126), (0x11136, 0x1113F), (0x11144, 0x11144), (0x11147, 0x11147), (0x11150, 0x11172),
    (0x11176, 0x11176), (0x11183, 0x111B2), (0x111C1, 0x111C4), (0x111D0, 0x111DA), (0x111DC, 0x111DC),
    (0x11200, 0x11211), (0x11213, 0x1122B), (0x1123F, 0x11240), (0x11280, 0x11286), (0x11288, 0x11288),
    (0x1128A, 0x1128D), (0x1128F, 0x1129D), (0x1129F, 0x112A8), (0x112B0, 0x112DE), (0x112F0, 0x112F9),
    (0x11305, 0x1130C), (0x1130F, 0x11310), (0x11313, 0x11328), (0x1132A, 0x11330), (0x11332, 0x11333),
    (0x11335, 0x11339), (0x1133D, 0x1133D), (0x11350, 0x11350), (0x1135D, 0x11361), (0x11380, 0x11389),
    (0x1138B, 0x1138B), (0x1138E, 0x1138E), (0x11390, 0x113B5), (0x113B7, 0x113B7), (0x113D1, 0x113D1),
    (0x113D3, 0x113D3), (0x11400, 0x11434), (0x11447, 0x1144A), (0x11450, 0x11459), (0x1145F, 0x11461),
    (0x11480, 0x114AF), (0x114C4, 0x114C5), (0x114C7, 0x114C7), (0x114D0, 0x114D9), (0x11580, 0x115AE),
    (0x115D8, 0x115DB), (0x11600, 0x1162F), (0x11644, 0x11644), (0x11650, 0x11659), (0x11680, 0x116AA),
    (0x116B8, 0x116B8), (0x116C0, 0x116C9), (0x116D0, 0x116E3), (0x11700, 0x1171A), (0x11730, 0x11739),
    (0x11740, 0x11746), (0x11800, 0x1182B), (0x118A0, 0x118E9), (0x118FF, 0x11906), (0x11909, 0x11909),
    (0x1190C, 0x11913), (0x11915, 0x11916), (0x11918, 0x1192F), (0x1193F, 0x1193F), (0x11941, 0x11941),
    (0x11950, 0x11959), (0x119A0, 0x119A7), (0x119AA, 0x119D0), (0x119E1, 0x119E1), (0x119E3, 0x119E3),
    (0x11A00, 0x11A00), (0x11A0B, 0x11A32), (0x11A3A, 0x11A3A), (0x11A50, 0x11A50), (0x11A5C, 0x11A89),
    (0x11A9D, 0x11A9D), (0x11AB0, 0x11AF8), (0x11BC0, 0x11BE0), (0x11BF0, 0x11BF9), (0x11C00, 0x11C08),
    (0x11C0A, 0x11C2E), (0x11C40, 0x11C40), (0x11C50, 0x11C59), (0x11C72, 0x11C8F), (0x11D00, 0x11D06),
    (0x11D08, 0x11D09), (0x11D0B, 0x11D30), (0x11D46, 0x11D46), (0x11D50, 0x11D59), (0x11D60, 0x11D65),
    (0x11D67, 0x11D68), (0x11D6A, 0x11D89), (0x11D98, 0x11D98), (0x11DA0, 0x11DA9), (0x11DB0, 0x11DDB),
    (0x11DE0, 0x11DE9), (0x11EE0, 0x11EF2), (0x11F02, 0x11F02), (0x11F04, 0x11F10), (0x11F12, 0x11F33),
    (0x11F50, 0x11F59), (0x11FB0, 0x11FB0), (0x12000, 0x12399), (0x12480, 0x12543), (0x12F90, 0x12FF0),
    (0x13000, 0x1342F), (0x13441, 0x13446), (0x13460, 0x143FA), (0x14400, 0x14646), (0x16100, 0x1611D),
    (0x16130, 0x16139), (0x16800, 0x16A38), (0x16A40, 0x16A5E), (0x16A60, 0x16A69), (0x16A70, 0x16ABE),
    (0x16AC0, 0x16AC9), (0x16AD0, 0x16AED), (0x16B00, 0x16B2F), (0x16B40, 0x16B43), (0x16B50, 0x16B59),
    (0x16B63, 0x16B77), (0x16B7D, 0x16B8F), (0x16D40, 0x16D6C), (0x16D70, 0x16D79), (0x16E40, 0x16E7F),
    (0x16EA0, 0x16EB8), (0x16EBB, 0x16ED3), (0x16F00, 0x16F4A), (0x16F50, 0x16F50), (0x16F93, 0x16F9F),
    (0x16FE0, 0x16FE1), (0x16FE3, 0x16FE3), (0x16FF2, 0x16FF3), (0x17000, 0x18CD5), (0x18CFF, 0x18D1E),
    (0x18D80, 0x18DF2), (0x1AFF0, 0x1AFF3), (0x1AFF5, 0x1AFFB), (0x1AFFD, 0x1AFFE), (0x1B000, 0x1B122),
    (0x1B132, 0x1B132), (0x1B150, 0x1B152), (0x1B155, 0x1B155), (0x1B164, 0x1B167), (0x1B170, 0x1B2FB),
    (0x1BC00, 0x1BC6A), (0x1BC70, 0x1BC7C), (0x1BC80, 0x1BC88), (0x1BC90, 0x1BC99), (0x1CCF0, 0x1CCF9),
    (0x1D400, 0x1D454), (0x1D456, 0x1D49C), (0x1D49E, 0x1D49F), (0x1D4A2, 0x1D4A2), (0x1D4A5, 0x1D4A6),
    (0x1D4A9, 0x1D4AC), (0x1D4AE, 0x1D4B9), (0x1D4BB, 0x1D4BB), (0x1D4BD, 0x1D4C3), (0x1D4C5, 0x1D505),
    (0x1D507, 0x1D50A), (0x1D50D, 0x1D514), (0x1D516, 0x1D51C), (0x1D51E, 0x1D539), (0x1D53B, 0x1D53E),
    (0x1D540, 0x1D544), (0x1D546, 0x1D546), (0x1D54A, 0x1D550), (0x1D552, 0x1D6A5), (0x1D6A8, 0x1D6C0),
    (0x1D6C2, 0x1D6DA), (0x1D6DC, 0x1D6FA), (0x1D6FC, 0x1D714), (0x1D716, 0x1D734), (0x1D736, 0x1D74E),
    (0x1D750, 0x1D76E), (0x1D770, 0x1D788), (0x1D78A, 0x1D7A8), (0x1D7AA, 0x1D7C2), (0x1D7C4, 0x1D7CB),
    (0x1D7CE, 0x1D7FF), (0x1DF00, 0x1DF1E), (0x1DF25, 0x1DF2A), (0x1E030, 0x1E06D), (0x1E100, 0x1E12C),
    (0x1E137, 0x1E13D), (0x1E140, 0x1E149), (0x1E14E, 0x1E14E), (0x1E290, 0x1E2AD), (0x1E2C0, 0x1E2EB),
    (0x1E2F0, 0x1E2F9), (0x1E4D0, 0x1E4EB), (0x1E4F0, 0x1E4F9), (0x1E5D0, 0x1E5ED), (0x1E5F0, 0x1E5FA),
    (0x1E6C0, 0x1E6DE), (0x1E6E0, 0x1E6E2), (0x1E6E4, 0x1E6E5), (0x1E6E7, 0x1E6ED), (0x1E6F0, 0x1E6F4),
    (0x1E6FE, 0x1E6FF), (0x1E7E0, 0x1E7E6), (0x1E7E8, 0x1E7EB), (0x1E7ED, 0x1E7EE), (0x1E7F0, 0x1E7FE),
    (0x1E800, 0x1E8C4), (0x1E900, 0x1E943), (0x1E94B, 0x1E94B), (0x1E950, 0x1E959), (0x1EE00, 0x1EE03),
    (0x1EE05, 0x1EE1F), (0x1EE21, 0x1EE22), (0x1EE24, 0x1EE24), (0x1EE27, 0x1EE27), (0x1EE29, 0x1EE32),
    (0x1EE34, 0x1EE37), (0x1EE39, 0x1EE39), (0x1EE3B, 0x1EE3B), (0x1EE42, 0x1EE42), (0x1EE47, 0x1EE47),
    (0x1EE49, 0x1EE49), (0x1EE4B, 0x1EE4B), (0x1EE4D, 0x1EE4F), (0x1EE51, 0x1EE52), (0x1EE54, 0x1EE54),
    (0x1EE57, 0x1EE57), (0x1EE59, 0x1EE59), (0x1EE5B, 0x1EE5B), (0x1EE5D, 0x1EE5D), (0x1EE5F, 0x1EE5F),
    (0x1EE61, 0x1EE62), (0x1EE64, 0x1EE64), (0x1EE67, 0x1EE6A), (0x1EE6C, 0x1EE72), (0x1EE74, 0x1EE77),
    (0x1EE79, 0x1EE7C), (0x1EE7E, 0x1EE7E), (0x1EE80, 0x1EE89), (0x1EE8B, 0x1EE9B), (0x1EEA1, 0x1EEA3),
    (0x1EEA5, 0x1EEA9), (0x1EEAB, 0x1EEBB), (0x1FBF0, 0x1FBF9), (0x20000, 0x2A6DF), (0x2A700, 0x2B81D),
    (0x2B820, 0x2CEAD), (0x2CEB0, 0x2EBE0), (0x2EBF0, 0x2EE5D), (0x2F800, 0x2FA1D), (0x30000, 0x3134A),
    (0x31350, 0x33479),
];

// The expected values below were printed by the Go plugin (textarea.go) for the same inputs and
// editing sequences, so these tests pin the port to Go's behavior.
#[cfg(test)]
#[allow(clippy::type_complexity)]
mod tests {
    use super::*;

    /// AreaOp is one step of an editing script.
    #[derive(Debug, Clone, Copy)]
    enum AreaOp {
        Key(&'static [u8], i64),
        Click(i64, i64),
        Drag(i64, i64),
        View(i64, i64, bool),
        At(i64, i64),
        Set(&'static str),
        Replace(&'static str),
        Cut,
        Selected,
        SelectAll,
        /// the key, then Backspace, this many times (page 3)
        TypeAndDelete(&'static [u8], i64),
    }

    /// AreaStep is the area after a step, and what the step returned.
    #[derive(Debug, Clone, PartialEq)]
    struct AreaStep {
        ret: bool,
        text: &'static str,
        row: i64,
        col: i64,
        top: i64,
        left: i64,
        selecting: bool,
        sel_row: i64,
        sel_col: i64,
        undo: i64,
        redo: i64,
        last_edit: &'static str,
        out: &'static str,
    }

    /// state is a step's result with owned text, to compare with an AreaStep.
    fn state(ta: &TextArea, ret: bool, out: &str) -> String {
        format!(
            "ret={ret} text={:?} row={} col={} top={} left={} selecting={} sel={},{} undo={} redo={} last={:?} out={out:?}",
            ta.string(),
            ta.row,
            ta.col,
            ta.top,
            ta.left,
            ta.selecting,
            ta.sel_row,
            ta.sel_col,
            ta.undo.len(),
            ta.redo.len(),
            ta.last_edit
        )
    }

    fn expected(s: &AreaStep) -> String {
        format!(
            "ret={} text={:?} row={} col={} top={} left={} selecting={} sel={},{} undo={} redo={} last={:?} out={:?}",
            s.ret,
            s.text,
            s.row,
            s.col,
            s.top,
            s.left,
            s.selecting,
            s.sel_row,
            s.sel_col,
            s.undo,
            s.redo,
            s.last_edit,
            s.out
        )
    }

    #[test]
    fn editing_scripts_match_go() {
        for &(name, steps) in AREA_SCRIPTS {
            let mut ta = TextArea::default();
            for (i, (op, want)) in steps.iter().enumerate() {
                let (mut ret, mut out) = (false, String::new());
                match *op {
                    AreaOp::Key(k, page) => ret = ta.handle(k, page),
                    AreaOp::Click(r, c) => ta.click(r, c),
                    AreaOp::Drag(r, c) => ta.drag_to(r, c),
                    AreaOp::View(w, h, focused) => out = ta.view(w, h, focused).join("\n"),
                    AreaOp::At(r, c) => {
                        let (r, c) = ta.at(r, c);
                        out = format!("{r},{c}");
                    }
                    AreaOp::Set(text) => ta.set(text),
                    AreaOp::Replace(text) => ta.replace(text),
                    AreaOp::Cut => out = ta.cut(),
                    AreaOp::Selected => out = ta.selected_text(),
                    AreaOp::SelectAll => ta.select_all(),
                    AreaOp::TypeAndDelete(k, n) => {
                        for _ in 0..n {
                            ta.handle(k, 3);
                            ret = ta.handle(b"\x7f", 3);
                        }
                    }
                }
                assert_eq!(state(&ta, ret, &out), expected(want), "{name}: step {i}, {op:?}");
            }
        }
    }

    #[test]
    fn decode_nav_matches_go() {
        for &(k, want) in NAVS {
            let got = decode_nav(k).map(|key| (key.dir, key.shift, key.word));
            let want = want.map(|(dir, shift, word)| (dir.to_string(), shift, word));
            assert_eq!(got, want, "decode_nav({k:?})");
        }
    }

    #[test]
    fn word_runes_match_go_for_every_code_point() {
        let (mut words, mut sum) = (0u64, 0u64);
        for c in 0..=0x10FFFFu32 {
            if let Some(r) = char::from_u32(c)
                && is_word_rune(r)
            {
                words += 1;
                sum += u64::from(c);
            }
        }
        assert_eq!((words, sum), WORD_RUNES);
    }

    #[test]
    fn undo_and_redo_keys_match_go() {
        for &(k, undo, redo) in UNDO_REDO_KEYS {
            assert_eq!(is_undo_key(k), undo, "is_undo_key({k:?})");
            assert_eq!(is_redo_key(k), redo, "is_redo_key({k:?})");
        }
    }

    #[test]
    fn a_broken_cursor_does_not_panic() {
        let mut ta = TextArea {
            lines: vec!["ab".chars().collect()],
            row: 7,
            col: 9,
            sel_row: -3,
            ..Default::default()
        };
        ta.selecting = true;
        let _ = ta.selected_text();
        let _ = ta.cut();
        ta.insert('x');
        ta.newline();
        let _ = ta.remove(true, true);
        let _ = ta.remove(false, true);
        ta.move_(&NavKey { dir: "left".to_string(), shift: false, word: true }, 1);
        let _ = ta.word_left();
        let _ = ta.word_right();
        let _ = ta.shift(true);
        let _ = ta.view(4, 2, true);
        assert_eq!(ta.to_string(), ta.string());
    }

    #[rustfmt::skip]
    const NAVS: &[(&[u8], Option<(&str, bool, bool)>)] = &[
        (b"\x1bb", Some(("left", false, true))),
        (b"\x1bf", Some(("right", false, true))),
        (b"\x1b[A", Some(("up", false, false))),
        (b"\x1b[B", Some(("down", false, false))),
        (b"\x1b[C", Some(("right", false, false))),
        (b"\x1b[D", Some(("left", false, false))),
        (b"\x1bOA", Some(("up", false, false))),
        (b"\x1bOH", Some(("home", false, false))),
        (b"\x1bOF", Some(("end", false, false))),
        (b"\x1b[H", Some(("home", false, false))),
        (b"\x1b[F", Some(("end", false, false))),
        (b"\x1b[1~", Some(("home", false, false))),
        (b"\x1b[7~", Some(("home", false, false))),
        (b"\x1b[4~", Some(("end", false, false))),
        (b"\x1b[8~", Some(("end", false, false))),
        (b"\x1b[5~", Some(("pgup", false, false))),
        (b"\x1b[6~", Some(("pgdn", false, false))),
        (b"\x1b[3~", Some(("delete", false, false))),
        (b"\x1b[2~", None),
        (b"\x1b[1;2A", Some(("up", true, false))),
        (b"\x1b[1;3D", Some(("left", false, true))),
        (b"\x1b[1;5C", Some(("right", false, true))),
        (b"\x1b[1;4D", Some(("left", true, true))),
        (b"\x1b[1;6C", Some(("right", true, true))),
        (b"\x1b[1;7C", None),
        (b"\x1b[1;9A", None),
        (b"\x1b[5;2~", Some(("pgup", true, false))),
        (b"\x1b[3;5~", Some(("delete", false, true))),
        (b"\x1b[1;1B", Some(("down", false, false))),
        (b"\x1b[;2A", Some(("up", true, false))),
        (b"\x1b[1;2;3A", None),
        (b"\x1b[", None),
        (b"\x1b[Z", None),
        (b"\x1bx", None),
        (b"a", None),
        (b"", None),
        (b"\x1b[1;2", None),
        (b"\x1b]A", None),
        (b"\x1bO~", None),
        (b"\x1b[3;~", Some(("delete", false, false))),
        (b"\x1b[13;2u", None),
        (b"\x1b[99~", None),
    ];

    #[rustfmt::skip]
    const WORD_RUNES: (u64, u64) = (146443, 16209628676);

    #[rustfmt::skip]
    const UNDO_REDO_KEYS: &[(&[u8], bool, bool)] = &[
        (b"\x1a", true, false),
        (b"\x19", false, true),
        (b"\x1b[122;9u", true, false),
        (b"\x1b[122;10u", false, true),
        (b"\x1b[90;10u", false, true),
        (b"\x1b[90;9u", false, false),
        (b"z", false, false),
        (b"\x1a\x1a", false, false),
        (b"", false, false),
    ];

    #[rustfmt::skip]
    const AREA_SCRIPTS: &[(&str, &[(AreaOp, AreaStep)])] = &[
        (
            "typing and undo",
            &[
                (AreaOp::Set(""), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"h", 3), AreaStep { ret: true, text: "h", row: 0, col: 1, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"e", 3), AreaStep { ret: true, text: "he", row: 0, col: 2, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"l", 3), AreaStep { ret: true, text: "hel", row: 0, col: 3, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"l", 3), AreaStep { ret: true, text: "hell", row: 0, col: 4, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"o", 3), AreaStep { ret: true, text: "hello", row: 0, col: 5, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b" ", 3), AreaStep { ret: true, text: "hello ", row: 0, col: 6, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"w", 3), AreaStep { ret: true, text: "hello w", row: 0, col: 7, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"o", 3), AreaStep { ret: true, text: "hello wo", row: 0, col: 8, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 1, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x19", 3), AreaStep { ret: true, text: "hello wo", row: 0, col: 8, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x0d", 3), AreaStep { ret: true, text: "hello wo\u{a}", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"a", 3), AreaStep { ret: true, text: "hello wo\u{a}a", row: 1, col: 1, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 3, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"b", 3), AreaStep { ret: true, text: "hello wo\u{a}ab", row: 1, col: 2, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 3, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"\x7f", 3), AreaStep { ret: true, text: "hello wo\u{a}a", row: 1, col: 1, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 4, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x7f", 3), AreaStep { ret: true, text: "hello wo\u{a}", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 4, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x7f", 3), AreaStep { ret: true, text: "hello wo", row: 0, col: 8, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 4, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "hello wo\u{a}ab", row: 1, col: 2, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 3, redo: 1, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "hello wo\u{a}", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 2, redo: 2, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "hello wo", row: 0, col: 8, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 3, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 4, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[122;10u", 3), AreaStep { ret: true, text: "hello wo", row: 0, col: 8, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 3, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[90;10u", 3), AreaStep { ret: true, text: "hello wo\u{a}", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 2, redo: 2, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[122;9u", 3), AreaStep { ret: true, text: "hello wo", row: 0, col: 8, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 3, last_edit: "", out: "" }),
                (AreaOp::View(12, 3, true), AreaStep { ret: false, text: "hello wo", row: 0, col: 8, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 3, last_edit: "", out: "hello wo\u{1b}[7m \u{1b}[0m   \u{a}            \u{a}            " }),
            ],
        ),
        (
            "selection",
            &[
                (AreaOp::Set("alpha beta\u{a}gamma delta\u{a}epsilon"), AreaStep { ret: false, text: "alpha beta\u{a}gamma delta\u{a}epsilon", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2C", 3), AreaStep { ret: false, text: "alpha beta\u{a}gamma delta\u{a}epsilon", row: 0, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2C", 3), AreaStep { ret: false, text: "alpha beta\u{a}gamma delta\u{a}epsilon", row: 0, col: 2, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2C", 3), AreaStep { ret: false, text: "alpha beta\u{a}gamma delta\u{a}epsilon", row: 0, col: 3, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "alpha beta\u{a}gamma delta\u{a}epsilon", row: 0, col: 3, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "alp" }),
                (AreaOp::View(8, 3, true), AreaStep { ret: false, text: "alpha beta\u{a}gamma delta\u{a}epsilon", row: 0, col: 3, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "\u{1b}[7ma\u{1b}[0m\u{1b}[7ml\u{1b}[0m\u{1b}[7mp\u{1b}[0mha be\u{a}gamma de\u{a}epsilon " }),
                (AreaOp::Key(b"X", 3), AreaStep { ret: true, text: "Xha beta\u{a}gamma delta\u{a}epsilon", row: 0, col: 1, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2B", 3), AreaStep { ret: false, text: "Xha beta\u{a}gamma delta\u{a}epsilon", row: 1, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 1, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "Xha beta\u{a}gamma delta\u{a}epsilon", row: 1, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 1, undo: 1, redo: 0, last_edit: "", out: "ha beta\u{a}g" }),
                (AreaOp::View(14, 4, true), AreaStep { ret: false, text: "Xha beta\u{a}gamma delta\u{a}epsilon", row: 1, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 1, undo: 1, redo: 0, last_edit: "", out: "X\u{1b}[7mh\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[7mb\u{1b}[0m\u{1b}[7me\u{1b}[0m\u{1b}[7mt\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[7m \u{1b}[0m     \u{a}\u{1b}[7mg\u{1b}[0mamma delta   \u{a}epsilon       \u{a}              " }),
                (AreaOp::Key(b"\x7f", 3), AreaStep { ret: true, text: "Xamma delta\u{a}epsilon", row: 0, col: 1, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 1, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x01", 3), AreaStep { ret: false, text: "Xamma delta\u{a}epsilon", row: 1, col: 7, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "Xamma delta\u{a}epsilon", row: 1, col: 7, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 2, redo: 0, last_edit: "", out: "Xamma delta\u{a}epsilon" }),
                (AreaOp::View(14, 4, false), AreaStep { ret: false, text: "Xamma delta\u{a}epsilon", row: 1, col: 7, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 2, redo: 0, last_edit: "", out: "\u{1b}[7mX\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[7mm\u{1b}[0m\u{1b}[7mm\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[7m \u{1b}[0m\u{1b}[7md\u{1b}[0m\u{1b}[7me\u{1b}[0m\u{1b}[7ml\u{1b}[0m\u{1b}[7mt\u{1b}[0m\u{1b}[7ma\u{1b}[0m\u{1b}[7m \u{1b}[0m  \u{a}\u{1b}[7me\u{1b}[0m\u{1b}[7mp\u{1b}[0m\u{1b}[7ms\u{1b}[0m\u{1b}[7mi\u{1b}[0m\u{1b}[7ml\u{1b}[0m\u{1b}[7mo\u{1b}[0m\u{1b}[7mn\u{1b}[0m       \u{a}              \u{a}              " }),
                (AreaOp::Key(b"\x09", 3), AreaStep { ret: true, text: "  Xamma delta\u{a}  epsilon", row: 1, col: 9, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 2, undo: 3, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: true, text: "Xamma delta\u{a}epsilon", row: 1, col: 7, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 4, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: false, text: "Xamma delta\u{a}epsilon", row: 1, col: 7, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 4, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: false, text: "Xamma delta\u{a}epsilon", row: 1, col: 7, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 4, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Cut, AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 5, redo: 0, last_edit: "", out: "Xamma delta\u{a}epsilon" }),
                (AreaOp::View(6, 2, true), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 5, redo: 0, last_edit: "", out: "\u{1b}[7m \u{1b}[0m     \u{a}      " }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "Xamma delta\u{a}epsilon", row: 1, col: 7, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 4, redo: 1, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "  Xamma delta\u{a}  epsilon", row: 1, col: 9, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 3, redo: 2, last_edit: "", out: "" }),
            ],
        ),
        (
            "words",
            &[
                (AreaOp::Set("foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9"), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[F", 3), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 23, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1bb", 3), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 21, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1bb", 3), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 17, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;3D", 3), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 13, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;5D", 3), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 9, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1bf", 3), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 12, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;5C", 3), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 16, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;6C", 3), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 20, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 16, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 20, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 16, undo: 0, redo: 0, last_edit: "", out: " \u{65e5}\u{672c}\u{8a9e}" }),
                (AreaOp::Key(b"\x1b[1;4D", 3), AreaStep { ret: false, text: "foo_bar  baz-qux \u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 17, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 16, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x17", 3), AreaStep { ret: true, text: "foo_bar  baz-qux\u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 16, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 16, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b\x7f", 3), AreaStep { ret: true, text: "foo_bar  baz-\u{65e5}\u{672c}\u{8a9e} x9", row: 0, col: 13, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 16, undo: 2, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x1b[3~", 3), AreaStep { ret: true, text: "foo_bar  baz-\u{672c}\u{8a9e} x9", row: 0, col: 13, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 16, undo: 2, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x1b[3;5~", 3), AreaStep { ret: true, text: "foo_bar  baz- x9", row: 0, col: 13, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 16, undo: 2, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x1b[H", 3), AreaStep { ret: false, text: "foo_bar  baz- x9", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 16, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[3;5~", 3), AreaStep { ret: true, text: "  baz- x9", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 16, undo: 3, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x1b[3;5~", 3), AreaStep { ret: true, text: "- x9", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 9, undo: 3, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x1b[3;5~", 3), AreaStep { ret: true, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 4, undo: 3, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x17", 3), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 3, redo: 0, last_edit: "delete", out: "" }),
            ],
        ),
        (
            "paste",
            &[
                (AreaOp::Set("start"), AreaStep { ret: false, text: "start", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x05", 3), AreaStep { ret: false, text: "start", row: 0, col: 5, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"line1\x0d\x0aline2\x09X\x00\x7f\xff\xc3\xa9", 3), AreaStep { ret: true, text: "startline1\u{a}\u{a}line2  X\u{e9}", row: 2, col: 9, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "start", row: 0, col: 5, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 1, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x19", 3), AreaStep { ret: true, text: "startline1\u{a}\u{a}line2  X\u{e9}", row: 2, col: 9, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::View(10, 6, true), AreaStep { ret: false, text: "startline1\u{a}\u{a}line2  X\u{e9}", row: 2, col: 9, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "startline1\u{a}          \u{a}line2  X\u{e9}\u{1b}[7m \u{1b}[0m\u{a}          \u{a}          \u{a}          " }),
                (AreaOp::Key(b"\x00", 3), AreaStep { ret: false, text: "startline1\u{a}\u{a}line2  X\u{e9}", row: 2, col: 9, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[99~", 3), AreaStep { ret: false, text: "startline1\u{a}\u{a}line2  X\u{e9}", row: 2, col: 9, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;9A", 3), AreaStep { ret: false, text: "startline1\u{a}\u{a}line2  X\u{e9}", row: 2, col: 9, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1bx", 3), AreaStep { ret: false, text: "startline1\u{a}\u{a}line2  X\u{e9}", row: 2, col: 9, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x09", 3), AreaStep { ret: true, text: "startline1\u{a}\u{a}line2  X\u{e9}  ", row: 2, col: 11, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\xf0\x9f\x91\x8d", 3), AreaStep { ret: true, text: "startline1\u{a}\u{a}line2  X\u{e9}  \u{1f44d}", row: 2, col: 12, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 3, redo: 0, last_edit: "type", out: "" }),
                (AreaOp::Key(b"ab", 3), AreaStep { ret: true, text: "startline1\u{a}\u{a}line2  X\u{e9}  \u{1f44d}ab", row: 2, col: 14, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 4, redo: 0, last_edit: "", out: "" }),
            ],
        ),
        (
            "navigation",
            &[
                (AreaOp::Set("one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight"), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[B", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[F", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 7, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[B", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 2, col: 5, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[6~", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 5, col: 3, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[6~", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 7, col: 3, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[6~", 0), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 7, col: 3, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[5~", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 4, col: 3, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[5;2~", 2), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 2, col: 3, top: 0, left: 0, selecting: true, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 2, col: 3, top: 0, left: 0, selecting: true, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "ee\u{a}\u{a}fiv" }),
                (AreaOp::Key(b"\x1b[A", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 3, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1~", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[D", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 0, col: 3, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[D", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 0, col: 2, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[C", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 0, col: 3, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[4~", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 0, col: 3, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[C", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1bOH", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1bOF", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 7, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[7~", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[8~", 3), AreaStep { ret: false, text: "one\u{a}two two\u{a}three\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 7, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[3~", 3), AreaStep { ret: true, text: "one\u{a}two twothree\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 1, col: 7, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 1, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Key(b"\x1b[B", 3), AreaStep { ret: false, text: "one\u{a}two twothree\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 2, col: 0, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[F", 3), AreaStep { ret: false, text: "one\u{a}two twothree\u{a}\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 2, col: 0, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[3~", 3), AreaStep { ret: true, text: "one\u{a}two twothree\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 2, col: 0, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 2, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::View(5, 3, true), AreaStep { ret: false, text: "one\u{a}two twothree\u{a}five five five\u{a}six\u{a}seven\u{a}eight", row: 2, col: 0, top: 0, left: 0, selecting: false, sel_row: 4, sel_col: 3, undo: 2, redo: 0, last_edit: "delete", out: "one  \u{a}two t\u{a}\u{1b}[7mf\u{1b}[0mive " }),
            ],
        ),
        (
            "view",
            &[
                (AreaOp::Set("short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}"), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[B", 3), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[F", 3), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 13, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::View(5, 2, true), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 13, top: 0, left: 22, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "     \u{a}\u{3067}\u{3059}\u{1b}[7m \u{1b}[0m" }),
                (AreaOp::View(6, 3, false), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 13, top: 0, left: 22, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "      \u{a}\u{3067}\u{3059}  \u{a}      " }),
                (AreaOp::At(0, 0), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 13, top: 0, left: 22, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "0,5" }),
                (AreaOp::At(0, 2), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 13, top: 0, left: 22, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "0,5" }),
                (AreaOp::At(1, 3), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 13, top: 0, left: 22, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "1,13" }),
                (AreaOp::At(5, 99), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 13, top: 0, left: 22, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "4,5" }),
                (AreaOp::Click(0, 1), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 0, col: 5, top: 0, left: 22, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::View(5, 2, true), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 0, col: 5, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "\u{1b}[7m \u{1b}[0m    \u{a}\u{30c6}\u{30ad} " }),
                (AreaOp::Drag(1, 2), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 4, top: 0, left: 5, selecting: true, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 4, top: 0, left: 5, selecting: true, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}" }),
                (AreaOp::View(5, 2, true), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 4, top: 0, left: 5, selecting: true, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "\u{1b}[7m \u{1b}[0m    \u{a}\u{1b}[7m\u{30c6}\u{1b}[0m\u{30ad} " }),
                (AreaOp::Drag(-3, 0), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 0, col: 5, top: 0, left: 5, selecting: true, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 0, col: 5, top: 0, left: 5, selecting: true, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[B", 3), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 1, col: 5, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[B", 3), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 2, col: 5, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[F", 3), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 2, col: 6, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::View(4, 2, true), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 2, col: 6, top: 1, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "\u{30c6}\u{30ad}\u{a}d\u{1b}[7m \u{1b}[0m  " }),
                (AreaOp::View(30, 6, true), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 2, col: 6, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "                              \u{a}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}          \u{a}d\u{1b}[7m \u{1b}[0m                            \u{a} family \u{2764}\u{fe0f}                     \u{a}                              \u{a}                              " }),
                (AreaOp::View(0, 3, true), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 2, col: 6, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::View(3, 0, true), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 2, col: 6, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Click(9, 9), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 4, col: 5, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[B", 3), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 4, col: 5, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[F", 3), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 4, col: 5, top: 0, left: 5, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::View(8, 5, true), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 4, col: 5, top: 0, left: 4, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "t       \u{a}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{a} d      \u{a}\u{200d}\u{1f467} famil\u{fe0f}\u{a}\u{301}\u{1b}[7m \u{1b}[0m       " }),
                (AreaOp::At(1, 0), AreaStep { ret: false, text: "short\u{a}\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}\u{306e}\u{9577}\u{3044}\u{884c}\u{3067}\u{3059}\u{a}ab\u{9}c\u{1}d\u{a}\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} family \u{2764}\u{fe0f}\u{a}cafe\u{301}", row: 4, col: 5, top: 0, left: 4, selecting: false, sel_row: 0, sel_col: 5, undo: 0, redo: 0, last_edit: "", out: "1,2" }),
            ],
        ),
        (
            "undo limit",
            &[
                (AreaOp::Set("x"), AreaStep { ret: false, text: "x", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::TypeAndDelete(b"a", 103), AreaStep { ret: true, text: "x", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 200, redo: 0, last_edit: "delete", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "x", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 200, redo: 0, last_edit: "delete", out: "" }),
            ],
        ),
        (
            "block indent",
            &[
                (AreaOp::Set("a\u{a} b\u{a}  c\u{a}d"), AreaStep { ret: false, text: "a\u{a} b\u{a}  c\u{a}d", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2B", 3), AreaStep { ret: false, text: "a\u{a} b\u{a}  c\u{a}d", row: 1, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2B", 3), AreaStep { ret: false, text: "a\u{a} b\u{a}  c\u{a}d", row: 2, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x09", 3), AreaStep { ret: true, text: "  a\u{a}   b\u{a}  c\u{a}d", row: 2, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 2, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: true, text: "a\u{a} b\u{a}  c\u{a}d", row: 2, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: true, text: "a\u{a}b\u{a}  c\u{a}d", row: 2, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 3, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: false, text: "a\u{a}b\u{a}  c\u{a}d", row: 2, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 3, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2C", 3), AreaStep { ret: false, text: "a\u{a}b\u{a}  c\u{a}d", row: 2, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 3, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x09", 3), AreaStep { ret: true, text: "  a\u{a}  b\u{a}    c\u{a}d", row: 2, col: 3, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 2, undo: 4, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: true, text: "a\u{a}b\u{a}  c\u{a}d", row: 2, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 5, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: true, text: "a\u{a}b\u{a}c\u{a}d", row: 2, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 6, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Set(" x"), AreaStep { ret: false, text: " x", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[F", 3), AreaStep { ret: false, text: " x", row: 0, col: 2, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: true, text: "x", row: 0, col: 1, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: false, text: "x", row: 0, col: 1, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x09", 3), AreaStep { ret: true, text: "x  ", row: 0, col: 3, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2D", 3), AreaStep { ret: false, text: "x  ", row: 0, col: 2, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 3, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2D", 3), AreaStep { ret: false, text: "x  ", row: 0, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 3, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[Z", 3), AreaStep { ret: false, text: "x  ", row: 0, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 3, undo: 2, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "x  ", row: 0, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 3, undo: 2, redo: 0, last_edit: "", out: "  " }),
            ],
        ),
        (
            "select all and cut",
            &[
                (AreaOp::Set("one\u{a}two"), AreaStep { ret: false, text: "one\u{a}two", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[97;9u", 3), AreaStep { ret: false, text: "one\u{a}two", row: 1, col: 3, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "one\u{a}two", row: 1, col: 3, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "one\u{a}two" }),
                (AreaOp::Key(b"z", 3), AreaStep { ret: true, text: "z", row: 0, col: 1, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "one\u{a}two", row: 1, col: 3, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 1, last_edit: "", out: "" }),
                (AreaOp::SelectAll, AreaStep { ret: false, text: "one\u{a}two", row: 1, col: 3, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 1, last_edit: "", out: "" }),
                (AreaOp::Cut, AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "one\u{a}two" }),
                (AreaOp::Cut, AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "one\u{a}two", row: 1, col: 3, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 1, last_edit: "", out: "" }),
                (AreaOp::Replace("re\u{d}\u{a}placed"), AreaStep { ret: false, text: "re\u{a}placed", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: true, text: "one\u{a}two", row: 1, col: 3, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 1, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x19", 3), AreaStep { ret: true, text: "re\u{a}placed", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Drag(0, 1), AreaStep { ret: false, text: "re\u{a}placed", row: 0, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Drag(1, 1), AreaStep { ret: false, text: "re\u{a}placed", row: 1, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "re\u{a}placed", row: 1, col: 1, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 1, redo: 0, last_edit: "", out: "re\u{a}p" }),
                (AreaOp::Cut, AreaStep { ret: false, text: "laced", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 2, redo: 0, last_edit: "", out: "re\u{a}p" }),
                (AreaOp::View(8, 2, true), AreaStep { ret: false, text: "laced", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 2, redo: 0, last_edit: "", out: "\u{1b}[7ml\u{1b}[0maced   \u{a}        " }),
            ],
        ),
        (
            "emoji",
            &[
                (AreaOp::Set("\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}\u{20e3}c"), AreaStep { ret: false, text: "\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}\u{20e3}c", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[F", 3), AreaStep { ret: false, text: "\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}\u{20e3}c", row: 0, col: 10, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::View(4, 1, true), AreaStep { ret: false, text: "\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}\u{20e3}c", row: 0, col: 10, top: 0, left: 8, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "\u{fe0f}\u{20e3}c\u{1b}[7m \u{1b}[0m  " }),
                (AreaOp::View(20, 1, true), AreaStep { ret: false, text: "\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}\u{20e3}c", row: 0, col: 10, top: 0, left: 8, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "\u{fe0f}\u{20e3}c\u{1b}[7m \u{1b}[0m                  " }),
                (AreaOp::Key(b"\x1b[1;2D", 3), AreaStep { ret: false, text: "\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}\u{20e3}c", row: 0, col: 9, top: 0, left: 8, selecting: true, sel_row: 0, sel_col: 10, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;2D", 3), AreaStep { ret: false, text: "\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}\u{20e3}c", row: 0, col: 8, top: 0, left: 8, selecting: true, sel_row: 0, sel_col: 10, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::View(20, 1, true), AreaStep { ret: false, text: "\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}\u{20e3}c", row: 0, col: 8, top: 0, left: 8, selecting: true, sel_row: 0, sel_col: 10, undo: 0, redo: 0, last_edit: "", out: "\u{fe0f}\u{1b}[7m\u{20e3}\u{1b}[0m\u{1b}[7mc\u{1b}[0m                   " }),
                (AreaOp::Key(b"\x7f", 3), AreaStep { ret: true, text: "\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}", row: 0, col: 8, top: 0, left: 8, selecting: false, sel_row: 0, sel_col: 10, undo: 1, redo: 0, last_edit: "", out: "" }),
                (AreaOp::At(0, 3), AreaStep { ret: false, text: "\u{1f44d}\u{1f3fd}a\u{2764}\u{fe0f}b1\u{fe0f}", row: 0, col: 8, top: 0, left: 8, selecting: false, sel_row: 0, sel_col: 8, undo: 1, redo: 0, last_edit: "", out: "0,8" }),
            ],
        ),
        (
            "empty",
            &[
                (AreaOp::Key(b"", 3), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x7f", 3), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[3~", 3), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::View(3, 2, true), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "\u{1b}[7m \u{1b}[0m  \u{a}   " }),
                (AreaOp::Key(b"\x17", 3), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::SelectAll, AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Selected, AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Cut, AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1a", 3), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x19", 3), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: true, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
                (AreaOp::Key(b"\x1b[1;5C", 3), AreaStep { ret: false, text: "", row: 0, col: 0, top: 0, left: 0, selecting: false, sel_row: 0, sel_col: 0, undo: 0, redo: 0, last_edit: "", out: "" }),
            ],
        ),
    ];
}
