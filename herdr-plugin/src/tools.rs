//! The maintenance panes (Gradle, Xcode), their picker, and what the two panes share: a cursor
//! over rows that each carry a button confirmed by a second press, a toast, and a status bar.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use crate::*;

// The app's timings: how long a button stays armed, how long a toast shows, and the fade of a
// removed row.
pub const ARM_WINDOW: Duration = Duration::from_secs(3);
pub const TOAST_LIFE: Duration = Duration::from_millis(2600);
pub const FADE_TIME: Duration = Duration::from_millis(280);

/// SLOW_TIMEOUT bounds the calls that run du or delete a large folder in jacad.
pub const SLOW_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// ToolOwner is the pane a ToolPane draws and drives (Go's toolOwner, plus the toolPane methods
/// that reach their owner). The owner holds the shared part as a field (`tool`, Go's embedded
/// toolPane); its `leave(wait)` is Screen::leave.
///
/// The toolPane methods whose Go names a Screen method also has (handleKey, draw) are
/// `tool_handle_key` and `tool_draw` here: the owner's Screen impl calls them.
pub trait ToolOwner: Screen + Sized + 'static {
    /// tool is the shared part the owner holds.
    fn tool(&mut self) -> &mut ToolPane<Self>;

    /// lines are the pane's rows at this width: head stays put, body scrolls.
    fn lines(&self, cols: i64) -> (Vec<ToolLine<Self>>, Vec<ToolLine<Self>>);
    /// the rows the cursor moves over
    fn row_count(&self) -> i64;
    /// one press of row i's button
    fn press(&mut self, i: i64);
    /// what row i is, so a press that waits finds it again
    fn row_id(&self, i: i64) -> String;
    fn refresh(&mut self);
    /// a key the shared ones don't take
    fn key(&mut self, k: u8);
    fn help_keys(&self) -> Vec<[String; 2]>;

    /// move_ is toolPane.move.
    fn move_(&mut self, by: i64) {
        let n = self.row_count();
        let t = self.tool();
        t.selected = clamp_index(t.selected + by, n);
        t.follow = true;
    }

    /// tool_handle_key is toolPane.handleKey.
    fn tool_handle_key(&mut self, k: &[u8]) -> bool {
        if k.len() == 1 && k[0] == 0x03 {
            return true;
        }
        if let Some(m) = parse_mouse(k) {
            if m.press && m.button == 0 {
                self.tool().guard.drop();
            }
            self.mouse(m);
            return false;
        }
        let now = (self.tool().calls.now)();
        PressGuard::note(self, tool_guard::<Self>, k, now);
        if self.tool().help {
            if is_esc(k) || is_enter(k) || (k.len() == 1 && (k[0] == b'q' || k[0] == b'?')) {
                self.tool().help = false;
            }
            return false;
        }
        if is_page_up(k) {
            let rows = self.tool().body_rows;
            self.move_(-rows.max(1));
        } else if is_page_down(k) {
            let rows = self.tool().body_rows;
            self.move_(rows.max(1));
        } else if is_up(k) {
            self.move_(-1);
        } else if is_down(k) {
            self.move_(1);
        } else if is_enter(k) {
            let act = self.press_row();
            tool_press(self, act);
        } else if is_esc(k) {
            if let Some(back) = self.tool().back.clone() {
                self.leave(false);
                back();
            }
        } else if k.len() != 1 {
        } else if k[0] == b'q' {
            return true;
        } else if k[0] == b'x' || k[0] == 0x7f || k[0] == 0x08 {
            let act = self.press_row();
            tool_press(self, act);
        } else if k[0] == b'r' {
            self.refresh();
        } else if k[0] == b'?' {
            self.tool().help = true;
        } else {
            // A pane's own keys may confirm too (the Xcode pane's clean-stale).
            let key = k[0];
            tool_press(self, move |o: &mut Self| o.key(key));
        }
        false
    }

    /// press_row is a press of the selected row's button for the guard to run, now or after a
    /// wait: it does nothing when the row under the cursor is no longer the one the key was
    /// pressed on.
    fn press_row(&mut self) -> Box<dyn FnOnce(&mut Self)> {
        let selected = self.tool().selected;
        if self.tool().moved || selected < 0 || selected >= self.row_count() {
            return Box::new(|_: &mut Self| {}); // also for rows an update moved and the screen doesn't show yet
        }
        let id = self.row_id(selected);
        Box::new(move |o: &mut Self| {
            let selected = o.tool().selected;
            if selected >= 0 && selected < o.row_count() && o.row_id(selected) == id {
                o.press_selected();
            }
        })
    }

    fn press_selected(&mut self) {
        let selected = self.tool().selected;
        if selected >= 0 && selected < self.row_count() {
            self.tool().follow = true; // the row a key presses is shown, with its armed button
            self.press(selected);
        }
    }

    fn mouse(&mut self, m: MouseEvent) {
        const WHEEL_UP: i64 = 64;
        const WHEEL_DOWN: i64 = 65;
        const WHEEL_LINES: i64 = 3;
        if !m.press {
            return;
        }
        if self.tool().help {
            if m.button == 0 {
                self.tool().help = false;
            }
            return;
        }
        let (rows, _) = term_size();
        let t = self.tool();
        if m.button == WHEEL_UP {
            (t.top, t.follow) = ((t.top - WHEEL_LINES).max(0), false);
        } else if m.button == WHEEL_DOWN {
            (t.top, t.follow) = (t.top + WHEEL_LINES, false);
        } else if m.button != 0 {
        } else if m.y == rows && t.help_x0 > 0 && m.x >= t.help_x0 && m.x <= t.help_x1 {
            t.help = true;
        } else {
            let Some(line) = t.shown.get(&m.y).cloned() else { return };
            if line.item >= 0 && t.moved {
                return; // the row under the pointer is not the one on screen: the click is dropped
            }
            if line.item >= 0 {
                let n = self.row_count();
                self.tool().selected = clamp_index(line.item, n);
            }
            if let Some(press) = line.press
                && line.x0 > 0
                && m.x >= line.x0
                && m.x <= line.x1
            {
                press(self);
            }
        }
    }

    /// tool_draw is toolPane.draw.
    fn tool_draw(&mut self) {
        let (rows, cols) = term_size();
        let mut frame = self.frame(rows, cols);
        if self.tool().help {
            let box_ = keys_box(&self.help_keys(), rows, cols);
            if let Some(first) = box_.first() {
                let left = ((cols - cell_width(&strip_sgr(first))) / 2).max(0);
                frame = overlay(frame, &box_, ((rows - box_.len() as i64) / 2).max(0), left);
            } else {
                self.tool().help = false; // no room to draw it: it is closed, not left holding the keys unseen
            }
        }
        paint_rows(&frame);
    }

    /// frame is the pane without its popup: the head, the body scrolled to the selected row, and
    /// in a pane tall enough for them the toast line and the status bar on the last two rows.
    fn frame(&mut self, rows: i64, cols: i64) -> Vec<String> {
        self.tool().moved = false;
        let n = self.row_count();
        let t = self.tool();
        t.selected = clamp_index(t.selected, n);
        let (head, body) = self.lines(cols);
        let head_len = head.len() as i64;
        let body_len = body.len() as i64;
        let footer = rows >= head_len + 3;
        let mut room = (rows - head_len).max(1);
        if footer {
            room = rows - head_len - 2;
        }
        let t = self.tool();
        if t.follow {
            for (i, line) in body.iter().enumerate() {
                if line.item != t.selected {
                    continue;
                }
                let i = i as i64;
                if t.selected == 0 && i < room {
                    // the first row shows with the headings above it
                    t.top = 0;
                } else if i < t.top {
                    t.top = i;
                } else if i >= t.top + room {
                    t.top = i - room + 1;
                }
                break;
            }
            t.follow = false;
        }
        t.top = t.top.min(body_len - room).max(0);
        t.body_rows = room;

        let mut lines = head;
        let end = body_len.min(t.top + room);
        if let Some(shown) = body.get(t.top as usize..end.max(t.top) as usize) {
            lines.extend_from_slice(shown);
        }
        (t.help_x0, t.help_x1) = (0, 0);
        if footer {
            while (lines.len() as i64) < rows - 2 {
                lines.push(heading(""));
            }
            let mut notice = String::new();
            if !t.toast.is_empty() {
                notice = format!("{SGR_BOLD}{}{SGR_RESET}", clip(&sanitize(&t.toast), cols));
            } else if !t.err.is_empty() {
                notice = format!("{}{}{SGR_RESET}", *SGR_RED, clip(&sanitize(&t.err), cols));
            }
            let bar = t.status_bar(cols);
            lines.push(heading(&notice));
            lines.push(heading(&bar));
        }
        if lines.len() as i64 > rows {
            lines.truncate(rows.max(0) as usize);
        }
        t.shown = HashMap::new();
        let mut frame = Vec::with_capacity(lines.len());
        for (i, mut line) in lines.into_iter().enumerate() {
            // A row the layout couldn't fit is cut as plain text and loses its button.
            if cell_width(&strip_sgr(&line.text)) > cols {
                line = ToolLine {
                    text: clip(&strip_sgr(&line.text), cols),
                    item: line.item,
                    ..Default::default()
                };
            }
            frame.push(line.text.clone());
            t.shown.insert(i as i64 + 1, line);
        }
        frame
    }
}

/// tool_guard reaches the PressGuard of a ToolOwner's pane, for PressGuard's methods.
fn tool_guard<O: ToolOwner>(o: &mut O) -> &mut PressGuard<O> {
    &mut o.tool().guard
}

/// tool_press is Go's `t.guard.press(t.after, act)`: act runs now, after the wait, or never,
/// as the key just noted decides.
fn tool_press<O: ToolOwner>(o: &mut O, act: impl FnOnce(&mut O) + 'static) {
    let after = Rc::clone(&o.tool().calls.after);
    PressGuard::press(o, tool_guard::<O>, &*after, act);
}

/// ToolLine is one drawn row of a pane.
pub struct ToolLine<O> {
    pub text: String,
    /// the row under the cursor this line draws, -1 for a heading
    pub item: i64,
    /// the columns (1-based) of its button, 0 for none
    pub x0: i64,
    pub x1: i64,
    /// what a click on the button does
    #[allow(clippy::type_complexity)]
    pub press: Option<Rc<dyn Fn(&mut O)>>,
}

impl<O> Clone for ToolLine<O> {
    fn clone(&self) -> Self {
        ToolLine {
            text: self.text.clone(),
            item: self.item,
            x0: self.x0,
            x1: self.x1,
            press: self.press.clone(),
        }
    }
}

impl<O> Default for ToolLine<O> {
    fn default() -> Self {
        ToolLine { text: String::new(), item: 0, x0: 0, x1: 0, press: None }
    }
}

/// heading is a line the cursor skips.
pub fn heading<O>(text: &str) -> ToolLine<O> {
    ToolLine { text: text.to_string(), item: -1, ..Default::default() }
}

/// ToolPane is the state and the loop methods the Gradle and Xcode panes share.
pub struct ToolPane<O: 'static> {
    pub p: Pane,
    /// returns to the picker when the pane runs inside it
    pub back: Option<Back>,

    /// The clock and the calls to jacad, replaced in tests (Go's now, after, call and spawn).
    /// after runs f on the pane's loop once d has passed. spawn runs work off the loop and what
    /// it returns on the loop.
    pub calls: Calls<O>,

    /// so a held key doesn't arm and confirm by itself
    pub guard: PressGuard<O>,
    /// the buttons waiting for their second press, and when each lapses
    pub armed: HashMap<String, GoTime>,
    pub toast: String,
    pub toast_until: GoTime,
    /// why the last call failed, as jacad or the client reported it
    pub err: String,
    pub help: bool,

    pub selected: i64,
    /// the first body line drawn
    pub top: i64,
    /// bring the selected row into view at the next draw
    pub follow: bool,
    /// an event changed the rows since they were drawn
    pub moved: bool,

    // As last drawn, for the mouse.
    /// by screen row (1-based)
    pub shown: HashMap<i64, ToolLine<O>>,
    pub body_rows: i64,
    pub help_x0: i64,
    pub help_x1: i64,
}

/// A ToolPane on a pane that has quit, with live calls that reach no owner: what a viewer built
/// with `..Default::default()` in a test starts from, before the test replaces `calls`.
impl<O: 'static> Default for ToolPane<O> {
    fn default() -> Self {
        new_tool_pane(&Pane::quit_pane(), None, Weak::new())
    }
}

/// new_tool_pane is the shared part of a pane on p, with live calls whose results go to the
/// owner behind me.
pub fn new_tool_pane<O: 'static>(p: &Pane, back: Option<Back>, me: Weak<RefCell<O>>) -> ToolPane<O> {
    // Calls::live posts results to the loop; a result that arrives after the pane quit is
    // dropped: these calls leave nothing open in jacad.
    ToolPane {
        p: p.clone(),
        back,
        calls: Calls::live(p, me),
        guard: PressGuard::default(),
        armed: HashMap::new(),
        toast: String::new(),
        toast_until: go_zero_time(),
        err: String::new(),
        help: false,
        selected: 0,
        top: 0,
        follow: true,
        moved: false,
        shown: HashMap::new(),
        body_rows: 0,
        help_x0: 0,
        help_x1: 0,
    }
}

impl<O: ToolOwner> ToolPane<O> {
    /// confirm is one press of the button named key: the first arms it for ARM_WINDOW and a
    /// second within that time confirms. Each button is armed on its own, as the app's rows are.
    pub fn confirm(&mut self, key: &str) -> bool {
        let now = (self.calls.now)();
        // A second press waits before it gets here (PressGuard): what counts is when it was made.
        if let Some(until) = self.armed.get(key)
            && self.guard.pressed(now) < *until
        {
            self.armed.remove(key);
            return true;
        }
        self.armed.insert(key.to_string(), add_duration(now, ARM_WINDOW));
        self.calls.after_on(ARM_WINDOW, |o: &mut O| o.tool().expire());
        self.calls.after_on(ARM_WINDOW + key_repeat().wait(), |o: &mut O| o.tool().expire());
        false
    }

    /// flash shows a toast for TOAST_LIFE. A new one replaces the one showing.
    pub fn flash(&mut self, msg: &str) {
        (self.toast, self.toast_until) = (msg.to_string(), add_duration((self.calls.now)(), TOAST_LIFE));
        self.calls.after_on(TOAST_LIFE, |o: &mut O| o.tool().expire());
    }
}

impl<O: 'static> ToolPane<O> {
    pub fn is_armed(&self, key: &str) -> bool {
        self.armed.get(key).is_some_and(|until| (self.calls.now)() < *until)
    }

    /// expire drops the armed buttons and the toast whose time has passed.
    pub fn expire(&mut self) {
        let now = (self.calls.now)();
        let wait = key_repeat().wait();
        self.armed.retain(|_, until| now < add_duration(*until, wait));
        if !self.toast.is_empty() && now >= self.toast_until {
            self.toast.clear();
        }
    }

    /// failed records why a call failed, for the line above the status bar.
    pub fn failed(&mut self, err: Option<&AnyError>) {
        if let Some(err) = err {
            self.err = err.to_string();
        }
    }

    /// status_bar holds Help at its right, as the other viewers' do.
    pub fn status_bar(&mut self, cols: i64) -> String {
        const HELP: &str = "Help";
        let help_len = HELP.len() as i64;
        if cols < help_len {
            return String::new();
        }
        (self.help_x0, self.help_x1) = (cols - help_len + 1, cols);
        format!("{}{SGR_UNDER}{HELP}{SGR_RESET}", " ".repeat((cols - help_len) as usize))
    }
}

/// heading_row is an overline with a value flush right. The value is left out where it doesn't
/// fit.
pub fn heading_row(title: &str, value: &str, cols: i64) -> String {
    let room = cols - cell_width(title) - 2 - cell_width(value);
    if value.is_empty() || room < 0 {
        return format!("{SGR_DIM}{}{SGR_RESET}", clip(title, cols));
    }
    format!("{SGR_DIM}{title}{SGR_RESET}{}{value}", " ".repeat((room + 2) as usize))
}

/// row_button is a row's button: its label in red, or the label it has while it waits for its
/// second press on a red block.
pub fn row_button(label: &str, armed_label: &str, armed: bool) -> Cell {
    if armed {
        return Cell { text: format!(" {armed_label} "), style: badge_style(&COLOR_RED) };
    }
    Cell { text: format!(" {label} "), style: SGR_RED.to_string() }
}

/// Cell is one column of a list row: its text and the style it is drawn in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub style: String,
}

/// RowTable lays list rows out in aligned columns: the first left columns, a gap that takes the
/// spare width, then the rest flush right.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowTable {
    /// how many columns sit before the gap
    pub left: i64,
    /// the column cut to fit when the pane is narrow
    pub flex: i64,
    /// flex is cut in its middle (a path), not at its end
    pub middle: bool,
    /// the right-aligned columns
    pub right: Vec<i64>,
    /// the width flex keeps before other columns are left out for it
    pub min: i64,
    /// the columns left out, in this order, while flex would get under min cells
    pub drop: Vec<i64>,
    /// the column that holds each row's button
    pub button: i64,
}

/// TableRow is one laid-out row and the cells its button takes (0-based; x0 is -1 when the
/// button was left out).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableRow {
    pub text: String,
    pub x0: i64,
    pub x1: i64,
}

impl RowTable {
    /// layout draws rows at most w cells wide. Column 0 is never left out; when the cut column
    /// is, column 0 is cut instead.
    pub fn layout(&self, rows: &[Vec<Cell>], w: i64) -> Vec<TableRow> {
        let n = rows.iter().map(Vec::len).max().unwrap_or(0);
        let mut out: Vec<TableRow> = rows.iter().map(|_| TableRow { x0: -1, ..Default::default() }).collect();
        if n == 0 {
            return out;
        }
        let mut width = vec![0i64; n];
        for row in rows {
            for (i, c) in row.iter().enumerate() {
                width[i] = width[i].max(cell_width(&c.text));
            }
        }
        let mut present: Vec<bool> = width.iter().map(|&w| w > 0).collect();
        let (mut flex, mut middle) = (self.flex, self.middle);
        if flex < 0 || flex >= n as i64 || !present[flex as usize] {
            (flex, middle) = (0, false);
        }
        let mut drop: &[i64] = &self.drop;
        let (mut flex_w, mut fixed);
        loop {
            fixed = 0;
            let mut count = 0i64;
            for (i, &here) in present.iter().enumerate() {
                if !here {
                    continue;
                }
                count += 1;
                if i as i64 != flex {
                    fixed += width[i];
                }
            }
            fixed += 2 * (count - 1).max(0);
            flex_w = width[flex as usize].min(w - fixed);
            let Some((&d, rest)) = drop.split_first() else { break };
            if flex_w >= width[flex as usize].min(self.min) {
                break;
            }
            drop = rest;
            if d <= 0 || d >= n as i64 || !present[d as usize] {
                continue;
            }
            present[d as usize] = false;
            if d == flex {
                (flex, middle) = (0, false);
            }
        }
        flex_w = flex_w.max(0);
        let slack = (w - fixed - flex_w).max(0);
        let right_aligned: HashMap<i64, bool> = self.right.iter().map(|&i| (i, true)).collect();

        for (r, row) in rows.iter().enumerate() {
            let mut b = String::new();
            let (mut used, mut gap_done) = (0i64, false);
            for i in 0..n {
                if !present[i] {
                    continue;
                }
                let col = i as i64;
                if used > 0 {
                    b.push_str("  ");
                    used += 2;
                }
                if col >= self.left && !gap_done {
                    b.push_str(&" ".repeat(slack as usize));
                    used += slack;
                    gap_done = true;
                }
                let mut c = row.get(i).cloned().unwrap_or_default();
                let mut cw = width[i];
                if col == flex {
                    cw = flex_w;
                    if middle {
                        c.text = clip_middle(&c.text, cw);
                    } else {
                        c.text = clip(&c.text, cw);
                    }
                }
                let tw = cell_width(&c.text);
                let mut pad = " ".repeat((cw - tw).max(0) as usize);
                if right_aligned.get(&col).copied().unwrap_or(false) {
                    b.push_str(&pad);
                    used += pad.len() as i64;
                    pad = String::new();
                }
                if col == self.button && tw > 0 {
                    (out[r].x0, out[r].x1) = (used, used + tw - 1);
                }
                if !c.style.is_empty() && tw > 0 {
                    b.push_str(&format!("{}{}{SGR_RESET}", c.style, c.text));
                } else {
                    b.push_str(&c.text);
                }
                b.push_str(&pad);
                used += tw + pad.len() as i64;
            }
            out[r].text = b;
        }
        out
    }
}

/// clip_middle truncates s (plain text) to at most w cells by replacing its middle with "…", as
/// the app truncates a path.
pub fn clip_middle(s: &str, w: i64) -> String {
    if w <= 0 {
        return String::new();
    }
    if cell_width(s) <= w {
        return s.to_string();
    }
    if w < 3 {
        return clip(s, w);
    }
    let head_w = (w - 1) / 2;
    let mut head = String::new();
    let (mut used, mut prev) = (0, 0);
    for r in s.chars() {
        let rw = width_after(r, prev);
        if used + rw > head_w {
            break;
        }
        head.push(r);
        used += rw;
        prev = rune_width(r);
    }
    head + "…" + &tail_cells(s, w - 1 - used)
}

/// table_lines turns laid-out rows into the pane's lines, the first of them row first of the
/// cursor: the selection marker in front, a row being removed dimmed, and each button's columns
/// recorded for the mouse.
#[allow(clippy::type_complexity)]
pub fn table_lines<O: 'static>(
    laid: &[TableRow],
    first: i64,
    selected: i64,
    removing: impl Fn(i64) -> bool,
    press: Rc<dyn Fn(&mut O, i64)>,
) -> Vec<ToolLine<O>> {
    let mut lines = Vec::with_capacity(laid.len());
    for (i, row) in laid.iter().enumerate() {
        let item = first + i as i64;
        let mut text = row.text.clone();
        if removing(i as i64) {
            text = format!("{SGR_DIM}{}{SGR_RESET}", strip_sgr(&text));
        }
        let mut line = ToolLine { text: row_marker(item == selected) + &text, item, ..Default::default() };
        if row.x0 >= 0 {
            // Two cells of marker before the row, and columns count from 1.
            (line.x0, line.x1) = (row.x0 + 3, row.x1 + 3);
            let press = Rc::clone(&press);
            line.press = Some(Rc::new(move |o: &mut O| press(o, item)));
        }
        lines.push(line);
    }
    lines
}

/// ToolOption is one pane the tools picker opens: its title (the app's sidebar title), the
/// plugin entrypoint and the name of the tab it opens in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolOption {
    pub title: String,
    pub entrypoint: String,
    pub tab: String,
}

pub static TOOL_OPTIONS: LazyLock<Vec<ToolOption>> = LazyLock::new(|| {
    [("Gradle", "gradle", "Gradle - Jaca"), ("Xcode", "xcode", "Xcode - Jaca")]
        .into_iter()
        .map(|(title, entrypoint, tab)| ToolOption {
            title: title.to_string(),
            entrypoint: entrypoint.to_string(),
            tab: tab.to_string(),
        })
        .collect()
});

/// ToolsPicker lists the maintenance panes. Choosing one opens it in a new Herdr tab (launch), or
/// in this pane when there is no Herdr to open one.
pub struct ToolsPicker {
    /// me is the picker itself, for the results that come back on the loop and for the back of
    /// a pane opened in this one.
    pub me: Weak<RefCell<ToolsPicker>>,
    pub p: Pane,
    pub launch: bool,

    pub selected: i64,
    /// a tab is being opened
    pub launching: bool,
    /// why the last tab didn't open, as Herdr reported it
    pub err: String,

    /// the screen row (1-based) of the first option, as last drawn
    pub first_row: i64,
    /// the close button's columns on the second row, as last drawn
    pub close_x0: i64,
    pub close_x1: i64,
}

/// The zero picker (Go's `&toolsPicker{}`), on a pane that has quit. Tests build it this way;
/// run_tools_pane sets `me` and the live pane.
impl Default for ToolsPicker {
    fn default() -> Self {
        ToolsPicker {
            me: Weak::new(),
            p: Pane::quit_pane(),
            launch: false,
            selected: 0,
            launching: false,
            err: String::new(),
            first_row: 0,
            close_x0: 0,
            close_x1: 0,
        }
    }
}

/// run_tools_pane is the picker: j/k move, Enter or a click chooses, Esc or q closes.
pub fn run_tools_pane() -> i32 {
    let c = match dial() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("jaca: {err}");
            return 1;
        }
    };
    let launch = env_set("HERDR_BIN_PATH") || env_set("HERDR_ENV");
    let code = run_pane(Arc::clone(&c), |p| -> ScreenRef {
        new_screen(|me| ToolsPicker { me, p: p.clone(), launch, ..Default::default() })
    });
    c.close();
    code
}

/// env_set is Go's `os.Getenv(name) != ""`.
fn env_set(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

impl ToolsPicker {
    pub fn confirm(&mut self) {
        if self.launching || self.selected < 0 || self.selected >= TOOL_OPTIONS.len() as i64 {
            return;
        }
        let Some(option) = TOOL_OPTIONS.get(self.selected as usize).cloned() else { return };
        if !self.launch {
            self.err.clear();
            // back reaches the picker through its Rc: the viewer calls it while the picker is
            // not borrowed.
            let back: Option<Back> = self.me.upgrade().map(|opener| -> Back {
                Rc::new(move || {
                    if let Ok(mut t) = opener.try_borrow_mut() {
                        t.back();
                    }
                })
            });
            if option.entrypoint == "xcode" {
                self.p.set_screen(new_xcode_viewer(&self.p, back));
            } else {
                self.p.set_screen(new_gradle_viewer(&self.p, back));
            }
            return;
        }
        (self.launching, self.err) = (true, String::new());
        let me = self.me.clone();
        self.p.go(
            move || open_tab(&option.entrypoint, &option.tab, &[]),
            move |r| {
                with_mut(&me, |t: &mut ToolsPicker| {
                    t.launching = false;
                    if let Err(err) = r {
                        t.err = err.to_string();
                        return;
                    }
                    t.p.set_quit();
                });
            },
        );
    }

    /// back returns from a pane that ran in this one.
    pub fn back(&mut self) {
        if let Some(me) = self.me.upgrade() {
            self.p.set_screen(me);
        }
    }

    /// frame is the popup's rows: the close button at the top right, a row down and a cell in
    /// from the border as in the device picker, then the options.
    pub fn frame(&mut self, rows: i64, cols: i64) -> Vec<String> {
        let mut frame = vec![String::new()];
        (self.close_x0, self.close_x1, self.first_row) = (0, 0, 0);
        let close_len = ESC_CLOSE.len() as i64;
        let w = cols - close_len - 1;
        if w >= 0 {
            (self.close_x0, self.close_x1) = (w + 1, w + close_len);
            frame.push(" ".repeat(w as usize) + &close_button(ESC_CLOSE));
        } else {
            frame.push(String::new());
        }
        frame.push(String::new()); // a row between the button and the selected row's highlight
        if !self.err.is_empty() {
            frame.push(format!("{}{}{SGR_RESET}", *SGR_RED, clip(&sanitize(&self.err), cols)));
        }
        self.first_row = frame.len() as i64 + 1;
        for (i, option) in TOOL_OPTIONS.iter().enumerate() {
            let mut row = list_row(&clip(&option.title, (cols - 2).max(0)), i as i64 == self.selected, cols);
            if cell_width(&strip_sgr(&row)) > cols {
                row = clip(&option.title, cols);
            }
            frame.push(row);
        }
        if frame.len() as i64 > rows {
            frame.truncate(rows.max(0) as usize);
        }
        frame
    }
}

impl Screen for ToolsPicker {
    fn handle_event(&mut self, _ev: Event) {}

    fn handle_key(&mut self, k: &[u8]) -> bool {
        if let Some(m) = parse_mouse(k) {
            if !m.press || m.button != 0 {
                return false;
            }
            // A click on the close button is Esc; one on an option chooses it.
            if m.y == 2 && m.x >= self.close_x0 && m.x <= self.close_x1 {
                return true;
            }
            let i = m.y - self.first_row;
            if self.first_row > 0 && i >= 0 && i < TOOL_OPTIONS.len() as i64 {
                self.selected = i;
                self.confirm();
            }
            return false;
        }
        let n = TOOL_OPTIONS.len() as i64;
        if (k.len() == 1 && (k[0] == b'q' || k[0] == 0x03)) || is_esc(k) {
            return true;
        } else if is_up(k) {
            self.selected = clamp_index(self.selected - 1, n);
        } else if is_down(k) {
            self.selected = clamp_index(self.selected + 1, n);
        } else if is_enter(k) {
            self.confirm();
        }
        false
    }

    fn draw(&mut self) {
        let (rows, cols) = term_size();
        let frame = self.frame(rows, cols);
        paint_rows(&panel_frame(frame, rows, cols));
    }

    fn leave(&mut self, _wait: bool) {}
}
