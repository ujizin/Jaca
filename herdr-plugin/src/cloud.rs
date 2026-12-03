//! Port of cloud.go.
//!
//! The Cloud Logging home (the app's CloudLoggingHomeView): gcloud detection and sign-in, the
//! GCP projects, and the sheets that add, rename and configure them. Everything it shows comes
//! from jacad's retained cloud.state topic.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use crate::*;

/// CLOUD_AUTH_COMMAND is CloudLoggingRegistry.authCommand, shown when gcloud is not signed in.
pub const CLOUD_AUTH_COMMAND: &str = "gcloud auth login";

/// AUTH_POLL_EVERY is how often the home re-checks sign-in while it shows "Not signed in".
pub const AUTH_POLL_EVERY: Duration = Duration::from_secs(3);
/// AUTH_POLL_FOR is how long those checks go on after the last key or click: each one runs
/// gcloud in jacad, which a home left open on "Not signed in" should not do for ever.
pub const AUTH_POLL_FOR: Duration = Duration::from_secs(10 * 60);
// The waits for the calls that run gcloud in jacad, a little over the daemon's own limits
// (20 s for auth, 30 s to validate a project, 45 s to list log names).
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(25);
pub const ADD_TIMEOUT: Duration = Duration::from_secs(40);
pub const LOG_NAMES_TIMEOUT: Duration = Duration::from_secs(50);

/// CloudCalls is the clock and the calls to jacad that the home and its sheets use, replaced in
/// tests. after runs f on the pane's loop once d has passed. spawn runs work off the loop and
/// what it returns on the loop. `O` is the object the results go to.
pub type CloudCalls<O> = Calls<O>;

/// new_cloud_calls is the live clock and calls on p, with results going to the object behind me.
pub fn new_cloud_calls<O: 'static>(p: &Pane, me: Weak<RefCell<O>>) -> CloudCalls<O> {
    Calls::live(p, me)
}

/// CloudSheet is a popup over the home (or another owner `O`). Its methods run on the pane's
/// loop, with the owner, which keeps `sheet: Option<Box<dyn CloudSheet<Self>>>` and takes the
/// sheet out of it while calling it.
pub trait CloudSheet<O> {
    fn key(&mut self, owner: &mut O, k: &[u8]);
    fn mouse(&mut self, owner: &mut O, m: MouseEvent);
    /// box_ is the popup drawn for a pane rows by cols, and its 0-based top and left.
    fn box_(&mut self, owner: &mut O, rows: i64, cols: i64) -> (Vec<String>, i64, i64);
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any;
}

// The actions of a project row, in the order they are drawn.
pub const ACTION_LOG_NAMES: i64 = 0;
pub const ACTION_RENAME: i64 = 1;
pub const ACTION_REMOVE: i64 = 2;
pub const ACTION_NEW_SESSION: i64 = 3;
pub const ACTION_COUNT: i64 = 4;

/// CloudHomeAct is what a click on the home's rows does (Go's `func()` of homeHit and
/// homeButton).
pub type CloudHomeAct = Rc<dyn Fn(&mut CloudHome)>;

/// CloudAddThen gets the result of add_project on the loop, with the home (Go's
/// `then func(cloudAddResult)`). It is Send because it rides in the call's work.
pub type CloudAddThen = Box<dyn FnOnce(&mut CloudHome, CloudAddResult) + Send>;

/// A call to run on the open sheet once it is back in its slot (Rust only).
type SheetJob = Box<dyn FnOnce(&mut dyn CloudSheet<CloudHome>, &mut CloudHome)>;

/// CloudHome is the home screen.
pub struct CloudHome {
    pub me: Weak<RefCell<CloudHome>>,
    pub p: Pane,
    /// Go's embedded cloudCalls (now, after, call, spawn).
    pub cloud_calls: CloudCalls<CloudHome>,

    // What leaves the pane, replaced in tests: launch opens a session, open_terminal a terminal
    // for the sign-in command.
    #[allow(clippy::type_complexity)]
    pub launch: Rc<dyn Fn(&mut CloudHome, CloudSessionSpec)>,
    /// runs off the loop
    pub open_terminal: Arc<dyn Fn() -> Res<()> + Send + Sync>,

    pub state: CloudState,
    /// a cloud.state has arrived
    pub loaded: bool,

    /// the project under the cursor
    pub selected: i64,
    /// the action of that row Enter presses
    pub action: i64,
    /// the first body line drawn
    pub top: i64,
    pub follow: bool,
    /// an event changed the rows since they were drawn
    pub moved: bool,

    /// popup is the home in Herdr's popup: drawn on the panel under a close button, closed by Esc
    /// and by opening a session. close_x0..close_x1 are the button's columns as last drawn.
    pub popup: bool,
    pub close_x0: i64,
    pub close_x1: i64,

    /// the Remove buttons waiting for their second press
    pub armed: HashMap<String, GoTime>,
    /// so a held key doesn't arm and confirm by itself
    pub guard: PressGuard<CloudHome>,
    /// sign-in is re-checked until then
    pub auth_until: GoTime,
    /// until then keys are ignored: a sheet closed by itself
    pub quiet_until: GoTime,
    pub toast: String,
    pub toast_until: GoTime,
    /// why the last call failed, as jacad or Herdr reported it
    pub err: String,
    pub help: bool,
    pub sheet: Option<Box<dyn CloudSheet<CloudHome>>>,

    /// a session runs in this pane; the home is not showing
    pub away: bool,
    /// the pane left the home for good
    pub gone: bool,

    /// a sign-in re-check is scheduled
    pub auth_watch: bool,
    /// a cloud.refreshAuth has not answered yet
    pub auth_in_flight: bool,

    // As last drawn, for the mouse.
    /// by screen row (1-based)
    pub shown: HashMap<i64, HomeLine<CloudHomeAct>>,
    pub body_rows: i64,

    // Rust only: which sheet is open (Go compared the sheets themselves). The id stays while the
    // sheet is out of `sheet` to run; close_sheet clears it so the sheet is not put back.
    /// the open sheet's id, 0 for none
    sheet_id: i64,
    /// the last id given out
    last_sheet_id: i64,
    /// answers for the open sheet that came while it was out of its slot (a test's spawn runs
    /// the work in place): they run on it once it is back
    sheet_jobs: Vec<SheetJob>,
}

/// run_cloud_pane is the Cloud Logging pane: the session a new tab was opened for
/// (CLOUD_SESSION_ENV), else the home.
///
/// Keys on the home: j/k or arrows move over the projects, Left/Right or Tab choose one of the
/// row's actions and Enter presses it; n opens a new session, l the log names, e renames, x or
/// Backspace removes (press twice to confirm, as in the app), a adds a project, u starts a
/// session from a Logs Explorer URL, r re-checks gcloud, ? shows the keys, q quits.
pub fn run_cloud_pane() -> i32 {
    let c = match dial() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("jaca: {err}");
            return 1;
        }
    };
    std::thread::spawn(send_right_clicks_to_pane);
    let raw = std::env::var_os(CLOUD_SESSION_ENV).unwrap_or_default();
    let code = if let Some(spec) = cloud_session_from_env(&raw) {
        run_pane(Arc::clone(&c), |p| -> ScreenRef { new_cloud_session(p, spec, None) })
    } else {
        run_pane(Arc::clone(&c), |p| -> ScreenRef { new_cloud_home(p) })
    };
    c.close();
    code
}

/// cloud_session_from_env is the session spec in CLOUD_SESSION_ENV's raw value, or None when it
/// is empty, does not decode or names no project. As with os.Getenv and json.Unmarshal, a byte
/// that is not valid UTF-8 inside a string reads as U+FFFD.
pub fn cloud_session_from_env(raw: &std::ffi::OsStr) -> Option<CloudSessionSpec> {
    use std::os::unix::ffi::OsStrExt;
    (!raw.is_empty())
        .then(|| unmarshal_bytes::<CloudSessionSpec>(raw.as_bytes()).ok())
        .flatten()
        .filter(|spec| !spec.config.project_id.is_empty())
}

pub fn new_cloud_home(p: &Pane) -> Rc<RefCell<CloudHome>> {
    let h = new_screen(|me: Weak<RefCell<CloudHome>>| make_cloud_home(p, me.clone(), new_cloud_calls(p, me)));
    {
        let mut home = h.borrow_mut();
        home.popup = under_herdr();
        home.open();
    }
    h
}

/// build_cloud_home is the home before it asks jacad for anything.
pub fn build_cloud_home(p: &Pane, calls: CloudCalls<CloudHome>) -> Rc<RefCell<CloudHome>> {
    new_screen(|me| make_cloud_home(p, me, calls))
}

/// make_cloud_home is the home build_cloud_home and new_cloud_home put behind me.
fn make_cloud_home(p: &Pane, me: Weak<RefCell<CloudHome>>, calls: CloudCalls<CloudHome>) -> CloudHome {
    CloudHome {
        me,
        p: p.clone(),
        cloud_calls: calls,
        launch: Rc::new(|h: &mut CloudHome, spec: CloudSessionSpec| {
            // Under Herdr the home is a popup: it closes once the session's tab is open, and the
            // tab takes the focus.
            let (back_me, fail_me, quit) = (h.me.upgrade(), h.me.clone(), h.p.clone());
            // back holds the home through its Rc, as Go's closure holds h: once the session
            // takes over the pane, nothing else keeps the home alive.
            let back: Back = Rc::new(move || {
                if let Some(home) = &back_me
                    && let Ok(mut h) = home.try_borrow_mut()
                {
                    h.back();
                }
            });
            let fail: Rc<dyn Fn(AnyError)> = Rc::new(move |err: AnyError| {
                with_mut(&fail_me, |h| h.failed(Some(&err)));
            });
            launch_cloud_session(&h.p, spec, Some(back), fail, Some(Rc::new(move || quit.set_quit())));
            // Without Herdr the session took over this pane.
            let showing = h.me.upgrade().is_some_and(|me| h.p.is_screen(&me));
            if !showing {
                h.away = true;
            }
        }),
        open_terminal: Arc::new(open_login_terminal),
        state: CloudState::default(),
        loaded: false,
        selected: 0,
        action: ACTION_NEW_SESSION,
        top: 0,
        follow: true,
        moved: false,
        popup: false,
        close_x0: 0,
        close_x1: 0,
        armed: HashMap::new(),
        guard: PressGuard::default(),
        auth_until: go_zero_time(),
        quiet_until: go_zero_time(),
        toast: String::new(),
        toast_until: go_zero_time(),
        err: String::new(),
        help: false,
        sheet: None,
        away: false,
        gone: false,
        auth_watch: false,
        auth_in_flight: false,
        shown: HashMap::new(),
        body_rows: 0,
        sheet_id: 0,
        last_sheet_id: 0,
        sheet_jobs: Vec::new(),
    }
}

impl CloudHome {
    /// open subscribes to cloud.state. The topic is retained, so the current state arrives at once.
    pub fn open(&mut self) {
        let call = Arc::clone(&self.cloud_calls.call);
        self.cloud_calls.clone().spawn_on(self, move || {
            let err = call_none(
                &call,
                "events.subscribe",
                serde_json::json!({ "topics": [CLOUD_STATE_TOPIC] }),
                CALL_TIMEOUT,
            )
            .err();
            Box::new(move |h: &mut CloudHome| h.failed(err.as_ref()))
        });
    }

    /// back returns from a session that ran in this pane. The state events went to the session
    /// meanwhile, so the state is read again.
    pub fn back(&mut self) {
        self.away = false;
        if let Some(me) = self.me.upgrade() {
            self.p.set_screen(me);
        }
        self.fetch();
        self.watch_auth();
    }

    pub fn fetch(&mut self) {
        let call = Arc::clone(&self.cloud_calls.call);
        self.cloud_calls.clone().spawn_on(self, move || {
            let r = call_with::<CloudState>(&call, "cloud.state", (), SYNC_TIMEOUT);
            Box::new(move |h: &mut CloudHome| match r {
                Err(err) => h.failed(Some(&err)),
                Ok(st) => h.apply(st),
            })
        });
    }

    /// apply takes a new state. The cursor stays on the project it was on, and an open log-name
    /// sheet follows its project (it closes when the project is gone).
    pub fn apply(&mut self, st: CloudState) {
        let mut at = String::new();
        if let Some(p) = usize::try_from(self.selected).ok().and_then(|i| self.state.projects.get(i)) {
            at = p.project_id.clone();
        }
        // Rows that changed place are drawn at the next tick: until then a click is not for them.
        let same = self.state.projects.len() == st.projects.len()
            && self.state.projects.iter().zip(&st.projects).all(|(a, b)| a.project_id == b.project_id);
        self.moved = self.moved || !same;
        (self.state, self.loaded) = (st, true);
        self.selected = clamp_index(self.selected, self.state.projects.len() as i64);
        for (i, p) in self.state.projects.iter().enumerate() {
            if p.project_id == at {
                self.selected = i as i64;
                break;
            }
        }
        let mut gone = false;
        if let Some(sheet) =
            self.sheet.as_mut().and_then(|s| s.as_any_mut().downcast_mut::<LogNameSheet<CloudHome>>())
        {
            if let Some(p) = self.state.project(&sheet.project.project_id) {
                sheet.set_project(p);
            } else {
                gone = true;
            }
        }
        if gone {
            let id = self.sheet_id;
            self.close_sheet(id);
            self.hush();
        }
        self.watch_auth();
    }

    /// available is CloudLoggingRegistry.isAvailable: gcloud was found.
    pub fn available(&self) -> bool {
        !self.state.binary_path.is_empty()
    }

    /// needs_login reports whether the home is showing the sign-in banner.
    pub fn needs_login(&self) -> bool {
        !self.gone && !self.away && self.state.auth_state.state == CLOUD_AUTH_NOT_AUTHENTICATED
    }

    /// watch_auth re-checks sign-in every AUTH_POLL_EVERY while the home shows "Not signed in",
    /// so the pane updates by itself once the browser login completes: `gcloud auth login` runs
    /// in another tab and nothing tells jacad when it has finished. One cloud.refreshAuth is in
    /// flight at a time, and the checks stop when gcloud is signed in, when the pane leaves the
    /// home, and AUTH_POLL_FOR after the last key or click (the next one starts them again;
    /// Re-check always asks).
    pub fn watch_auth(&mut self) {
        if self.auth_watch || !self.needs_login() {
            return;
        }
        if is_zero_time(&self.auth_until) {
            self.auth_until = add_duration((self.cloud_calls.now)(), AUTH_POLL_FOR);
        }
        if (self.cloud_calls.now)() >= self.auth_until {
            return;
        }
        self.auth_watch = true;
        self.cloud_calls.after_on(AUTH_POLL_EVERY, |h: &mut CloudHome| h.auth_tick());
    }

    pub fn auth_tick(&mut self) {
        self.auth_watch = false;
        if !self.needs_login() {
            return;
        }
        if !self.auth_in_flight {
            self.auth_in_flight = true;
            let call = Arc::clone(&self.cloud_calls.call);
            self.cloud_calls.clone().spawn_on(self, move || {
                // The answer arrives on cloud.state. A failed check is not reported: the next
                // one runs in three seconds.
                let _ = call_none(&call, "cloud.refreshAuth", serde_json::Value::Null, AUTH_TIMEOUT);
                Box::new(|h: &mut CloudHome| h.auth_in_flight = false)
            });
        }
        self.watch_auth();
    }

    /// account_line is the header's second row (CloudLoggingHomeView.accountSummary).
    pub fn account_line(&self) -> String {
        match self.state.auth_state.state.as_str() {
            CLOUD_AUTH_NOT_INSTALLED => return "gcloud CLI not found".to_string(),
            CLOUD_AUTH_NOT_AUTHENTICATED => return "Not signed in".to_string(),
            CLOUD_AUTH_AUTHENTICATED => {
                return format!("Signed in as {}", sanitize(&self.state.auth_state.account));
            }
            _ => {}
        }
        if self.state.is_detecting {
            return "Detecting gcloud…".to_string();
        }
        "—".to_string()
    }

    /// confirm is one press of the button named key: the first arms it for ARM_WINDOW and a
    /// second within that time confirms.
    pub fn confirm(&mut self, key: &str) -> bool {
        let now = (self.cloud_calls.now)();
        // A second press waits before it gets here (PressGuard): what counts is when it was made.
        if let Some(until) = self.armed.get(key)
            && self.guard.pressed(now) < *until
        {
            self.armed.remove(key);
            return true;
        }
        self.armed.insert(key.to_string(), add_duration(now, ARM_WINDOW));
        self.cloud_calls.after_on(ARM_WINDOW, |h: &mut CloudHome| h.expire());
        self.cloud_calls.after_on(ARM_WINDOW + key_repeat().wait(), |h: &mut CloudHome| h.expire());
        false
    }

    pub fn is_armed(&self, key: &str) -> bool {
        self.armed.get(key).is_some_and(|until| (self.cloud_calls.now)() < *until)
    }

    /// flash shows a toast for TOAST_LIFE. A new one replaces the one showing.
    pub fn flash(&mut self, msg: &str) {
        (self.toast, self.toast_until) =
            (msg.to_string(), add_duration((self.cloud_calls.now)(), TOAST_LIFE));
        self.cloud_calls.after_on(TOAST_LIFE, |h: &mut CloudHome| h.expire());
    }

    /// expire drops the armed buttons and the toast whose time has passed.
    pub fn expire(&mut self) {
        let now = (self.cloud_calls.now)();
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

    /// close_sheet closes the sheet with id s if it is still the open sheet (also while it is
    /// out of its slot to run: it is then not put back).
    pub fn close_sheet(&mut self, s: i64) {
        if s != 0 && self.sheet_id == s {
            self.sheet = None;
            self.sheet_id = 0;
            self.sheet_jobs.clear();
        }
    }

    /// hush is for a sheet that closes by itself, on a result: the keys the user is still typing
    /// into it don't act on the home.
    pub fn hush(&mut self) {
        self.quiet_until = add_duration((self.cloud_calls.now)(), HUSH_TIME);
    }

    /// detect is Re-check: jacad looks for gcloud again and re-reads the account.
    pub fn detect(&mut self) {
        let call = Arc::clone(&self.cloud_calls.call);
        self.cloud_calls.clone().spawn_on(self, move || {
            let err = call_none(&call, "cloud.detect", serde_json::Value::Null, CALL_TIMEOUT).err();
            Box::new(move |h: &mut CloudHome| h.failed(err.as_ref()))
        });
    }

    pub fn copy_command(&mut self) {
        if let Err(err) = copy_to_clipboard(CLOUD_AUTH_COMMAND) {
            self.failed(Some(&err));
            return;
        }
        self.flash("Copied");
    }

    /// login is Open Terminal: a terminal for the sign-in command, opened off the loop.
    pub fn login(&mut self) {
        let open = Arc::clone(&self.open_terminal);
        self.cloud_calls.clone().spawn_on(self, move || {
            let err = open().err();
            Box::new(move |h: &mut CloudHome| h.failed(err.as_ref()))
        });
    }

    pub fn open_add_sheet(&mut self) {
        if self.available() {
            let s = new_add_project_sheet(self);
            let id = self.last_sheet_id;
            self.show_sheet(id, Box::new(s));
        }
    }

    pub fn open_url_sheet(&mut self) {
        if self.available() {
            let s = new_url_sheet(self);
            let id = self.last_sheet_id;
            self.show_sheet(id, Box::new(s));
        }
    }

    pub fn open_log_names(&mut self, p: CloudProject) {
        let id = self.new_sheet_id();
        let sheet = new_log_name_sheet_with(
            self.cloud_calls.clone(),
            p,
            home_act(move |h: &mut CloudHome| h.close_sheet(id)),
        );
        *lock(&sheet.flash) = Some(Arc::new(|h: &mut CloudHome, msg: &str| h.flash(msg)));
        self.show_sheet(id, Box::new(sheet));
        self.to_sheet::<LogNameSheet<CloudHome>>(id, |s, h| s.opened(h));
    }

    /// add_project validates and stores a project (CloudLoggingRegistry.addProject) and hands the
    /// result to then. A call that failed counts as a failure with the app's fallback text.
    pub fn add_project(&mut self, id: &str, display_name: &str, then: CloudAddThen) {
        let call = Arc::clone(&self.cloud_calls.call);
        let (id, display_name) = (id.to_string(), display_name.to_string());
        self.cloud_calls.clone().spawn_on(self, move || {
            let r = call_with::<CloudAddResult>(
                &call,
                "cloud.addProject",
                serde_json::json!({ "id": id, "displayName": display_name }),
                ADD_TIMEOUT,
            );
            Box::new(move |h: &mut CloudHome| {
                let (res, err) = match r {
                    Ok(res) => (res, None),
                    Err(err) => (CloudAddResult::default(), Some(err)),
                };
                h.added(&id, &display_name, res, err, then);
            })
        });
    }

    pub fn added(
        &mut self,
        id: &str,
        display_name: &str,
        res: CloudAddResult,
        err: Option<AnyError>,
        then: CloudAddThen,
    ) {
        const FALLBACK: &str = "Couldn't validate the project.";
        let mut res = res;
        if err.is_some() || res.result.is_empty() {
            res = CloudAddResult { result: CLOUD_ADD_FAILURE.to_string(), message: FALLBACK.to_string() };
        } else if res.result == CLOUD_ADD_FAILURE && res.message.is_empty() {
            res.message = FALLBACK.to_string();
        } else if res.result == CLOUD_ADD_ADDED {
            let title = self.title_of(id, display_name);
            self.flash(&format!("Added {title}"));
        }
        then(self, res);
    }

    /// title_of is the title of the project with this id: the stored one's, else the one a
    /// project with this display name would have.
    pub fn title_of(&self, id: &str, display_name: &str) -> String {
        let id = id.trim();
        if let Some(p) = self.state.project(id) {
            return p.title();
        }
        CloudProject {
            project_id: id.to_string(),
            display_name: display_name.trim().to_string(),
            ..Default::default()
        }
        .title()
    }

    pub fn rename(&mut self, id: &str, name: &str) {
        let call = Arc::clone(&self.cloud_calls.call);
        let (id, name) = (id.to_string(), name.to_string());
        self.cloud_calls.clone().spawn_on(self, move || {
            let err = call_none(
                &call,
                "cloud.setDisplayName",
                serde_json::json!({ "id": id, "name": name }),
                CALL_TIMEOUT,
            )
            .err();
            Box::new(move |h: &mut CloudHome| {
                h.failed(err.as_ref());
                if err.is_none() {
                    h.flash("Renamed");
                }
            })
        });
    }

    /// remove is one press of a project's Remove: the second within ARM_WINDOW removes it.
    pub fn remove(&mut self, p: &CloudProject) {
        if !self.confirm(&remove_key(&p.project_id)) {
            return;
        }
        let (id, title) = (p.project_id.clone(), p.title());
        let call = Arc::clone(&self.cloud_calls.call);
        self.cloud_calls.clone().spawn_on(self, move || {
            let err =
                call_none(&call, "cloud.removeProject", serde_json::json!({ "id": id }), CALL_TIMEOUT).err();
            Box::new(move |h: &mut CloudHome| {
                h.failed(err.as_ref());
                if err.is_none() {
                    h.flash(&format!("Removed {title}"));
                }
            })
        });
    }

    /// start_session opens a stopped session on a project, as the app's New session does. The
    /// log name is the project's selected one; raw_filter is the filter of a pasted URL, else "".
    pub fn start_session(&mut self, project_id: &str, raw_filter: &str) {
        let mut cfg = new_cloud_stream_config(project_id);
        let mut name = project_id.to_string();
        if let Some(p) = self.state.project(project_id) {
            cfg.log_name = p.selected_log_name.clone();
            name = p.title();
        }
        cfg.raw_filter = raw_filter.to_string();
        let launch = Rc::clone(&self.launch);
        launch(self, CloudSessionSpec { config: cfg, name, auto_start: false });
    }

    /// press_row is a press of action n on the selected project for the guard to run, now or
    /// after a wait: it does nothing when the project under the cursor is no longer the one the
    /// key was pressed on. The row a key presses is brought into view, with its armed button.
    pub fn press_row(&self, n: i64) -> Box<dyn FnOnce(&mut CloudHome)> {
        let Some(p) = usize::try_from(self.selected).ok().and_then(|i| self.state.projects.get(i)) else {
            return Box::new(|_| {});
        };
        if self.moved {
            return Box::new(|_| {}); // also for rows an update moved and the screen doesn't show yet
        }
        let id = p.project_id.clone();
        Box::new(move |h: &mut CloudHome| {
            let same = usize::try_from(h.selected)
                .ok()
                .and_then(|i| h.state.projects.get(i))
                .is_some_and(|p| p.project_id == id);
            if same {
                h.follow = true;
                h.press(h.selected, n);
            }
        })
    }

    /// press is one press of action n of project i.
    pub fn press(&mut self, i: i64, n: i64) {
        let Some(p) = usize::try_from(i).ok().and_then(|i| self.state.projects.get(i)).cloned() else {
            return;
        };
        match n {
            ACTION_LOG_NAMES => self.open_log_names(p),
            ACTION_RENAME => {
                let s = new_rename_sheet(self, &p);
                let id = self.last_sheet_id;
                self.show_sheet(id, Box::new(s));
            }
            ACTION_REMOVE => self.remove(&p),
            ACTION_NEW_SESSION => self.start_session(&p.project_id, ""),
            _ => {}
        }
    }

    /// move_ moves the row cursor. The action cursor goes back to New session, so Enter on
    /// another project never presses a Remove chosen for the one before.
    pub fn move_(&mut self, by: i64) {
        self.selected = clamp_index(self.selected + by, self.state.projects.len() as i64);
        (self.action, self.follow) = (ACTION_NEW_SESSION, true);
    }

    pub fn move_action(&mut self, by: i64) {
        self.action = ((self.action + by) % ACTION_COUNT + ACTION_COUNT) % ACTION_COUNT;
        self.follow = true;
    }

    /// pad is the rows the popup's close button takes above the home.
    pub fn pad(&self) -> i64 {
        if self.popup {
            return 3; // an empty row, the button, and a row between it and the home
        }
        0
    }

    /// close_hit is whether a click is on the popup's close button, with nothing open over it.
    pub fn close_hit(&self, m: MouseEvent) -> bool {
        self.popup
            && !self.help
            && self.sheet.is_none()
            && m.y == 2
            && self.close_x0 > 0
            && m.x >= self.close_x0
            && m.x <= self.close_x1
    }

    pub fn mouse(&mut self, m: MouseEvent) {
        const WHEEL_UP: i64 = 64;
        const WHEEL_DOWN: i64 = 65;
        const WHEEL_LINES: i64 = 3;
        let mut m = m;
        if !m.press {
            return;
        }
        if self.help {
            if m.button == 0 {
                self.help = false;
            }
            return;
        }
        if self.sheet.is_some() {
            m.y += self.pad(); // a sheet is placed on the whole pane
            self.with_sheet(|s, h| s.mouse(h, m));
            return;
        }
        match m.button {
            WHEEL_UP => (self.top, self.follow) = ((self.top - WHEEL_LINES).max(0), false),
            WHEEL_DOWN => (self.top, self.follow) = (self.top + WHEEL_LINES, false),
            0 => {
                self.err.clear();
                let Some(line) = self.shown.get(&m.y) else { return };
                if line.item >= 0 && self.moved {
                    return; // the row under the pointer is not the one on screen: the click is dropped
                }
                let item = line.item;
                let act = line
                    .hits
                    .iter()
                    .find(|hit| m.x >= hit.x0 && m.x <= hit.x1)
                    .map(|hit| Rc::clone(&hit.act));
                if item >= 0 {
                    self.selected = clamp_index(item, self.state.projects.len() as i64);
                }
                if let Some(act) = act {
                    act(self);
                }
            }
            _ => {}
        }
    }

    /// help_keys are the home's keys for the ? popup. Labels are the app's buttons where it has
    /// one; the rest are placeholders that need specified copy.
    pub fn help_keys(&self) -> Vec<[String; 2]> {
        key_pairs(&[
            ["j  k", "Select row"],
            ["←  →  Tab", "Select action"],
            ["Enter", "Press"],
            ["n", "New session"],
            ["l", "Log names"],
            ["e", "Rename"],
            ["x  Backspace", "Remove"],
            ["a", "Add project"],
            ["u", "From URL…"],
            ["r", "Re-check"],
            ["PgUp  PgDn", "Scroll"],
            ["?", "Help"],
            ["q", "Quit"],
        ])
    }

    /// frame is the home without its popup, rows rows of at most cols cells: the header and the
    /// banner, the projects scrolled to the selected one, and in a pane tall enough for them the
    /// toast line and the status bar on the last two rows.
    pub fn frame(&mut self, rows: i64, cols: i64) -> Vec<String> {
        self.moved = false;
        self.selected = clamp_index(self.selected, self.state.projects.len() as i64);
        let (head, body) = (self.head_lines(cols), self.body_lines(cols));
        let (head_n, body_n) = (head.len() as i64, body.len() as i64);
        let footer = rows >= head_n + 3;
        let mut room = (rows - head_n).max(1);
        if footer {
            room = rows - head_n - 2;
        }
        if self.follow {
            let (mut first, mut last) = (-1_i64, -1_i64);
            for (i, line) in body.iter().enumerate() {
                if line.item == self.selected {
                    if first < 0 {
                        first = i as i64;
                    }
                    last = i as i64;
                }
            }
            if first < 0 {
            } else if self.selected == 0 && last < room {
                // the first project shows from the top
                self.top = 0;
            } else if first < self.top {
                self.top = first;
            } else if last >= self.top + room {
                self.top = first.min(last - room + 1).max(0);
            }
            self.follow = false;
        }
        self.top = self.top.min(body_n - room).max(0);
        self.body_rows = room;

        let mut lines: Vec<HomeLine<CloudHomeAct>> = head;
        let end = body_n.min(self.top + room);
        if self.top < end {
            lines.extend(body.into_iter().skip(self.top as usize).take((end - self.top) as usize));
        }
        if footer {
            while (lines.len() as i64) < rows - 2 {
                lines.push(plain_line(""));
            }
            let mut notice = String::new();
            if !self.toast.is_empty() {
                notice = format!("{SGR_BOLD}{}{SGR_RESET}", clip(&sanitize(&self.toast), cols));
            } else if !self.err.is_empty() {
                notice = format!("{}{}{SGR_RESET}", *SGR_RED, clip(&sanitize(&self.err), cols));
            }
            lines.push(plain_line(&notice));
            lines.push(self.status_bar(cols));
        }
        while (lines.len() as i64) < rows {
            lines.push(plain_line(""));
        }
        if lines.len() as i64 > rows {
            lines.truncate(rows.max(0) as usize);
        }
        self.shown = HashMap::new();
        let mut frame = Vec::with_capacity(lines.len());
        for (i, line) in lines.into_iter().enumerate() {
            // A row the layout couldn't fit is cut as plain text and loses its buttons.
            let line = if cell_width(&strip_sgr(&line.text)) > cols {
                HomeLine { text: clip(&strip_sgr(&line.text), cols), item: line.item, hits: Vec::new() }
            } else {
                line
            };
            frame.push(line.text.clone());
            self.shown.insert(i as i64 + 1, line);
        }
        frame
    }

    /// status_bar holds Help at its right, as the other viewers' do.
    pub fn status_bar(&self, cols: i64) -> HomeLine<CloudHomeAct> {
        const HELP: &str = "Help";
        let mut line = plain_line("");
        if cols < HELP.len() as i64 {
            return line;
        }
        line.text = " ".repeat((cols - HELP.len() as i64) as usize);
        line.button(
            &format!("{SGR_UNDER}{HELP}{SGR_RESET}"),
            Some(home_act(|h: &mut CloudHome| h.help = true)),
        );
        line
    }

    // Rust only: the open sheet, run with the home.

    /// new_sheet_id is the id for a sheet about to open.
    pub fn new_sheet_id(&mut self) -> i64 {
        self.last_sheet_id += 1;
        self.last_sheet_id
    }

    /// show_sheet makes s, whose id is id, the open sheet (Go's `h.sheet = s`).
    pub fn show_sheet(&mut self, id: i64, s: Box<dyn CloudSheet<CloudHome>>) {
        self.sheet = Some(s);
        self.sheet_id = id;
        self.sheet_jobs.clear();
    }

    /// sheet_is reports whether the sheet with this id is the open one (Go's `h.sheet == s`),
    /// also while it is out of its slot to run.
    pub fn sheet_is(&self, id: i64) -> bool {
        id != 0 && self.sheet_id == id
    }

    /// with_sheet runs f on the open sheet, taken out of its slot, with the home. The sheet goes
    /// back unless it closed or another opened meanwhile; then the answers that came for it
    /// while it was out run on it.
    pub fn with_sheet(&mut self, f: impl FnOnce(&mut dyn CloudSheet<CloudHome>, &mut CloudHome)) {
        let Some(mut s) = self.sheet.take() else { return };
        let id = self.sheet_id;
        f(&mut *s, self);
        self.put_back(id, s);
    }

    /// to_sheet runs f on the sheet with this id, an S, if it is still open: at once, or once it
    /// is back in its slot. An answer for a sheet that closed is dropped (Go ran it on the closed
    /// sheet, where nothing showed it).
    pub fn to_sheet<S: CloudSheet<CloudHome> + 'static>(
        &mut self,
        id: i64,
        f: impl FnOnce(&mut S, &mut CloudHome) + 'static,
    ) {
        if !self.sheet_is(id) {
            return;
        }
        let job: SheetJob = Box::new(move |s, h| {
            if let Some(s) = s.as_any_mut().downcast_mut::<S>() {
                f(s, h);
            }
        });
        match self.sheet.take() {
            Some(mut s) => {
                job(&mut *s, self);
                self.put_back(id, s);
            }
            None => self.sheet_jobs.push(job),
        }
    }
}

impl CloudHome {
    /// put_back returns the sheet with this id to its slot after it ran, unless it closed or
    /// another opened meanwhile, and runs the answers that came for it while it was out (Rust
    /// only).
    fn put_back(&mut self, id: i64, mut s: Box<dyn CloudSheet<CloudHome>>) {
        loop {
            if self.sheet_id != id || self.sheet.is_some() {
                return;
            }
            if self.sheet_jobs.is_empty() {
                self.sheet = Some(s);
                return;
            }
            for job in std::mem::take(&mut self.sheet_jobs) {
                job(&mut *s, self);
                if self.sheet_id != id {
                    return;
                }
            }
        }
    }
}

/// guard_of reaches the home's PressGuard (Rust only).
fn guard_of(h: &mut CloudHome) -> &mut PressGuard<CloudHome> {
    &mut h.guard
}

/// call_none makes a call whose result is not read (Go's call with a nil out): only its error
/// counts (Rust only).
fn call_none(call: &CallFn, method: &str, params: serde_json::Value, timeout: Duration) -> Res<()> {
    call_with::<Ignore>(call, method, params, timeout).map(|_| ())
}

pub const HUSH_TIME: Duration = Duration::from_millis(700);

pub fn remove_key(id: &str) -> String {
    format!("remove:{id}")
}

impl Screen for CloudHome {
    fn handle_event(&mut self, ev: Event) {
        match ev.topic.as_str() {
            CLOUD_STATE_TOPIC => {
                if let Ok(st) = ev.decode::<CloudState>() {
                    self.apply(st);
                }
            }
            "events.dropped" => {
                // The skipped update may have been the latest state: fetch it.
                if let Ok(note) = ev.decode::<DroppedNote>()
                    && note.topic == CLOUD_STATE_TOPIC
                {
                    self.fetch();
                }
            }
            _ => {}
        }
    }

    fn handle_key(&mut self, k: &[u8]) -> bool {
        if k == [0x03] {
            return true;
        }
        self.auth_until = add_duration((self.cloud_calls.now)(), AUTH_POLL_FOR); // someone is here: keep watching for the login
        self.watch_auth();
        if let Some(mut m) = parse_mouse(k) {
            if m.press && m.button == 0 {
                self.guard.drop();
                if self.close_hit(m) {
                    return true;
                }
            }
            m.y -= self.pad(); // the home's rows start under the close button
            self.mouse(m);
            return false;
        }
        let now = (self.cloud_calls.now)();
        PressGuard::note(self, guard_of, k, now); // a sheet's keys too: Enter held past its close is still held
        if self.help {
            if is_esc(k) || is_enter(k) || k == b"q" || k == b"?" {
                self.help = false;
            }
            return false;
        }
        if self.sheet.is_some() {
            self.with_sheet(|s, h| s.key(h, k));
            return false;
        }
        // Keys still arriving from a sheet that closed on its own (a project validated while the
        // user typed) don't act on the home.
        if (self.cloud_calls.now)() < self.quiet_until {
            return false;
        }
        self.err.clear(); // any key dismisses the last failure
        if let Some(nav) = decode_nav(k)
            && (nav.dir == "left" || nav.dir == "right")
        {
            if nav.dir == "left" {
                self.move_action(-1);
            } else {
                self.move_action(1);
            }
            return false;
        }
        let after = Rc::clone(&self.cloud_calls.after);
        if is_page_up(k) {
            self.move_(-(self.body_rows / 3).max(1));
        } else if is_page_down(k) {
            self.move_((self.body_rows / 3).max(1));
        } else if is_up(k) {
            self.move_(-1);
        } else if is_down(k) {
            self.move_(1);
        } else if is_esc(k) {
            if self.popup {
                return true;
            }
        } else if is_enter(k) {
            if self.state.projects.is_empty() {
                PressGuard::press(self, guard_of, &*after, |h: &mut CloudHome| h.open_add_sheet());
            } else {
                let act = self.press_row(self.action);
                PressGuard::press(self, guard_of, &*after, act);
            }
        } else if k == b"\x1b[Z" {
            // Shift-Tab
            self.move_action(-1);
        } else if k.len() != 1 {
        } else {
            match k[0] {
                b'\t' => self.move_action(1),
                b'q' => return true,
                b'n' => self.press(self.selected, ACTION_NEW_SESSION),
                b'l' => self.press(self.selected, ACTION_LOG_NAMES),
                b'e' => self.press(self.selected, ACTION_RENAME),
                b'x' | 0x7f | 0x08 => {
                    let act = self.press_row(ACTION_REMOVE);
                    PressGuard::press(self, guard_of, &*after, act);
                }
                b'a' => self.open_add_sheet(),
                b'u' => self.open_url_sheet(),
                b'r' => self.detect(),
                b'?' => self.help = true,
                _ => {}
            }
        }
        false
    }

    fn draw(&mut self) {
        let (rows, cols) = term_size();
        let mut frame = self.frame((rows - self.pad()).max(1), cols);
        if self.popup {
            // The close button at the top right, a row down and a cell in from the border as in the
            // other popups.
            let mut button = String::new();
            (self.close_x0, self.close_x1) = (0, 0);
            let w = cols - ESC_CLOSE.len() as i64 - 1;
            if w >= 0 {
                (self.close_x0, self.close_x1) = (w + 1, w + ESC_CLOSE.len() as i64);
                button = " ".repeat(w as usize) + &close_button(ESC_CLOSE);
            }
            let mut with_button = vec![String::new(), button, String::new()];
            with_button.extend(frame);
            frame = with_button;
        }
        if self.help {
            let box_ = keys_box(&self.help_keys(), rows, cols);
            if let Some(first) = box_.first() {
                let left = ((cols - cell_width(&strip_sgr(first))) / 2).max(0);
                frame = overlay(frame, &box_, ((rows - box_.len() as i64) / 2).max(0), left);
            } else {
                self.help = false; // no room to draw it: it is closed, not left holding the keys unseen
            }
        } else if self.sheet.is_some() {
            let mut drawn = (Vec::new(), 0, 0);
            self.with_sheet(|s, h| drawn = s.box_(h, rows, cols));
            let (box_, top, left) = drawn;
            if !box_.is_empty() {
                frame = overlay(frame, &box_, top, left);
            }
        }
        if self.popup {
            frame = panel_frame(frame, rows, cols);
        }
        paint_rows(&frame);
    }

    /// leave has nothing to release on exit: the connection closing ends the subscription.
    fn leave(&mut self, wait: bool) {
        self.gone = true;
        if wait {
            return;
        }
        let call = Arc::clone(&self.cloud_calls.call);
        self.cloud_calls.clone().spawn_on(self, move || {
            let _ = call_none(
                &call,
                "events.unsubscribe",
                serde_json::json!({ "topics": [CLOUD_STATE_TOPIC] }),
                TEARDOWN_TIMEOUT,
            );
            Box::new(|_: &mut CloudHome| {})
        });
    }
}

/// home_act makes a closure a CloudHomeAct (Rust only: Rc::new alone doesn't coerce it).
fn home_act(f: impl Fn(&mut CloudHome) + 'static) -> CloudHomeAct {
    Rc::new(f)
}

#[cfg(test)]
mod call_none_tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::sync::Arc;
    use std::thread;

    use super::*;

    /// A reply with no "result" key is no error for a call whose result is not read (Go's
    /// CallTimeout with a nil out skips decoding).
    #[test]
    fn call_none_accepts_a_reply_without_result() {
        let (near, far) = UnixStream::pair().unwrap();
        let c = Client::from_stream(near).unwrap();
        thread::spawn(move || {
            let mut out = far.try_clone().unwrap();
            for line in BufReader::new(far).lines() {
                let Ok(line) = line else { break };
                let Ok(req) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
                let reply = serde_json::json!({"jsonrpc": "2.0", "id": req["id"]});
                if out.write_all(format!("{reply}\n").as_bytes()).is_err() {
                    break;
                }
            }
        });
        let call: CallFn = Arc::new(move |m, p, t| c.call_raw(m, p, t));
        for m in ["cloud.setDisplayName", "cloud.removeProject", "cloud.refreshAuth", "cloud.detect"] {
            let err = call_none(&call, m, serde_json::json!({"id": "p"}), CALL_TIMEOUT).err();
            assert!(err.is_none(), "{m} err={err:?}");
        }
    }
}
