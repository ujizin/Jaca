//! Port of cloud_home_test.go.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::TimeZone;
use serde_json::value::RawValue;

use super::*;
use crate::*;

/// CloudFake stands in for jacad: it records each call with its parameters and answers with the
/// JSON held for the method, or fails with the error held for it (as its text: Go's errors.New).
#[derive(Debug, Clone, Default)]
pub struct CloudFake {
    pub made: Vec<String>,
    pub results: HashMap<String, String>,
    pub errs: HashMap<String, String>,
}

impl CloudFake {
    /// call is the fake's CallFn: params of null are Go's nil params (the entry is the method
    /// alone); a held result is answered as raw JSON for the caller to decode.
    pub fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
        _timeout: Duration,
    ) -> Res<Option<Box<RawValue>>> {
        let mut entry = method.to_string();
        if !params.is_null() {
            let raw = marshal(&params).unwrap_or_default();
            entry += &format!(" {raw}");
        }
        self.made.push(entry);
        if let Some(err) = self.errs.get(method) {
            return Err(err.clone().into());
        }
        if let Some(result) = self.results.get(method) {
            return Ok(Some(RawValue::from_string(result.clone())?));
        }
        Ok(None)
    }

    /// calls are the recorded calls to one method.
    pub fn calls(&self, method: &str) -> Vec<String> {
        self.made
            .iter()
            .filter(|entry| *entry == method || entry.starts_with(&format!("{method} ")))
            .cloned()
            .collect()
    }
}

/// test_cloud_calls is the test clock and calls that run in place, for an owner O (the home, a
/// log-name sheet's test owner, the Projects viewer): now reads the clock, after queues on it,
/// call goes to the fake, and spawn runs the work and its result at once (Go's
/// `spawn = func(work) { work()() }`).
pub fn test_cloud_calls<O: 'static>() -> (Calls<O>, Rc<ToolClock<O>>, Arc<Mutex<CloudFake>>) {
    let start = chrono::Utc.with_ymd_and_hms(2026, 10, 7, 12, 0, 0).unwrap().fixed_offset();
    let clock = ToolClock::new(start);
    let fake = Arc::new(Mutex::new(CloudFake::default()));
    let call_fake = Arc::clone(&fake);
    let calls = Calls {
        now: clock.now_fn(),
        wall: clock.now_fn(),
        after: clock.after_fn(),
        call: Arc::new(move |method: &str, params, timeout| lock(&call_fake).call(method, params, timeout)),
        spawn: Rc::new(|owner: &mut O, work: Work<O>| work()(owner)),
    };
    (calls, clock, fake)
}

const CLOUD_STATE_JSON: &str = r#"{"binaryPath":"/opt/homebrew/bin/gcloud","isDetecting":false,
	"authState":{"state":"authenticated","account":"dev@example.com"},
	"projects":[
		{"projectID":"acme-prod","displayName":"Production","selectedLogName":"projects/acme-prod/logs/run.googleapis.com%2Fstdout",
		 "logNames":["projects/acme-prod/logs/run.googleapis.com%2Fstderr","projects/acme-prod/logs/run.googleapis.com%2Fstdout"]},
		{"projectID":"acme-staging","displayName":"","logNames":[]},
		{"projectID":"a-project-with-a-very-long-identifier-0123456789","displayName":"A display name that is far longer than any pane this is drawn in will ever be wide","logNames":[]}],
	"queryTemplates":[],"sqlTemplates":[]}"#;

struct CloudHomeFixture {
    h: Rc<RefCell<CloudHome>>,
    clock: Rc<ToolClock<CloudHome>>,
    fake: Arc<Mutex<CloudFake>>,
    launched: Rc<RefCell<Vec<CloudSessionSpec>>>,
    terminal: Arc<AtomicI64>,
}

/// test_cloud_home is a home on a pane that has quit, signed in, with three projects.
fn test_cloud_home() -> CloudHomeFixture {
    let quit = Pane::quit_pane();
    let (calls, clock, fake) = test_cloud_calls::<CloudHome>();
    let f = CloudHomeFixture {
        h: build_cloud_home(&quit, calls),
        clock,
        fake,
        launched: Rc::new(RefCell::new(Vec::new())),
        terminal: Arc::new(AtomicI64::new(0)),
    };
    {
        let mut h = f.h.borrow_mut();
        let launched = Rc::clone(&f.launched);
        h.launch = Rc::new(move |_: &mut CloudHome, spec: CloudSessionSpec| launched.borrow_mut().push(spec));
        let terminal = Arc::clone(&f.terminal);
        h.open_terminal = Arc::new(move || {
            terminal.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        h.apply(cloud_state_from(CLOUD_STATE_JSON));
        h.moved = false; // as after the first draw
    }
    f
}

fn cloud_state_from(raw: &str) -> CloudState {
    unmarshal::<CloudState>(raw).unwrap()
}

fn with_auth(st: CloudState, state: &str, account: &str) -> CloudState {
    let mut st = st;
    st.auth_state = CloudAuthState { state: state.to_string(), account: account.to_string() };
    if state == CLOUD_AUTH_NOT_INSTALLED {
        st.binary_path = String::new();
    }
    st
}

/// plain_frame is a frame's rows joined by newlines, without styles.
pub fn plain_frame(rows: &[String]) -> String {
    SGR.replace_all(&rows.join("\n"), "").into_owned()
}

const CLOUD_SIZES: [[i64; 2]; 8] =
    [[40, 160], [30, 100], [24, 80], [60, 220], [20, 50], [12, 30], [5, 9], [2, 3]];

/// check_frame checks a frame has rows rows, none wider than cols cells.
pub fn check_frame(name: &str, frame: &[String], rows: i64, cols: i64) {
    assert!(frame.len() as i64 == rows, "{name} at {rows}x{cols}: {} rows", frame.len());
    for (i, row) in frame.iter().enumerate() {
        let w = plain_width(row);
        assert!(
            w <= cols,
            "{name} at {rows}x{cols}: row {i} is {w} cells: {}",
            go_quote(&SGR.replace_all(row, ""))
        );
    }
}

/// check_sheet draws the sheet at each of the test sizes: from want_from up it must draw, and
/// every row must be as wide as the border and inside the pane. owner is the sheet's owner, with
/// the sheet out of its slot.
pub fn check_sheet<O>(name: &str, s: &mut dyn CloudSheet<O>, owner: &mut O, want_from: [i64; 2]) {
    for size in CLOUD_SIZES {
        let (box_, top, left) = s.box_(owner, size[0], size[1]);
        if box_.is_empty() {
            assert!(
                !(size[0] >= want_from[0] && size[1] >= want_from[1]),
                "{name}: no popup at {}x{}",
                size[0],
                size[1]
            );
            continue;
        }
        assert!(
            top + box_.len() as i64 <= size[0],
            "{name} at {}x{}: {} rows from row {top}",
            size[0],
            size[1],
            box_.len()
        );
        let border = plain_width(&box_[0]);
        for (i, row) in box_.iter().enumerate() {
            let w = plain_width(row);
            assert!(
                w == border && left + w <= size[1],
                "{name} at {}x{}: row {i} is {w} cells, the border {border}: {}",
                size[0],
                size[1],
                go_quote(&SGR.replace_all(row, ""))
            );
        }
    }
    s.box_(owner, 40, 120); // a sheet takes keys as it was last drawn: leave it drawn in a pane that holds it
}

pub fn itoa(n: i64) -> String {
    marshal(&n).unwrap()
}

/// type_text sends text to a sheet a character at a time, as typed.
pub fn type_text<O>(s: &mut dyn CloudSheet<O>, owner: &mut O, text: &str) {
    for r in text.chars() {
        s.key(owner, r.to_string().as_bytes());
    }
}

impl CloudHomeFixture {
    /// click_on presses the left button on the first cell of text on the home as last drawn.
    fn click_on(&self, rows: i64, cols: i64, text: &str, nth: i64) {
        let mut nth = nth;
        let frame = self.h.borrow_mut().frame(rows, cols);
        for (y, row) in frame.iter().enumerate() {
            let plain = SGR.replace_all(row, "").into_owned();
            if let Some(i) = plain.find(text) {
                if nth > 0 {
                    nth -= 1;
                    continue;
                }
                let x = cell_width(&plain[..i]) + 1;
                let key = format!("\x1b[<0;{};{}M", itoa(x + 1), itoa(y as i64 + 1));
                self.h.borrow_mut().handle_key(key.as_bytes());
                return;
            }
        }
        panic!("no {} on the home:\n{}", go_quote(text), plain_frame(&frame));
    }

    fn advance(&self, d: Duration) {
        self.clock.advance(&mut self.h.borrow_mut(), d);
    }

    fn key(&self, k: &[u8]) -> bool {
        self.h.borrow_mut().handle_key(k)
    }

    fn calls(&self, method: &str) -> Vec<String> {
        lock(&self.fake).calls(method)
    }

    fn made(&self) -> Vec<String> {
        lock(&self.fake).made.clone()
    }

    fn launched(&self) -> Vec<CloudSessionSpec> {
        self.launched.borrow().clone()
    }

    /// sheet_is_a reports whether the open sheet is an S (Go's `f.h.sheet.(*S)`).
    fn sheet_is_a<S: 'static>(&self) -> bool {
        self.h.borrow_mut().sheet.as_mut().is_some_and(|s| s.as_any_mut().is::<S>())
    }

    fn has_sheet(&self) -> bool {
        self.h.borrow().sheet.is_some()
    }

    /// with_open runs f on the open sheet, an S (the test fails when it is not one).
    fn with_open<S: 'static, R>(&self, f: impl FnOnce(&mut S) -> R) -> R {
        let mut h = self.h.borrow_mut();
        let s = h.sheet.as_mut().and_then(|s| s.as_any_mut().downcast_mut::<S>()).expect("the open sheet");
        f(s)
    }

    /// sheet_box is the open sheet's box at rows by cols, with where it goes.
    fn sheet_box(&self, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        let mut out = (Vec::new(), 0, 0);
        self.h.borrow_mut().with_sheet(|s, h| out = s.box_(h, rows, cols));
        out
    }

    fn type_text(&self, text: &str) {
        self.h.borrow_mut().with_sheet(|s, h| type_text(s, h, text));
    }

    fn check_sheet(&self, name: &str, want_from: [i64; 2]) {
        self.h.borrow_mut().with_sheet(|s, h| check_sheet(name, s, h, want_from));
    }

    /// hold_spawn makes spawn keep the work's result until finish runs it (Go's
    /// `f.h.spawn = func(work func() func()) { finish = work() }`).
    fn hold_spawn(&self) -> Rc<RefCell<Option<Then<CloudHome>>>> {
        let slot: Rc<RefCell<Option<Then<CloudHome>>>> = Rc::new(RefCell::new(None));
        let keep = Rc::clone(&slot);
        self.h.borrow_mut().cloud_calls.spawn =
            Rc::new(move |_: &mut CloudHome, work: Work<CloudHome>| *keep.borrow_mut() = Some(work()));
        slot
    }

    fn finish(&self, slot: &Rc<RefCell<Option<Then<CloudHome>>>>) {
        let then = slot.borrow_mut().take().expect("work in flight");
        then(&mut self.h.borrow_mut());
    }

    fn spawn_in_place(&self) {
        self.h.borrow_mut().cloud_calls.spawn = Rc::new(|h: &mut CloudHome, work: Work<CloudHome>| work()(h));
    }
}

// Every row of the home fits the pane, in each auth state, with and without projects.
#[test]
fn cloud_home_rows_fit() {
    let f = test_cloud_home();
    let base = f.h.borrow().state.clone();
    let mut empty = base.clone();
    empty.projects = Vec::new();
    let states = [
        ("signed in", base.clone()),
        ("not installed", with_auth(base.clone(), CLOUD_AUTH_NOT_INSTALLED, "")),
        ("signed out", with_auth(base.clone(), CLOUD_AUTH_NOT_AUTHENTICATED, "")),
        ("empty", empty.clone()),
        ("empty, out", with_auth(empty.clone(), CLOUD_AUTH_NOT_AUTHENTICATED, "")),
    ];
    for (name, st) in states {
        let mut h = f.h.borrow_mut();
        h.apply(st);
        h.flash(&format!("Removed {}", base.projects[2].title()));
        for size in CLOUD_SIZES {
            for selected in 0..base.projects.len() as i64 {
                (h.selected, h.follow) = (selected, true);
                let frame = h.frame(size[0], size[1]);
                check_frame(name, &frame, size[0], size[1]);
            }
        }
    }
    // Before any state arrives the body is empty, not the empty state.
    let quit = Pane::quit_pane();
    let (calls, _, _) = test_cloud_calls::<CloudHome>();
    let fresh = build_cloud_home(&quit, calls);
    let frame = fresh.borrow_mut().frame(24, 80);
    check_frame("fresh", &frame, 24, 80);
    let got = plain_frame(&frame);
    assert!(
        !got.contains("No GCP projects yet") && got.contains("—"),
        "a home with no state shows {}",
        go_quote(&got)
    );
}

#[test]
fn cloud_home_account_and_banner() {
    let f = test_cloud_home();
    let base = f.h.borrow().state.clone();
    let mut detecting = with_auth(base.clone(), CLOUD_AUTH_UNKNOWN, "");
    detecting.is_detecting = true;
    struct Step {
        name: &'static str,
        state: CloudState,
        account: &'static str,
        banner: Vec<&'static str>,
        absent: Vec<&'static str>,
    }
    let steps = vec![
        Step {
            name: "detecting",
            state: detecting,
            account: "Detecting gcloud…",
            banner: vec![],
            absent: vec!["gcloud auth login", "Authentication required", "gcloud not found"],
        },
        Step {
            name: "unknown",
            state: with_auth(base.clone(), CLOUD_AUTH_UNKNOWN, ""),
            account: "—",
            banner: vec![],
            absent: vec!["gcloud auth login"],
        },
        Step {
            name: "not installed",
            state: with_auth(base.clone(), CLOUD_AUTH_NOT_INSTALLED, ""),
            account: "gcloud CLI not found",
            banner: vec![
                "gcloud not found",
                "The gcloud CLI wasn't found. Install the Google Cloud SDK, then click Re-check.",
            ],
            absent: vec!["gcloud auth login", "Open Terminal"],
        },
        Step {
            name: "signed out",
            state: with_auth(base.clone(), CLOUD_AUTH_NOT_AUTHENTICATED, ""),
            account: "Not signed in",
            banner: vec![
                "Authentication required",
                "Sign in to gcloud in a terminal, then click Re-check.",
                "│ gcloud auth login │",
                " Copy ",
                " Open Terminal ",
                " Re-check ",
            ],
            absent: vec!["gcloud not found"],
        },
        Step {
            name: "signed in",
            state: base.clone(),
            account: "Signed in as dev@example.com",
            banner: vec![],
            absent: vec!["Authentication required", "gcloud not found", "gcloud auth login"],
        },
    ];
    for step in steps {
        let mut h = f.h.borrow_mut();
        h.apply(step.state);
        let frame = h.frame(30, 120);
        let got = plain_frame(&frame);
        let row = SGR.replace_all(&frame[1], "").trim_end_matches(' ').to_string();
        assert!(
            row == step.account,
            "{}: the account line is {}, want {}",
            step.name,
            go_quote(&row),
            go_quote(step.account)
        );
        assert!(
            got.starts_with("CLOUD LOGGING"),
            "{}: the header starts {}",
            step.name,
            go_quote(&got.chars().take(20).collect::<String>())
        );
        for want in &step.banner {
            assert!(got.contains(want), "{}: {} is missing from\n{got}", step.name, go_quote(want));
        }
        for not in &step.absent {
            assert!(!got.contains(not), "{}: {} shows in\n{got}", step.name, go_quote(not));
        }
        for want in [" Re-check ", " From URL… ", " Add project "] {
            assert!(
                SGR.replace_all(&frame[0], "").contains(want),
                "{}: the header has no {}",
                step.name,
                go_quote(want)
            );
        }
    }
}

// The header's sheets open only when gcloud was found; the banner's buttons copy the command,
// open a terminal and re-check.
#[test]
fn cloud_home_header_and_banner_buttons() {
    let f = test_cloud_home();
    let copied = Arc::new(Mutex::new(String::new()));
    let into = Arc::clone(&copied);
    let _clipboard = COPY_TO_CLIPBOARD.set(Arc::new(move |text: &str| {
        *lock(&into) = text.to_string();
        Ok(())
    }));

    let st = f.h.borrow().state.clone();
    f.h.borrow_mut().apply(with_auth(st, CLOUD_AUTH_NOT_INSTALLED, ""));
    f.click_on(30, 120, " Add project ", 0);
    f.key(b"a");
    f.key(b"u");
    assert!(!f.has_sheet(), "a sheet opened without gcloud");
    f.click_on(30, 120, " Re-check ", 0);
    f.key(b"r");
    assert!(f.calls("cloud.detect").len() == 2, "Re-check made {:?}", f.made());

    f.h.borrow_mut().apply(with_auth(cloud_state_from(CLOUD_STATE_JSON), CLOUD_AUTH_NOT_AUTHENTICATED, ""));
    f.click_on(30, 120, " Copy ", 0);
    {
        let toast = f.h.borrow().toast.clone();
        let copied = lock(&copied).clone();
        assert!(
            copied == "gcloud auth login" && toast == "Copied",
            "Copy put {} on the clipboard and toasted {}",
            go_quote(&copied),
            go_quote(&toast)
        );
    }
    f.click_on(30, 120, " Open Terminal ", 0);
    let terminal = f.terminal.load(Ordering::SeqCst);
    assert!(terminal == 1, "Open Terminal ran {terminal} times");
    f.h.borrow_mut().open_terminal = Arc::new(|| Err("no workspace".into()));
    f.click_on(30, 120, " Open Terminal ", 0);
    let err = f.h.borrow().err.clone();
    assert!(err == "no workspace", "a failed terminal shows {}", go_quote(&err));
    f.click_on(30, 120, " Re-check ", 1); // the banner's
    assert!(f.calls("cloud.detect").len() == 3, "the banner's Re-check made {:?}", f.made());
    f.click_on(30, 120, " From URL… ", 0);
    assert!(f.sheet_is_a::<UrlSheet>(), "From URL… opened another sheet");
    f.key(&[0x1b]);
    f.click_on(30, 120, " Add project ", 0);
    assert!(f.sheet_is_a::<AddProjectSheet>(), "Add project opened another sheet");
    f.key(&[0x1b]);
    assert!(!f.has_sheet(), "Esc left the sheet open");
    f.click_on(30, 120, "Help", 0);
    assert!(f.h.borrow().help, "Help didn't open the keys");
}

// While the home shows "Not signed in" it re-checks every three seconds, one call at a time,
// and stops once signed in or away.
#[test]
fn cloud_home_auth_polling() {
    let f = test_cloud_home();
    let checks = || f.calls("cloud.refreshAuth").len();
    f.advance(Duration::from_secs(10));
    assert!(checks() == 0, "a signed-in home re-checked: {:?}", f.made());
    let st = f.h.borrow().state.clone();
    let signed_out = with_auth(st, CLOUD_AUTH_NOT_AUTHENTICATED, "");
    f.h.borrow_mut().apply(signed_out.clone());
    f.h.borrow_mut().apply(signed_out.clone()); // a second state must not start a second timer
    f.advance(Duration::from_secs(2));
    assert!(checks() == 0, "re-checked before three seconds");
    f.advance(Duration::from_secs(1));
    f.advance(Duration::from_secs(3));
    assert!(checks() == 2, "{} checks after six seconds", checks());
    // A check still in flight holds the next one back.
    let finish = f.hold_spawn();
    f.advance(Duration::from_secs(3));
    f.advance(Duration::from_secs(3));
    assert!(checks() == 3, "{} checks with one in flight", checks());
    f.finish(&finish);
    f.spawn_in_place();
    f.advance(Duration::from_secs(3));
    assert!(checks() == 4, "{} checks after the slow one answered", checks());
    // A session took the pane: no checks until the home is back.
    f.h.borrow_mut().away = true;
    f.advance(Duration::from_secs(9));
    assert!(checks() == 4, "{} checks while away", checks());
    let signed_out_json = marshal(&signed_out).unwrap();
    lock(&f.fake).results.insert("cloud.state".into(), signed_out_json);
    f.h.borrow_mut().back();
    f.advance(Duration::from_secs(3));
    assert!(checks() == 5, "{} checks after coming back", checks());
    assert!(f.calls("cloud.state").len() == 1, "coming back didn't read the state: {:?}", f.made());
    let st = f.h.borrow().state.clone();
    f.h.borrow_mut().apply(with_auth(st, CLOUD_AUTH_AUTHENTICATED, "dev@example.com"));
    f.advance(Duration::from_secs(9));
    assert!(checks() == 5, "{} checks once signed in", checks());
}

#[test]
fn cloud_home_project_rows() {
    let f = test_cloud_home();
    let got = plain_frame(&f.h.borrow_mut().frame(40, 160));
    for want in [
        "Production",
        "acme-prod · run.googleapis.com/stdout",
        "acme-staging · no log name selected",
        " Log names ",
        " Rename ",
        " Remove ",
        " New session ",
    ] {
        assert!(got.contains(want), "{} is missing from\n{got}", go_quote(want));
    }
    assert!(!got.contains("No GCP projects yet"), "the empty state shows with projects");

    // A new state replaces the rows, and the cursor stays on its project.
    f.h.borrow_mut().selected = 1;
    let mut next = cloud_state_from(
        r#"{"binaryPath":"/usr/bin/gcloud","authState":{"state":"authenticated","account":"a@b.c"},
		"projects":[{"projectID":"zeta","displayName":"Zeta"},{"projectID":"other"},{"projectID":"acme-staging","displayName":"Staging"}]}"#,
    );
    f.h.borrow_mut().apply(next.clone());
    let selected = f.h.borrow().selected;
    assert!(selected == 2, "the cursor is on row {selected}");
    let got = plain_frame(&f.h.borrow_mut().frame(40, 160));
    assert!(
        got.contains("Zeta") && got.contains("Staging") && !got.contains("Production"),
        "the rows didn't follow the state:\n{got}"
    );
    assert!(got.contains("Signed in as a@b.c"), "the account didn't follow the state:\n{got}");

    next.projects = Vec::new();
    f.h.borrow_mut().apply(next);
    let got = plain_frame(&f.h.borrow_mut().frame(40, 160));
    for want in
        ["No GCP projects yet", "Add a project id to start streaming its Cloud Logging.", " Add project "]
    {
        assert!(got.contains(want), "the empty state has no {}:\n{got}", go_quote(want));
    }
    f.key(b"\r");
    assert!(f.sheet_is_a::<AddProjectSheet>(), "Enter on the empty state opened another sheet");
}

#[test]
fn cloud_home_events() {
    let f = test_cloud_home();
    f.h.borrow_mut().handle_event(Event::new(
        CLOUD_STATE_TOPIC,
        r#"{"authState":{"state":"notInstalled"},"projects":[]}"#,
    ));
    {
        let h = f.h.borrow();
        assert!(
            h.account_line() == "gcloud CLI not found" && h.state.projects.is_empty() && !h.available(),
            "the event left {:?}",
            h.state
        );
    }
    lock(&f.fake).results.insert("cloud.state".into(), CLOUD_STATE_JSON.into());
    f.h.borrow_mut().handle_event(Event::new("events.dropped", r#"{"topic":"devices.list","count":1}"#));
    assert!(f.calls("cloud.state").is_empty(), "another topic's drop fetched the state");
    f.h.borrow_mut().handle_event(Event::new("events.dropped", r#"{"topic":"cloud.state","count":2}"#));
    {
        let h = f.h.borrow();
        assert!(
            h.state.projects.len() == 3 && h.account_line() == "Signed in as dev@example.com",
            "a dropped state wasn't fetched: {:?}",
            h.state
        );
    }
    // Go sends the bytes `not json`. A Rust Event holds valid JSON only (Event::new turns text
    // that is not JSON into null), so the unreadable event here is a JSON string, which no
    // cloud.state decodes from either.
    f.h.borrow_mut().handle_event(Event::new(CLOUD_STATE_TOPIC, r#""not json""#));
    assert!(f.h.borrow().state.projects.len() == 3, "an unreadable event cleared the state");
}

#[test]
fn cloud_home_remove_takes_two_presses() {
    let f = test_cloud_home();
    let removed = || f.calls("cloud.removeProject");
    f.key(b"x");
    assert!(removed().is_empty(), "one press removed the project");
    let got = plain_frame(&f.h.borrow_mut().frame(40, 160));
    assert!(got.contains(" Confirm? ") && got.matches(" Remove ").count() == 2, "the armed row reads\n{got}");
    // The window lapses: the next press arms again.
    f.advance(Duration::from_secs(3));
    let got = plain_frame(&f.h.borrow_mut().frame(40, 160));
    assert!(!got.contains("Confirm?"), "the button is still armed after three seconds:\n{got}");
    f.key(&[0x7f]);
    assert!(removed().is_empty(), "a press after the window removed the project");
    // Another row's button is armed on its own.
    f.key(b"j");
    f.key(b"x");
    assert!(removed().is_empty(), "a press on another row confirmed the first");
    f.key(b"k");
    f.advance(Duration::from_secs(1));
    f.click_on(40, 160, " Confirm? ", 0);
    let got = removed();
    assert!(
        got.len() == 1 && got[0] == r#"cloud.removeProject {"id":"acme-prod"}"#,
        "the second press made {got:?}"
    );
    let toast = f.h.borrow().toast.clone();
    assert!(toast == "Removed Production", "the toast is {}", go_quote(&toast));
    f.advance(Duration::from_millis(2599));
    assert!(!f.h.borrow().toast.is_empty(), "the toast went early");
    f.advance(Duration::from_millis(1));
    let toast = f.h.borrow().toast.clone();
    assert!(toast.is_empty(), "the toast {} outlived its time", go_quote(&toast));
}

#[test]
fn cloud_home_actions() {
    let f = test_cloud_home();
    // Enter presses the action under the cursor, New session at first.
    f.key(b"\r");
    assert!(f.launched().len() == 1, "Enter launched {} sessions", f.launched().len());
    let spec = f.launched()[0].clone();
    assert!(
        spec.config.project_id == "acme-prod"
            && spec.config.log_name == "projects/acme-prod/logs/run.googleapis.com%2Fstdout"
            && spec.config.raw_filter.is_empty()
            && spec.name == "Production"
            && !spec.auto_start,
        "the session is {spec:?}"
    );
    f.key(b"j");
    f.key(b"n");
    let spec = f.launched()[1].clone();
    assert!(
        spec.config.project_id == "acme-staging"
            && spec.config.log_name.is_empty()
            && spec.name == "acme-staging",
        "the session is {spec:?}"
    );

    // Left and Right, Tab and Shift-Tab move over the row's actions.
    f.key(b"\x1b[D");
    let action = f.h.borrow().action;
    assert!(action == ACTION_REMOVE, "Left chose action {action}");
    f.key(b"\t");
    f.key(b"\t");
    let action = f.h.borrow().action;
    assert!(action == ACTION_LOG_NAMES, "Tab wrapped to action {action}");
    f.key(b"\x1b[Z");
    f.key(b"\x1b[C");
    f.key(b"\x1b[C");
    let action = f.h.borrow().action;
    assert!(action == ACTION_RENAME, "the action is {action}");
    f.key(b"\r");
    assert!(f.sheet_is_a::<RenameSheet>(), "Enter on Rename opened another sheet");
    let project_id = f.with_open(|s: &mut RenameSheet| s.project_id.clone());
    assert!(project_id == "acme-staging", "Enter on Rename opened the sheet for {project_id}");
    f.key(&[0x1b]);

    // A click on a button presses it on its own row.
    f.click_on(40, 160, " Log names ", 0);
    let selected = f.h.borrow().selected;
    assert!(f.sheet_is_a::<LogNameSheet<CloudHome>>(), "the click opened another sheet on row {selected}");
    let project_id = f.with_open(|s: &mut LogNameSheet<CloudHome>| s.project.project_id.clone());
    assert!(project_id == "acme-prod" && selected == 0, "the click opened {project_id} on row {selected}");
    f.key(&[0x1b]);
    assert!(!f.has_sheet(), "Esc left the log names open");
    // A click on a row selects it.
    f.click_on(40, 160, "acme-staging · no log name selected", 0);
    let selected = f.h.borrow().selected;
    assert!(selected == 1, "the click selected row {selected}");
    assert!(f.key(b"q") && f.key(&[0x03]), "q and Ctrl-C don't quit");
}

#[test]
fn cloud_add_project_sheet() {
    let f = test_cloud_home();
    let open = || {
        f.advance(HUSH_TIME); // past the quiet that follows a sheet closing on its result
        f.key(b"a");
        assert!(f.sheet_is_a::<AddProjectSheet>(), "a opened another sheet");
    };
    open();
    f.check_sheet("add", [12, 40]);
    let (box_, _, _) = f.sheet_box(30, 100);
    let got = plain_frame(&box_);
    for want in [
        "Add a GCP project",
        "PROJECT ID",
        "my-gcp-project-123",
        "DISPLAY NAME (OPTIONAL)",
        "Production",
        " Add project ",
        ESC_CLOSE,
    ] {
        assert!(got.contains(want), "{} is missing from\n{got}", go_quote(want));
    }
    // A blank id submits nothing.
    f.type_text("  ");
    f.key(b"\r");
    assert!(f.calls("cloud.addProject").is_empty() && f.has_sheet(), "a blank id was submitted");

    // A failure stays in the sheet with its message.
    lock(&f.fake).results.insert(
        "cloud.addProject".into(),
        r#"{"result":"failure","message":"Project not found or no access."}"#.into(),
    );
    f.type_text("new-one");
    f.key(b"\t");
    f.type_text("Fresh");
    f.key(b"\r");
    let got = f.calls("cloud.addProject");
    assert!(
        got.len() == 1 && got[0] == r#"cloud.addProject {"displayName":"Fresh","id":"new-one"}"#,
        "the sheet made {got:?}"
    );
    {
        let toast = f.h.borrow().toast.clone();
        let (err, validating) = f.with_open(|s: &mut AddProjectSheet| (s.err.clone(), s.validating));
        assert!(
            err == "Project not found or no access." && !validating && toast.is_empty(),
            "after a failure: err {}, toast {}",
            go_quote(&err),
            go_quote(&toast)
        );
    }
    f.check_sheet("add failed", [12, 40]);
    let (box_, _, _) = f.sheet_box(30, 100);
    assert!(
        plain_frame(&box_).contains("Project not found or no access."),
        "the failure isn't drawn:\n{}",
        plain_frame(&box_)
    );

    // A call that fails reads as the app's fallback.
    lock(&f.fake).errs.insert("cloud.addProject".into(), "no reply".into());
    f.key(b"\r");
    let err = f.with_open(|s: &mut AddProjectSheet| s.err.clone());
    assert!(err == "Couldn't validate the project.", "a failed call reads {}", go_quote(&err));
    lock(&f.fake).errs.remove("cloud.addProject");

    // Added closes the sheet and toasts the title.
    lock(&f.fake).results.insert("cloud.addProject".into(), r#"{"result":"added"}"#.into());
    f.key(b"\r");
    let toast = f.h.borrow().toast.clone();
    assert!(!f.has_sheet() && toast == "Added Fresh", "after added: toast {}", go_quote(&toast));

    // Already there closes it without a toast.
    f.advance(Duration::from_secs(3));
    open();
    lock(&f.fake).results.insert("cloud.addProject".into(), r#"{"result":"alreadyExists"}"#.into());
    f.type_text("acme-prod");
    f.key(b"\r");
    let toast = f.h.borrow().toast.clone();
    assert!(!f.has_sheet() && toast.is_empty(), "after alreadyExists: toast {}", go_quote(&toast));

    // While the call is in flight the button reads Validating… and a second Enter does nothing.
    open();
    let finish = f.hold_spawn();
    lock(&f.fake).results.insert("cloud.addProject".into(), r#"{"result":"added"}"#.into());
    f.type_text("slow");
    f.key(b"\r");
    f.key(b"\r");
    let (box_, _, _) = f.sheet_box(30, 100);
    assert!(
        plain_frame(&box_).contains(" Validating… ") && !plain_frame(&box_).contains(" Add project "),
        "in flight the sheet reads\n{}",
        plain_frame(&box_)
    );
    f.finish(&finish);
    let toast = f.h.borrow().toast.clone();
    assert!(
        !f.has_sheet() && toast == "Added slow" && f.calls("cloud.addProject").len() == 5,
        "after the slow add: toast {}, calls {:?}",
        go_quote(&toast),
        f.made()
    );
}

#[test]
fn cloud_url_sheet() {
    let f = test_cloud_home();
    f.key(b"u");
    assert!(f.sheet_is_a::<UrlSheet>(), "u opened another sheet");
    f.check_sheet("url", [12, 40]);
    let (box_, _, _) = f.sheet_box(30, 100);
    let got = plain_frame(&box_);
    for want in [
        "New session from URL",
        "Paste a Logs Explorer URL (console.cloud.google.com/logs/query…).",
        "https://console.cloud.google.com/logs/query;query=…?project=…",
        " Start session ",
    ] {
        assert!(got.contains(want), "{} is missing from\n{got}", go_quote(want));
    }
    assert!(!got.contains("PROJECT") && !got.contains("FILTER"), "an empty field has a preview:\n{got}");
    // No project: the button is disabled and Enter says why.
    let click_submit = || {
        f.h.borrow_mut().with_sheet(|s, h| {
            let (box_, top, left) = s.box_(h, 30, 100);
            for (y, row) in box_.iter().enumerate() {
                let plain = SGR.replace_all(row, "").into_owned();
                if let Some(i) = plain.find(" Start session ") {
                    s.mouse(
                        h,
                        MouseEvent {
                            button: 0,
                            x: left + cell_width(&plain[..i]) + 2,
                            y: top + y as i64 + 1,
                            press: true,
                        },
                    );
                }
            }
        });
    };
    let url_err = || f.with_open(|s: &mut UrlSheet| s.err.clone());
    f.type_text("https://example.com/nothing");
    click_submit();
    assert!(
        url_err().is_empty() && f.launched().is_empty(),
        "a disabled button acted: err {}",
        go_quote(&url_err())
    );
    f.key(b"\r");
    // Enter is as disabled as the button
    assert!(
        url_err().is_empty() && f.launched().is_empty(),
        "Enter without a project: err {}",
        go_quote(&url_err())
    );
    f.check_sheet("url error", [12, 40]);

    // A pasted URL of a known project: the preview shows, and the session opens on its filter.
    f.with_open(|s: &mut UrlSheet| s.url.set(""));
    f.h.borrow_mut().with_sheet(|s, h| s.key(h, b"https://console.cloud.google.com/logs/query;query=severity%3E%3DERROR%0Aresource.type%3D%22cloud_run_revision%22;duration=PT1H?project=acme-prod"));
    assert!(url_err().is_empty(), "typing left the error {}", go_quote(&url_err()));
    let (box_, _, _) = f.sheet_box(30, 100);
    let got = plain_frame(&box_);
    for want in ["PROJECT", "acme-prod", "FILTER", "severity>=ERROR"] {
        assert!(got.contains(want), "the preview has no {}:\n{got}", go_quote(want));
    }
    f.check_sheet("url preview", [12, 40]);
    click_submit();
    assert!(
        !f.has_sheet() && f.launched().len() == 1 && f.calls("cloud.addProject").is_empty(),
        "a known project: {} sessions, calls {:?}",
        f.launched().len(),
        f.made()
    );
    let spec = f.launched()[0].clone();
    assert!(
        spec.config.project_id == "acme-prod"
            && spec.config.raw_filter == "severity>=ERROR\nresource.type=\"cloud_run_revision\""
            && spec.name == "Production"
            && !spec.auto_start,
        "the session is {spec:?}"
    );

    // An unknown project is added first; a failure stays in the sheet.
    f.key(b"u");
    assert!(f.sheet_is_a::<UrlSheet>(), "u opened another sheet");
    f.h.borrow_mut().with_sheet(|s, h| {
        s.key(
            h,
            b"https://console.cloud.google.com/logs/query;query=textPayload%3A%22boom%22?project=brand-new",
        )
    });
    lock(&f.fake).results.insert(
        "cloud.addProject".into(),
        r#"{"result":"failure","message":"Project not found or no access."}"#.into(),
    );
    f.key(b"\r");
    {
        let (err, working) = f.with_open(|s: &mut UrlSheet| (s.err.clone(), s.working));
        assert!(
            err == "Project not found or no access." && !working && f.launched().len() == 1,
            "a failed add: err {}, {} sessions",
            go_quote(&err),
            f.launched().len()
        );
    }
    lock(&f.fake).results.insert("cloud.addProject".into(), r#"{"result":"added"}"#.into());
    f.key(b"\r");
    let got = f.calls("cloud.addProject");
    assert!(
        got.len() == 2 && got[1] == r#"cloud.addProject {"displayName":"","id":"brand-new"}"#,
        "the sheet made {got:?}"
    );
    let toast = f.h.borrow().toast.clone();
    assert!(
        !f.has_sheet() && f.launched().len() == 2 && toast == "Added brand-new",
        "after the add: {} sessions, toast {}",
        f.launched().len(),
        go_quote(&toast)
    );
    let spec = f.launched()[1].clone();
    assert!(
        spec.config.project_id == "brand-new"
            && spec.config.raw_filter == r#"textPayload:"boom""#
            && spec.name == "brand-new",
        "the session is {spec:?}"
    );

    // In flight the button reads Starting….
    f.advance(HUSH_TIME);
    f.key(b"u");
    assert!(f.sheet_is_a::<UrlSheet>(), "u opened another sheet");
    f.h.borrow_mut()
        .with_sheet(|s, h| s.key(h, b"https://console.cloud.google.com/logs/query?project=slow-one"));
    let finish = f.hold_spawn();
    f.key(b"\r");
    f.key(b"\r");
    let (box_, _, _) = f.sheet_box(30, 100);
    assert!(plain_frame(&box_).contains(" Starting… "), "in flight the sheet reads\n{}", plain_frame(&box_));
    f.finish(&finish);
    assert!(
        f.launched().len() == 3 && f.calls("cloud.addProject").len() == 3,
        "the slow start: {} sessions, calls {:?}",
        f.launched().len(),
        f.made()
    );
}

#[test]
fn cloud_rename_sheet() {
    let f = test_cloud_home();
    f.key(b"e");
    assert!(f.sheet_is_a::<RenameSheet>(), "e opened another sheet");
    f.check_sheet("rename", [8, 40]);
    let name = f.with_open(|s: &mut RenameSheet| s.name.string());
    assert!(name == "Production", "the field starts as {}", go_quote(&name));
    f.with_open(|s: &mut RenameSheet| s.name.set(""));
    let (box_, _, _) = f.sheet_box(30, 100);
    for want in ["Rename project", "Display name", " Save ", " Cancel "] {
        assert!(
            plain_frame(&box_).contains(want),
            "{} is missing from\n{}",
            go_quote(want),
            plain_frame(&box_)
        );
    }
    f.type_text("Prod EU");
    f.key(b"\r");
    let got = f.calls("cloud.setDisplayName");
    assert!(
        got.len() == 1 && got[0] == r#"cloud.setDisplayName {"id":"acme-prod","name":"Prod EU"}"#,
        "Save made {got:?}"
    );
    let toast = f.h.borrow().toast.clone();
    assert!(!f.has_sheet() && toast == "Renamed", "after Save: toast {}", go_quote(&toast));
    // Cancel changes nothing.
    f.advance(Duration::from_secs(3));
    f.key(b"e");
    f.key(b"\t");
    f.key(b"\t");
    f.key(b"\r");
    let toast = f.h.borrow().toast.clone();
    assert!(
        !f.has_sheet() && toast.is_empty() && f.calls("cloud.setDisplayName").len() == 1,
        "after Cancel: toast {}, calls {:?}",
        go_quote(&toast),
        f.made()
    );
}

/// LnOwner is the log-name sheet's owner in these tests: what the fixture's done and flash
/// closures recorded.
#[derive(Default)]
struct LnOwner {
    closed: i64,
    flashed: Vec<String>,
}

struct LogNameFixture {
    s: LogNameSheet<LnOwner>,
    fake: Arc<Mutex<CloudFake>>,
    o: LnOwner,
}

impl LogNameFixture {
    fn made(&self) -> Vec<String> {
        lock(&self.fake).made.clone()
    }

    fn calls(&self, method: &str) -> Vec<String> {
        lock(&self.fake).calls(method)
    }

    fn key(&mut self, k: &[u8]) {
        self.s.key(&mut self.o, k);
    }

    fn type_text(&mut self, text: &str) {
        type_text(&mut self.s, &mut self.o, text);
    }

    fn box_(&mut self, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        self.s.box_(&mut self.o, rows, cols)
    }

    fn check_sheet(&mut self, name: &str, want_from: [i64; 2]) {
        check_sheet(name, &mut self.s, &mut self.o, want_from);
    }
}

/// test_log_name_sheet is a sheet over n cached names, the third of them selected.
fn test_log_name_sheet(n: i64) -> LogNameFixture {
    let (calls, _, fake) = test_cloud_calls::<LnOwner>();
    let mut p = CloudProject {
        project_id: "acme-prod".into(),
        display_name: "Production".into(),
        ..Default::default()
    };
    for i in 0..n {
        let letter = char::from_u32('a' as u32 + i as u32).unwrap();
        p.log_names.push(cloud_log_name_full("acme-prod", &format!("svc/log-{letter}")));
    }
    if n > 2 {
        p.selected_log_name = p.log_names[2].clone();
    }
    let s = new_log_name_sheet_with(calls, p, Rc::new(|o: &mut LnOwner| o.closed += 1));
    *lock(&s.flash) = Some(Arc::new(|o: &mut LnOwner, msg: &str| o.flashed.push(msg.to_string())));
    let mut f = LogNameFixture { s, fake, o: LnOwner::default() };
    f.s.opened(&mut f.o);
    f
}

#[test]
fn cloud_log_name_sheet_draws() {
    for n in [0, 3, 8, 9, 40] {
        let mut f = test_log_name_sheet(n);
        f.check_sheet("log names", [14, 40]);
        let (box_, _, _) = f.box_(40, 100);
        let got = plain_frame(&box_);
        for want in [
            "Log names",
            "Selecting a log name applies it to every session for Production.",
            "Add a log name manually (e.g. stdout)…",
            " Add ",
            " Refresh ",
            " Done ",
            ESC_CLOSE,
        ] {
            assert!(got.contains(want), "{n} names: {} is missing from\n{got}", go_quote(want));
        }
        let has = got.contains("Filter…");
        assert!(has == (n > 8), "{n} names: the filter field shows: {has}");
        assert!(
            !(n > 2 && (!got.contains("● svc/log-c") || !got.contains("○ svc/log-a"))),
            "{n} names: the list reads\n{got}"
        );
        assert!(!(n > 2 && f.s.cursor != 2), "{n} names: the cursor starts on row {}", f.s.cursor);
    }
    // A long project title keeps the caption to two rows.
    let mut f = test_log_name_sheet(3);
    f.s.project.display_name = "a very long project title ".repeat(12);
    f.check_sheet("log names, long title", [14, 40]);
}

#[test]
fn cloud_log_name_sheet_refresh() {
    // An empty cache refreshes on open; a cached list doesn't.
    let mut f = test_log_name_sheet(0);
    let got = f.calls("cloud.refreshLogNames");
    assert!(
        got.len() == 1 && got[0] == r#"cloud.refreshLogNames {"id":"acme-prod"}"#,
        "opening made {:?}",
        f.made()
    );
    let (box_, _, _) = f.box_(40, 100);
    assert!(
        plain_frame(&box_).contains("No log names found yet — Refresh, or add one manually above."),
        "the empty list reads\n{}",
        plain_frame(&box_)
    );
    let cached = test_log_name_sheet(3);
    assert!(cached.made().is_empty(), "a cached list made {:?}", cached.made());

    // While it refreshes the empty list says so, and a second refresh waits.
    let slot: Rc<RefCell<Option<Then<LnOwner>>>> = Rc::new(RefCell::new(None));
    let keep = Rc::clone(&slot);
    f.s.calls.spawn = Rc::new(move |_: &mut LnOwner, work: Work<LnOwner>| *keep.borrow_mut() = Some(work()));
    lock(&f.fake).results.insert("cloud.refreshLogNames".into(), r#""Couldn't list logs.""#.into());
    f.s.refresh(&mut f.o);
    f.s.refresh(&mut f.o);
    assert!(f.calls("cloud.refreshLogNames").len() == 2, "two refreshes at once: {:?}", f.made());
    let (box_, _, _) = f.box_(40, 100);
    assert!(
        plain_frame(&box_).contains("Loading log names…"),
        "while refreshing the list reads\n{}",
        plain_frame(&box_)
    );
    let finish = slot.borrow_mut().take().expect("work in flight");
    finish(&mut f.o);
    assert!(
        !f.s.refreshing.load(Ordering::SeqCst)
            && f.o.flashed.len() == 1
            && f.o.flashed[0] == "Couldn't list logs.",
        "a failed refresh flashed {:?}",
        f.o.flashed
    );
    // A refresh that worked says nothing; the names arrive with the state.
    f.s.calls.spawn = Rc::new(|o: &mut LnOwner, work: Work<LnOwner>| work()(o));
    lock(&f.fake).results.insert("cloud.refreshLogNames".into(), "null".into());
    f.s.focus = LN_REFRESH;
    f.key(b"\r");
    assert!(
        f.o.flashed.len() == 1 && f.calls("cloud.refreshLogNames").len() == 3,
        "a refresh that worked flashed {:?}, calls {:?}",
        f.o.flashed,
        f.made()
    );
    let mut p = f.s.project.clone();
    p.log_names = vec!["projects/acme-prod/logs/stderr".into(), "projects/acme-prod/logs/stdout".into()];
    f.s.set_project(p);
    let (box_, _, _) = f.box_(40, 100);
    let got = plain_frame(&box_);
    assert!(got.contains("○ stderr") && got.contains("○ stdout"), "the new names aren't listed:\n{got}");
}

#[test]
fn cloud_log_name_sheet_filter() {
    let mut f = test_log_name_sheet(12);
    f.s.focus = LN_FILTER;
    f.type_text("LOG-K");
    let got = f.s.filtered();
    assert!(got.len() == 1 && cloud_log_id(&got[0]) == "svc/log-k", "the filter leaves {got:?}");
    let (box_, _, _) = f.box_(40, 100);
    let got = plain_frame(&box_);
    assert!(!got.contains("svc/log-a") && got.contains("svc/log-k"), "the filtered list reads\n{got}");
    // Enter in the filter chooses the row under the cursor.
    f.key(b"\r");
    let got = f.calls("cloud.setSelectedLogName");
    assert!(
        got.len() == 1
            && got[0]
                == r#"cloud.setSelectedLogName {"id":"acme-prod","logName":"projects/acme-prod/logs/svc%2Flog-k"}"#,
        "choosing made {:?}",
        f.made()
    );
    assert!(f.o.closed == 1, "choosing closed the sheet {} times", f.o.closed);
    // A filter that matches nothing keeps the field, so it can be cleared.
    let mut f = test_log_name_sheet(12);
    f.s.focus = LN_FILTER;
    f.type_text("zzz");
    let (box_, _, _) = f.box_(40, 100);
    let got = plain_frame(&box_);
    assert!(
        got.contains("zzz") && got.contains("No log names found yet"),
        "a filter with no match reads\n{got}"
    );
    f.key(b"\r");
    assert!(f.made().is_empty() && f.o.closed == 0, "Enter on an empty list made {:?}", f.made());
    // With eight names or fewer the filter is not a stop.
    for stop in test_log_name_sheet(8).s.stops() {
        assert!(stop != LN_FILTER, "eight names have a filter stop");
    }
}

#[test]
fn cloud_log_name_sheet_selection() {
    let mut f = test_log_name_sheet(5);
    assert!(f.s.focus == LN_LIST, "a cached list opens on {}", go_quote(f.s.focus));
    f.key(b"\x1b[B");
    f.key(b"j");
    f.key(b"\x1b[A");
    f.key(b"\r");
    let got = f.calls("cloud.setSelectedLogName");
    assert!(
        got.len() == 1
            && got[0]
                == r#"cloud.setSelectedLogName {"id":"acme-prod","logName":"projects/acme-prod/logs/svc%2Flog-d"}"#,
        "Enter made {:?}",
        f.made()
    );
    assert!(f.o.closed == 1, "Enter closed the sheet {} times", f.o.closed);

    // A click on a name chooses it; one on Done or the close button only closes.
    let mut f = test_log_name_sheet(5);
    let click = |f: &mut LogNameFixture, text: &str| {
        let (box_, top, left) = f.box_(40, 100);
        for (y, row) in box_.iter().enumerate() {
            let plain = SGR.replace_all(row, "").into_owned();
            if let Some(i) = plain.find(text) {
                let m = MouseEvent {
                    button: 0,
                    x: left + cell_width(&plain[..i]) + 2,
                    y: top + y as i64 + 1,
                    press: true,
                };
                f.s.mouse(&mut f.o, m);
                return;
            }
        }
        panic!("no {} in\n{}", go_quote(text), plain_frame(&box_));
    };
    click(&mut f, "svc/log-a");
    let got = f.calls("cloud.setSelectedLogName");
    assert!(
        got.len() == 1 && got[0].ends_with(r#"svc%2Flog-a"}"#) && f.o.closed == 1,
        "the click made {:?} and closed {} times",
        f.made(),
        f.o.closed
    );
    click(&mut f, " Done ");
    click(&mut f, ESC_CLOSE);
    f.key(&[0x1b]);
    assert!(f.o.closed == 4 && f.made().len() == 1, "closing: {} times, calls {:?}", f.o.closed, f.made());
    click(&mut f, " Refresh ");
    assert!(f.calls("cloud.refreshLogNames").len() == 1, "Refresh made {:?}", f.made());
    // A failed selection is reported.
    lock(&f.fake).errs.insert("cloud.setSelectedLogName".into(), "jacad closed the connection".into());
    click(&mut f, "svc/log-b");
    assert!(
        f.o.flashed.len() == 1 && f.o.flashed[0] == "jacad closed the connection",
        "a failed selection flashed {:?}",
        f.o.flashed
    );
    // The wheel moves the cursor.
    f.s.cursor = 0;
    f.s.mouse(&mut f.o, MouseEvent { button: 65, x: 1, y: 1, press: true });
    assert!(f.s.cursor == 1, "the wheel left the cursor on row {}", f.s.cursor);
}

#[test]
fn cloud_log_name_sheet_manual_add() {
    let mut f = test_log_name_sheet(3);
    // Add is disabled, and Enter does nothing, while the field is blank.
    f.s.focus = LN_MANUAL;
    f.type_text("  ");
    f.key(b"\r");
    assert!(f.made().is_empty() && f.o.closed == 0, "a blank name made {:?}", f.made());
    f.s.manual.set("");
    f.type_text(" run.googleapis.com/requests ");
    f.key(b"\r");
    let want = [
        r#"cloud.setLogNames {"id":"acme-prod","names":["projects/acme-prod/logs/run.googleapis.com%2Frequests","projects/acme-prod/logs/svc%2Flog-a","projects/acme-prod/logs/svc%2Flog-b","projects/acme-prod/logs/svc%2Flog-c"]}"#,
        r#"cloud.setSelectedLogName {"id":"acme-prod","logName":"projects/acme-prod/logs/run.googleapis.com%2Frequests"}"#,
    ];
    let made = f.made();
    assert!(made.len() == 2 && made[0] == want[0] && made[1] == want[1], "adding made\n{}", made.join("\n"));
    assert!(
        f.o.closed == 1 && f.s.manual.string().is_empty(),
        "after adding: closed {} times, field {}",
        f.o.closed,
        go_quote(&f.s.manual.string())
    );

    // A name already cached is only selected; a full name is taken as it is.
    let mut f = test_log_name_sheet(3);
    f.s.focus = LN_MANUAL;
    f.type_text("svc/log-b");
    f.s.focus = LN_ADD;
    f.key(b"\r");
    let made = f.made();
    assert!(
        made.len() == 1
            && made[0]
                == r#"cloud.setSelectedLogName {"id":"acme-prod","logName":"projects/acme-prod/logs/svc%2Flog-b"}"#,
        "a cached name made {made:?}"
    );
    let mut f = test_log_name_sheet(0);
    lock(&f.fake).made.clear();
    f.type_text("projects/other/logs/syslog");
    f.key(b"\r");
    let made = f.made();
    assert!(
        made.len() == 2
            && made[1]
                == r#"cloud.setSelectedLogName {"id":"acme-prod","logName":"projects/other/logs/syslog"}"#,
        "a full name made {made:?}"
    );
}

// The home keeps an open log-name sheet on its project's state, toasts its failures, and closes
// it when the project goes.
#[test]
fn cloud_home_log_name_sheet() {
    let f = test_cloud_home();
    f.key(b"j");
    lock(&f.fake).results.insert("cloud.refreshLogNames".into(), r#""Couldn't list logs.""#.into());
    f.key(b"l");
    assert!(f.sheet_is_a::<LogNameSheet<CloudHome>>(), "l opened another sheet");
    let project_id = f.with_open(|s: &mut LogNameSheet<CloudHome>| s.project.project_id.clone());
    assert!(project_id == "acme-staging", "l opened the sheet for {project_id}");
    let toast = f.h.borrow().toast.clone();
    assert!(
        f.calls("cloud.refreshLogNames").len() == 1 && toast == "Couldn't list logs.",
        "opening an empty project: calls {:?}, toast {}",
        f.made(),
        go_quote(&toast)
    );
    for size in CLOUD_SIZES {
        let frame = f.h.borrow_mut().frame(size[0], size[1]);
        check_frame("home under a sheet", &frame, size[0], size[1]);
    }
    let mut next = f.h.borrow().state.clone();
    next.projects[1].log_names = vec!["projects/acme-staging/logs/stdout".into()];
    f.h.borrow_mut().apply(next.clone());
    let names = f.with_open(|s: &mut LogNameSheet<CloudHome>| s.project.log_names.len());
    assert!(names == 1, "the sheet didn't follow the state");
    f.type_text("x"); // goes to the sheet's field, not the home's Remove
    let armed = f.h.borrow().armed.clone();
    let field = f.with_open(|s: &mut LogNameSheet<CloudHome>| s.manual.string());
    assert!(
        armed.is_empty() && field == "x",
        "a key under a sheet reached the home: armed {armed:?}, field {}",
        go_quote(&field)
    );
    next.projects.truncate(1);
    f.h.borrow_mut().apply(next);
    assert!(!f.has_sheet(), "the sheet outlived its project");
}

#[test]
fn new_tab_pane() {
    // The test has the Go test's name, which hides the function here: call it by its path.
    let r = crate::new_tab_pane(
        br#"{"id":"1","result":{"tab":{"tab_id":"w1:t4"},"root_pane":{"pane_id":"w1:p9"}}}"#,
        None,
    );
    assert!(matches!(&r, Ok(id) if id == "w1:p9"), "got {r:?}");
    let r =
        crate::new_tab_pane(br#"{"error":{"message":"unknown workspace"}}"#, Some("exit status 1".into()));
    assert!(matches!(&r, Err(e) if e.to_string() == "unknown workspace"), "an error reply reads {r:?}");
    let r = crate::new_tab_pane(b"herdr: not running\nmore", Some("exit status 1".into()));
    assert!(matches!(&r, Err(e) if e.to_string() == "herdr: not running"), "a failed run reads {r:?}");
    let r = crate::new_tab_pane(b"", Some("exec: herdr not found".into()));
    assert!(matches!(&r, Err(e) if e.to_string() == "exec: herdr not found"), "a missing binary reads {r:?}");
    let r = crate::new_tab_pane(br#"{"result":{}}"#, None);
    assert!(r.is_err(), "a reply without a pane is not an error");
}

// The sign-in checks stop a while after the last key, and a key starts them again.
#[test]
fn cloud_home_auth_polling_stops_when_idle() {
    let f = test_cloud_home();
    let checks = || f.calls("cloud.refreshAuth").len();
    let st = f.h.borrow().state.clone();
    f.h.borrow_mut().apply(with_auth(st, CLOUD_AUTH_NOT_AUTHENTICATED, ""));
    f.advance(AUTH_POLL_FOR + Duration::from_secs(60));
    let idle = checks();
    assert!(idle != 0, "no checks while signed out");
    f.advance(Duration::from_secs(3600));
    assert!(checks() == idle, "{} checks went on after the home was left idle", checks() - idle);
    f.key(b"j");
    f.advance(AUTH_POLL_EVERY);
    assert!(checks() == idle + 1, "a key did not start the checks again: {}", checks() as i64 - idle as i64);
}

#[test]
fn cloud_log_name_sheet_filter_go_lower() {
    // Go's strings.ToLower maps "İ" to "i", so the filter still matches; Rust's to_lowercase
    // would give "i̇" and match nothing.
    let mut f = test_log_name_sheet(12);
    f.s.focus = LN_FILTER;
    f.type_text("İ");
    let got = f.s.filtered();
    assert!(got.len() == 1 && cloud_log_id(&got[0]) == "svc/log-i", "the filter leaves {got:?}");
    assert!(f.s.stops().contains(&LN_LIST), "the list left the Tab order: {:?}", f.s.stops());
}

#[test]
fn run_quiet_streams_on_dev_null() {
    // Go's exec.Command(...).Run() gives the child /dev/null, so `open -a Terminal` can't print on
    // the TUI.
    let ok = crate::run_quiet(
        "sh",
        &[
            "-c",
            "test /dev/fd/0 -ef /dev/null && test /dev/fd/1 -ef /dev/null && test /dev/fd/2 -ef /dev/null",
        ],
    );
    assert!(ok.is_ok(), "a stream isn't /dev/null: {ok:?}");
    let err = crate::run_quiet("sh", &["-c", "echo noise >&2; exit 1"]);
    assert_eq!(err.err().map(|e| e.to_string()).as_deref(), Some("exit status 1"));
}

#[test]
fn login_commands_fail_to_start_with_go_exec_text() {
    // Go: exec.Command's LookPath error for a bare name, os.StartProcess's error for a path.
    let err = crate::run_quiet("jaca-herdr-no-such-command", &[]);
    assert_eq!(
        err.err().map(|e| e.to_string()).as_deref(),
        Some("exec: \"jaca-herdr-no-such-command\": executable file not found in $PATH")
    );
    let err = crate::run_quiet("/opt/missing/herdr", &[]);
    assert_eq!(
        err.err().map(|e| e.to_string()).as_deref(),
        Some("fork/exec /opt/missing/herdr: no such file or directory")
    );
    let (out, err) = crate::cloudhome_login::combined_output("/opt/missing/herdr", &[]);
    assert!(out.is_empty());
    assert_eq!(
        crate::herdr_error(&out, err).err().map(|e| e.to_string()).as_deref(),
        Some("fork/exec /opt/missing/herdr: no such file or directory")
    );
    let (out, err) = crate::cloudhome_login::combined_output("jaca-herdr-no-such-command", &[]);
    assert_eq!(
        crate::herdr_error(&out, err).err().map(|e| e.to_string()).as_deref(),
        Some("exec: \"jaca-herdr-no-such-command\": executable file not found in $PATH")
    );
}

#[test]
fn login_combined_output_keeps_the_write_order() {
    // Go's CombinedOutput gives stdout and stderr one writer, so herdr's error line is the first
    // line it wrote, on either stream.
    let script = "echo 'warning: x' >&2; sleep 0.1; echo 'tab failed'; exit 1".to_string();
    let (out, err) = crate::cloudhome_login::combined_output("sh", &["-c".into(), script.into()]);
    assert_eq!(out, b"warning: x\ntab failed\n");
    assert_eq!(crate::new_tab_pane(&out, err).err().map(|e| e.to_string()).as_deref(), Some("warning: x"));
}

#[test]
fn open_login_terminal_passes_raw_workspace_bytes() {
    // Go's os.Getenv keeps bytes that are not UTF-8, and exec.Command passes them to herdr as they
    // are: `tab create … --workspace ws\xff1`, then `pane run p1 gcloud auth login`.
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("jaca-herdr-login-ws-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("argv.log");
    let herdr = dir.join("herdr");
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do printf '%s|' \"$a\" >> '{}'; done\necho >> '{}'\n\
         echo '{{\"result\":{{\"root_pane\":{{\"pane_id\":\"p1\"}}}}}}'\n",
        log.display(),
        log.display()
    );
    std::fs::write(&herdr, script).unwrap();
    std::fs::set_permissions(&herdr, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _bin = EnvGuard::set("HERDR_BIN_PATH", herdr.to_str().unwrap());
    let _ctx = EnvGuard::unset("HERDR_PLUGIN_CONTEXT_JSON");
    let _active = EnvGuard::unset("HERDR_ACTIVE_WORKSPACE_ID");
    let _ws = EnvGuard::unset("HERDR_WORKSPACE_ID");
    // SAFETY: tests run one at a time, and the guard above restores the variable.
    unsafe { std::env::set_var("HERDR_WORKSPACE_ID", std::ffi::OsStr::from_bytes(b"ws\xff1")) };
    let res = crate::open_login_terminal();
    let got = std::fs::read(&log).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(res.is_ok(), "{res:?}");
    assert_eq!(
        got,
        b"tab|create|--focus|--label|gcloud auth login|--workspace|ws\xff1|\npane|run|p1|gcloud auth login|\n".to_vec()
    );
}
