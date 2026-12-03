//! Port of logs.go: the log viewer, and the popups, toolbar fields and row styles the other
//! panes draw with it.

use std::cell::RefCell;
use std::io::Write as _;
use std::rc::{Rc, Weak};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::*;

/// LogState mirrors LogStreamState (Sources/Core/Logs/LogStreamEngine.swift).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogState {
    #[serde(rename = "isRunning")]
    pub is_running: bool,
    #[serde(rename = "isConnecting")]
    pub is_connecting: bool,
    #[serde(rename = "statusMessage")]
    pub status_message: Option<String>,
    /// Every PID the targeted package has had this session; None = no PID filter.
    #[serde(rename = "pids")]
    pub pids: Option<Vec<i32>>,
}

/// AppEntry mirrors AppEntry (Sources/Core/Devices/InstalledApps.swift).
///
/// It decodes as json.Unmarshal fills one element of a []appEntry: a field of another type
/// than expected keeps its zero value, and an element that is not an object is a zero
/// AppEntry. So one bad field does not fail the whole devices.apps list.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AppEntry {
    #[serde(rename = "id")]
    pub id: String,
    #[serde(rename = "name")]
    pub name: Option<String>,
    #[serde(rename = "isUserApp")]
    pub is_user_app: bool,
}

/// The fields of an AppEntry object, each read on its own.
#[derive(Default, Deserialize)]
#[serde(default)]
struct AppEntryWire {
    #[serde(rename = "id", deserialize_with = "lenient_app_field")]
    id: String,
    #[serde(rename = "name", deserialize_with = "lenient_app_name")]
    name: Option<String>,
    #[serde(rename = "isUserApp", deserialize_with = "lenient_app_field")]
    is_user_app: bool,
}

/// lenient_app_field reads every occurrence of the key in order, as Go's decoder does: a null,
/// or a value of another type, leaves what an earlier occurrence set (else the zero value).
fn lenient_app_field<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(
    d: D,
) -> Result<T, D::Error> {
    let mut value = T::default();
    // RawValue, unlike Value, accepts a number past f64 range (1e400), as Go does.
    for raw in crate::projectswire::KeyOccurrences::deserialize(d)?.0 {
        if raw.get().trim_start() == "null" {
            continue;
        }
        if let Ok(read) = unmarshal::<T>(raw.get()) {
            value = read;
        }
    }
    Ok(value)
}

/// lenient_app_name reads Go's *string for every occurrence of the key in order: null is None,
/// a string is Some of it, and a value of another type leaves the pointer as it was, or makes it
/// Some("") when it was None (Go allocates the pointer before it finds the type mismatch).
fn lenient_app_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let mut value: Option<String> = None;
    for raw in crate::projectswire::KeyOccurrences::deserialize(d)?.0 {
        let text = raw.get().trim_start();
        if text == "null" {
            value = None;
        } else if text.starts_with('"') {
            if let Ok(s) = unmarshal::<String>(raw.get()) {
                value = Some(s);
            } else {
                value.get_or_insert_with(String::new);
            }
        } else {
            value.get_or_insert_with(String::new);
        }
    }
    Ok(value)
}

impl<'de> Deserialize<'de> for AppEntry {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // RawValue, unlike Value, accepts a number past f64 range (1e400), as Go does.
        let raw = Box::<serde_json::value::RawValue>::deserialize(d)?;
        if !raw.get().trim_start().starts_with('{') {
            return Ok(AppEntry::default());
        }
        let w = unmarshal::<AppEntryWire>(raw.get()).unwrap_or_default();
        Ok(AppEntry { id: w.id, name: w.name, is_user_app: w.is_user_app })
    }
}

impl AppEntry {
    pub fn display(&self) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        self.id.clone()
    }
}

pub const MAX_LINES: i64 = 20000;

/// What the keys act on in the log viewer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogFocus {
    /// the log list
    #[default]
    FocusLog,
    /// the filter text field
    FocusSearch,
    /// the package id field
    FocusPackage,
    /// the installed-apps list
    FocusApps,
    /// the keys popup
    FocusHelp,
    /// the right-click menu
    FocusMenu,
    /// the Copy format popup
    FocusFormat,
}

/// LogAct is what a click on the toolbar or a menu item does in the log viewer (Go's `func()`
/// that captured the viewer): it gets the viewer to act on. Clone it out before calling it.
pub type LogAct = Rc<dyn Fn(&mut LogViewer)>;

/// LogViewer streams one device's logs with the app log tab's tools (LogSessionView): the level,
/// regex and system-log chips, the text filter, the package filter with its installed-apps list,
/// clear, and the status bar.
pub struct LogViewer {
    /// "Copied"
    pub snack: Snackbar,
    pub p: Pane,
    /// me is the viewer itself (new_screen), for results that arrive later.
    pub me: Weak<RefCell<LogViewer>>,
    pub device: Device,
    /// returns to the picker when the viewer runs in its pane; None in a tab
    pub back: Option<Back>,
    /// the pane moved on; a logs.open that lands now is closed
    pub left: bool,

    /// the user stopped the stream (p or space), as opposed to it ending by itself
    pub paused: bool,
    /// a logs.open is in flight
    pub opening: bool,
    /// why the last call failed, as jacad reported it
    pub err: String,
    pub session: String,
    pub state: LogState,

    pub lines: Vec<LogLine>,
    /// the lines the filter keeps, in step with lines
    pub visible: Vec<LogLine>,
    /// lines received since the last clear
    pub total: i64,
    /// lines trimmed off the front since the last clear
    pub dropped: i64,
    /// seq of the newest line received; valid when has_seq
    pub last_seq: u64,
    pub has_seq: bool,
    /// pinned to the tail; false once scrolled up
    pub follow: bool,
    /// where the last export went, shown under the toolbar
    pub saved: String,
    /// visible lines scrolled up from the tail when not following
    pub offset: i64,

    pub filter: LogFilter,
    pub focus: LogFocus,
    pub search: TextInput,
    pub pkg: TextInput,
    /// the package jacad was last asked to target
    pub applied: String,

    /// the toolbar's clickable spans, as last drawn
    pub hits: Vec<Hit<LogAct>>,

    pub sel: Selection,
    /// the log area as last drawn: the screen row of its first line,
    pub log_top: i64,
    /// and the lines on screen
    pub row_lines: Vec<LogLine>,

    pub menu: Option<PopupMenu<LogAct>>,
    pub editor: Option<FormatEditor>,
    // The status bar's buttons as last drawn: their columns (1-based), 0 while not showing.
    pub help_x0: i64,
    pub help_x1: i64,
    pub format_x0: i64,
    pub format_x1: i64,

    pub apps: Vec<AppEntry>,
    pub apps_loading: bool,
    pub apps_loaded: bool,
    pub app_query: TextInput,
    pub app_selected: i64,
    /// the apps list as last drawn: the screen row of its first row,
    pub app_top: i64,
    /// and that row's index (-1 while the list isn't showing)
    pub app_start: i64,
    /// the screen row of Retry, 0 while it isn't showing
    pub retry_row: i64,
}

/// A viewer with Go's zero values on a pane that has quit, as the Go tests build one
/// (`&logViewer{...}`): results posted to it are dropped and `me` reaches nothing. new_log_viewer
/// builds the live one.
impl Default for LogViewer {
    fn default() -> Self {
        LogViewer {
            snack: Default::default(),
            p: Pane::quit_pane(),
            me: Weak::new(),
            device: Default::default(),
            back: None,
            left: false,
            paused: false,
            opening: false,
            err: String::new(),
            session: String::new(),
            state: Default::default(),
            lines: Vec::new(),
            visible: Vec::new(),
            total: 0,
            dropped: 0,
            last_seq: 0,
            has_seq: false,
            follow: false,
            saved: String::new(),
            offset: 0,
            filter: Default::default(),
            focus: Default::default(),
            search: Default::default(),
            pkg: Default::default(),
            applied: String::new(),
            hits: Vec::new(),
            sel: Default::default(),
            log_top: 0,
            row_lines: Vec::new(),
            menu: None,
            editor: None,
            help_x0: 0,
            help_x1: 0,
            format_x0: 0,
            format_x1: 0,
            apps: Vec::new(),
            apps_loading: false,
            apps_loaded: false,
            app_query: Default::default(),
            app_selected: 0,
            app_top: 0,
            app_start: 0,
            retry_row: 0,
        }
    }
}

/// Selection is the log lines selected with the mouse: a click selects a line, a drag extends it
/// line by line, and letting go copies it. The pane has the mouse (the toolbar is clickable), so
/// the terminal can't select here. Lines are held by seq, so the selection stays on them while
/// the view scrolls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Selection {
    /// lines are highlighted
    pub on: bool,
    pub dragging: bool,
    /// the view was following the tail and is held still under the selection
    pub held: bool,
    /// every line the filter keeps (Select All), on screen or not
    pub all: bool,
    /// presses and pointer moves in this drag, to tell when it has come to rest
    pub moves: i64,
    /// while dragging: -1 with the pointer above the log lines, +1 below, else 0
    pub edge: i64,
    /// an edge scroll is scheduled
    pub scrolling: bool,
    // The lines the drag started and ended on; the selection is every line between them.
    pub anchor: u64,
    pub cursor: u64,
}

impl Selection {
    /// has reports whether the line with this seq is selected.
    pub fn has(&self, seq: u64) -> bool {
        if !self.on {
            return false;
        }
        self.all || (seq >= self.anchor.min(self.cursor) && seq <= self.anchor.max(self.cursor))
    }
}

/// PopupMenu is the right-click menu: a box of items at the pointer. An item with no label is a
/// separator.
///
/// `A` is what an item does; the menu only stores it, and its owner runs it (the log viewer's is
/// LogAct). Default is an empty menu at 0,0, for `PopupMenu { x, y, items, ..Default::default() }`.
#[derive(Debug, Clone)]
pub struct PopupMenu<A> {
    /// where it was opened (1-based cell)
    pub x: i64,
    pub y: i64,
    pub items: Vec<MenuItem<A>>,
    pub selected: i64,
    /// as last drawn: the screen row of its top border,
    pub top: i64,
    /// its first column,
    pub left: i64,
    /// and its width
    pub width: i64,
    /// the first item drawn, when the pane is too short for them all,
    pub first: i64,
    /// and how many are
    pub shown: i64,
}

impl<A> Default for PopupMenu<A> {
    fn default() -> Self {
        PopupMenu {
            x: 0,
            y: 0,
            items: Vec::new(),
            selected: 0,
            top: 0,
            left: 0,
            width: 0,
            first: 0,
            shown: 0,
        }
    }
}

/// MenuItem is one row of a PopupMenu. A separator has no label; a heading has a label and no
/// act. Default is a separator (Go's `menuItem{}`).
#[derive(Debug, Clone)]
pub struct MenuItem<A> {
    pub label: String,
    pub act: Option<A>,
}

impl<A> Default for MenuItem<A> {
    fn default() -> Self {
        MenuItem { label: String::new(), act: None }
    }
}

impl<A> PopupMenu<A> {
    /// move_ steps the menu's selection over the separators.
    pub fn move_(&mut self, by: i64) {
        let n = self.items.len() as i64;
        let mut i = self.selected + by;
        while i >= 0 && i < n {
            if let Some(it) = self.items.get(i as usize)
                && !it.label.is_empty()
                && it.act.is_some()
            {
                // not a separator or a heading
                self.selected = i;
                return;
            }
            if by == 0 {
                // Go loops forever here on a separator; nothing moves either way.
                return;
            }
            i += by;
        }
    }

    /// box_ draws the menu, sized to its labels and placed at the pointer, moved as needed to stay
    /// inside a pane rows by cols.
    pub fn box_(&mut self, rows: i64, cols: i64) -> Vec<String> {
        let mut w = 0;
        for it in &self.items {
            w = w.max(cell_width(&it.label));
        }
        w = (w + 4).min(cols);
        if w < 5 || rows < 3 {
            self.shown = 0; // nothing drawn, nothing to click
            return Vec::new();
        }
        let rule = rep("─", w - 2);
        let mut box_ = vec![format!("╭{rule}╮")];
        // A menu taller than the pane shows the items around the selected one.
        let n = self.items.len() as i64;
        self.shown = n.min(rows - 2);
        self.first = 0.max(self.first.min(n - self.shown));
        let sel = self.selected;
        if sel >= 0 && sel < self.first {
            self.first = sel;
        } else if sel < n && sel >= self.first + self.shown {
            self.first = sel - self.shown + 1;
        }
        for i in self.first..self.first + self.shown {
            let Some(it) = self.items.get(i as usize) else { continue };
            if it.label.is_empty() {
                box_.push(format!("├{rule}┤"));
            } else if i == self.selected {
                box_.push(format!("│{SGR_REV} {} {SGR_RESET}│", fit(&it.label, w - 4)));
            } else {
                box_.push(format!("│ {} │", fit(&it.label, w - 4)));
            }
        }
        box_.push(format!("╰{rule}╯"));
        self.width = w;
        self.left = 1.max(self.x.min(cols - w + 1));
        self.top = 1.max(self.y.min(rows - box_.len() as i64 + 1));
        box_
    }

    /// item_at is the index of the item drawn at a cell, or -1.
    pub fn item_at(&self, x: i64, y: i64) -> i64 {
        let mut i = y - self.top - 1;
        if x < self.left || x >= self.left + self.width || i < 0 || i >= self.shown {
            return -1;
        }
        i += self.first;
        match self.items.get(i as usize) {
            Some(it) if i >= 0 && !it.label.is_empty() => i,
            _ => -1,
        }
    }
}

/// Hit is a clickable span of the toolbar: columns x0..x1 (1-based), on any of its rows.
///
/// `act` is what a click does; the owner runs it (the log viewer's is LogAct).
#[derive(Debug, Clone, Default)]
pub struct Hit<A> {
    pub x0: i64,
    pub x1: i64,
    pub act: A,
}

/// run_logs_pane is the viewer for the device the picker passed in DEVICE_ENV. Opened without one,
/// it shows the picker first and streams in the same pane.
///
/// Keys: p or space pauses/resumes, 1-6 set the minimum level (V..F), / edits the filter text, r
/// toggles regex, s toggles system logs (not on Android), P edits the package id, a lists the
/// installed apps, c clears the view, C clears the device buffer (Android), j/k and PgUp/PgDn
/// scroll, G follows the tail again, q quits. In a field, Enter or Esc leaves it and Ctrl-U
/// empties it.
pub fn run_logs_pane() -> i32 {
    let Some(d) = device_from_env() else {
        return run_picker(false);
    };
    let c = match dial() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("jaca: {e}");
            return 1;
        }
    };
    std::thread::spawn(send_right_clicks_to_pane);
    let code = run_pane(Arc::clone(&c), move |p| {
        let v: ScreenRef = new_log_viewer(p, d, None);
        v
    });
    c.close();
    code
}

/// send_right_clicks_to_pane asks Herdr to pass right clicks to this pane, for the log row menu.
/// By default Herdr keeps them for its own pane menu (rename, split, close), which this turns off
/// for the logs pane; that menu's "Send right-clicks to pane" item turns it back.
pub fn send_right_clicks_to_pane() {
    // var_os: Go's os.Getenv keeps bytes that are not UTF-8.
    let id = std::env::var_os("HERDR_PANE_ID").unwrap_or_default();
    // exec.Command looks herdr up in $PATH; a failed lookup runs nothing.
    if !id.is_empty()
        && let Ok(herdr) = herdr_program(&env_or_os("HERDR_BIN_PATH", "herdr"))
    {
        let _ = std::process::Command::new(herdr)
            .args(["pane", "input", "--right-click", "pane"])
            .arg(&id)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

pub fn new_log_viewer(p: &Pane, d: Device, back: Option<Back>) -> Rc<RefCell<LogViewer>> {
    let v = new_screen(|me| LogViewer {
        me,
        p: p.clone(),
        device: d,
        back,
        follow: true,
        filter: LogFilter { hide_system_logs: true, ..Default::default() },
        ..Default::default()
    });
    v.borrow_mut().open();
    v
}

/// OpenedLogSession is a session logs.open returned, on its way to the loop. Dropped before the
/// loop takes its id (the pane quit while the call was in flight), it closes the session: nobody
/// will stream it.
struct OpenedLogSession {
    c: Arc<Client>,
    id: String,
}

impl Drop for OpenedLogSession {
    fn drop(&mut self) {
        LogViewer::close_remote(&self.c, &self.id);
    }
}

/// OpenInfo is logs.open's result.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct OpenInfo {
    #[serde(rename = "id")]
    id: String,
}

/// ListedLogSession is one entry of logs.list.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ListedLogSession {
    #[serde(rename = "id")]
    id: String,
    #[serde(rename = "state")]
    state: LogState,
}

impl LogViewer {
    /// open asks jacad for a stream off the loop; finish_open takes the result.
    pub fn open(&mut self) {
        if self.opening || !self.session.is_empty() {
            return;
        }
        (self.opening, self.err) = (true, String::new());
        let mut params = json!({
            "device": self.device,
            "autoStart": true,
            "displayName": self.device.display_model(),
        });
        if !self.applied.is_empty()
            && let Some(m) = params.as_object_mut()
        {
            m.insert("package".into(), self.applied.clone().into());
        }
        let c = self.p.client();
        let me = self.me.clone();
        self.p.go(
            move || -> Res<OpenedLogSession> {
                let info = c.call::<OpenInfo>("logs.open", params)?;
                Ok(OpenedLogSession { c, id: info.id })
            },
            move |r| {
                let mut r = Some(r);
                with_mut(&me, |v| {
                    if let Some(r) = r.take() {
                        v.finish_open(r.map(|mut s| std::mem::take(&mut s.id)));
                    }
                });
                // Not taken: the viewer is gone (Go's finishOpen with left set). Close the session
                // off the loop, as Go's `go v.closeRemote(id)` does: logs.close can take up to
                // TEARDOWN_TIMEOUT.
                if let Some(Ok(s)) = r {
                    std::thread::spawn(move || drop(s));
                }
            },
        );
    }

    /// close_remote closes a session in jacad. It takes the client rather than the viewer so it
    /// can run off the loop.
    pub fn close_remote(c: &Client, id: &str) {
        if !id.is_empty() {
            let _ = c.call_timeout::<Ignore>("logs.close", json!({ "id": id }), TEARDOWN_TIMEOUT);
        }
    }

    pub fn topics(id: &str) -> Vec<String> {
        vec![format!("logs.lines.{id}"), format!("logs.state.{id}")]
    }

    /// finish_open takes logs.open's result: the session's id, or why it failed.
    pub fn finish_open(&mut self, r: Res<String>) {
        self.opening = false;
        let id = match r {
            Ok(id) => id,
            Err(e) => {
                self.err = e.to_string();
                return;
            }
        };
        if self.left {
            let c = self.p.client();
            std::thread::spawn(move || LogViewer::close_remote(&c, &id));
            return;
        }
        self.session = id.clone();
        self.p.set_live("logs.close", &id);
        let _ = self.p.client().call_timeout::<Ignore>(
            "events.subscribe",
            json!({ "topics": LogViewer::topics(&id) }),
            SYNC_TIMEOUT,
        );
        // Lines published between logs.open and the subscribe never reach this connection; the
        // daemon's replay has them.
        self.backfill();
    }

    /// call runs a session method off the loop and shows why it failed, if it did.
    pub fn call(&self, method: &str, params: serde_json::Value) {
        let c = self.p.client();
        let me = self.me.clone();
        let method = method.to_string();
        self.p.go(
            move || c.call::<Ignore>(&method, params).err().map(|e| e.to_string()),
            move |err| {
                if let Some(err) = err {
                    with_mut(&me, |v| v.err = err);
                }
            },
        );
    }

    /// connect (re)starts the stream the way the app's transport button does: checked first, so a
    /// failure comes back as a status message.
    pub fn connect(&mut self) {
        if self.session.is_empty() {
            self.open();
            return;
        }
        self.err = String::new();
        self.call("logs.connect", json!({ "id": self.session }));
    }

    /// set_state mirrors the stream state; the package's PIDs become the filter's PID set.
    pub fn set_state(&mut self, st: LogState) {
        let new_len = st.pids.as_ref().map_or(0, |p| p.len());
        let old_len = self.state.pids.as_ref().map_or(0, |p| p.len());
        let mut changed = new_len != old_len || st.pids.is_none() != self.state.pids.is_none();
        let mut i = 0;
        while !changed && i < new_len {
            let a = st.pids.as_ref().and_then(|p| p.get(i));
            let b = self.state.pids.as_ref().and_then(|p| p.get(i));
            changed = a != b;
            i += 1;
        }
        self.state = st;
        if !changed {
            return;
        }
        self.filter.pids = None;
        if let Some(pids) = &self.state.pids {
            let mut set = std::collections::HashMap::with_capacity(pids.len());
            for pid in pids {
                set.insert(*pid, true);
            }
            self.filter.pids = Some(set);
        }
        self.refilter();
    }

    /// append_lines adds lines newer than the last one received. Seqs grow but skip values (one
    /// line can split into sub-seqs), so they order lines without revealing gaps; gaps are
    /// reported by events.dropped and filled by backfill. A scrolled-up view moves its offset by
    /// the visible lines added, so it holds still while the device keeps logging.
    pub fn append_lines(&mut self, batch: Vec<LogLine>) {
        let mut added = 0;
        for l in batch {
            if self.has_seq && l.seq <= self.last_seq {
                continue;
            }
            (self.last_seq, self.has_seq) = (l.seq, true);
            self.total += 1;
            if self.filter.matches(&l) {
                self.visible.push(l.clone());
                added += 1;
            }
            self.lines.push(l);
        }
        if !self.follow {
            self.offset += added;
        }
        // Trimmed in chunks so a full buffer isn't copied on every batch.
        let cut = self.lines.len() as i64 - MAX_LINES;
        if cut > MAX_LINES / 10 {
            self.lines = self.lines.split_off(cut as usize);
            self.dropped += cut;
            self.refilter();
        }
        self.clamp_offset();
    }

    /// refilter rebuilds the visible lines after the filter or the buffer's front changed.
    pub fn refilter(&mut self) {
        self.visible.clear();
        for l in &self.lines {
            if self.filter.matches(l) {
                self.visible.push(l.clone());
            }
        }
        self.clamp_offset();
    }

    /// backfill fetches the session's lines after the newest one received (all of the daemon's
    /// replay when there is none yet). Live batches that overlap it are skipped by append_lines.
    pub fn backfill(&mut self) {
        let mut params = json!({ "id": self.session, "limit": MAX_LINES });
        if self.has_seq
            && let Some(m) = params.as_object_mut()
        {
            m.insert("afterSeq".into(), self.last_seq.into());
        }
        if let Ok(lines) = self.p.client().call_timeout::<Vec<LogLine>>("logs.range", params, SYNC_TIMEOUT) {
            self.append_lines(lines);
        }
    }

    /// clear empties the scrollback (not the device buffer). last_seq stays, so a backfill can't
    /// bring the cleared lines back.
    pub fn clear(&mut self) {
        (self.lines, self.visible) = (Vec::new(), Vec::new());
        (self.total, self.dropped) = (0, 0);
        (self.follow, self.offset) = (true, 0);
        if !self.session.is_empty() {
            self.call("logs.resetPairing", json!({ "id": self.session }));
        }
    }

    /// shows_prompt is the app's connect prompt: a stopped stream with nothing to show.
    pub fn shows_prompt(&self) -> bool {
        !self.state.is_running && self.total == 0
    }

    /// notice is the line under the toolbar: a failed call or the stream's status message (red),
    /// else where the last export was saved. Returns (text, failed).
    pub fn notice(&self) -> (String, bool) {
        if !self.err.is_empty() {
            return (self.err.clone(), true);
        }
        if let Some(msg) = &self.state.status_message {
            return (msg.clone(), true);
        }
        (self.saved.clone(), false)
    }

    /// log_room is how many log lines fit between the toolbar and the status bar.
    pub fn log_room(&self) -> i64 {
        let (rows, _) = term_size();
        let mut room = rows - toolbar_rows(rows) - 1;
        if !self.notice().0.is_empty() {
            room -= 1;
        }
        1.max(room)
    }

    /// clamp_offset keeps a scrolled-up view on a full screen: at most the oldest page, never past
    /// it, so scrolling (or the buffer trimming under a view that holds still) can't leave it
    /// blank. A view back at the tail follows it again, unless lines are selected: those stay put.
    pub fn clamp_offset(&mut self) {
        let limit = 0.max(self.visible.len() as i64 - self.log_room());
        self.offset = 0.max(self.offset.min(limit));
        if self.offset == 0 && !self.sel.on {
            self.follow = true;
        }
    }

    /// window is the range of visible lines on screen: (start, end).
    pub fn window(&self) -> (i64, i64) {
        let end = 0.max(self.visible.len() as i64 - self.offset);
        (0.max(end - self.log_room()), end)
    }

    pub fn scroll(&mut self, by: i64) {
        self.follow = false;
        self.offset += by;
        self.clamp_offset();
    }

    /// export is the app's Export: the lines the filter keeps, as the device printed them, saved
    /// where the macOS save dialog says, under the device's name by default.
    pub fn export(&mut self) {
        let raw: Vec<&str> = self
            .visible
            .iter()
            .map(|l| if l.raw.is_empty() { l.message.as_str() } else { l.raw.as_str() })
            .collect();
        let text = raw.join("\n");
        let name = format!("{}.log", self.device.display_model().replace(['/', ':'], "-"));
        (self.err, self.saved) = (String::new(), String::new());
        let me = self.me.clone();
        self.p.go(
            move || -> Res<String> {
                let path = choose_save_path(&name)?;
                if !path.is_empty() {
                    write_export(&path, &text)?;
                }
                Ok(path)
            },
            move |r| {
                with_mut(&me, |v| match r {
                    Err(e) => v.err = e.to_string(),
                    Ok(path) => v.saved = path, // empty when the dialog was cancelled
                });
            },
        );
    }

    pub fn set_min_level(&mut self, level: i64) {
        self.filter.min_level = level;
        self.refilter();
    }

    pub fn toggle_regex(&mut self) {
        self.filter.is_regex = !self.filter.is_regex;
        self.filter.compile();
        self.refilter();
    }

    pub fn toggle_system_logs(&mut self) {
        self.filter.hide_system_logs = !self.filter.hide_system_logs;
        self.refilter();
    }

    /// blur leaves a text field the way clicking elsewhere does in the app: what was typed
    /// applies.
    pub fn blur(&mut self) {
        if self.focus == LogFocus::FocusPackage {
            let value = self.pkg.string().trim().to_string();
            self.set_package(&value);
        }
        self.focus = LogFocus::FocusLog;
    }

    /// mouse handles a click on the toolbar's chips and fields or on the apps list, and the wheel.
    pub fn mouse(&mut self, m: MouseEvent) {
        const WHEEL_UP: i64 = 64;
        const WHEEL_DOWN: i64 = 65;
        const WHEEL_LINES: i64 = 3;
        // A release is the report's final byte in SGR mode; some terminals send button 3 instead.
        let released = !m.press || (m.button & MOUSE_DRAG == 0 && m.button & 3 == 3);
        if self.sel.dragging && (m.button & MOUSE_DRAG != 0 || released) {
            self.drag_selection(m, released);
            return;
        }
        if !m.press {
            return;
        }
        if self.focus == LogFocus::FocusHelp {
            if m.button == 0 {
                // a click anywhere dismisses the popup
                self.focus = LogFocus::FocusLog;
            }
            return;
        }
        if self.focus == LogFocus::FocusFormat {
            if m.button == 0 {
                let action = match self.editor.as_mut() {
                    Some(e) => e.click(m.x, m.y),
                    None => EditorAction::EditorClose,
                };
                self.editor_do(action);
            }
            return;
        }
        if self.focus == LogFocus::FocusMenu {
            // A click on an item runs it; any other press closes the menu and keeps the selection.
            let menu = self.menu.take();
            self.close_menu();
            if let Some(menu) = menu {
                let i = menu.item_at(m.x, m.y);
                if m.button == 0
                    && i >= 0
                    && let Some(act) = menu.items.get(i as usize).and_then(|it| it.act.clone())
                {
                    act(self);
                }
            }
            return;
        }
        if self.focus == LogFocus::FocusApps {
            let rows = self.filtered_apps().len() as i64 + 1;
            if m.button == WHEEL_UP {
                self.app_selected = clamp_index(self.app_selected - 1, rows);
            } else if m.button == WHEEL_DOWN {
                self.app_selected = clamp_index(self.app_selected + 1, rows);
            } else if m.button != 0 {
            } else if self.retry_row != 0 && m.y == self.retry_row {
                self.load_apps();
            } else if self.app_start >= 0 && m.y >= self.app_top && self.app_start + m.y - self.app_top < rows
            {
                self.focus = LogFocus::FocusLog;
                let value = self.app_value(self.app_start + m.y - self.app_top);
                self.set_package(&value);
            }
            return;
        }
        match m.button {
            WHEEL_UP => {
                self.clear_selection();
                self.scroll(WHEEL_LINES);
            }
            WHEEL_DOWN => {
                self.clear_selection();
                self.scroll(-WHEEL_LINES);
            }
            0 => {
                self.blur();
                let (rows, _) = term_size();
                let line = m.y - self.log_top;
                if m.y <= toolbar_rows(rows) {
                    self.clear_selection();
                    // a hit inside another was added after it
                    for i in (0..self.hits.len()).rev() {
                        if let Some(h) = self.hits.get(i)
                            && m.x >= h.x0
                            && m.x <= h.x1
                        {
                            let act = h.act.clone();
                            act(self);
                            return;
                        }
                    }
                } else if m.y == rows && self.help_x0 > 0 && m.x >= self.help_x0 && m.x <= self.help_x1 {
                    self.focus = LogFocus::FocusHelp;
                } else if m.y == rows && self.format_x0 > 0 && m.x >= self.format_x0 && m.x <= self.format_x1
                {
                    self.open_format_editor();
                } else if line < 0 || line >= self.row_lines.len() as i64 {
                    self.clear_selection();
                } else if let Some(l) = self.row_lines.get(line as usize) {
                    // A press selects the line under it; dragging from here extends the selection.
                    let seq = l.seq;
                    self.select_lines(Selection {
                        on: true,
                        dragging: true,
                        anchor: seq,
                        cursor: seq,
                        ..Default::default()
                    });
                    self.copy_at_rest();
                }
            }
            2 => {
                // Like the app's table: a right click on a line outside the selection selects that
                // line, then the menu acts on the selection.
                let line = m.y - self.log_top;
                if line < 0 || line >= self.row_lines.len() as i64 {
                    return;
                }
                let Some(seq) = self.row_lines.get(line as usize).map(|l| l.seq) else { return };
                if !self.sel.has(seq) {
                    self.select_lines(Selection { on: true, anchor: seq, cursor: seq, ..Default::default() });
                }
                self.sel.dragging = false;
                self.open_row_menu(m.x, m.y);
            }
            _ => {}
        }
    }

    /// select_lines replaces the selection. The view is held where it is, so the lines under the
    /// selection stay put while the device keeps logging.
    pub fn select_lines(&mut self, mut s: Selection) {
        s.held = self.sel.held || self.follow;
        self.follow = false;
        self.sel = s;
    }

    /// selected_lines are the log lines the selection covers, on screen or scrolled away.
    pub fn selected_lines(&self) -> &[LogLine] {
        if !self.sel.on {
            return &[];
        }
        if self.sel.all {
            return &self.visible;
        }
        let (lo, hi) = (self.sel.anchor.min(self.sel.cursor), self.sel.anchor.max(self.sel.cursor));
        let from = self.visible.partition_point(|l| l.seq < lo);
        let to = self.visible.partition_point(|l| l.seq <= hi);
        self.visible.get(from..to).unwrap_or(&[])
    }

    /// copy_lines copies the selected lines whole (not cut at the pane's edge): in the saved copy
    /// format, or as messages only.
    pub fn copy_lines(&self, messages_only: bool) {
        let lines = self.selected_lines();
        if lines.is_empty() {
            return;
        }
        let text = render_lines(lines, &load_copy_format(&copy_format_path()), messages_only);
        self.copy(&text);
    }

    pub fn copy(&self, text: &str) {
        let write = COPY_TO_CLIPBOARD.get();
        let text = text.to_string();
        let me = self.me.clone();
        self.p.go(
            move || write(&text).err().map(|e| e.to_string()),
            move |err| {
                with_mut(&me, |v| {
                    if let Some(err) = err {
                        v.err = err;
                    } else {
                        let p = v.p.clone();
                        v.snack.show(&p, COPIED_NOTICE);
                    }
                });
            },
        );
    }

    /// open_row_menu shows the app's log row menu (LogNSTableView.menu) at a cell.
    pub fn open_row_menu(&mut self, x: i64, y: i64) {
        let n = self.selected_lines().len();
        let (mut lines, mut messages) = ("Copy Line".to_string(), "Copy Message only".to_string());
        if n > 1 {
            (lines, messages) = (format!("Copy {n} Lines"), format!("Copy {n} Messages only"));
        }
        let item = |label: String, act: LogAct| MenuItem { label, act: Some(act) };
        self.menu = Some(PopupMenu {
            x,
            y,
            items: vec![
                item(lines, Rc::new(|v: &mut LogViewer| v.copy_lines(false))),
                item(messages, Rc::new(|v: &mut LogViewer| v.copy_lines(true))),
                item("Copy Format…".to_string(), Rc::new(|v: &mut LogViewer| v.open_format_editor())),
                MenuItem::default(),
                item(
                    "Select All".to_string(),
                    Rc::new(|v: &mut LogViewer| {
                        v.select_lines(Selection { on: true, all: true, ..Default::default() })
                    }),
                ),
            ],
            ..Default::default()
        });
        self.focus = LogFocus::FocusMenu;
    }

    /// open_format_editor shows the app's Copy format sheet on the saved format.
    pub fn open_format_editor(&mut self) {
        self.menu = None;
        (self.editor, self.focus) =
            (Some(new_format_editor(&load_copy_format(&copy_format_path()))), LogFocus::FocusFormat);
    }

    /// editor_do ends the Copy format popup when a key or click asked to: Save writes the format
    /// to the file the app reads, so the app and the pane copy the same way.
    pub fn editor_do(&mut self, action: EditorAction) {
        if action == EditorAction::EditorStay {
            return;
        }
        if action == EditorAction::EditorSave
            && let Some(editor) = &self.editor
            && let Err(e) = save_copy_format(&copy_format_path(), &editor.format())
        {
            self.err = e.to_string();
        }
        (self.editor, self.focus) = (None, LogFocus::FocusLog);
    }

    pub fn close_menu(&mut self) {
        (self.menu, self.focus) = (None, LogFocus::FocusLog);
    }

    /// menu_key: arrows (or j/k) move, Enter runs the item, Esc closes the menu.
    pub fn menu_key(&mut self, k: &[u8]) {
        if is_esc(k) || (k.len() == 1 && k[0] == b'q') {
            self.close_menu();
        } else if is_up(k) {
            if let Some(menu) = self.menu.as_mut() {
                menu.move_(-1);
            }
        } else if is_down(k) {
            if let Some(menu) = self.menu.as_mut() {
                menu.move_(1);
            }
        } else if is_enter(k) {
            let menu = self.menu.take();
            self.close_menu();
            if let Some(menu) = menu
                && menu.selected >= 0
                && let Some(act) = menu.items.get(menu.selected as usize).and_then(|it| it.act.clone())
            {
                act(self);
            }
        }
    }

    /// drag_selection moves the selection's end to the line under the pointer and copies the
    /// selection when the button is released. With the pointer above or below the log lines the
    /// view scrolls that way, extending the selection, until the pointer comes back or the button
    /// is released.
    pub fn drag_selection(&mut self, m: MouseEvent, released: bool) {
        let line = m.y - self.log_top;
        let n = self.row_lines.len() as i64;
        if n == 0 {
            self.sel.edge = 0;
        } else if line < 0 {
            if let Some(l) = self.row_lines.first() {
                (self.sel.edge, self.sel.cursor) = (-1, l.seq);
            }
        } else if line >= n {
            if let Some(l) = self.row_lines.last() {
                (self.sel.edge, self.sel.cursor) = (1, l.seq);
            }
        } else if let Some(l) = self.row_lines.get(line as usize) {
            (self.sel.edge, self.sel.cursor) = (0, l.seq);
        }
        if released {
            (self.sel.dragging, self.sel.edge) = (false, 0);
            self.copy_lines(false);
            return;
        }
        if self.sel.edge != 0 && !self.sel.scrolling {
            self.edge_scroll();
        }
        self.copy_at_rest();
    }

    /// edge_scroll scrolls one line toward the pointer and repeats while the drag stays past that
    /// edge of the log lines.
    pub fn edge_scroll(&mut self) {
        self.sel.scrolling = self.sel.dragging && self.sel.edge != 0;
        if !self.sel.scrolling {
            return;
        }
        self.scroll(-self.sel.edge);
        let (start, end) = self.window();
        if end > start {
            let at = if self.sel.edge < 0 { start } else { end - 1 };
            if let Some(l) = self.visible.get(at as usize) {
                self.sel.cursor = l.seq;
            }
        }
        let me = self.me.clone();
        self.p.after(Duration::from_millis(40), move || {
            with_mut(&me, |v| v.edge_scroll());
        });
    }

    /// copy_at_rest copies the selection once the pointer has rested a moment during a drag, since
    /// a terminal that doesn't report the button's release would otherwise never copy.
    pub fn copy_at_rest(&mut self) {
        self.sel.moves += 1;
        let moves = self.sel.moves;
        let me = self.me.clone();
        self.p.after(Duration::from_millis(250), move || {
            with_mut(&me, |v| {
                if v.sel.dragging && v.sel.moves == moves && v.sel.edge == 0 {
                    v.copy_lines(false);
                }
            });
        });
    }

    /// clear_selection drops the highlight; a view that was following the tail follows it again.
    pub fn clear_selection(&mut self) {
        if self.sel.held {
            (self.follow, self.offset) = (true, 0);
        }
        self.sel = Selection::default();
    }

    pub fn edit_search(&mut self, k: &[u8]) {
        if is_enter(k) || is_esc(k) {
            self.focus = LogFocus::FocusLog;
            return;
        }
        if self.search.handle(k) {
            self.filter.query = self.search.string();
            self.filter.compile();
            self.refilter();
        }
    }

    /// edit_package applies the field on Enter; Esc puts back the package in effect.
    pub fn edit_package(&mut self, k: &[u8]) {
        if is_enter(k) {
            self.focus = LogFocus::FocusLog;
            let value = self.pkg.string().trim().to_string();
            self.set_package(&value);
        } else if is_esc(k) {
            self.focus = LogFocus::FocusLog;
            let applied = self.applied.clone();
            self.pkg.set(&applied);
        } else {
            self.pkg.handle(k);
        }
    }

    /// set_package targets an app (empty = the whole device): jacad tracks its PIDs and reports
    /// them in the stream state, which narrows the filter.
    pub fn set_package(&mut self, value: &str) {
        self.pkg.set(value);
        if value == self.applied {
            return;
        }
        (self.applied, self.err) = (value.to_string(), String::new());
        if !self.session.is_empty() {
            self.call("logs.setPackage", json!({ "id": self.session, "package": value }));
        }
    }

    pub fn open_apps(&mut self) {
        self.focus = LogFocus::FocusApps;
        self.app_query.set("");
        self.app_selected = 0;
        // Fetched again while there is nothing to show, so reopening retries a failed listing.
        if !self.apps_loaded {
            self.load_apps();
        }
    }

    pub fn load_apps(&mut self) {
        if self.apps_loading {
            return;
        }
        self.apps_loading = true;
        let id = self.device.id.clone();
        let c = self.p.client();
        let me = self.me.clone();
        self.p.go(
            move || c.call::<Vec<AppEntry>>("devices.apps", json!({ "deviceID": id })).unwrap_or_default(),
            move |list| {
                with_mut(&me, |v| {
                    v.apps_loading = false;
                    if !list.is_empty() {
                        // keep the last list when a refresh comes back empty
                        v.apps = list;
                    }
                    v.apps_loaded = !v.apps.is_empty();
                });
            },
        );
    }

    pub fn filtered_apps(&self) -> Vec<AppEntry> {
        let q = cw_go_lower(&self.app_query.string());
        if q.is_empty() {
            return self.apps.clone();
        }
        let mut out = Vec::new();
        for a in &self.apps {
            if cw_go_lower(&a.id).contains(&q) || cw_go_lower(&a.display()).contains(&q) {
                out.push(a.clone());
            }
        }
        out
    }

    pub fn apps_key(&mut self, k: &[u8]) {
        // Row 0 is "All processes"; the filtered apps follow.
        let rows = self.filtered_apps().len() as i64 + 1;
        if is_esc(k) {
            self.focus = LogFocus::FocusLog;
        } else if is_arrow_up(k) {
            self.app_selected = clamp_index(self.app_selected - 1, rows);
        } else if is_arrow_down(k) {
            self.app_selected = clamp_index(self.app_selected + 1, rows);
        } else if is_enter(k) {
            if self.apps_loading {
            } else if self.apps.is_empty() {
                self.load_apps();
            } else {
                self.focus = LogFocus::FocusLog;
                let value = self.app_value(self.app_selected);
                self.set_package(&value);
            }
        } else if self.app_query.handle(k) {
            self.app_selected = 0;
        }
    }

    /// app_value is what selecting a row targets. Android and the simulator resolve the package or
    /// bundle id to PIDs; a physical iOS device scopes by process name, which is the display name.
    pub fn app_value(&self, row: i64) -> String {
        let apps = self.filtered_apps();
        if row <= 0 || row > apps.len() as i64 {
            return String::new();
        }
        let Some(a) = apps.get((row - 1) as usize) else { return String::new() };
        if self.device.platform == "iosDevice" {
            return a.display();
        }
        a.id.clone()
    }

    /// help_keys are the viewer's keys for the ? popup. Labels are the app's where it has one (the
    /// toolbar's chips, placeholders and tooltips); the rest are placeholders that need specified
    /// copy.
    pub fn help_keys(&self) -> Vec<[String; 2]> {
        let mut keys = key_pairs(&[["1-6", "Minimum level"], ["/", "Filter text"], ["r", "Regex"]]);
        if self.device.platform != "android" {
            keys.extend(key_pairs(&[["s", "System logs"]]));
        }
        keys.extend(key_pairs(&[
            ["P", "Package id"],
            ["a", "Choose app / package"],
            ["p  space", "Pause / unpause"],
            ["c", "Clear view"],
        ]));
        if self.device.platform == "android" {
            keys.extend(key_pairs(&[["C", "Clear device buffer"]]));
        }
        keys.extend(key_pairs(&[
            ["j  k  PgUp  PgDn", "Scroll"],
            ["Shift+PgDn  G", "Follow tail"],
            ["S", "Export"],
            ["y", "Copy format"],
            ["?", "Help"],
            ["q", "Quit"],
        ]));
        keys
    }

    /// help_box is the viewer's keys popup.
    pub fn help_box(&self, rows: i64, cols: i64) -> Vec<String> {
        keys_box(&self.help_keys(), rows, cols)
    }

    /// toolbar is the app's filter row: level chips, regex, system logs, the filter text and the
    /// package id. Three rows tall, a selected chip is a block of its color and the fields are
    /// boxes; one row tall, chips are a single cell high and the fields are underlined. Where the
    /// two fields don't fit, the chips lose their padding first; chips that still don't fit are
    /// left out, and the fields share the width that remains.
    pub fn toolbar(&mut self, cols: i64, height: i64) -> Vec<String> {
        let mut pad = 2;
        if height >= 3 {
            pad = 3;
        }
        let (mut rows, complete) = self.toolbar_with(cols, height, pad);
        if !complete {
            (rows, _) = self.toolbar_with(cols, height, 1);
        }
        rows
    }

    /// toolbar_with builds the toolbar with pad cells each side of a chip's label, and reports
    /// whether it holds both text fields: (rows, complete).
    pub fn toolbar_with(&mut self, cols: i64, height: i64, pad: i64) -> (Vec<String>, bool) {
        let tall = height >= 3;
        let mut complete = false;
        let mut bar = ToolbarRows { top: String::new(), mid: String::new(), bottom: String::new(), used: 0 };
        self.hits.clear();
        let mut hits: Vec<Hit<LogAct>> = Vec::new();
        for (i, short) in LEVEL_SHORT.iter().enumerate() {
            let selected = LEVEL_CHIP.get(i).cloned().unwrap_or_default();
            let level = i as i64;
            bar.chip(
                &mut hits,
                cols,
                pad,
                short,
                &selected,
                self.filter.min_level == level,
                Rc::new(move |v: &mut LogViewer| v.set_min_level(level)),
            );
        }
        let bold_rev = format!("{SGR_BOLD}{SGR_REV}");
        bar.chip(
            &mut hits,
            cols,
            pad,
            ".*",
            &bold_rev,
            self.filter.is_regex,
            Rc::new(|v: &mut LogViewer| v.toggle_regex()),
        );
        if self.device.platform != "android" {
            bar.chip(
                &mut hits,
                cols,
                pad,
                "System logs",
                &bold_rev,
                !self.filter.hide_system_logs,
                Rc::new(|v: &mut LogViewer| v.toggle_system_logs()),
            );
        }
        // The app's Export action, where it still leaves the two fields a useful width.
        let label = "Export";
        if cols - bar.used - 1 - cell_width(label) - 2 * pad >= 2 * FIELD_ROOM {
            bar.chip(&mut hits, cols, pad, label, &bold_rev, false, Rc::new(|v: &mut LogViewer| v.export()));
        }

        // The app's placeholders, capitalized. The filter text takes three fifths of what is left.
        const MIN_FIELD: i64 = 12;
        let mut placeholder = "Filter text…";
        if self.filter.is_regex {
            placeholder = "Regex…";
        }
        let search_w = (cols - bar.used - 2) * 3 / 5;
        if search_w >= MIN_FIELD {
            bar.field(
                &mut hits,
                tall,
                &self.search,
                placeholder,
                self.focus == LogFocus::FocusSearch,
                LogFocus::FocusSearch,
                search_w,
                None,
            );
            let pkg_w = cols - bar.used - 1;
            if pkg_w >= MIN_FIELD {
                bar.field(
                    &mut hits,
                    tall,
                    &self.pkg,
                    "Package id…",
                    self.focus == LogFocus::FocusPackage,
                    LogFocus::FocusPackage,
                    pkg_w,
                    Some(Rc::new(|v: &mut LogViewer| v.open_apps())),
                );
                complete = true;
            }
        }
        self.hits = hits;
        if !tall {
            return (vec![bar.mid], complete);
        }
        (vec![bar.top, bar.mid, bar.bottom], complete)
    }

    /// status_bar is the app's: a dot for the stream, the counts, and the device on the right.
    pub fn status_bar(&mut self, cols: i64) -> String {
        if cols < 2 {
            return String::new();
        }
        let mut dot = SGR_DIM.to_string();
        if self.state.is_running {
            dot = SGR_GREEN.to_string();
        }
        // A stream the user paused says so, in the caution color, where there is room for it.
        const LABEL: &str = " Paused ";
        let (mut badge, mut used) = (String::new(), 2);
        if self.paused && !self.state.is_running && cols > used + LABEL.len() as i64 {
            (badge, used) =
                (format!("{}{LABEL}{SGR_RESET} ", badge_style(&COLOR_YELLOW)), used + LABEL.len() as i64 + 1);
        }
        let mut counts = format!("{} shown  {} total", self.visible.len(), self.total);
        if self.dropped > 0 {
            counts += &format!("  {} dropped", self.dropped);
        }
        counts = clip(&counts, 0.max(cols - used));
        used += cell_width(&counts);
        let name = clip(&sanitize(&self.device.display_model()), 0.max(cols - used - 2));
        // Help and Copy format sit left of the device name, each where there is room for it.
        const HELP: &str = "Help";
        const FORMAT: &str = "Copy format";
        const GAP: i64 = 3;
        let (mut buttons, mut buttons_w) = (String::new(), 0);
        (self.help_x0, self.help_x1, self.format_x0, self.format_x1) = (0, 0, 0, 0);
        let name_w = cell_width(&name);
        let right = cols - name_w; // the last column before the name
        let mut place = |label: &str| -> (i64, i64) {
            let label_w = label.len() as i64;
            if cols - used - name_w - buttons_w - label_w - GAP < 2 {
                return (0, 0);
            }
            buttons = format!("{SGR_UNDER}{label}{SGR_RESET}{}{buttons}", rep(" ", GAP));
            buttons_w += label_w + GAP;
            (right - buttons_w + 1, right - buttons_w + label_w)
        };
        (self.format_x0, self.format_x1) = place(FORMAT);
        (self.help_x0, self.help_x1) = place(HELP);
        let pad = rep(" ", 0.max(cols - used - name_w - buttons_w));
        format!(
            "{dot}●{SGR_RESET} {badge}{SGR_DIM}{counts}{SGR_RESET}{pad}{buttons}{SGR_DIM}{name}{SGR_RESET}"
        )
    }

    /// draw_apps is the app's package picker: a search field over "All processes" and the
    /// installed apps, user apps marked with a dot. Its rows are added to frame (Go's `line`).
    pub fn draw_apps(&mut self, frame: &mut Vec<String>, rows: i64, cols: i64) {
        // The search field is a box the pane's width, like the toolbar's fields, where there is
        // room.
        let mut head = 2;
        if toolbar_rows(rows) == 3 && cols >= 12 {
            for row in boxed_field(&self.app_query, "Search apps…", true, cols, "") {
                frame.push(row);
            }
            head = 4;
        } else {
            frame.push(render_field(&self.app_query, "Search apps…", true, cols.min(40), SGR_UNDER));
        }
        frame.push(String::new());
        (self.app_top, self.app_start, self.retry_row) = (head + 1, -1, 0);
        if self.apps_loading && self.apps.is_empty() {
            frame.push(format!("{SGR_DIM}…{SGR_RESET}"));
        } else if self.apps.is_empty() {
            frame.push(format!("{SGR_DIM}No apps found on this device.{SGR_RESET}"));
            frame.push(String::new());
            frame.push(format!("{SGR_REV} Retry {SGR_RESET}"));
            self.retry_row = head + 3;
        } else {
            let apps = self.filtered_apps();
            self.app_selected = clamp_index(self.app_selected, apps.len() as i64 + 1);
            let room = 1.max(rows - head - 1);
            let start = list_window(self.app_selected, room);
            self.app_start = start;
            let mut i = start;
            while i <= apps.len() as i64 && i < start + room {
                if i == 0 {
                    frame.push(list_row(
                        &format!("  {}", clip("All processes", 0.max(cols - 4))),
                        self.app_selected == 0,
                        cols,
                    ));
                    i += 1;
                    continue;
                }
                let Some(a) = apps.get((i - 1) as usize) else { break };
                let mut dot = "  ".to_string();
                if a.is_user_app {
                    dot = format!("{}•{SGR_RESET} ", *SGR_GREEN);
                }
                let title = clip(&sanitize(&a.display()), 0.max(cols - 4));
                let mut subtitle = String::new();
                let rest = cols - 4 - cell_width(&title) - 2;
                if a.name.is_some() && rest > 0 {
                    subtitle = format!("  {SGR_DIM}{}{SGR_RESET}", clip(&sanitize(&a.id), rest));
                }
                frame.push(list_row(&format!("{dot}{title}{subtitle}"), i == self.app_selected, cols));
                i += 1;
            }
        }
    }
}

/// ToolbarRows is the toolbar being built: its three rows and the cells used so far (Go's `top`,
/// `mid`, `bottom` and `used`, with its `add`, `chip` and `field` closures as methods).
struct ToolbarRows {
    top: String,
    mid: String,
    bottom: String,
    used: i64,
}

impl ToolbarRows {
    fn add(&mut self, hits: &mut Vec<Hit<LogAct>>, w: i64, t: &str, m: &str, b: &str, act: LogAct) {
        let gap = rep(" ", self.used.min(1));
        self.top.push_str(&format!("{gap}{t}"));
        self.mid.push_str(&format!("{gap}{m}"));
        self.bottom.push_str(&format!("{gap}{b}"));
        self.used += gap.len() as i64 + w;
        hits.push(Hit { x0: self.used - w + 1, x1: self.used, act });
    }

    #[allow(clippy::too_many_arguments)]
    fn chip(
        &mut self,
        hits: &mut Vec<Hit<LogAct>>,
        cols: i64,
        pad: i64,
        label: &str,
        selected: &str,
        on: bool,
        act: LogAct,
    ) {
        let w = cell_width(label) + 2 * pad;
        if self.used + self.used.min(1) + w > cols {
            return;
        }
        let mut style = "";
        if on {
            style = selected;
        }
        let blank = format!("{style}{}{SGR_RESET}", rep(" ", w));
        let mid = format!("{style}{}{label}{}{SGR_RESET}", rep(" ", pad), rep(" ", pad));
        self.add(hits, w, &blank, &mid, &blank, act);
    }

    // field draws a text field w cells wide, borders included when tall.
    // field draws a text field w cells wide, borders included when tall. With open set, a down
    // arrow at its right end runs it (the package field's list of installed apps).
    #[allow(clippy::too_many_arguments)]
    fn field(
        &mut self,
        hits: &mut Vec<Hit<LogAct>>,
        tall: bool,
        t: &TextInput,
        placeholder: &str,
        focused: bool,
        target: LogFocus,
        w: i64,
        open: Option<LogAct>,
    ) {
        let focus: LogAct = Rc::new(move |v: &mut LogViewer| v.focus = target);
        let mut button = "";
        if open.is_some() {
            button = "▼";
        }
        if !tall && open.is_some() {
            let m = format!(
                "{} {SGR_BOLD}{button}{SGR_RESET}",
                render_field(t, placeholder, focused, w - 2, SGR_UNDER)
            );
            self.add(hits, w, "", &m, "", focus);
        } else if !tall {
            self.add(hits, w, "", &render_field(t, placeholder, focused, w, SGR_UNDER), "", focus);
        } else {
            let [b0, b1, b2] = boxed_field(t, placeholder, focused, w, button);
            self.add(hits, w, &b0, &b1, &b2, focus);
        }
        if let Some(open) = open {
            // The arrow's compartment; later hits win over the field's.
            hits.push(Hit {
                x0: (self.used - w + 1).max(self.used - BUTTON_CELLS),
                x1: self.used,
                act: open,
            });
        }
    }
}

/// write_export writes an export's text to path (Go's os.WriteFile with 0o644).
fn write_export(path: &str, text: &str) -> Res<()> {
    crate::logcopy::go_write_file(path, text.as_bytes(), 0o644)
}

/// rep is strings.Repeat that gives "" for a count below one instead of panicking.
fn rep(s: &str, n: i64) -> String {
    s.repeat(n.max(0) as usize)
}

impl Screen for LogViewer {
    fn handle_event(&mut self, ev: Event) {
        if self.session.is_empty() {
            return;
        }
        let lines_topic = format!("logs.lines.{}", self.session);
        let state_topic = format!("logs.state.{}", self.session);
        if ev.topic == lines_topic {
            if let Ok(batch) = ev.decode::<Vec<LogLine>>() {
                self.append_lines(batch);
            }
        } else if ev.topic == state_topic {
            if let Ok(st) = ev.decode::<LogState>() {
                self.set_state(st);
            }
        } else if ev.topic == "events.dropped" {
            let Ok(note) = ev.decode::<DroppedNote>() else { return };
            if note.topic == lines_topic {
                self.backfill();
            } else if note.topic == state_topic
                && let Ok(sessions) =
                    self.p.client().call_timeout::<Vec<ListedLogSession>>("logs.list", (), SYNC_TIMEOUT)
            {
                for s in sessions {
                    if s.id == self.session {
                        self.set_state(s.state);
                    }
                }
            }
        }
    }

    fn handle_key(&mut self, k: &[u8]) -> bool {
        if k.len() == 1 && k[0] == 0x03 {
            return true;
        }
        if let Some(m) = parse_mouse(k) {
            self.mouse(m);
            return false;
        }
        self.saved = String::new(); // the export note lasts until the next key
        if self.focus == LogFocus::FocusMenu {
            self.menu_key(k);
            return false;
        }
        if self.focus == LogFocus::FocusFormat {
            let action = match self.editor.as_mut() {
                Some(e) => e.key(k),
                None => EditorAction::EditorClose,
            };
            self.editor_do(action);
            return false;
        }
        if self.sel.on {
            // Any key drops the selection; Esc does only that.
            self.clear_selection();
            if is_esc(k) {
                return false;
            }
        }
        if self.focus == LogFocus::FocusHelp {
            // Dismissed by Esc, Enter, q or ? again.
            if is_esc(k) || is_enter(k) || (k.len() == 1 && (k[0] == b'q' || k[0] == b'?')) {
                self.focus = LogFocus::FocusLog;
            }
            return false;
        }
        match self.focus {
            LogFocus::FocusSearch => {
                self.edit_search(k);
                return false;
            }
            LogFocus::FocusPackage => {
                self.edit_package(k);
                return false;
            }
            LogFocus::FocusApps => {
                self.apps_key(k);
                return false;
            }
            _ => {}
        }
        let android = self.device.platform == "android";
        let Some(&c) = k.first() else { return false };
        if k.len() != 1 {
            if is_up(k) {
                self.scroll(1);
            } else if is_down(k) {
                self.scroll(-1);
            } else if is_shift_page_down(k) {
                (self.follow, self.offset) = (true, 0); // Follow tail; scrolling up leaves it
            } else if is_page_up(k) {
                let room = self.log_room();
                self.scroll(room);
            } else if is_page_down(k) {
                let room = self.log_room();
                self.scroll(-room);
            }
        } else if c == b'q' {
            return true;
        } else if c == 0x1b {
            if let Some(back) = self.back.clone() {
                self.leave(false);
                back();
            }
        } else if c == b'k' {
            self.scroll(1);
        } else if c == b'j' {
            self.scroll(-1);
        } else if c == b'G' {
            (self.follow, self.offset) = (true, 0);
        } else if c == b'S' || c == b'e' {
            self.export();
        } else if c == b'y' {
            self.open_format_editor();
        } else if c == b' ' || c == b'p' {
            if self.state.is_running {
                self.paused = true;
                self.call("logs.stop", json!({ "id": self.session }));
            } else {
                self.paused = false;
                self.connect();
            }
        } else if c == b'\r' || c == b'\n' {
            if self.shows_prompt() && !self.opening && !self.state.is_connecting {
                self.connect();
            }
        } else if (b'1'..=b'6').contains(&c) {
            self.set_min_level((c - b'1') as i64);
        } else if c == b'r' {
            self.toggle_regex();
        } else if c == b's' && !android {
            self.toggle_system_logs();
        } else if c == b'?' {
            self.focus = LogFocus::FocusHelp;
        } else if c == b'/' {
            self.focus = LogFocus::FocusSearch;
        } else if c == b'P' {
            self.focus = LogFocus::FocusPackage;
        } else if c == b'a' {
            self.open_apps();
        } else if c == b'c' {
            self.clear();
        } else if c == b'C' && android && !self.session.is_empty() {
            self.clear();
            self.call("logs.clearDeviceBuffer", json!({ "id": self.session }));
        }
        false
    }

    fn draw(&mut self) {
        let (rows, cols) = term_size();
        let mut frame: Vec<String> = Vec::new();

        if self.focus == LogFocus::FocusApps {
            self.draw_apps(&mut frame, rows, cols);
            paint_rows(&frame);
            return;
        }

        for row in self.toolbar(cols, toolbar_rows(rows)) {
            frame.push(row);
        }
        let (text, failed) = self.notice();
        if failed {
            frame.push(format!("{}{}{SGR_RESET}", *SGR_RED, fit(&sanitize(&text), cols)));
        } else if !text.is_empty() {
            frame.push(format!("{}{}{SGR_RESET}", *SGR_GREEN, fit(&format!("↓ {}", sanitize(&text)), cols)));
        }
        self.clamp_offset(); // the notice line or the pane size may have changed
        let room = self.log_room();
        let mut drawn;
        (self.log_top, self.row_lines) = (frame.len() as i64 + 1, Vec::new());
        if self.shows_prompt() {
            let mut action = format!("{SGR_REV} Try to Connect {SGR_RESET}");
            if self.opening || self.state.is_connecting {
                action = "Connecting…".to_string();
            }
            let prompt = [
                String::new(),
                format!("{SGR_BOLD}{}{SGR_RESET}", clip(&sanitize(&self.device.display_model()), cols)),
                format!("{SGR_DIM}Disconnected{SGR_RESET}"),
                String::new(),
                action,
            ];
            let n = (prompt.len() as i64).min(room);
            for l in prompt.iter().take(n.max(0) as usize) {
                frame.push(l.clone());
            }
            drawn = n;
        } else {
            let (start, end) = self.window();
            let shown: Vec<LogLine> =
                self.visible.get(start as usize..end as usize).map(|s| s.to_vec()).unwrap_or_default();
            for l in shown {
                let mut row = render_log_line(&l, cols);
                // A selected line is drawn plain and reversed.
                if self.sel.has(l.seq) {
                    row = format!("{SGR_REV}{}{SGR_RESET}", strip_sgr(&row));
                }
                self.row_lines.push(l);
                frame.push(row);
            }
            drawn = end - start;
        }
        while drawn < room {
            frame.push(String::new());
            drawn += 1;
        }
        let bar = self.status_bar(cols);
        frame.push(bar);
        if self.focus == LogFocus::FocusHelp {
            let box_ = self.help_box(rows, cols);
            if let Some(first) = box_.first() {
                // centered
                let left = 0.max((cols - cell_width(&strip_sgr(first))) / 2);
                frame = overlay(frame, &box_, 0.max((rows - box_.len() as i64) / 2), left);
            }
        } else if self.focus == LogFocus::FocusFormat
            && let Some(editor) = self.editor.as_mut()
        {
            let box_ = editor.box_(rows, cols);
            frame = overlay(frame, &box_, editor.top - 1, editor.left - 1);
        } else if self.focus == LogFocus::FocusMenu
            && let Some(menu) = self.menu.as_mut()
        {
            let box_ = menu.box_(rows, cols);
            frame = overlay(frame, &box_, menu.top - 1, menu.left - 1);
        }
        let frame = self.snack.over(frame, rows, cols);
        paint_rows(&frame);
    }

    fn leave(&mut self, wait: bool) {
        self.left = true;
        if self.session.is_empty() {
            return;
        }
        let id = std::mem::take(&mut self.session);
        self.p.set_live("", "");
        let c = self.p.client();
        let teardown = move || {
            let _ = c.call_timeout::<Ignore>(
                "events.unsubscribe",
                json!({ "topics": LogViewer::topics(&id) }),
                TEARDOWN_TIMEOUT,
            );
            LogViewer::close_remote(&c, &id);
        };
        if wait {
            teardown();
        } else {
            std::thread::spawn(teardown);
        }
    }
}

/// choose_save_path shows the macOS save dialog, starting in Downloads with the given file name,
/// and returns the chosen path: empty when the user cancels. The dialog asks before replacing a
/// file.
pub fn choose_save_path(name: &str) -> Res<String> {
    // exec.Command looks osascript up in $PATH first and fails with exec.Error's text.
    let bin = go_look_path("osascript")?;
    let mut cmd = std::process::Command::new(&bin);
    cmd.args([
        "-e",
        "on run argv",
        "-e",
        "tell current application to activate",
        "-e",
        "set f to choose file name default name (item 1 of argv) default location (path to downloads folder)",
        "-e",
        "return POSIX path of f",
        "-e",
        "end run",
        name,
    ]);
    // CombinedOutput: stdout and stderr in the order the dialog wrote them.
    let (status, combined) = crate::rpc::combined_output(&mut cmd)
        .map_err(|e| format!("fork/exec {}: {}", bin.display(), crate::rpc::go_errno_text(&e)))?;
    let text = String::from_utf8_lossy(&combined).trim().to_string();
    if status.success() {
        return Ok(text);
    }
    if text.contains("-128") {
        // userCanceledErr
        return Ok(String::new());
    }
    if !text.is_empty() {
        return Err(text.into());
    }
    Err(exit_status_text(&status).into())
}

/// COPY_TO_CLIPBOARD puts text on the macOS pasteboard. A seam so tests don't touch it.
#[allow(clippy::type_complexity)]
pub static COPY_TO_CLIPBOARD: Seam<dyn Fn(&str) -> Res<()> + Send + Sync> =
    Seam::new(|| Arc::new(copy_to_clipboard_default));

/// copy_to_clipboard runs COPY_TO_CLIPBOARD.
pub fn copy_to_clipboard(text: &str) -> Res<()> {
    (COPY_TO_CLIPBOARD.get())(text)
}

/// copy_to_clipboard_default is the live COPY_TO_CLIPBOARD: COPY_BYTES_TO_CLIPBOARD.
fn copy_to_clipboard_default(text: &str) -> Res<()> {
    (COPY_BYTES_TO_CLIPBOARD.get())(text.as_bytes())
}

/// COPY_BYTES_TO_CLIPBOARD puts bytes on the macOS pasteboard unchanged, as Go's
/// copyToClipboard(string(b)) does with bytes that are not UTF-8. A seam so tests don't touch it.
#[allow(clippy::type_complexity)]
pub static COPY_BYTES_TO_CLIPBOARD: Seam<dyn Fn(&[u8]) -> Res<()> + Send + Sync> =
    Seam::new(|| Arc::new(copy_bytes_to_clipboard_default));

/// copy_bytes_to_clipboard_default is the live COPY_BYTES_TO_CLIPBOARD: pbcopy.
fn copy_bytes_to_clipboard_default(text: &[u8]) -> Res<()> {
    // exec.Command looks pbcopy up in $PATH first, and fails with exec.Error's text.
    let bin = go_look_path("pbcopy")?;
    let mut child = std::process::Command::new(&bin)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // A write error shows as the exit status, as cmd.Run reports it.
        let _ = stdin.write_all(text);
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(exit_status_text(&status).into());
    }
    Ok(())
}

/// LEVEL_CHIP is a selected level chip's style: the level's badge color as its background.
pub static LEVEL_CHIP: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut chip = vec!["\x1b[1;7m".to_string()];
    chip.extend(LEVEL_BADGE.iter().skip(1).cloned());
    chip
});

/// boxed_field is a text field in a three-row box w cells wide, its border bold while focused.
/// button, when not empty, is a one-cell glyph in its own compartment at the field's right end
/// (w at least 9 then, else 5).
pub fn boxed_field(t: &TextInput, placeholder: &str, focused: bool, w: i64, button: &str) -> [String; 3] {
    let mut border = SGR_DIM;
    if focused {
        border = SGR_BOLD;
    }
    if button.is_empty() {
        let rule = rep("─", w - 2);
        return [
            format!("{border}╭{rule}╮{SGR_RESET}"),
            format!(
                "{border}│{SGR_RESET} {} {border}│{SGR_RESET}",
                render_field(t, placeholder, focused, w - 4, "")
            ),
            format!("{border}╰{rule}╯{SGR_RESET}"),
        ];
    }
    // The compartment is a divider, a space, the glyph, a space.
    let rule = rep("─", w - 2 - BUTTON_CELLS);
    [
        format!("{border}╭{rule}┬───╮{SGR_RESET}"),
        format!(
            "{border}│{SGR_RESET} {} {border}│{SGR_RESET} {SGR_BOLD}{button}{SGR_RESET} {border}│{SGR_RESET}",
            render_field(t, placeholder, focused, w - 4 - BUTTON_CELLS, "")
        ),
        format!("{border}╰{rule}┴───╯{SGR_RESET}"),
    ]
}

/// BUTTON_CELLS is the width a boxed field's button compartment adds: its divider and three cells.
pub const BUTTON_CELLS: i64 = 4;

/// keys_box is a keys popup: a bordered box sized to its text, fitted to a small pane. A box too
/// tall first loses its blank rows, then puts the keys in two columns where the pane is wide
/// enough; only then are the rows that still don't fit cut.
pub fn keys_box(keys: &[[String; 2]], rows: i64, cols: i64) -> Vec<String> {
    let (mut key_w, mut text_w) = (0, 0);
    for k in keys {
        (key_w, text_w) = (key_w.max(cell_width(&k[0])), text_w.max(cell_width(&k[1])));
    }
    // Two cells of padding inside each border, three between a key and its text, and four
    // between two columns of keys.
    let pair_w = key_w + 3 + text_w;
    let two_columns = 2 * pair_w + 4 + 6 <= cols;
    let over = pair_w + 6 - cols;
    if over > 0 {
        text_w -= over;
    }
    if text_w < 1 || rows < 3 {
        return Vec::new();
    }
    let pair =
        |k: &[String; 2]| format!("{SGR_BOLD}{}{SGR_RESET}   {}", fit(&k[0], key_w), fit(&k[1], text_w));
    let build = |columns: i64, spacers: bool| -> Vec<String> {
        let mut w = key_w + 3 + text_w + 6;
        if columns == 2 {
            w = 2 * (key_w + 3 + text_w) + 4 + 6;
        }
        let rule = rep("─", w - 2);
        let blank = format!("│{}│", rep(" ", w - 2));
        // Under a blank row, the close button at the right, like Herdr's overlays.
        let mut close_row = blank.clone();
        let room = w - 2 - ESC_CLOSE.len() as i64 - 2;
        if room >= 0 {
            close_row = format!("│{}{}  │", rep(" ", room), close_button(ESC_CLOSE));
        }
        let mut box_ = vec![titled_border("Help", w)];
        if spacers {
            box_.extend([blank.clone(), close_row, blank.clone()]);
        } else {
            box_.push(close_row);
        }
        if columns == 2 {
            // The keys run down the left column, then down the right one.
            let half = keys.len().div_ceil(2);
            for i in 0..half {
                let mut right = rep(" ", key_w + 3 + text_w);
                if let Some(k) = keys.get(i + half) {
                    right = pair(k);
                }
                if let Some(k) = keys.get(i) {
                    box_.push(format!("│  {}    {right}  │", pair(k)));
                }
            }
        } else {
            for k in keys {
                box_.push(format!("│  {}  │", pair(k)));
            }
        }
        if spacers {
            box_.push(blank);
        }
        box_.push(format!("╰{rule}╯"));
        box_
    };
    let mut box_ = build(1, true);
    if box_.len() as i64 > rows {
        box_ = build(1, false);
    }
    if box_.len() as i64 > rows && two_columns {
        box_ = build(2, true);
        if box_.len() as i64 > rows {
            box_ = build(2, false);
        }
    }
    if box_.len() as i64 > rows {
        // Keep the borders and the last key row (Quit), and drop the rows above it that don't
        // fit. A cut box has no spacers, so the row above the bottom border holds the last key.
        if rows >= 3 {
            let n = box_.len();
            let tail = [box_[n - 2].clone(), box_[n - 1].clone()];
            box_.truncate((rows - 2) as usize);
            box_.extend(tail);
        }
    }
    box_
}

/// overlay draws box_, on the panel background, over frame with its corner at row top, column
/// left (0-based): each of its rows is appended to the frame row under it, after a jump to the
/// box's column, so it paints over what that row drew.
pub fn overlay(mut frame: Vec<String>, box_: &[String], top: i64, left: i64) -> Vec<String> {
    for (i, row) in box_.iter().enumerate() {
        let at = top + i as i64;
        if at < 0 || at >= frame.len() as i64 {
            continue;
        }
        if let Some(line) = frame.get_mut(at as usize) {
            line.push_str(&format!("{}\x1b[{}G{}", SGR_RESET, left + 1, on_panel(&framed(row), 0)));
        }
    }
    frame
}

/// FIELD_ROOM is the width the toolbar keeps for each text field before it adds an action.
pub const FIELD_ROOM: i64 = 30;

/// toolbar_rows is the toolbar's height: three rows, or one in a pane too short to spare them.
pub fn toolbar_rows(rows: i64) -> i64 {
    if rows < 12 {
        return 1;
    }
    3
}

// Colors per level, on the terminal's palette so the pane follows the Herdr theme. The app's
// LogLevelStyle greys V and D out, but a terminal theme's greys and dimmed text are hard to read
// (most of an Android log is V and D), so here V, D and I keep the default text and the badge
// tells them apart; W is caution yellow, E and F critical red, as in the app.
pub static LEVEL_TEXT: LazyLock<Vec<String>> = LazyLock::new(|| {
    vec![
        String::new(),
        String::new(),
        String::new(),
        SGR_YELLOW.to_string(),
        SGR_RED.to_string(),
        format!("{}{}", *SGR_RED, SGR_BOLD),
    ]
});
pub static LEVEL_BADGE: LazyLock<Vec<String>> = LazyLock::new(|| {
    vec![
        SGR_BOLD.to_string(),
        badge_style(&COLOR_GREEN),
        badge_style(&COLOR_BLUE),
        badge_style(&COLOR_YELLOW),
        badge_style(&COLOR_RED),
        badge_style(&COLOR_RED),
    ]
});

/// badge_style is a bold block of a color: the color reversed.
pub fn badge_style(color: &str) -> String {
    format!("\x1b[1;7;{color}m")
}

// Column widths of a log row: the HH:mm:ss.SSS clock, the level badge, and the widest tag.
pub const CLOCK_CELLS: i64 = 12;
pub const BADGE_CELLS: i64 = 3;
pub const TAG_CELLS: i64 = 24;

/// render_log_line lays a line out like the app's LogRowView: the time, the level badge, the tag
/// (with its pid) in a fixed column so messages align, then the message in the level's color.
pub fn render_log_line(l: &LogLine, cols: i64) -> String {
    let msg = sanitize(&l.message.replace('\n', " ⏎ "));
    if l.marker {
        return render_marker(&msg, l.critical, cols);
    }
    let (mut short, mut text, mut badge) = ("?", "", "\x1b[1;7m");
    if l.level >= 0
        && let (Some(s), Some(t), Some(b)) = (
            LEVEL_SHORT.get(l.level as usize),
            LEVEL_TEXT.get(l.level as usize),
            LEVEL_BADGE.get(l.level as usize),
        )
    {
        (short, text, badge) = (*s, t.as_str(), b.as_str());
    }
    // A pane too narrow for the columns shows the level and the message alone.
    let tag_w = TAG_CELLS.min(cols / 4);
    let msg_w = cols - CLOCK_CELLS - 1 - BADGE_CELLS - 1 - tag_w - 1;
    if tag_w < 8 || msg_w < 8 {
        return format!("{text}{}{SGR_RESET}", fit(&format!("{short} {msg}"), cols));
    }
    let mut tag = sanitize(&l.tag);
    if !tag.is_empty() && l.pid > 0 {
        tag += &format!(" ({})", l.pid);
    }
    let clock = go_time::format(&go_time::unix(0, (l.time * 1e9) as i64), "15:04:05.000");
    format!(
        "{SGR_DIM}{clock}{SGR_RESET} {badge} {short} {SGR_RESET} {}{}{SGR_RESET} {text}{}{SGR_RESET}",
        *SGR_CYAN,
        fit(&tag, tag_w),
        fit(&msg, msg_w)
    )
}

/// render_marker draws a Jaca marker (process death, restart, reconnect) as a rule across the pane
/// with the text in the middle: critical red for a crash, else a color no level uses.
pub fn render_marker(msg: &str, critical: bool, cols: i64) -> String {
    let mut color: &str = &SGR_MAGENTA;
    if critical {
        color = &SGR_RED;
    }
    if cols < 8 {
        return format!("{color}{SGR_BOLD}{}{SGR_RESET}", fit(msg, cols));
    }
    let text = format!(" {} ", clip(msg, cols - 6));
    let side = cols - cell_width(&text);
    let left = side / 2;
    format!(
        "{color}{SGR_DIM}{}{SGR_RESET}{color}{SGR_BOLD}{text}{SGR_RESET}{color}{SGR_DIM}{}{SGR_RESET}",
        rep("─", left),
        rep("─", side - left)
    )
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    // exec.Command looks pbcopy up in $PATH first: with no pbcopy there, or no PATH at all, the
    // copy fails with exec.Error's text and runs nothing (Go 1.27).
    #[test]
    fn copy_bytes_to_clipboard_looks_pbcopy_up_as_go() {
        let want = r#"exec: "pbcopy": executable file not found in $PATH"#;
        {
            let _path = EnvGuard::set("PATH", "/nonexistent");
            let got = copy_bytes_to_clipboard_default(b"x").unwrap_err().to_string();
            assert_eq!(got, want);
        }
        {
            let _path = EnvGuard::unset("PATH");
            let got = copy_bytes_to_clipboard_default(b"x").unwrap_err().to_string();
            assert_eq!(got, want);
        }
    }
}
