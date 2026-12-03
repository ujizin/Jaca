//! Port of cloudsession_sql.go.
//!
//! The session viewer's SQL mode (the app's CloudSqlEditorBar and the SQL half of
//! CloudLogSession): an editor bar above the list, and the list driven by a query over the
//! session's captured entries. The query runs in jacad (cloud.sessions.query); its rows are
//! mapped back to the loaded entries in result order, and it runs again every two seconds.

#![allow(clippy::type_complexity)]

use std::cell::Cell;
use std::cmp::{max, min};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use serde_json::json;

use crate::*;

/// CLOUD_SQL_REFRESH_EVERY is how often the query runs again while SQL mode is on.
pub const CLOUD_SQL_REFRESH_EVERY: Duration = Duration::from_secs(2);

/// CLOUD_SQL_EDITOR_ROWS is the editor's height where the pane has the room (the app's 132
/// points).
pub const CLOUD_SQL_EDITOR_ROWS: i64 = 6;

/// CLOUD_SQL_HINT is the bar's hint line.
pub const CLOUD_SQL_HINT: &str =
    "⌘↩ to run · keep an `insert_id` column · labels: json_extract(labels_json,'$.key')";

/// CloudSqlColumn is one column of the session's log_entry table (CloudSqlSchema.Column).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloudSqlColumn {
    pub name: &'static str,
    pub kind: &'static str,
    pub note: &'static str,
}

/// CLOUD_SQL_COLUMNS is CloudSqlSchema.columns, in the app's order.
pub static CLOUD_SQL_COLUMNS: [CloudSqlColumn; 16] = [
    CloudSqlColumn {
        name: "insert_id",
        kind: "TEXT",
        note: "Cloud Logging insertId (unique) — KEEP in SELECT so matching rows show in the list",
    },
    CloudSqlColumn {
        name: "seq",
        kind: "INTEGER",
        note: "Monotonic id — handy for ORDER BY (insert_id is the stable key to KEEP)",
    },
    CloudSqlColumn {
        name: "ts",
        kind: "REAL",
        note: "Unix epoch seconds — datetime(ts,'unixepoch','localtime')",
    },
    CloudSqlColumn {
        name: "severity",
        kind: "INTEGER",
        note: "100=DEBUG 200=INFO 400=WARNING 500=ERROR 600=CRITICAL",
    },
    CloudSqlColumn { name: "severity_name", kind: "TEXT", note: "ERROR / WARNING / INFO / …" },
    CloudSqlColumn {
        name: "text_payload",
        kind: "TEXT",
        note: "The log message (rendered for json/proto payloads)",
    },
    CloudSqlColumn { name: "log_id", kind: "TEXT", note: "Short log name" },
    CloudSqlColumn { name: "log_name", kind: "TEXT", note: "Full projects/<id>/logs/<encoded>" },
    CloudSqlColumn {
        name: "labels_json",
        kind: "TEXT",
        note: "Entry labels as JSON — json_extract(labels_json,'$.key')",
    },
    CloudSqlColumn { name: "resource_type", kind: "TEXT", note: "e.g. cloud_run_revision" },
    CloudSqlColumn {
        name: "resource_labels_json",
        kind: "TEXT",
        note: "Resource labels JSON — json_extract(resource_labels_json,'$.key')",
    },
    CloudSqlColumn { name: "trace", kind: "TEXT", note: "Trace id" },
    CloudSqlColumn { name: "span_id", kind: "TEXT", note: "Span id" },
    CloudSqlColumn { name: "receive_ts", kind: "REAL", note: "When Logging received it (unix epoch)" },
    CloudSqlColumn { name: "payload_kind", kind: "TEXT", note: "text / json / proto / none" },
    CloudSqlColumn { name: "raw", kind: "TEXT", note: "Full entry JSON" },
];

/// cloud_sql_label_filter is CloudSqlSchema.labelFilter: a WHERE clause matching an entry label
/// by key, its value left empty to fill in.
pub fn cloud_sql_label_filter(key: &str) -> String {
    format!("json_extract(labels_json, '$.{key}') = ''")
}

// The focus stops of the SQL bar, in drawing order.
pub const SQL_STOP_LABELS: &str = "labels";
pub const SQL_STOP_SCHEMA: &str = "schema";
pub const SQL_STOP_TEMPLATES: &str = "templates";
pub const SQL_STOP_SAVE: &str = "save";
pub const SQL_STOP_RUN: &str = "run";
pub const SQL_STOP_EDITOR: &str = "editor";

pub static SQL_STOPS: [&str; 6] =
    [SQL_STOP_LABELS, SQL_STOP_SCHEMA, SQL_STOP_TEMPLATES, SQL_STOP_SAVE, SQL_STOP_RUN, SQL_STOP_EDITOR];

/// CloudSql is the viewer's SQL mode state.
#[derive(Default)]
pub struct CloudSql {
    pub text: TextArea,
    /// as last drawn: the pane was too short for the bar
    pub no_room: bool,
    /// generated is the statement last written from the session's config. While the text is
    /// still that, entering SQL mode writes it again; once edited the text is the user's.
    pub generated: String,
    pub customized: bool,

    /// result is the last query result the list is built from, None when none drives it.
    pub result: Option<DbResultSet>,
    /// the rows the last result put in the list
    pub count: i64,
    /// shown in place of the hint
    pub err: String,
    /// running is a run the user started being in flight (Run reads Running…). in_flight is
    /// any run; one asked for meanwhile sets rerun and runs once when it lands.
    pub running: bool,
    pub in_flight: bool,
    pub rerun: bool,

    /// What the list holds, by seq: the dividers, and each row's position. A result is in the
    /// query's order, so a row is found by position, not by searching the seqs.
    pub markers: HashMap<u64, bool>,
    pub pos: HashMap<u64, i64>,

    /// the live refresh: Some while one is scheduled. The cell is its stop flag (Go's
    /// Timer.Stop), set by stop_sql_refresh so the scheduled tick does nothing.
    pub timer: Option<Rc<Cell<bool>>>,
    /// changes when the refresh is stopped, so a tick already posted is dropped (Go's gen)
    pub gen_: i64,

    /// the bar's focused stop
    pub stop: String,
    /// the editor takes the keys; false while Tab moves between the stops
    pub editing: bool,

    // The bar as last drawn: its first screen row (0 when hidden), its height, its clickable
    // spans, and the editor's first line in it and height.
    pub top: i64,
    pub height: i64,
    pub hits: Vec<BoxHit<CloudColAct>>,
    pub edit_first: i64,
    pub edit_rows: i64,
}

// MARK: the mode

impl CloudViewer {
    /// toggle_mode is the Logs/SQL switch by key.
    pub fn toggle_mode(&mut self) {
        if self.mode == CloudMode::CloudModeSql {
            self.set_mode(CloudMode::CloudModeLogs);
        } else {
            self.set_mode(CloudMode::CloudModeSql);
        }
    }

    /// enter_sql is setViewMode(.sql): the generated statement unless the user edited it, a run,
    /// and the live refresh.
    pub fn enter_sql(&mut self) {
        if !self.sql.customized {
            self.regenerate_sql();
        }
        if self.sql.stop.is_empty() {
            self.sql.stop = SQL_STOP_EDITOR.to_string();
        }
        self.sql_index(); // the list is still the feed's until a result lands
        self.run_sql(false);
        self.start_sql_refresh();
    }

    /// exit_sql is setViewMode(.logs): the result is dropped and the list shows the feed again.
    pub fn exit_sql(&mut self) {
        self.stop_sql_refresh();
        let s = &mut self.sql;
        s.result = None;
        s.running = false;
        s.err.clear();
        s.markers = HashMap::new();
        s.pos = HashMap::new();
        s.top = 0;
        s.height = 0;
        s.hits = Vec::new();
        if self.focus == CloudFocus::CloudSqlBar {
            self.focus = CloudFocus::CloudList;
        }
        self.refilter();
    }

    /// regenerate_sql is the app's regenerateSQL: the statement that mirrors the session's
    /// config.
    pub fn regenerate_sql(&mut self) {
        let s = &mut self.sql;
        s.generated = generated_cloud_sql(&self.cfg);
        if s.text.string() != s.generated {
            let generated = s.generated.clone();
            s.text.set(&generated);
        }
        s.customized = false;
    }

    /// note_sql_text is noteSqlTextChanged: the text is the user's once it differs from the
    /// generated statement.
    pub fn note_sql_text(&mut self) {
        self.sql.customized = self.sql.text.string() != self.sql.generated;
    }

    /// apply_sql_text is the app's applySqlText: a template becomes the statement and runs.
    pub fn apply_sql_text(&mut self, text: &str) {
        if self.sql.text.string() != text {
            self.sql.text.replace(text);
        }
        self.note_sql_text();
        self.run_sql(false);
    }

    /// sql_insert puts text at the editor's cursor, over its selection, and gives the editor
    /// the keys.
    pub fn sql_insert(&mut self, text: &str) {
        if !text.is_empty() && self.sql.text.handle(text.as_bytes(), 1) {
            self.note_sql_text();
        }
        self.focus = CloudFocus::CloudSqlBar;
        self.sql.stop = SQL_STOP_EDITOR.to_string();
        self.sql.editing = true;
    }
}

// MARK: running

impl CloudViewer {
    /// send_query is query for a live pane. cloud.sessions.query is concurrent in jacad, so it
    /// does not wait in the session's command queue.
    pub fn send_query(&self, sql: &str, done: CloudSqlDone) {
        let c = self.p.client();
        let params = json!({ "id": self.id, "sql": sql });
        let me = self.me.clone();
        self.p.go(
            move || c.call_timeout::<DbResultSet>("cloud.sessions.query", params, CLOUD_CALL_TIMEOUT),
            move |r: Res<DbResultSet>| {
                with_mut(&me, |v| match r {
                    Ok(result) => done(v, result, None),
                    Err(err) => done(v, DbResultSet::default(), Some(err)),
                });
            },
        );
    }

    /// run_sql is the app's runSQL. A live run (the refresh) is quiet: it shows no Running…,
    /// clears no error and reports no problem with the statement. Only one query is in flight:
    /// a run asked for meanwhile happens once, after it.
    pub fn run_sql(&mut self, live: bool) {
        let text = self.sql.text.string();
        let problem = sql_run_problem(&text, self.stream.has_data);
        if !problem.is_empty() {
            if !live {
                self.sql.err = problem;
                self.sql.running = false;
            }
            return;
        }
        let Some(query) = self.query.clone() else { return };
        if self.sql.in_flight {
            self.sql.rerun = true;
            if !live {
                self.sql.running = true;
                self.sql.err.clear();
            }
            return;
        }
        self.sql.in_flight = true;
        if !live {
            self.sql.running = true;
            self.sql.err.clear();
        }
        query(self, &text, Box::new(|v: &mut CloudViewer, result, err| v.finish_sql(result, err)));
    }

    /// finish_sql takes a query's result, then runs once more if a run was asked for meanwhile.
    /// A result that lands after SQL mode or the pane was left is dropped.
    pub fn finish_sql(&mut self, result: DbResultSet, err: Option<AnyError>) {
        let active = self.mode == CloudMode::CloudModeSql && !self.left;
        if active {
            match err {
                Some(err) => self.sql.err = err.to_string(), // the rows of the last result stay
                None => self.apply_sql_result(result),
            }
        }
        self.sql.in_flight = false;
        self.sql.running = false;
        if self.sql.rerun {
            self.sql.rerun = false;
            if active {
                self.run_sql(true);
            }
        }
    }

    /// apply_sql_result is the app's applySqlResult: a result with no insert_id or seq column
    /// can't be shown and empties the list; any other becomes the list.
    pub fn apply_sql_result(&mut self, result: DbResultSet) {
        let cols = find_sql_columns(&result.columns);
        if cols.id < 0 && cols.seq < 0 {
            self.sql.err = SQL_MISSING_ID_COLUMN.to_string();
            self.sql.result = None;
            self.sql.count = 0;
            self.visible = Vec::new();
            self.lines = Vec::new();
            self.total_rows = 0;
            self.sql.markers = HashMap::new();
            self.sql.pos = HashMap::new();
            self.clamp_offset();
            return;
        }
        self.sql.result = Some(result);
        self.sql.err.clear();
        self.sql_rebuild();
    }

    /// sql_rebuild is rebuildSqlVisible: the list from the last result, in its order, through
    /// the instant search. A divider gets a seq counting down from the top of the range, as in
    /// the app, so it can't collide with an entry's.
    pub fn sql_rebuild(&mut self) {
        if self.mode != CloudMode::CloudModeSql {
            return;
        }
        let Some(result) = self.sql.result.as_ref() else { return };
        let (rows, _) = map_sql_rows_matching(result, self.feed.entries(), &self.search.string());
        self.visible = Vec::with_capacity(rows.len());
        self.lines = Vec::with_capacity(rows.len());
        self.total_rows = 0;
        self.sql.markers = HashMap::new();
        let mut synthetic = u64::MAX;
        for row in rows {
            let e = match row.entry {
                Some(entry) if !row.marker => entry,
                _ => {
                    let e = CloudEntry {
                        seq: synthetic,
                        severity: row.severity,
                        message: row.text.clone(),
                        payload_kind: CLOUD_PAYLOAD_NONE.to_string(),
                        raw: row.text,
                        ..Default::default()
                    };
                    self.sql.markers.insert(e.seq, true);
                    synthetic = synthetic.wrapping_sub(1);
                    Rc::new(e)
                }
            };
            let n = cloud_line_count(&e.message);
            self.visible.push(e);
            self.lines.push(n);
            self.total_rows += n;
        }
        self.sql.count = self.visible.len() as i64;
        self.sql_index();
        self.clamp_offset();
    }

    /// sql_index records each listed row's position by seq.
    pub fn sql_index(&mut self) {
        let mut pos = HashMap::with_capacity(self.visible.len());
        for (i, e) in self.visible.iter().enumerate() {
            pos.insert(e.seq, i as i64);
        }
        self.sql.pos = pos;
    }

    /// start_sql_refresh runs the query again every two seconds while SQL mode is on. The timer
    /// only posts to the loop; the tick runs there.
    pub fn start_sql_refresh(&mut self) {
        self.stop_sql_refresh();
        let gen_ = self.sql.gen_;
        let stopped = Rc::new(Cell::new(false));
        self.sql.timer = Some(Rc::clone(&stopped));
        let me = self.me.clone();
        self.p.after(CLOUD_SQL_REFRESH_EVERY, move || {
            if !stopped.get() {
                with_mut(&me, |v| v.sql_tick(gen_));
            }
        });
    }

    pub fn stop_sql_refresh(&mut self) {
        self.sql.gen_ += 1;
        if let Some(timer) = self.sql.timer.take() {
            timer.set(true);
        }
    }

    /// sql_tick is one live refresh. A tick from a refresh that was stopped does nothing.
    pub fn sql_tick(&mut self, gen_: i64) {
        if self.left || self.mode != CloudMode::CloudModeSql || gen_ != self.sql.gen_ {
            return;
        }
        self.run_sql(true);
        self.start_sql_refresh();
    }
}

// MARK: the list in SQL mode

impl CloudViewer {
    /// sql_marker is whether the listed row with this seq is a divider.
    pub fn sql_marker(&self, seq: u64) -> bool {
        self.mode == CloudMode::CloudModeSql && self.sql.markers.get(&seq).copied().unwrap_or(false)
    }

    /// sql_marker_row is whether the list row at a screen row shows a divider.
    pub fn sql_marker_row(&self, y: i64) -> bool {
        let i = y - self.list_top;
        i >= 0
            && usize::try_from(i)
                .ok()
                .and_then(|i| self.row_seq.get(i))
                .is_some_and(|&seq| self.sql_marker(seq))
    }

    /// sql_pos is the position of the listed row with this seq.
    pub fn sql_pos(&self, seq: u64) -> Option<i64> {
        let i = *self.sql.pos.get(&seq)?;
        let e = usize::try_from(i).ok().and_then(|at| self.visible.get(at))?;
        (e.seq == seq).then_some(i)
    }

    /// sql_index_of is index_of for a list in result order. A divider has a position but is not
    /// an entry, so it can't be opened: (its position, false).
    pub fn sql_index_of(&self, seq: u64) -> (i64, bool) {
        match self.sql_pos(seq) {
            None => (0, false),
            Some(i) => (i, !self.sql_marker(seq)),
        }
    }

    /// selected is whether the listed entry with this seq is in the selection. In SQL mode the
    /// selection runs between two positions of the list, since its seqs are in the query's
    /// order.
    pub fn selected(&self, seq: u64) -> bool {
        if self.mode != CloudMode::CloudModeSql {
            return self.sel.has(seq);
        }
        if !self.sel.on || self.sql_marker(seq) {
            return false;
        }
        if self.sel.all {
            return true;
        }
        match (self.sql_selected_range(), self.sql_pos(seq)) {
            (Some((lo, hi)), Some(i)) => i >= lo && i <= hi,
            _ => false,
        }
    }

    /// sql_selected_range is the positions the selection covers (lo, hi). It covers nothing
    /// (None) when either end is no longer in the list.
    pub fn sql_selected_range(&self) -> Option<(i64, i64)> {
        let a = self.sql_pos(self.sel.anchor)?;
        let c = self.sql_pos(self.sel.cursor)?;
        Some((min(a, c), max(a, c)))
    }

    /// sql_selected_entries is selected_entries in SQL mode: the selected rows without the
    /// dividers.
    pub fn sql_selected_entries(&self) -> Vec<CloudEntry> {
        let (mut lo, mut hi) = (0, self.visible.len() as i64 - 1);
        if !self.sel.all {
            let Some(range) = self.sql_selected_range() else { return Vec::new() };
            (lo, hi) = range;
        }
        let mut out = Vec::new();
        let mut i = lo;
        while i <= hi && i < self.visible.len() as i64 {
            let e = &self.visible[i as usize];
            if !self.sql_marker(e.seq) {
                out.push(CloudEntry::clone(e));
            }
            i += 1;
        }
        out
    }

    /// sql_detail_step is the detail panel's previous and next entry in SQL mode, where the step
    /// passes over the dividers. It reports whether it took the key.
    pub fn sql_detail_step(&mut self, k: &[u8]) -> bool {
        if self.mode != CloudMode::CloudModeSql || !self.detail_on {
            return false;
        }
        let nav = decode_nav(k);
        let plain = |dir: &str| nav.as_ref().is_some_and(|n| !n.shift && n.dir == dir);
        let by = if (k.len() == 1 && k[0] == b'[') || plain("left") {
            -1
        } else if (k.len() == 1 && k[0] == b']') || plain("right") {
            1
        } else {
            return false;
        };
        let n = self.visible.len() as i64;
        let mut i = match self.sql_pos(self.detail.seq) {
            Some(i) => i,
            // the open entry left the result: start from the end the step comes from
            None if by < 0 => n,
            None => -1,
        };
        i += by;
        while i >= 0 && i < n {
            let seq = self.visible[i as usize].seq;
            if !self.sql_marker(seq) {
                self.select_entries(Selection { on: true, anchor: seq, cursor: seq, ..Default::default() });
                self.reveal(i);
                self.open_detail(seq);
                break;
            }
            i += by;
        }
        true
    }
}

/// render_cloud_marker draws one display row of a divider, w cells wide, like the app's
/// synthetic row: centred and dim, with no time, badge or tag.
pub fn render_cloud_marker(text: &str, w: i64) -> String {
    if w <= 0 {
        return String::new();
    }
    let (row, _, _) = centered_span(&sanitize(text), SGR_DIM, w);
    row
}

// MARK: the bar's keys

/// is_sql_run_key is Ctrl+R, or ⌘↩ where the terminal passes it on (the Kitty keyboard form).
pub fn is_sql_run_key(k: &[u8]) -> bool {
    (k.len() == 1 && k[0] == 0x12) || k == b"\x1b[13;9u"
}

impl CloudViewer {
    /// sql_run_key runs the statement on the run key, anywhere in SQL mode. It reports whether
    /// it took the key.
    pub fn sql_run_key(&mut self, k: &[u8]) -> bool {
        if self.mode != CloudMode::CloudModeSql || !is_sql_run_key(k) {
            return false;
        }
        self.run_sql(false);
        true
    }

    /// focus_sql_bar gives the keys to the editor, switching to SQL mode first.
    pub fn focus_sql_bar(&mut self) {
        self.set_mode(CloudMode::CloudModeSql);
        self.focus = CloudFocus::CloudSqlBar;
        self.sql.stop = SQL_STOP_EDITOR.to_string();
        self.sql.editing = true;
    }

    /// sql_activate is Enter or a click on the focused stop.
    pub fn sql_activate(&mut self) {
        match self.sql.stop.as_str() {
            SQL_STOP_LABELS => {
                let (x, y) = self.anchor("sqlLabels");
                self.open_sql_labels_menu(x, y);
            }
            SQL_STOP_SCHEMA => self.sheet = Some(Box::new(CloudSqlSchema::default())),
            SQL_STOP_TEMPLATES => {
                let (x, y) = self.anchor("sqlTemplates");
                self.open_sql_templates_menu(x, y);
            }
            SQL_STOP_SAVE => self.open_save_sql_template(),
            SQL_STOP_RUN => self.run_sql(false),
            SQL_STOP_EDITOR => self.sql.editing = true,
            _ => {}
        }
    }

    /// sql_key: in the editor the keys edit the text (Tab indents) and Esc hands them back to
    /// the bar, as in the override editor. On the bar Tab, Shift-Tab and the arrows move
    /// between the stops, Enter or space presses one, and Esc gives the keys back to the list.
    pub fn sql_key(&mut self, k: &[u8]) {
        let mut at = SQL_STOPS.len() - 1;
        for (i, stop) in SQL_STOPS.iter().enumerate() {
            if *stop == self.sql.stop {
                at = i;
            }
        }
        self.sql.stop = SQL_STOPS[at].to_string();
        let n = SQL_STOPS.len();
        let step = |by: isize| SQL_STOPS[(at as isize + by + n as isize) as usize % n].to_string();
        if self.sql.stop == SQL_STOP_EDITOR && self.sql.editing {
            if is_esc(k) {
                self.sql.editing = false;
            } else if k == b"\x1b\t" {
                // Esc and Tab together: out of the text to the next stop
                self.sql.stop = step(1);
                self.sql.editing = false;
            } else if k == b"\x1b[99;9u" {
                // ⌘C copies the selection
                let text = self.sql.text.selected_text();
                if !text.is_empty() {
                    self.copy(&text);
                }
            } else if (k.len() == 1 && k[0] == 0x18) || k == b"\x1b[120;9u" {
                // Ctrl-X or ⌘X cuts it
                let text = self.sql.text.cut();
                if !text.is_empty() {
                    self.copy(&text);
                    self.note_sql_text();
                }
            } else if self.sql.text.handle(k, max(1, self.sql.edit_rows - 1)) {
                self.note_sql_text();
            }
            return;
        }
        let nav = decode_nav(k);
        let dir = |d: &str| nav.as_ref().is_some_and(|n| n.dir == d);
        if is_esc(k) {
            self.focus = CloudFocus::CloudList;
        } else if k == b"\x1b[Z" || is_arrow_up(k) || dir("left") {
            self.sql.stop = step(-1);
            self.sql.editing = false;
        } else if (k.len() == 1 && k[0] == b'\t') || is_arrow_down(k) || dir("right") {
            self.sql.stop = step(1);
            self.sql.editing = false;
        } else if is_enter(k) || (k.len() == 1 && k[0] == b' ') {
            self.sql_activate();
        }
    }

    /// sql_bar_at is whether a screen row is in the SQL bar.
    pub fn sql_bar_at(&self, y: i64) -> bool {
        let s = &self.sql;
        self.mode == CloudMode::CloudModeSql && s.top > 0 && y >= s.top && y < s.top + s.height
    }

    /// sql_click is a click on the bar at a screen cell.
    pub fn sql_click(&mut self, x: i64, y: i64) {
        let (row, col) = (y - self.sql.top, x - 1);
        self.focus = CloudFocus::CloudSqlBar;
        let s = &mut self.sql;
        if s.edit_first >= 0 && row >= s.edit_first && row < s.edit_first + s.edit_rows {
            s.stop = SQL_STOP_EDITOR.to_string();
            s.editing = true;
            s.text.click(row - s.edit_first, max(0, col - 1));
            return;
        }
        for i in (0..self.sql.hits.len()).rev() {
            let h = &self.sql.hits[i];
            if h.row == row && col >= h.x0 && col <= h.x1 {
                let act = h.act.clone();
                act(self, col);
                return;
            }
        }
    }

    /// sql_wheel scrolls the editor, by moving its cursor.
    pub fn sql_wheel(&mut self, by: i64) {
        let t = &mut self.sql.text;
        t.ensure();
        t.row = max(0, min(t.row - by, t.lines.len() as i64 - 1));
        let len = t.lines.get(t.row as usize).map_or(0, |l| l.len() as i64);
        t.col = min(t.col, len);
    }
}

// MARK: the bar

impl CloudViewer {
    /// sql_bar_reserve is the rows the query builder bar leaves for the SQL bar.
    pub fn sql_bar_reserve(&self) -> i64 {
        if self.mode == CloudMode::CloudModeSql {
            return 4;
        }
        0
    }

    /// sql_bar_lines draws the SQL bar w cells wide in at most budget rows, its first row on
    /// screen row top: the status and the controls, the editor, then the hint or the error. A
    /// pane with no room for three rows shows no bar. When the controls take more rows than
    /// there are, the rows around the focused one are shown.
    pub fn sql_bar_lines(&mut self, w: i64, budget: i64, top: i64) -> Vec<String> {
        self.sql.top = 0;
        self.sql.height = 0;
        self.sql.hits = Vec::new();
        self.sql.edit_first = -1;
        self.sql.edit_rows = 0;
        if self.mode != CloudMode::CloudModeSql || budget < 3 || w < 1 {
            self.sql.no_room = self.mode == CloudMode::CloudModeSql;
            return Vec::new();
        }
        self.sql.no_room = false;
        let plain = SGR_UNDER.to_string();
        let focused = format!("{SGR_BOLD}{SGR_REV}");
        let mut c: FormColumn<CloudColAct> = FormColumn { w, ..Default::default() };
        let mut focus_line = -1;
        let mut anchor_line: HashMap<&'static str, [i64; 2]> = HashMap::new(); // a menu control's line and column
        let bar_focused = self.focus == CloudFocus::CloudSqlBar;
        let stop = self.sql.stop.clone();
        let on = |kind: &str| bar_focused && stop == kind;
        let mut run = "Run";
        if self.sql.running {
            run = "Running…";
        }
        let controls = [
            SqlControl {
                kind: SQL_STOP_LABELS,
                label: format!("Labels {CLOUD_GLYPH_CHEVRON}"),
                style: plain.clone(),
                focus_style: focused.clone(),
            },
            SqlControl {
                kind: SQL_STOP_SCHEMA,
                label: "Schema".to_string(),
                style: plain.clone(),
                focus_style: focused.clone(),
            },
            SqlControl {
                kind: SQL_STOP_TEMPLATES,
                label: format!("Templates {CLOUD_GLYPH_CHEVRON}"),
                style: plain.clone(),
                focus_style: focused.clone(),
            },
            SqlControl {
                kind: SQL_STOP_SAVE,
                label: "Save…".to_string(),
                style: plain.clone(),
                focus_style: focused.clone(),
            },
            SqlControl {
                kind: SQL_STOP_RUN,
                label: format!(" {run} "),
                style: format!("{}{SGR_UNDER}", *SGR_GREEN),
                focus_style: badge_style(&COLOR_GREEN),
            },
        ];
        let button = |c: &mut FormColumn<CloudColAct>,
                      focus_line: &mut i64,
                      anchor_line: &mut HashMap<&'static str, [i64; 2]>,
                      row: &mut String,
                      ct: &SqlControl| {
            let mut style = ct.style.as_str();
            if on(ct.kind) {
                style = ct.focus_style.as_str();
                *focus_line = c.lines.len() as i64;
            }
            anchor_line.insert(ct.kind, [c.lines.len() as i64, cell_width(&strip_sgr(row))]);
            let kind = ct.kind;
            let act: CloudColAct = Rc::new(move |v: &mut CloudViewer, _: i64| {
                v.focus = CloudFocus::CloudSqlBar;
                v.sql.stop = kind.to_string();
                v.sql.editing = false;
                v.sql_activate();
            });
            c.button(row, &ct.label, style, act);
        };

        // The status at the left and the controls at the right, on one row where they fit. Else
        // the controls go under the status, on as many rows as they need.
        let status = format!("SQL filter · {} shown · re-runs live", self.sql.count);
        let mut total = 2 * (controls.len() as i64 - 1);
        for ct in &controls {
            total += cell_width(&ct.label);
        }
        let wrapped = 1 + cell_width(&status) + 2 + total + 1 > w;
        if !wrapped {
            let mut row = format!(
                " {SGR_DIM}{status}{SGR_RESET}{}",
                " ".repeat(max(0, w - 2 - cell_width(&status) - total) as usize)
            );
            for (i, ct) in controls.iter().enumerate() {
                if i > 0 {
                    row += "  ";
                }
                button(&mut c, &mut focus_line, &mut anchor_line, &mut row, ct);
            }
            c.add(&row);
        } else {
            c.add(&format!(" {SGR_DIM}{}{SGR_RESET}", clip(&status, w - 2)));
            let mut row = " ".to_string();
            for ct in &controls {
                let used = cell_width(&strip_sgr(&row));
                if used > 1 && used + 2 + cell_width(&ct.label) > w - 1 {
                    c.add(&row);
                    row = " ".to_string();
                }
                if cell_width(&strip_sgr(&row)) > 1 {
                    row += "  ";
                }
                button(&mut c, &mut focus_line, &mut anchor_line, &mut row, ct);
            }
            c.add(&row);
        }

        // The error in place of the hint, on at most two rows.
        let mut hint = vec![format!("{SGR_DIM}{}{SGR_RESET}", clip(CLOUD_SQL_HINT, w - 2))];
        let mut parts = wrap_words(&sanitize(&self.sql.err), w - 2);
        if !parts.is_empty() {
            if parts.len() > 2 {
                let rest = clip(&parts[1..].join(" "), w - 2);
                parts = vec![parts[0].clone(), rest];
            }
            hint = parts.iter().map(|part| format!("{}{part}{SGR_RESET}", *SGR_RED)).collect();
        }

        // The editor takes what the rest leaves, up to its height. Short of a row for it the
        // error keeps one row, then the head gives up rows.
        let mut head = c.lines.len() as i64;
        let mut start = 0;
        if budget - head - (hint.len() as i64) < 1 {
            hint.truncate(1);
        }
        let keep = max(0, budget - 1 - hint.len() as i64);
        if head > keep {
            if wrapped {
                start = 1; // the status goes first
            }
            if focus_line >= 0 {
                start = max(min(start, focus_line), focus_line - keep + 1);
            }
            start = max(0, min(start, head - keep));
            head = keep;
        }
        let rows = (budget - head - hint.len() as i64).clamp(1, CLOUD_SQL_EDITOR_ROWS);

        let mut out: FormColumn<CloudColAct> = FormColumn { w, ..Default::default() };
        out.lines.extend(c.lines.iter().skip(start as usize).take(head as usize).cloned());
        let mut gutter = SGR_DIM;
        if on(SQL_STOP_EDITOR) {
            gutter = SGR_BOLD;
        }
        self.sql.edit_first = head;
        self.sql.edit_rows = rows;
        let editing = on(SQL_STOP_EDITOR) && self.sql.editing;
        for line in self.sql.text.view(max(1, w - 2), rows, editing) {
            out.add(&format!("{gutter}│{SGR_RESET}{line}"));
        }
        for line in &hint {
            out.add(&format!(" {line}"));
        }
        for mut h in c.hits {
            h.row -= start;
            if h.row >= 0 && h.row < head {
                self.sql.hits.push(h);
            }
        }
        for (name, kind) in [("sqlLabels", SQL_STOP_LABELS), ("sqlTemplates", SQL_STOP_TEMPLATES)] {
            let at = anchor_line.get(kind).copied().unwrap_or_default();
            self.anchors.insert(name.to_string(), [at[1] + 1, top + at[0] - start + 1]);
        }
        self.sql.top = top;
        self.sql.height = out.lines.len() as i64;
        out.lines
    }
}

// MARK: the menus

impl CloudViewer {
    /// open_sql_labels_menu is the bar's Labels menu: the project's label keys, each inserting a
    /// filter on that label at the cursor.
    pub fn open_sql_labels_menu(&mut self, x: i64, y: i64) {
        let keys = self.project.label_keys();
        if keys.is_empty() {
            self.menu = Some(PopupMenu {
                x,
                y,
                selected: -1,
                items: vec![MenuItem {
                    label: "No labels detected yet — run a session once".to_string(),
                    act: None,
                }],
                ..Default::default()
            });
            return;
        }
        let mut items: Vec<MenuItem<CloudAct>> =
            vec![MenuItem { label: "Insert a label filter".to_string(), act: None }];
        for key in keys {
            let filter = cloud_sql_label_filter(&key);
            items.push(MenuItem {
                label: sanitize(&key),
                act: Some(Rc::new(move |v: &mut CloudViewer| v.sql_insert(&filter))),
            });
        }
        self.menu = Some(PopupMenu { x, y, items, selected: 1, ..Default::default() });
    }

    /// open_sql_templates_menu is the bar's Templates menu: the saved templates and the app's
    /// starters under their headings, then the statement generated from the session's filter.
    pub fn open_sql_templates_menu(&mut self, x: i64, y: i64) {
        let mut items: Vec<MenuItem<CloudAct>> = Vec::new();
        let mut add = |heading: &str, templates: &[CloudSqlTemplate]| {
            if templates.is_empty() {
                return;
            }
            items.push(MenuItem { label: heading.to_string(), act: None });
            for t in templates {
                let sql = t.sql.clone();
                items.push(MenuItem {
                    label: sanitize(&t.name),
                    act: Some(Rc::new(move |v: &mut CloudViewer| v.apply_sql_text(&sql))),
                });
            }
        };
        add("Saved", &self.sql_templates);
        add("Starters", &BUILTIN_SQL_TEMPLATES);
        items.push(MenuItem::default());
        items.push(MenuItem {
            label: "From current filter".to_string(),
            act: Some(Rc::new(|v: &mut CloudViewer| {
                v.regenerate_sql();
                v.run_sql(false);
            })),
        });
        let mut menu = PopupMenu { x, y, items, ..Default::default() };
        // start on the first template, past its heading
        if let Some(i) = menu.items.iter().position(|item| item.act.is_some()) {
            menu.selected = i as i64;
        }
        self.menu = Some(menu);
    }
}

// MARK: the schema popup

/// CloudSqlSchema is the app's Schema popover: the columns of log_entry with their type and
/// note. Enter or a click inserts a column's name at the cursor.
#[derive(Default)]
pub struct CloudSqlSchema {
    pub selected: i64,
    /// the first line of the list drawn
    pub scroll: i64,

    // As last drawn (0-based).
    pub top: i64,
    pub left: i64,
    pub width: i64,
    pub height: i64,
    pub hits: Vec<BoxHit<Rc<dyn Fn(&mut CloudSqlSchema, &mut CloudViewer, i64)>>>,
}

impl CloudSqlSchema {
    pub fn pick(&mut self, v: &mut CloudViewer, i: i64) {
        v.close_sheet();
        if i >= 0 && (i as usize) < CLOUD_SQL_COLUMNS.len() {
            v.sql_insert(CLOUD_SQL_COLUMNS[i as usize].name);
        }
    }

    pub fn move_(&mut self, by: i64) {
        self.selected = clamp_index(self.selected + by, CLOUD_SQL_COLUMNS.len() as i64);
    }
}

impl CloudSheet<CloudViewer> for CloudSqlSchema {
    fn key(&mut self, owner: &mut CloudViewer, k: &[u8]) {
        if is_esc(k) || (k.len() == 1 && k[0] == b'q') {
            owner.close_sheet();
        } else if is_up(k) {
            self.move_(-1);
        } else if is_down(k) {
            self.move_(1);
        } else if is_page_up(k) {
            self.move_(-5);
        } else if is_page_down(k) {
            self.move_(5);
        } else if is_enter(k) {
            let selected = self.selected;
            self.pick(owner, selected);
        }
    }

    fn mouse(&mut self, owner: &mut CloudViewer, m: MouseEvent) {
        const WHEEL_UP: i64 = 64;
        const WHEEL_DOWN: i64 = 65;
        if !m.press {
            return;
        }
        match m.button {
            WHEEL_UP => self.move_(-1),
            WHEEL_DOWN => self.move_(1),
            0 => {
                let (row, col) = (m.y - 1 - self.top, m.x - 1 - self.left);
                if row < 0 || row >= self.height || col < 0 || col >= self.width {
                    owner.close_sheet(); // a click outside closes the popover
                    return;
                }
                for i in (0..self.hits.len()).rev() {
                    let h = &self.hits[i];
                    if h.row == row && col >= h.x0 && col <= h.x1 {
                        let act = h.act.clone();
                        act(self, owner, col);
                        return;
                    }
                }
            }
            _ => {}
        }
    }

    /// box_ draws the popup centered in a pane rows by cols: the heading, then each column's
    /// name with its type and note beside it, or under it in a narrow pane. A pane too small
    /// for it shows nothing, and Esc still closes it.
    fn box_(&mut self, _owner: &mut CloudViewer, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        self.hits = Vec::new();
        self.width = 0;
        self.height = 0;
        let w = min(cols, 84);
        if w < 30 || rows < 6 {
            return (Vec::new(), 0, 0);
        }
        let mut b: PopupBox<SchemaAct> = PopupBox {
            w,
            inner: w - 4,
            rows: vec![format!("╭{}╮", "─".repeat((w - 2) as usize))],
            hits: Vec::new(),
        };
        b.add(&format!(
            "{SGR_DIM}{}{SGR_RESET}",
            clip("TABLE  log_entry  —  click a column to insert it", b.inner)
        ));
        b.rows.push(format!("├{}┤", "─".repeat((w - 2) as usize)));

        let mut name_w = 0;
        for col in CLOUD_SQL_COLUMNS.iter() {
            name_w = max(name_w, cell_width(col.name));
        }
        let beside = b.inner - name_w - 2 >= 24;
        // Each column's lines, plain, and the column each line belongs to.
        let mut lines: Vec<String> = Vec::new();
        let mut owner_of: Vec<usize> = Vec::new();
        let mut first: Vec<usize> = Vec::new();
        for (i, col) in CLOUD_SQL_COLUMNS.iter().enumerate() {
            first.push(lines.len());
            let (mut indent, mut note_w) = (" ".repeat((name_w + 2) as usize), b.inner - name_w - 2);
            if !beside {
                indent = "  ".to_string();
                note_w = b.inner - 2;
            }
            lines.push(format!("{}  {}", fit(col.name, name_w), col.kind));
            for part in wrap_words(col.note, note_w) {
                lines.push(format!("{indent}{part}"));
            }
            while owner_of.len() < lines.len() {
                owner_of.push(i);
            }
        }
        self.selected = clamp_index(self.selected, CLOUD_SQL_COLUMNS.len() as i64);
        let selected = self.selected as usize;
        let total = lines.len() as i64;
        let room = max(1, min(total, rows - 4));
        // Keep the selected column's lines in view, its name first.
        let from = first.get(selected).copied().unwrap_or(0) as i64;
        let to = first.get(selected + 1).map_or(total, |&f| f as i64);
        if to > self.scroll + room {
            self.scroll = to - room;
        }
        self.scroll = max(0, min(min(self.scroll, from), total - room));
        let mut i = self.scroll;
        while i < self.scroll + room && i < total {
            let col = owner_of[i as usize];
            let inner = b.inner;
            b.hit(
                0,
                inner - 1,
                Rc::new(move |p: &mut CloudSqlSchema, v: &mut CloudViewer, _: i64| p.pick(v, col as i64)),
            );
            let (line, name) = (clip(&lines[i as usize], b.inner), CLOUD_SQL_COLUMNS[col].name);
            if col == selected {
                b.add(&format!("{SGR_REV}{SGR_BOLD}{}{SGR_RESET}", fit(&line, b.inner)));
            } else if i as usize == first[col] && line.starts_with(name) {
                // The name in its color, the type dim after it.
                b.add(&format!(
                    "{}{SGR_BOLD}{name}{SGR_RESET}{SGR_DIM}{}{SGR_RESET}",
                    *SGR_CYAN,
                    &line[name.len()..]
                ));
            } else {
                b.add(&line);
            }
            i += 1;
        }
        let mut box_ = b.close();
        if box_.len() as i64 > rows {
            // keep the borders, drop the rows that don't fit
            let last = box_.pop().unwrap_or_default();
            box_.truncate((rows - 1) as usize);
            box_.push(last);
        }
        for h in b.hits {
            if h.row < box_.len() as i64 - 1 {
                self.hits.push(h);
            }
        }
        self.width = w;
        self.height = box_.len() as i64;
        self.top = max(0, (rows - box_.len() as i64) / 2);
        self.left = max(0, (cols - w) / 2);
        (box_, self.top, self.left)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// SchemaAct is what a click on the schema popup's span does.
type SchemaAct = Rc<dyn Fn(&mut CloudSqlSchema, &mut CloudViewer, i64)>;

/// SqlControl is one control of the SQL bar (Go's local control type).
struct SqlControl {
    kind: &'static str,
    label: String,
    style: String,
    focus_style: String,
}
