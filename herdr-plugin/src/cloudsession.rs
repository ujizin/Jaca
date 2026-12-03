//! Port of cloudsession.go: one Cloud Logging session (the app's CloudLogSessionView) as a pane
//! screen. The stream runs in jacad; the viewer is its view.

#![allow(clippy::type_complexity)]

use std::cell::RefCell;
use std::cmp::{max, min};
use std::collections::{HashMap, VecDeque};
use std::ops::{Deref, DerefMut};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::*;

/// CloudAct is what a click or a menu item of the session viewer does (Go's `func()` that
/// captured the viewer): it gets the viewer to act on. Call it by cloning it out first:
/// `let act = item.act.clone(); act(self);`.
pub type CloudAct = Rc<dyn Fn(&mut CloudViewer)>;

/// CloudColAct is a CloudAct that also gets the clicked column (Go's `func(col int)` of a
/// boxHit). Where Go wraps a `func()`, the column is ignored.
pub type CloudColAct = Rc<dyn Fn(&mut CloudViewer, i64)>;

/// CloudSqlDone takes a SQL query's result on the loop, with the viewer (Go's
/// `done func(dbResultSet, error)`, always the viewer's finish_sql).
pub type CloudSqlDone = Box<dyn FnOnce(&mut CloudViewer, DbResultSet, Option<AnyError>)>;

/// OPEN_LOG_NAME_SHEET makes the log-names sheet (the app's LogNameSheet, shared with the home)
/// for a project. A seam so tests can leave it out (a function returning None is Go's nil).
/// It gets the pane and the viewer's Weak (to build the sheet's live calls), the project, and
/// `done`, which closes the sheet.
pub static OPEN_LOG_NAME_SHEET: Seam<
    dyn Fn(
            &Pane,
            &Weak<RefCell<CloudViewer>>,
            CloudProject,
            CloudAct,
        ) -> Option<Box<dyn CloudSheet<CloudViewer>>>
        + Send
        + Sync,
> = Seam::new(|| Arc::new(open_log_name_sheet_default));

/// open_log_name_sheet calls the OPEN_LOG_NAME_SHEET seam.
pub fn open_log_name_sheet(
    p: &Pane,
    me: &Weak<RefCell<CloudViewer>>,
    project: CloudProject,
    done: CloudAct,
) -> Option<Box<dyn CloudSheet<CloudViewer>>> {
    (OPEN_LOG_NAME_SHEET.get())(p, me, project, done)
}

/// open_log_name_sheet_default is new_log_name_sheet(p, project, done) over the viewer's live
/// calls.
fn open_log_name_sheet_default(
    p: &Pane,
    me: &Weak<RefCell<CloudViewer>>,
    project: CloudProject,
    done: CloudAct,
) -> Option<Box<dyn CloudSheet<CloudViewer>>> {
    Some(Box::new(new_log_name_sheet_with(new_cloud_calls(p, me.clone()), project, done)))
}

/// LAUNCH_CLOUD_FORK opens a session forked from this one. A seam so tests don't open a tab.
/// Its arguments are launch_cloud_session's: the pane, the spec, back, fail and opened.
pub static LAUNCH_CLOUD_FORK: Seam<
    dyn Fn(&Pane, CloudSessionSpec, Option<Back>, Rc<dyn Fn(AnyError)>, Option<Rc<dyn Fn()>>) + Send + Sync,
> = Seam::new(|| Arc::new(launch_cloud_fork_default));

/// launch_cloud_fork calls the LAUNCH_CLOUD_FORK seam.
pub fn launch_cloud_fork(
    p: &Pane,
    spec: CloudSessionSpec,
    back: Option<Back>,
    fail: Rc<dyn Fn(AnyError)>,
    opened: Option<Rc<dyn Fn()>>,
) {
    (LAUNCH_CLOUD_FORK.get())(p, spec, back, fail, opened)
}

/// launch_cloud_fork_default is launch_cloud_session.
fn launch_cloud_fork_default(
    p: &Pane,
    spec: CloudSessionSpec,
    back: Option<Back>,
    fail: Rc<dyn Fn(AnyError)>,
    opened: Option<Rc<dyn Fn()>>,
) {
    launch_cloud_session(p, spec, back, fail, opened)
}

/// OPEN_URL opens a URL in the default browser. A seam so tests don't.
pub static OPEN_URL: Seam<dyn Fn(&str) -> Res<()> + Send + Sync> = Seam::new(|| Arc::new(open_url_default));

/// open_url calls the OPEN_URL seam.
pub fn open_url(url: &str) -> Res<()> {
    (OPEN_URL.get())(url)
}

/// open_url_default runs `open url` with the standard streams on /dev/null, as Go's exec.Command does.
fn open_url_default(url: &str) -> Res<()> {
    std::process::Command::new("open")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(AnyError::from)
        .and_then(|status| if status.success() { Ok(()) } else { Err(exit_status_text(&status).into()) })
}

/// CloudMode is what drives the list: the live logs, or a SQL query's result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloudMode {
    #[default]
    CloudModeLogs,
    CloudModeSql,
}

/// What the keys act on in the session viewer, when no popup is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloudFocus {
    /// the log list
    #[default]
    CloudList,
    /// the search field
    CloudSearch,
    /// the query builder bar
    CloudBar,
    /// the detail panel
    CloudDetail,
    /// the SQL editor bar
    CloudSqlBar,
}

/// CLOUD_CALL_TIMEOUT bounds a session call. gcloud is slow, and a call queued behind another
/// waits for it.
pub const CLOUD_CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// CLOUD_MAX_ENTRY_ROWS is LogTextLines.maxPerEntry: the most display rows one entry takes.
pub const CLOUD_MAX_ENTRY_ROWS: i64 = 200;
/// CLOUD_OLDER_ZONE is how close to the top, in rows, a scroll asks for older logs.
pub const CLOUD_OLDER_ZONE: i64 = 4;

/// CloudCommands runs the session's calls one at a time, in the order they were asked for, off
/// the pane's loop: a restart is stop, resetScrollback, start, and the daemon must get them in
/// that order. Shared with its worker thread as `Arc<CloudCommands>`.
#[derive(Default)]
pub struct CloudCommands {
    /// mu guards the queue and whether a worker is running (Go's mu, queue and running).
    pub mu: Mutex<(VecDeque<Box<dyn FnOnce() + Send>>, bool)>,
    /// stopped is set when the viewer leaves: calls still queued are dropped.
    pub stopped: AtomicBool,
}

impl CloudCommands {
    pub fn enqueue(self: &Arc<Self>, f: impl FnOnce() + Send + 'static) {
        let mut g = lock(&self.mu);
        g.0.push_back(Box::new(f));
        if !g.1 {
            g.1 = true;
            let q = Arc::clone(self);
            thread::spawn(move || q.run());
        }
    }

    pub fn run(&self) {
        loop {
            let f = {
                let mut g = lock(&self.mu);
                match g.0.pop_front() {
                    Some(f) => f,
                    None => {
                        g.1 = false;
                        return;
                    }
                }
            };
            f();
        }
    }
}

/// CloudHit is a clickable span of the toolbar: rows y0..y1 and columns x0..x1 (1-based).
#[derive(Clone)]
pub struct CloudHit {
    pub y0: i64,
    pub y1: i64,
    pub x0: i64,
    pub x1: i64,
    pub act: CloudAct,
}

/// CloudViewer is one Cloud Logging session (the app's CloudLogSessionView): the toolbar, the
/// query builder bar, in SQL mode the SQL editor bar, the log list with the detail panel beside
/// it, and the status bar. The stream runs in jacad; this is its view.
pub struct CloudViewer {
    /// "Copied"
    pub snack: Snackbar,

    /// me is the viewer itself, for results that land later.
    pub me: Weak<RefCell<CloudViewer>>,
    pub p: Pane,
    /// returns to the home when the session runs in its pane; None in a tab
    pub back: Option<Back>,
    /// the pane moved on; results that land now are dropped
    pub left: bool,

    /// call asks jacad for something without waiting: results come back through finish_open,
    /// finish_resync, set_cloud_state and fail. Tests replace it to record what was asked. The
    /// params are a JSON object, or Null for none (Go's nil map).
    pub call: Rc<dyn Fn(&mut CloudViewer, &str, Value)>,
    pub commands: Option<Arc<CloudCommands>>,
    pub now: Rc<dyn Fn() -> GoTime>,

    /// the session's id in jacad, an uppercase UUID
    pub id: String,
    /// the tab's name, "" for the project's title
    pub name: String,
    /// cfg is what the session streams. Query, TimeRange and RawFilter are edited in place and
    /// reach gcloud on apply or on the next start; LogName follows the project's selected one.
    pub cfg: CloudStreamConfig,
    /// a raw filter replaces the query (the app's rawFilter != nil), even when empty
    pub raw_mode: bool,
    pub mode: CloudMode,

    pub project: CloudProject,
    pub have_project: bool,
    pub templates: Vec<CloudQueryTemplate>,

    /// the first subscribe is in flight
    pub connecting: bool,
    /// the first open failed: Start asks for it again
    pub open_failed: bool,
    /// cloud.sessions.open was asked for: the session is this pane's to close
    pub open_sent: bool,
    pub opened: bool,
    /// what the user last asked for; the stream state follows it
    pub wants_running: bool,
    /// start and stop calls not answered yet
    pub busy: i64,
    pub stream: CloudStreamState,
    /// a state event arrived
    pub got_stream: bool,
    /// why the last call failed, as jacad reported it
    pub err: String,
    /// where the last export went
    pub saved: String,

    pub feed: CloudFeed,
    /// the entries the search keeps, oldest first
    pub visible: Vec<Rc<CloudEntry>>,
    /// the display rows each of them takes
    pub lines: Vec<i64>,
    pub total_rows: i64,
    /// entries received since the last clear
    pub total: i64,
    /// the feed's dropped count the visible entries were last built for
    pub trim_seen: i64,
    pub follow: bool,
    /// display rows scrolled up from the tail
    pub offset: i64,
    pub search: TextInput,

    // The oldest loaded seq when older logs were last asked for. Until it changes, asking again
    // would fetch the same page.
    pub older_asked: bool,
    pub older_asked_seq: u64,
    pub older_asked_at: GoTime,

    /// what the last call confirmed ("Saved SQL template")
    pub flashed: String,
    /// as last drawn: the notice gave its row to the SQL bar
    pub notice_hidden: bool,

    pub sel: Selection,
    /// the list as last drawn: the screen row of its first row,
    pub list_top: i64,
    /// its width (0 when the detail panel takes the pane),
    pub list_w: i64,
    /// its height,
    pub list_rows: i64,
    /// and the entry on each row
    pub row_seq: Vec<u64>,

    pub focus: CloudFocus,
    pub help: bool,
    pub menu: Option<PopupMenu<CloudAct>>,
    pub editor: Option<FormatEditor>,
    pub sheet: Option<Box<dyn CloudSheet<CloudViewer>>>,
    /// Rust-only: set by close_sheet, so with_sheet doesn't put back a sheet that closed itself
    /// while it was taken out to run.
    sheet_closed: bool,

    // The toolbar as last drawn.
    pub hits: Vec<CloudHit>,
    /// where a menu opened by key appears: x, y
    pub anchors: HashMap<String, [i64; 2]>,
    /// the status message fit in the toolbar
    pub status_in_bar: bool,
    pub bar_rows: i64,
    pub help_x0: i64,
    pub help_x1: i64,
    /// the empty list's Choose a log name button: its screen row (0 when hidden)
    pub choose_row: i64,
    pub choose_x0: i64,
    pub choose_x1: i64,

    // The query builder bar (cloudsession_bar.rs).
    pub show_bar: bool,
    pub show_query: bool,
    pub bar_stop: CloudStop,
    /// a condition's value field, by condition id
    pub inputs: HashMap<String, TextInput>,
    pub raw: TextArea,
    /// the bar as last drawn: its first screen row (0 when hidden),
    pub bar_top: i64,
    pub bar_hits: Vec<BoxHit<CloudColAct>>,
    /// the raw filter's first line in the bar (-1 when not showing),
    pub raw_first: i64,
    pub raw_height: i64,

    // The detail panel (cloudsession_detail.rs).
    pub detail_on: bool,
    pub detail: CloudEntry,
    pub detail_row: i64,
    pub detail_top: i64,
    /// the panel scrolls to keep the selected row in view
    pub detail_keep: bool,
    pub show_message: bool,
    pub show_raw: bool,
    /// the panel as last drawn: its first screen column (0 when hidden),
    pub detail_x0: i64,
    pub detail_w: i64,
    /// the screen row of its first content line,
    pub detail_first: i64,
    pub detail_room: i64,
    pub detail_rows: Vec<CloudDetailRow>,
    pub detail_hits: Vec<BoxHit<CloudColAct>>,
    pub close_x0: i64,
    pub close_x1: i64,
    pub copy_x0: i64,
    pub copy_x1: i64,

    /// SQL mode (cloudsession_sql.rs). query runs a statement over the captured entries without
    /// waiting and hands the result to done on the loop. Tests replace it; None asks nothing.
    pub query: Option<Rc<dyn Fn(&mut CloudViewer, &str, CloudSqlDone)>>,
    pub sql_templates: Vec<CloudSqlTemplate>,
    pub sql: CloudSql,
}

/// new_cloud_session is the viewer for one session, connected to jacad: it subscribes, opens the
/// session (started when the spec says so) and streams it until the screen is left.
pub fn new_cloud_session(p: &Pane, spec: CloudSessionSpec, back: Option<Back>) -> Rc<RefCell<CloudViewer>> {
    let v = new_cloud_viewer(p, spec, back);
    if let Ok(mut vm) = v.try_borrow_mut() {
        vm.commands = Some(Arc::new(CloudCommands::default()));
        vm.call = Rc::new(|v: &mut CloudViewer, method: &str, params: Value| v.send(method, params));
        vm.query =
            Some(Rc::new(|v: &mut CloudViewer, sql: &str, done: CloudSqlDone| v.send_query(sql, done)));
        vm.connect();
    }
    v
}

/// new_cloud_viewer is the viewer with nothing asked of jacad yet. Its call records nothing and
/// its query is None.
pub fn new_cloud_viewer(p: &Pane, spec: CloudSessionSpec, back: Option<Back>) -> Rc<RefCell<CloudViewer>> {
    let mut cfg = spec.config;
    cfg.time_range = cfg.time_range.normalized();
    let p = p.clone();
    new_screen(move |me| {
        let mut raw = TextArea::default();
        raw.set(&cfg.raw_filter);
        CloudViewer {
            snack: Snackbar::default(),
            me,
            p,
            back,
            left: false,
            call: Rc::new(|_: &mut CloudViewer, _: &str, _: Value| {}),
            commands: None,
            now: Rc::new(go_now),
            id: new_uuid(),
            name: spec.name,
            raw_mode: !cfg.raw_filter.is_empty(),
            cfg,
            mode: CloudMode::CloudModeLogs,
            project: CloudProject::default(),
            have_project: false,
            templates: Vec::new(),
            connecting: false,
            open_failed: false,
            open_sent: false,
            opened: false,
            wants_running: spec.auto_start,
            busy: 0,
            stream: CloudStreamState::default(),
            got_stream: false,
            err: String::new(),
            saved: String::new(),
            feed: new_cloud_feed(0),
            visible: Vec::new(),
            lines: Vec::new(),
            total_rows: 0,
            total: 0,
            trim_seen: 0,
            follow: true,
            offset: 0,
            search: TextInput::default(),
            older_asked: false,
            older_asked_seq: 0,
            older_asked_at: go_zero_time(),
            flashed: String::new(),
            notice_hidden: false,
            sel: Selection::default(),
            list_top: 0,
            list_w: 0,
            list_rows: 0,
            row_seq: Vec::new(),
            focus: CloudFocus::CloudList,
            help: false,
            menu: None,
            editor: None,
            sheet: None,
            sheet_closed: false,
            hits: Vec::new(),
            anchors: HashMap::new(),
            status_in_bar: false,
            bar_rows: 0,
            help_x0: 0,
            help_x1: 0,
            choose_row: 0,
            choose_x0: 0,
            choose_x1: 0,
            show_bar: false,
            show_query: false,
            bar_stop: CloudStop::default(),
            inputs: HashMap::new(),
            raw,
            bar_top: 0,
            bar_hits: Vec::new(),
            raw_first: -1,
            raw_height: 0,
            detail_on: false,
            detail: CloudEntry::default(),
            detail_row: 0,
            detail_top: 0,
            detail_keep: false,
            show_message: false,
            show_raw: false,
            detail_x0: 0,
            detail_w: 0,
            detail_first: 0,
            detail_room: 0,
            detail_rows: Vec::new(),
            detail_hits: Vec::new(),
            close_x0: 0,
            close_x1: 0,
            copy_x0: 0,
            copy_x1: 0,
            query: None,
            sql_templates: Vec::new(),
            sql: CloudSql::default(),
        }
    })
}

/// close_remote_on is close_remote for a thread off the loop (Go's `go v.closeRemote()` and the
/// command queue's worker), with what it needs copied out of the viewer.
fn close_remote_on(c: &Client, topics: &[String], id: &str) {
    // cloud.state stays subscribed: subscriptions are per connection, and the home shares it.
    let _ = c.call_timeout::<Ignore>("events.unsubscribe", json!({ "topics": topics }), TEARDOWN_TIMEOUT);
    let _ = c.call_timeout::<Ignore>("cloud.sessions.close", json!({ "id": id }), TEARDOWN_TIMEOUT);
}

/// cact coerces a closure to a CloudAct.
fn cact(f: impl Fn(&mut CloudViewer) + 'static) -> CloudAct {
    Rc::new(f)
}

/// cloud_json is a value as JSON for a call's params (Go marshals the params map in send). A
/// value that can't be encoded goes as null.
fn cloud_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// CloudReply is what a queued call brought back, delivered to the viewer on the loop (the
/// closures Go's send posted).
enum CloudReply {
    Open(Res<CloudSessionInfo>),
    Save(String, Res<bool>),
    Range(Res<Vec<CloudEntry>>),
    State(CloudState),
    Call(String, Option<AnyError>),
}

impl CloudReply {
    fn deliver(self, v: &mut CloudViewer) {
        match self {
            CloudReply::Open(Ok(info)) => v.finish_open(info, None),
            CloudReply::Open(Err(err)) => v.finish_open(CloudSessionInfo::default(), Some(err)),
            CloudReply::Save(method, Ok(saved)) => v.finish_save(&method, saved, None),
            CloudReply::Save(method, Err(err)) => v.finish_save(&method, false, Some(err)),
            CloudReply::Range(Ok(got)) => v.finish_resync(got, None),
            CloudReply::Range(Err(err)) => v.finish_resync(Vec::new(), Some(err)),
            CloudReply::State(st) => v.set_cloud_state(st),
            CloudReply::Call(method, err) => v.finish_call(&method, err),
        }
    }
}

impl CloudViewer {
    /// open_params are cloud.sessions.open's params.
    fn open_params(&self, auto_start: bool) -> Value {
        json!({ "id": self.id, "config": cloud_json(&self.cfg), "autoStart": auto_start })
    }
}

// MARK: the session in jacad

impl CloudViewer {
    pub fn topics(&self) -> Vec<String> {
        let (entries, older, state) = cloud_topics(&self.id);
        vec![entries, older, state]
    }

    /// connect subscribes first, so nothing published by the open is missed, and reads the
    /// project (its selected log name goes into the config the session opens with). begin
    /// takes the result.
    pub fn connect(&mut self) {
        if self.connecting || self.open_sent {
            return;
        }
        self.connecting = true;
        self.err.clear();
        let c = self.p.client();
        let mut topics = self.topics();
        topics.push(CLOUD_STATE_TOPIC.to_string());
        let me = self.me.clone();
        self.p.go(
            move || {
                let names: Vec<&str> = topics.iter().map(String::as_str).collect();
                let err = c.subscribe(&names).err();
                let mut st = CloudState::default();
                let mut have = false;
                if err.is_none()
                    && let Ok(got) = c.call_timeout::<CloudState>("cloud.state", (), SYNC_TIMEOUT)
                {
                    st = got;
                    have = true;
                }
                (st, have, err)
            },
            move |(st, have, err)| {
                with_mut(&me, |v| v.begin(st, have, err));
            },
        );
    }

    /// begin opens the session once the pane is subscribed.
    pub fn begin(&mut self, st: CloudState, have: bool, err: Option<AnyError>) {
        self.connecting = false;
        if self.left {
            return;
        }
        if let Some(err) = err {
            self.wants_running = false; // nothing was opened: Start tries again
            self.fail(err);
            return;
        }
        if have {
            self.set_cloud_state(st);
        }
        self.open_sent = true;
        // The id is this pane's own, so a signal can close the session even while the open is
        // in flight.
        self.p.set_live("cloud.sessions.close", &self.id);
        let params = self.open_params(self.wants_running);
        let call = self.call.clone();
        call(self, "cloud.sessions.open", params);
    }

    /// send is call for a live pane: the call joins the queue, and what it returns is posted
    /// back to the loop. The params are encoded here, on the loop, since the config they hold
    /// keeps changing.
    pub fn send(&mut self, method: &str, params: Value) {
        // Go encodes the params here; a Value is already encoded, and Null is Go's nil map.
        let Some(q) = self.commands.clone() else { return };
        let c = self.p.client();
        let me = self.me.clone();
        let method = method.to_string();
        let topics = self.topics();
        let id = self.id.clone();
        // The queue worker posts the reply to the loop, as Go's p.post did. No thread waits for
        // a queued call; a call dropped unanswered drops its job.
        let tx = self.p.later(move |reply: CloudReply| {
            with_mut(&me, |v| reply.deliver(v));
        });
        let posted = tx.is_some();
        let worker = Arc::clone(&q);
        q.enqueue(move || {
            if worker.stopped.load(Ordering::SeqCst) {
                return;
            }
            let args = params;
            let reply = match method.as_str() {
                "cloud.sessions.open" => {
                    let r = c.call_timeout::<CloudSessionInfo>(&method, &args, CLOUD_CALL_TIMEOUT);
                    // A session opened after the viewer left, or for a pane that quit, has
                    // nobody to close it.
                    if worker.stopped.load(Ordering::SeqCst) || !posted {
                        close_remote_on(&c, &topics, &id);
                        return;
                    }
                    CloudReply::Open(r)
                }
                "cloud.saveQueryTemplate" | "cloud.saveSqlTemplate" => {
                    let r = c.call_timeout::<bool>(&method, &args, CLOUD_CALL_TIMEOUT);
                    CloudReply::Save(method.clone(), r)
                }
                "cloud.sessions.range" => {
                    CloudReply::Range(c.call_timeout::<Vec<CloudEntry>>(&method, &args, CLOUD_CALL_TIMEOUT))
                }
                "cloud.state" => match c.call_timeout::<CloudState>(&method, &args, SYNC_TIMEOUT) {
                    Ok(st) => CloudReply::State(st),
                    Err(_) => return,
                },
                _ => {
                    let err = c.call_timeout::<Ignore>(&method, &args, CLOUD_CALL_TIMEOUT).err();
                    CloudReply::Call(method.clone(), err)
                }
            };
            if let Some(tx) = tx {
                tx.send(reply);
            }
        });
    }

    /// finish_call takes the reply of a call that returns nothing.
    pub fn finish_call(&mut self, method: &str, err: Option<AnyError>) {
        if method == "cloud.sessions.start" || method == "cloud.sessions.stop" {
            self.busy = max(0, self.busy - 1);
            if self.busy == 0 {
                // The state event may have come before this reply, when it was still ignored.
                self.wants_running = self.stream.is_running;
            }
        }
        if let Some(err) = err
            && !self.left
        {
            self.fail(err);
        }
    }

    /// finish_save confirms a saved template as the app does. jacad answers false for a name it
    /// would not save, and the app says nothing then either.
    pub fn finish_save(&mut self, method: &str, saved: bool, err: Option<AnyError>) {
        if self.left {
        } else if let Some(err) = err {
            self.fail(err);
        } else if !saved {
        } else if method == "cloud.saveSqlTemplate" {
            self.flashed = "Saved SQL template".to_string();
        } else {
            self.flashed = "Saved query template".to_string();
        }
    }

    pub fn fail(&mut self, err: AnyError) {
        self.err = err.to_string();
    }

    /// finish_open takes cloud.sessions.open's result: the first open, or the one made again to
    /// read a stream state that was dropped.
    pub fn finish_open(&mut self, info: CloudSessionInfo, err: Option<AnyError>) {
        if self.left {
            if err.is_none() {
                // the call may have recreated a session closed meanwhile
                let (c, topics, id) = (self.p.client(), self.topics(), self.id.clone());
                thread::spawn(move || close_remote_on(&c, &topics, &id));
            }
            return;
        }
        if let Some(err) = err {
            if !self.opened {
                // The next Start opens it again. jacad may have made the session all the same (a
                // reply that timed out): then its state events say whether it runs.
                self.wants_running = self.stream.is_running;
                self.open_failed = true;
            }
            self.fail(err);
            return;
        }
        let first = !self.opened;
        self.opened = true;
        self.open_failed = false;
        if self.feed.opened(info.existed) {
            // jacad restarted and made the session again: its seqs start over.
            self.reset_view();
        }
        if info.existed && self.busy == 0 {
            self.wants_running = info.state.is_running;
        }
        // A state event that already arrived is newer than the first open's reply.
        if !first || !self.got_stream {
            self.set_stream(info.state);
        }
        self.resync();
    }

    /// resync fetches what the daemon's replay holds after the newest entry received. Live
    /// batches wait in the feed until finish_resync.
    pub fn resync(&mut self) {
        let (after, has) = self.feed.begin_resync();
        let mut params = serde_json::Map::new();
        params.insert("id".to_string(), Value::from(self.id.clone()));
        if has {
            params.insert("afterSeq".to_string(), Value::from(after));
        }
        let call = self.call.clone();
        call(self, "cloud.sessions.range", Value::Object(params));
    }

    pub fn finish_resync(&mut self, got: Vec<CloudEntry>, err: Option<AnyError>) {
        let mut got = got;
        if let Some(err) = err {
            got = Vec::new();
            if !self.left {
                self.fail(err);
            }
        }
        let added = self.feed.finish_resync(got);
        self.appended(added);
    }

    /// close_remote unsubscribes the session's topics and closes it in jacad, waiting for both.
    pub fn close_remote(&self) {
        close_remote_on(&self.p.client(), &self.topics(), &self.id);
    }

    /// set_stream mirrors the stream state. The run state the user asked for follows it, unless
    /// a start or stop of this pane's own is still on its way.
    pub fn set_stream(&mut self, st: CloudStreamState) {
        if self.busy == 0 {
            self.wants_running = st.is_running;
        }
        self.stream = st;
    }

    /// set_cloud_state takes the project and the templates. The log name is the project's,
    /// shared by its sessions: when it changes a running session is re-targeted.
    pub fn set_cloud_state(&mut self, st: CloudState) {
        self.templates = st.query_templates.clone();
        self.sql_templates = st.sql_templates.clone();
        let Some(project) = st.project(&self.cfg.project_id) else { return };
        self.project = project.clone();
        self.have_project = true;
        if let Some(sheet) =
            self.sheet.as_mut().and_then(|s| s.as_any_mut().downcast_mut::<LogNameSheet<CloudViewer>>())
        {
            sheet.set_project(project.clone()); // the open sheet lists the names as they arrive
        }
        if project.selected_log_name != self.cfg.log_name {
            self.cfg.log_name = project.selected_log_name;
            self.apply();
        }
    }

    /// active is whether the session is streaming as far as this pane knows. The daemon keeps
    /// isRunning set after a finite fetch ended or the poll failed, so such a session reads as
    /// running too, and is stopped before it starts again.
    pub fn active(&self) -> bool {
        self.wants_running || self.stream.is_running
    }

    pub fn session_params(&self) -> Value {
        json!({ "id": self.id })
    }

    pub fn start(&mut self) {
        self.wants_running = true;
        if !self.open_sent {
            self.connect(); // the open starts it
            return;
        }
        if self.open_failed {
            // The first open failed: it is asked again, ahead of the start. jacad may have made
            // the session all the same, and opening one that exists doesn't start it.
            self.open_failed = false;
            let params = self.open_params(true);
            let call = self.call.clone();
            call(self, "cloud.sessions.open", params);
        }
        self.busy += 1;
        let params = json!({ "id": self.id, "config": cloud_json(&self.cfg) });
        let call = self.call.clone();
        call(self, "cloud.sessions.start", params);
    }

    pub fn stop(&mut self) {
        self.wants_running = false;
        if !self.open_sent {
            return;
        }
        self.busy += 1;
        let params = self.session_params();
        let call = self.call.clone();
        call(self, "cloud.sessions.stop", params);
    }

    pub fn toggle(&mut self) {
        self.err.clear();
        if self.active() {
            self.stop();
        } else {
            self.start();
        }
    }

    /// apply is the app's applyServerQuery: the log name, time range, query and raw filter
    /// narrow what gcloud returns, so a running session is restarted with them. The daemon
    /// ignores a start while it runs, hence the stop first. A stopped session keeps the config
    /// for its next start.
    pub fn apply(&mut self) {
        if !self.open_sent || !self.active() {
            return;
        }
        self.err.clear();
        self.stop();
        self.clear();
        self.start();
    }

    /// clear empties the scrollback, here and in the daemon's replay (not in Cloud Logging).
    pub fn clear(&mut self) {
        self.feed.reset();
        self.reset_view();
        if self.open_sent && (self.opened || self.got_stream) {
            // not for a session that failed to open
            let params = self.session_params();
            let call = self.call.clone();
            call(self, "cloud.sessions.resetScrollback", params);
        }
    }

    /// reset_view drops what was derived from the entries just cleared.
    pub fn reset_view(&mut self) {
        self.visible = Vec::new();
        self.lines = Vec::new();
        self.total_rows = 0;
        self.total = 0;
        self.trim_seen = self.feed.dropped();
        self.clear_selection(); // a view the selection held follows the tail again
        self.offset = 0;
        self.older_asked = false;
        self.close_detail();
    }

    pub fn set_range(&mut self, r: CloudTimeRange) {
        self.cfg.time_range = r;
        self.apply();
    }

    /// set_min_severity is a toolbar severity chip: None for All. It applies at once.
    pub fn set_min_severity(&mut self, sev: Option<i64>) {
        if self.raw_mode {
            return;
        }
        self.cfg.query.severity_set = Vec::new();
        self.cfg.query.min_severity = sev;
        self.apply();
    }

    /// set_mode switches between the live list and a SQL result (the app's setViewMode).
    pub fn set_mode(&mut self, mode: CloudMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.clear_selection(); // a selection names rows of the list it was made in
        if mode == CloudMode::CloudModeSql {
            self.enter_sql();
        } else {
            self.exit_sql();
        }
    }

    /// listed is the entries the list shows: the one place its rows are chosen. In Logs mode
    /// they are the loaded entries the search keeps, oldest first. In SQL mode they are the
    /// query's rows in result order (sql_rebuild puts them here), dividers included.
    pub fn listed(&self) -> &[Rc<CloudEntry>] {
        &self.visible
    }
}

// MARK: entries

/// cloud_line_count is LogTextLines.count: the display rows a message takes, one per line,
/// capped.
pub fn cloud_line_count(message: &str) -> i64 {
    let mut n = 1 + message.matches('\n').count() as i64;
    if message.trim_end_matches('\r').ends_with('\n') {
        n -= 1;
    }
    n.clamp(1, CLOUD_MAX_ENTRY_ROWS)
}

/// cloud_display_lines is LogTextLines.displayLines: the text of each display row. Past the cap
/// the last row says how many lines are left out; a copy still takes the whole message. The
/// bool is whether it was truncated.
pub fn cloud_display_lines(message: &str) -> (Vec<String>, bool) {
    let message = if message.contains('\r') { message.replace('\r', "") } else { message.to_string() };
    let mut parts: Vec<String> = message.split('\n').map(String::from).collect();
    if parts.len() > 1 && parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    if parts.len() as i64 <= CLOUD_MAX_ENTRY_ROWS {
        return (parts, false);
    }
    let total = parts.len();
    parts.truncate((CLOUD_MAX_ENTRY_ROWS - 1) as usize);
    let hidden = total - parts.len();
    let plural = if hidden == 1 { "" } else { "s" };
    parts.push(format!("… {hidden} more line{plural} — ⌘C copies all"));
    (parts, true)
}

/// CLOUD_OLDER_RETRY is how long a request for older entries that brought nothing blocks the
/// next one. A failed read publishes nothing either, so after it scrolling asks again.
pub const CLOUD_OLDER_RETRY: Duration = Duration::from_secs(5);

impl CloudViewer {
    /// matches is the instant search over one loaded entry.
    pub fn matches(&self, e: &CloudEntry) -> bool {
        cloud_entry_matches(e, &self.search.string())
    }

    /// appended takes the entries the feed just added at its end. A view that isn't following
    /// moves its offset by the rows added, so it holds still while the stream goes on.
    pub fn appended(&mut self, added: i64) {
        if added <= 0 {
            return;
        }
        self.total += added;
        if self.mode == CloudMode::CloudModeSql {
            return; // the query owns the list; the live refresh rebuilds it
        }
        let search = self.search.string();
        let entries = self.feed.entries();
        let added = min(added, entries.len() as i64) as usize; // the limit may have trimmed some of them already
        let mut rows = 0;
        for e in &entries[entries.len() - added..] {
            if cloud_entry_matches(e, &search) {
                let n = cloud_line_count(&e.message);
                self.visible.push(Rc::clone(e));
                self.lines.push(n);
                rows += n;
            }
        }
        self.total_rows += rows;
        if !self.follow {
            self.offset += rows;
        }
        if self.feed.dropped() != self.trim_seen {
            self.refilter(); // the limit trimmed the front
        }
        self.clamp_offset();
    }

    /// prepended takes a page of older entries the feed just put at its front. The offset
    /// counts from the tail, so the view stays on the entries it was showing.
    pub fn prepended(&mut self, added: i64) {
        let entries = self.feed.entries();
        let added = min(added, entries.len() as i64);
        if added <= 0 {
            return;
        }
        self.total += added;
        self.older_asked = false;
        if self.mode == CloudMode::CloudModeSql {
            return;
        }
        let search = self.search.string();
        let entries = self.feed.entries();
        let mut fresh = Vec::new();
        let mut counts = Vec::new();
        for e in &entries[..added as usize] {
            if cloud_entry_matches(e, &search) {
                let n = cloud_line_count(&e.message);
                fresh.push(Rc::clone(e));
                counts.push(n);
                self.total_rows += n;
            }
        }
        if !fresh.is_empty() {
            fresh.append(&mut self.visible);
            counts.append(&mut self.lines);
            self.visible = fresh;
            self.lines = counts;
        }
        self.clamp_offset();
    }

    /// refilter rebuilds the visible entries after the search or the feed's front changed.
    pub fn refilter(&mut self) {
        if self.mode == CloudMode::CloudModeSql {
            self.sql_rebuild();
            return;
        }
        self.visible.clear();
        self.lines.clear();
        self.total_rows = 0;
        let search = self.search.string();
        for e in self.feed.entries() {
            if cloud_entry_matches(e, &search) {
                let n = cloud_line_count(&e.message);
                self.visible.push(Rc::clone(e));
                self.lines.push(n);
                self.total_rows += n;
            }
        }
        self.trim_seen = self.feed.dropped();
        self.clamp_offset();
    }

    /// load_older asks for the page before the oldest loaded entry. It does nothing while a
    /// page is in flight, when there is nothing older or nothing loaded, and for
    /// CLOUD_OLDER_RETRY after a request that brought nothing new: a page of entries already
    /// loaded publishes nothing and leaves hasMoreOlder set, so asking again at once would fetch
    /// it again.
    pub fn load_older(&mut self) {
        let oldest = match self.feed.entries().first() {
            Some(e) => e.seq,
            None => return,
        };
        if self.mode != CloudMode::CloudModeLogs
            || !self.open_sent
            || self.stream.older_loading
            || !self.stream.has_more_older
        {
            return;
        }
        let now = (self.now)();
        let retry = chrono::TimeDelta::from_std(CLOUD_OLDER_RETRY).unwrap_or(chrono::TimeDelta::MAX);
        if self.older_asked && self.older_asked_seq == oldest && sub_time(&now, &self.older_asked_at) < retry
        {
            return;
        }
        self.older_asked = true;
        self.older_asked_seq = oldest;
        self.older_asked_at = now;
        let params = self.session_params();
        let call = self.call.clone();
        call(self, "cloud.sessions.loadOlder", params);
    }
}

// MARK: scrolling

/// CloudRowRef is one display row: an entry's position in the list and a line of its message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CloudRowRef {
    pub idx: i64,
    pub sub: i64,
}

impl CloudViewer {
    /// room is the list's height.
    pub fn room(&self) -> i64 {
        if self.list_rows > 0 {
            return self.list_rows;
        }
        let (rows, _) = term_size();
        max(1, rows - cloud_toolbar_rows(rows) - 1)
    }

    /// clamp_offset keeps a scrolled-up view on a full screen.
    pub fn clamp_offset(&mut self) {
        self.offset = max(0, min(self.offset, max(0, self.total_rows - self.room())));
        if self.follow {
            self.offset = 0;
        }
    }

    /// top_row is the first display row on screen.
    pub fn top_row(&self) -> i64 {
        max(0, self.total_rows - self.offset - self.room())
    }

    /// scroll moves the view by display rows, up for a positive count. Scrolled up it stops
    /// following the tail; back at the bottom it follows again, unless entries are selected.
    /// Near the top it asks for older logs.
    pub fn scroll(&mut self, by: i64) {
        self.follow = false;
        self.offset += by;
        self.clamp_offset();
        if self.offset == 0 && !self.sel.on {
            self.follow = true;
        }
        if by > 0 && self.top_row() <= CLOUD_OLDER_ZONE {
            self.load_older();
        }
    }

    pub fn follow_tail(&mut self) {
        self.clear_selection();
        self.follow = true;
        self.offset = 0;
    }

    pub fn toggle_follow(&mut self) {
        if self.follow {
            self.follow = false;
            return;
        }
        self.follow_tail();
    }

    /// window is the display rows on screen, top first, for a list n rows tall. It walks back
    /// from the tail, so its cost is the distance scrolled, not the whole list.
    pub fn window(&self, n: i64) -> Vec<CloudRowRef> {
        let bottom = max(0, self.total_rows - self.offset);
        let top = max(0, bottom - n);
        let mut refs = Vec::with_capacity(max(0, bottom - top) as usize);
        let mut end = self.total_rows;
        let mut i = min(self.visible.len(), self.lines.len()) as i64 - 1;
        while i >= 0 && end > top {
            let start = end - self.lines[i as usize];
            let mut r = min(end, bottom) - 1;
            while r >= max(start, top) {
                refs.push(CloudRowRef { idx: i, sub: r - start });
                r -= 1;
            }
            end = start;
            i -= 1;
        }
        refs.reverse();
        refs
    }
}

// MARK: selection

impl CloudViewer {
    /// index_of is the position of the entry with this seq in the list, and whether it is
    /// there. The position is meaningful when it is not (where it would be: step_detail reads
    /// it), so this stays a pair.
    pub fn index_of(&self, seq: u64) -> (i64, bool) {
        if self.mode == CloudMode::CloudModeSql {
            return self.sql_index_of(seq);
        }
        let list = self.listed();
        let i = list.partition_point(|e| e.seq < seq);
        (i as i64, list.get(i).is_some_and(|e| e.seq == seq))
    }

    /// select_entries replaces the selection. The view is held where it is, so the entries under
    /// the selection stay put while the stream goes on.
    pub fn select_entries(&mut self, s: Selection) {
        let mut s = s;
        s.held = self.sel.held || self.follow;
        self.follow = false;
        self.sel = s;
    }

    /// selected_entries are the entries the selection covers, on screen or scrolled away.
    pub fn selected_entries(&self) -> Vec<CloudEntry> {
        if !self.sel.on {
            return Vec::new();
        }
        if self.mode == CloudMode::CloudModeSql {
            return self.sql_selected_entries();
        }
        let list = self.listed();
        if self.sel.all {
            return list.iter().map(|e| CloudEntry::clone(e)).collect();
        }
        let (lo, hi) = (min(self.sel.anchor, self.sel.cursor), max(self.sel.anchor, self.sel.cursor));
        let from = list.partition_point(|e| e.seq < lo);
        let to = list.partition_point(|e| e.seq <= hi);
        list.get(from..to).map(|s| s.iter().map(|e| CloudEntry::clone(e)).collect()).unwrap_or_default()
    }

    /// clear_selection drops the highlight; a view that was following the tail follows it again.
    pub fn clear_selection(&mut self) {
        if self.sel.held {
            self.follow = true;
            self.offset = 0;
        }
        self.sel = Selection::default();
    }

    /// reveal scrolls so the entry at a position of the list is on screen.
    pub fn reveal(&mut self, idx: i64) {
        if idx < 0 || idx >= self.lines.len() as i64 {
            return;
        }
        let below: i64 = self.lines[(idx + 1) as usize..].iter().sum();
        let room = self.room();
        if below < self.offset {
            self.offset = below;
        }
        let n = self.lines[idx as usize];
        if below + n > self.offset + room {
            self.offset = below + n - room;
        }
        self.offset = max(0, self.offset);
    }

    /// move_cursor is the arrow keys and the page keys on the list: the selection becomes the
    /// entry by entries away (older for less than 0), stopping at the ends, and the list scrolls
    /// to show it. With nothing selected, up starts on the newest entry on screen and down
    /// scrolls as before; down from the newest entry lets go of the selection and follows the
    /// tail again. An open detail panel follows, and the keys stay with the list. Near the top
    /// it asks for older logs.
    pub fn move_cursor(&mut self, by: i64) {
        let n = self.listed().len() as i64;
        let (mut i, found) = self.index_of(self.sel.cursor);
        let mut seq = self.sel.cursor;
        if !self.sel.on || self.sel.all || !found {
            if by > 0 {
                self.scroll(-by);
                return;
            }
            let Some(newest) = self.newest_shown() else { return };
            seq = newest;
            i = self.index_of(seq).0;
        } else {
            let from = i;
            let step = if by < 0 { -1 } else { 1 };
            let mut left = by * step;
            let mut j = i + step;
            while left > 0 && j >= 0 && j < n {
                let at = self.listed()[j as usize].seq;
                if !self.sql_marker(at) {
                    // dividers are not entries
                    i = j;
                    seq = at;
                    left -= 1;
                }
                j += step;
            }
            if by > 0 && i == from {
                self.clear_selection();
                self.follow_tail();
                return;
            }
        }
        self.select_entries(Selection { on: true, anchor: seq, cursor: seq, ..Default::default() });
        self.reveal(i);
        if self.detail_on {
            let focus = self.focus;
            self.open_detail(seq);
            self.focus = focus;
        }
        if by < 0 && self.top_row() <= CLOUD_OLDER_ZONE {
            self.load_older();
        }
    }

    /// extend moves the selection's end one entry, older for -1 and newer for +1, starting on
    /// the newest entry on screen when nothing is selected.
    pub fn extend(&mut self, by: i64) {
        let n = self.listed().len() as i64;
        if n == 0 {
            return;
        }
        let (mut i, found) = self.index_of(self.sel.cursor);
        if !self.sel.on || self.sel.all || !found {
            if let Some(seq) = self.newest_shown() {
                self.select_entries(Selection { on: true, anchor: seq, cursor: seq, ..Default::default() });
            }
            return;
        }
        // Dividers are not entries: the cursor steps over them, and stays put at the end.
        i += by;
        while i >= 0 && i < n {
            let seq = self.listed()[i as usize].seq;
            if !self.sql_marker(seq) {
                self.sel.cursor = seq;
                self.reveal(i);
                return;
            }
            i += by;
        }
    }

    /// newest_shown is the entry Enter and Shift-arrow start from with nothing selected: the
    /// lowest one on screen, or the last of the list before anything was drawn. Dividers don't
    /// count.
    pub fn newest_shown(&self) -> Option<u64> {
        for &seq in self.row_seq.iter().rev() {
            if !self.sql_marker(seq) {
                return Some(seq);
            }
        }
        for e in self.listed().iter().rev() {
            if !self.sql_marker(e.seq) {
                return Some(e.seq);
            }
        }
        None
    }
}

/// cloud_copy_text is the clipboard text for entries: each in the saved copy format, with
/// CloudLogEntry.copyFields' tokens.
pub fn cloud_copy_text(entries: &[CloudEntry], format: &LogCopyFormat) -> String {
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        let mut date = String::new();
        if !format.date_format.is_empty() {
            date = format_swift_date(&e.time(), &format.date_format);
        }
        let values: HashMap<String, String> = [
            ("date", date),
            ("level", severity_name(e.severity)),
            ("levelShort", severity_short(e.severity)),
            ("tag", e.tag()),
            ("message", e.message.clone()),
            ("logId", e.log_id.clone()),
            ("trace", e.trace.clone()),
            ("insertId", e.insert_id.clone()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        out.push(substitute_tokens(&format.template, &values));
    }
    out.join("\n")
}

impl CloudViewer {
    /// copy_selection copies the selected entries whole, in the saved copy format.
    pub fn copy_selection(&mut self) {
        let entries = self.selected_entries();
        if entries.is_empty() {
            return;
        }
        self.copy(&cloud_copy_text(&entries, &load_copy_format(&copy_format_path())));
    }

    pub fn copy(&self, text: &str) {
        let write = COPY_TO_CLIPBOARD.get();
        let text = text.to_string();
        let me = self.me.clone();
        self.p.go(
            move || write(&text),
            move |r: Res<()>| {
                with_mut(&me, |v| match r {
                    Err(err) => v.fail(err),
                    Ok(()) => {
                        let p = v.p.clone();
                        v.snack.show(&p, COPIED_NOTICE);
                    }
                });
            },
        );
    }

    /// drag_selection moves the selection's end to the entry under the pointer and copies the
    /// selection when the button is released. With the pointer above or below the list the view
    /// scrolls that way, extending the selection.
    pub fn drag_selection(&mut self, m: MouseEvent, released: bool) {
        let mut line = m.y - self.list_top;
        if self.row_seq.is_empty() {
            self.sel.edge = 0;
        } else {
            self.sel.edge = 0;
            let n = self.row_seq.len() as i64;
            if line < 0 {
                self.sel.edge = -1;
                line = 0;
            } else if line >= n {
                self.sel.edge = 1;
                line = n - 1;
            }
            let seq = self.row_seq[line as usize];
            if !self.sql_marker(seq) {
                // a divider is not an entry: the cursor stays
                self.sel.cursor = seq;
            }
        }
        if released {
            self.sel.dragging = false;
            self.sel.edge = 0;
            // A plain click only selects and opens the details, as in the app; dragging over
            // several entries copies them.
            if self.sel.anchor != self.sel.cursor {
                self.copy_selection();
            }
            return;
        }
        if self.sel.edge != 0 && !self.sel.scrolling {
            self.edge_scroll();
        }
        self.copy_at_rest();
    }

    /// edge_scroll scrolls one row toward the pointer and repeats while the drag stays past
    /// that edge of the list.
    pub fn edge_scroll(&mut self) {
        self.sel.scrolling = self.sel.dragging && self.sel.edge != 0;
        if !self.sel.scrolling {
            return;
        }
        self.scroll(-self.sel.edge);
        let refs = self.window(self.room());
        if let (Some(&first), Some(&last)) = (refs.first(), refs.last()) {
            let at = if self.sel.edge > 0 { last } else { first };
            if let Some(seq) = self.listed().get(at.idx as usize).map(|e| e.seq)
                && !self.sql_marker(seq)
            {
                self.sel.cursor = seq;
            }
        }
        let me = self.me.clone();
        self.p.after(Duration::from_millis(40), move || {
            with_mut(&me, |v| v.edge_scroll());
        });
    }

    /// copy_at_rest copies the selection once the pointer has rested a moment during a drag,
    /// since a terminal that doesn't report the button's release would otherwise never copy.
    pub fn copy_at_rest(&mut self) {
        self.sel.moves += 1;
        let moves = self.sel.moves;
        let me = self.me.clone();
        self.p.after(Duration::from_millis(250), move || {
            with_mut(&me, |v| {
                if v.sel.dragging && v.sel.moves == moves && v.sel.edge == 0 && v.sel.anchor != v.sel.cursor {
                    v.copy_selection();
                }
            });
        });
    }
}

// MARK: actions

impl CloudViewer {
    /// export_name is the file an export is saved as by default: the tab's name, else the
    /// project's.
    pub fn export_name(&self) -> String {
        let mut name = self.name.clone();
        if name.is_empty() {
            name = self.project_title();
        }
        name.replace(['/', ':'], "-") + ".log"
    }

    pub fn project_title(&self) -> String {
        if self.have_project {
            return self.project.title();
        }
        self.cfg.project_id.clone()
    }

    /// export is the app's Export: the raw JSON of the entries the list shows, saved where the
    /// macOS save dialog says.
    pub fn export(&mut self) {
        let text = cloud_export_text(self.listed());
        let name = self.export_name();
        self.err.clear();
        self.saved.clear();
        let me = self.me.clone();
        self.p.go(
            move || -> Res<String> {
                let path = choose_save_path(&name)?;
                if !path.is_empty() {
                    write_cloud_export(&path, &text)?;
                }
                Ok(path)
            },
            move |r: Res<String>| {
                with_mut(&me, |v| match r {
                    Err(err) => v.fail(err),
                    Ok(path) => v.saved = path, // empty when the dialog was cancelled
                });
            },
        );
    }

    pub fn open_format_editor(&mut self) {
        self.menu = None;
        self.editor = Some(new_format_editor(&load_copy_format(&copy_format_path())));
    }

    /// editor_do ends the Copy format popup when a key or click asked to: Save writes the
    /// format to the file the app reads.
    pub fn editor_do(&mut self, action: EditorAction) {
        if action == EditorAction::EditorStay {
            return;
        }
        if action == EditorAction::EditorSave
            && let Some(editor) = self.editor.as_ref()
            && let Err(err) = save_copy_format(&copy_format_path(), &editor.format())
        {
            self.fail(err);
        }
        self.editor = None;
    }

    /// open_log_names shows the project's log-names sheet, where one is wired in.
    pub fn open_log_names(&mut self) {
        if !self.have_project {
            return;
        }
        let close: CloudAct = Rc::new(|v: &mut CloudViewer| v.close_sheet());
        let Some(mut sheet) = open_log_name_sheet(&self.p, &self.me, self.project.clone(), close) else {
            return;
        };
        if let Some(names) = sheet.as_any_mut().downcast_mut::<LogNameSheet<CloudViewer>>() {
            // a failed refresh shows on the error line
            let flash: LogNameFlash<CloudViewer> =
                Arc::new(|v: &mut CloudViewer, message: &str| v.fail(message.to_string().into()));
            *lock(&names.flash) = Some(flash);
            names.opened(self); // newLogNameSheet's first refresh
        }
        self.sheet = Some(sheet);
    }

    pub fn close_sheet(&mut self) {
        self.sheet = None;
        self.sheet_closed = true;
    }

    /// with_sheet runs f on the open sheet with the viewer as its owner. The sheet is taken out
    /// while f runs and put back after, unless f closed it (close_sheet) or opened another.
    /// None when no sheet is open.
    fn with_sheet<R>(
        &mut self,
        f: impl FnOnce(&mut dyn CloudSheet<CloudViewer>, &mut CloudViewer) -> R,
    ) -> Option<R> {
        let mut sheet = self.sheet.take()?;
        self.sheet_closed = false;
        let r = f(sheet.as_mut(), self);
        if !self.sheet_closed && self.sheet.is_none() {
            self.sheet = Some(sheet);
        }
        Some(r)
    }

    /// open_fork opens a new session that keeps this one's log name and time range, running at
    /// once.
    pub fn open_fork(&mut self, fork: CloudFork) {
        let mut cfg = self.cfg.clone();
        cfg.query = fork.query;
        cfg.raw_filter = fork.raw_filter;
        let spec = CloudSessionSpec { config: cfg, name: fork.name, auto_start: true };
        if !under_herdr() {
            // With no Herdr to open a tab the new session takes this pane, so this one closes.
            self.leave(false);
        }
        let me = self.me.clone();
        let fail: Rc<dyn Fn(AnyError)> = Rc::new(move |err: AnyError| {
            with_mut(&me, |v| v.fail(err));
        });
        launch_cloud_fork(&self.p, spec, self.back.clone(), fail, None);
    }

    /// toggle_favorite pins or unpins a label key for the project's selected log name.
    pub fn toggle_favorite(&mut self, key: &str) {
        let params = json!({ "project": self.cfg.project_id, "logName": self.cfg.log_name, "key": key });
        let call = self.call.clone();
        call(self, "cloud.toggleFavoriteLabel", params);
    }

    pub fn is_favorite(&self, key: &str) -> bool {
        contains_string(&self.project.favorite_label_keys(), key)
    }
}

// MARK: keys

impl CloudViewer {
    /// help_keys are the viewer's keys for the ? popup. Labels are the app's where it has one.
    pub fn help_keys(&self) -> Vec<[String; 2]> {
        key_pairs(&[
            ["p  space", "Start / Stop"],
            ["c", "Clear view"],
            ["f  G  Shift+PgDn", "Follow tail"],
            ["l", "Choose log name"],
            ["t", "Time range"],
            ["u", "Copy Logs Explorer URL / Open in browser"],
            ["1-6", "Minimum severity"],
            ["F", "Filters"],
            ["/", "filter loaded logs…"],
            ["j  k", "Scroll"],
            ["↑  ↓  PgUp  PgDn", "Select entries"],
            ["Shift+↑  Shift+↓", "Select entries"],
            ["C", "Copy Entry"],
            ["y", "Copy format"],
            ["S", "Export"],
            ["Enter", "Details / row actions"],
            ["[  ]", "Previous / next entry"],
            ["Tab", "Switch between list and details"],
            ["Q", "Logs / SQL"],
            ["s", "SQL filter"],
            ["Ctrl+R", "Run"],
            ["Esc", "Close / back"],
            ["?", "Help"],
            ["q", "Quit"],
        ])
    }

    /// severity_chip is the toolbar's chip n: All, then the common severities.
    pub fn severity_chip(&mut self, n: i64) {
        if n <= 0 || n > CLOUD_COMMON_SEVERITIES.len() as i64 {
            self.set_min_severity(None);
            return;
        }
        let sev = CLOUD_COMMON_SEVERITIES[(n - 1) as usize];
        self.set_min_severity(Some(sev));
    }

    pub fn edit_search(&mut self, k: &[u8]) {
        if is_enter(k) || is_esc(k) {
            self.focus = CloudFocus::CloudList;
            return;
        }
        if self.search.handle(k) {
            self.refilter();
        }
    }

    /// anchor is where a menu opened by key appears: under its toolbar chip as last drawn.
    pub fn anchor(&self, name: &str) -> (i64, i64) {
        match self.anchors.get(name) {
            Some(at) => (at[0], at[1]),
            None => (1, 2),
        }
    }

    pub fn open_time_menu(&mut self, x: i64, y: i64) {
        let mut items: Vec<MenuItem<CloudAct>> = Vec::with_capacity(CLOUD_TIME_PRESETS.len() + 3);
        for preset in CLOUD_TIME_PRESETS.iter() {
            let minutes = preset.minutes;
            items.push(MenuItem {
                label: preset.label.clone(),
                act: Some(cact(move |v| v.set_range(CloudTimeRange { minutes, ..Default::default() }))),
            });
        }
        items.push(MenuItem::default());
        items.push(MenuItem {
            label: "Custom minutes…".to_string(),
            act: Some(cact(|v| v.open_custom_minutes())),
        });
        items.push(MenuItem {
            label: "Absolute range…".to_string(),
            act: Some(cact(|v| v.open_absolute_range())),
        });
        self.menu = Some(PopupMenu { x, y, items, ..Default::default() });
    }

    pub fn open_share_menu(&mut self, x: i64, y: i64) {
        let items = vec![
            MenuItem {
                label: "Copy Logs Explorer URL".to_string(),
                act: Some(cact(|v| {
                    let url = cloud_console_url(&v.cfg);
                    v.copy(&url);
                })),
            },
            MenuItem {
                label: "Open in browser".to_string(),
                act: Some(cact(|v| {
                    let url = cloud_console_url(&v.cfg);
                    let me = v.me.clone();
                    v.p.go(
                        move || open_url(&url),
                        move |r: Res<()>| {
                            if let Err(err) = r {
                                with_mut(&me, |v| v.fail(err));
                            }
                        },
                    );
                })),
            },
        ];
        self.menu = Some(PopupMenu { x, y, items, ..Default::default() });
    }

    /// open_row_menu shows the app's log row menu (CloudLogNSTableView.menu) at a cell.
    pub fn open_row_menu(&mut self, x: i64, y: i64) {
        let mut label = "Copy Entry".to_string();
        let n = self.selected_entries().len();
        if n > 1 {
            label = format!("Copy {n} Entries");
        }
        let items = vec![
            MenuItem { label, act: Some(cact(|v| v.copy_selection())) },
            MenuItem { label: "Copy Format…".to_string(), act: Some(cact(|v| v.open_format_editor())) },
            MenuItem::default(),
            MenuItem {
                label: "Select All".to_string(),
                act: Some(cact(|v| {
                    v.select_entries(Selection { on: true, all: true, ..Default::default() })
                })),
            },
        ];
        self.menu = Some(PopupMenu { x, y, items, ..Default::default() });
    }

    /// run_menu_item closes the menu and runs an item. A heading has nothing to run.
    pub fn run_menu_item(&mut self, i: i64) {
        let Some(menu) = self.menu.as_ref() else { return };
        if i < 0 || i >= menu.items.len() as i64 {
            return;
        }
        let Some(act) = menu.items[i as usize].act.clone() else { return };
        self.menu = None;
        act(self);
    }

    /// menu_key: arrows (or j/k) move, Enter runs the item, Esc closes the menu.
    pub fn menu_key(&mut self, k: &[u8]) {
        if is_esc(k) || (k.len() == 1 && k[0] == b'q') {
            self.menu = None;
        } else if is_up(k) {
            if let Some(menu) = self.menu.as_mut() {
                menu.move_(-1);
            }
        } else if is_down(k) {
            if let Some(menu) = self.menu.as_mut() {
                menu.move_(1);
            }
        } else if is_enter(k) {
            let selected = self.menu.as_ref().map_or(-1, |m| m.selected);
            self.run_menu_item(selected);
        }
    }
}

// MARK: mouse

impl CloudViewer {
    pub fn mouse(&mut self, m: MouseEvent) {
        const WHEEL_UP: i64 = 64;
        const WHEEL_DOWN: i64 = 65;
        const WHEEL_LINES: i64 = 3;
        if self.sheet.is_some() {
            self.with_sheet(|s, v| s.mouse(v, m));
            return;
        }
        // A release is the report's final byte in SGR mode; some terminals send button 3 instead.
        let released = !m.press || (m.button & MOUSE_DRAG == 0 && m.button & 3 == 3);
        if self.sel.dragging && (m.button & MOUSE_DRAG != 0 || released) {
            self.drag_selection(m, released);
            return;
        }
        if !m.press {
            return;
        }
        if self.help {
            if m.button == 0 {
                // a click anywhere dismisses the popup
                self.help = false;
            }
            return;
        }
        if let Some(editor) = self.editor.as_mut() {
            if m.button == 0 {
                let action = editor.click(m.x, m.y);
                self.editor_do(action);
            }
            return;
        }
        if let Some(menu) = self.menu.as_ref() {
            // A click on an item runs it; any other press closes the menu.
            let i = menu.item_at(m.x, m.y);
            if m.button == 0 && i >= 0 {
                self.run_menu_item(i);
            } else {
                self.menu = None;
            }
            return;
        }
        let (rows, _) = term_size();
        let in_list = m.y >= self.list_top && m.y < self.list_top + self.list_rows;
        let in_detail = in_list && self.detail_x0 > 0 && m.x >= self.detail_x0;
        let in_sql = self.sql_bar_at(m.y);
        let in_bar = !in_sql && self.bar_top > 0 && m.y >= self.bar_top && m.y < self.list_top;
        let row_count = self.row_seq.len() as i64;
        match m.button {
            WHEEL_UP | WHEEL_DOWN => {
                let by = if m.button == WHEEL_DOWN { -WHEEL_LINES } else { WHEEL_LINES };
                if in_detail {
                    self.detail_top = max(0, self.detail_top - by);
                    self.detail_keep = false;
                } else if in_sql {
                    self.sql_wheel(by);
                } else if !in_bar {
                    self.scroll(by);
                }
            }
            0 => {
                if m.y <= self.bar_rows {
                    self.focus = CloudFocus::CloudList;
                    for i in (0..self.hits.len()).rev() {
                        let h = &self.hits[i];
                        if m.y >= h.y0 && m.y <= h.y1 && m.x >= h.x0 && m.x <= h.x1 {
                            let act = h.act.clone();
                            act(self);
                            return;
                        }
                    }
                } else if in_sql {
                    self.sql_click(m.x, m.y);
                } else if in_bar {
                    self.bar_click(m.x, m.y);
                } else if in_detail {
                    self.detail_click(m, false);
                } else if m.y == rows && self.help_x0 > 0 && m.x >= self.help_x0 && m.x <= self.help_x1 {
                    self.help = true;
                } else if self.choose_row != 0
                    && m.y == self.choose_row
                    && m.x >= self.choose_x0
                    && m.x <= self.choose_x1
                {
                    self.open_log_names();
                } else if !in_list || m.y - self.list_top >= row_count || self.sql_marker_row(m.y) {
                    self.focus = CloudFocus::CloudList;
                    self.clear_selection();
                } else {
                    // A press selects the entry under it and shows it in the detail panel;
                    // dragging from here extends the selection.
                    let seq = self.row_seq[(m.y - self.list_top) as usize];
                    self.select_entries(Selection {
                        on: true,
                        dragging: true,
                        anchor: seq,
                        cursor: seq,
                        ..Default::default()
                    });
                    self.open_detail(seq);
                }
            }
            2 => {
                if in_detail {
                    self.detail_click(m, true);
                } else if in_list && m.y - self.list_top < row_count && !self.sql_marker_row(m.y) {
                    // Like the app's table: a right click on an entry outside the selection
                    // selects it, then the menu acts on the selection.
                    let seq = self.row_seq[(m.y - self.list_top) as usize];
                    if !self.selected(seq) {
                        self.select_entries(Selection {
                            on: true,
                            anchor: seq,
                            cursor: seq,
                            ..Default::default()
                        });
                    }
                    self.sel.dragging = false;
                    self.open_row_menu(m.x, m.y);
                }
            }
            _ => {}
        }
    }
}

// MARK: drawing

impl CloudViewer {
    /// popup is the open popup's box and where it goes (0-based), an empty box when none is
    /// open.
    pub fn popup(&mut self, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        if self.sheet.is_some() {
            return self.with_sheet(|s, v| s.box_(v, rows, cols)).unwrap_or_default();
        }
        if let Some(menu) = self.menu.as_mut() {
            let b = menu.box_(rows, cols);
            return (b, menu.top - 1, menu.left - 1);
        }
        if let Some(editor) = self.editor.as_mut() {
            let b = editor.box_(rows, cols);
            return (b, editor.top - 1, editor.left - 1);
        }
        if self.help {
            let b = keys_box(&self.help_keys(), rows, cols);
            let Some(first) = b.first() else {
                self.help = false; // no room to draw it: it is closed, not left holding the keys unseen
                return (Vec::new(), 0, 0);
            };
            let w = cell_width(&strip_sgr(first));
            let n = b.len() as i64;
            return (b, max(0, (rows - n) / 2), max(0, (cols - w) / 2));
        }
        (Vec::new(), 0, 0)
    }

    /// notice is the line under the toolbar: a failed call or a status message the toolbar had
    /// no room for (red, the bool true), else where the last export was saved.
    pub fn notice(&self) -> (String, bool) {
        if !self.err.is_empty() {
            return (self.err.clone(), true);
        }
        if !self.stream.status_message.is_empty() && !self.status_in_bar {
            return (self.stream.status_message.clone(), true);
        }
        if !self.saved.is_empty() {
            return (format!("↓ {}", self.saved), false);
        }
        (self.flashed.clone(), false)
    }

    /// frame draws the pane without its popups: every row at most cols cells.
    pub fn frame(&mut self, rows: i64, cols: i64) -> Vec<String> {
        if cols < 1 || rows < 1 {
            return Vec::new();
        }
        let mut frame: Vec<String> = Vec::new();
        frame.extend(self.toolbar(cols, cloud_bar_tall(rows)));
        self.bar_rows = frame.len() as i64;
        // While the SQL editor has the keys the notice gives way when its row is the one the bar
        // needs, so a message doesn't take the editor from under the cursor.
        let (mut text, failed) = self.notice();
        self.notice_hidden = false;
        let used = frame.len() as i64;
        if !text.is_empty()
            && self.mode == CloudMode::CloudModeSql
            && self.focus == CloudFocus::CloudSqlBar
            && rows - used - 1 - 3 - 1 < 3
            && rows - used - 1 - 3 >= 3
        {
            text.clear();
            self.notice_hidden = true;
        }
        if text.is_empty() {
        } else if failed {
            frame.push(format!("{}{}{SGR_RESET}", *SGR_RED, fit(&sanitize(&text), cols)));
        } else {
            frame.push(format!("{}{}{SGR_RESET}", *SGR_GREEN, fit(&sanitize(&text), cols)));
        }

        // The builder bar takes what the list can spare.
        self.bar_top = 0;
        self.bar_hits = Vec::new();
        let budget = rows - frame.len() as i64 - 1 - 3 - self.sql_bar_reserve();
        if self.show_bar && budget >= 3 {
            self.bar_top = frame.len() as i64 + 1;
            frame.extend(self.bar_lines(cols, budget));
        }
        // The SQL editor bar, under it as in the app.
        let used = frame.len() as i64;
        frame.extend(self.sql_bar_lines(cols, rows - used - 1 - 3, used + 1));

        // The list, with the detail panel beside it when an entry is open.
        self.list_top = frame.len() as i64 + 1;
        self.list_rows = max(1, rows - frame.len() as i64 - 1);
        self.list_w = cols;
        self.detail_x0 = 0;
        if self.detail_on {
            self.list_w = max(40, cols * 9 / 20);
            if cols - self.list_w < 30 {
                // too narrow to split: the panel takes the pane
                self.list_w = 0;
            }
        }
        if !self.detail_on {
            frame.extend(self.list_column(cols, self.list_rows));
        } else if self.list_w == 0 {
            self.detail_x0 = 1;
            self.row_seq.clear();
            frame.extend(self.detail_column(cols, self.list_rows));
        } else {
            let list = self.list_column(self.list_w, self.list_rows);
            self.detail_x0 = self.list_w + 2;
            let detail = self.detail_column(cols - self.list_w - 1, self.list_rows);
            for (i, d) in detail.iter().enumerate() {
                let l = list.get(i).map_or("", String::as_str);
                frame.push(format!("{l}{}│{SGR_RESET}{d}", *BORDER_STYLE));
            }
        }
        frame.push(self.status_bar(cols));
        frame.truncate(rows as usize);
        frame
    }
}

impl Screen for CloudViewer {
    fn handle_event(&mut self, ev: Event) {
        if self.left {
            return;
        }
        let (entries, older, state) = cloud_topics(&self.id);
        let topic = ev.topic.as_str();
        if topic == entries {
            let added = self.feed.apply(decode_each::<CloudEntry>(ev.data()));
            self.appended(added);
        } else if topic == older {
            let added = self.feed.prepend(decode_each::<CloudEntry>(ev.data()));
            self.prepended(added);
        } else if topic == state {
            if let Ok(st) = ev.decode::<CloudStreamState>() {
                self.got_stream = true;
                self.set_stream(st);
            }
        } else if topic == CLOUD_STATE_TOPIC {
            if let Ok(st) = ev.decode::<CloudState>() {
                self.set_cloud_state(st);
            }
        } else if topic == "events.dropped" {
            let Ok(note) = ev.decode::<DroppedNote>() else { return };
            if note.topic == entries {
                if self.open_sent {
                    self.resync();
                }
            } else if note.topic == state {
                // Opening an open session returns its state and changes nothing. A lost older
                // page is asked for again by scrolling.
                if self.open_sent {
                    let params = self.open_params(self.wants_running);
                    let call = self.call.clone();
                    call(self, "cloud.sessions.open", params);
                }
            } else if note.topic == CLOUD_STATE_TOPIC {
                let call = self.call.clone();
                call(self, "cloud.state", Value::Null);
            }
        }
    }

    fn handle_key(&mut self, k: &[u8]) -> bool {
        if k.len() == 1 && k[0] == 0x03 {
            // Ctrl-C quits, except in the SQL editor, where it copies the selection as it does in
            // the override editor, and quitting would drop the query being written.
            if self.focus != CloudFocus::CloudSqlBar || !self.sql.editing || self.sql.no_room {
                return true;
            }
            let text = self.sql.text.selected_text();
            if !text.is_empty() {
                self.copy(&text);
            }
            return false;
        }
        if let Some(m) = parse_mouse(k) {
            self.mouse(m);
            return false;
        }
        // The export note, the last confirmation and the last failure last until the next key,
        // once they were on screen.
        if !self.notice_hidden {
            self.saved.clear();
            self.flashed.clear();
            self.err.clear();
        }
        if self.sheet.is_some() {
            self.with_sheet(|s, v| s.key(v, k));
            return false;
        }
        if self.menu.is_some() {
            self.menu_key(k);
            return false;
        }
        if let Some(editor) = self.editor.as_mut() {
            let action = editor.key(k);
            self.editor_do(action);
            return false;
        }
        if self.help {
            // Dismissed by Esc, Enter, q or ? again.
            if is_esc(k) || is_enter(k) || (k.len() == 1 && (k[0] == b'q' || k[0] == b'?')) {
                self.help = false;
            }
            return false;
        }
        if self.focus == CloudFocus::CloudSqlBar && self.sql.no_room {
            // The pane got too short for the SQL bar: this key moves to the list and does no
            // more, so nothing is typed into an editor out of sight or taken as a list command.
            self.focus = CloudFocus::CloudList;
            self.sql.editing = false;
            return false;
        }
        if self.sql_run_key(k) {
            return false;
        }
        match self.focus {
            CloudFocus::CloudSearch => {
                self.edit_search(k);
                return false;
            }
            CloudFocus::CloudBar => {
                self.bar_key(k);
                return false;
            }
            CloudFocus::CloudSqlBar => {
                self.sql_key(k);
                return false;
            }
            CloudFocus::CloudDetail => {
                if self.sql_detail_step(k) || self.detail_key(k) {
                    return false;
                }
            }
            CloudFocus::CloudList => {}
        }
        let nav = decode_nav(k);
        let extends = nav.as_ref().is_some_and(|n| n.shift && (n.dir == "up" || n.dir == "down"));
        let moves = k.len() != 1 && (is_up(k) || is_down(k) || is_page_up(k) || is_page_down(k));
        if self.focus == CloudFocus::CloudList
            && self.sel.on
            && !extends
            && !moves
            && !is_enter(k)
            && !is_esc(k)
            && !(k.len() == 1 && k[0] == b'C')
        {
            self.clear_selection(); // any other key drops the highlight
        }
        if k.len() != 1 {
            if extends && nav.as_ref().is_some_and(|n| n.dir == "up") {
                self.extend(-1);
            } else if extends {
                self.extend(1);
            } else if is_shift_page_down(k) {
                self.follow_tail();
            } else if is_up(k) {
                self.move_cursor(-1);
            } else if is_down(k) {
                self.move_cursor(1);
            } else if is_page_up(k) {
                let room = self.room();
                self.move_cursor(-room);
            } else if is_page_down(k) {
                let room = self.room();
                self.move_cursor(room);
            }
            return false;
        }
        match k[0] {
            b'q' => return true,
            0x1b => {
                if self.detail_on {
                    self.close_detail();
                    self.clear_selection();
                } else if self.sel.on {
                    self.clear_selection();
                } else if let Some(back) = self.back.clone() {
                    self.leave(false);
                    back();
                }
            }
            b'\r' | b'\n' => self.open_detail_at_cursor(),
            b'\t' => {
                if self.detail_on {
                    self.focus = CloudFocus::CloudDetail;
                }
            }
            b'k' => self.scroll(1),
            b'j' => self.scroll(-1),
            b'G' => self.follow_tail(),
            b'f' => self.toggle_follow(),
            b' ' | b'p' => self.toggle(),
            b'c' => self.clear(),
            b'C' => self.copy_selection(),
            b'S' | b'e' => self.export(),
            b'y' => self.open_format_editor(),
            b'/' => self.focus = CloudFocus::CloudSearch,
            b'F' => self.toggle_bar(),
            b'Q' => self.toggle_mode(),
            b's' => self.focus_sql_bar(),
            b't' => {
                let (x, y) = self.anchor("time");
                self.open_time_menu(x, y);
            }
            b'u' => {
                let (x, y) = self.anchor("share");
                self.open_share_menu(x, y);
            }
            b'l' => self.open_log_names(),
            c @ b'1'..=b'6' => self.severity_chip((c - b'1') as i64),
            b'?' => self.help = true,
            _ => {}
        }
        false
    }

    fn draw(&mut self) {
        let (rows, cols) = term_size();
        let mut frame = self.frame(rows, cols);
        let (b, top, left) = self.popup(rows, cols);
        if !b.is_empty() {
            frame = overlay(frame, &b, top, left);
        }
        let frame = self.snack.over(frame, rows, cols);
        paint_rows(&frame);
    }

    /// leave closes the session: left open it keeps polling gcloud until jacad's orphan reaper
    /// runs.
    fn leave(&mut self, wait: bool) {
        self.left = true;
        self.stop_sql_refresh();
        if let Some(commands) = self.commands.as_ref() {
            commands.stopped.store(true, Ordering::SeqCst);
        }
        if !self.open_sent {
            return;
        }
        self.open_sent = false;
        self.p.set_live("", "");
        if wait {
            self.close_remote();
        } else {
            let (c, topics, id) = (self.p.client(), self.topics(), self.id.clone());
            thread::spawn(move || close_remote_on(&c, &topics, &id));
        }
    }
}

/// cloud_bar_tall is whether the toolbar's two rows of controls are three rows tall each.
pub fn cloud_bar_tall(rows: i64) -> bool {
    rows >= 24
}

/// cloud_toolbar_rows is the toolbar's height.
pub fn cloud_toolbar_rows(rows: i64) -> i64 {
    if cloud_bar_tall(rows) {
        return 6;
    }
    2
}

/// CloudBarRow lays out one row of toolbar controls. Chips are padded by pad cells a side; one
/// that doesn't fit is left out. Go embeds barBuilder: its fields and methods are reached
/// through Deref.
pub struct CloudBarRow {
    pub bar_builder: BarBuilder<CloudAct>,
    pub chip_pad: i64,
}

impl Deref for CloudBarRow {
    type Target = BarBuilder<CloudAct>;

    fn deref(&self) -> &BarBuilder<CloudAct> {
        &self.bar_builder
    }
}

impl DerefMut for CloudBarRow {
    fn deref_mut(&mut self) -> &mut BarBuilder<CloudAct> {
        &mut self.bar_builder
    }
}

impl CloudBarRow {
    pub fn fits(&self, w: i64) -> bool {
        self.used + min(self.used, 1) + w <= self.cols
    }

    /// chip adds a clickable label, a block of style when it has one, and reports whether it
    /// fit. With no act it is drawn but does nothing.
    pub fn chip(&mut self, label: &str, style: &str, act: Option<CloudAct>) -> bool {
        let w = cell_width(label) + 2 * self.chip_pad;
        if !self.fits(w) {
            return false;
        }
        let pad = " ".repeat(max(0, self.chip_pad) as usize);
        let blank = format!("{style}{}{SGR_RESET}", " ".repeat(max(0, w) as usize));
        let mid = format!("{style}{pad}{label}{pad}{SGR_RESET}");
        self.add(w, &blank, &mid, &blank, act);
        true
    }

    /// space adds w cells holding text (already styled, text cells wide) at their right end.
    pub fn space(&mut self, w: i64, text: &str, cells: i64) {
        if w <= 0 || !self.fits(w) {
            return;
        }
        let blank = " ".repeat(w as usize);
        let mid = " ".repeat(max(0, w - cells) as usize) + text;
        self.add(w, &blank, &mid, &blank, None);
    }

    /// collect turns the row's spans into toolbar hits on screen rows y0..y1.
    pub fn collect(&self, v: &mut CloudViewer, y0: i64, y1: i64) {
        for h in &self.hits {
            v.hits.push(CloudHit { y0, y1, x0: h.x0, x1: h.x1, act: h.act.clone() });
        }
    }
}

// The glyphs of the toolbar's icon buttons. The app's are icons with a tooltip; the tooltip is
// the chip's label where the pane is wide enough for it.
pub const CLOUD_GLYPH_START: &str = "▶";
pub const CLOUD_GLYPH_STOP: &str = "■";
pub const CLOUD_GLYPH_CLEAR: &str = "⌫";
pub const CLOUD_GLYPH_FOLLOW: &str = "⤓";
pub const CLOUD_GLYPH_SHARE: &str = "↗";
pub const CLOUD_GLYPH_LOADING: &str = "⟳";

impl CloudViewer {
    /// toolbar is the app's two rows of controls. Row 1: start/stop, clear, follow, the log
    /// name, the time range, then at the right the loading mark, the status message, share and
    /// the Logs/SQL switch. Row 2: the severity chips, Filters, the search field, Copy format
    /// and Export. The labels shrink to glyphs, then the padding goes, as a row runs out of
    /// room.
    pub fn toolbar(&mut self, cols: i64, tall: bool) -> Vec<String> {
        self.hits.clear();
        // Each row takes the roomiest layout that holds all of its controls.
        let mut top = self.toolbar_top(cols, tall, 0);
        for level in 1..=2 {
            if top.1 {
                break;
            }
            top = self.toolbar_top(cols, tall, level);
        }
        let mut second = self.toolbar_second(cols, tall, 0);
        for level in 1..=2 {
            if second.1 {
                break;
            }
            second = self.toolbar_second(cols, tall, level);
        }
        let (top, second) = (top.0, second.0);
        let height = if tall { 3 } else { 1 };
        top.collect(self, 1, height);
        second.collect(self, height + 1, 2 * height);
        let mut rows = top.rows();
        rows.extend(second.rows());
        rows
    }
}

pub fn new_cloud_bar_row(cols: i64, tall: bool, level: i64) -> CloudBarRow {
    let mut b = CloudBarRow { bar_builder: BarBuilder { cols, tall, ..Default::default() }, chip_pad: 0 };
    b.chip_pad = b.pad();
    if level >= 2 {
        b.chip_pad = 1;
    }
    b
}

/// cloud_severity_badge is a severity's badge: neutral for DEFAULT and DEBUG, blue for INFO and
/// NOTICE, yellow for WARNING, red from ERROR up (CloudSeverityStyle.badgeBackground).
pub fn cloud_severity_badge(sev: i64) -> String {
    let sev = known_cloud_severity(sev);
    if sev >= 500 {
        return badge_style(&COLOR_RED);
    }
    if sev >= 400 {
        return badge_style(&COLOR_YELLOW);
    }
    if sev >= 200 {
        return badge_style(&COLOR_BLUE);
    }
    SGR_BOLD.to_string()
}

/// cloud_severity_text is the color of a message of this severity. DEFAULT, DEBUG and INFO keep
/// the default text, as the device log list does for its low levels.
pub fn cloud_severity_text(sev: i64) -> String {
    let sev = known_cloud_severity(sev);
    if sev >= 500 {
        return SGR_RED.to_string();
    }
    if sev >= 400 {
        return SGR_YELLOW.to_string();
    }
    if sev >= 300 {
        return format!("\x1b[{}m", *COLOR_BLUE);
    }
    String::new()
}

impl CloudViewer {
    /// toolbar_top builds the toolbar's first row at a layout level, and reports whether all
    /// of its controls fit.
    pub fn toolbar_top(&mut self, cols: i64, tall: bool, level: i64) -> (CloudBarRow, bool) {
        let mut b = new_cloud_bar_row(cols, tall, level);
        let mut complete = true;
        let y = if tall { 4 } else { 2 };
        let (mut start, mut stop, mut clear, mut follow) = (
            format!("{CLOUD_GLYPH_START} Start"),
            format!("{CLOUD_GLYPH_STOP} Stop"),
            "Clear view".to_string(),
            "Follow tail".to_string(),
        );
        if level >= 1 {
            start = CLOUD_GLYPH_START.to_string();
            stop = CLOUD_GLYPH_STOP.to_string();
            clear = CLOUD_GLYPH_CLEAR.to_string();
            follow = CLOUD_GLYPH_FOLLOW.to_string();
        }
        if self.active() {
            complete = b.chip(&stop, &badge_style(&COLOR_RED), Some(cact(|v| v.toggle()))) && complete;
        } else {
            complete = b.chip(&start, &badge_style(&COLOR_GREEN), Some(cact(|v| v.toggle()))) && complete;
        }
        complete = b.chip(&clear, "", Some(cact(|v| v.clear()))) && complete;
        let mut follow_style = String::new();
        if self.follow {
            follow_style = format!("{SGR_BOLD}{SGR_REV}");
        }
        complete = b.chip(&follow, &follow_style, Some(cact(|v| v.toggle_follow()))) && complete;

        // What follows the log name, so the name takes the width that is left.
        const LOGS: &str = " Logs ";
        const SQL: &str = " SQL ";
        let mut time_label = self.cfg.time_range.label() + " ▼";
        if self.stream.is_loading {
            // The loading mark rides on the time range, which is always drawn: the room at the
            // right is gone in an 80 or 120 column pane.
            time_label += &format!(" {CLOUD_GLYPH_LOADING}");
        }
        let time_w = cell_width(&time_label) + 2 * b.chip_pad;
        let share_w = 1 + 2 * b.chip_pad;
        let mode_w = (LOGS.len() + SQL.len()) as i64;
        let (mut name, mut name_style) = ("Choose log name".to_string(), "");
        if !self.cfg.log_name.is_empty() {
            name = sanitize(&cloud_log_id(&self.cfg.log_name));
            name_style = SGR_BOLD;
        }
        let name_room = cols - b.used - 1 - 2 * b.chip_pad - 2 - (1 + time_w) - (1 + share_w) - (1 + mode_w);
        if cell_width(&name) > name_room {
            // A name cut to a few cells can't be told from its neighbours
            // (run.googleapis.com/stderr and /stdout): a tighter layout that shows more of it is
            // preferred.
            complete = complete && name_room >= min(cell_width(&name), 28);
            name = clip(&name, max(4, name_room));
        }
        complete = b.chip(&(name + " ▼"), name_style, Some(cact(|v| v.open_log_names()))) && complete;
        self.anchors.insert("time".to_string(), [b.used + 2, y]);
        complete = b.chip(
            &time_label,
            "",
            Some(cact(|v| {
                let (x, y) = v.anchor("time");
                v.open_time_menu(x, y);
            })),
        ) && complete;

        // The loading mark and the status message, at the right of the room left before share.
        let room = cols - b.used - 1 - (1 + share_w) - (1 + mode_w);
        let (mut status, mut cells) = (String::new(), 0);
        self.status_in_bar = false;
        let msg = sanitize(&self.stream.status_message);
        if !msg.is_empty() && room - cells > 12 {
            let text = clip(&msg, room - cells - 1);
            if cells > 0 {
                status += " ";
                cells += 1;
            }
            status += &format!("{}{text}{SGR_RESET}", *SGR_RED);
            cells += cell_width(&text);
            self.status_in_bar = true;
        }
        b.space(room, &status, cells);
        self.anchors.insert("share".to_string(), [b.used + 2, y]);
        complete = b.chip(
            CLOUD_GLYPH_SHARE,
            "",
            Some(cact(|v| {
                let (x, y) = v.anchor("share");
                v.open_share_menu(x, y);
            })),
        ) && complete;

        // The Logs/SQL switch, one segment with a span each.
        if b.fits(mode_w) {
            let (mut logs_style, mut sql_style) = (format!("{SGR_BOLD}{SGR_REV}"), SGR_DIM.to_string());
            if self.mode == CloudMode::CloudModeSql {
                logs_style = SGR_DIM.to_string();
                sql_style = format!("{SGR_BOLD}{SGR_REV}");
            }
            let blank = |style: &str, n: usize| format!("{style}{}{SGR_RESET}", " ".repeat(n));
            let mut edge = blank(&logs_style, LOGS.len()) + &blank(&sql_style, SQL.len());
            if !tall {
                edge = String::new();
            }
            let mid = format!("{logs_style}{LOGS}{SGR_RESET}{sql_style}{SQL}{SGR_RESET}");
            b.add(mode_w, &edge, &mid, &edge, None);
            let x = b.used - mode_w + 1;
            let logs_w = LOGS.len() as i64;
            let used = b.used;
            b.hits.push(Hit {
                x0: x,
                x1: x + logs_w - 1,
                act: cact(|v| v.set_mode(CloudMode::CloudModeLogs)),
            });
            b.hits.push(Hit { x0: x + logs_w, x1: used, act: cact(|v| v.set_mode(CloudMode::CloudModeSql)) });
        } else {
            complete = false;
        }
        (b, complete)
    }

    /// toolbar_second builds the toolbar's second row at a layout level, and reports whether
    /// all of its controls fit.
    pub fn toolbar_second(&mut self, cols: i64, tall: bool, level: i64) -> (CloudBarRow, bool) {
        let mut b = new_cloud_bar_row(cols, tall, level);
        let mut complete = true;
        // The severity chips: one minimum severity, applied at once. A raw filter carries its
        // own.
        let q = self.cfg.query.clone();
        let raw_mode = self.raw_mode;
        let style = |on: bool, selected: &str| -> String {
            if raw_mode {
                return SGR_DIM.to_string();
            }
            if on {
                return selected.to_string();
            }
            String::new()
        };
        let mut act: Option<CloudAct> = None;
        if !self.raw_mode {
            act = Some(cact(|v| v.severity_chip(0)));
        }
        let all_on = q.min_severity.is_none() && q.severity_set.is_empty();
        complete = b.chip("All", &style(all_on, &format!("{SGR_BOLD}{SGR_REV}")), act) && complete;
        for (i, &sev) in CLOUD_COMMON_SEVERITIES.iter().enumerate() {
            let mut act: Option<CloudAct> = None;
            if !self.raw_mode {
                act = Some(cact(move |v| v.severity_chip(i as i64 + 1)));
            }
            let on = q.severity_set.is_empty() && q.min_severity == Some(sev);
            complete = b.chip(&severity_short(sev), &style(on, &cloud_severity_badge(sev)), act) && complete;
        }
        let (mut filters, mut filters_style) = ("Filters", String::new());
        if self.raw_mode {
            filters = "URL filter";
        }
        if self.show_bar || !q.is_empty() || self.raw_mode {
            filters_style = format!("{SGR_BOLD}{SGR_REV}");
        }
        complete = b.chip(filters, &filters_style, Some(cact(|v| v.toggle_bar()))) && complete;

        // The search field, then Copy format and Export at the right. The field keeps a useful
        // width before either is added.
        const FORMAT: &str = "Copy format";
        const EXPORT: &str = "Export";
        const MIN_FIELD: i64 = 12;
        const MAX_FIELD: i64 = 40;
        let mut wanted = 24; // the field's width before the chips give up their padding
        if level >= 2 {
            wanted = MIN_FIELD;
        }
        let (format_w, export_w) = (cell_width(FORMAT) + 2 * b.chip_pad, cell_width(EXPORT) + 2 * b.chip_pad);
        let mut room = cols - b.used - 1;
        let show_format = room - (1 + format_w) - (1 + export_w) >= MIN_FIELD;
        let show_export = room - (1 + export_w) >= MIN_FIELD;
        if show_format {
            room -= 1 + format_w;
        }
        if show_export {
            room -= 1 + export_w;
        }
        complete = complete && show_format && show_export && room >= wanted;
        let w = min(MAX_FIELD, room);
        if w >= MIN_FIELD {
            b.field(
                &self.search,
                "filter loaded logs…",
                self.focus == CloudFocus::CloudSearch,
                w,
                cact(|v| v.focus = CloudFocus::CloudSearch),
            );
            room -= w;
        }
        if show_format || show_export {
            b.space(room - 1, "", 0);
        }
        if show_format {
            complete = b.chip(FORMAT, "", Some(cact(|v| v.open_format_editor()))) && complete;
        }
        if show_export {
            complete = b.chip(EXPORT, "", Some(cact(|v| v.export()))) && complete;
        }
        (b, complete)
    }
}

/// Column widths of a list row: the HH:mm:ss.SSS clock, the severity badge, and the widest tag.
pub const CLOUD_TAG_CELLS: i64 = 24;

/// render_cloud_row draws one display row of an entry, w cells wide, like the app's
/// CloudCellNSView: the first carries the time, the severity badge and the tag; the rest only
/// their line of the message, under the message column. indicator marks the row that stands
/// for the lines left out.
pub fn render_cloud_row(e: &CloudEntry, text: &str, sub: i64, indicator: bool, w: i64) -> String {
    if w <= 0 {
        return String::new();
    }
    let text = sanitize(text);
    let mut color = cloud_severity_text(e.severity);
    if indicator {
        color = SGR_DIM.to_string();
    }
    // A pane too narrow for the columns shows the severity and the message alone.
    let tag_w = min(CLOUD_TAG_CELLS, w / 4);
    let msg_w = w - CLOCK_CELLS - 1 - BADGE_CELLS - 1 - tag_w - 1;
    if tag_w < 8 || msg_w < 8 {
        let mut lead = "  ".to_string();
        if sub == 0 {
            lead = severity_short(e.severity) + " ";
        }
        return format!("{color}{}{SGR_RESET}", fit(&(lead + &text), w));
    }
    if sub > 0 {
        return format!("{}{color}{}{SGR_RESET}", " ".repeat(max(0, w - msg_w) as usize), fit(&text, msg_w));
    }
    format!(
        "{SGR_DIM}{}{SGR_RESET} {} {} {SGR_RESET} {}{}{SGR_RESET} {color}{}{SGR_RESET}",
        go_time::format(&e.time(), "15:04:05.000"),
        cloud_severity_badge(e.severity),
        severity_short(e.severity),
        *SGR_CYAN,
        fit(&sanitize(&e.tag()), tag_w),
        fit(&text, msg_w),
    )
}

impl CloudViewer {
    /// empty_text is the app's hint for an empty list.
    pub fn empty_text(&self) -> String {
        if self.stream.is_running {
            return "Waiting for logs…".to_string();
        }
        if self.total == 0 {
            return "Press Start to stream Cloud Logging.".to_string();
        }
        "No logs match the search.".to_string()
    }

    /// shows_choose is whether the empty list offers the log names: none is selected and the
    /// session is stopped.
    pub fn shows_choose(&self) -> bool {
        self.cfg.log_name.is_empty() && !self.stream.is_running
    }
}

/// centered_span puts styled text in the middle of w cells and says which columns it took
/// (row, x0, x1).
pub fn centered_span(text: &str, style: &str, w: i64) -> (String, i64, i64) {
    let text = clip(text, w);
    let cells = cell_width(&text);
    let lead = (w - cells) / 2;
    (
        format!(
            "{}{style}{text}{SGR_RESET}{}",
            " ".repeat(max(0, lead) as usize),
            " ".repeat(max(0, w - lead - cells) as usize)
        ),
        lead + 1,
        lead + cells,
    )
}

impl CloudViewer {
    /// list_column draws the list w cells wide and n rows tall, and records the entry on each
    /// row.
    pub fn list_column(&mut self, w: i64, n: i64) -> Vec<String> {
        let w = max(0, w);
        let mut out: Vec<String> = Vec::with_capacity(max(0, n) as usize);
        self.row_seq.clear();
        self.choose_row = 0;
        self.list_rows = max(1, n);
        let blank = " ".repeat(w as usize);
        if self.listed().is_empty() {
            let (hint, _, _) = centered_span(&self.empty_text(), SGR_DIM, w);
            let mut lines = vec![hint];
            if self.shows_choose() {
                let (button, x0, x1) = centered_span(" Choose a log name ", SGR_REV, w);
                lines.push(blank.clone());
                lines.push(button);
                self.choose_x0 = x0;
                self.choose_x1 = x1;
            }
            let lead = max(0, (n - lines.len() as i64) / 2);
            while (out.len() as i64) < lead {
                out.push(blank.clone());
            }
            for (i, line) in lines.into_iter().enumerate() {
                if out.len() as i64 >= n {
                    break;
                }
                if i == 2 {
                    self.choose_row = self.list_top + out.len() as i64;
                }
                out.push(line);
            }
            while (out.len() as i64) < n {
                out.push(blank.clone());
            }
            return out;
        }
        self.clamp_offset();
        let refs = self.window(n);
        let mut row_seq = Vec::with_capacity(refs.len());
        let (mut cached, mut truncated) = (-1, false);
        let mut display: Vec<String> = Vec::new();
        let list = self.listed();
        for r in refs {
            let Some(e) = list.get(r.idx as usize) else { continue };
            if r.idx != cached {
                (display, truncated) = cloud_display_lines(&e.message);
                cached = r.idx;
            }
            let text = display.get(r.sub as usize).map_or("", String::as_str);
            let mut row = render_cloud_row(e, text, r.sub, truncated && r.sub == display.len() as i64 - 1, w);
            if self.sql_marker(e.seq) {
                // a SQL divider is never selected
                row = render_cloud_marker(text, w);
            } else if self.selected(e.seq) {
                // a selected entry is drawn plain and reversed
                row = format!("{SGR_REV}{}{SGR_RESET}", strip_sgr(&row));
            }
            out.push(row);
            row_seq.push(e.seq);
        }
        self.row_seq = row_seq;
        if self.stream.older_loading && !out.is_empty() {
            out[0] = format!("{SGR_DIM}{}{SGR_RESET}", fit("Loading older logs…", w));
        }
        while (out.len() as i64) < n {
            out.push(blank.clone());
        }
        out
    }

    /// status_bar is the app's: a dot for the stream, the counts, and at the right Help and the
    /// project's title.
    pub fn status_bar(&mut self, cols: i64) -> String {
        if cols < 2 {
            return String::new();
        }
        let mut dot = SGR_DIM.to_string();
        if self.stream.is_running {
            dot = SGR_GREEN.to_string();
        }
        let mut counts = format!("{} shown  {} total", self.listed().len(), self.total);
        let dropped = self.feed.dropped();
        if dropped > 0 {
            counts += &format!("  {dropped} dropped");
        }
        let counts = clip(&counts, max(0, cols - 2));
        let used = 2 + cell_width(&counts);
        let name = clip(&sanitize(&self.project_title()), max(0, cols - used - 2));
        const HELP: &str = "Help";
        const GAP: i64 = 3;
        let help_w = HELP.len() as i64;
        let mut button = String::new();
        self.help_x0 = 0;
        self.help_x1 = 0;
        let name_w = cell_width(&name);
        if cols - used - name_w - help_w - GAP >= 2 {
            button = format!("{SGR_UNDER}{HELP}{SGR_RESET}{}", " ".repeat(GAP as usize));
            self.help_x0 = cols - name_w - GAP - help_w + 1;
            self.help_x1 = self.help_x0 + help_w - 1;
        }
        let pad = " ".repeat(max(0, cols - used - name_w - cell_width(&strip_sgr(&button))) as usize);
        format!("{dot}●{SGR_RESET} {SGR_DIM}{counts}{SGR_RESET}{pad}{button}{SGR_DIM}{name}{SGR_RESET}")
    }
}

/// write_cloud_export writes an export's text to path (Go's os.WriteFile with 0o644). An error
/// reads like Go's PathError: "open <path>: permission denied".
pub fn write_cloud_export(path: &str, text: &str) -> Res<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path_err = |op: &str, e: &std::io::Error| -> AnyError {
        format!("{op} {path}: {}", crate::rpc::go_errno_text(e)).into()
    };
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(path)
        .map_err(|e| path_err("open", &e))?;
    f.write_all(text.as_bytes()).map_err(|e| path_err("write", &e))?;
    Ok(())
}
