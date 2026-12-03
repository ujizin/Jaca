//! Port of database.go.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::*;

/// What the keys act on in the database viewer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DbFocus {
    /// the rows (and the row detail beside them)
    #[default]
    DbGrid,
    /// the SQL box
    DbEditor,
    /// the installed-apps list
    DbApps,
    /// the DB or Table menu, or the detail's Copy menu
    DbMenu,
    /// the keys popup
    DbHelp,
}

/// The row detail's tabs, as in the app's DBRowDetail.
pub const DB_TABS: [&str; 2] = ["Fields", "JSON"];

pub const DB_TAB_FIELDS: i64 = 0;
pub const DB_TAB_JSON: i64 = 1;

/// RemoteDb mirrors RemoteDB and DbTable DBTable (Sources/Core/Database/DatabaseModels.swift),
/// as database.databases and database.pull return them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteDb {
    #[serde(rename = "name")]
    pub name: String,
    #[serde(rename = "path")]
    pub path: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DbTable {
    #[serde(rename = "name")]
    pub name: String,
    #[serde(rename = "rowCount")]
    pub row_count: i64,
}

// The app's texts (DatabaseSessionView and DatabaseSession).
pub const DB_PICK_APP: &str = "Pick an app";
pub const DB_PICK_APP_HINT: &str = "Pick an app to browse its local database.";
pub const DB_NO_DATABASE: &str = "No SQLite database found for this app.";
pub const DB_LOADING: &str = "Loading…";
pub const DB_NO_TABLE: &str = "No table selected.";
pub const DB_NO_COLUMNS: &str = "Query returned no columns.";
pub const DB_SQL_HINT: &str = "SELECT … (read-only)";
pub const DB_NONE: &str = "—";
pub const DB_COPY_JSON: &str = "Copy JSON";
pub const DB_READ_ONLY_ERROR: &str = "Only read-only queries (SELECT/WITH/PRAGMA/EXPLAIN) are allowed.";

/// DB_CELL_W is the width of a grid column, with one more cell between two columns.
pub const DB_CELL_W: i64 = 24;

/// DB_LONG_CALL is how long a pull or a query may take: the pull copies the file off the device.
pub const DB_LONG_CALL: Duration = Duration::from_secs(2 * 60);

/// DbAct is what a click or a menu item does in the viewer (Go's `func()` that captures the
/// viewer): it runs with the viewer.
pub type DbAct = Rc<dyn Fn(&mut DbViewer)>;

/// DbClick is a clickable span of the pane as last drawn: rows y0..y1, columns x0..x1 (1-based).
#[derive(Clone)]
pub struct DbClick {
    pub y0: i64,
    pub y1: i64,
    pub x0: i64,
    pub x1: i64,
    pub act: DbAct,
}

/// DbViewer is the app's Database tab (DatabaseSessionView on DatabaseSession): pick an app,
/// one of its SQLite databases and a table, page through the rows of a pulled snapshot, and
/// run read-only SQL on it. The selection lives here; jacad holds the snapshot.
pub struct DbViewer {
    /// "Copied"
    pub snack: Snackbar,
    pub me: Weak<RefCell<DbViewer>>,
    pub p: Pane,
    pub device: Device,
    /// returns to the picker when the viewer runs in its pane; None in a tab
    pub back: Option<Back>,
    pub left: bool,

    // The calls to jacad, where they run and the timer, replaced in tests (Go's call, spawn and
    // after). calls.spawn runs work off the loop and what it returns on the loop; a lost
    // function (see spawn) runs instead when the pane has quit meanwhile. calls.after runs f on
    // the loop once d has passed.
    pub calls: Calls<DbViewer>,

    /// the session's id in jacad
    pub id: String,
    pub opened: bool,
    pub opening: bool,
    // The listing and the pull go to jacad one at a time: it would run two side by side and
    // keep whichever finished last. chain is one of them in flight, want the step to take next.
    pub chain: bool,
    pub want: DbStep,

    // DatabaseSession's state. selected_db and table are indexes, -1 for none.
    pub apps: AppPicker,
    pub app_id: String,
    pub databases: Vec<RemoteDb>,
    pub selected_db: i64,
    pub tables: Vec<DbTable>,
    pub table: i64,
    /// a snapshot was pulled, so rows and queries have something to read:
    pub pulled: bool,
    /// this database's
    pub pulled_path: String,
    pub result: Option<DbResultSet>,
    /// counts the results shown, for the detail's cache
    pub results: i64,
    pub err: String,
    pub sql: TextArea,
    pub page: i64,
    /// a page or a query is in flight
    pub reading: bool,
    /// counts them: a reply to an earlier one is dropped
    pub read_gen: i64,

    /// the highlighted row
    pub cursor: i64,
    /// the row detail is open (the app's selectedRow)
    pub detail: bool,
    /// the first row drawn
    pub top: i64,
    /// the rows were scrolled by hand, so the view doesn't follow the cursor
    pub scrolled: bool,
    /// the first column drawn
    pub left_col: i64,
    pub tab: i64,
    /// the row detail's content as last drawn and the text selected in it (Go embeds
    /// detailContent, so its fields and methods are the viewer's there)
    pub detail_content: DetailContent<DbAct>,
    pub cache: DbDetailCache,

    pub focus: DbFocus,
    pub menu: Option<PopupMenu<DbAct>>,

    // The pane as last drawn, for the mouse and the keys.
    pub clicks: Vec<DbClick>,
    /// the DB and Table controls' columns, 0 when hidden
    pub db_x: i64,
    pub table_x: i64,
    pub bar_rows: i64,
    /// the SQL box: its first screen row and its rows (0 when hidden),
    pub edit_top: i64,
    pub edit_rows: i64,
    /// its first column and its width
    pub edit_x: i64,
    pub edit_w: i64,
    /// the rows: the first one's screen row and how many fit,
    pub grid_top: i64,
    pub grid_rows: i64,
    /// and the grid's width (0 when hidden)
    pub grid_w: i64,
    /// the last column the grid can start at
    pub max_left: i64,
    /// the detail's first column and row (0 when hidden)
    pub detail_x0: i64,
    pub detail_y0: i64,
}

/// DbDetailCache is the detail's content for one row, tab and width, so a long value is
/// wrapped once and not on every frame.
#[derive(Default)]
pub struct DbDetailCache {
    pub results: i64,
    pub row: i64,
    pub tab: i64,
    pub w: i64,
    /// None until the detail was laid out (Go's nil lines)
    pub lines: Option<Vec<String>>,
    pub meta: Vec<DetailLine<DbAct>>,
}

/// device_from_env is the device the picker passed in DEVICE_ENV, or None when there is none or
/// it has no id. As with Go's os.Getenv, the bytes need not be UTF-8: each invalid byte inside a
/// JSON string reads as U+FFFD.
pub fn device_from_env() -> Option<Device> {
    use std::os::unix::ffi::OsStrExt;
    device_from_env_bytes(std::env::var_os(DEVICE_ENV).unwrap_or_default().as_bytes())
}

/// device_from_env_bytes is device_from_env over the raw value of DEVICE_ENV.
pub fn device_from_env_bytes(raw: &[u8]) -> Option<Device> {
    unmarshal_bytes::<Device>(raw).ok().filter(|d| !d.id.is_empty())
}

/// run_database_pane is the viewer for the device the picker passed in DEVICE_ENV. Opened without
/// one, it shows the picker first.
pub fn run_database_pane() -> i32 {
    let Some(d) = device_from_env() else {
        return run_picker(false);
    };
    let c = match dial() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("jaca: {err}");
            return 1;
        }
    };
    std::thread::spawn(send_right_clicks_to_pane);
    let code = run_pane(Arc::clone(&c), |p| -> ScreenRef { new_db_viewer(p, d, None) });
    c.close();
    code
}

pub fn new_db_viewer(p: &Pane, d: Device, back: Option<Back>) -> Rc<RefCell<DbViewer>> {
    let v = make_db_viewer(p, d, back);
    v.borrow_mut().start();
    v
}

/// make_db_viewer is the viewer before it has asked jacad for anything. Its calls are the live
/// ones over the pane (Calls::live); tests replace them.
pub fn make_db_viewer(p: &Pane, d: Device, back: Option<Back>) -> Rc<RefCell<DbViewer>> {
    new_screen(|me: Weak<RefCell<DbViewer>>| DbViewer {
        snack: Snackbar::default(),
        calls: Calls::live(p, me.clone()),
        me,
        p: p.clone(),
        device: d,
        back,
        left: false,
        id: new_uuid(),
        opened: false,
        opening: false,
        chain: false,
        want: DbStep::DbStepNone,
        apps: AppPicker::default(),
        app_id: String::new(),
        databases: Vec::new(),
        selected_db: -1,
        tables: Vec::new(),
        table: -1,
        pulled: false,
        pulled_path: String::new(),
        result: None,
        results: 0,
        err: String::new(),
        sql: TextArea::default(),
        page: 0,
        reading: false,
        read_gen: 0,
        cursor: 0,
        detail: false,
        top: 0,
        scrolled: false,
        left_col: 0,
        tab: 0,
        detail_content: DetailContent::default(),
        cache: DbDetailCache::default(),
        focus: DbFocus::DbGrid,
        menu: None,
        clicks: Vec::new(),
        db_x: 0,
        table_x: 0,
        bar_rows: 0,
        edit_top: 0,
        edit_rows: 0,
        edit_x: 0,
        edit_w: 0,
        grid_top: 0,
        grid_rows: 0,
        grid_w: 0,
        max_left: 0,
        detail_x0: 0,
        detail_y0: 0,
    })
}

impl DbViewer {
    /// start opens the session and shows the apps, as the app's tab lists them when it opens.
    pub fn start(&mut self) {
        self.open();
        self.open_apps();
        self.calls.after_on(DB_KEEP_ALIVE, |v: &mut DbViewer| v.touch());
    }
}

// MARK: the session

/// DB_KEEP_ALIVE is how often the session is touched: jacad closes one left idle for 10 minutes.
pub const DB_KEEP_ALIVE: Duration = Duration::from_secs(4 * 60);

// How jacad's answers begin when the session is gone, and when it holds no snapshot (or
// another database's).
pub const DB_SESSION_GONE: &str = "No database session ";
pub const DB_NO_SNAPSHOT: &str = "No database pulled in session ";

/// DbStep is a step on the way to a snapshot: listing the app's databases, or pulling the
/// selected one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DbStep {
    #[default]
    DbStepNone,
    DbStepList,
    DbStepPull,
}

/// DbOpenInfo is the part of database.open's answer that touch reads.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DbOpenInfo {
    #[serde(rename = "existed")]
    existed: bool,
}

/// Gone is what a reply does on a viewer that has left (Go's `case v.left:` branch), run when
/// the reply comes back to a viewer that no longer exists (a back replaced it). Go's viewer
/// outlives the screen change, so its reply still runs; here the reply has nothing to run on.
type Gone = Box<dyn FnOnce() + Send>;

/// DbLost rides with a spawn's reply and runs what Go would when the reply cannot run:
///   - Dropped where the work ran (the pane quit, so the reply was never posted): lost, as Go's
///     spawn does when the post fails.
///   - Dropped on the loop (the viewer is gone): gone, on its own thread, as Go's reply on a
///     viewer that has left runs closeLater. It never blocks the loop.
///
/// Running the reply takes both out first.
struct DbLost {
    lost: Option<Box<dyn FnOnce() + Send>>,
    gone: Option<Gone>,
    worker: Option<std::thread::ThreadId>,
}

impl DbLost {
    fn disarm(&mut self) {
        (self.lost, self.gone) = (None, None);
    }
}

impl Drop for DbLost {
    fn drop(&mut self) {
        let on_worker = self.worker == Some(std::thread::current().id());
        if on_worker {
            if let Some(lost) = self.lost.take() {
                lost();
            }
        } else if let Some(gone) = self.gone.take() {
            std::thread::spawn(gone);
        }
    }
}

/// db_close_remote closes session id in jacad through call. close_remote runs it on the loop;
/// close_later and a lost open run it off the loop.
fn db_close_remote(call: &CallFn, id: &str) {
    let _ = call("database.close", serde_json::json!({ "id": id }), TEARDOWN_TIMEOUT);
}

impl DbViewer {
    /// spawn is Go's `v.spawn(work, lost)`: work runs off the loop and what it returns runs on
    /// the loop, through calls.spawn. lost (None for nothing) runs instead when the pane has quit
    /// meanwhile: a DbLost rides with the reply.
    fn spawn(
        &mut self,
        work: impl FnOnce() -> Then<DbViewer> + Send + 'static,
        lost: Option<Box<dyn FnOnce() + Send>>,
    ) {
        self.spawn_gone(move || (work(), None), lost);
    }

    /// spawn_gone is spawn for work whose reply does something on a viewer that has left: work
    /// also returns that, as a Gone, to run when the viewer no longer exists.
    fn spawn_gone(
        &mut self,
        work: impl FnOnce() -> (Then<DbViewer>, Option<Gone>) + Send + 'static,
        lost: Option<Box<dyn FnOnce() + Send>>,
    ) {
        let mut guard = DbLost { lost, gone: None, worker: None };
        let calls = self.calls.clone();
        calls.spawn_on(self, move || {
            let (then, gone) = work();
            (guard.gone, guard.worker) = (gone, Some(std::thread::current().id()));
            Box::new(move |v: &mut DbViewer| {
                guard.disarm(); // the reply reached the viewer
                then(v);
            })
        });
    }

    pub fn open_params(&self) -> serde_json::Value {
        serde_json::json!({ "id": self.id, "device": self.device })
    }

    /// open creates the session in jacad. The step that was waiting for it goes out when it is
    /// there.
    pub fn open(&mut self) {
        self.opening = true;
        let (id, params, call) = (self.id.clone(), self.open_params(), Arc::clone(&self.calls.call));
        let (lost_call, lost_id) = (Arc::clone(&call), id.clone());
        let (gone_call, gone_id) = (Arc::clone(&call), id.clone());
        self.spawn_gone(
            move || {
                // Go passes a nil out: a reply without a result is a success.
                let err = call_with::<Ignore>(&call, "database.open", params, CALL_TIMEOUT).err();
                let gone: Option<Gone> = match err {
                    None => Some(Box::new(move || db_close_remote(&gone_call, &gone_id))),
                    Some(_) => None,
                };
                let then: Then<DbViewer> = Box::new(move |v: &mut DbViewer| {
                    v.opening = false;
                    if v.left {
                        if err.is_none() {
                            v.close_later();
                        }
                    } else if let Some(err) = err {
                        if v.want != DbStep::DbStepNone {
                            // shown once something needed the session
                            (v.want, v.err) = (DbStep::DbStepNone, err.to_string());
                        }
                    } else {
                        v.opened = true;
                        v.p.set_live("database.close", &id);
                        v.pump();
                    }
                });
                (then, gone)
            },
            Some(Box::new(move || db_close_remote(&lost_call, &lost_id))),
        );
    }

    /// touch keeps the session alive: database.open on a session that exists changes nothing but
    /// when it was last used. One that jacad closed meanwhile comes back empty, so its snapshot is
    /// pulled again by whatever needs it next.
    pub fn touch(&mut self) {
        if self.left {
            return;
        }
        self.calls.after_on(DB_KEEP_ALIVE, |v: &mut DbViewer| v.touch());
        if !self.opened {
            return;
        }
        let (params, call, id) = (self.open_params(), Arc::clone(&self.calls.call), self.id.clone());
        self.spawn_gone(
            move || {
                let info = call_with::<DbOpenInfo>(&call, "database.open", params, CALL_TIMEOUT);
                let gone: Option<Gone> = match info {
                    Ok(_) => Some(Box::new(move || db_close_remote(&call, &id))),
                    Err(_) => None,
                };
                let then: Then<DbViewer> = Box::new(move |v: &mut DbViewer| match info {
                    Err(_) => {}
                    // the call may have brought back a session closed meanwhile
                    Ok(_) if v.left => v.close_later(),
                    Ok(info) if !info.existed => v.pulled = false,
                    Ok(_) => {}
                });
                (then, gone)
            },
            None,
        );
    }

    pub fn close_remote(&self) {
        db_close_remote(&self.calls.call, &self.id);
    }

    /// close_later closes the session off the loop.
    pub fn close_later(&mut self) {
        let (call, id) = (Arc::clone(&self.calls.call), self.id.clone());
        self.spawn(
            move || {
                db_close_remote(&call, &id);
                Box::new(|_: &mut DbViewer| {})
            },
            None,
        );
    }

    /// loading is the app's flag: something was asked of jacad and has not come back.
    pub fn loading(&self) -> bool {
        self.chain || self.want != DbStep::DbStepNone || self.reading
    }

    /// note_lost reads a failed call's message for what jacad no longer holds, so the next thing
    /// asked opens the session or pulls the database again rather than failing the same way.
    pub fn note_lost(&mut self, err: Option<&AnyError>) {
        let Some(err) = err else {
            return;
        };
        let msg = err.to_string();
        if msg.starts_with(DB_SESSION_GONE) {
            (self.opened, self.pulled) = (false, false);
            self.p.set_live("", "");
        } else if msg.starts_with(DB_NO_SNAPSHOT) {
            self.pulled = false;
        }
    }

    /// want_step asks for a step of the chain. While another is in flight only the last one asked
    /// for is kept; it goes out when that reply arrives, and that reply is dropped.
    pub fn want_step(&mut self, step: DbStep) {
        (self.want, self.err) = (step, String::new());
        self.pump();
    }

    /// pump sends the wanted step when nothing stands in its way: the session is open and no
    /// listing or pull is in flight.
    pub fn pump(&mut self) {
        if self.left || self.chain || self.want == DbStep::DbStepNone {
            return;
        }
        if !self.opened {
            if !self.opening {
                self.open();
            }
            return;
        }
        let step = self.want;
        self.want = DbStep::DbStepNone;
        if self.app_id.is_empty() {
        } else if step == DbStep::DbStepList {
            let params = serde_json::json!({ "id": self.id, "package": self.app_id });
            self.chain_call(
                "database.databases",
                params,
                CALL_TIMEOUT,
                |v: &mut DbViewer, list: Vec<RemoteDb>| {
                    v.databases = list;
                    if v.databases.is_empty() {
                        v.err = DB_NO_DATABASE.to_string();
                        return;
                    }
                    v.select_database(0);
                },
            );
        } else if step == DbStep::DbStepPull {
            let Some(db) = db_get(&self.databases, self.selected_db) else {
                return;
            };
            let path = db.path.clone();
            let params = serde_json::json!({ "id": self.id, "package": self.app_id, "database": path });
            self.chain_call(
                "database.pull",
                params,
                DB_LONG_CALL,
                move |v: &mut DbViewer, tables: Vec<DbTable>| {
                    (v.pulled, v.pulled_path, v.tables) = (true, path, tables);
                    v.drop_reads(); // what was being read was the snapshot before
                    if !v.tables.is_empty() {
                        v.select_table(0);
                    }
                },
            );
        }
    }

    /// chain_call runs a step off the loop and applies its result on the loop, unless another step
    /// was asked for meanwhile: then the reply is dropped and that step goes out. apply gets the
    /// decoded result (Go's `out`).
    pub fn chain_call<T>(
        &mut self,
        method: &str,
        params: serde_json::Value,
        timeout: Duration,
        apply: impl FnOnce(&mut DbViewer, T) + Send + 'static,
    ) where
        T: DeserializeOwned + Default + Send + 'static,
    {
        self.chain = true;
        let call = Arc::clone(&self.calls.call);
        let method = method.to_string();
        self.spawn(
            move || {
                let out = call_with::<T>(&call, &method, params, timeout);
                Box::new(move |v: &mut DbViewer| {
                    v.chain = false;
                    if v.left {
                        return;
                    }
                    v.note_lost(out.as_ref().err());
                    if v.want != DbStep::DbStepNone {
                        v.pump();
                        return;
                    }
                    match out {
                        Err(err) => v.err = err.to_string(),
                        Ok(out) => apply(v, out),
                    }
                })
            },
            None,
        );
    }

    /// read runs a page or a query off the loop, decoding its result, and then runs then on the
    /// loop with it or the error. A reply that arrives after another read was made, or after the
    /// snapshot changed, is dropped.
    pub fn read<T>(
        &mut self,
        method: &str,
        params: serde_json::Value,
        timeout: Duration,
        then: impl FnOnce(&mut DbViewer, Res<T>) + Send + 'static,
    ) where
        T: DeserializeOwned + Default + Send + 'static,
    {
        self.read_gen += 1;
        let (gen_, call) = (self.read_gen, Arc::clone(&self.calls.call));
        (self.reading, self.err) = (true, String::new());
        let method = method.to_string();
        self.spawn(
            move || {
                let out = call_with::<T>(&call, &method, params, timeout);
                Box::new(move |v: &mut DbViewer| {
                    if gen_ != v.read_gen || v.left {
                        return;
                    }
                    v.reading = false;
                    v.note_lost(out.as_ref().err());
                    if let Err(err) = &out {
                        v.err = err.to_string();
                    }
                    then(v, out);
                })
            },
            None,
        );
    }

    /// drop_reads forgets the page or query in flight: its reply would be for a selection that is
    /// no longer the one shown.
    pub fn drop_reads(&mut self) {
        self.read_gen += 1;
        self.reading = false;
    }

    /// has_snapshot reports whether rows and queries have a snapshot to read. When jacad lost it
    /// (the session was closed, or reopened empty) it is asked for again and the caller does
    /// nothing.
    pub fn has_snapshot(&mut self) -> bool {
        if self.pulled {
            return true;
        }
        if !self.chain && self.want == DbStep::DbStepNone && !self.opening && !self.app_id.is_empty() {
            self.refresh();
        }
        false
    }
}

impl Screen for DbViewer {
    fn handle_event(&mut self, _ev: Event) {}

    /// handle_key: see help_keys for the list. In the SQL box the keys edit the statement, Enter
    /// runs it as the app's field does, Alt+Enter breaks the line and Esc leaves the box.
    fn handle_key(&mut self, k: &[u8]) -> bool {
        // Ctrl-C quits, except in the SQL box, where it copies the selection.
        if k == [0x03] && self.focus != DbFocus::DbEditor {
            return true;
        }
        if let Some(m) = parse_mouse(k) {
            self.mouse(m);
            return false;
        }
        match self.focus {
            DbFocus::DbApps => {
                let (pkg, done) = self.apps.key(k);
                if !pkg.is_empty() {
                    self.focus = DbFocus::DbGrid;
                    self.select_app(&pkg);
                } else if done {
                    self.focus = DbFocus::DbGrid;
                }
                return false;
            }
            DbFocus::DbMenu => {
                self.menu_key(k);
                return false;
            }
            DbFocus::DbHelp => {
                if is_esc(k) || is_enter(k) || k == b"q" || k == b"?" {
                    self.focus = DbFocus::DbGrid;
                }
                return false;
            }
            _ => {}
        }
        if is_sql_run_key(k) {
            self.run_query();
            return false;
        }
        if self.focus == DbFocus::DbEditor && !self.shows_sql() {
            // the box went with what it was shown over
            self.focus = DbFocus::DbGrid;
        }
        if self.focus == DbFocus::DbEditor {
            self.editor_key(k);
            return false;
        }
        if is_esc(k) {
            if self.detail {
                self.detail = false;
            } else if let Some(back) = self.back.clone() {
                self.leave(false);
                back();
            }
            return false;
        }
        if is_enter(k) {
            if self.app_id.is_empty() {
                self.open_apps();
            } else if self.shows_grid() {
                self.toggle_row(self.cursor);
            }
            return false;
        }
        if let Some(nav) = decode_nav(k) {
            match nav.dir.as_str() {
                "up" => self.move_to(self.cursor - 1),
                "down" => self.move_to(self.cursor + 1),
                "left" => self.scroll_columns(-1),
                "right" => self.scroll_columns(1),
                "home" => self.move_to(0),
                "end" => self.move_to(self.row_count() - 1),
                "pgup" => self.page_by(-1),
                "pgdn" => self.page_by(1),
                _ => {}
            }
            return false;
        }
        if k == b"\x1b[Z" {
            // Shift-Tab
            self.set_tab(self.tab - 1);
            return false;
        }
        let [c] = k else {
            return false;
        };
        match c {
            b'q' => return true,
            b'k' => self.move_to(self.cursor - 1),
            b'j' => self.move_to(self.cursor + 1),
            b'h' => self.scroll_columns(-1),
            b'l' => self.scroll_columns(1),
            b'g' => self.move_to(0),
            b'G' => self.move_to(self.row_count() - 1),
            b'\t' => self.set_tab(self.tab + 1),
            b'1' | b'2' => self.set_tab(i64::from(c - b'1')),
            b'a' => self.open_apps(),
            b'd' => self.open_db_menu(),
            b't' => self.open_table_menu(),
            b'r' => {
                if !self.app_id.is_empty() {
                    self.refresh();
                }
            }
            b's' | b'/' => {
                if self.shows_sql() {
                    self.focus = DbFocus::DbEditor;
                }
            }
            b'[' | b'p' => self.prev_page(),
            b']' | b'n' => self.next_page(),
            b'C' => self.copy_row(),
            b'?' => self.focus = DbFocus::DbHelp,
            _ => {}
        }
        false
    }

    fn draw(&mut self) {
        let (rows, cols) = term_size();
        let mut frame = self.screen_rows(rows, cols);
        if self.focus == DbFocus::DbHelp {
            let box_ = keys_box(&self.help_keys(), rows, cols);
            if let Some(first) = box_.first() {
                let top = 0.max((rows - box_.len() as i64) / 2);
                let left = 0.max((cols - cell_width(&strip_sgr(first))) / 2);
                frame = overlay(frame, &box_, top, left);
            }
        } else if self.focus == DbFocus::DbMenu
            && let Some(menu) = self.menu.as_mut()
        {
            let box_ = menu.box_(rows, cols);
            if !box_.is_empty() {
                frame = overlay(frame, &box_, menu.top - 1, menu.left - 1);
            }
        }
        paint_rows(&self.snack.over(frame, rows, cols));
    }

    /// leave closes the session, which drops the snapshot jacad pulled for it.
    fn leave(&mut self, wait: bool) {
        self.left = true;
        if !self.opened {
            return;
        }
        self.opened = false;
        self.p.set_live("", "");
        if wait {
            self.close_remote();
        } else {
            self.close_later();
        }
    }
}

// MARK: DatabaseSession's flow

impl DbViewer {
    pub fn open_apps(&mut self) {
        self.focus = DbFocus::DbApps;
        if !self.apps.begin() {
            return;
        }
        let (id, call) = (self.device.id.clone(), Arc::clone(&self.calls.call));
        self.spawn(
            move || {
                let list = call_with::<Vec<AppEntry>>(
                    &call,
                    "devices.apps",
                    serde_json::json!({ "deviceID": id }),
                    CALL_TIMEOUT,
                )
                .unwrap_or_default();
                Box::new(move |v: &mut DbViewer| v.apps.loaded(list))
            },
            None,
        );
    }

    /// app_label is the app button's label (DatabaseAppPicker.buttonLabel).
    pub fn app_label(&self) -> String {
        if self.app_id.is_empty() {
            return DB_PICK_APP.to_string();
        }
        for app in &self.apps.apps {
            if app.id == self.app_id
                && let Some(name) = &app.name
            {
                return name.clone();
            }
        }
        let start = self.app_id.rfind('.').map_or(0, |at| at + 1);
        self.app_id.get(start..).unwrap_or_default().to_string()
    }

    pub fn select_app(&mut self, id: &str) {
        if id.is_empty() {
            return;
        }
        self.app_id = id.to_string();
        (self.databases, self.selected_db, self.tables, self.table, self.pulled) =
            (Vec::new(), -1, Vec::new(), -1, false);
        self.drop_reads();
        self.set_result(None);
        self.want_step(DbStep::DbStepList);
    }

    pub fn select_database(&mut self, i: i64) {
        if i < 0 || i >= self.databases.len() as i64 {
            return;
        }
        (self.selected_db, self.tables, self.table, self.pulled) = (i, Vec::new(), -1, false);
        self.drop_reads();
        self.set_result(None);
        self.want_step(DbStep::DbStepPull);
    }

    /// refresh is the app's Refresh: it pulls the selected database again, or lists the databases
    /// when none is selected.
    pub fn refresh(&mut self) {
        if db_get(&self.databases, self.selected_db).is_some() {
            self.want_step(DbStep::DbStepPull);
        } else {
            self.want_step(DbStep::DbStepList);
        }
    }

    /// table_name is the selected table's name; None when none is selected.
    pub fn table_name(&self) -> Option<String> {
        db_get(&self.tables, self.table).map(|t| t.name.clone())
    }

    pub fn select_table(&mut self, i: i64) {
        let Some(t) = db_get(&self.tables, i) else {
            return;
        };
        let query = db_table_query(&t.name);
        (self.table, self.page) = (i, 0);
        self.sql.set(&query);
        self.load_rows();
    }

    pub fn load_rows(&mut self) {
        let Some(name) = self.table_name() else {
            return;
        };
        if !self.has_snapshot() {
            return;
        }
        let params = serde_json::json!({
            "id": self.id,
            "database": self.pulled_path,
            "table": name,
            "limit": DB_PAGE_SIZE,
            "offset": self.page * DB_PAGE_SIZE,
        });
        self.read("database.rows", params, CALL_TIMEOUT, |v: &mut DbViewer, rs: Res<DbResultSet>| {
            if let Ok(rs) = rs {
                v.set_result(Some(rs));
            }
        });
    }

    /// has_next_page is DatabaseSession.hasNextPage: a full page may have another after it.
    pub fn has_next_page(&self) -> bool {
        self.result.as_ref().is_some_and(|rs| rs.rows.len() as i64 == DB_PAGE_SIZE)
    }

    pub fn next_page(&mut self) {
        if self.table_name().is_some() && self.has_next_page() {
            self.page += 1;
            self.load_rows();
        }
    }

    pub fn prev_page(&mut self) {
        if self.table_name().is_some() && self.page > 0 {
            self.page -= 1;
            self.load_rows();
        }
    }

    /// run_query runs the SQL box, as DatabaseSession.runQuery does: a statement that is not
    /// read-only is refused before anything changes, so the result, the table and its pages stay.
    /// It does nothing while the box isn't showing.
    pub fn run_query(&mut self) {
        if !self.shows_sql() || !self.has_snapshot() {
            return;
        }
        let sql = self.sql.string();
        if !db_is_read_only(&sql) {
            self.err = DB_READ_ONLY_ERROR.to_string();
            return;
        }
        self.table = -1;
        let params = serde_json::json!({ "id": self.id, "database": self.pulled_path, "sql": sql });
        self.read("database.query", params, DB_LONG_CALL, |v: &mut DbViewer, rs: Res<DbResultSet>| {
            if let Ok(rs) = rs {
                v.set_result(Some(rs));
            }
        });
    }

    /// set_result shows a result (None for none) from its first row, with the row detail closed.
    pub fn set_result(&mut self, rs: Option<DbResultSet>) {
        self.result = rs;
        self.results += 1;
        (self.cursor, self.detail, self.top, self.scrolled) = (0, false, 0, false);
        (self.detail_content.detail_top, self.detail_content.dsel) = (0, DetailSel::default());
    }

    pub fn row_count(&self) -> i64 {
        self.result.as_ref().map_or(0, |rs| rs.rows.len() as i64)
    }

    /// shows_sql is whether the pane shows the SQL box: an app is picked and no error has the pane.
    pub fn shows_sql(&self) -> bool {
        !self.app_id.is_empty() && !(!self.err.is_empty() && self.result.is_none() && self.tables.is_empty())
    }

    /// shows_grid is whether the rows are what the pane shows.
    pub fn shows_grid(&self) -> bool {
        !self.app_id.is_empty() && self.result.as_ref().is_some_and(|rs| !rs.columns.is_empty())
    }

    /// move_to puts the cursor on a row; an open detail then shows that row.
    pub fn move_to(&mut self, row: i64) {
        let row = clamp_index(row, self.row_count());
        if row != self.cursor {
            (self.cursor, self.detail_content.detail_top, self.detail_content.dsel) =
                (row, 0, DetailSel::default());
        }
        self.scrolled = false;
    }

    /// toggle_row is a click on a row, as in the app: it opens the row's detail, or closes it when
    /// that row's is the one open.
    pub fn toggle_row(&mut self, row: i64) {
        if row < 0 || row >= self.row_count() {
            return;
        }
        if self.detail && row == self.cursor {
            self.detail = false;
            return;
        }
        self.move_to(row);
        self.detail = true;
    }

    pub fn set_tab(&mut self, tab: i64) {
        if self.detail {
            let n = DB_TABS.len() as i64;
            self.tab = (tab + n) % n;
            (self.detail_content.detail_top, self.detail_content.dsel) = (0, DetailSel::default());
        }
    }

    /// scroll_columns moves the grid sideways by whole columns.
    pub fn scroll_columns(&mut self, by: i64) {
        self.left_col = 0.max((self.left_col + by).min(self.max_left));
    }

    /// row_json is the cursor's row as the app's Copy JSON writes it; None with no row. It is
    /// built when asked for: a row can be many megabytes.
    pub fn row_json(&self) -> Option<String> {
        let rs = self.result.as_ref()?;
        let row = db_get(&rs.rows, self.cursor)?;
        Some(db_row_json(&rs.columns, row))
    }

    pub fn copy_row(&mut self) {
        if let Some(text) = self.row_json() {
            self.copy(&text);
        }
    }

    pub fn copy(&mut self, text: &str) {
        let write = COPY_TO_CLIPBOARD.get();
        let text = text.to_string();
        self.spawn(
            move || {
                let err = write(&text).err();
                Box::new(move |v: &mut DbViewer| match err {
                    Some(err) => v.err = err.to_string(),
                    None => {
                        let p = v.p.clone();
                        v.snack.show(&p, COPIED_NOTICE);
                    }
                })
            },
            None,
        );
    }
}

// MARK: the menus

impl DbViewer {
    /// open_db_menu and open_table_menu are the app's two pickers. An item is chosen by its place
    /// in the list, so a name is never read back out of its label.
    pub fn open_db_menu(&mut self) {
        if self.databases.is_empty() {
            return;
        }
        let items: Vec<MenuItem<DbAct>> = self
            .databases
            .iter()
            .enumerate()
            .map(|(i, db)| {
                let mut label = sanitize(&db.name);
                if label.is_empty() {
                    label = sanitize(&db.path);
                }
                let act: DbAct = Rc::new(move |v: &mut DbViewer| v.select_database(i as i64));
                MenuItem { label: db_menu_label(&label), act: Some(act) }
            })
            .collect();
        self.show_menu(items, self.selected_db, self.db_x);
    }

    pub fn open_table_menu(&mut self) {
        if self.tables.is_empty() {
            return;
        }
        let items: Vec<MenuItem<DbAct>> = self
            .tables
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let act: DbAct = Rc::new(move |v: &mut DbViewer| v.select_table(i as i64));
                MenuItem {
                    label: db_menu_label(&format!("{} ({})", sanitize(&t.name), t.row_count)),
                    act: Some(act),
                }
            })
            .collect();
        self.show_menu(items, self.table, self.table_x);
    }
}

/// db_menu_label keeps a menu label drawable: an empty one would read as a separator.
pub fn db_menu_label(label: &str) -> String {
    if label.is_empty() {
        return " ".to_string();
    }
    clip(label, 60)
}

impl DbViewer {
    pub fn show_menu(&mut self, items: Vec<MenuItem<DbAct>>, selected: i64, x: i64) {
        let n = items.len() as i64;
        self.menu = Some(PopupMenu {
            x: x.max(1),
            y: self.bar_rows + 1,
            items,
            selected: clamp_index(selected, n),
            ..Default::default()
        });
        self.focus = DbFocus::DbMenu;
    }

    pub fn menu_key(&mut self, k: &[u8]) {
        let Some(menu) = self.menu.as_mut() else {
            self.focus = DbFocus::DbGrid;
            return;
        };
        if is_esc(k) || k == b"q" {
            (self.menu, self.focus) = (None, DbFocus::DbGrid);
        } else if is_up(k) {
            menu.move_(-1);
        } else if is_down(k) {
            menu.move_(1);
        } else if is_enter(k) {
            let menu = self.menu.take();
            self.focus = DbFocus::DbGrid;
            let act = menu.and_then(|menu| db_get(&menu.items, menu.selected).and_then(|it| it.act.clone()));
            if let Some(act) = act {
                act(self);
            }
        }
    }
}

// MARK: keys and mouse

impl DbViewer {
    /// page_by scrolls the row detail when it is open, else moves the cursor a page.
    pub fn page_by(&mut self, dir: i64) {
        if self.detail {
            let d = &mut self.detail_content;
            d.detail_top = 0.max(d.detail_top + dir * 1.max(d.detail_room - 1));
            return;
        }
        self.move_to(self.cursor + dir * 1.max(self.grid_rows));
    }

    pub fn editor_key(&mut self, k: &[u8]) {
        if is_esc(k) {
            self.focus = DbFocus::DbGrid;
        } else if is_enter(k) {
            self.run_query();
        } else if k == b"\x1b\r" || k == b"\x1b\n" {
            // Alt+Enter: a line break
            self.sql.handle(b"\n", 1);
        } else if k == [0x03] || k == b"\x1b[99;9u" {
            // Ctrl-C or ⌘C copies the selection
            let text = self.sql.selected_text();
            if !text.is_empty() {
                self.copy(&text);
            }
        } else if k == [0x18] || k == b"\x1b[120;9u" {
            // Ctrl-X or ⌘X cuts it
            let text = self.sql.cut();
            if !text.is_empty() {
                self.copy(&text);
            }
        } else {
            let page = 1.max(self.edit_rows - 1);
            self.sql.handle(k, page);
        }
    }

    pub fn mouse(&mut self, m: MouseEvent) {
        const WHEEL_UP: i64 = 64;
        const WHEEL_DOWN: i64 = 65;
        const WHEEL_LEFT: i64 = 66;
        const WHEEL_RIGHT: i64 = 67;
        const SHIFT: i64 = 4;
        const WHEEL_LINES: i64 = 3;
        // A drag over the detail runs until the button is released (the report's final byte in SGR
        // mode; some terminals send button 3 instead).
        let released = !m.press || (m.button & MOUSE_DRAG == 0 && m.button & 3 == 3);
        if self.detail_content.dsel.dragging && (m.button & MOUSE_DRAG != 0 || released) {
            let mut copies: Vec<String> = Vec::new();
            self.detail_content.detail_drag(m, released, |text| copies.push(text.to_string()));
            for text in copies {
                self.copy(&text);
            }
            return;
        }
        if !m.press {
            return;
        }
        match self.focus {
            DbFocus::DbHelp => {
                if m.button == 0 {
                    self.focus = DbFocus::DbGrid;
                }
                return;
            }
            DbFocus::DbMenu => {
                let menu = self.menu.take();
                self.focus = DbFocus::DbGrid;
                let Some(menu) = menu else {
                    return;
                };
                if m.button != 0 {
                    return;
                }
                let i = menu.item_at(m.x, m.y);
                if let Some(act) = db_get(&menu.items, i).and_then(|it| it.act.clone()) {
                    act(self);
                }
                return;
            }
            DbFocus::DbApps => {
                let (pkg, done) = self.apps.mouse(m);
                if !pkg.is_empty() {
                    self.focus = DbFocus::DbGrid;
                    self.select_app(&pkg);
                } else if done {
                    self.focus = DbFocus::DbGrid;
                }
                return;
            }
            _ => {}
        }
        let in_detail = self.detail_x0 > 0 && m.x >= self.detail_x0 && m.y >= self.detail_y0;
        let in_editor = self.edit_rows > 0 && m.y >= self.edit_top && m.y < self.edit_top + self.edit_rows;
        match m.button {
            WHEEL_UP | WHEEL_DOWN => {
                let by = if m.button == WHEEL_UP { -WHEEL_LINES } else { WHEEL_LINES };
                if in_detail {
                    let d = &mut self.detail_content;
                    d.detail_top = 0.max(d.detail_top + by);
                } else if in_editor {
                    self.sql.ensure();
                    let last = self.sql.lines.len() as i64 - 1;
                    self.sql.row = 0.max((self.sql.row + by).min(last));
                    let len = db_get(&self.sql.lines, self.sql.row).map_or(0, |line| line.len() as i64);
                    self.sql.col = self.sql.col.min(len);
                } else {
                    (self.top, self.scrolled) = (0.max(self.top + by), true);
                }
                return;
            }
            // the wheel sideways, or with Shift
            WHEEL_LEFT => {
                self.scroll_columns(-1);
                return;
            }
            b if b == WHEEL_UP | SHIFT => {
                self.scroll_columns(-1);
                return;
            }
            WHEEL_RIGHT => {
                self.scroll_columns(1);
                return;
            }
            b if b == WHEEL_DOWN | SHIFT => {
                self.scroll_columns(1);
                return;
            }
            _ => {}
        }
        if m.button != 0 && m.button != 2 {
            return;
        }
        self.focus = DbFocus::DbGrid;
        if m.button == 0 {
            let hit =
                self.clicks.iter().rev().find(|c| m.y >= c.y0 && m.y <= c.y1 && m.x >= c.x0 && m.x <= c.x1);
            if let Some(act) = hit.map(|c| c.act.clone()) {
                act(self);
                return;
            }
        }
        let row = m.y - self.grid_top + self.top;
        if in_editor && m.button == 0 {
            if m.x >= self.edit_x && m.x < self.edit_x + self.edit_w {
                self.focus = DbFocus::DbEditor;
                self.sql.click(m.y - self.edit_top, m.x - self.edit_x);
            }
        } else if in_detail && m.button == 0 {
            let mut copies: Vec<String> = Vec::new();
            let act = self.detail_content.detail_press(m, |text| copies.push(text.to_string()));
            if let Some(act) = act {
                act(self);
            }
            for text in copies {
                self.copy(&text);
            }
        } else if in_detail {
            let menu = self
                .detail_content
                .detail_menu(m, |text| -> DbAct { Rc::new(move |v: &mut DbViewer| v.copy(&text)) });
            if let Some(menu) = menu {
                (self.menu, self.focus) = (Some(menu), DbFocus::DbMenu);
            }
        } else if m.button == 0 && self.app_id.is_empty() && m.y > self.bar_rows {
            self.open_apps();
        } else if m.button == 0
            && self.grid_w > 0
            && m.x <= self.grid_w
            && m.y >= self.grid_top
            && m.y < self.grid_top + self.grid_rows
            && row < self.row_count()
        {
            self.toggle_row(row);
        }
    }

    /// help_keys are the viewer's keys for the ? popup. The labels are the app's where it has one;
    /// "Row details" has none, and the rest are the placeholders the other panes use.
    pub fn help_keys(&self) -> Vec<[String; 2]> {
        key_pairs(&[
            ["a", DB_PICK_APP],
            ["d", "DB"],
            ["t", "Table"],
            ["r", "Refresh"],
            ["s", DB_SQL_HINT],
            ["Ctrl+R  ⌘↩", "Run"],
            ["↑ ↓ PgUp PgDn Home End", "Select row"],
            ["← →", "Scroll"],
            ["Enter", "Row details"],
            ["Tab  1-2", "Switch tab"],
            ["C", DB_COPY_JSON],
            ["[  p", "Prev"],
            ["]  n", "Next"],
            ["Esc", "Close / back"],
            ["?", "Help"],
            ["q", "Quit"],
        ])
    }
}

// MARK: drawing

impl DbViewer {
    /// screen_rows is the pane without its popups: at most rows rows, none wider than cols.
    pub fn screen_rows(&mut self, rows: i64, cols: i64) -> Vec<String> {
        if rows < 1 || cols < 1 {
            return Vec::new();
        }
        let mut frame =
            if self.focus == DbFocus::DbApps { self.apps.frame(rows, cols) } else { self.frame(rows, cols) };
        frame.truncate(usize::try_from(rows).unwrap_or(0));
        // Whatever a row was built from, it never reaches past the pane.
        for row in frame.iter_mut() {
            let plain = strip_sgr(row);
            if cell_width(&plain) > cols {
                *row = clip(&plain, cols);
            }
        }
        frame
    }

    /// frame draws the viewer: the toolbar, what the app shows under it, and the status bar.
    pub fn frame(&mut self, rows: i64, cols: i64) -> Vec<String> {
        self.clicks.clear();
        (
            self.db_x,
            self.table_x,
            self.edit_rows,
            self.grid_w,
            self.grid_rows,
            self.detail_x0,
            self.detail_y0,
        ) = (0, 0, 0, 0, 0, 0, 0);
        self.bar_rows = toolbar_rows(rows);
        let mut frame = self.toolbar(cols, self.bar_rows);
        let body = 0.max(rows - frame.len() as i64 - 1);
        let top = frame.len() as i64 + 1;
        frame.extend(self.content(cols, body, top));
        frame.push(self.status_bar(cols, rows));
        frame
    }

    /// toolbar is the app's: the app button, the DB and Table pickers, and at the right the
    /// loading mark, "snapshot" and Refresh.
    pub fn toolbar(&mut self, cols: i64, height: i64) -> Vec<String> {
        let mut b: BarBuilder<DbAct> = BarBuilder { cols, tall: height >= 3, ..Default::default() };
        b.chip(
            &format!("{} ▼", clip(&sanitize(&self.app_label()), 28)),
            SGR_BOLD,
            Rc::new(|v: &mut DbViewer| v.open_apps()),
        );
        if !self.databases.is_empty() {
            let selection = db_get(&self.databases, self.selected_db)
                .map_or(DB_NONE.to_string(), |db| sanitize(&db.name));
            self.db_x =
                db_picker(&mut b, cols, "DB", &selection, Rc::new(|v: &mut DbViewer| v.open_db_menu()));
        }
        if !self.tables.is_empty() {
            let selection = self.table_name().map_or(DB_NONE.to_string(), |name| sanitize(&name));
            self.table_x =
                db_picker(&mut b, cols, "Table", &selection, Rc::new(|v: &mut DbViewer| v.open_table_menu()));
        }

        // The right end, flush right: what doesn't fit is left out, the note first.
        const SNAPSHOT: &str = "snapshot";
        const REFRESH: &str = "Refresh";
        struct Part {
            text: &'static str,
            style: &'static str,
            chip: bool,
        }
        let mut parts: Vec<Part> = Vec::new();
        if self.loading() || self.apps.loading {
            parts.push(Part { text: CLOUD_GLYPH_LOADING, style: SGR_DIM, chip: false });
        }
        if self.selected_db >= 0 {
            parts.push(Part { text: SNAPSHOT, style: SGR_DIM, chip: false });
            parts.push(Part { text: REFRESH, style: "", chip: true });
        }
        let width =
            |b: &BarBuilder<DbAct>, p: &Part| if p.chip { b.chip_width(p.text) } else { cell_width(p.text) };
        let room = |b: &BarBuilder<DbAct>, parts: &[Part]| {
            let mut room = cols - b.used - b.used.min(1);
            for p in parts {
                room -= 1 + width(b, p);
            }
            room
        };
        while !parts.is_empty() && room(&b, &parts) < 0 {
            let mut drop = 0;
            for (i, p) in parts.iter().enumerate() {
                if p.text == SNAPSHOT {
                    drop = i;
                }
            }
            parts.remove(drop);
        }
        if !parts.is_empty() {
            let lead = " ".repeat(usize::try_from(room(&b, &parts)).unwrap_or(0));
            b.add(lead.len() as i64, &lead, &lead, &lead, None);
            for p in &parts {
                if p.chip {
                    b.chip(p.text, "", Rc::new(|v: &mut DbViewer| v.refresh()));
                    continue;
                }
                let w = width(&b, p);
                let blank = " ".repeat(usize::try_from(w).unwrap_or(0));
                b.add(w, &blank, &format!("{}{}{SGR_RESET}", p.style, p.text), &blank, None);
            }
        }
        for h in &b.hits {
            self.clicks.push(DbClick { y0: 1, y1: height, x0: h.x0, x1: h.x1, act: h.act.clone() });
        }
        b.rows()
    }

    /// content is what the app shows under the toolbar, w cells wide and h rows tall, its first row
    /// on screen row top: a message, or the SQL box over the rows.
    pub fn content(&mut self, w: i64, h: i64, top: i64) -> Vec<String> {
        if h <= 0 {
            return Vec::new();
        }
        if self.app_id.is_empty() {
            return db_message(DB_PICK_APP_HINT, false, w, h);
        }
        if !self.err.is_empty() && self.result.is_none() && self.tables.is_empty() {
            return db_message(&self.err, true, w, h);
        }
        let mut out = self.sql_bar(w, h, top);
        // A failed call under the box, on at most two rows; what was shown before stays.
        let mut parts = wrap_words(&sanitize(&self.err), w - 2);
        if !parts.is_empty() {
            if parts.len() > 2 {
                let rest = parts[1..].join(" ");
                parts = vec![parts[0].clone(), clip(&rest, w - 2)];
            }
            for part in parts {
                let n = out.len() as i64;
                if n < h - 1 || (n < h && h <= 2) {
                    out.push(format!(" {}{part}{SGR_RESET}", *SGR_RED));
                }
            }
        }
        let (rest, rest_top) = (h - out.len() as i64, top + out.len() as i64);
        if rest <= 0 {
        } else if self.result.is_none() && self.loading() {
            out.extend(db_message(DB_LOADING, false, w, rest));
        } else if self.result.is_none() {
            out.extend(db_message(DB_NO_TABLE, false, w, rest));
        } else if self.result.as_ref().is_some_and(|rs| rs.columns.is_empty()) {
            out.extend(db_message(DB_NO_COLUMNS, false, w, rest));
        } else {
            out.extend(self.rows_and_detail(w, rest, rest_top));
        }
        out
    }
}

/// db_message is the app's messageState: a text in the middle of its area, red when critical.
pub fn db_message(text: &str, critical: bool, w: i64, h: i64) -> Vec<String> {
    let style: &str = if critical { &SGR_RED } else { SGR_DIM };
    let mut lines = wrap_words(&sanitize(text), 1.max(w - 2));
    lines.truncate(usize::try_from(h).unwrap_or(0));
    let mut out: Vec<String> = Vec::with_capacity(usize::try_from(h).unwrap_or(0));
    let lead = (h - lines.len() as i64) / 2;
    while (out.len() as i64) < lead {
        out.push(String::new());
    }
    for line in &lines {
        let (row, _, _) = centered_span(line, style, w);
        out.push(row);
    }
    while (out.len() as i64) < h {
        out.push(String::new());
    }
    out
}

impl DbViewer {
    /// sql_bar is the app's SQL box and its Run button: one to three rows, as many as the statement
    /// has lines, fewer in a pane with no room for them.
    pub fn sql_bar(&mut self, w: i64, h: i64, top: i64) -> Vec<String> {
        const RUN: &str = " Run ";
        let run_w = RUN.len() as i64;
        self.sql.ensure();
        let rows = 1.max((self.sql.lines.len() as i64).min(3).min(h - 2));
        let button_w = if w >= run_w + 12 { run_w + 1 } else { 0 };
        let edit_w = w - 1 - button_w;
        if edit_w < 1 {
            return vec![String::new()];
        }
        let focused = self.focus == DbFocus::DbEditor;
        let gutter = if focused { SGR_BOLD } else { SGR_DIM };
        let mut lines: Vec<String> = Vec::new();
        if self.sql.string().is_empty() {
            // The placeholder, behind the cursor when the box has the keys.
            let mut first = format!("{SGR_DIM}{}{SGR_RESET}", fit(DB_SQL_HINT, edit_w));
            if focused {
                first = format!("{SGR_REV} {SGR_RESET}{SGR_DIM}{}{SGR_RESET}", fit(DB_SQL_HINT, edit_w - 1));
            }
            lines.push(first);
            while (lines.len() as i64) < rows {
                lines.push(" ".repeat(usize::try_from(edit_w).unwrap_or(0)));
            }
        } else {
            for line in self.sql.view(edit_w, rows, focused) {
                lines.push(pad_styled(&db_drop_unsafe(&line), edit_w));
            }
        }
        (self.edit_top, self.edit_rows, self.edit_x, self.edit_w) = (top, lines.len() as i64, 2, edit_w);
        let mut out = Vec::with_capacity(lines.len());
        for (i, line) in lines.iter().enumerate() {
            let mut row = format!("{gutter}│{SGR_RESET}{line}");
            if i == 0 && button_w > 0 {
                row.push_str(&format!(" {}{SGR_UNDER}{RUN}{SGR_RESET}", *SGR_GREEN));
                self.clicks.push(DbClick {
                    y0: top,
                    y1: top,
                    x0: w - run_w + 1,
                    x1: w,
                    act: Rc::new(|v: &mut DbViewer| v.run_query()),
                });
            }
            out.push(row);
        }
        out
    }

    /// rows_and_detail is the grid with the pagination bar under it and, when a row is open, its
    /// detail at the right. Too narrow to split, the detail takes the pane.
    pub fn rows_and_detail(&mut self, w: i64, n: i64, top: i64) -> Vec<String> {
        let mut open = self.detail && self.cursor >= 0 && self.cursor < self.row_count();
        let mut list_w = w;
        if open {
            list_w = 40.max(w * 9 / 20);
            if w - list_w < 30 {
                list_w = 0;
            }
            if list_w == 0 && w < ESC_CLOSE.len() as i64 + 4 {
                // no room for the detail either: the rows stay
                (open, list_w) = (false, w);
            }
        }
        let list = self.grid_column(list_w, n, top);
        if !open {
            return list;
        }
        let mut x = list_w + 1; // the detail's first column on screen
        if list_w > 0 {
            x += 1;
        }
        let detail = self.detail_column(w - x + 1, n, x, top);
        let mut out = Vec::with_capacity(usize::try_from(n).unwrap_or(0));
        for (i, (d, l)) in detail.iter().zip(list.iter()).enumerate() {
            if i as i64 >= n {
                break;
            }
            let left = if list_w > 0 { format!("{l}{}│{SGR_RESET}", *BORDER_STYLE) } else { String::new() };
            out.push(left + d);
        }
        out
    }

    /// grid_column draws the rows w cells wide and n rows tall, its first row on screen row top: the
    /// column names, the rows, and the pagination bar while a table is selected.
    pub fn grid_column(&mut self, w: i64, n: i64, top: i64) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(usize::try_from(n).unwrap_or(0));
        let blank_w = " ".repeat(usize::try_from(w).unwrap_or(0));
        let Some((ncols, nrows)) =
            self.result.as_ref().map(|rs| (rs.columns.len() as i64, rs.rows.len() as i64))
        else {
            while (out.len() as i64) < n {
                out.push(String::new());
            }
            return out;
        };
        if w <= 0 || n <= 0 {
            while (out.len() as i64) < n {
                out.push(String::new());
            }
            return out;
        }
        let paged = self.table_name().is_some() && n >= 3;
        let mut room = n - 1;
        if paged {
            room -= 1;
        }
        // As many whole columns as fit; the grid scrolls sideways until the last one is whole.
        self.max_left = 0.max(ncols - 1.max((w + 1) / (DB_CELL_W + 1)));
        self.left_col = 0.max(self.left_col.min(self.max_left));
        let left_col = self.left_col;
        let header = match self.result.as_ref() {
            Some(rs) => db_cells(left_col, ncols, w, |col, cw| {
                db_cell_text(rs.columns.get(col).map_or("", String::as_str), cw)
            }),
            None => String::new(),
        };
        out.push(on_panel(&format!("{SGR_BOLD}{header}{SGR_RESET}"), w));

        let limit = 0.max(nrows - room);
        self.cursor = clamp_index(self.cursor, nrows);
        if self.scrolled {
        } else if self.cursor < self.top {
            self.top = self.cursor;
        } else if self.cursor >= self.top + room {
            self.top = self.cursor - room + 1;
        }
        self.top = 0.max(self.top.min(limit));
        (self.grid_top, self.grid_rows, self.grid_w) = (top + 1, 0.max(room), w);
        let (first, cursor) = (self.top, self.cursor);
        if let Some(rs) = self.result.as_ref() {
            let mut i = first;
            while i < nrows && (out.len() as i64) < 1 + room {
                let row = db_get(&rs.rows, i).map_or(&[][..], |row| row.as_slice());
                let selected = i == cursor;
                let mut line = db_cells(left_col, ncols, w, |col, cw| match row.get(col) {
                    None => " ".repeat(usize::try_from(cw).unwrap_or(0)),
                    Some(None) if !selected => format!("{SGR_DIM}{}{SGR_RESET}", fit("NULL", cw)),
                    Some(None) => fit("NULL", cw),
                    Some(Some(value)) => db_cell_text(value, cw),
                });
                if selected {
                    line = format!("{SGR_REV}{SGR_BOLD}{line}{SGR_RESET}");
                }
                out.push(line);
                i += 1;
            }
        }
        while (out.len() as i64) < 1 + room {
            out.push(blank_w.clone());
        }
        if paged {
            let y = top + out.len() as i64;
            out.push(self.pagination_bar(w, y));
        }
        while (out.len() as i64) < n {
            out.push(blank_w.clone());
        }
        out.truncate(usize::try_from(n).unwrap_or(0));
        out
    }

    /// pagination_bar is the app's: Prev, the page, Next, and the row count at the right. A button
    /// that has nowhere to go is dim.
    pub fn pagination_bar(&mut self, w: i64, y: i64) -> String {
        let mut b = String::new();
        let mut used: i64 = 0;
        let mut clicks: Vec<DbClick> = Vec::new();
        let mut add = |text: &str, style: &str, act: Option<DbAct>| {
            let tw = cell_width(text);
            if used + 1 + tw > w {
                return;
            }
            b.push_str(&format!(" {style}{text}{SGR_RESET}"));
            if let Some(act) = act {
                clicks.push(DbClick { y0: y, y1: y, x0: used + 2, x1: used + 1 + tw, act });
            }
            used += 1 + tw;
        };
        let prev: DbAct = Rc::new(|v: &mut DbViewer| v.prev_page());
        let next: DbAct = Rc::new(|v: &mut DbViewer| v.next_page());
        // button: a button that has nowhere to go is dim.
        if self.page > 0 {
            add("Prev", SGR_UNDER, Some(prev));
        } else {
            add("Prev", SGR_DIM, None);
        }
        add(&format!("page {}", self.page + 1), SGR_DIM, None);
        if self.has_next_page() {
            add("Next", SGR_UNDER, Some(next));
        } else {
            add("Next", SGR_DIM, None);
        }
        self.clicks.extend(clicks);
        let count = format!("{} rows", self.row_count());
        let room = w - used - cell_width(&count) - 1;
        if room >= 2 {
            return format!(
                "{b}{}{SGR_DIM}{count}{SGR_RESET} ",
                " ".repeat(usize::try_from(room).unwrap_or(0))
            );
        }
        b + &" ".repeat(usize::try_from(w - used).unwrap_or(0))
    }

    /// detail_lines is the open row for the open tab, w cells wide: each column's name over its
    /// value, or the row as JSON, a line of it to a value. No value is laid out over more than
    /// CLOUD_DETAIL_LINES lines, so a huge cell costs what a long one does; what is copied is
    /// whole.
    pub fn detail_lines(&mut self, w: i64) -> (Vec<String>, Vec<DetailLine<DbAct>>) {
        let c = &self.cache;
        if let Some(lines) = &c.lines
            && c.results == self.results
            && c.row == self.cursor
            && c.tab == self.tab
            && c.w == w
        {
            return (lines.clone(), c.meta.clone());
        }
        let mut lines: Vec<String> = Vec::new();
        let mut meta: Vec<DetailLine<DbAct>> = Vec::new();
        if let Some(rs) = self.result.as_ref()
            && let Some(row) = db_get(&rs.rows, self.cursor)
        {
            if self.tab == DB_TAB_JSON {
                let most = CLOUD_DETAIL_LINES * (rs.columns.len() as i64 + 2);
                for line in db_row_json(&rs.columns, row).split('\n') {
                    if lines.len() as i64 >= most {
                        break;
                    }
                    db_wrapped(&mut lines, &mut meta, line, 0, w);
                }
            } else {
                for (i, (column, value)) in rs.columns.iter().zip(row.iter()).enumerate() {
                    db_add(
                        &mut lines,
                        &mut meta,
                        format!("{SGR_DIM}{}{SGR_RESET}", clip(&sanitize(column), w)),
                        Rc::from(""),
                        false,
                        0,
                    );
                    match value {
                        None => db_add(
                            &mut lines,
                            &mut meta,
                            format!("{SGR_DIM}NULL{SGR_RESET}"),
                            Rc::from("NULL"),
                            false,
                            0,
                        ),
                        Some(value) => db_wrapped(&mut lines, &mut meta, value, i as i64 + 1, w),
                    }
                    db_add(&mut lines, &mut meta, String::new(), Rc::from(""), false, 0);
                }
            }
        }
        self.cache = DbDetailCache {
            results: self.results,
            row: self.cursor,
            tab: self.tab,
            w,
            lines: Some(lines.clone()),
            meta: meta.clone(),
        };
        (lines, meta)
    }

    /// detail_column draws the row detail w cells wide and n rows tall, its first cell at screen
    /// column x and row top: the close button, the tabs and Copy JSON, then the open tab's content.
    pub fn detail_column(&mut self, w: i64, n: i64, x: i64, top: i64) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(usize::try_from(n).unwrap_or(0));
        let d = &mut self.detail_content;
        (d.detail_meta, d.detail_drawn, d.detail_text) = (Vec::new(), Vec::new(), Vec::new());
        let esc_w = ESC_CLOSE.len() as i64;
        if w < esc_w + 4 || n < 1 {
            while (out.len() as i64) < n {
                out.push(String::new());
            }
            return out;
        }
        (self.detail_x0, self.detail_y0, self.detail_content.detail_x) = (x, top, x + 1);
        let title = self.table_name().map(|name| sanitize(&name)).unwrap_or_default();
        let title_w = w - esc_w - 2;
        self.clicks.push(DbClick {
            y0: top,
            y1: top,
            x0: x + 1 + title_w,
            x1: x + title_w + esc_w,
            act: Rc::new(|v: &mut DbViewer| v.detail = false),
        });
        out.push(format!(" {SGR_BOLD}{}{SGR_RESET}{} ", fit(&title, title_w), close_button(ESC_CLOSE)));

        // The tabs at the left of the second row and Copy JSON at its right.
        let copy_label = format!(" {DB_COPY_JSON} ");
        let copy_label_w = copy_label.len() as i64;
        let copy_w = if w >= copy_label_w + 2 { copy_label_w + 1 } else { 0 };
        let mut tabs = String::from(" ");
        let mut used: i64 = 1;
        for (i, name) in DB_TABS.iter().enumerate() {
            let name_w = name.len() as i64;
            if used + name_w + 3 > w - copy_w {
                break;
            }
            let style = if i as i64 == self.tab { format!("{SGR_BOLD}{SGR_REV}") } else { String::new() };
            tabs.push_str(&format!("{style} {name} {SGR_RESET} "));
            if n < 2 {
                continue;
            }
            self.clicks.push(DbClick {
                y0: top + 1,
                y1: top + 1,
                x0: x + used,
                x1: x + used + name_w + 1,
                act: Rc::new(move |v: &mut DbViewer| v.set_tab(i as i64)),
            });
            used += name_w + 3;
        }
        let mut second = tabs + &" ".repeat(usize::try_from(w - used - copy_w).unwrap_or(0));
        if copy_w > 0 {
            second.push_str(&close_button(&copy_label));
            second.push(' ');
            if n >= 2 {
                self.clicks.push(DbClick {
                    y0: top + 1,
                    y1: top + 1,
                    x0: x + w - copy_w,
                    x1: x + w - 2,
                    act: Rc::new(|v: &mut DbViewer| v.copy_row()),
                });
            }
        }
        out.push(second);
        out.push(" ".repeat(usize::try_from(w).unwrap_or(0)));
        out.truncate(usize::try_from(n).unwrap_or(0));

        self.detail_content.detail_first = top + out.len() as i64;
        let (lines, meta) = self.detail_lines(w - 2);
        let room = n - out.len() as i64;
        out.extend(self.detail_content.detail_rows(lines, meta, w, room));
        while (out.len() as i64) < n {
            out.push(" ".repeat(usize::try_from(w).unwrap_or(0)));
        }
        out
    }

    /// status_bar is the other viewers': the device at the right, with Help beside it.
    pub fn status_bar(&mut self, cols: i64, rows: i64) -> String {
        let name = clip(&sanitize(&self.device.display_model()), cols);
        const HELP: &str = "Help";
        const GAP: i64 = 3;
        let help_w = HELP.len() as i64;
        let mut button = String::new();
        if cols - cell_width(&name) - help_w - GAP >= 1 {
            button = format!("{SGR_UNDER}{HELP}{SGR_RESET}{}", " ".repeat(GAP as usize));
            let x0 = cols - cell_width(&name) - GAP - help_w + 1;
            self.clicks.push(DbClick {
                y0: rows,
                y1: rows,
                x0,
                x1: x0 + help_w - 1,
                act: Rc::new(|v: &mut DbViewer| v.focus = DbFocus::DbHelp),
            });
        }
        let pad = " "
            .repeat(usize::try_from(cols - cell_width(&name) - cell_width(&strip_sgr(&button))).unwrap_or(0));
        format!("{pad}{button}{SGR_DIM}{name}{SGR_RESET}")
    }
}

// Rust-only helpers.

/// db_get is the item at a Go int index, None when it is out of range.
fn db_get<T>(items: &[T], i: i64) -> Option<&T> {
    usize::try_from(i).ok().and_then(|i| items.get(i))
}

/// db_picker is the toolbar's picker closure: it adds a titled control and returns the column
/// its menu opens at, 0 when it doesn't fit.
fn db_picker(b: &mut BarBuilder<DbAct>, cols: i64, title: &str, selection: &str, act: DbAct) -> i64 {
    let label = format!("{} ▼", clip(selection, 28));
    let title_w = title.len() as i64;
    if b.used + b.used.min(1) + title_w + 1 + b.chip_width(&label) > cols {
        return 0;
    }
    let blank = " ".repeat(title.len());
    b.add(title_w, &blank, &format!("{SGR_DIM}{title}{SGR_RESET}"), &blank, None);
    b.chip(&label, "", act);
    b.used - b.chip_width(&label) + 1
}

/// db_cells is grid_column's cells closure: it lays one row out, and text gives a column's cell,
/// already styled, for its width.
fn db_cells(left_col: i64, ncols: i64, w: i64, text: impl Fn(usize, i64) -> String) -> String {
    let mut b = String::new();
    let mut used: i64 = 0;
    let mut col = left_col;
    while col < ncols && used < w {
        let cw = DB_CELL_W.min(w - used);
        b.push_str(&text(usize::try_from(col).unwrap_or(0), cw));
        used += cw;
        if used < w {
            b.push(' ');
            used += 1;
        }
        col += 1;
    }
    b + &" ".repeat(usize::try_from(w - used).unwrap_or(0))
}

/// db_add is detail_lines' add closure.
fn db_add(
    lines: &mut Vec<String>,
    meta: &mut Vec<DetailLine<DbAct>>,
    line: String,
    value: Rc<str>,
    cont: bool,
    group: i64,
) {
    lines.push(line);
    meta.push(DetailLine { value, cont, group, ..Default::default() });
}

/// db_wrapped is detail_lines' wrapped closure: it adds a value over the lines it needs, up to
/// the cap. Its line breaks stay line breaks; with group, the lines are one value to a double
/// click.
fn db_wrapped(lines: &mut Vec<String>, meta: &mut Vec<DetailLine<DbAct>>, value: &str, group: i64, w: i64) {
    let shared: Rc<str> = Rc::from(value);
    let mut n = 0;
    for para in db_head(value, CLOUD_DETAIL_LINES * (w + 1)).split('\n') {
        for (i, part) in wrap_cells(para, w).into_iter().enumerate() {
            if n == CLOUD_DETAIL_LINES {
                return;
            }
            db_add(lines, meta, part, Rc::clone(&shared), i > 0, group);
            n += 1;
        }
    }
}
