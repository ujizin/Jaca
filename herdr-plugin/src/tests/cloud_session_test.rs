//! Port of cloud_session_test.go.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use super::*;
use crate::*;

/// CloudCall is one thing the viewer asked of jacad.
#[derive(Clone, Debug, PartialEq)]
pub struct CloudCall {
    pub method: String,
    /// the params as the viewer passed them to its call: a JSON object, or Null for none.
    /// Indexing a missing key gives Null, as reading a Go map gives nil.
    pub params: serde_json::Value,
}

pub fn cloud_methods(calls: &[CloudCall]) -> Vec<String> {
    calls.iter().map(|c| c.method.clone()).collect()
}

pub const TEST_LOG_NAME: &str = "projects/proj-1/logs/app";

pub fn test_cloud_state() -> CloudState {
    let mut template = CloudQueryTemplate {
        id: new_uuid(),
        name: "Errors for a user".into(),
        query: new_cloud_query(),
        ..Default::default()
    };
    template.query.min_severity = Some(500);
    let mut text = new_text_condition();
    text.value = "timeout".into();
    template.query.text_conditions = vec![text];
    CloudState {
        projects: vec![CloudProject {
            project_id: "proj-1".into(),
            display_name: "Checkout".into(),
            selected_log_name: TEST_LOG_NAME.into(),
            label_keys_by_log_name: BTreeMap::from([(
                TEST_LOG_NAME.to_string(),
                vec!["user_id".to_string(), "tag".to_string(), "region".to_string()],
            )]),
            favorite_label_keys_by_log_name: BTreeMap::from([(
                TEST_LOG_NAME.to_string(),
                vec!["user_id".to_string()],
            )]),
            ..Default::default()
        }],
        query_templates: vec![
            template,
            CloudQueryTemplate {
                id: new_uuid(),
                name: "From a URL".into(),
                query: new_cloud_query(),
                raw_filter: "severity>=ERROR".into(),
            },
        ],
        ..Default::default()
    }
}

/// record makes the viewer's calls go to a list instead of jacad.
fn record(v: &mut CloudViewer) -> Rc<RefCell<Vec<CloudCall>>> {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let rec = Rc::clone(&calls);
    v.call = Rc::new(move |_: &mut CloudViewer, method: &str, params: serde_json::Value| {
        rec.borrow_mut().push(CloudCall { method: method.to_string(), params });
    });
    calls
}

/// test_cloud_viewer is a viewer on a pane that has quit (posted results are dropped), with its
/// session open and stopped. What it asks of jacad from here on is recorded.
pub fn test_cloud_viewer() -> (Rc<RefCell<CloudViewer>>, Rc<RefCell<Vec<CloudCall>>>) {
    let quit = Pane::quit_pane();
    let vr = new_cloud_viewer(
        &quit,
        CloudSessionSpec { config: new_cloud_stream_config("proj-1"), ..Default::default() },
        None,
    );
    let calls;
    {
        let mut v = vr.borrow_mut();
        calls = record(&mut v);
        v.now = Rc::new(|| go_time::date(2026, 10, 7, 12, 0, 0, 0, go_time::Loc::Local));
        v.begin(test_cloud_state(), true, None);
        let id = v.id.clone();
        v.finish_open(
            CloudSessionInfo {
                id,
                state: CloudStreamState { has_more_older: true, ..Default::default() },
                ..Default::default()
            },
            None,
        );
        v.finish_resync(Vec::new(), None);
    }
    calls.borrow_mut().clear();
    (vr, calls)
}

pub fn cloud_test_entry(seq: u64, severity: i64, message: &str) -> CloudEntry {
    let at = go_time::date(2026, 10, 7, 12, 0, 1, 250_000_000, go_time::Loc::Local)
        + chrono::TimeDelta::seconds(seq as i64);
    CloudEntry {
        seq,
        insert_id: format!("id-{seq}"),
        timestamp: at.timestamp_micros() as f64 / 1e6,
        severity,
        log_name: TEST_LOG_NAME.into(),
        log_id: "app".into(),
        message: message.into(),
        payload_kind: CLOUD_PAYLOAD_TEXT.into(),
        labels: BTreeMap::from([
            ("tag".to_string(), "auth".to_string()),
            ("user_id".to_string(), format!("u{seq}")),
        ]),
        raw: format!(r#"{{"textPayload":"{message}"}}"#),
        ..Default::default()
    }
}

/// feed_entries delivers n single-line INFO entries with seqs from..from+n-1 as one live batch.
pub fn feed_entries(v: &mut CloudViewer, from: u64, n: i64) {
    let batch: Vec<CloudEntry> = (0..n.max(0) as u64)
        .map(|i| cloud_test_entry(from + i, 200, &format!("line {}", from + i)))
        .collect();
    let added = v.feed.apply(batch);
    v.appended(added);
}

/// set_term_size sets the terminal size (put_term_size) until the guard it returns is dropped,
/// which puts back the size before (Go's t.Cleanup).
pub fn set_term_size(rows: i64, cols: i64) -> TermSizeGuard {
    let (old_rows, old_cols) = term_size();
    put_term_size(rows, cols);
    TermSizeGuard { rows: old_rows, cols: old_cols }
}

/// TermSizeGuard puts back the terminal size set_term_size replaced when it is dropped.
#[must_use = "the terminal size is restored when the guard is dropped"]
pub struct TermSizeGuard {
    rows: i64,
    cols: i64,
}

impl Drop for TermSizeGuard {
    fn drop(&mut self) {
        put_term_size(self.rows, self.cols);
    }
}

pub static CLOUD_SESSION_SIZES: [[i64; 2]; 8] =
    [[24, 80], [30, 100], [40, 160], [60, 220], [12, 50], [8, 30], [5, 12], [50, 61]];

/// sheet_as is the open sheet as a T (Go's v.sheet.(*T)).
pub fn sheet_as<T: 'static>(v: &mut CloudViewer) -> Option<&mut T> {
    v.sheet.as_mut().and_then(|s| s.as_any_mut().downcast_mut::<T>())
}

/// config_of decodes a call's config param (Go's params["config"].(cloudStreamConfig)).
fn config_of(c: &CloudCall) -> CloudStreamConfig {
    unmarshal(&c.params["config"].to_string()).unwrap_or_default()
}

fn methods(calls: &Rc<RefCell<Vec<CloudCall>>>) -> Vec<String> {
    cloud_methods(&calls.borrow())
}

fn strs(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn key(v: &mut CloudViewer, k: &[u8]) -> bool {
    v.handle_key(k)
}

fn type_text(v: &mut CloudViewer, s: &str) {
    for r in s.chars() {
        v.handle_key(r.to_string().as_bytes());
    }
}

fn click(v: &mut CloudViewer, button: i64, x: i64, y: i64, press: bool) {
    v.mouse(MouseEvent { button, x, y, press });
}

fn menu_items(v: &CloudViewer) -> Vec<String> {
    v.menu.as_ref().map(|m| m.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default()
}

// The session opens the way the daemon needs: the open carries the project's log name, the
// replay is read after it, and gaps reported by events.dropped are filled.
#[test]
fn cloud_session_opens_and_resyncs() {
    let quit = Pane::quit_pane();
    let vr = new_cloud_viewer(
        &quit,
        CloudSessionSpec {
            config: new_cloud_stream_config("proj-1"),
            auto_start: true,
            ..Default::default()
        },
        None,
    );
    let mut v = vr.borrow_mut();
    let calls = record(&mut v);
    v.begin(test_cloud_state(), true, None);
    assert_eq!(methods(&calls), strs(&["cloud.sessions.open"]), "after subscribing");
    let open = calls.borrow()[0].params.clone();
    let cfg: CloudStreamConfig = unmarshal(&open["config"].to_string()).unwrap_or_default();
    assert!(
        cfg.log_name == TEST_LOG_NAME && open["autoStart"] == true && open["id"] == v.id.as_str(),
        "open params: {open:?}"
    );
    assert_eq!(v.id, v.id.to_uppercase(), "session id isn't uppercase");
    calls.borrow_mut().clear();
    let id = v.id.clone();
    v.finish_open(
        CloudSessionInfo {
            id: id.clone(),
            state: CloudStreamState {
                is_running: true,
                is_loading: true,
                has_more_older: true,
                ..Default::default()
            },
            ..Default::default()
        },
        None,
    );
    assert_eq!(methods(&calls), strs(&["cloud.sessions.range"]), "after the open");
    assert!(calls.borrow()[0].params.get("afterSeq").is_none(), "the first backfill passed afterSeq");
    // A live batch that lands during the backfill waits for it.
    let (entries, _, state) = cloud_topics(&id);
    let live = serde_json::to_string(&vec![cloud_test_entry(12, 200, "live")]).unwrap();
    v.handle_event(Event::new(&entries, &live));
    assert!(v.visible.is_empty(), "a batch was shown while the backfill was in flight");
    v.finish_resync(vec![cloud_test_entry(10, 200, "a"), cloud_test_entry(11, 200, "b")], None);
    assert!(
        v.visible.len() == 3 && v.total == 3,
        "{} entries visible, {} total, want 3",
        v.visible.len(),
        v.total
    );

    calls.borrow_mut().clear();
    let note = json!({"topic": entries, "count": 4}).to_string();
    v.handle_event(Event::new("events.dropped", &note));
    {
        let c = calls.borrow();
        assert!(
            c.len() == 1 && c[0].method == "cloud.sessions.range" && c[0].params["afterSeq"] == json!(12),
            "dropped entries asked for {c:?}"
        );
    }
    v.finish_resync(Vec::new(), Some("no reply".into()));
    calls.borrow_mut().clear();
    let note = json!({"topic": state, "count": 1}).to_string();
    v.handle_event(Event::new("events.dropped", &note));
    assert_eq!(methods(&calls), strs(&["cloud.sessions.open"]), "a dropped state");
    // The state topic drives the toolbar and the status bar.
    let st = serde_json::to_string(&CloudStreamState {
        is_running: true,
        status_message: "Permission denied".into(),
        has_more_older: true,
        ..Default::default()
    })
    .unwrap();
    v.handle_event(Event::new(&state, &st));
    assert!(
        v.stream.is_running && v.stream.status_message == "Permission denied",
        "stream state: {:?}",
        v.stream
    );
}

// Changing what gcloud is asked restarts a running session (stop first, since the daemon
// ignores a start while it runs) and only keeps the config for a stopped one.
#[test]
fn cloud_session_apply() {
    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    v.set_range(CloudTimeRange { minutes: 60, ..Default::default() });
    assert!(calls.borrow().is_empty() && v.cfg.time_range.minutes == 60, "a stopped session");
    v.set_stream(CloudStreamState { is_running: true, has_more_older: true, ..Default::default() });
    feed_entries(&mut v, 1, 5);
    v.set_range(CloudTimeRange { minutes: 5, ..Default::default() });
    let want = strs(&["cloud.sessions.stop", "cloud.sessions.resetScrollback", "cloud.sessions.start"]);
    assert_eq!(methods(&calls), want, "a running session");
    let cfg = config_of(&calls.borrow()[2]);
    assert!(cfg.time_range.minutes == 5 && cfg.log_name == TEST_LOG_NAME, "restarted with {cfg:?}");
    assert!(
        v.visible.is_empty() && v.total == 0 && v.feed.entries().is_empty(),
        "the restart kept the old entries"
    );
    assert!(v.active(), "the session reads as stopped after a restart");
    drop(v);

    // A session that finished by itself still has isRunning set: it is stopped before it starts.
    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    v.set_stream(CloudStreamState {
        is_running: true,
        status_message: "Permission denied".into(),
        has_more_older: true,
        ..Default::default()
    });
    key(&mut v, b"p");
    v.finish_call("cloud.sessions.stop", None);
    v.set_stream(CloudStreamState { has_more_older: true, ..Default::default() });
    key(&mut v, b"p");
    assert_eq!(methods(&calls), strs(&["cloud.sessions.stop", "cloud.sessions.start"]), "stop then start");
    drop(v);

    // The log name is the project's: when another pane changes it a running session re-targets.
    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    v.set_stream(CloudStreamState { is_running: true, has_more_older: true, ..Default::default() });
    let mut st = test_cloud_state();
    st.projects[0].selected_log_name = "projects/proj-1/logs/other".into();
    v.set_cloud_state(st.clone());
    assert_eq!(methods(&calls), want, "a new log name");
    assert_eq!(config_of(&calls.borrow()[2]).log_name, "projects/proj-1/logs/other");
    calls.borrow_mut().clear();
    v.set_cloud_state(st);
    assert!(calls.borrow().is_empty(), "an unchanged log name asked for {:?}", methods(&calls));
    drop(v);

    // Clear empties the view and the daemon's replay, and leaves the stream alone.
    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    feed_entries(&mut v, 1, 3);
    key(&mut v, b"c");
    assert!(
        methods(&calls) == strs(&["cloud.sessions.resetScrollback"]) && v.visible.is_empty(),
        "clear asked for {:?} and left {} entries",
        methods(&calls),
        v.visible.len()
    );
}

#[test]
fn cloud_session_severity_chips() {
    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    v.set_stream(CloudStreamState { is_running: true, has_more_older: true, ..Default::default() });
    key(&mut v, b"4"); // All D I W
    assert!(
        v.cfg.query.min_severity == Some(400) && v.cfg.query.severity_set.is_empty(),
        "chip 4 set {:?}",
        v.cfg.query
    );
    let got = methods(&calls);
    assert!(
        got.len() == 3 && got[2] == "cloud.sessions.start",
        "a chip on a running session asked for {got:?}"
    );
    v.cfg.query.severity_set = vec![500];
    key(&mut v, b"1");
    assert!(
        v.cfg.query.min_severity.is_none() && v.cfg.query.severity_set.is_empty(),
        "All left {:?}",
        v.cfg.query
    );
    // A click on the toolbar's chip does the same.
    let _size = set_term_size(40, 160);
    v.frame(40, 160);
    let plain = strip_sgr(&v.toolbar(160, true)[4]);
    let x = cell_width(&plain[..plain.find(" E ").unwrap()]) + 2;
    click(&mut v, 0, x, 5, true);
    assert_eq!(v.cfg.query.min_severity, Some(500), "a click on E");
    // A raw filter carries its own severity: the chips are off.
    calls.borrow_mut().clear();
    v.set_raw(true, "severity>=ERROR");
    key(&mut v, b"2");
    assert!(
        v.cfg.query.min_severity == Some(500) && calls.borrow().is_empty(),
        "a chip changed the query under a raw filter: {:?}",
        v.cfg.query
    );
}

// Multi-line messages take one display row per line, capped, with the app's last-row text.
#[test]
fn cloud_session_display_rows() {
    for (message, want) in
        [("", 1), ("one", 1), ("a\nb", 2), ("a\n", 1), ("a\r\nb\r\n", 2), ("a\n\n", 2), ("\n", 1)]
    {
        let (lines, _) = cloud_display_lines(message);
        let got = cloud_line_count(message);
        assert!(
            got == want && lines.len() as i64 == want,
            "{message:?}: {got} rows counted, {} drawn, want {want}",
            lines.len()
        );
    }
    let long = "x\n".repeat(450).trim_end_matches('\n').to_string();
    let (lines, truncated) = cloud_display_lines(&long);
    assert!(
        cloud_line_count(&long) == 200 && lines.len() == 200 && truncated,
        "450 lines: {} counted, {} drawn, truncated {truncated}",
        cloud_line_count(&long),
        lines.len()
    );
    assert_eq!(lines[199], "… 251 more lines — ⌘C copies all", "last row");
    let (lines, truncated) = cloud_display_lines(&"x\n".repeat(200));
    assert!(lines.len() == 200 && !truncated, "200 lines: {} drawn, truncated {truncated}", lines.len());

    let (vr, _) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(30, 120);
    let added = v.feed.apply(vec![
        cloud_test_entry(1, 200, "first"),
        cloud_test_entry(2, 500, "boom\n\tat main.go:12\n\tat run.go:7"),
        cloud_test_entry(3, 400, &long),
    ]);
    v.appended(added);
    assert_eq!(v.total_rows, 1 + 3 + 200, "display rows");
    (v.follow, v.offset) = (false, 198);
    let list = v.list_column(120, 6);
    let text = |i: usize| strip_sgr(&list[i]).trim_end_matches(' ').to_string();
    assert!(
        text(0).ends_with("first") && text(1).contains(" E ") && text(1).ends_with("boom"),
        "rows 0 and 1: {:?}, {:?}",
        text(0),
        text(1)
    );
    // A continuation row is only its line, under the message column, its tab four spaces.
    let message_x = text(1).find("boom").unwrap();
    let got = text(2);
    assert!(
        got.trim_start_matches(' ') == "at main.go:12" && got.len() - "at main.go:12".len() == message_x + 4,
        "continuation row {got:?}, message column {message_x}"
    );
    assert_eq!(v.row_seq, vec![1, 2, 2, 2, 3, 3], "rows map to entries");
    v.offset = 0;
    let list = v.list_column(120, 6);
    assert_eq!(strip_sgr(&list[5]).trim(), "… 251 more lines — ⌘C copies all", "the capped entry ends");
}

// The view follows the tail until it is scrolled up, holds still while off, and follows again
// at the bottom.
#[test]
fn cloud_session_follow_tail() {
    let (vr, _) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(30, 100);
    v.frame(30, 100);
    let room = v.room();
    feed_entries(&mut v, 1, 100);
    assert!(v.follow && v.offset == 0, "a new viewer: follow {}, offset {}", v.follow, v.offset);
    key(&mut v, b"k");
    assert!(!v.follow && v.offset == 1, "after one row up: follow {}, offset {}", v.follow, v.offset);
    feed_entries(&mut v, 101, 10);
    assert_eq!(v.offset, 11, "the view moved while scrolled up");
    let first = v.window(room)[0];
    key(&mut v, b"\x1b[6~");
    assert!(v.follow && v.offset == 0, "back at the bottom: follow {}, offset {}", v.follow, v.offset);
    let again = v.window(room)[0];
    assert!(again.idx > first.idx, "page down didn't move the window: {first:?} then {again:?}");
    // The toolbar's button turns it off in place, and G turns it back on.
    key(&mut v, b"f");
    assert!(!v.follow, "f left follow on");
    feed_entries(&mut v, 111, 5);
    assert_eq!(v.offset, 5, "with follow off at the bottom the view moved");
    key(&mut v, b"G");
    assert!(v.follow && v.offset == 0, "G: follow {}, offset {}", v.follow, v.offset);
    // Scrolling past the top stops at the first row.
    v.scroll(10_000);
    assert!(
        v.top_row() == 0 && v.offset == v.total_rows - room,
        "at the top: first row {}, offset {}",
        v.top_row(),
        v.offset
    );
}

// Older pages are asked for near the top, once per page, and a page that is prepended leaves
// the view on the entries it showed.
#[test]
fn cloud_session_load_older() {
    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(30, 100);
    v.frame(30, 100);
    let older = || calls.borrow().iter().filter(|c| c.method == "cloud.sessions.loadOlder").count();
    v.scroll(1);
    assert_eq!(older(), 0, "asked for older logs with nothing loaded");
    const BASE: u64 = 1 << 40;
    feed_entries(&mut v, BASE, 100);
    v.scroll(10);
    assert_eq!(older(), 0, "asked for older logs far from the top");
    let total = v.total_rows;
    v.scroll(total);
    assert_eq!(older(), 1, "at the top");
    // No progress: the page is still in flight, failed, or held only entries already loaded.
    v.scroll(1);
    v.set_stream(CloudStreamState { older_loading: true, has_more_older: true, ..Default::default() });
    v.scroll(1);
    v.set_stream(CloudStreamState { has_more_older: true, ..Default::default() });
    v.scroll(1);
    assert_eq!(older(), 1, "asked again without progress");
    // Leaving the top and coming back doesn't ask again; a while later scrolling does (the
    // read may have failed, which publishes nothing).
    v.scroll(-20);
    v.scroll(20);
    assert_eq!(older(), 1, "coming back to the top asked again");
    let at = (v.now)();
    let later = at + chrono::TimeDelta::from_std(CLOUD_OLDER_RETRY).unwrap();
    v.now = Rc::new(move || later);
    v.scroll(1);
    assert_eq!(older(), 2, "after the retry time");
    // A page arrives: the view stays on the same entries, and the next page can be asked for.
    let room = v.room();
    let before = v.listed()[v.window(room)[0].idx as usize].seq;
    let page: Vec<CloudEntry> = (0..50).map(|i| cloud_test_entry(BASE - 50 + i, 200, "older")).collect();
    let (_, older_topic, _) = cloud_topics(&v.id);
    v.handle_event(Event::new(&older_topic, &serde_json::to_string(&page).unwrap()));
    assert!(
        v.visible.len() == 150 && v.total == 150 && v.visible[0].seq == BASE - 50,
        "after the page: {} visible, {} total",
        v.visible.len(),
        v.total
    );
    let after = v.listed()[v.window(room)[0].idx as usize].seq;
    assert_eq!(after, before, "the view moved when the page was prepended");
    let total = v.total_rows;
    v.scroll(total);
    assert_eq!(older(), 3, "after a page");
    // The other guards: a page in flight, and nothing older left.
    v.older_asked = false;
    v.set_stream(CloudStreamState { older_loading: true, has_more_older: true, ..Default::default() });
    v.scroll(1);
    v.set_stream(CloudStreamState { has_more_older: false, ..Default::default() });
    v.scroll(1);
    assert_eq!(older(), 3, "asked while loading or with nothing older");
    let list = v.list_column(100, 5);
    assert!(strip_sgr(&list[0]).contains("older"), "first row {:?}", strip_sgr(&list[0]));
    v.set_stream(CloudStreamState { older_loading: true, has_more_older: true, ..Default::default() });
    let list = v.list_column(100, 5);
    assert_eq!(strip_sgr(&list[0]).trim(), "Loading older logs…", "while loading the first row");
}

#[test]
fn cloud_session_search_and_status_bar() {
    let (vr, _) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let added = v.feed.apply(vec![
        cloud_test_entry(1, 200, "user signed in"),
        cloud_test_entry(2, 500, "payment FAILED"),
        cloud_test_entry(3, 200, "user signed out"),
    ]);
    v.appended(added);
    let bar = |v: &mut CloudViewer| strip_sgr(&v.status_bar(100));
    let got = bar(&mut v);
    assert!(
        got.starts_with("● 3 shown  3 total ")
            && !got.contains("dropped")
            && got.ends_with("Help   Checkout"),
        "status bar {got:?}"
    );
    key(&mut v, b"/");
    type_text(&mut v, "failed");
    assert!(v.visible.len() == 1 && v.visible[0].seq == 2, "search kept {} entries", v.visible.len());
    // Entries that arrive later are filtered too, and count toward the total.
    let added = v.feed.apply(vec![cloud_test_entry(4, 200, "ok"), cloud_test_entry(5, 500, "upload failed")]);
    v.appended(added);
    let got = bar(&mut v);
    assert!(got.starts_with("● 2 shown  5 total "), "status bar {got:?}");
    // The search also reads the severity's name and the labels.
    v.search.set("u3");
    v.refilter();
    assert!(
        v.visible.len() == 1 && v.visible[0].seq == 3,
        "search by label value kept {} entries",
        v.visible.len()
    );
    key(&mut v, b"\r");
    assert_eq!(v.focus, CloudFocus::CloudList, "Enter left the search field focused");
    // Entries the feed trims off its front are counted as dropped.
    let (sr, _) = test_cloud_viewer();
    let mut small = sr.borrow_mut();
    small.feed = new_cloud_feed(10);
    feed_entries(&mut small, 1, 25);
    let got = strip_sgr(&small.status_bar(100));
    assert!(got.starts_with("● 10 shown  25 total  15 dropped "), "status bar after a trim {got:?}");
    assert!(
        small.visible[0].seq == 16 && small.total_rows == 10,
        "after a trim the list starts at {} with {} rows",
        small.visible[0].seq,
        small.total_rows
    );
}

#[test]
fn cloud_session_empty_states() {
    let (vr, _) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(30, 100);
    let shown = |v: &mut CloudViewer| strip_sgr(&v.frame(30, 100).join("\n"));
    let got = v.empty_text();
    assert!(
        got == "Press Start to stream Cloud Logging." && shown(&mut v).contains(&got),
        "stopped with nothing received: {got:?}"
    );
    assert!(
        !shown(&mut v).contains("Choose a log name"),
        "the log names are offered with a log name selected"
    );
    v.cfg.log_name = String::new();
    assert!(
        shown(&mut v).contains(" Choose a log name ") && v.choose_row != 0,
        "no Choose a log name button without a log name"
    );
    // The button and the toolbar's selector open the sheet, once one is wired in.
    let opened = Arc::new(AtomicI64::new(0));
    let count = Arc::clone(&opened);
    let wired = OPEN_LOG_NAME_SHEET.set(Arc::new(
        move |_: &Pane, _: &std::rc::Weak<RefCell<CloudViewer>>, project: CloudProject, _: CloudAct| {
            count.fetch_add(1, Ordering::SeqCst);
            let form = CloudViewer::new_form(&project.title(), &[], &[], &["Cancel"], 0, 0, None);
            Some(Box::new(form) as Box<dyn CloudSheet<CloudViewer>>)
        },
    ));
    let (x, y) = ((v.choose_x0 + v.choose_x1) / 2, v.choose_row);
    click(&mut v, 0, x, y, true);
    assert!(
        opened.load(Ordering::SeqCst) == 1 && v.sheet.is_some(),
        "a click on the button opened {} sheets",
        opened.load(Ordering::SeqCst)
    );
    key(&mut v, b"\x1b");
    assert!(v.sheet.is_none(), "Esc left the sheet open");
    let none = OPEN_LOG_NAME_SHEET.set(Arc::new(
        |_: &Pane, _: &std::rc::Weak<RefCell<CloudViewer>>, _: CloudProject, _: CloudAct| None,
    ));
    key(&mut v, b"l");
    assert!(v.sheet.is_none(), "the selector opened a sheet with none wired in");
    drop(none);
    drop(wired);

    v.set_stream(CloudStreamState { is_running: true, has_more_older: true, ..Default::default() });
    let got = v.empty_text();
    assert!(got == "Waiting for logs…" && shown(&mut v).contains(&got), "running: {got:?}");
    assert!(!shown(&mut v).contains("Choose a log name"), "the log names are offered while running");
    v.set_stream(CloudStreamState { has_more_older: true, ..Default::default() });
    feed_entries(&mut v, 1, 3);
    v.search.set("nothing has this");
    v.refilter();
    let got = v.empty_text();
    assert!(
        got == "No logs match the search." && shown(&mut v).contains(&got),
        "searched to nothing: {got:?}"
    );
}

/// row_labels is a detail row's menu, as its labels.
fn row_labels(v: &mut CloudViewer, row: &CloudDetailRow) -> Vec<String> {
    match row.menu.clone() {
        Some(menu) => menu(v).into_iter().map(|item| item.label).collect(),
        None => Vec::new(),
    }
}

/// run_row_item runs the item of a detail row's menu with this label.
fn run_row_item(v: &mut CloudViewer, row: &CloudDetailRow, label: &str) {
    let items = row.menu.clone().map(|menu| menu(v)).unwrap_or_default();
    let labels: Vec<String> = items.iter().map(|item| item.label.clone()).collect();
    let Some(act) = items.into_iter().find(|item| item.label == label).and_then(|item| item.act) else {
        panic!("no item {label:?} in {labels:?}");
    };
    act(v);
}

// The detail panel's label and severity actions edit the query through the core helpers and
// restart, or open a new session with the fork's name.
#[test]
fn cloud_session_detail_actions() {
    let (copied, _clipboard) = capture_clipboard();
    let _env = EnvGuard::set("HERDR_ENV", "1"); // a fork opens a tab; this session stays
    let forks: Arc<Mutex<Vec<CloudSessionSpec>>> = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&forks);
    let _launch = LAUNCH_CLOUD_FORK.set(Arc::new(
        move |_: &Pane,
              spec: CloudSessionSpec,
              _: Option<Back>,
              _: Rc<dyn Fn(AnyError)>,
              _: Option<Rc<dyn Fn()>>| {
            lock(&seen).push(spec);
        },
    ));

    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(40, 160);
    let mut e = cloud_test_entry(7, 500, "payment failed\nretrying");
    (e.resource_type, e.resource_labels) =
        ("k8s_container".into(), BTreeMap::from([("cluster".to_string(), "prod".to_string())]));
    (e.trace, e.http_request_summary) = ("trace-1".into(), "GET /pay 500".into());
    let added = v.feed.apply(vec![cloud_test_entry(6, 200, "before"), e]);
    v.appended(added);
    v.set_stream(CloudStreamState { is_running: true, has_more_older: true, ..Default::default() });
    v.frame(40, 160);
    key(&mut v, b"\r");
    assert!(
        v.detail_on && v.detail.seq == 7 && v.focus == CloudFocus::CloudDetail,
        "Enter opened entry {} (open {})",
        v.detail.seq,
        v.detail_on
    );
    v.frame(40, 160);
    let (lines, rows, _) = v.detail_content(80);
    let text = strip_sgr(&lines.join("\n"));
    let order = [
        "MESSAGE",
        "payment failed",
        "SEVERITY",
        "ERROR",
        "TIME",
        "LABELS",
        "user_id",
        "RESOURCE LABELS",
        "cluster",
        "LOG",
        "RESOURCE TYPE",
        "HTTP REQUEST",
        "TRACE",
        "INSERT ID",
        "RAW JSON",
    ];
    let mut at = 0;
    for part in order {
        let Some(next) = text[at..].find(part) else {
            panic!("the panel has no {part:?} after offset {at}:\n{text}");
        };
        at += next;
    }
    assert!(
        !text.contains("SPAN") && !text.contains("RECEIVED") && !text.contains("retrying"),
        "the panel shows a missing field or the folded message:\n{text}"
    );
    // The favorite key is first, with its star.
    let (star, tag) = (text.find("★ user_id"), text.find("tag "));
    assert!(star.is_some() && star < tag, "favorite label not pinned:\n{text}");
    let find = |label: &str| -> CloudDetailRow {
        for row in &rows {
            if strip_sgr(&lines[row.first as usize]).contains(label) {
                return row.clone();
            }
        }
        panic!("no row with {label:?}");
    };
    let user = find("user_id");
    let want = strs(&[
        "Copy value",
        "Copy “user_id=u7”",
        "",
        "Filter by this value",
        "Add this value (OR)",
        "Open in new session",
        "",
        "Unfavorite “user_id”",
    ]);
    assert_eq!(row_labels(&mut v, &user), want, "label menu");
    let got = row_labels(&mut v, &find("tag "));
    assert_eq!(
        got.last().map(String::as_str),
        Some("Favorite “tag” (pin to top)"),
        "a key that isn't a favorite"
    );

    let restart = strs(&["cloud.sessions.stop", "cloud.sessions.resetScrollback", "cloud.sessions.start"]);
    run_row_item(&mut v, &user, "Filter by this value");
    assert_eq!(
        build_filter("", "", &v.cfg.query, ""),
        r#"labels.user_id="u7""#,
        "Filter by this value built"
    );
    assert_eq!(methods(&calls), restart, "Filter by this value asked for");
    assert!(!v.detail_on, "the panel stayed open on an entry the restart cleared");
    run_row_item(&mut v, &user, "Add this value (OR)");
    run_row_item(&mut v, &find("cluster"), "Add this value (OR)");
    assert_eq!(
        build_filter("", "", &v.cfg.query, ""),
        r#"(labels.user_id="u7" OR labels.user_id="u7" OR resource.labels.cluster="prod")"#,
        "Add this value (OR) built"
    );
    run_row_item(&mut v, &user, "Filter by this value");
    assert_eq!(v.cfg.query.label_conditions.len(), 2, "Filter by this value left label conditions");

    calls.borrow_mut().clear();
    run_row_item(&mut v, &user, "Unfavorite “user_id”");
    {
        let c = calls.borrow()[0].clone();
        assert!(
            c.method == "cloud.toggleFavoriteLabel"
                && c.params["project"] == "proj-1"
                && c.params["logName"] == TEST_LOG_NAME
                && c.params["key"] == "user_id",
            "toggling a favorite asked for {c:?}"
        );
    }

    let severity = find("ERROR");
    assert_eq!(
        row_labels(&mut v, &severity),
        strs(&["Copy", "Filter by Error", "Open in new session (Error)"]),
        "severity menu"
    );
    run_row_item(&mut v, &severity, "Filter by Error");
    assert_eq!(v.cfg.query.severity_set, vec![500], "Filter by Error set");

    // A fork keeps this session's filter, adds the value, and starts at once under its name.
    v.cfg.query = new_cloud_query();
    run_row_item(&mut v, &user, "Open in new session");
    run_row_item(&mut v, &severity, "Open in new session (Error)");
    let forks = lock(&forks).clone();
    assert_eq!(forks.len(), 2, "forks opened");
    let f = &forks[0];
    assert!(
        f.name == "user_id=u7"
            && f.auto_start
            && f.config.project_id == "proj-1"
            && f.config.log_name == TEST_LOG_NAME
            && build_filter("", "", &f.config.query, "") == r#"labels.user_id="u7""#,
        "label fork {f:?}"
    );
    let f = &forks[1];
    assert!(f.name == "Error" && f.config.query.severity_set == vec![500], "severity fork {f:?}");
    assert!(v.cfg.query.label_conditions.is_empty(), "a fork changed this session's query");

    run_row_item(&mut v, &user, "Copy “user_id=u7”");
    match copied.recv_timeout(Duration::from_secs(2)) {
        Ok(got) => assert_eq!(got, "user_id=u7", "copied"),
        Err(_) => panic!("nothing copied"),
    }
}

// The panel is driven by the keys: rows, their menu, the disclosures, the neighboring entries.
#[test]
fn cloud_session_detail_keys() {
    let (_copied, _clipboard) = capture_clipboard(); // a click on an entry copies it
    let (vr, _) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(40, 160);
    let added = v.feed.apply(vec![
        cloud_test_entry(1, 200, "one"),
        cloud_test_entry(2, 400, "two\nmore"),
        cloud_test_entry(3, 500, "three"),
    ]);
    v.appended(added);
    v.frame(40, 160);
    key(&mut v, b"\r");
    v.frame(40, 160);
    assert_eq!(v.detail.seq, 3, "Enter opened an entry, want the newest");
    key(&mut v, b"[");
    assert!(v.detail.seq == 2 && v.sel.has(2) && !v.sel.has(3), "[ moved to entry {}", v.detail.seq);
    v.frame(40, 160);
    // Enter on MESSAGE opens it; the content row below then offers Copy.
    key(&mut v, b"\r");
    assert!(v.show_message, "Enter on MESSAGE didn't open it");
    let text = strip_sgr(&v.frame(40, 160).join("\n"));
    assert!(text.contains("more"), "the opened message doesn't show its second line");
    key(&mut v, b"j");
    v.frame(40, 160);
    key(&mut v, b"\r");
    assert!(
        v.menu.as_ref().is_some_and(|m| m.items.first().is_some_and(|i| i.label == "Copy")),
        "Enter on the message opened {:?}",
        menu_items(&v)
    );
    let detail_x0 = v.detail_x0;
    let menu = v.menu.as_mut().unwrap();
    let b = menu.box_(40, 160);
    assert!(
        !b.is_empty() && menu.left >= detail_x0,
        "the menu opened at column {}, left of the panel at {detail_x0}",
        menu.left
    );
    key(&mut v, b"\x1b");
    assert!(v.menu.is_none() && v.detail_on, "Esc on the menu didn't just close it");
    key(&mut v, b"]");
    assert!(
        v.detail.seq == 3 && !v.show_message,
        "] moved to entry {} (message open {})",
        v.detail.seq,
        v.show_message
    );
    // Tab hands the keys to the list and back; Esc closes the panel and drops the selection.
    key(&mut v, b"\t");
    assert_eq!(v.focus, CloudFocus::CloudList, "Tab left the keys on the panel");
    key(&mut v, b"\t");
    key(&mut v, b"\x1b");
    assert!(
        !v.detail_on && !v.sel.on && v.focus == CloudFocus::CloudList,
        "Esc: panel open {}, selection {}",
        v.detail_on,
        v.sel.on
    );
    // A click on an entry opens it; a click on the header's close button closes it.
    v.frame(40, 160);
    let y = v.list_top + 1;
    click(&mut v, 0, 5, y, true);
    click(&mut v, 0, 5, y, false);
    assert!(v.detail_on && v.detail.seq == 2, "a click opened entry {} (open {})", v.detail.seq, v.detail_on);
    v.frame(40, 160);
    let (x, y) = (v.detail_x0 + 6, v.detail_first + v.detail_rows[2].first);
    click(&mut v, 2, x, y, true);
    assert!(
        v.menu.as_ref().is_some_and(|m| m.items.get(1).is_some_and(|i| i.label == "Filter by Warning")),
        "a right click on the severity opened {:?}",
        menu_items(&v)
    );
    key(&mut v, b"\x1b");
    let (x, y) = (v.close_x0 + 2, v.list_top);
    click(&mut v, 0, x, y, true);
    assert!(!v.detail_on, "the close button left the panel open");
}

// A click selects an entry, a drag or Shift+arrows extends, and the copy is in the app-wide
// copy format with the cloud entry's fields.
#[test]
fn cloud_session_selection_copies() {
    let (copied, _clipboard) = capture_clipboard();
    let _home = EnvGuard::set("HOME", &test_temp_dir().to_string_lossy()); // no saved copy format: the default applies
    let (vr, _) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(30, 120);
    let added = v.feed.apply(vec![
        cloud_test_entry(1, 200, "first"),
        cloud_test_entry(2, 500, "boom\n\tat main.go:12"),
        cloud_test_entry(3, 400, "third"),
    ]);
    v.appended(added);
    v.frame(30, 120);
    let next = || match copied.recv_timeout(Duration::from_secs(2)) {
        Ok(text) => text,
        Err(_) => panic!("nothing copied"),
    };
    // The continuation row belongs to its entry. A click selects it and opens its details
    // without touching the clipboard, as in the app; C copies it.
    let y = v.list_top + 2;
    click(&mut v, 0, 40, y, true);
    click(&mut v, 0, 40, y, false);
    if let Ok(text) = copied.try_recv() {
        panic!("a click copied {text:?}");
    }
    v.copy_selection();
    assert_eq!(next(), "12:00:03.250 ERROR auth  boom\n\tat main.go:12", "the selected entry copied");
    assert!(!v.follow, "the view kept following under a selection");
    v.frame(30, 120);
    let top = v.list_top;
    click(&mut v, 0, 3, top, true);
    click(&mut v, MOUSE_DRAG, 3, top + 3, true);
    click(&mut v, 0, 3, top + 3, false);
    assert_eq!(
        next(),
        "12:00:02.250 INFO auth  first\n12:00:03.250 ERROR auth  boom\n\tat main.go:12\n12:00:04.250 WARNING auth  third",
        "a drag copied"
    );
    v.frame(30, 120);
    let y = v.list_top + 1;
    click(&mut v, 2, 3, y, true);
    assert!(v.menu.is_some(), "a right click opened no menu");
    assert_eq!(menu_items(&v), strs(&["Copy 3 Entries", "Copy Format…", "", "Select All"]), "row menu");
    key(&mut v, b"\x1b");
    key(&mut v, b"\x1b"); // the panel
    assert!(!v.sel.on && v.follow, "Esc left the selection ({}) or the view held ({})", v.sel.on, !v.follow);
    // A right click on an entry outside the selection selects it alone.
    v.frame(30, 120);
    let y = v.list_top;
    click(&mut v, 2, 3, y, true);
    assert_eq!(menu_items(&v).first().map(String::as_str), Some("Copy Entry"), "row menu for one entry");
    v.run_menu_item(3);
    assert_eq!(v.selected_entries().len(), 3, "Select All selected entries");
    key(&mut v, b"\x1b");

    // Shift+Up starts on the newest entry on screen and extends upward; C copies.
    v.frame(30, 120);
    key(&mut v, b"\x1b[1;2A");
    key(&mut v, b"\x1b[1;2A");
    let got = v.selected_entries();
    assert!(got.len() == 2 && got[0].seq == 2, "Shift+Up twice selected {} entries", got.len());
    key(&mut v, b"C");
    let got = next();
    assert!(
        got.starts_with("12:00:03.250 ERROR") && got.ends_with("WARNING auth  third"),
        "C copied {got:?}"
    );
    // The cloud entry's own tokens, and one it doesn't have.
    let mut e = cloud_test_entry(9, 300, "msg");
    (e.trace, e.labels) = ("t-1".into(), BTreeMap::new());
    let format = LogCopyFormat {
        template: "[{levelShort}] {tag} {logId} {trace} {insertId} {pid} {message}".into(),
        ..Default::default()
    };
    assert_eq!(cloud_copy_text(&[e], &format), "[N] app t-1 id-9 {pid} msg", "custom format gave");
}

// The builder bar edits the query in place and applies on Apply.
#[test]
fn cloud_session_query_bar() {
    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(40, 120);
    key(&mut v, b"F");
    assert!(
        v.show_bar && v.focus == CloudFocus::CloudBar && v.bar_stop.kind == "tadd",
        "F: bar {}, stop {:?}",
        v.show_bar,
        v.bar_stop
    );
    let text = |v: &mut CloudViewer| strip_sgr(&v.bar_lines(120, 30).join("\n"));
    for part in [
        "TEXT PAYLOAD",
        "Add a text filter",
        "MIN SEVERITY",
        "Any   Debug   Info   Warning   Error   Critical",
        "LABELS",
        " Apply ",
        "Reset",
        "Templates",
        "Show query",
    ] {
        let got = text(&mut v);
        assert!(got.contains(part), "the bar has no {part:?}:\n{got}");
    }
    key(&mut v, b"\r"); // Add a text filter: the new value field takes the keys
    type_text(&mut v, "time out");
    key(&mut v, b"\x1b[Z"); // back to its match mode
    key(&mut v, b"\r");
    key(&mut v, b"\r");
    let c = &v.cfg.query.text_conditions;
    assert!(
        c.len() == 1 && c[0].value == "time out" && c[0].mode == CLOUD_MATCH_REGEX,
        "text conditions {c:?}"
    );
    let got = text(&mut v);
    assert!(
        got.contains("matches regex") && got.contains("time out") && got.contains("Add another (OR)"),
        "the bar after one condition:\n{got}"
    );
    // A second condition shows the combiner between them.
    v.bar_stop = CloudStop { kind: "tadd".into(), i: 0 };
    v.bar_activate();
    type_text(&mut v, "refused");
    let got = text(&mut v);
    assert!(got.contains(" OR  match any of these"), "no combiner between two conditions:\n{got}");
    v.bar_stop = CloudStop { kind: "tcomb".into(), i: 0 };
    v.bar_activate();
    let got = text(&mut v);
    assert!(
        got.contains(" AND  match all of these") && got.contains("Add another (AND)"),
        "after toggling the combiner:\n{got}"
    );
    // The bar's severity waits for Apply; the footer says what Apply does.
    v.set_stream(CloudStreamState { is_running: true, has_more_older: true, ..Default::default() });
    v.bar_stop = CloudStop { kind: "sev".into(), i: 4 };
    v.bar_activate();
    assert!(
        v.cfg.query.min_severity == Some(500) && calls.borrow().is_empty(),
        "the bar's severity chip: {:?}, asked for {:?}",
        v.cfg.query.min_severity,
        methods(&calls)
    );
    assert!(text(&mut v).contains(" Apply (restart) "), "Apply doesn't say it restarts a running session");
    // A label condition starts on the first detected key, exact; its key comes from the picker.
    v.bar_stop = CloudStop { kind: "ladd".into(), i: 0 };
    v.bar_activate();
    type_text(&mut v, "u1");
    let c = &v.cfg.query.label_conditions;
    assert!(
        c.len() == 1 && c[0].key == "user_id" && c[0].mode == CLOUD_MATCH_EXACT && c[0].value == "u1",
        "label conditions {c:?}"
    );
    v.bar_stop = CloudStop { kind: "lkey".into(), i: 0 };
    v.bar_activate();
    let picker_keys = |v: &mut CloudViewer| -> Vec<String> {
        let project = v.project.clone();
        match sheet_as::<CloudKeyPicker>(v) {
            Some(picker) => picker.keys(&project),
            None => panic!("the key button opened no key picker"),
        }
    };
    assert_eq!(
        picker_keys(&mut v),
        strs(&["user_id", "region", "tag"]),
        "picker keys, want the favorite first"
    );
    key(&mut v, b"r");
    key(&mut v, b"e");
    assert_eq!(picker_keys(&mut v), strs(&["region"]), "searching the picker kept");
    key(&mut v, b"\t");
    {
        let c = calls.borrow().last().cloned().unwrap();
        assert!(
            c.method == "cloud.toggleFavoriteLabel" && c.params["key"] == "region",
            "Tab in the picker asked for {c:?}"
        );
    }
    key(&mut v, b"\r");
    assert!(
        v.sheet.is_none() && v.cfg.query.label_conditions[0].key == "region",
        "Enter in the picker left key {:?}",
        v.cfg.query.label_conditions[0].key
    );
    let id = v.cfg.query.label_conditions[0].id.clone();
    v.open_key_picker(&id);
    type_text(&mut v, "zzz");
    let (b, _, _) = v.popup(40, 120);
    let got = strip_sgr(&b.join("\n"));
    assert!(got.contains("No labels match “zzz”."), "the picker with no match:\n{got}");
    key(&mut v, b"\x1b");

    // Show query is the filter the first query would run, time clause included.
    calls.borrow_mut().clear();
    v.bar_stop = CloudStop { kind: "query".into(), i: 0 };
    v.bar_activate();
    let shown: String = text(&mut v).split_whitespace().collect();
    let want: String = build_cloud_filter(&v.cfg, (v.now)()).split_whitespace().collect();
    assert!(
        shown.contains(&want) && want.contains("timestamp>=") && text(&mut v).contains("Hide query"),
        "Show query shows\n{}\nwant {want}",
        text(&mut v)
    );
    v.bar_stop = CloudStop { kind: "apply".into(), i: 0 };
    v.bar_activate();
    let got = methods(&calls);
    assert!(
        got.len() == 3 && got[0] == "cloud.sessions.stop" && got[2] == "cloud.sessions.start",
        "Apply asked for {got:?}"
    );
    let cfg = config_of(&calls.borrow()[2]);
    assert!(
        cfg.query.text_conditions.len() == 2 && cfg.query.min_severity == Some(500),
        "Apply started with {:?}",
        cfg.query
    );

    // Templates: a saved one replaces the query (or sets a raw filter) and applies.
    v.bar_stop = CloudStop { kind: "templates".into(), i: 0 };
    v.bar_activate();
    let selected = v.menu.as_ref().map_or(-9, |m| m.selected);
    assert!(
        menu_items(&v)
            == strs(&["Saved", "Errors for a user", "From a URL", "", "Save current as template…"])
            && selected == 1,
        "templates menu {:?}, selected {selected}",
        menu_items(&v)
    );
    v.run_menu_item(0); // the heading does nothing
    assert!(v.menu.is_some(), "the heading closed the menu");
    key(&mut v, b"\r");
    let q = &v.cfg.query;
    assert!(
        q.text_conditions.len() == 1
            && q.text_conditions[0].value == "timeout"
            && q.label_conditions.is_empty()
            && !v.raw_mode,
        "after a template: {q:?}"
    );
    v.cfg.query.text_conditions[0].value = "edited".into();
    assert_eq!(
        v.templates[0].query.text_conditions[0].value, "timeout",
        "editing the query changed the saved template"
    );
    let raw_template = v.templates[1].clone();
    v.apply_template(raw_template);
    assert!(
        v.raw_mode && v.cfg.raw_filter == "severity>=ERROR" && v.raw.string() == "severity>=ERROR",
        "after a raw template: raw {}, filter {:?}",
        v.raw_mode,
        v.cfg.raw_filter
    );
    let got = text(&mut v);
    assert!(
        got.contains("RAW FILTER (from URL)")
            && got.contains("Use builder instead")
            && !got.contains("TEXT PAYLOAD"),
        "the bar under a raw filter:\n{got}"
    );
    let plain = strip_sgr(&v.toolbar(120, true)[4]);
    assert!(plain.contains("URL filter"), "the toolbar under a raw filter: {plain:?}");
    // Typing in the raw filter edits what the next start sends.
    v.bar_stop = CloudStop { kind: "raw".into(), i: 0 };
    type_text(&mut v, " AND x");
    assert!(v.cfg.raw_filter.contains(" AND x"), "the raw filter after typing: {:?}", v.cfg.raw_filter);

    // Save current as template…
    calls.borrow_mut().clear();
    v.open_save_template();
    type_text(&mut v, "Mine");
    key(&mut v, b"\r");
    {
        let c = calls.borrow()[0].clone();
        assert!(
            v.sheet.is_none()
                && c.method == "cloud.saveQueryTemplate"
                && c.params["name"] == "Mine"
                && c.params["rawFilter"] == v.cfg.raw_filter.as_str(),
            "Save asked for {c:?}"
        );
    }
    // Reset empties both and applies.
    calls.borrow_mut().clear();
    v.bar_stop = CloudStop { kind: "reset".into(), i: 0 };
    v.bar_activate();
    assert!(
        !v.raw_mode && v.cfg.raw_filter.is_empty() && v.cfg.query.is_empty() && calls.borrow().len() == 3,
        "Reset left raw {}, query {:?}, asked for {:?}",
        v.raw_mode,
        v.cfg.query,
        methods(&calls)
    );
    let got = text(&mut v);
    assert!(
        !got.contains("severity") && !got.contains("textPayload") && got.contains("timestamp>="),
        "the query view after Reset:\n{got}"
    );
    key(&mut v, b"\x1b");
    assert!(
        v.focus == CloudFocus::CloudList && v.show_bar,
        "Esc didn't hand the keys back to the list with the bar open"
    );
    // Without detected labels the bar says so, and the add control does nothing.
    v.project.label_keys_by_log_name = BTreeMap::new();
    let got = text(&mut v).split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        got.contains(
            "No labels detected yet — run a session once so Jaca can auto-detect this log's label keys."
        ),
        "the bar without label keys:\n{got}"
    );
    v.open_key_picker("");
    let (b, _, _) = v.popup(40, 120);
    let got = strip_sgr(&b.join(" ")).replace('│', "").split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(got.contains("No labels detected yet — run a session once."), "the picker without label keys");
}

#[test]
fn cloud_session_time_range() {
    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(40, 120);
    v.frame(40, 120);
    key(&mut v, b"t");
    assert_eq!(
        menu_items(&v),
        strs(&[
            "Last 5m",
            "Last 15m",
            "Last 1h",
            "Last 6h",
            "Last 24h",
            "Last 7d",
            "",
            "Custom minutes…",
            "Absolute range…"
        ]),
        "time menu"
    );
    v.run_menu_item(3);
    assert!(
        v.cfg.time_range.minutes == 360 && strip_sgr(&v.toolbar(120, true)[1]).contains("Last 6h"),
        "after Last 6h: {:?}",
        v.cfg.time_range
    );
    // Custom minutes: prefilled, and anything but a positive whole number is ignored.
    for (input, want) in [("", 15), ("0", 360), ("abc", 360), ("-4", 360), ("90", 90)] {
        v.cfg.time_range = CloudTimeRange { minutes: 360, ..Default::default() };
        key(&mut v, b"t");
        v.run_menu_item(7);
        let prefilled = sheet_as::<CloudForm>(&mut v).map(|f| f.value(0));
        assert_eq!(prefilled.as_deref(), Some("15"), "Custom minutes opened another sheet");
        if !input.is_empty() {
            key(&mut v, &[0x15]);
            type_text(&mut v, input);
        }
        key(&mut v, b"\r");
        assert!(
            v.sheet.is_none() && v.cfg.time_range.minutes == want,
            "minutes {input:?}: range {:?}, want {want}",
            v.cfg.time_range
        );
    }
    // Absolute range: local times, defaulting to the last hour; a bad one keeps the form open.
    v.cfg.time_range = CloudTimeRange { minutes: 90, ..Default::default() };
    v.open_absolute_range();
    let form = sheet_as::<CloudForm>(&mut v).unwrap();
    assert!(
        form.value(0) == "2026-10-07 11:00" && form.value(1) == "2026-10-07 12:00",
        "absolute range defaults {:?}, {:?}",
        form.value(0),
        form.value(1)
    );
    key(&mut v, &[0x15]);
    type_text(&mut v, "yesterday");
    key(&mut v, b"\r");
    let bad = sheet_as::<CloudForm>(&mut v).is_some_and(|f| f.bad.get(&0).copied().unwrap_or(false));
    assert!(
        v.sheet.is_some() && bad && v.cfg.time_range.minutes == 90,
        "a start that isn't a time was applied"
    );
    key(&mut v, &[0x15]);
    type_text(&mut v, "2026-10-06 08:30");
    v.set_stream(CloudStreamState { is_running: true, has_more_older: true, ..Default::default() });
    calls.borrow_mut().clear();
    key(&mut v, b"\r");
    let r = v.cfg.time_range.clone();
    assert!(
        v.sheet.is_none()
            && !r.is_live()
            && r.start == go_time::date(2026, 10, 6, 8, 30, 0, 0, go_time::Loc::Local)
            && r.end == go_time::date(2026, 10, 7, 12, 0, 0, 0, go_time::Loc::Local),
        "absolute range {r:?}"
    );
    assert_eq!(
        methods(&calls).len(),
        3,
        "an absolute range on a running session asked for {:?}",
        methods(&calls)
    );
    assert!(
        strip_sgr(&v.toolbar(120, true)[1]).contains("Custom range"),
        "the toolbar doesn't name the absolute range"
    );
    // Cancel changes nothing.
    v.open_absolute_range();
    key(&mut v, b"\x1b");
    assert!(v.sheet.is_none() && v.cfg.time_range == r, "Esc on the form changed the range");
}

/// click_label clicks the toolbar where label is drawn in its plain row.
fn click_label(v: &mut CloudViewer, row: &str, label: &str, y: i64) {
    let Some(at) = row.find(label) else {
        panic!("no {label:?} to click in {row:?}");
    };
    click(v, 0, cell_width(&row[..at]) + 1, y, true);
}

#[test]
fn cloud_session_toolbar_and_share() {
    let (copied, _clipboard) = capture_clipboard();
    let (tx, opened) = crossbeam_channel::bounded::<String>(1);
    let _open_url = OPEN_URL.set(Arc::new(move |url: &str| {
        let _ = tx.send(url.to_string());
        Ok(())
    }));

    let (vr, calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(40, 200);
    v.set_stream(CloudStreamState {
        is_running: true,
        is_loading: true,
        status_message: "Permission denied".into(),
        has_more_older: true,
        ..Default::default()
    });
    v.frame(40, 200);
    let rows = v.toolbar(200, true);
    let (top, second) = (strip_sgr(&rows[1]), strip_sgr(&rows[4]));
    let loading = format!("Last 15m ▼ {CLOUD_GLYPH_LOADING}");
    for part in [
        CLOUD_GLYPH_STOP,
        "Clear view",
        "Follow tail",
        "app ▼",
        loading.as_str(),
        "Permission denied",
        " Logs  SQL ",
    ] {
        assert!(top.contains(part), "toolbar row 1 has no {part:?}: {top:?}");
    }
    for part in
        ["All", " D ", " I ", " W ", " E ", " C ", "Filters", "filter loaded logs…", "Copy format", "Export"]
    {
        assert!(second.contains(part), "toolbar row 2 has no {part:?}: {second:?}");
    }
    let (text, _) = v.notice();
    assert_eq!(text, "", "the status message is in the toolbar and under it");
    // A narrow pane keeps the controls as glyphs and moves the status under the toolbar.
    let narrow = strip_sgr(&v.toolbar(56, false)[0]);
    assert!(
        narrow.contains(CLOUD_GLYPH_CLEAR)
            && narrow.contains(CLOUD_GLYPH_SHARE)
            && narrow.contains("Logs")
            && !narrow.contains("Clear view"),
        "narrow toolbar {narrow:?}"
    );
    let (text, failed) = v.notice();
    assert!(
        text == "Permission denied" && failed,
        "the status message is nowhere in a narrow pane: {text:?}"
    );
    v.frame(40, 200);

    click_label(&mut v, &top, CLOUD_GLYPH_STOP, 2);
    assert_eq!(methods(&calls), strs(&["cloud.sessions.stop"]), "a click on stop");
    click_label(&mut v, &top, "Follow tail", 1);
    assert!(!v.follow, "a click on Follow tail left it on");
    click_label(&mut v, &top, "SQL", 2);
    assert_eq!(v.mode, CloudMode::CloudModeSql, "a click on SQL left the list in Logs mode");
    click_label(&mut v, &top, "Logs", 2);
    assert_eq!(v.mode, CloudMode::CloudModeLogs, "a click on Logs left the list in SQL mode");
    click_label(&mut v, &second, "Filters", 5);
    assert!(v.show_bar && v.focus == CloudFocus::CloudBar, "a click on Filters didn't open the bar");
    click_label(&mut v, &second, "Filters", 5);
    click_label(&mut v, &second, "filter loaded", 5);
    assert!(
        !v.show_bar && v.focus == CloudFocus::CloudSearch,
        "after Filters again and the field: bar {}, focus {:?}",
        v.show_bar,
        v.focus
    );
    key(&mut v, b"\x1b");
    click_label(&mut v, &second, "Copy format", 6);
    assert!(v.editor.is_some(), "a click on Copy format opened nothing");
    key(&mut v, b"\x1b");
    click_label(&mut v, &top, CLOUD_GLYPH_SHARE, 2);
    let items = menu_items(&v);
    assert!(
        items.len() >= 2 && items[0] == "Copy Logs Explorer URL" && items[1] == "Open in browser",
        "share menu {items:?}"
    );
    let want = cloud_console_url(&v.cfg);
    v.run_menu_item(0);
    key(&mut v, b"u");
    v.run_menu_item(1);
    for (name, ch) in [("copied", &copied), ("opened", &opened)] {
        match ch.recv_timeout(Duration::from_secs(2)) {
            Ok(got) => {
                assert!(got == want && got.contains("project=proj-1"), "{name} {got:?}, want {want:?}")
            }
            Err(_) => panic!("nothing {name}"),
        }
    }
    key(&mut v, b"?");
    let (b, _, _) = v.popup(40, 200);
    assert!(!b.is_empty() && strip_sgr(&b.join("\n")).contains("Follow tail"), "? opened no help");
    key(&mut v, b"?");
    assert!(!v.help, "? again left the help open");
    assert_eq!(v.export_name(), "Checkout.log", "export name");
    assert!(key(&mut v, b"q"), "q didn't quit");
}

/// check_frame checks that every row of the frame fits the pane, at each of the sizes.
fn check_frame(v: &mut CloudViewer, name: &str) {
    for size in CLOUD_SESSION_SIZES {
        let (rows, cols) = (size[0], size[1]);
        let _size = set_term_size(rows, cols);
        let frame = v.frame(rows, cols);
        assert!(frame.len() as i64 <= rows, "{name} at {rows}x{cols}: {} rows", frame.len());
        for (i, row) in frame.iter().enumerate() {
            let got = plain_width(row);
            assert!(got <= cols, "{name} at {rows}x{cols}: row {i} is {got} cells: {:?}", strip_sgr(row));
        }
        if rows >= 12 && cols >= 50 {
            let last = frame.last().map(|r| plain_width(r)).unwrap_or(0);
            assert_eq!(last, cols, "{name} at {rows}x{cols}: the status bar");
        }
        let (b, top, left) = v.popup(rows, cols);
        assert!(
            b.len() as i64 <= rows && top >= 0 && left >= 0,
            "{name} at {rows}x{cols}: a popup of {} rows at {top},{left}",
            b.len()
        );
        for (i, row) in b.iter().enumerate() {
            let got = plain_width(row);
            assert!(
                got == plain_width(&b[0]) && left + got <= cols,
                "{name} at {rows}x{cols}: popup row {i} is {got} cells at column {left}, the border {}",
                plain_width(&b[0])
            );
        }
    }
}

// Every row of the frame fits the pane, whatever is open, at any size.
#[test]
fn cloud_session_frame_fits() {
    let _home = EnvGuard::set("HOME", &test_temp_dir().to_string_lossy());
    let (vr, _) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let long = "0123456789 ".repeat(40);
    let mut e = cloud_test_entry(4, 500, &format!("multi\n{long}\n\tindented 日本語 text"));
    e.resource_labels =
        BTreeMap::from([("cluster".to_string(), long.clone()), (String::new(), String::new())]);
    (e.trace, e.span_id, e.http_request_summary, e.resource_type) =
        (long.clone(), "span".into(), "GET / 200".into(), "gce_instance".into());
    e.receive_timestamp = Some(e.timestamp + 1.0);
    e.raw = format!("{{\n  \"textPayload\": \"{long}\"\n}}");
    feed_entries(&mut v, 1, 3);
    let added = v.feed.apply(vec![e]);
    v.appended(added);
    feed_entries(&mut v, 5, 60);
    let mut text = new_text_condition();
    text.value = long.clone();
    let mut label = new_label_condition();
    (label.key, label.value) = ("user_id".into(), long.clone());
    let other = new_label_condition();

    check_frame(&mut v, "list");
    v.set_stream(CloudStreamState {
        is_running: true,
        is_loading: true,
        older_loading: true,
        has_more_older: true,
        status_message: format!("PERMISSION_DENIED: {long}"),
        ..Default::default()
    });
    check_frame(&mut v, "running with a status");
    v.err = long.clone();
    check_frame(&mut v, "failed call");
    v.err = String::new();

    v.select_entries(Selection { on: true, anchor: 4, cursor: 4, ..Default::default() });
    v.open_detail(4);
    check_frame(&mut v, "detail");
    (v.show_message, v.show_raw) = (true, true);
    for row in 0..14 {
        (v.detail_row, v.detail_keep) = (row, true);
        check_frame(&mut v, &format!("detail row {row}"));
    }
    v.detail_activate();
    check_frame(&mut v, "detail menu");
    v.menu = None;
    let items = v.label_menu(LABEL_SCOPE_RESOURCE, "cluster", &long);
    v.menu = Some(PopupMenu { x: 500, y: 500, items, ..Default::default() });
    check_frame(&mut v, "label menu");
    v.menu = None;

    (v.show_bar, v.show_query, v.focus) = (true, true, CloudFocus::CloudBar);
    check_frame(&mut v, "empty bar");
    v.cfg.query.text_conditions = vec![text, new_text_condition()];
    v.cfg.query.label_conditions = vec![label.clone(), other];
    for stop in v.stops() {
        let name = format!("bar on {}", stop.kind);
        v.bar_stop = stop;
        check_frame(&mut v, &name);
    }
    v.project.label_keys_by_log_name = BTreeMap::new();
    check_frame(&mut v, "bar without label keys");
    v.project = test_cloud_state().projects[0].clone();
    v.set_raw(true, &format!("resource.type=\"k8s_container\"\n{long}\nseverity>=ERROR\na\nb\nc\nd\ne"));
    for stop in v.stops() {
        let name = format!("raw bar on {}", stop.kind);
        v.bar_stop = stop;
        check_frame(&mut v, &name);
    }
    v.set_raw(true, "");
    v.focus = CloudFocus::CloudList;
    check_frame(&mut v, "empty raw bar");
    v.close_detail();
    check_frame(&mut v, "bar without detail");

    // The popups.
    v.open_custom_minutes();
    check_frame(&mut v, "custom minutes");
    v.open_absolute_range();
    if let Some(form) = sheet_as::<CloudForm>(&mut v) {
        form.bad.insert(0, true);
    }
    check_frame(&mut v, "absolute range");
    v.open_save_template();
    if let Some(form) = sheet_as::<CloudForm>(&mut v) {
        form.fields[0].set(&long);
    }
    check_frame(&mut v, "save template");
    v.open_key_picker(&label.id);
    check_frame(&mut v, "key picker");
    if let Some(picker) = sheet_as::<CloudKeyPicker>(&mut v) {
        picker.query.set(&long);
    }
    check_frame(&mut v, "key picker with no match");
    let keys: Vec<String> =
        format!("{long} {}", "key ".repeat(30)).split_whitespace().map(str::to_string).collect();
    v.project.label_keys_by_log_name.insert(TEST_LOG_NAME.to_string(), keys);
    if let Some(picker) = sheet_as::<CloudKeyPicker>(&mut v) {
        picker.query.set("");
        picker.selected = 25;
    }
    check_frame(&mut v, "long key picker");
    v.sheet = None;
    v.open_time_menu(3, 4);
    check_frame(&mut v, "time menu");
    v.open_share_menu(900, 2);
    check_frame(&mut v, "share menu");
    v.templates.push(CloudQueryTemplate {
        name: long.clone(),
        query: new_cloud_query(),
        ..Default::default()
    });
    let (x, y) = v.anchor("templates");
    v.open_templates_menu(x, y);
    check_frame(&mut v, "templates menu");
    v.select_entries(Selection { on: true, all: true, ..Default::default() });
    v.open_row_menu(40, 10);
    check_frame(&mut v, "row menu");
    v.menu = None;
    v.open_format_editor();
    check_frame(&mut v, "copy format");
    v.editor = None;
    v.help = true;
    check_frame(&mut v, "help");
    v.help = false;

    // The columns fill their width exactly, so the two sit side by side.
    v.select_entries(Selection { on: true, anchor: 4, cursor: 4, ..Default::default() });
    v.open_detail(4);
    for w in (1..=170).step_by(3) {
        for (i, row) in v.list_column(w, 12).iter().enumerate() {
            assert_eq!(plain_width(row), w, "list row {i} in a {w}-cell column");
        }
        for (i, row) in v.detail_column(w, 30).iter().enumerate() {
            assert_eq!(plain_width(row), w, "detail row {i} in a {w}-cell column");
        }
        for raw in [false, true] {
            v.raw_mode = raw;
            for (i, row) in v.bar_lines(w, 40).iter().enumerate() {
                assert_eq!(
                    plain_width(row),
                    w,
                    "bar row {i} (raw {raw}) in a {w}-cell pane: {:?}",
                    strip_sgr(row)
                );
            }
        }
        for tall in [false, true] {
            for (i, row) in v.toolbar(w, tall).iter().enumerate() {
                assert!(
                    plain_width(row) <= w,
                    "toolbar row {i} is {} cells in a {w}-cell pane",
                    plain_width(row)
                );
            }
        }
        let got = plain_width(&v.status_bar(w));
        assert!(got <= w, "status bar is {got} cells in a {w}-cell pane");
    }
    // A bar taller than its budget is cut to it, around the focused stop.
    (v.raw_mode, v.focus, v.bar_stop) =
        (false, CloudFocus::CloudBar, CloudStop { kind: "query".into(), i: 0 });
    let lines = v.bar_lines(100, 4);
    let footer = strip_sgr(&lines.join("\n")).contains("Hide query");
    assert!(lines.len() == 4 && footer, "a bar cut to 4 rows: {} rows, footer shown {footer}", lines.len());
}

/// fresh_failed_open is a viewer whose first open failed (OpenFailsThenRecovers' fresh).
fn fresh_failed_open(auto_start: bool) -> (Rc<RefCell<CloudViewer>>, Rc<RefCell<Vec<CloudCall>>>) {
    let quit = Pane::quit_pane();
    let vr = new_cloud_viewer(
        &quit,
        CloudSessionSpec { config: new_cloud_stream_config("proj-1"), auto_start, ..Default::default() },
        None,
    );
    let calls;
    {
        let mut v = vr.borrow_mut();
        calls = record(&mut v);
        v.now = Rc::new(go_now);
        v.begin(test_cloud_state(), true, None);
        v.finish_open(
            CloudSessionInfo::default(),
            Some("cloud.sessions.open: no reply from jacad after 1m0s".into()),
        );
    }
    calls.borrow_mut().clear();
    (vr, calls)
}

// A first open whose reply failed is asked again by Start, and Stop still reaches a session
// jacad made all the same.
#[test]
fn cloud_session_open_fails_then_recovers() {
    // Nothing was made: one press of Start opens it again, started.
    let (vr, calls) = fresh_failed_open(true);
    let mut v = vr.borrow_mut();
    assert!(!v.active(), "a session that failed to open reads as running");
    v.toggle();
    {
        let c = calls.borrow();
        assert!(
            c.len() == 2
                && c[0].method == "cloud.sessions.open"
                && c[1].method == "cloud.sessions.start"
                && c[0].params["autoStart"] == true,
            "Start after a failed open asked for {c:?}"
        );
    }
    let id = v.id.clone();
    v.finish_open(
        CloudSessionInfo {
            id,
            state: CloudStreamState { is_running: true, ..Default::default() },
            ..Default::default()
        },
        None,
    );
    let got = methods(&calls);
    assert!(
        v.active() && !got.is_empty() && got[0] == "cloud.sessions.open",
        "after the second open: active {}, calls {got:?}",
        v.active()
    );
    drop(v);

    // jacad had made it, stopped: opening it again doesn't start it, so Start is sent.
    let (vr, calls) = fresh_failed_open(false);
    let mut v = vr.borrow_mut();
    v.toggle();
    let id = v.id.clone();
    v.finish_open(CloudSessionInfo { id, existed: true, ..Default::default() }, None);
    let started = methods(&calls).iter().filter(|m| *m == "cloud.sessions.start").count();
    assert!(
        started == 1 && v.active(),
        "an existing stopped session: {:?}, active {}",
        methods(&calls),
        v.active()
    );
    drop(v);

    // jacad had made it and it runs: its state says so, and Stop reaches it.
    let (vr, calls) = fresh_failed_open(true);
    let mut v = vr.borrow_mut();
    v.set_stream(CloudStreamState { is_running: true, ..Default::default() });
    assert!(v.active(), "a running session reads as stopped");
    v.toggle();
    assert_eq!(methods(&calls), strs(&["cloud.sessions.stop"]), "Stop asked for");
    drop(v);

    // A subscribe that failed leaves nothing wanted.
    let quit = Pane::quit_pane();
    let vr = new_cloud_viewer(
        &quit,
        CloudSessionSpec {
            config: new_cloud_stream_config("proj-1"),
            auto_start: true,
            ..Default::default()
        },
        None,
    );
    let mut v = vr.borrow_mut();
    v.begin(CloudState::default(), false, Some("no socket".into()));
    assert!(
        !v.active() && !v.open_sent,
        "after a failed subscribe: active {}, openSent {}",
        v.active(),
        v.open_sent
    );
}

// The arrow and page keys move a one-entry selection over the list; an open detail panel
// follows it and the keys stay with the list.
#[test]
fn cloud_session_arrow_keys_select() {
    let (vr, _) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let _size = set_term_size(30, 100);
    v.frame(30, 100);
    feed_entries(&mut v, 1, 100);
    v.frame(30, 100);
    let (up, down, page_up): (&[u8], &[u8], &[u8]) = (b"\x1b[A", b"\x1b[B", b"\x1b[5~");

    key(&mut v, up);
    assert!(
        v.sel.on && v.sel.cursor == 100 && v.sel.anchor == 100 && !v.follow,
        "the first Up selected {:?}, follow {}",
        v.sel,
        v.follow
    );
    key(&mut v, up);
    key(&mut v, up);
    assert!(v.sel.cursor == 98 && v.sel.anchor == 98, "two more Ups: {:?}", v.sel);
    v.open_detail(98);
    v.focus = CloudFocus::CloudList;
    key(&mut v, page_up);
    let want = (98 - v.room()) as u64;
    assert!(
        v.sel.cursor == want && v.detail.seq == want && v.focus == CloudFocus::CloudList,
        "PgUp: cursor {}, detail {}, focus {:?}; want entry {want} and the list",
        v.sel.cursor,
        v.detail.seq,
        v.focus
    );
    v.frame(30, 100);
    assert!(v.row_seq.contains(&want), "entry {want} is selected and not on screen: {:?}", v.row_seq);
    // Down from the newest entry lets go and follows the tail again.
    let mut i = 0;
    while i < 200 && v.sel.on {
        key(&mut v, down);
        i += 1;
    }
    assert!(
        !v.sel.on && v.follow && v.offset == 0,
        "past the newest entry: selection {:?}, follow {}, offset {}",
        v.sel,
        v.follow,
        v.offset
    );
    // At the oldest entry Up stays.
    for _ in 0..200 {
        key(&mut v, up);
    }
    assert_eq!(v.sel.cursor, 1, "Up past the oldest entry: {:?}", v.sel);
}

#[test]
fn test_cloud_key_picker_search_lowers_like_go() {
    // Go's strings.ToLower maps each rune alone: "İd" -> "id", "ΟΣ" -> "οσ".
    let mut project = CloudProject::default();
    project.label_keys_by_log_name.insert(String::new(), strs(&["İd", "ΟΣ", "other"]));
    let mut picker = CloudKeyPicker::default();
    picker.query.set("id");
    assert_eq!(picker.keys(&project), strs(&["İd"]), "query id");
    picker.query.set("οσ");
    assert_eq!(picker.keys(&project), strs(&["ΟΣ"]), "query οσ");
}

#[test]
fn test_cloud_export_file_mode_is_0644() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("jaca-cloud-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("export.log");
    let _ = std::fs::remove_file(&path);
    write_cloud_export(path.to_str().unwrap(), "{}").unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    // Under any umask the file is no wider than 0o644 (std::fs::write would allow 0o666).
    assert_eq!(mode & !0o644, 0, "export mode {mode:o}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
    let _ = std::fs::remove_dir_all(&dir);
}

// Go's os.WriteFile error is a PathError: "open <path>: <errno text>". The notice line shows it.
#[test]
fn test_cloud_export_error_reads_like_go_path_error() {
    let dir = std::env::temp_dir().join(format!("jaca-cloud-export-err-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let d = dir.to_str().unwrap().to_string();
    let err = write_cloud_export(&d, "{}").unwrap_err().to_string();
    assert_eq!(err, format!("open {d}: is a directory"));
    let missing = format!("{d}/no/such/p.log");
    let err = write_cloud_export(&missing, "{}").unwrap_err().to_string();
    assert_eq!(err, format!("open {missing}: no such file or directory"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_cloud_absolute_range_start_across_dst() {
    // Go (TZ=America/New_York) fills Start with the zone offset in effect an hour before now.
    let _tz = EnvGuard::set("TZ", "America/New_York");
    let (vr, _calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    for (utc, want_start, want_end) in [
        ((2026, 11, 1, 6, 30), "2026-11-01 01:30", "2026-11-01 01:30"),
        ((2026, 3, 8, 7, 30), "2026-03-08 01:30", "2026-03-08 03:30"),
    ] {
        let (y, mo, d, h, mi) = utc;
        let now = go_time::local(&go_time::date(y, mo, d, h, mi, 0, 0, go_time::Loc::Utc));
        v.now = Rc::new(move || now);
        v.open_absolute_range();
        let form = sheet_as::<CloudForm>(&mut v).unwrap();
        assert_eq!(
            (form.value(0).as_str(), form.value(1).as_str()),
            (want_start, want_end),
            "now {utc:?} UTC"
        );
        v.sheet = None;
    }
}

// The visible list shares each entry with the feed, as Go's copy of the entry struct shares its
// strings and maps: a streamed entry's payload is held once, not twice.
#[test]
fn visible_entries_share_the_feed_payload() {
    let (vr, _calls) = test_cloud_viewer();
    let mut v = vr.borrow_mut();
    let big = "x".repeat(4096);
    let live: Vec<CloudEntry> = (101..=1100u64).map(|s| cloud_test_entry(s, 200, &big)).collect();
    let added = v.feed.apply(live);
    v.appended(added);
    let older: Vec<CloudEntry> = (1..=100u64).map(|s| cloud_test_entry(s, 200, &big)).collect();
    let added = v.feed.prepend(older);
    v.prepended(added);
    let shared = |v: &CloudViewer| {
        v.feed.entries().len() == v.visible.len()
            && v.feed
                .entries()
                .iter()
                .zip(&v.visible)
                .all(|(a, b)| Rc::ptr_eq(a, b) && Rc::strong_count(a) == 2)
    };
    assert!(v.visible.len() == 1100 && shared(&v), "appended or prepended copied an entry");
    v.refilter();
    assert!(v.visible.len() == 1100 && shared(&v), "refilter copied an entry");
    v.search.set("no-such-text");
    v.refilter();
    assert!(
        v.visible.is_empty() && v.feed.entries().iter().all(|e| Rc::strong_count(e) == 1),
        "the search hid every entry, but the visible list still holds some"
    );
}

/// process_threads is the number of threads this test process runs.
fn process_threads() -> usize {
    let out = std::process::Command::new("ps").args(["-M", "-p", &std::process::id().to_string()]).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).lines().count().saturating_sub(1)).unwrap_or(0)
}

// A queued cloud call holds no thread while it waits for the serial worker, as in Go, where a
// backlog is only closures in a queue. A call dropped unanswered (the viewer left) still drops
// its job on the loop.
#[test]
fn queued_cloud_calls_hold_no_thread_and_drop_their_jobs() {
    let (a, server) = std::os::unix::net::UnixStream::pair().unwrap(); // nothing answers
    let p = Pane::new(Client::from_stream(a).unwrap());
    let vr = new_cloud_viewer(
        &p,
        CloudSessionSpec { config: new_cloud_stream_config("proj-1"), ..Default::default() },
        None,
    );
    let q = Arc::new(CloudCommands::default());
    vr.borrow_mut().commands = Some(Arc::clone(&q));
    let before = process_threads();
    for _ in 0..200 {
        vr.borrow_mut().send("cloud.sessions.range", json!({"id": "x"}));
    }
    let after = process_threads();
    // Tests running in parallel start some threads too; one thread per queued call is 200.
    assert!(after < before + 50, "200 queued calls took {} threads", after.saturating_sub(before));

    q.stopped.store(true, Ordering::SeqCst); // the viewer left
    drop(server); // the call in flight fails, and the worker drops the calls behind it
    let (mut n, deadline) = (0, std::time::Instant::now() + Duration::from_secs(10));
    while n < 200 && std::time::Instant::now() < deadline {
        if p.run_next(Duration::from_millis(100)) {
            n += 1;
        }
    }
    assert_eq!(n, 200, "jobs that never reported back");
}
