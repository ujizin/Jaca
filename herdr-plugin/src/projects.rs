//! Port of projects.go.
//!
//! The Projects pane (the app's ProjectsAreaView and ProjectsModel): the projects Claude Code
//! has run in and the folders the user added, each opening to its checkouts, with the app's
//! actions on them. Everything it lists comes from jacad's retained projects.state topic.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::*;

/// AUTO_REFRESH_TTL is ProjectsModel.autoRefreshTTL: a scan older than this is redone on open.
pub const AUTO_REFRESH_TTL: Duration = Duration::from_secs(30);

// The view modes, with the values the app stores (ProjectsViewMode).
pub const MODE_TREE: &str = "tree";
pub const MODE_LIST: &str = "list";

/// The actions of a row (Go's untyped iota group actToggle … actMenu).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowAct {
    /// open or close a project
    ActToggle,
    /// Open in Finder
    ActFinder,
    /// Open in Zed
    ActZed,
    /// Copy name
    ActCopy,
    /// Cache & worktree actions
    ActActions,
    /// Open in Herdr
    ActHerdr,
    /// Remove (a folder the user added)
    ActRemove,
    /// the row menu
    ActMenu,
}

/// ProjectsAct is what a click, a key or a menu item does in the Projects pane: Go's `func()`
/// closures over the viewer, given the viewer when they run. The A of the pane's HomeLine,
/// HomeButton, HomeHit, MenuItem and PopupMenu. The guard is PressGuard<ProjectsViewer> (ui.rs:
/// PressGuard is generic over its owner).
pub type ProjectsAct = Rc<dyn Fn(&mut ProjectsViewer)>;

/// ProjRow is one row the cursor moves over: a project, or a checkout of an open project.
#[derive(Debug, Clone, Default)]
pub struct ProjRow {
    /// what the row is, so a press that waits finds it again
    pub key: String,
    pub project: ProjectRow,
    pub checkout: CheckoutRow,
    pub is_checkout: bool,
    pub depth: i64,
    /// the projects nested under a project (Tree)
    pub children: i64,
}

pub fn project_key(path: &str) -> String {
    format!("p:{path}")
}

pub fn checkout_key(project: &str, checkout: &str) -> String {
    format!("c:{project}\x00{checkout}")
}

/// ProjectsViewer is the pane's one screen.
pub struct ProjectsViewer {
    pub p: Pane,
    pub me: Weak<RefCell<ProjectsViewer>>,
    /// Go's embedded cloudCalls: the clock and the calls to jacad, replaced in tests.
    pub calls: Calls<ProjectsViewer>,
    /// post runs f on the pane's loop from a call still in flight (a launch's progress). Any
    /// thread may call it; it returns once the loop has taken f, so the progress shows before
    /// the call's own result. Replaced in tests.
    pub post: Arc<dyn Fn(Then<ProjectsViewer>) + Send + Sync>,

    pub state: ProjectsState,
    /// a projects.state has arrived
    pub loaded: bool,

    /// MODE_TREE or MODE_LIST
    pub mode: String,
    /// the open projects, by path
    pub expanded: HashMap<String, bool>,
    pub rows: Vec<ProjRow>,

    pub selected: i64,
    /// the first body line drawn
    pub top: i64,
    pub follow: bool,
    /// an event changed the rows since they were drawn
    pub moved: bool,

    // The size scan's answer, held for the pane's lifetime as the app holds it for a launch.
    pub size_approved: bool,
    pub size_declined: bool,
    pub seen_generation: i64,

    /// Herdr is there to launch in
    pub herdr: bool,
    /// the Zed app, "" when it is not installed
    pub zed: String,
    /// the Claude command, "" until it is configured
    pub herdr_command: String,
    pub herdr_configured: bool,
    /// the folder chooser is open
    pub choosing: bool,

    /// the buttons waiting for their second press
    pub armed: HashMap<String, GoTime>,
    /// so a held key doesn't press over and over
    pub guard: PressGuard<ProjectsViewer>,
    /// until then keys are ignored: a sheet closed by itself
    pub quiet_until: GoTime,
    pub toast: String,
    pub toast_until: GoTime,
    /// why the last call failed
    pub err: String,
    pub help: bool,
    /// The open sheet. While one of its methods runs it is out of here (the CloudSheet
    /// contract): run it with run_sheet.
    pub sheet: Option<Box<dyn CloudSheet<ProjectsViewer>>>,
    pub menu: Option<PopupMenu<ProjectsAct>>,
    pub snack: Snackbar,

    // As last drawn, for the mouse.
    /// by screen row (1-based)
    pub shown: HashMap<i64, HomeLine<ProjectsAct>>,
    pub body_rows: i64,

    // Rust only: the sheet run_sheet has taken out of `sheet` while it runs (its address, to
    // tell it from another), whether it closed itself meanwhile, and the presses for it that
    // came while it was out, run once it is back.
    sheet_out: Option<*const ()>,
    sheet_closed: bool,
    sheet_later: Vec<ProjectsAct>,
    // Rust only: bumped by each open_menu, so a press that waits can tell the menu it was
    // made in (Go compares the menu's pointer).
    menu_id: u64,
}

/// run_projects_pane is the Projects pane.
///
/// Keys: j/k or arrows move, Enter or Space opens and closes a project (on a checkout, the row
/// menu), Left/Right close and open, o opens the folder in Finder, z in Zed, y copies a
/// checkout's name, c opens its cache and worktree actions, h opens it in Herdr, x or
/// Backspace removes a folder the user added (press twice to confirm, as in the app), m or a
/// right click opens the row menu, a adds a folder, r rescans, t switches Tree and List, s
/// opens the Herdr settings, C, N and S answer the disk usage bar, ? shows the keys, q quits.
pub fn run_projects_pane() -> i32 {
    let c = match dial() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("jaca: {err}");
            return 1;
        }
    };
    std::thread::spawn(send_right_clicks_to_pane);
    std::thread::spawn(|| name_own_tab(PROJECTS_TAB_NAME));
    let code = run_pane(Arc::clone(&c), |p| -> ScreenRef { new_projects_viewer(p) });
    c.close();
    code
}

/// PROJECTS_TAB_NAME is the pane's tab, named like the Gradle and Xcode ones.
pub const PROJECTS_TAB_NAME: &str = "Projects - Jaca";

/// OWN_TAB_ENV is set by whoever opens a pane in a tab of its own (the key binding in the README)
/// and wants the tab named after it. A pane opened beside others leaves their tab's name alone.
pub const OWN_TAB_ENV: &str = "JACA_HERDR_OWN_TAB";

/// name_own_tab renames the tab the pane runs in and switches to it, when it was opened in one of
/// its own.
pub fn name_own_tab(name: &str) {
    // os.Getenv keeps the bytes as they are: a value need not be UTF-8.
    let tab = std::env::var_os("HERDR_TAB_ID").unwrap_or_default();
    if std::env::var_os(OWN_TAB_ENV).unwrap_or_default().is_empty() || tab.is_empty() {
        return;
    }
    // exec.Command looks herdr up in $PATH; a failed lookup makes both Runs fail without running.
    let herdr = herdr_program(&env_or_os("HERDR_BIN_PATH", "herdr"));
    if let Ok(herdr) = &herdr {
        let _ = prj_quiet_command(herdr).arg("tab").arg("rename").arg(&tab).arg(name).status();
    }
    // The --focus of a key binding's command does not last: Herdr puts the focus back where the
    // key was pressed once the command returns. Asked for again a moment later, it holds.
    std::thread::sleep(Duration::from_millis(150));
    if let Ok(herdr) = &herdr {
        let _ = prj_quiet_command(herdr).arg("tab").arg("focus").arg(&tab).status();
    }
}

/// new_projects_viewer is the live screen: build_projects_viewer with the pane's calls, then it
/// looks for Herdr, reads the settings and opens.
pub fn new_projects_viewer(p: &Pane) -> Rc<RefCell<ProjectsViewer>> {
    let v = new_screen(|me: Weak<RefCell<ProjectsViewer>>| {
        build_projects_viewer(p, new_cloud_calls(p, me.clone()), me)
    });
    {
        let mut v = v.borrow_mut();
        v.herdr = under_herdr();
        v.load_settings();
        v.open();
    }
    v
}

/// build_projects_viewer is the viewer before it asks jacad, or this Mac, for anything.
///
/// Live, it runs inside new_screen, which gives `me`; tests build one by value with their own
/// calls, the quit pane and `Weak::new()`, and replace `post`.
pub fn build_projects_viewer(
    p: &Pane,
    calls: Calls<ProjectsViewer>,
    me: Weak<RefCell<ProjectsViewer>>,
) -> ProjectsViewer {
    ProjectsViewer {
        p: p.clone(),
        me: me.clone(),
        calls,
        post: post_relay(p, me),
        state: ProjectsState::default(),
        loaded: false,
        mode: MODE_TREE.to_string(),
        expanded: HashMap::new(),
        rows: Vec::new(),
        selected: 0,
        top: 0,
        follow: true,
        moved: false,
        size_approved: false,
        size_declined: false,
        seen_generation: 0,
        herdr: false,
        zed: String::new(),
        herdr_command: String::new(),
        herdr_configured: false,
        choosing: false,
        armed: HashMap::new(),
        guard: PressGuard::default(),
        quiet_until: go_zero_time(),
        toast: String::new(),
        toast_until: go_zero_time(),
        err: String::new(),
        help: false,
        sheet: None,
        menu: None,
        snack: Snackbar::default(),
        shown: HashMap::new(),
        body_rows: 0,
        sheet_out: None,
        sheet_closed: false,
        sheet_later: Vec::new(),
        menu_id: 0,
    }
}

/// post_relay is the live `post`: what it is given goes to the pane's loop, run there with the
/// viewer behind `me`, one at a time and in order. Each call returns once the loop has run f, or
/// once the pane has quit.
fn post_relay(
    p: &Pane,
    me: Weak<RefCell<ProjectsViewer>>,
) -> Arc<dyn Fn(Then<ProjectsViewer>) + Send + Sync> {
    type Post = (Then<ProjectsViewer>, crossbeam_channel::Sender<()>);
    // arm waits off the loop for the next f and runs it on the loop, then waits for the one after.
    fn arm(p: &Pane, me: Weak<RefCell<ProjectsViewer>>, rx: crossbeam_channel::Receiver<Post>) {
        let (next_p, next_rx) = (p.clone(), rx.clone());
        p.go(
            move || rx.recv().ok(),
            move |posted: Option<Post>| {
                if let Some((f, ran)) = posted {
                    with_mut(&me, f);
                    let _ = ran.send(());
                    arm(&next_p, me, next_rx);
                }
            },
        );
    }
    let (tx, rx) = crossbeam_channel::unbounded::<Post>();
    arm(p, me, rx);
    Arc::new(move |f: Then<ProjectsViewer>| {
        let (ran_tx, ran_rx) = crossbeam_channel::bounded::<()>(1);
        if tx.send((f, ran_tx)).is_ok() {
            // Err once the pane has quit: f is dropped with its reply channel.
            let _ = ran_rx.recv();
        }
    })
}

/// What projects.clearCache answers (null: already cleaning, or the checkout is gone).
#[derive(Default, Deserialize)]
#[serde(default)]
struct ClearCacheOutcome {
    #[serde(rename = "name")]
    name: String,
    #[serde(rename = "freedMB")]
    freed_mb: i64,
    #[serde(rename = "error")]
    error: Option<String>,
}

/// What projects.deleteWorktree answers (null: the checkout is gone, or is the main one).
#[derive(Default, Deserialize)]
#[serde(default)]
struct DeleteWorktreeOutcome {
    #[serde(rename = "name")]
    name: String,
    #[serde(rename = "ok")]
    ok: bool,
    #[serde(rename = "stderr")]
    stderr: String,
}

impl ProjectsViewer {
    // --- Rust only: the promoted methods of Go's embedded cloudCalls and pressGuard use. ---

    /// now is the clock (Go's promoted `v.now()`).
    pub fn now(&self) -> GoTime {
        (self.calls.now)()
    }

    /// wall_now is `v.now()` where Go compares it with a date from jacad: Go's Sub then reads the
    /// wall clock, as that date has no monotonic reading.
    pub fn wall_now(&self) -> GoTime {
        (self.calls.wall)()
    }

    /// after runs f with the viewer once d has passed (Go's promoted `v.after`).
    pub fn after(&self, d: Duration, f: impl FnOnce(&mut ProjectsViewer) + 'static) {
        self.calls.after_on(d, f);
    }

    /// spawn runs work off the loop and what it returns on the loop, with the viewer (Go's
    /// promoted `v.spawn`).
    pub fn spawn(&mut self, work: impl FnOnce() -> Then<ProjectsViewer> + Send + 'static) {
        let calls = self.calls.clone();
        calls.spawn_on(self, work);
    }

    /// guarded is Go's `v.guard.press(v.after, act)`: act runs through the guard, at once for a
    /// first press, after the wait for a second one, never for a repeat.
    pub fn guarded(&mut self, act: ProjectsAct) {
        let after = Rc::clone(&self.calls.after);
        PressGuard::press(self, guard_of, &*after, move |v: &mut ProjectsViewer| act(v));
    }

    /// run_sheet runs f on the open sheet, taken out of `sheet` while f runs (the CloudSheet
    /// contract). Afterwards it goes back, unless it closed itself (close_sheet) or another sheet
    /// opened meanwhile; then the presses for it that came while it was out run (on_sheet).
    /// None when no sheet is open, or one is already out.
    pub fn run_sheet<R>(
        &mut self,
        f: impl FnOnce(&mut dyn CloudSheet<ProjectsViewer>, &mut ProjectsViewer) -> R,
    ) -> Option<R> {
        let mut s = self.sheet.take()?;
        self.sheet_out = Some(sheet_addr(&*s));
        self.sheet_closed = false;
        let r = f(&mut *s, self);
        self.sheet_out = None;
        if !self.sheet_closed && self.sheet.is_none() {
            self.sheet = Some(s);
            for act in std::mem::take(&mut self.sheet_later) {
                act(self);
            }
        } else {
            self.sheet_later.clear();
        }
        self.sheet_closed = false;
        Some(r)
    }

    /// on_sheet is a viewer action that runs act on the open sheet if it is still the S with
    /// this id: Go's `if s.v.sheet == cloudSheet(s) { act() }` in the sheets' press. Run while
    /// that sheet is out (a first press acts at once, inside the sheet's key), it waits in
    /// sheet_later until run_sheet puts the sheet back.
    pub fn on_sheet<S: ProjectsSheet>(id: u64, act: ProjectsSheetAct<S>) -> ProjectsAct {
        Rc::new(move |v: &mut ProjectsViewer| {
            if v.sheet_out.is_some() {
                v.sheet_later.push(ProjectsViewer::on_sheet::<S>(id, Rc::clone(&act)));
                return;
            }
            let act = Rc::clone(&act);
            v.run_sheet(move |s, v| {
                if let Some(s) = s.as_any_mut().downcast_mut::<S>()
                    && s.sheet_id() == id
                {
                    act(s, v);
                }
            });
        })
    }

    // --- The methods of Go's projectsViewer. ---

    /// load_settings reads what the pane shares with the app: the view mode and the Claude
    /// command.
    pub fn load_settings(&mut self) {
        let (mode, set, _) = read_default(VIEW_MODE_KEY);
        if set && (mode == MODE_TREE || mode == MODE_LIST) {
            self.mode = mode;
        }
        let (command, set, read) = read_default(HERDR_COMMAND_KEY);
        self.take_herdr_command(&command, set, read);
    }

    /// take_herdr_command takes a read of the stored Claude command. One that could not be read
    /// leaves what the pane knows and counts as configured, so the pane neither asks for the
    /// command again nor writes the default over one it could not see.
    pub fn take_herdr_command(&mut self, command: &str, set: bool, read: bool) {
        if !read {
            self.herdr_configured = true;
            if self.herdr_command.is_empty() {
                self.herdr_command = DEFAULT_HERDR_COMMAND.to_string();
            }
        } else if set {
            (self.herdr_command, self.herdr_configured) = (command.to_string(), true);
        } else {
            (self.herdr_command, self.herdr_configured) = (String::new(), false);
        }
    }

    /// with_herdr_command reads the stored command again, off the loop, before a sheet that shows
    /// or uses it opens: the app may have changed it since the pane started.
    pub fn with_herdr_command(&mut self, open: Then<ProjectsViewer>) {
        self.spawn(move || {
            let (command, set, read) = read_default(HERDR_COMMAND_KEY);
            Box::new(move |v: &mut ProjectsViewer| {
                v.take_herdr_command(&command, set, read);
                if v.sheet.is_none() && v.menu.is_none() && !v.help {
                    open(v);
                }
            })
        });
    }

    /// open subscribes to projects.state, which is retained, so the current state arrives at
    /// once, and looks for Zed.
    pub fn open(&mut self) {
        let call = Arc::clone(&self.calls.call);
        self.spawn(move || {
            let r = prj_call_none(
                &call,
                "events.subscribe",
                serde_json::json!({ "topics": [PROJECTS_TOPIC] }),
                CALL_TIMEOUT,
            );
            Box::new(move |v: &mut ProjectsViewer| v.failed(&r))
        });
        self.spawn(|| {
            let app = detect_zed();
            Box::new(move |v: &mut ProjectsViewer| v.zed = app)
        });
    }

    pub fn fetch(&mut self) {
        let call = Arc::clone(&self.calls.call);
        self.spawn(move || {
            let r = call(PROJECTS_TOPIC, serde_json::Value::Null, SYNC_TIMEOUT);
            Box::new(move |v: &mut ProjectsViewer| {
                let raw = match r {
                    Err(err) => {
                        v.fail(&err);
                        return;
                    }
                    Ok(raw) => raw,
                };
                // A null result is Go's RawMessage "null": an empty state.
                let text = raw.map_or_else(|| "null".to_string(), |raw| raw.get().to_string());
                if let Ok(st) = decode_projects_state(text.as_bytes()) {
                    v.apply(st);
                }
            })
        });
    }

    /// apply takes a new state (ProjectsModel.apply). The cursor stays on the row it was on, an
    /// open actions sheet closes when its checkout is gone, and with sizes approved a new scan
    /// generation asks for the sizes of the new set of checkouts.
    pub fn apply(&mut self, st: ProjectsState) {
        let first = !self.loaded;
        let at = self.key_at(self.selected);
        let before = self.row_keys();
        let scan_generation = st.scan_generation;
        (self.state, self.loaded) = (st, true);
        self.rebuild();
        // Rows that changed place are drawn at the next tick: until then a click is not for them.
        self.moved = self.moved || before != self.row_keys();
        self.reselect(&at);

        let new_scan = scan_generation != self.seen_generation;
        self.seen_generation = scan_generation;
        if new_scan && self.size_approved {
            self.request_sizes();
        }
        let actions = self
            .sheet
            .as_mut()
            .and_then(|s| s.as_any_mut().downcast_mut::<ActionsSheet>())
            .map(|a| (a.project.clone(), a.checkout.clone()));
        if let Some((project, checkout)) = actions
            && self.checkout_of(&project, &checkout).is_none()
        {
            self.sheet = None;
            self.hush();
        }
        if first && self.should_auto_refresh() {
            self.refresh();
        }
    }

    pub fn row_keys(&self) -> Vec<String> {
        self.rows.iter().map(|row| row.key.clone()).collect()
    }

    pub fn key_at(&self, i: i64) -> String {
        usize::try_from(i).ok().and_then(|i| self.rows.get(i)).map(|row| row.key.clone()).unwrap_or_default()
    }

    /// reselect puts the cursor back on the row named key, or keeps it inside the rows.
    pub fn reselect(&mut self, key: &str) {
        self.selected = clamp_index(self.selected, self.rows.len() as i64);
        if let Some(i) = self.rows.iter().position(|row| row.key == key) {
            self.selected = i as i64;
        }
    }

    /// rebuild lays the projects out as rows per the view mode: a project, then, while it is
    /// open, the projects nested under it and its checkouts (ProjectNodeView).
    pub fn rebuild(&mut self) {
        let nodes = if self.mode == MODE_TREE {
            project_tree(&self.state.projects)
        } else {
            project_flat(&self.state.projects)
        };
        fn add(rows: &mut Vec<ProjRow>, expanded: &HashMap<String, bool>, node: &ProjectNode, depth: i64) {
            let p = &node.project;
            rows.push(ProjRow {
                key: project_key(&p.path),
                project: p.clone(),
                depth,
                children: node.children.len() as i64,
                ..Default::default()
            });
            if !expanded.get(&p.path).copied().unwrap_or(false) {
                return;
            }
            for child in &node.children {
                add(rows, expanded, child, depth + 1);
            }
            for c in &p.checkouts {
                rows.push(ProjRow {
                    key: checkout_key(&p.path, &c.path),
                    project: p.clone(),
                    checkout: c.clone(),
                    is_checkout: true,
                    depth: depth + 1,
                    children: 0,
                });
            }
        }
        let mut rows = Vec::new();
        for node in &nodes {
            add(&mut rows, &self.expanded, node, 0);
        }
        self.rows = rows;
    }

    /// relayout rebuilds the rows after the user changed what shows, keeping the cursor's row.
    pub fn relayout(&mut self) {
        let at = self.key_at(self.selected);
        self.rebuild();
        self.reselect(&at);
        self.follow = true;
    }

    /// is_first_load and has_no_data are ProjectsModel's: the loader shows only for a first scan
    /// with nothing to draw yet.
    pub fn is_first_load(&self) -> bool {
        self.state.projects.is_empty() && self.state.is_refreshing && !self.state.has_completed_scan
    }

    pub fn has_no_data(&self) -> bool {
        self.state.projects.is_empty()
    }

    pub fn should_auto_refresh(&self) -> bool {
        is_zero_time(&self.state.last_refresh)
            || sub_time(&self.wall_now(), &self.state.last_refresh)
                > chrono::TimeDelta::from_std(AUTO_REFRESH_TTL).unwrap_or(chrono::TimeDelta::MAX)
    }

    pub fn needs_size_approval(&self) -> bool {
        !self.size_approved && !self.size_declined && self.state.sizable_checkouts() > 0
    }

    /// refresh is the app's "Rescan projects". Progress arrives on projects.state.
    pub fn refresh(&mut self) {
        if self.state.is_refreshing {
            return;
        }
        self.state.is_refreshing = true;
        let call = Arc::clone(&self.calls.call);
        self.spawn(move || {
            let r = prj_call_none(&call, "projects.refresh", serde_json::Value::Null, CALL_TIMEOUT);
            Box::new(move |v: &mut ProjectsViewer| {
                if r.is_err() {
                    // jacad refused the call: nothing is refreshing.
                    v.state.is_refreshing = false;
                    v.failed(&r);
                }
            })
        });
    }

    pub fn request_sizes(&mut self) {
        let call = Arc::clone(&self.calls.call);
        self.spawn(move || {
            let r = prj_call_none(&call, "projects.computeSizes", serde_json::Value::Null, CALL_TIMEOUT);
            Box::new(move |v: &mut ProjectsViewer| v.failed(&r))
        });
    }

    /// approve_size_scan, decline_size_scan and cancel_size_scan are ProjectsModel's.
    pub fn approve_size_scan(&mut self) {
        self.size_declined = false;
        if self.size_approved {
            return;
        }
        self.size_approved = true;
        self.request_sizes();
    }

    pub fn decline_size_scan(&mut self) {
        self.size_declined = true;
        self.cancel_size_scan();
    }

    pub fn cancel_size_scan(&mut self) {
        self.state.is_computing_sizes = false;
        let call = Arc::clone(&self.calls.call);
        self.spawn(move || {
            let r = prj_call_none(&call, "projects.cancelSizes", serde_json::Value::Null, CALL_TIMEOUT);
            Box::new(move |v: &mut ProjectsViewer| v.failed(&r))
        });
    }

    /// set_mode switches Tree and List and stores the choice where the app reads it.
    pub fn set_mode(&mut self, mode: &str) {
        if mode == self.mode {
            return;
        }
        self.mode = mode.to_string();
        self.relayout();
        let mode = mode.to_string();
        self.spawn(move || {
            let r = write_default(VIEW_MODE_KEY, &mode);
            Box::new(move |v: &mut ProjectsViewer| v.failed(&r))
        });
    }

    pub fn toggle_mode(&mut self) {
        if self.mode == MODE_TREE {
            self.set_mode(MODE_LIST);
        } else {
            self.set_mode(MODE_TREE);
        }
    }

    pub fn toggle(&mut self, path: &str) {
        if self.expanded.get(path).copied().unwrap_or(false) {
            self.expanded.remove(path);
        } else {
            self.expanded.insert(path.to_string(), true);
        }
        self.relayout();
    }

    /// confirm is one press of the button named key: the first arms it for ARM_WINDOW and a
    /// second within that time confirms.
    pub fn confirm(&mut self, key: &str) -> bool {
        let now = self.now();
        // A second press waits before it gets here (PressGuard): what counts is when it was made.
        if let Some(until) = self.armed.get(key)
            && self.guard.pressed(now) < *until
        {
            self.armed.remove(key);
            return true;
        }
        self.armed.insert(key.to_string(), add_duration(now, ARM_WINDOW));
        self.after(ARM_WINDOW, |v: &mut ProjectsViewer| v.expire());
        self.after(ARM_WINDOW + key_repeat().wait(), |v: &mut ProjectsViewer| v.expire());
        false
    }

    pub fn is_armed(&self, key: &str) -> bool {
        self.armed.get(key).is_some_and(|until| self.now() < *until)
    }

    /// flash shows a toast for TOAST_LIFE. A new one replaces the one showing.
    pub fn flash(&mut self, msg: &str) {
        let msg = msg.split_whitespace().collect::<Vec<_>>().join(" "); // one line: git's stderr has several
        (self.toast, self.toast_until) = (msg, add_duration(self.now(), TOAST_LIFE));
        self.after(TOAST_LIFE, |v: &mut ProjectsViewer| v.expire());
    }

    /// expire drops the armed buttons and the toast whose time has passed.
    pub fn expire(&mut self) {
        let now = self.now();
        let wait = key_repeat().wait();
        self.armed.retain(|_, until| now < add_duration(*until, wait));
        if !self.toast.is_empty() && now >= self.toast_until {
            self.toast.clear();
        }
    }

    /// failed records why a call failed, for the line above the status bar. An Ok result (Go's
    /// nil error) leaves it.
    pub fn failed<T>(&mut self, r: &Res<T>) {
        if let Err(err) = r {
            self.fail(err);
        }
    }

    /// hush is for a sheet that closes by itself: the keys the user is still typing into it don't
    /// act on the rows.
    pub fn hush(&mut self) {
        self.quiet_until = add_duration(self.now(), HUSH_TIME);
    }

    /// close_sheet closes s if it is still the open sheet: the one out of `sheet` while it runs
    /// (it then stays out), or the one in it.
    pub fn close_sheet(&mut self, s: &mut dyn CloudSheet<ProjectsViewer>) {
        let addr = sheet_addr(s);
        if self.sheet_out == Some(addr) {
            self.sheet_closed = true;
        } else if self.sheet.as_deref().is_some_and(|open| sheet_addr(open) == addr) {
            self.sheet = None;
        }
        // A Delete worktree armed in the sheet does not outlive it, as the app's does not.
        if let Some(a) = s.as_any_mut().downcast_mut::<ActionsSheet>() {
            self.armed.remove(&delete_worktree_key(&a.checkout));
        }
    }

    /// add_folder is ProjectsModel.addFolder: the folder chooser, off the loop, then jacad.
    pub fn add_folder(&mut self) {
        if self.choosing {
            return;
        }
        self.choosing = true;
        let call = Arc::clone(&self.calls.call);
        self.spawn(move || {
            let mut added = false;
            let (path, mut err) = match choose_project_folder() {
                Ok(path) => (path, None),
                Err(err) => (String::new(), Some(err)),
            };
            if err.is_none() && !path.is_empty() {
                match call_with::<bool>(
                    &call,
                    "projects.addFolder",
                    serde_json::json!({ "path": path }),
                    CALL_TIMEOUT,
                ) {
                    Ok(a) => added = a,
                    Err(e) => err = Some(e),
                }
            }
            Box::new(move |v: &mut ProjectsViewer| {
                v.choosing = false;
                if let Some(err) = err {
                    v.fail(&err);
                } else if path.is_empty() {
                    // cancelled
                } else if added {
                    v.flash(&format!("Added {}", prj_path_base(&path)));
                } else {
                    v.flash("Already added");
                }
            })
        });
    }

    /// remove is one press of a project's Remove: the second within ARM_WINDOW takes the folder
    /// off the list (ProjectsModel.removeUserProject). The folder on disk stays.
    pub fn remove(&mut self, p: &ProjectRow) {
        if !p.is_user() || !self.confirm(&remove_project_key(&p.path)) {
            return;
        }
        let id = p.path.clone();
        let call = Arc::clone(&self.calls.call);
        self.spawn(move || {
            let r = call_with::<Option<String>>(
                &call,
                "projects.removeFolder",
                serde_json::json!({ "id": id }),
                CALL_TIMEOUT,
            );
            Box::new(move |v: &mut ProjectsViewer| {
                v.failed(&r);
                if let Ok(Some(name)) = r {
                    v.flash(&format!("Removed {name}"));
                }
            })
        });
    }

    /// patch_checkout changes a checkout in the state held, until jacad's next state replaces it.
    pub fn patch_checkout(&mut self, project: &str, checkout: &str, change: impl FnMut(&mut CheckoutRow)) {
        let mut change = change;
        for p in self.state.projects.iter_mut().filter(|p| p.path == project) {
            for c in p.checkouts.iter_mut().filter(|c| c.path == checkout) {
                change(c);
            }
        }
        let at = self.key_at(self.selected);
        self.rebuild();
        self.reselect(&at);
    }

    pub fn checkout_of(&self, project: &str, checkout: &str) -> Option<CheckoutRow> {
        self.state.project(project)?.checkout(checkout).cloned()
    }

    /// clear_cache cleans a checkout's build caches (ProjectsModel.clearCache).
    pub fn clear_cache(&mut self, project: &str, checkout: &str) {
        match self.checkout_of(project, checkout) {
            Some(c) if !c.cleaning => {}
            _ => return,
        }
        self.patch_checkout(project, checkout, |c| c.cleaning = true);
        let (project, checkout) = (project.to_string(), checkout.to_string());
        let call = Arc::clone(&self.calls.call);
        self.spawn(move || {
            let r = call_with::<Option<ClearCacheOutcome>>(
                &call,
                "projects.clearCache",
                serde_json::json!({ "project": project, "checkout": checkout }),
                SLOW_TIMEOUT,
            );
            Box::new(move |v: &mut ProjectsViewer| match r {
                Err(err) => {
                    v.patch_checkout(&project, &checkout, |c| c.cleaning = false);
                    v.fail(&err);
                }
                // already cleaning, or the checkout is gone
                Ok(None) => v.patch_checkout(&project, &checkout, |c| c.cleaning = false),
                Ok(Some(outcome)) => match outcome.error {
                    Some(msg) => {
                        let msg: String = msg.chars().take(50).collect();
                        v.flash(&format!("Clean failed · {msg}"));
                    }
                    None => v.flash(&format!("Freed {} · {}", format_size(outcome.freed_mb), outcome.name)),
                },
            })
        });
    }

    /// delete_worktree removes a linked worktree (ProjectsModel.deleteWorktree).
    pub fn delete_worktree(&mut self, project: &str, checkout: &str) {
        match self.checkout_of(project, checkout) {
            Some(c) if !c.is_main => {}
            _ => return,
        }
        let (project, checkout) = (project.to_string(), checkout.to_string());
        let call = Arc::clone(&self.calls.call);
        self.spawn(move || {
            let r = call_with::<Option<DeleteWorktreeOutcome>>(
                &call,
                "projects.deleteWorktree",
                serde_json::json!({ "project": project, "checkout": checkout }),
                SLOW_TIMEOUT,
            );
            Box::new(move |v: &mut ProjectsViewer| match r {
                Err(err) => v.fail(&err),
                Ok(None) => {} // the checkout is gone, or is the main one
                Ok(Some(outcome)) if !outcome.ok => {
                    let msg = outcome.stderr.trim();
                    if !msg.is_empty() {
                        v.flash(msg);
                    } else {
                        v.flash("Couldn't remove worktree");
                    }
                }
                Ok(Some(outcome)) => v.flash(&format!("Deleted {}", outcome.name)),
            })
        });
    }

    /// open_in_finder opens the folder itself. One that is gone does nothing, as in the app.
    pub fn open_in_finder(&mut self, path: &str) {
        if !path_exists(path) {
            return;
        }
        let path = path.to_string();
        self.spawn(move || {
            let r = open_folder(&path);
            Box::new(move |v: &mut ProjectsViewer| v.failed(&r))
        });
    }

    /// open_in_zed opens the folder as a workspace in Zed (ProjectsModel.openInZed).
    pub fn open_in_zed(&mut self, path: &str) {
        if self.zed.is_empty() {
            return;
        }
        if !path_exists(path) {
            self.flash("Folder no longer exists");
            return;
        }
        let (app, folder) = (self.zed.clone(), path.to_string());
        self.spawn(move || {
            let r = launch_zed(&app, &folder);
            Box::new(move |v: &mut ProjectsViewer| v.failed(&r))
        });
        self.flash(&format!("Opening {} in Zed", prj_path_base(path)));
    }

    pub fn copy_name(&mut self, name: &str) {
        if let Err(err) = copy_to_clipboard(name) {
            self.fail(&err);
            return;
        }
        self.snack.show(&self.p, COPIED_NOTICE);
    }

    /// claude_command is ProjectsModel.herdrClaudeCommand: the stored one, else the default.
    pub fn claude_command(&self) -> String {
        if self.herdr_configured {
            return self.herdr_command.clone();
        }
        DEFAULT_HERDR_COMMAND.to_string()
    }

    /// persist_herdr_command stores the command where the app reads it; an empty one is the
    /// default.
    pub fn persist_herdr_command(&mut self, command: &str) {
        let mut command = command.trim().to_string();
        if command.is_empty() {
            command = DEFAULT_HERDR_COMMAND.to_string();
        }
        (self.herdr_command, self.herdr_configured) = (command.clone(), true);
        self.spawn(move || {
            let r = write_default(HERDR_COMMAND_KEY, &command);
            Box::new(move |v: &mut ProjectsViewer| v.failed(&r))
        });
    }

    pub fn open_herdr_settings(&mut self) {
        if self.herdr {
            self.with_herdr_command(Box::new(|v: &mut ProjectsViewer| {
                let s = new_herdr_config_sheet(v);
                v.sheet = Some(Box::new(s));
            }));
        }
    }

    /// open_in_herdr starts a launch for a project root or a worktree: the sheet asks for the
    /// session's name first (ProjectsModel.openInHerdr).
    pub fn open_in_herdr(&mut self, row: &ProjRow) {
        if !self.can_act(row, RowAct::ActHerdr) {
            return;
        }
        let mut target = HerdrTarget {
            project_root: row.project.path.clone(),
            project_name: row.project.name(),
            folder: row.project.path.clone(),
            has_git: row.project.is_git_repo,
            ..Default::default()
        };
        if row.is_checkout {
            (target.folder, target.is_worktree) = (row.checkout.path.clone(), !row.checkout.is_main);
        }
        self.with_herdr_command(Box::new(move |v: &mut ProjectsViewer| {
            let s = new_herdr_launch_sheet(v, target);
            v.sheet = Some(Box::new(s));
        }));
    }

    /// launch_herdr runs the launch off the loop, with a toast for each step and for the result
    /// (ProjectsModel.launchHerdr).
    pub fn launch_herdr(&mut self, target: HerdrTarget) {
        let command = self.claude_command();
        let post = Arc::clone(&self.post);
        self.spawn(move || {
            let r = herdr_launch(&target, &command, &mut |msg: &str| {
                let msg = msg.to_string();
                post(Box::new(move |v: &mut ProjectsViewer| v.flash(&msg)));
            });
            Box::new(move |v: &mut ProjectsViewer| match r {
                Err(err) => v.flash(&format!("Herdr: {err}")),
                Ok((workspace, tab)) => v.flash(&format!("Launched in Herdr · {workspace}/{tab}")),
            })
        });
    }

    /// can_act reports whether a row has an action, as the app shows or hides its buttons.
    pub fn can_act(&self, row: &ProjRow, action: RowAct) -> bool {
        let removing = row.is_checkout && row.checkout.removing;
        match action {
            RowAct::ActToggle => row.expandable(),
            RowAct::ActFinder => !removing,
            RowAct::ActZed => !self.zed.is_empty() && !removing,
            RowAct::ActCopy => row.is_checkout && !removing,
            RowAct::ActActions => row.is_checkout && !row.checkout.cleaning && !removing,
            RowAct::ActHerdr => self.herdr && row.project.is_claude_project() && !removing,
            RowAct::ActRemove => !row.is_checkout && row.project.is_user(),
            RowAct::ActMenu => !removing,
        }
    }

    /// act does one of a row's actions, if the row has it.
    pub fn act(&mut self, row: ProjRow, action: RowAct) {
        if !self.can_act(&row, action) {
            return;
        }
        let mut path = row.project.path.clone();
        if row.is_checkout {
            path = row.checkout.path.clone();
        }
        match action {
            RowAct::ActToggle => self.toggle(&row.project.path),
            RowAct::ActFinder => self.open_in_finder(&path),
            RowAct::ActZed => self.open_in_zed(&path),
            RowAct::ActCopy => self.copy_name(&row.checkout.name()),
            RowAct::ActActions => {
                let s = new_actions_sheet(self, &row.project.path, &row.checkout.path);
                self.sheet = Some(Box::new(s));
            }
            RowAct::ActHerdr => self.open_in_herdr(&row),
            RowAct::ActRemove => self.remove(&row.project),
            RowAct::ActMenu => self.open_menu(&row, 0, 0),
        }
    }

    /// press_row is an action on the selected row for the guard to run, now or after a wait: it
    /// does nothing when the row under the cursor is no longer the one the key was pressed on.
    pub fn press_row(&self, action: RowAct) -> ProjectsAct {
        let Some(row) = usize::try_from(self.selected).ok().and_then(|i| self.rows.get(i)) else {
            return Rc::new(|_: &mut ProjectsViewer| {});
        };
        if self.moved {
            return Rc::new(|_: &mut ProjectsViewer| {}); // also for rows an update moved and the screen doesn't show yet
        }
        let key = row.key.clone();
        Rc::new(move |v: &mut ProjectsViewer| {
            if v.sheet.is_some() {
                return;
            }
            let Some(row) = usize::try_from(v.selected).ok().and_then(|i| v.rows.get(i)) else { return };
            if row.key == key {
                let row = row.clone();
                v.follow = true; // the row a key presses is shown, with its armed button
                v.act(row, action);
            }
        })
    }

    /// menu_items are a row's actions with the app's labels, in the order of its buttons.
    pub fn menu_items(&self, row: &ProjRow) -> Vec<MenuItem<ProjectsAct>> {
        let mut items = Vec::new();
        let mut add = |label: &str, action: RowAct| {
            if self.can_act(row, action) {
                let key = row.key.clone();
                let act: ProjectsAct = Rc::new(move |v: &mut ProjectsViewer| {
                    // The row as it is now: the menu may have been open across an update.
                    if let Some(current) = v.rows.iter().find(|current| current.key == key).cloned() {
                        v.act(current, action);
                    }
                });
                items.push(MenuItem { label: label.to_string(), act: Some(act) });
            }
        };
        add(&herdr_label(row), RowAct::ActHerdr);
        add("Open in Zed", RowAct::ActZed);
        add("Copy name", RowAct::ActCopy);
        add("Open in Finder", RowAct::ActFinder);
        add("Cache & worktree actions", RowAct::ActActions);
        if self.is_armed(&remove_project_key(&row.project.path)) {
            add("Confirm?", RowAct::ActRemove);
        } else {
            add("Remove", RowAct::ActRemove);
        }
        items
    }

    /// open_menu shows the row's menu at a cell, or beside the row when a key opened it.
    pub fn open_menu(&mut self, row: &ProjRow, x: i64, y: i64) {
        let items = self.menu_items(row);
        if items.is_empty() {
            return;
        }
        let (mut x, mut y) = (x, y);
        if x == 0 {
            (x, y) = (5, 2);
            for screen_row in 1..=self.shown.len() as i64 {
                if self.shown.get(&screen_row).is_some_and(|line| line.item == self.selected) {
                    y = screen_row + 1;
                    break;
                }
            }
        }
        self.menu = Some(PopupMenu { x, y, items, ..Default::default() });
        self.menu_id += 1;
    }

    pub fn move_(&mut self, by: i64) {
        self.selected = clamp_index(self.selected + by, self.rows.len() as i64);
        self.follow = true;
    }

    /// collapse closes the selected project, or goes to the project a row is under.
    pub fn collapse(&mut self) {
        let Some(row) = usize::try_from(self.selected).ok().and_then(|i| self.rows.get(i)).cloned() else {
            return;
        };
        if !row.is_checkout && self.expanded.get(&row.project.path).copied().unwrap_or(false) {
            self.toggle(&row.project.path);
            return;
        }
        for i in (0..self.selected).rev() {
            if let Some(r) = self.rows.get(i as usize)
                && !r.is_checkout
                && r.depth < row.depth
            {
                (self.selected, self.follow) = (i, true);
                return;
            }
        }
    }

    pub fn expand(&mut self) {
        let Some(row) = usize::try_from(self.selected).ok().and_then(|i| self.rows.get(i)) else {
            return;
        };
        if row.expandable() && !self.expanded.get(&row.project.path).copied().unwrap_or(false) {
            let path = row.project.path.clone();
            self.toggle(&path);
        }
    }

    /// menu_key: arrows (or j/k) move, Enter runs the item, Esc or any other key closes the menu.
    pub fn menu_key(&mut self, k: &[u8]) {
        if is_up(k) {
            if let Some(menu) = self.menu.as_mut() {
                menu.move_(-1);
            }
        } else if is_down(k) {
            if let Some(menu) = self.menu.as_mut() {
                menu.move_(1);
            }
        } else if is_enter(k) {
            let id = self.menu_id;
            self.guarded(Rc::new(move |v: &mut ProjectsViewer| {
                if v.menu.is_none() || v.menu_id != id {
                    return;
                }
                let Some(menu) = v.menu.take() else { return };
                let act = usize::try_from(menu.selected)
                    .ok()
                    .and_then(|i| menu.items.get(i))
                    .and_then(|item| item.act.clone());
                if let Some(act) = act {
                    act(v);
                }
            }));
        } else {
            self.menu = None;
        }
    }

    pub fn mouse(&mut self, m: MouseEvent) {
        const WHEEL_UP: i64 = 64;
        const WHEEL_DOWN: i64 = 65;
        const WHEEL_LINES: i64 = 3;
        const RIGHT: i64 = 2;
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
            self.run_sheet(|s, v| s.mouse(v, m));
            return;
        }
        if self.menu.is_some() {
            // A click on an item runs it; any other press closes the menu.
            if m.button != 0 && m.button != RIGHT {
                return;
            }
            let Some(menu) = self.menu.take() else { return };
            let i = menu.item_at(m.x, m.y);
            if m.button == 0
                && i >= 0
                && let Some(act) =
                    usize::try_from(i).ok().and_then(|i| menu.items.get(i)).and_then(|item| item.act.clone())
            {
                act(self);
            }
            return;
        }
        match m.button {
            WHEEL_UP => (self.top, self.follow) = ((self.top - WHEEL_LINES).max(0), false),
            WHEEL_DOWN => (self.top, self.follow) = (self.top + WHEEL_LINES, false),
            0 | RIGHT => {
                self.err.clear();
                let Some(line) = self.shown.get(&m.y).cloned() else { return };
                if line.item >= 0 && self.moved {
                    return; // the row under the pointer is not the one on screen: the click is dropped
                }
                if line.item >= 0 {
                    self.selected = clamp_index(line.item, self.rows.len() as i64);
                }
                if m.button == RIGHT {
                    if let Some(row) = usize::try_from(line.item).ok().and_then(|i| self.rows.get(i)).cloned()
                        && self.can_act(&row, RowAct::ActMenu)
                    {
                        self.open_menu(&row, m.x, m.y);
                    }
                    return;
                }
                if let Some(hit) = line.hits.iter().find(|hit| m.x >= hit.x0 && m.x <= hit.x1) {
                    let act = Rc::clone(&hit.act);
                    act(self);
                }
            }
            _ => {}
        }
    }

    /// help_keys are the pane's keys for the ? popup. Labels are the app's buttons and tooltips
    /// where it has one; the rest are placeholders that need specified copy.
    pub fn help_keys(&self) -> Vec<[String; 2]> {
        let mut keys = key_pairs(&[
            ["j  k", "Select row"],
            ["Enter  Space  ←  →", "Expand / collapse"],
            ["o", "Open in Finder"],
        ]);
        if !self.zed.is_empty() {
            keys.extend(key_pairs(&[["z", "Open in Zed"]]));
        }
        keys.extend(key_pairs(&[["y", "Copy name"], ["c", "Cache & worktree actions"]]));
        if self.herdr {
            keys.extend(key_pairs(&[["h", "Open in Herdr"]]));
        }
        keys.extend(key_pairs(&[
            ["x  Backspace", "Remove"],
            ["m", "Row menu"],
            ["a", "Add a project folder"],
            ["r", "Rescan projects"],
            ["t", "Tree / List"],
        ]));
        if self.herdr {
            keys.extend(key_pairs(&[["s", "Herdr settings"]]));
        }
        if self.needs_size_approval() {
            keys.extend(key_pairs(&[["C", "Calculate"], ["N", "Not now"]]));
        } else if self.state.is_computing_sizes {
            keys.extend(key_pairs(&[["S", "Stop"]]));
        }
        keys.extend(key_pairs(&[["PgUp  PgDn", "Scroll"], ["?", "Help"], ["q", "Quit"]]));
        keys
    }

    /// compose is the whole pane: the frame with the open popup and the copy notice over it.
    pub fn compose(&mut self, rows: i64, cols: i64) -> Vec<String> {
        let mut frame = self.frame(rows, cols);
        if self.help {
            let box_ = keys_box(&self.help_keys(), rows, cols);
            if let Some(first) = box_.first() {
                let left = ((cols - cell_width(&strip_sgr(first))) / 2).max(0);
                frame = overlay(frame, &box_, ((rows - box_.len() as i64) / 2).max(0), left);
            } else {
                self.help = false; // no room to draw it: it is closed, not left holding the keys unseen
            }
        } else if self.sheet.is_some() {
            let drawn = self.run_sheet(|s, v| s.box_(v, rows, cols));
            match drawn {
                Some((box_, top, left)) if !box_.is_empty() => frame = overlay(frame, &box_, top, left),
                _ => {
                    // no room to draw it: it is closed, not left holding the keys unseen
                    self.run_sheet(|s, v| v.close_sheet(s));
                }
            }
        } else if let Some(menu) = self.menu.as_mut() {
            let box_ = menu.box_(rows, cols);
            if !box_.is_empty() {
                let (top, left) = (menu.top - 1, menu.left - 1);
                frame = overlay(frame, &box_, top, left);
            } else {
                self.menu = None; // no room to draw it
            }
        }
        self.snack.over(frame, rows, cols)
    }

    /// frame is the pane without its popup, rows rows of at most cols cells: the header and the
    /// disk usage bar, the rows scrolled to the selected one, and in a pane tall enough for them
    /// the toast line and the status bar on the last two rows.
    pub fn frame(&mut self, rows: i64, cols: i64) -> Vec<String> {
        self.moved = false;
        self.selected = clamp_index(self.selected, self.rows.len() as i64);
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
                // the first row shows from the top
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

        let mut lines: Vec<HomeLine<ProjectsAct>> = head;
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
        lines.truncate(rows.max(0) as usize);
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
    pub fn status_bar(&self, cols: i64) -> HomeLine<ProjectsAct> {
        const HELP: &str = "Help";
        let mut line = plain_line("");
        if cols < HELP.len() as i64 {
            return line;
        }
        line.text = " ".repeat((cols - HELP.len() as i64) as usize);
        line.button(&format!("{SGR_UNDER}{HELP}{SGR_RESET}"), Some(pact(|v| v.help = true)));
        line
    }

    /// head_lines are the rows that stay put while there are projects: the header
    /// (ProjectsAreaView.header, with the sidebar header's two buttons) and the disk usage bar.
    pub fn head_lines(&self, cols: i64) -> Vec<HomeLine<ProjectsAct>> {
        if !self.loaded || self.has_no_data() {
            return Vec::new();
        }
        let kind_of = |mode: &str| if self.mode == mode { BUTTON_PRIMARY } else { BUTTON_PLAIN };
        let mut buttons: Vec<HomeButton<ProjectsAct>> = vec![
            HomeButton {
                label: "Add a project folder".to_string(),
                act: Some(pact(|v| v.add_folder())),
                ..Default::default()
            },
            HomeButton {
                label: "Rescan projects".to_string(),
                act: Some(pact(|v| v.refresh())),
                ..Default::default()
            },
        ];
        if self.herdr {
            buttons.push(HomeButton {
                label: "Herdr settings".to_string(),
                act: Some(pact(|v| v.open_herdr_settings())),
                ..Default::default()
            });
        }
        buttons.push(HomeButton {
            label: "Tree".to_string(),
            kind: kind_of(MODE_TREE),
            act: Some(pact(|v| v.set_mode(MODE_TREE))),
            ..Default::default()
        });
        buttons.push(HomeButton {
            label: "List".to_string(),
            kind: kind_of(MODE_LIST),
            act: Some(pact(|v| v.set_mode(MODE_LIST))),
            ..Default::default()
        });
        // The switch shows whole or not at all.
        let mut buttons = fit_buttons(buttons, (cols - "PROJECTS".len() as i64 - 2).max(0));
        if buttons.len() == 1 {
            buttons = Vec::new();
        }
        let counts =
            format!("{} projects · {} worktrees", self.state.projects.len(), self.state.total_worktrees());
        let mut refreshing = "";
        if self.state.is_refreshing {
            refreshing = "Refreshing…";
        }
        let mut lines = vec![
            split_line("", "PROJECTS", SGR_DIM, buttons, cols, -1),
            plain_line(&left_right(&counts, "", refreshing, SGR_DIM, cols)),
            plain_line(""),
        ];
        lines.extend(self.size_scan_lines(cols));
        lines
    }

    /// size_scan_lines is the disk usage bar (ProjectsAreaView.sizeScanBar): the question before
    /// a scan with its two answers, or the scan running with Stop.
    pub fn size_scan_lines(&self, cols: i64) -> Vec<HomeLine<ProjectsAct>> {
        let (title, buttons): (&str, Vec<HomeButton<ProjectsAct>>) = if self.needs_size_approval() {
            let mut title = "Calculate disk usage?";
            if self.state.is_computing_sizes {
                // another client's scan, as the app's bar reads then
                title = "Calculating disk usage…";
            }
            (
                title,
                vec![
                    HomeButton {
                        label: "Not now".to_string(),
                        act: Some(pact(|v| v.decline_size_scan())),
                        ..Default::default()
                    },
                    HomeButton {
                        label: "Calculate".to_string(),
                        kind: BUTTON_PRIMARY,
                        act: Some(pact(|v| v.approve_size_scan())),
                        ..Default::default()
                    },
                ],
            )
        } else if self.state.is_computing_sizes {
            (
                "Calculating disk usage…",
                vec![HomeButton {
                    label: "Stop".to_string(),
                    act: Some(pact(|v| v.cancel_size_scan())),
                    ..Default::default()
                }],
            )
        } else {
            return Vec::new();
        };
        let mut lines = vec![split_line("", title, SGR_BOLD, buttons, cols, -1)];
        let text = format!(
            "Reads every file in {} checkouts. Cached sizes stay on screen either way.",
            self.state.sizable_checkouts()
        );
        for part in wrap_capped(&text, cols, 2) {
            lines.push(plain_line(&format!("{SGR_DIM}{part}{SGR_RESET}")));
        }
        lines.push(plain_line(""));
        lines
    }

    /// body_lines are the rows that scroll: the loader of a first scan, the empty state, or two
    /// lines for each project and checkout. Before the first state arrives nothing is drawn.
    pub fn body_lines(&self, cols: i64) -> Vec<HomeLine<ProjectsAct>> {
        if !self.loaded {
            return Vec::new();
        }
        if self.is_first_load() {
            return vec![plain_line(""), centered("Scanning ~/.claude/projects…", SGR_DIM, cols)];
        }
        if self.has_no_data() {
            return self.empty_lines(cols);
        }
        let mut lines = Vec::with_capacity(2 * self.rows.len());
        for (i, row) in self.rows.iter().enumerate() {
            lines.extend(self.row_lines(i as i64, row, cols));
        }
        lines
    }

    /// empty_lines is the pane with no projects (ProjectsAreaView.emptyState).
    pub fn empty_lines(&self, cols: i64) -> Vec<HomeLine<ProjectsAct>> {
        let mut lines = vec![plain_line(""), centered("No projects found", SGR_BOLD, cols)];
        for part in wrap_words(
            "Projects Claude Code has run in appear here automatically. You can also add any folder.",
            cols,
        ) {
            lines.push(centered(&part, SGR_DIM, cols));
        }
        let button: HomeButton<ProjectsAct> = HomeButton {
            label: "Add folder…".to_string(),
            kind: BUTTON_PRIMARY,
            act: Some(pact(|v| v.add_folder())),
            focused: true,
            reserve: 0,
        };
        let mut row = plain_line("");
        if button.width() <= cols {
            row.text = " ".repeat(((cols - button.width()) / 2).max(0) as usize);
            let drawn = button.draw();
            row.button(&drawn, button.act);
        }
        lines.push(plain_line(""));
        lines.push(row);
        lines
    }

    /// row_lines are a row's two lines. The first has the name, the tags and the size, and opens
    /// or closes a project on a click. The second has the path, and on the selected row the
    /// buttons of its actions: the app draws them on every row, which a terminal has no room for.
    pub fn row_lines(&self, i: i64, row: &ProjRow, cols: i64) -> Vec<HomeLine<ProjectsAct>> {
        let selected = i == self.selected;
        let indent = " ".repeat((2 * row.depth).min((cols / 4).max(0)).max(0) as usize);
        let open = self.expanded.get(&row.project.path).copied().unwrap_or(false);
        let chevron = if row.expandable() && open {
            "▾ "
        } else if row.expandable() {
            "▸ "
        } else {
            "  "
        };
        let prefix = format!("{}{indent}", row_marker(selected));

        let (name, path);
        let mut tags: Vec<Cell> = Vec::new();
        let mut value = Cell::default();
        let tag = |text: &str, style: &str| Cell { text: text.to_string(), style: style.to_string() };
        if row.is_checkout {
            let c = &row.checkout;
            (name, path) = (c.name(), c.subtitle(self.wall_now()));
            tags.push(tag(&c.type_tag(), SGR_DIM));
            if c.has_claude_sessions {
                tags.push(tag("Claude", &SGR_GREEN));
            } else if c.is_claude_managed {
                tags.push(tag("No project", SGR_DIM));
            }
            if c.orphan {
                tags.push(tag("Orphan", &SGR_YELLOW));
            }
            value = tag(&c.size_text(), "");
            if c.dropped {
                value.style = SGR_GREEN.to_string();
            }
        } else {
            let p = &row.project;
            (name, path) = (p.name(), p.display_path());
            if p.is_claude_project() {
                tags.push(tag("Claude", &SGR_GREEN));
            }
            if row.children > 0 {
                tags.push(tag(&projects_tag(row.children), SGR_DIM));
            }
            let n = p.worktree_count();
            if n > 0 {
                tags.push(tag(&worktrees_tag(n), SGR_DIM));
            }
            if p.is_git_repo && p.sizes_computed() {
                value = tag(&format_size(p.total_size_mb()), "");
            }
        }

        let mut first = HomeLine {
            text: name_line(&format!("{prefix}{chevron}"), &sanitize(&name), &tags, &value, cols),
            item: i,
            hits: Vec::new(),
        };
        if row.expandable() {
            let path = row.project.path.clone();
            first.hits = vec![HomeHit { x0: 1, x1: cols, act: pact(move |v| v.toggle(&path)) }];
        }
        let mut buttons = Vec::new();
        if selected {
            buttons = self.row_buttons(row);
        }
        let mut second = path_line(&format!("{prefix}  "), &sanitize(&path), buttons, cols, i);
        if row.is_checkout && row.checkout.removing {
            // A worktree being deleted fades out in the app; here it is dimmed and takes no clicks.
            first = HomeLine {
                text: format!("{SGR_DIM}{}{SGR_RESET}", strip_sgr(&first.text)),
                item: i,
                hits: Vec::new(),
            };
            second = HomeLine {
                text: format!("{SGR_DIM}{}{SGR_RESET}", strip_sgr(&second.text)),
                item: i,
                hits: Vec::new(),
            };
        }
        vec![first, second]
    }

    /// row_buttons are a row's actions as buttons, in the app's order. The app's buttons are
    /// icons; their tooltips are the labels here.
    pub fn row_buttons(&self, row: &ProjRow) -> Vec<HomeButton<ProjectsAct>> {
        let mut buttons: Vec<HomeButton<ProjectsAct>> = Vec::new();
        let act_of = |action: RowAct| {
            let row = row.clone();
            pact(move |v| v.act(row.clone(), action))
        };
        let add = |buttons: &mut Vec<HomeButton<ProjectsAct>>, label: &str, action: RowAct, kind: i64| {
            if self.can_act(row, action) {
                buttons.push(HomeButton {
                    label: label.to_string(),
                    kind,
                    act: Some(act_of(action)),
                    ..Default::default()
                });
            }
        };
        if self.can_act(row, RowAct::ActRemove) {
            if self.is_armed(&remove_project_key(&row.project.path)) {
                buttons.push(HomeButton {
                    label: "Confirm?".to_string(),
                    kind: BUTTON_ARMED,
                    act: Some(act_of(RowAct::ActRemove)),
                    ..Default::default()
                });
            } else {
                buttons.push(HomeButton {
                    label: "Remove".to_string(),
                    kind: BUTTON_CRITICAL,
                    reserve: 2,
                    act: Some(act_of(RowAct::ActRemove)),
                    ..Default::default()
                });
            }
        }
        add(&mut buttons, &herdr_label(row), RowAct::ActHerdr, BUTTON_PLAIN);
        add(&mut buttons, "Open in Zed", RowAct::ActZed, BUTTON_PLAIN);
        add(&mut buttons, "Copy name", RowAct::ActCopy, BUTTON_PLAIN);
        add(&mut buttons, "Open in Finder", RowAct::ActFinder, BUTTON_PLAIN);
        if row.is_checkout && row.checkout.cleaning && !row.checkout.removing {
            // The app disables the gear while the checkout is cleaning.
            buttons.push(HomeButton { label: "Cache & worktree actions".to_string(), ..Default::default() });
        } else {
            add(&mut buttons, "Cache & worktree actions", RowAct::ActActions, BUTTON_PLAIN);
        }
        buttons
    }
}

impl ProjRow {
    pub fn expandable(&self) -> bool {
        !self.is_checkout && (self.children > 0 || !self.project.checkouts.is_empty())
    }
}

impl Screen for ProjectsViewer {
    fn handle_event(&mut self, ev: Event) {
        match ev.topic.as_str() {
            PROJECTS_TOPIC => {
                if let Ok(st) = decode_projects_state(ev.data().as_bytes()) {
                    self.apply(st);
                }
            }
            "events.dropped" => {
                // The skipped update may have been the latest state: fetch it.
                if let Ok(note) = ev.decode::<DroppedNote>()
                    && note.topic == PROJECTS_TOPIC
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
        if let Some(m) = parse_mouse(k) {
            if m.press && m.button == 0 {
                self.guard.drop();
            }
            self.mouse(m);
            return false;
        }
        let now = self.now();
        PressGuard::note(self, guard_of, k, now); // a sheet's keys too: Enter held past its close is still held
        if self.help {
            if is_esc(k) || is_enter(k) || k == b"q" || k == b"?" {
                self.help = false;
            }
            return false;
        }
        if self.sheet.is_some() {
            self.run_sheet(|s, v| s.key(v, k));
            return false;
        }
        if self.menu.is_some() {
            self.menu_key(k);
            return false;
        }
        // Keys still arriving from a sheet that closed on its own don't act on the rows.
        if self.now() < self.quiet_until {
            return false;
        }
        self.err.clear(); // any key dismisses the last failure
        if let Some(nav) = decode_nav(k)
            && (nav.dir == "left" || nav.dir == "right")
        {
            if nav.dir == "left" {
                self.collapse();
            } else {
                self.expand();
            }
            return false;
        }
        if is_page_up(k) {
            self.move_(-(self.body_rows / 2).max(1));
        } else if is_page_down(k) {
            self.move_((self.body_rows / 2).max(1));
        } else if is_up(k) {
            self.move_(-1);
        } else if is_down(k) {
            self.move_(1);
        } else if is_enter(k) || k == b" " {
            let on_checkout = usize::try_from(self.selected)
                .ok()
                .and_then(|i| self.rows.get(i))
                .is_some_and(|row| row.is_checkout);
            if self.loaded && self.has_no_data() && !self.is_first_load() {
                // the empty state's button
                self.guarded(pact(|v| v.add_folder()));
            } else if on_checkout {
                let act = self.press_row(RowAct::ActMenu);
                self.guarded(act);
            } else {
                let act = self.press_row(RowAct::ActToggle);
                self.guarded(act);
            }
        } else if k.len() != 1 {
        } else {
            let row_action = match k.first().copied().unwrap_or(0) {
                b'q' => return true,
                b'?' => {
                    self.help = true;
                    None
                }
                b'o' => Some(RowAct::ActFinder),
                b'z' => Some(RowAct::ActZed),
                b'y' => Some(RowAct::ActCopy),
                b'c' => Some(RowAct::ActActions),
                b'h' => Some(RowAct::ActHerdr),
                b'm' => Some(RowAct::ActMenu),
                b'x' | 0x7f | 0x08 => Some(RowAct::ActRemove),
                b'a' => {
                    self.guarded(pact(|v| v.add_folder()));
                    None
                }
                b'r' => {
                    self.guarded(pact(|v| v.refresh()));
                    None
                }
                b't' => {
                    self.guarded(pact(|v| v.toggle_mode()));
                    None
                }
                b's' => {
                    self.guarded(pact(|v| v.open_herdr_settings()));
                    None
                }
                b'C' => {
                    self.guarded(pact(|v| {
                        if v.needs_size_approval() {
                            v.approve_size_scan();
                        }
                    }));
                    None
                }
                b'N' => {
                    self.guarded(pact(|v| {
                        if v.needs_size_approval() {
                            v.decline_size_scan();
                        }
                    }));
                    None
                }
                b'S' => {
                    self.guarded(pact(|v| {
                        if !v.needs_size_approval() && v.state.is_computing_sizes {
                            v.cancel_size_scan();
                        }
                    }));
                    None
                }
                _ => None,
            };
            if let Some(action) = row_action {
                let act = self.press_row(action);
                self.guarded(act);
            }
        }
        false
    }

    fn draw(&mut self) {
        let (rows, cols) = term_size();
        let frame = self.compose(rows, cols);
        paint_rows(&frame);
    }

    /// leave has nothing to release: the connection closing ends the subscription.
    fn leave(&mut self, _wait: bool) {}
}

pub fn remove_project_key(path: &str) -> String {
    format!("remove:{path}")
}

/// herdr_label is the tooltip of a row's Herdr button: a project and its main checkout start a
/// new worktree, a linked worktree opens as it is.
pub fn herdr_label(row: &ProjRow) -> String {
    if row.is_checkout && !row.checkout.is_main {
        return "Open in Herdr".to_string();
    }
    "Open in Herdr (new worktree)".to_string()
}

/// left_right is a row with one text at its left and another flush right. The right one is
/// left out where both don't fit.
pub fn left_right(left: &str, left_style: &str, right: &str, right_style: &str, cols: i64) -> String {
    let room = cols - cell_width(left) - 2 - cell_width(right);
    if right.is_empty() || room < 0 {
        return format!("{left_style}{}{SGR_RESET}", clip(left, cols));
    }
    format!("{left_style}{left}{SGR_RESET}{}{right_style}{right}{SGR_RESET}", " ".repeat((room + 2) as usize))
}

/// fit_row_buttons leaves out buttons from the first until the rest fit in w cells. Remove goes
/// last, so the button that is waiting for its second press stays in view.
pub fn fit_row_buttons(buttons: Vec<HomeButton<ProjectsAct>>, w: i64) -> Vec<HomeButton<ProjectsAct>> {
    let mut buttons = buttons;
    while !buttons.is_empty() && buttons_width(&buttons) > w {
        let drop =
            buttons.iter().position(|b| b.kind != BUTTON_CRITICAL && b.kind != BUTTON_ARMED).unwrap_or(0);
        buttons.remove(drop);
    }
    buttons
}

pub fn tags_width(tags: &[Cell]) -> i64 {
    tags.iter().map(|tag| 2 + cell_width(&tag.text)).sum()
}

/// name_line is a row's first line: the name in bold and its tags, with the value flush right.
/// In a narrow pane the value goes first, then the tags from the last, then the name is cut.
pub fn name_line(prefix: &str, name: &str, tags: &[Cell], value: &Cell, cols: i64) -> String {
    let room = cols - cell_width(&strip_sgr(prefix));
    let mut value_w = cell_width(&value.text);
    if value_w > 0 && room - value_w - 2 < 8 {
        value_w = 0;
    }
    let mut left = room;
    if value_w > 0 {
        left -= value_w + 2;
    }
    let mut tags = tags;
    while let Some((_, rest)) = tags.split_last() {
        if left - tags_width(tags) >= cell_width(name).min(12) {
            break;
        }
        tags = rest;
    }
    let name_w = left - tags_width(tags);
    if name_w <= 0 {
        return prefix.to_string();
    }
    let name = clip(name, name_w);
    let mut b = format!("{prefix}{SGR_BOLD}{name}{SGR_RESET}");
    let mut used = cell_width(&name);
    for tag in tags {
        b.push_str(&format!("  {}{}{SGR_RESET}", tag.style, tag.text));
        used += 2 + cell_width(&tag.text);
    }
    if value_w > 0 {
        b.push_str(&format!(
            "{}{}{}{SGR_RESET}",
            " ".repeat((room - used - value_w).max(0) as usize),
            value.style,
            value.text
        ));
    }
    b
}

/// path_line is a row's second line: the path, cut in its middle as the app cuts it, with the
/// buttons flush right. Buttons are left out while the path would get under a short path's
/// worth of cells.
pub fn path_line(
    prefix: &str,
    path: &str,
    buttons: Vec<HomeButton<ProjectsAct>>,
    cols: i64,
    item: i64,
) -> HomeLine<ProjectsAct> {
    let mut line = HomeLine { text: prefix.to_string(), item, hits: Vec::new() };
    let room = cols - line.width();
    let buttons = fit_row_buttons(buttons, (room - cell_width(path).min(32) - 2).max(0));
    let bw = buttons_width(&buttons);
    let mut text_w = room;
    if bw > 0 {
        text_w -= bw + 2;
    }
    if text_w > 0 {
        line.text.push_str(&format!("{SGR_DIM}{}{SGR_RESET}", clip_middle(path, text_w)));
    }
    if bw > 0 {
        let gap = (cols - line.width() - bw).max(0);
        line.text.push_str(&" ".repeat(gap as usize));
        line.buttons(buttons);
    }
    line
}

impl ProjectsViewer {
    /// fail records why a call failed (Go's failed with an error that is not nil; Rust only).
    fn fail(&mut self, err: &AnyError) {
        self.err = format!("jaca: {err}");
    }
}

/// guard_of reaches the viewer's PressGuard (Rust only).
fn guard_of(v: &mut ProjectsViewer) -> &mut PressGuard<ProjectsViewer> {
    &mut v.guard
}

/// pact makes a closure a ProjectsAct (Rust only: Rc::new alone doesn't coerce it).
fn pact(f: impl Fn(&mut ProjectsViewer) + 'static) -> ProjectsAct {
    Rc::new(f)
}

/// sheet_addr is where a sheet is, to tell it from another (Go compares the sheets' pointers;
/// Rust only).
fn sheet_addr(s: &dyn CloudSheet<ProjectsViewer>) -> *const () {
    (s as *const dyn CloudSheet<ProjectsViewer>).cast::<()>()
}

/// prj_call_none makes a call whose result is not read (Go's call with a nil out): only its
/// error counts (Rust only).
fn prj_call_none(call: &CallFn, method: &str, params: serde_json::Value, timeout: Duration) -> Res<()> {
    call_with::<Ignore>(call, method, params, timeout).map(|_| ())
}
