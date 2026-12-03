//! Port of gradle.go: the Gradle pane, the app's Gradle area (cache sizes and running daemons).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::*;

/// GradleDaemon mirrors GradleDaemon's wire format (Sources/Core/Gradle/GradleDaemon.swift).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GradleDaemon {
    #[serde(rename = "pid")]
    pub pid: i32,
    #[serde(rename = "version")]
    pub version: String,
    #[serde(rename = "uptime")]
    pub uptime: String,
    #[serde(rename = "cpu")]
    pub cpu: f64,
    #[serde(rename = "memoryMB")]
    pub memory_mb: i64,
    #[serde(rename = "jdk")]
    pub jdk: Option<String>,
    #[serde(rename = "maxHeap")]
    pub max_heap: Option<String>,
}

impl GradleDaemon {
    pub fn is_busy(&self) -> bool {
        self.cpu > 20.0
    }

    /// ram_text and cpu_text match GradleDaemonRow in
    /// Sources/Features/Gradle/GradleDaemonsView.swift.
    pub fn ram_text(&self) -> String {
        if self.memory_mb >= 1024 {
            return format!("{:.1} GB", self.memory_mb as f64 / 1024.0);
        }
        format!("{} MB", self.memory_mb)
    }

    pub fn cpu_text(&self) -> String {
        format!("{}%", self.cpu.round() as i64)
    }
}

/// GradleCache mirrors GradleCacheEntry: one folder of ~/.gradle/caches and its size.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GradleCache {
    #[serde(rename = "name")]
    pub name: String,
    #[serde(rename = "sizeMB")]
    pub size_mb: i64,
}

pub const GRADLE_TOPIC: &str = "gradle.daemons";

/// GradleViewer is the app's Gradle area (GradleDaemonsView, GradleDaemonsModel): the cache
/// folders with their sizes, then the running daemons. One cursor moves over both.
#[derive(Default)]
pub struct GradleViewer {
    /// tool is Go's embedded toolPane.
    pub tool: ToolPane<GradleViewer>,

    /// sorted by pid
    pub daemons: Vec<GradleDaemon>,
    pub loaded: bool,
    /// the daemons being killed, drawn dimmed
    pub removing: HashMap<i32, bool>,
    /// the pids in the last list received
    pub listed: HashMap<i32, bool>,

    pub caches: Vec<GradleCache>,
    pub cache_loading: bool,
    /// the cache folders being deleted, drawn dimmed
    pub deleting: HashMap<String, bool>,
}

/// run_gradle_pane shows the cache sizes and the live daemon list from jacad's gradle.daemons
/// topic.
///
/// Keys: j/k or arrows move, Enter, x or Backspace kills or deletes (press twice to confirm, as
/// in the app), r refreshes, ? shows the keys, q quits.
pub fn run_gradle_pane() -> i32 {
    let c = match dial() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("jaca: {err}");
            return 1;
        }
    };
    let code = run_pane(Arc::clone(&c), |p| -> ScreenRef { new_gradle_viewer(p, None) });
    c.close();
    code
}

pub fn new_gradle_viewer(p: &Pane, back: Option<Back>) -> Rc<RefCell<GradleViewer>> {
    let v = new_screen(|me| GradleViewer {
        tool: new_tool_pane(p, back, me),
        daemons: Vec::new(),
        loaded: false,
        removing: HashMap::new(),
        listed: HashMap::new(),
        caches: Vec::new(),
        cache_loading: false,
        deleting: HashMap::new(),
    });
    v.borrow_mut().open();
    v
}

impl GradleViewer {
    /// open subscribes to the daemon list, reads it once (the topic's next poll can be two
    /// seconds away) and measures the cache, as the app does when the area appears.
    pub fn open(&mut self) {
        let calls = self.tool.calls.clone();
        let call = Arc::clone(&calls.call);
        calls.spawn_on(self, move || {
            let err = call_with::<Ignore>(
                &call,
                "events.subscribe",
                json!({"topics": [GRADLE_TOPIC]}),
                CALL_TIMEOUT,
            )
            .err();
            Box::new(move |v: &mut GradleViewer| v.tool.failed(err.as_ref()))
        });
        self.refresh();
    }

    pub fn fetch(&mut self) {
        let calls = self.tool.calls.clone();
        let call = Arc::clone(&calls.call);
        calls.spawn_on(self, move || {
            let r = call_with::<Vec<GradleDaemon>>(&call, "gradle.list", (), SYNC_TIMEOUT);
            Box::new(move |v: &mut GradleViewer| match r {
                Err(err) => v.tool.failed(Some(&err)),
                Ok(list) => {
                    v.tool.err = String::new();
                    v.apply(list);
                }
            })
        });
    }

    /// apply takes a new daemon list (GradleDaemonsModel.apply). A daemon being killed that the
    /// list no longer has stays, dimmed, until the kill's result removes it. The cursor stays on
    /// the row it was on.
    pub fn apply(&mut self, list: Vec<GradleDaemon>) {
        let at = self.key_at(self.tool.selected);
        let mut listed: HashMap<i32, bool> = HashMap::new();
        let mut next = Vec::with_capacity(list.len());
        for d in list {
            if !listed.get(&d.pid).copied().unwrap_or(false) {
                listed.insert(d.pid, true);
                next.push(d);
            }
        }
        for d in &self.daemons {
            if self.removing.get(&d.pid).copied().unwrap_or(false)
                && !listed.get(&d.pid).copied().unwrap_or(false)
            {
                next.push(d.clone());
            }
        }
        next.sort_by_key(|d| d.pid);
        // Rows that changed place are drawn at the next tick: until then a click is not for them.
        let same = self.daemons.len() == next.len()
            && self.daemons.iter().zip(next.iter()).all(|(a, b)| a.pid == b.pid);
        self.tool.moved = self.tool.moved || !same;
        (self.daemons, self.listed, self.loaded) = (next, listed, true);
        self.reselect(&at);
    }

    /// measure reads the cache sizes, which jacad computes with du.
    pub fn measure(&mut self) {
        if self.cache_loading {
            return;
        }
        self.cache_loading = true;
        let calls = self.tool.calls.clone();
        let call = Arc::clone(&calls.call);
        calls.spawn_on(self, move || {
            let r = call_with::<Vec<GradleCache>>(&call, "gradle.caches", (), SLOW_TIMEOUT);
            Box::new(move |v: &mut GradleViewer| match r {
                Ok(entries) => v.measured(entries, None),
                Err(err) => v.measured(Vec::new(), Some(err)),
            })
        });
    }

    pub fn measured(&mut self, entries: Vec<GradleCache>, err: Option<AnyError>) {
        self.cache_loading = false;
        if let Some(err) = err {
            self.tool.failed(Some(&err));
            return;
        }
        let at = self.key_at(self.tool.selected);
        self.caches = entries;
        self.reselect(&at);
    }

    pub fn cache_total_mb(&self) -> i64 {
        self.caches.iter().map(|c| c.size_mb).sum()
    }

    /// shows_cache: the section shows while it is measured or has entries
    /// (GradleDaemonsView.content).
    pub fn shows_cache(&self) -> bool {
        self.cache_loading || !self.caches.is_empty()
    }

    /// key_at names the row at cursor position i ("" for none), so the cursor can follow it.
    pub fn key_at(&self, i: i64) -> String {
        let caches = self.caches.len() as i64;
        if i < 0 {
        } else if i < caches {
            if let Some(c) = self.caches.get(i as usize) {
                return cache_key(&c.name);
            }
        } else if i - caches < self.daemons.len() as i64
            && let Some(d) = self.daemons.get((i - caches) as usize)
        {
            return pid_key(d.pid);
        }
        String::new()
    }

    pub fn reselect(&mut self, key: &str) {
        let mut i = 0;
        while !key.is_empty() && i < self.row_count() {
            if self.key_at(i) == key {
                self.tool.selected = i;
                return;
            }
            i += 1;
        }
        self.tool.selected = clamp_index(self.tool.selected, self.row_count());
    }

    /// kill dims the row at once and asks jacad to kill the daemon (GradleDaemonsModel.kill).
    pub fn kill(&mut self, pid: i32) {
        self.removing.insert(pid, true);
        let calls = self.tool.calls.clone();
        let call = Arc::clone(&calls.call);
        calls.spawn_on(self, move || {
            let ok =
                call_with::<bool>(&call, "gradle.kill", json!({"pid": pid}), CALL_TIMEOUT).unwrap_or(false);
            Box::new(move |v: &mut GradleViewer| v.killed(pid, ok))
        });
    }

    /// killed takes a kill's result: the row goes after its fade, goes at once when the daemon
    /// had already exited on its own (the last list doesn't have it), or comes back when the kill
    /// failed.
    pub fn killed(&mut self, pid: i32, ok: bool) {
        if ok {
            self.tool.calls.after_on(FADE_TIME, move |v: &mut GradleViewer| {
                v.remove_daemon(pid);
                v.tool.flash(&format!("Killed {pid}"));
            });
        } else if !self.listed.get(&pid).copied().unwrap_or(false) {
            self.remove_daemon(pid);
        } else {
            self.removing.remove(&pid);
            self.tool.flash(&format!("Couldn't kill {pid}"));
        }
    }

    pub fn remove_daemon(&mut self, pid: i32) {
        let at = self.key_at(self.tool.selected);
        self.removing.remove(&pid);
        self.daemons.retain(|d| d.pid != pid);
        self.reselect(&at);
    }

    /// delete_cache deletes a folder of ~/.gradle/caches. Its row is dimmed meanwhile and goes
    /// only once jacad reports it deleted (GradleDaemonsModel.deleteCache).
    pub fn delete_cache(&mut self, name: &str) {
        self.deleting.insert(name.to_string(), true);
        let calls = self.tool.calls.clone();
        let call = Arc::clone(&calls.call);
        let name = name.to_string();
        calls.spawn_on(self, move || {
            let ok = call_with::<bool>(&call, "gradle.deleteCache", json!({"name": name}), SLOW_TIMEOUT)
                .unwrap_or(false);
            Box::new(move |v: &mut GradleViewer| v.cache_deleted(&name, ok))
        });
    }

    pub fn cache_deleted(&mut self, name: &str, ok: bool) {
        self.deleting.remove(name);
        if !ok {
            self.tool.flash(&format!("Couldn't delete {name}"));
            return;
        }
        let at = self.key_at(self.tool.selected);
        self.caches.retain(|c| c.name != name);
        self.reselect(&at);
        self.tool.flash(&format!("Deleted cache {name}"));
    }
}

pub fn cache_key(name: &str) -> String {
    format!("cache:{name}")
}

pub fn pid_key(pid: i32) -> String {
    format!("pid:{pid}")
}

// The columns of a cache row (name, size, button) and of a daemon row, laid out like
// GradleDaemonRow: name and PID, the tags, uptime and CPU, and the button. In a narrow pane the
// name is cut first, then columns go, the tags before the rest.
pub static CACHE_TABLE: LazyLock<RowTable> = LazyLock::new(|| RowTable {
    left: 1,
    min: 8,
    right: vec![1],
    drop: vec![1, 2],
    button: 2,
    ..Default::default()
});
pub static DAEMON_TABLE: LazyLock<RowTable> = LazyLock::new(|| RowTable {
    left: 2,
    min: 8,
    right: vec![6, 7],
    drop: vec![3, 4, 5, 7, 6, 1, 2, 8],
    button: 8,
    ..Default::default()
});

impl ToolOwner for GradleViewer {
    fn tool(&mut self) -> &mut ToolPane<Self> {
        &mut self.tool
    }

    fn lines(&self, cols: i64) -> (Vec<ToolLine<Self>>, Vec<ToolLine<Self>>) {
        let w = cols - 2; // the selection marker takes two cells
        let mut body: Vec<ToolLine<Self>> = Vec::new();
        #[allow(clippy::type_complexity)]
        let press: Rc<dyn Fn(&mut GradleViewer, i64)> = Rc::new(|v: &mut GradleViewer, i| v.press(i));
        if self.shows_cache() {
            let mut total = "Calculating…".to_string();
            if !self.caches.is_empty() {
                total = format_size(self.cache_total_mb()) + " total";
            }
            body.push(heading(&heading_row("GRADLE CACHE", &total, cols)));
            if self.caches.is_empty() {
                body.push(heading(&clip("Measuring cache size…", cols)));
            } else {
                let rows: Vec<Vec<Cell>> = self
                    .caches
                    .iter()
                    .map(|c| {
                        vec![
                            Cell { text: sanitize(&c.name), style: SGR_BOLD.to_string() },
                            Cell { text: format_size(c.size_mb), style: String::new() },
                            row_button("Delete", "Confirm?", self.tool.is_armed(&cache_key(&c.name))),
                        ]
                    })
                    .collect();
                let removing = |i: i64| {
                    self.caches
                        .get(i as usize)
                        .is_some_and(|c| self.deleting.get(&c.name).copied().unwrap_or(false))
                };
                body.extend(table_lines(
                    &CACHE_TABLE.layout(&rows, w),
                    0,
                    self.tool.selected,
                    removing,
                    Rc::clone(&press),
                ));
            }
            body.push(heading(""));
        }

        body.push(heading(&format!("{SGR_DIM}{}{SGR_RESET}", clip("DAEMONS", cols))));
        if !self.loaded {
            // Nothing received yet: show nothing rather than a guess.
        } else if self.daemons.is_empty() {
            body.push(heading(&clip("No Gradle daemons running", cols)));
        } else {
            let rows: Vec<Vec<Cell>> = self
                .daemons
                .iter()
                .map(|d| {
                    let mut state = Cell { text: "IDLE".to_string(), style: String::new() };
                    if d.is_busy() {
                        state = Cell { text: "BUSY".to_string(), style: SGR_GREEN.to_string() };
                    }
                    let (mut jdk, mut heap) = (Cell::default(), Cell::default());
                    if let Some(j) = &d.jdk {
                        jdk.text = sanitize(&format!("JDK {j}"));
                    }
                    if let Some(h) = &d.max_heap {
                        heap.text = sanitize(h);
                    }
                    // Fields come from process command lines: strip control bytes before they reach the terminal.
                    vec![
                        Cell {
                            text: sanitize(&format!("Gradle {}", d.version)),
                            style: SGR_BOLD.to_string(),
                        },
                        Cell { text: format!("PID {}", d.pid), style: SGR_DIM.to_string() },
                        state,
                        jdk,
                        heap,
                        Cell { text: d.ram_text(), style: String::new() },
                        Cell { text: sanitize(&d.uptime), style: String::new() },
                        Cell { text: d.cpu_text(), style: SGR_DIM.to_string() },
                        row_button("Kill", "Confirm kill?", self.tool.is_armed(&pid_key(d.pid))),
                    ]
                })
                .collect();
            let removing = |i: i64| {
                self.daemons
                    .get(i as usize)
                    .is_some_and(|d| self.removing.get(&d.pid).copied().unwrap_or(false))
            };
            body.extend(table_lines(
                &DAEMON_TABLE.layout(&rows, w),
                self.caches.len() as i64,
                self.tool.selected,
                removing,
                press,
            ));
        }
        (Vec::new(), body)
    }

    fn row_count(&self) -> i64 {
        (self.caches.len() + self.daemons.len()) as i64
    }

    /// press is one press of row i's button: Delete for a cache folder, Kill for a daemon.
    fn press(&mut self, i: i64) {
        let caches = self.caches.len() as i64;
        if i < 0 {
        } else if i < caches {
            let Some(name) = self.caches.get(i as usize).map(|c| c.name.clone()) else { return };
            if !self.deleting.get(&name).copied().unwrap_or(false) && self.tool.confirm(&cache_key(&name)) {
                self.delete_cache(&name);
            }
        } else if i - caches < self.daemons.len() as i64 {
            let Some(pid) = self.daemons.get((i - caches) as usize).map(|d| d.pid) else { return };
            if !self.removing.get(&pid).copied().unwrap_or(false) && self.tool.confirm(&pid_key(pid)) {
                self.kill(pid);
            }
        }
    }

    fn row_id(&self, i: i64) -> String {
        let caches = self.caches.len() as i64;
        if i < 0 {
        } else if i < caches {
            if let Some(c) = self.caches.get(i as usize) {
                return cache_key(&c.name);
            }
        } else if i - caches < self.daemons.len() as i64
            && let Some(d) = self.daemons.get((i - caches) as usize)
        {
            return pid_key(d.pid);
        }
        String::new()
    }

    /// refresh is the app's "Refresh Gradle daemons". It measures the cache again too: the app
    /// measures it each time the area appears and has no control for that, and a pane stays
    /// open.
    fn refresh(&mut self) {
        self.fetch();
        self.measure();
    }

    fn key(&mut self, _k: u8) {}

    /// help_keys are the pane's keys for the ? popup. The action reads as the selected row's
    /// button.
    fn help_keys(&self) -> Vec<[String; 2]> {
        let mut action = "Kill";
        if self.tool.selected < self.caches.len() as i64 {
            action = "Delete";
        }
        key_pairs(&[
            ["j  k", "Select row"],
            ["Enter  x  Backspace", action],
            ["r", "Refresh Gradle daemons"],
            ["PgUp  PgDn", "Scroll"],
            ["?", "Help"],
            ["q", "Quit"],
        ])
    }
}

impl Screen for GradleViewer {
    fn handle_event(&mut self, ev: Event) {
        match ev.topic.as_str() {
            GRADLE_TOPIC => {
                if let Ok(list) = ev.decode::<Vec<GradleDaemon>>() {
                    self.apply(list);
                }
            }
            "events.dropped" => {
                // The skipped update may have been the latest list: fetch it.
                if let Ok(note) = ev.decode::<DroppedNote>()
                    && note.topic == GRADLE_TOPIC
                {
                    self.fetch();
                }
            }
            _ => {}
        }
    }

    fn handle_key(&mut self, k: &[u8]) -> bool {
        self.tool_handle_key(k)
    }

    fn draw(&mut self) {
        self.tool_draw()
    }

    /// leave stops the daemon list when the pane goes back to the picker, so jacad stops polling
    /// for it. On exit the connection closes, which does the same.
    fn leave(&mut self, wait: bool) {
        if wait {
            return;
        }
        let calls = self.tool.calls.clone();
        let call = Arc::clone(&calls.call);
        calls.spawn_on(self, move || {
            let _ = call_with::<Ignore>(
                &call,
                "events.unsubscribe",
                json!({"topics": [GRADLE_TOPIC]}),
                TEARDOWN_TIMEOUT,
            );
            Box::new(|_: &mut GradleViewer| {})
        });
    }
}

// Go's mustJSON is support.rs's must_json (shared with rpc.rs); it is not defined again here.
