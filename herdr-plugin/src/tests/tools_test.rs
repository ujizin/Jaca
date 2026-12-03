//! Port of tools_test.go.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::value::RawValue;

use super::*;
use crate::*;

/// ToolClock is the test clock: after's callbacks run when advance reaches their time. It is
/// generic over the owner O its callbacks run with, so it serves as the `now` and `after` of any
/// Calls<O> (`now_fn`, `after_fn`). Tests hold it as `Rc<ToolClock<O>>`.
pub struct ToolClock<O: 'static> {
    pub now: std::cell::Cell<GoTime>,
    pub timers: RefCell<Vec<ToolTimer<O>>>,
}

pub struct ToolTimer<O: 'static> {
    pub at: GoTime,
    pub f: Box<dyn FnOnce(&mut O)>,
}

impl<O: 'static> ToolClock<O> {
    /// new is a clock at now with no timers (Go's `&toolClock{now: …}`).
    pub fn new(now: GoTime) -> Rc<ToolClock<O>> {
        Rc::new(ToolClock { now: std::cell::Cell::new(now), timers: RefCell::new(Vec::new()) })
    }

    pub fn after(&self, d: Duration, f: Box<dyn FnOnce(&mut O)>) {
        let at = add_duration(self.now.get(), d);
        self.timers.borrow_mut().push(ToolTimer { at, f });
    }

    /// advance moves the clock on, running each timer that comes due at its own time, earliest
    /// first, as the pane's loop would. The timers run with owner.
    pub fn advance(&self, owner: &mut O, d: Duration) {
        let end = add_duration(self.now.get(), d);
        loop {
            let timer = {
                let mut timers = self.timers.borrow_mut();
                let mut next: Option<usize> = None;
                for (i, timer) in timers.iter().enumerate() {
                    if timer.at <= end && next.is_none_or(|n| timer.at < timers[n].at) {
                        next = Some(i);
                    }
                }
                let Some(next) = next else { break };
                timers.remove(next)
            };
            if timer.at > self.now.get() {
                self.now.set(timer.at);
            }
            (timer.f)(owner);
        }
        self.now.set(end);
    }

    /// now_fn is the clock as a Calls<O> `now` (Go's `func() time.Time { return clock.now }`).
    pub fn now_fn(self: &Rc<Self>) -> Rc<dyn Fn() -> GoTime> {
        let c = Rc::clone(self);
        Rc::new(move || c.now.get())
    }

    /// after_fn is the clock as a Calls<O> `after` (Go's `clock.after`).
    #[allow(clippy::type_complexity)]
    pub fn after_fn(self: &Rc<Self>) -> Rc<dyn Fn(Duration, Box<dyn FnOnce(&mut O)>)> {
        let c = Rc::clone(self);
        Rc::new(move |d, f| c.after(d, f))
    }
}

/// ToolCalls stands in for jacad: it records each call and answers with the JSON held for the
/// method, or for the method and its one parameter ("gradle.kill 48213").
#[derive(Default)]
struct ToolCalls {
    made: Mutex<Vec<String>>,
    results: Mutex<HashMap<String, String>>,
}

impl ToolCalls {
    fn call(&self, method: &str, params: &serde_json::Value) -> Res<Option<Box<RawValue>>> {
        let mut name = method.to_string();
        if let Some(m) = params.as_object() {
            for key in ["pid", "name", "path"] {
                if let Some(value) = m.get(key) {
                    let value = match value {
                        serde_json::Value::String(s) => s.clone(),
                        other => other.to_string(),
                    };
                    name = format!("{method} {value}");
                }
            }
        }
        lock(&self.made).push(name.clone());
        let results = lock(&self.results);
        let Some(result) = results.get(&name).or_else(|| results.get(method)) else {
            return Err("no reply".into());
        };
        Ok(Some(raw_json(result)))
    }

    /// call_fn is the stand-in as the pane's `call`.
    fn call_fn(self: &Arc<Self>) -> CallFn {
        let c = Arc::clone(self);
        Arc::new(move |method, params, _timeout| c.call(method, &params))
    }

    fn made(&self) -> Vec<String> {
        lock(&self.made).clone()
    }

    fn set(&self, key: &str, result: &str) {
        lock(&self.results).insert(key.to_string(), result.to_string());
    }

    fn unset(&self, key: &str) {
        lock(&self.results).remove(key);
    }
}

/// t0 is the test clock's start, 2026-10-07 12:00 UTC.
fn t0() -> GoTime {
    chrono::DateTime::parse_from_rfc3339("2026-10-07T12:00:00Z").unwrap()
}

/// test_tools wires a pane's shared part to the test clock and to calls that run in place, on a
/// pane that has quit.
fn test_tools<O: 'static>(tp: &mut ToolPane<O>) -> (Rc<ToolClock<O>>, Arc<ToolCalls>) {
    *tp = new_tool_pane(&Pane::quit_pane(), None, Weak::new());
    let clock = ToolClock::new(t0());
    let calls = Arc::new(ToolCalls::default());
    tp.calls.now = clock.now_fn();
    tp.calls.wall = clock.now_fn();
    tp.calls.after = clock.after_fn();
    tp.calls.call = calls.call_fn();
    tp.calls.spawn = Rc::new(|o: &mut O, work: Work<O>| work()(o));
    (clock, calls)
}

const GRADLE_DAEMON_JSON: &str = r#"{"cpu":3.4,"jdk":"21","maxHeap":"12g","memoryMB":2874,"pid":48213,"uptime":"2h 14m","version":"9.4.1"}"#;

/// test_gradle_viewer holds two cache folders and three daemons: 48213 idle, 500 busy with no JDK
/// or heap, 70000 with a long version.
fn test_gradle_viewer() -> (GradleViewer, Rc<ToolClock<GradleViewer>>, Arc<ToolCalls>) {
    let mut v = GradleViewer::default();
    let (clock, calls) = test_tools(&mut v.tool);
    let list: Vec<GradleDaemon> = unmarshal(&format!(
        r#"[{GRADLE_DAEMON_JSON},
		{{"cpu":87.5,"memoryMB":512,"pid":500,"uptime":"3m","version":"8.7"}},
		{{"cpu":0,"jdk":"17","maxHeap":"4g","memoryMB":1024,"pid":70000,"uptime":"11d 4h","version":"9.5.0-milestone-3"}}]"#
    ))
    .unwrap();
    v.apply(list);
    v.measured(
        vec![
            GradleCache { name: "modules-2".to_string(), size_mb: 6143 },
            GradleCache { name: "8.7".to_string(), size_mb: 512 },
        ],
        None,
    );
    v.tool.selected = 0; // the cursor followed its daemon when the cache folders arrived above it
    v.tool.moved = false; // as after the first draw
    (v, clock, calls)
}

const DERIVED_ENTRY_JSON: &str = r#"{"kind":"stale","name":"Jaca","path":"/Users/me/Library/Developer/Xcode/DerivedData/Jaca-bqz","sizeMB":1832,"workspacePath":"/Users/me/wt/x/Jaca.xcodeproj"}"#;

/// test_xcode_viewer holds two stale entries, a shared one, a live one and one of a kind this
/// client doesn't know.
fn test_xcode_viewer() -> (XcodeViewer, Rc<ToolClock<XcodeViewer>>, Arc<ToolCalls>) {
    let mut v = XcodeViewer::default();
    let (clock, calls) = test_tools(&mut v.tool);
    let list: Vec<DerivedEntry> = unmarshal(&format!(
        r#"[{DERIVED_ENTRY_JSON},
		{{"kind":"stale","name":"Old","path":"/dd/Old-aaa","sizeMB":300,"workspacePath":"/Users/me/old/Old.xcworkspace"}},
		{{"kind":"shared","name":"ModuleCache.noindex","path":"/dd/ModuleCache.noindex","sizeMB":900}},
		{{"kind":"live","name":"App","path":"/dd/App-ccc","sizeMB":40,"workspacePath":"/Users/me/app/App.xcodeproj"}},
		{{"kind":"archived","name":"Later","path":"/dd/Later-ddd","sizeMB":8}}]"#
    ))
    .unwrap();
    v.scanned(list, None);
    (v, clock, calls)
}

pub fn frame_text(frame: &[String]) -> String {
    SGR.replace_all(&frame.join("\n"), "").into_owned()
}

/// check_widths fails when a row of the frame is wider than the pane or the frame is taller.
pub fn check_widths(what: &str, frame: &[String], rows: i64, cols: i64) {
    assert!(frame.len() as i64 <= rows, "{what}: {} rows in a pane of {rows}", frame.len());
    for (i, row) in frame.iter().enumerate() {
        let got = plain_width(row);
        assert!(
            got <= cols,
            "{what}: row {i} is {got} cells in a {cols}-cell pane: {:?}",
            SGR.replace_all(row, "")
        );
    }
}

/// TermSizeGuard puts the cached terminal size back when a test ends (Go's deferred
/// `termRows, termCols = oldRows, oldCols`).
struct TermSizeGuard(i64, i64);

impl Drop for TermSizeGuard {
    fn drop(&mut self) {
        put_term_size(self.0, self.1);
    }
}

fn set_term_size(rows: i64, cols: i64) -> TermSizeGuard {
    let (old_rows, old_cols) = term_size();
    put_term_size(rows, cols);
    TermSizeGuard(old_rows, old_cols)
}

/// RepeatGuard puts the key repeat timing back when a test ends (Go's t.Cleanup).
struct RepeatGuard(RepeatTiming);

impl Drop for RepeatGuard {
    fn drop(&mut self) {
        set_key_repeat(self.0);
    }
}

fn plain_chars(row: &str) -> Vec<char> {
    SGR.replace_all(row, "").chars().collect()
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

#[test]
fn gradle_payloads_decode() {
    let d: GradleDaemon = unmarshal(GRADLE_DAEMON_JSON).unwrap();
    assert!(
        d.pid == 48213
            && d.version == "9.4.1"
            && d.uptime == "2h 14m"
            && d.cpu == 3.4
            && d.memory_mb == 2874
            && d.jdk.as_deref() == Some("21")
            && d.max_heap.as_deref() == Some("12g"),
        "daemon decoded as {d:?}"
    );
    assert!(
        !d.is_busy() && d.ram_text() == "2.8 GB" && d.cpu_text() == "3%",
        "busy {}, ram {:?}, cpu {:?}",
        d.is_busy(),
        d.ram_text(),
        d.cpu_text()
    );
    let bare: GradleDaemon =
        unmarshal(r#"{"cpu":20.5,"memoryMB":1023,"pid":7,"uptime":"1m","version":"8.0"}"#).unwrap();
    assert!(
        bare.jdk.is_none()
            && bare.max_heap.is_none()
            && bare.is_busy()
            && bare.ram_text() == "1023 MB"
            && bare.cpu_text() == "21%",
        "daemon without jdk and heap decoded as {bare:?}"
    );
    let caches: Vec<GradleCache> = unmarshal(r#"[{"name":"modules-2","sizeMB":6143}]"#).unwrap();
    assert!(
        caches.len() == 1 && caches[0].name == "modules-2" && caches[0].size_mb == 6143,
        "caches decoded as {caches:?}"
    );
}

#[test]
fn xcode_payload_decodes() {
    let e: DerivedEntry = unmarshal(DERIVED_ENTRY_JSON).unwrap();
    assert!(
        e.name == "Jaca"
            && e.path == "/Users/me/Library/Developer/Xcode/DerivedData/Jaca-bqz"
            && e.size_mb == 1832
            && e.kind() == "stale"
            && e.subtitle() == "/Users/me/wt/x/Jaca.xcodeproj"
            && e.tag().text == "STALE",
        "entry decoded as {e:?}"
    );
    let (v, _, _) = test_xcode_viewer();
    let shared = &v.entries[2];
    assert!(
        shared.workspace_path.is_none()
            && shared.subtitle() == "Shared cache"
            && shared.tag().text == "SHARED",
        "shared entry reads {shared:?}"
    );
    let live = &v.entries[3];
    assert!(live.tag().text == "LIVE", "live entry is tagged {:?}", live.tag().text);
    // A kind this client doesn't know reads as shared, so "clean stale" leaves it.
    let unknown = &v.entries[4];
    assert!(
        unknown.kind() == "shared" && unknown.tag().text == "SHARED",
        "unknown kind reads as {:?}",
        unknown.kind()
    );
}

#[test]
fn tool_summaries_and_sizes() {
    for (mb, want) in
        [(0, "0 MB"), (1023, "1023 MB"), (1024, "1.00 GB"), (1832, "1.79 GB"), (6143, "6.00 GB")]
    {
        let got = format_size(mb);
        assert_eq!(got, want, "format_size({mb}) = {got:?}, want {want:?}");
    }
    let (mut x, _, _) = test_xcode_viewer();
    let got = x.summary();
    assert_eq!(got, "3.01 GB total · 5 entries", "summary {got:?}");
    let (count, mb) = x.stale();
    assert!(count == 2 && mb == 2132, "stale: {count} entries, {mb} MB");
    let text = frame_text(&x.frame(24, 100));
    for want in
        ["DERIVED DATA", "3.01 GB total · 5 entries", "Clean 2 stale", "Shared cache", "1.79 GB", "Delete"]
    {
        assert!(text.contains(want), "the Xcode pane lacks {want:?}:\n{text}");
    }
    // One entry is still "entries", as in the app.
    x.entries = x.entries[3..4].to_vec();
    let got = x.summary();
    assert_eq!(got, "40 MB total · 1 entries", "summary of one entry {got:?}");
    assert!(!frame_text(&x.frame(24, 100)).contains("Clean"), "the clean button shows without stale entries");

    let (mut g, _, _) = test_gradle_viewer();
    let text = frame_text(&g.frame(24, 120));
    for want in [
        "GRADLE CACHE",
        "6.50 GB total",
        "modules-2",
        "DAEMONS",
        "Gradle 9.4.1",
        "PID 48213",
        "IDLE",
        "BUSY",
        "JDK 21",
        "12g",
        "2.8 GB",
        "2h 14m",
        "3%",
        "88%",
        "512 MB",
        "Kill",
        "Help",
    ] {
        assert!(text.contains(want), "the Gradle pane lacks {want:?}:\n{text}");
    }
}

#[test]
fn gradle_empty_and_loading_states() {
    let mut v = GradleViewer::default();
    test_tools(&mut v.tool);
    let text = frame_text(&v.frame(24, 80));
    assert!(
        !text.contains("GRADLE CACHE") && !text.contains("No Gradle daemons running"),
        "before anything arrived:\n{text}"
    );
    v.cache_loading = true;
    v.apply(Vec::new());
    let text = frame_text(&v.frame(24, 80));
    for want in ["GRADLE CACHE", "Calculating…", "Measuring cache size…", "No Gradle daemons running"] {
        assert!(text.contains(want), "while measuring, the pane lacks {want:?}:\n{text}");
    }
    // No cache folders: the section goes.
    v.measured(Vec::new(), None);
    let text = frame_text(&v.frame(24, 80));
    assert!(!text.contains("GRADLE CACHE"), "an empty cache still shows its section:\n{text}");
    // A failed measure ends the loading state and says why.
    v.cache_loading = true;
    v.measured(Vec::new(), Some("gradle.caches: no reply from jacad after 10m0s".into()));
    let text = frame_text(&v.frame(24, 80));
    assert!(!v.cache_loading && text.contains("no reply from jacad"), "after a failed measure:\n{text}");
}

#[test]
fn xcode_empty_and_loading_states() {
    let mut v = XcodeViewer::default();
    let (_, calls) = test_tools(&mut v.tool);
    v.loading = true;
    let text = frame_text(&v.frame(24, 80));
    assert!(
        text.contains("Scanning DerivedData…") && text.contains("0 MB total · 0 entries"),
        "while scanning:\n{text}"
    );
    v.scanned(Vec::new(), None);
    let text = frame_text(&v.frame(24, 80));
    assert!(text.contains("No DerivedData found"), "with nothing found:\n{text}");
    // r rescans, and a scan that fails says why.
    v.handle_key(b"r");
    let made = calls.made();
    assert!(made == ["xcode.list"] && !v.loading, "r made {made:?}, loading {}", v.loading);
    let text = frame_text(&v.frame(24, 80));
    assert!(text.contains("no reply"), "after a failed scan:\n{text}");
}

/// Every row is at most the pane's width and the frame at most its height, at any size, with
/// buttons armed, rows dimmed and a toast showing.
#[test]
fn tool_panes_fit_the_pane() {
    let (mut g, _, _) = test_gradle_viewer();
    let (mut x, _, _) = test_xcode_viewer();
    for state in ["idle", "armed"] {
        if state == "armed" {
            g.press(0);
            g.press(2);
            g.removing.insert(500, true);
            g.deleting.insert("8.7".to_string(), true);
            g.tool.flash("Couldn't kill 48213");
            x.press(0);
            x.press_clean();
            x.removing.insert("/dd/App-ccc".to_string(), true);
            x.tool.flash("Couldn't delete ModuleCache.noindex");
        }
        for rows in [1, 2, 3, 5, 8, 24, 50] {
            for cols in 1..=170 {
                for selected in 0..5 {
                    (g.tool.selected, g.tool.follow) = (selected, true);
                    check_widths(&format!("gradle {state}"), &g.frame(rows, cols), rows, cols);
                    (x.tool.selected, x.tool.follow) = (selected, true);
                    check_widths(&format!("xcode {state}"), &x.frame(rows, cols), rows, cols);
                }
            }
        }
    }
    // The keys popups fit too.
    for cols in (1..=100).step_by(3) {
        for rows in [2, 4, 10, 24] {
            check_widths("gradle help", &keys_box(&g.help_keys(), rows, cols), rows, cols);
            check_widths("xcode help", &keys_box(&x.help_keys(), rows, cols), rows, cols);
        }
    }
}

#[test]
fn tools_picker_fits_the_pane() {
    let mut p = ToolsPicker::default();
    for with_err in [false, true] {
        if with_err {
            p.err = "plugin pane open failed: no such entrypoint".to_string();
        }
        for rows in [1, 2, 3, 4, 10, 24] {
            for cols in 1..=120 {
                check_widths("picker", &p.frame(rows, cols), rows, cols);
                for (i, row) in panel_frame(p.frame(rows, cols), rows, cols).iter().enumerate() {
                    let got = plain_width(row);
                    assert_eq!(got, cols, "picker panel row {i} is {got} cells in a {cols}-cell pane");
                }
            }
        }
    }
    p.err = String::new();
    let text = frame_text(&p.frame(10, 40));
    assert!(
        text.contains("  Gradle") && text.contains("  Xcode") && text.contains(ESC_CLOSE),
        "picker reads:\n{text}"
    );
    assert!(
        TOOL_OPTIONS[0].tab == "Gradle - Jaca"
            && TOOL_OPTIONS[1].tab == "Xcode - Jaca"
            && TOOL_OPTIONS[0].entrypoint == "gradle"
            && TOOL_OPTIONS[1].entrypoint == "xcode",
        "options {:?}",
        *TOOL_OPTIONS
    );
}

/// The device picker never draws a row wider than the pane, nor more rows than it has.
#[test]
fn device_picker_fits_the_pane() {
    let mut d = DevicePicker { loaded: true, ..Default::default() };
    d.set_devices(vec![
        Device {
            id: "emulator-5554".to_string(),
            platform: "android".to_string(),
            model: "Pixel 9 Pro XL with a long name".to_string(),
            state: "unauthorized".to_string(),
        },
        Device {
            id: "A1".to_string(),
            platform: "iosSimulator".to_string(),
            model: "iPhone 17 Pro Max".to_string(),
            state: "shutdown".to_string(),
        },
    ]);
    for rows in [1, 2, 3, 4, 10, 24] {
        for cols in 1..=120 {
            for sel in [0, 1] {
                d.selected = sel;
                check_widths("device picker", &d.frame(rows, cols), rows, cols);
            }
        }
    }
    d.selected = 0;
    let text = frame_text(&d.frame(10, 100));
    assert!(text.contains("Unauthorized") && text.contains("Android"), "a wide picker reads:\n{text}");
}

#[test]
fn tools_picker_keys() {
    let mut p = ToolsPicker::default();
    p.frame(10, 40);
    p.handle_key(b"j");
    p.handle_key(b"j");
    assert_eq!(p.selected, 1, "two steps down selected {}", p.selected);
    p.handle_key(b"k");
    assert_eq!(p.selected, 0, "a step up selected {}", p.selected);
    assert!(p.handle_key(&[0x1b]) && p.handle_key(b"q"), "Esc and q should close the picker");
    assert!(
        p.handle_key(format!("\x1b[<0;{};2M", p.close_x0).as_bytes()),
        "a click on the close button should close the picker"
    );
    assert!(
        !p.handle_key(b"\x1b[<0;3;9M") && !p.handle_key(format!("\x1b[<0;{};2m", p.close_x0).as_bytes()),
        "a click under the options or a release closed the picker"
    );
}

#[test]
fn confirm_takes_two_presses_within_three_seconds() {
    // Go's bare toolPane; its owner here is a viewer the timers run with.
    let mut v = XcodeViewer::default();
    let (clock, _) = test_tools(&mut v.tool);
    assert!(!v.tool.confirm("a"), "the first press confirmed");
    assert!(v.tool.is_armed("a") && !v.tool.is_armed("b"), "the first press should arm its own button only");
    // Another button arms on its own and leaves the first armed.
    assert!(
        !v.tool.confirm("b") && v.tool.is_armed("a") && v.tool.is_armed("b"),
        "a second button should arm beside the first"
    );
    clock.advance(&mut v, ms(2900));
    assert!(v.tool.is_armed("a"), "the button lapsed before three seconds");
    assert!(v.tool.confirm("a"), "the second press within three seconds should confirm");
    assert!(!v.tool.is_armed("a"), "a confirmed button stays armed");
    clock.advance(&mut v, ms(100));
    assert!(!v.tool.is_armed("b"), "after three seconds {:?} is still armed", v.tool.armed);
    // Past the window a press arms again.
    assert!(!v.tool.confirm("b"), "a press after the window confirmed");
    // A press that re-arms outlives the timer of the lapsed one.
    clock.advance(&mut v, ARM_WINDOW);
    v.tool.confirm("b");
    clock.advance(&mut v, ARM_WINDOW - ms(1));
    assert!(v.tool.is_armed("b"), "the re-armed button lapsed early");
}

#[test]
fn toast_shows_for_its_life_and_is_replaced() {
    let mut v = XcodeViewer::default();
    let (clock, _) = test_tools(&mut v.tool);
    v.tool.flash("Killed 1");
    clock.advance(&mut v, ms(2000));
    v.tool.flash("Killed 2");
    clock.advance(&mut v, ms(600)); // the first toast's time: the second stays
    assert_eq!(v.tool.toast, "Killed 2", "toast {:?}, want the second", v.tool.toast);
    clock.advance(&mut v, ms(1999));
    assert_eq!(v.tool.toast, "Killed 2", "the toast went 1ms early");
    clock.advance(&mut v, ms(1));
    assert_eq!(v.tool.toast, "", "toast {:?} still shows after its life", v.tool.toast);
}

#[test]
fn gradle_keys_arm_then_kill() {
    let (mut v, clock, calls) = test_gradle_viewer();
    calls.set("gradle.kill", "true");
    // Rows are sorted by pid under the two cache folders.
    assert!(
        v.key_at(2) == "pid:500" && v.key_at(3) == "pid:48213" && v.key_at(4) == "pid:70000",
        "rows {:?} {:?} {:?}",
        v.key_at(2),
        v.key_at(3),
        v.key_at(4)
    );
    for _ in 0..3 {
        v.handle_key(b"j");
    }
    v.handle_key(b"x");
    assert!(
        calls.made().is_empty() && v.tool.is_armed("pid:48213"),
        "one press: calls {:?}, armed {:?}",
        calls.made(),
        v.tool.armed
    );
    let text = frame_text(&v.frame(24, 120));
    assert!(text.contains("Confirm kill?"), "the armed row lacks its label:\n{text}");
    // Left alone for three seconds it disarms, and the next press arms again.
    clock.advance(&mut v, ARM_WINDOW);
    let text = frame_text(&v.frame(24, 120));
    assert!(!text.contains("Confirm kill?"), "the button is still armed after three seconds:\n{text}");
    v.handle_key(b"\r");
    assert!(calls.made().is_empty(), "a press after the window killed: {:?}", calls.made());
    v.handle_key(&[0x7f]);
    assert!(calls.made() == ["gradle.kill 48213"], "two presses made {:?}", calls.made());
    // Dimmed until the fade ends, then gone with the toast.
    assert!(
        v.removing.get(&48213).copied().unwrap_or(false) && v.daemons.len() == 3 && v.tool.toast.is_empty(),
        "right after the kill: removing {:?}, {} daemons, toast {:?}",
        v.removing,
        v.daemons.len(),
        v.tool.toast
    );
    v.handle_key(b"x"); // a press on the row being removed does nothing
    assert!(
        calls.made().len() == 1 && !v.tool.is_armed("pid:48213"),
        "a press on a row being removed: calls {:?}, armed {:?}",
        calls.made(),
        v.tool.armed
    );
    clock.advance(&mut v, FADE_TIME);
    assert!(
        v.daemons.len() == 2
            && !v.removing.get(&48213).copied().unwrap_or(false)
            && v.tool.toast == "Killed 48213",
        "after the fade: {} daemons, toast {:?}",
        v.daemons.len(),
        v.tool.toast
    );
    clock.advance(&mut v, TOAST_LIFE);
    assert_eq!(v.tool.toast, "", "toast {:?} outlived its time", v.tool.toast);
}

#[test]
fn gradle_kill_outcomes() {
    // Killed: the row stays through later lists and the fade, then goes.
    let (mut v, clock, _) = test_gradle_viewer();
    v.removing.insert(500, true);
    v.killed(500, true);
    let rest = v.daemons[1..].to_vec();
    v.apply(rest); // jacad's next list no longer has it
    assert!(v.daemons.len() == 3 && v.daemons[0].pid == 500, "the row left before its fade: {:?}", v.daemons);
    clock.advance(&mut v, FADE_TIME);
    assert!(
        v.daemons.len() == 2
            && v.tool.toast == "Killed 500"
            && !v.removing.get(&500).copied().unwrap_or(false),
        "killed: {} daemons, toast {:?}",
        v.daemons.len(),
        v.tool.toast
    );

    // Not killed and no longer listed: it exited on its own, so the row goes without a toast.
    let (mut v, _, _) = test_gradle_viewer();
    v.removing.insert(500, true);
    let rest = v.daemons[1..].to_vec();
    v.apply(rest);
    v.killed(500, false);
    assert!(
        v.daemons.len() == 2 && v.tool.toast.is_empty() && !v.removing.get(&500).copied().unwrap_or(false),
        "already gone: {} daemons, toast {:?}",
        v.daemons.len(),
        v.tool.toast
    );

    // Not killed and still listed: the row comes back.
    let (mut v, _, calls) = test_gradle_viewer();
    calls.set("gradle.kill", "false");
    v.tool.selected = 2;
    v.press(2);
    v.press(2);
    assert!(
        v.daemons.len() == 3
            && !v.removing.get(&500).copied().unwrap_or(false)
            && v.tool.toast == "Couldn't kill 500",
        "failed kill: {} daemons, removing {:?}, toast {:?}",
        v.daemons.len(),
        v.removing,
        v.tool.toast
    );
    // A call that errors counts as not killed.
    calls.unset("gradle.kill");
    v.press(2);
    v.press(2);
    assert!(
        !v.removing.get(&500).copied().unwrap_or(false) && v.tool.toast == "Couldn't kill 500",
        "errored kill: removing {:?}, toast {:?}",
        v.removing,
        v.tool.toast
    );
}

#[test]
fn gradle_list_keeps_order_and_cursor() {
    let (mut v, _, _) = test_gradle_viewer();
    v.tool.selected = 3; // pid 48213
    let list: Vec<GradleDaemon> = unmarshal(
        r#"[{"pid":90000,"version":"9.0"},{"pid":48213,"version":"9.4.1"},{"pid":12,"version":"8.0"}]"#,
    )
    .unwrap();
    v.apply(list);
    assert!(
        v.daemons.len() == 3
            && v.daemons[0].pid == 12
            && v.daemons[1].pid == 48213
            && v.daemons[2].pid == 90000,
        "daemons {:?}",
        v.daemons
    );
    assert_eq!(v.key_at(v.tool.selected), "pid:48213", "the cursor moved to {:?}", v.key_at(v.tool.selected));
    // The row under the cursor goes: the cursor stays inside the list.
    v.apply(Vec::new());
    assert!(
        v.tool.selected == 1 && v.row_count() == 2,
        "cursor at {} of {} rows",
        v.tool.selected,
        v.row_count()
    );
    v.handle_event(Event::new(GRADLE_TOPIC, &format!("[{GRADLE_DAEMON_JSON}]")));
    assert!(v.daemons.len() == 1 && v.daemons[0].pid == 48213, "after an event: {:?}", v.daemons);
    v.handle_event(Event::new(GRADLE_TOPIC, r#"{"not":"a list"}"#));
    assert_eq!(v.daemons.len(), 1, "a bad event changed the list: {:?}", v.daemons);
}

#[test]
fn gradle_cache_delete() {
    let (mut v, _, calls) = test_gradle_viewer();
    calls.set("gradle.deleteCache modules-2", "true");
    calls.set("gradle.deleteCache 8.7", "false");
    v.press(1);
    assert!(calls.made().is_empty(), "one press deleted: {:?}", calls.made());
    let text = frame_text(&v.frame(24, 100));
    assert!(text.contains("Confirm?"), "the armed cache row lacks its label:\n{text}");
    v.press(1);
    assert!(
        v.caches.len() == 2
            && v.tool.toast == "Couldn't delete 8.7"
            && !v.deleting.get("8.7").copied().unwrap_or(false),
        "failed delete: {} folders, toast {:?}",
        v.caches.len(),
        v.tool.toast
    );
    v.tool.selected = 1;
    v.press(0);
    v.press(0);
    assert!(
        v.caches.len() == 1 && v.caches[0].name == "8.7" && v.tool.toast == "Deleted cache modules-2",
        "delete: {:?}, toast {:?}",
        v.caches,
        v.tool.toast
    );
    assert_eq!(v.key_at(v.tool.selected), "cache:8.7", "the cursor moved to {:?}", v.key_at(v.tool.selected));
    let got = frame_text(&v.frame(24, 100));
    assert!(got.contains("512 MB total"), "the total didn't follow the rows:\n{got}");
}

#[test]
fn gradle_refresh_lists_and_measures() {
    let (mut v, _, calls) = test_gradle_viewer();
    calls.set("gradle.list", &format!("[{GRADLE_DAEMON_JSON}]"));
    calls.set("gradle.caches", r#"[{"name":"modules-2","sizeMB":10}]"#);
    v.handle_key(b"r");
    assert_eq!(calls.made().join(","), "gradle.list,gradle.caches", "r made {:?}", calls.made());
    assert!(
        v.daemons.len() == 1 && v.caches.len() == 1 && v.cache_total_mb() == 10 && !v.cache_loading,
        "after r: {} daemons, caches {:?}",
        v.daemons.len(),
        v.caches
    );
    // A dropped update of the topic fetches the list.
    v.handle_event(Event::new(
        "events.dropped",
        &must_json(&DroppedNote { topic: GRADLE_TOPIC.to_string(), count: 1 }),
    ));
    let made = calls.made();
    assert!(made.len() == 3 && made[2] == "gradle.list", "a dropped update made {made:?}");
}

#[test]
fn xcode_delete_outcomes() {
    let (mut v, clock, calls) = test_xcode_viewer();
    calls.set("xcode.delete /dd/App-ccc", "true");
    calls.set("xcode.delete /dd/Old-aaa", "false");
    v.tool.selected = 3;
    v.handle_key(b"x");
    assert!(calls.made().is_empty() && v.tool.is_armed("/dd/App-ccc"), "one press: calls {:?}", calls.made());
    // A held key repeats, the first time after a delay: its repeats don't confirm what the
    // first press armed.
    clock.advance(&mut v, ms(400));
    for _ in 0..20 {
        v.handle_key(b"x");
        clock.advance(&mut v, ms(40));
    }
    clock.advance(&mut v, key_repeat().wait());
    assert!(
        calls.made().is_empty() && v.tool.is_armed("/dd/App-ccc"),
        "a held key confirmed: calls {:?}",
        calls.made()
    );
    // A second press does, once no repeat has followed it.
    clock.advance(&mut v, ms(600));
    v.handle_key(b"x");
    assert!(
        calls.made().is_empty(),
        "the second press acted before a repeat could follow: {:?}",
        calls.made()
    );
    clock.advance(&mut v, key_repeat().wait());
    assert!(
        calls.made().len() == 1
            && v.removing.get("/dd/App-ccc").copied().unwrap_or(false)
            && v.entries.len() == 5,
        "two presses: calls {:?}, removing {:?}",
        calls.made(),
        v.removing
    );
    clock.advance(&mut v, FADE_TIME);
    assert!(
        v.entries.len() == 4
            && v.tool.toast == "Deleted App"
            && !v.removing.get("/dd/App-ccc").copied().unwrap_or(false),
        "after the fade: {} entries, toast {:?}",
        v.entries.len(),
        v.tool.toast
    );
    let got = v.summary();
    assert_eq!(got, "2.97 GB total · 4 entries", "summary after a delete {got:?}");
    // A failed delete brings the row back.
    v.press(1);
    v.press(1);
    assert!(
        v.entries.len() == 4
            && !v.removing.get("/dd/Old-aaa").copied().unwrap_or(false)
            && v.tool.toast == "Couldn't delete Old",
        "failed delete: {} entries, removing {:?}, toast {:?}",
        v.entries.len(),
        v.removing,
        v.tool.toast
    );
}

#[test]
fn xcode_clean_stale_removes_every_stale_row() {
    let (mut v, clock, calls) = test_xcode_viewer();
    calls.set("xcode.delete /Users/me/Library/Developer/Xcode/DerivedData/Jaca-bqz", "true");
    calls.set("xcode.delete /dd/Old-aaa", "false");
    v.tool.selected = 3; // the live entry
    v.handle_key(b"S");
    assert!(calls.made().is_empty() && v.tool.is_armed(STALE_KEY), "one press: calls {:?}", calls.made());
    let text = frame_text(&v.frame(24, 100));
    assert!(text.contains("Confirm? (2.08 GB)"), "the armed clean button lacks its label:\n{text}");
    // A held S doesn't confirm; a second press does.
    clock.advance(&mut v, ms(400));
    for _ in 0..5 {
        v.handle_key(b"S");
        clock.advance(&mut v, ms(90));
    }
    clock.advance(&mut v, key_repeat().wait());
    assert!(calls.made().is_empty(), "a held key cleaned: {:?}", calls.made());
    clock.advance(&mut v, ms(600));
    v.handle_key(b"S");
    clock.advance(&mut v, key_repeat().wait());
    assert!(
        calls.made().len() == 2
            && v.removing.get("/dd/Old-aaa").copied().unwrap_or(false)
            && v.entries.len() == 5,
        "two presses: calls {:?}, removing {:?}",
        calls.made(),
        v.removing
    );
    // Nothing more starts while it runs.
    v.handle_key(b"S");
    v.handle_key(b"S");
    assert_eq!(calls.made().len(), 2, "pressed while cleaning: calls {:?}", calls.made());
    clock.advance(&mut v, FADE_TIME);
    assert!(
        v.entries.len() == 3 && v.tool.toast == "Deleted 1 stale" && v.removing.is_empty() && !v.cleaning,
        "after the fade: {:?}, toast {:?}",
        v.entries,
        v.tool.toast
    );
    for e in &v.entries {
        assert!(e.kind() != "stale", "stale entry {:?} is still listed", e.name);
    }
    assert_eq!(
        v.entries[v.tool.selected as usize].name, "App",
        "the cursor moved to {:?}",
        v.entries[v.tool.selected as usize].name
    );
    let got = v.summary();
    assert_eq!(got, "948 MB total · 3 entries", "summary after the clean {got:?}");
    // With no stale entries left the key does nothing.
    v.handle_key(b"S");
    assert!(!v.tool.is_armed(STALE_KEY), "the clean button armed without stale entries");
}

#[test]
fn tool_pane_mouse() {
    let _size = set_term_size(24, 100);
    let (term_rows, term_cols) = term_size();
    let click = |x: i64, y: i64| format!("\x1b[<0;{x};{y}M").into_bytes();

    let (mut v, _, calls) = test_gradle_viewer();
    calls.set("gradle.kill", "true");
    let frame = v.frame(term_rows, term_cols);
    // Each button's recorded columns hold its label.
    let mut y = 0;
    for (&row, line) in &v.tool.shown {
        if line.x0 == 0 {
            continue;
        }
        let plain = plain_chars(&frame[(row - 1) as usize]);
        assert!(
            line.x1 <= plain.len() as i64,
            "row {row}: button columns {}-{} past the row's {} cells",
            line.x0,
            line.x1,
            plain.len()
        );
        let got: String = plain[(line.x0 - 1) as usize..line.x1 as usize].iter().collect();
        assert!(got == " Kill " || got == " Delete ", "row {row}: button columns hold {got:?}");
        if line.item == 4 {
            y = row;
        }
    }
    assert!(y != 0, "the last daemon's row has no button");
    let line = v.tool.shown[&y].clone();
    // A click on the row selects it; one on its button also presses it.
    v.handle_key(&click(3, y));
    assert!(
        v.tool.selected == 4 && v.tool.armed.is_empty(),
        "a click on the row: selected {}, armed {:?}",
        v.tool.selected,
        v.tool.armed
    );
    v.handle_key(&click(line.x0, y));
    assert!(
        v.tool.is_armed("pid:70000") && calls.made().is_empty(),
        "a click on the button: armed {:?}, calls {:?}",
        v.tool.armed,
        calls.made()
    );
    v.frame(term_rows, term_cols);
    let x1 = v.tool.shown[&y].x1;
    v.handle_key(&click(x1, y));
    assert!(calls.made() == ["gradle.kill 70000"], "a second click made {:?}", calls.made());
    // A click on a heading does nothing, Help opens the keys, and a click closes them.
    v.handle_key(&click(3, 1));
    assert_eq!(v.tool.selected, 4, "a click on a heading selected {}", v.tool.selected);
    v.handle_key(&click(v.tool.help_x0, term_rows));
    assert!(v.tool.help, "a click on Help didn't open the keys");
    v.handle_key(&click(1, 1));
    assert!(!v.tool.help, "a click didn't close the keys");
    v.handle_key(b"?");
    assert!(!(v.handle_key(b"q") || v.tool.help), "q with the keys open should close them, not the pane");
    assert!(v.handle_key(b"q"), "q should quit the pane");

    let (mut x, _, _) = test_xcode_viewer();
    let frame = x.frame(term_rows, term_cols);
    let clean = x.tool.shown[&1].clone();
    let got: String = plain_chars(&frame[0])[(clean.x0 - 1) as usize..clean.x1 as usize].iter().collect();
    assert_eq!(got, " Clean 2 stale ", "the clean button's columns hold {got:?}");
    x.handle_key(&click(clean.x0, 1));
    assert!(x.tool.is_armed(STALE_KEY), "a click on the clean button didn't arm it");
}

#[test]
fn tool_pane_scrolls_to_the_cursor() {
    let _size = set_term_size(8, 80);

    let (mut v, _, _) = test_xcode_viewer();
    // Three rows of header and two of footer leave three for the list.
    let text = frame_text(&v.frame(8, 80));
    assert!(text.contains("Jaca") && !text.contains("Later"), "at the top:\n{text}");
    for _ in 0..10 {
        v.handle_key(b"j");
    }
    let text = frame_text(&v.frame(8, 80));
    assert!(
        v.tool.selected == 4
            && text.contains("Later")
            && !text.contains("Old")
            && text.contains("DERIVED DATA"),
        "at the bottom (selected {}):\n{text}",
        v.tool.selected
    );
    // The wheel scrolls without moving the cursor.
    v.handle_key(b"\x1b[<64;5;5M");
    let text = frame_text(&v.frame(8, 80));
    assert!(
        v.tool.selected == 4 && text.contains("Jaca"),
        "after the wheel (selected {}):\n{text}",
        v.tool.selected
    );
    v.handle_key(b"\x1b[5~");
    assert_eq!(v.tool.selected, 1, "PgUp selected {}, want 1", v.tool.selected);
}

#[test]
fn row_table_drops_columns_and_cuts() {
    let c = |text: &str, style: &str| Cell { text: text.to_string(), style: style.to_string() };
    let rows = vec![
        vec![
            c("Gradle 9.4.1", SGR_BOLD),
            c("PID 48213", SGR_DIM),
            c("IDLE", ""),
            Cell::default(),
            Cell::default(),
            c("2.8 GB", ""),
            c("2h 14m", ""),
            c("3%", ""),
            c(" Kill ", &SGR_RED),
        ],
        vec![
            c("Gradle 8.7", SGR_BOLD),
            c("PID 500", SGR_DIM),
            c("BUSY", &SGR_GREEN),
            c("JDK 21", ""),
            c("4g", ""),
            c("512 MB", ""),
            c("3m", ""),
            c("88%", ""),
            c(" Confirm kill? ", &SGR_RED),
        ],
    ];
    for w in 0..=140 {
        for (i, row) in DAEMON_TABLE.layout(&rows, w).iter().enumerate() {
            let plain = SGR.replace_all(&row.text, "").into_owned();
            // The cut column keeps a cell where there is none to give, which the pane's frame clips.
            let got = cell_width(&plain);
            assert!(!(got > w.max(0) && w >= 20), "row {i} is {got} cells in {w}");
            if row.x0 >= 0 {
                let got: String =
                    plain.chars().collect::<Vec<char>>()[row.x0 as usize..=row.x1 as usize].iter().collect();
                assert_eq!(got, rows[i][8].text, "at {w} cells row {i}'s button columns hold {got:?}");
            }
        }
    }
    let wide = DAEMON_TABLE.layout(&rows, 100);
    let got = SGR.replace_all(&wide[1].text, "").into_owned();
    assert!(
        cell_width(&got) == 100
            && got.ends_with(" Confirm kill? ")
            && got.starts_with("Gradle 8.7    PID 500 "),
        "wide row {got:?}"
    );
    // Narrow: the tags go first and the button last.
    let narrow = SGR.replace_all(&DAEMON_TABLE.layout(&rows, 40)[1].text, "").into_owned();
    assert!(
        !narrow.contains("JDK 21") && narrow.contains("Confirm kill?") && narrow.contains("Gradle"),
        "narrow row {narrow:?}"
    );
    let got = DAEMON_TABLE.layout(&[], 40);
    assert!(got.is_empty(), "no rows laid out as {got:?}");
    let got = DAEMON_TABLE.layout(&[vec![], vec![]], 40);
    assert!(got.len() == 2 && got[0].x0 == -1, "empty rows laid out as {got:?}");
}

#[test]
fn clip_middle() {
    // The test's name hides the function in this module: it is called by its full path.
    const PATH: &str = "/Users/me/wt/x/Jaca.xcodeproj";
    let got = crate::clip_middle(PATH, 40);
    assert_eq!(got, PATH, "a path that fits was cut: {got:?}");
    let got = crate::clip_middle(PATH, 15);
    assert_eq!(got, "/Users/…odeproj", "clip_middle(15) = {got:?}");
    for w in 0..=40 {
        for s in [PATH, "日本語のパス/プロジェクト.xcodeproj", ""] {
            let got = cell_width(&crate::clip_middle(s, w));
            assert!(got <= w, "clip_middle({s:?}, {w}) is {got} cells");
        }
    }
}

/// A key seen again when a repeat is due is one; a second press at another time is a press.
#[test]
fn repeat_timing() {
    let t = |delay: u64, interval: u64| RepeatTiming { delay: ms(delay), interval: ms(interval) };
    for (timing, since, due) in [
        (t(375, 90), ms(30), true),
        (t(375, 90), ms(90), true),
        (t(375, 90), ms(375), true),
        (t(375, 90), ms(420), true),
        (t(375, 90), ms(200), false),
        (t(375, 90), ms(600), false),
        (t(700, 450), ms(450), true),
        (t(700, 450), ms(580), true),
        (t(700, 450), ms(700), true),
        (t(700, 450), ms(1000), false),
        (t(1800, 2700), ms(2700), true),
        (t(1800, 2700), ms(1000), false),
    ] {
        let got = timing.due(since);
        assert_eq!(got, due, "{timing:?}: a key {since:?} after itself is a repeat: {got}, want {due}");
    }
    for (interval, want) in [
        (ms(30), ms(150)),
        (ms(90), ms(150)),
        (ms(180), ms(240)),
        (ms(450), ms(600)),
        (ms(1800), ms(2400)),
        (ms(2700), Duration::from_secs(3)),
    ] {
        let got = RepeatTiming { delay: ms(375), interval }.wait();
        assert_eq!(got, want, "interval {interval:?} waits {got:?}, want {want:?}");
    }
}

/// Holding a confirming key never confirms, however the system repeats and however long the
/// hold; two presses do.
#[test]
fn held_key_never_confirms() {
    let _saved = RepeatGuard(key_repeat());
    for delay in [225u64, 375, 700, 1800] {
        for interval in [30u64, 90, 180, 450, 900, 1800, 2700] {
            for off in [0i64, -60, 80] {
                // the first repeat on time, early, late
                set_key_repeat(RepeatTiming { delay: ms(delay), interval: ms(interval) });
                // Every hold length that ends just after a repeat, and a long one.
                for repeats in 1..=12 {
                    let (mut v, clock, calls) = test_xcode_viewer();
                    v.tool.selected = 3;
                    v.handle_key(b"x");
                    if repeats < 2 && off != 0 {
                        continue; // released before a second repeat: off time, it can't be told from a press
                    }
                    clock.advance(&mut v, ms((delay as i64 + off) as u64));
                    for i in 0..repeats {
                        v.handle_key(b"x");
                        if i < repeats - 1 {
                            clock.advance(&mut v, ms(interval));
                        }
                    }
                    clock.advance(&mut v, Duration::from_secs(5));
                    assert!(
                        calls.made().is_empty(),
                        "delay {delay}ms{off:+}ms, interval {interval}ms: a hold of {repeats} repeats deleted: {:?}",
                        calls.made()
                    );
                }
            }
            let (mut v, clock, calls) = test_xcode_viewer();
            v.tool.selected = 3;
            v.handle_key(b"x");
            clock.advance(&mut v, ms(delay + 200)); // not when a repeat is due
            if key_repeat().due(ms(delay + 200)) {
                continue;
            }
            v.handle_key(b"x");
            clock.advance(&mut v, key_repeat().wait());
            assert_eq!(
                calls.made().len(),
                1,
                "delay {delay}ms, interval {interval}ms: two presses made {:?}",
                calls.made()
            );
        }
    }
}

/// The snackbar shows over the bottom of a frame until its time is up.
#[test]
fn snackbar() {
    let frame = || -> Vec<String> { ["a", "b", "c", "d", "e", "f"].iter().map(|s| s.to_string()).collect() };
    let mut s = Snackbar::default();
    let got = s.over(frame(), 6, 40);
    assert_eq!(got, frame(), "an empty snackbar drew {got:?}");
    (s.text, s.until) = (COPIED_NOTICE.to_string(), add_duration(go_now(), Duration::from_secs(60)));
    let got = s.over(frame(), 6, 40);
    // Centered: 8 cells in 40 start at column 17.
    assert!(got[3].contains(" Copied ") && got[3].contains("\x1b[17G"), "row 4 is {:?}", got[3]);
    let got = s.over(frame()[..3].to_vec(), 3, 40);
    assert_eq!(got, frame()[..3].to_vec(), "a pane too short for it drew {got:?}");
    s.until = go_now() - chrono::TimeDelta::seconds(1);
    let got = s.over(frame(), 6, 40);
    assert!(got == frame() && s.text.is_empty(), "a lapsed snackbar drew {got:?}");
}
