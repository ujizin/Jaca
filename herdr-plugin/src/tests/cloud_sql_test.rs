//! Port of cloud_sql_test.go.

#![allow(clippy::type_complexity)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::json;

use super::*;
use crate::*;

/// SqlQuery is one statement the viewer asked jacad to run, and where its result goes.
pub struct SqlQuery {
    pub sql: String,
    pub done: CloudSqlDone,
}

/// SqlQueries is the list test_sql_viewer records the viewer's queries in.
pub type SqlQueries = Rc<RefCell<Vec<SqlQuery>>>;

/// test_sql_viewer is test_cloud_viewer with captured data (so a query may run) and its queries
/// recorded instead of sent.
pub fn test_sql_viewer() -> (Rc<RefCell<CloudViewer>>, Rc<RefCell<Vec<CloudCall>>>, SqlQueries) {
    let (vr, calls) = test_cloud_viewer();
    let queries: SqlQueries = Rc::new(RefCell::new(Vec::new()));
    {
        let mut v = vr.borrow_mut();
        let rec = Rc::clone(&queries);
        v.query = Some(Rc::new(move |_: &mut CloudViewer, sql: &str, done: CloudSqlDone| {
            rec.borrow_mut().push(SqlQuery { sql: sql.to_string(), done });
        }));
        v.set_stream(CloudStreamState { has_data: true, has_more_older: true, ..Default::default() });
    }
    (vr, calls, queries)
}

/// id_rows is a result with an insert_id column holding these ids.
pub fn id_rows(ids: &[&str]) -> DbResultSet {
    let rows: Vec<Vec<Option<&str>>> = ids.iter().map(|id| vec![Some(*id)]).collect();
    DbResultSet { columns: vec!["insert_id".to_string()], rows: sql_rows(&rows) }
}

pub fn listed_messages(v: &CloudViewer) -> Vec<String> {
    v.listed().iter().map(|e| e.message.clone()).collect()
}

/// answer hands a result to the oldest query still waiting and forgets it. The query leaves the
/// list before done runs, since done may ask for another.
pub fn answer(
    v: &mut CloudViewer,
    queries: &RefCell<Vec<SqlQuery>>,
    result: DbResultSet,
    err: Option<AnyError>,
) {
    let q = {
        let mut waiting = queries.borrow_mut();
        assert!(!waiting.is_empty(), "no query is in flight");
        waiting.remove(0)
    };
    (q.done)(v, result, err);
}

/// box_words is a popup's text with its borders and line breaks taken out, so wrapped text
/// reads as it was written.
pub fn box_words(b: &[String]) -> String {
    let mut words: Vec<String> = Vec::new();
    for row in b {
        let plain = strip_sgr(row);
        let trimmed = plain.trim_matches(|c| "│╭╮╰╯├┤─".contains(c));
        words.extend(trimmed.split_whitespace().map(str::to_string));
    }
    words.join(" ")
}

pub fn menu_labels(m: Option<&PopupMenu<CloudAct>>) -> Vec<String> {
    match m {
        Some(m) => m.items.iter().map(|item| item.label.clone()).collect(),
        None => Vec::new(),
    }
}

fn strs(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn sql_text(v: &CloudViewer) -> String {
    v.sql.text.string()
}

fn first_sql(queries: &SqlQueries) -> String {
    queries.borrow().first().map(|q| q.sql.clone()).unwrap_or_default()
}

fn is_schema(v: &mut CloudViewer) -> bool {
    v.sheet.as_mut().is_some_and(|s| s.as_any_mut().downcast_mut::<CloudSqlSchema>().is_some())
}

// The switch turns SQL mode on and off, and the list follows: the feed in Logs mode, the
// query's rows in SQL mode, the feed again after it.
#[test]
fn cloud_sql_mode_switch() {
    let (vr, _, queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    feed_entries(&mut v, 1, 5);
    assert!(
        v.listed().len() == 5 && v.mode == CloudMode::CloudModeLogs,
        "Logs mode lists {} entries in mode {:?}",
        v.listed().len(),
        v.mode
    );
    v.handle_key(b"Q");
    assert!(
        v.mode == CloudMode::CloudModeSql && queries.borrow().len() == 1,
        "Q: mode {:?}, {} queries",
        v.mode,
        queries.borrow().len()
    );
    let generated = generated_cloud_sql(&v.cfg);
    assert!(
        first_sql(&queries) == generated && sql_text(&v) == generated,
        "the first run was of {:?}",
        first_sql(&queries)
    );
    assert!(v.sql.running, "a run the user started doesn't read Running…");
    answer(&mut v, &queries, id_rows(&["id-4", "id-2"]), None);
    assert_eq!(listed_messages(&v), strs(&["line 4", "line 2"]), "SQL mode lists");
    assert!(
        !v.sql.running && v.sql.err.is_empty() && v.sql.count == 2,
        "after the result: running {}, error {:?}, count {}",
        v.sql.running,
        v.sql.err,
        v.sql.count
    );
    // The status bar and the editor bar count the query's rows.
    let _size = set_term_size(30, 120);
    let frame = strip_sgr(&v.frame(30, 120).join("\n"));
    for want in ["SQL filter · 2 shown · re-runs live", "2 shown  5 total", CLOUD_SQL_HINT, "Run"] {
        assert!(frame.contains(want), "the frame has no {want:?}:\n{frame}");
    }
    // Entries that arrive are counted, and wait for the next run to be listed.
    feed_entries(&mut v, 6, 2);
    assert!(
        v.listed().len() == 2 && v.total == 7,
        "after a live batch: {} listed, {} total",
        v.listed().len(),
        v.total
    );
    // Older logs aren't asked for in SQL mode.
    let calls = Rc::new(Cell::new(0));
    let count = Rc::clone(&calls);
    v.call = Rc::new(move |_: &mut CloudViewer, _: &str, _: serde_json::Value| count.set(count.get() + 1));
    v.load_older();
    assert_eq!(calls.get(), 0, "SQL mode asked for older logs");

    v.handle_key(b"Q");
    assert!(
        v.mode == CloudMode::CloudModeLogs
            && v.sql.result.is_none()
            && v.sql.err.is_empty()
            && v.sql.timer.is_none(),
        "after leaving: mode {:?}, result {:?}, error {:?}",
        v.mode,
        v.sql.result,
        v.sql.err
    );
    assert_eq!(v.listed().len(), 7, "Logs mode lists entries after SQL mode, want the feed's 7");
    let frame = strip_sgr(&v.frame(30, 120).join("\n"));
    assert!(!frame.contains("SQL filter"), "the SQL bar is drawn in Logs mode");
    // A result that lands after the mode was left changes nothing.
    v.set_mode(CloudMode::CloudModeSql);
    v.set_mode(CloudMode::CloudModeLogs);
    answer(&mut v, &queries, id_rows(&["id-1"]), None);
    assert!(
        v.listed().len() == 7 && !v.sql.in_flight && v.sql.result.is_none(),
        "a late result: {} listed, in flight {}",
        v.listed().len(),
        v.sql.in_flight
    );
    // Leaving the pane stops the refresh.
    v.set_mode(CloudMode::CloudModeSql);
    let gen_ = v.sql.gen_;
    v.leave(false);
    assert!(v.sql.timer.is_none() && v.sql.gen_ != gen_, "leaving the pane left the refresh running");
}

// The editor holds the generated statement until the text is edited; from then on a mode
// switch keeps the user's text.
#[test]
fn cloud_sql_generated_until_edited() {
    let (vr, _, _queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    v.set_mode(CloudMode::CloudModeSql);
    let first = generated_cloud_sql(&v.cfg);
    assert!(sql_text(&v) == first && !v.sql.customized, "the editor holds {:?}", sql_text(&v));
    // A filter changed in Logs mode shows in the statement on the way back.
    v.set_mode(CloudMode::CloudModeLogs);
    v.cfg.query.min_severity = Some(500);
    v.set_mode(CloudMode::CloudModeSql);
    let second = generated_cloud_sql(&v.cfg);
    assert!(
        second != first && sql_text(&v) == second,
        "the statement didn't follow the filter: {:?}",
        sql_text(&v)
    );
    // Typing makes it the user's.
    v.handle_key(b"s");
    assert!(
        v.focus == CloudFocus::CloudSqlBar && v.sql.editing,
        "s: focus {:?}, editing {}",
        v.focus,
        v.sql.editing
    );
    v.handle_key(b"x");
    let edited = sql_text(&v);
    assert!(v.sql.customized && edited != second, "typing left the text generated: {edited:?}");
    v.set_mode(CloudMode::CloudModeLogs);
    v.cfg.query.min_severity = None;
    v.set_mode(CloudMode::CloudModeSql);
    assert_eq!(sql_text(&v), edited, "a mode switch replaced the edited text");
    // Undoing the edit makes it the generated statement again.
    (v.focus, v.sql.stop, v.sql.editing) = (CloudFocus::CloudSqlBar, SQL_STOP_EDITOR.to_string(), true);
    v.handle_key(&[0x1a]);
    assert!(
        !v.sql.customized && sql_text(&v) == second,
        "after undo: customized {}, {:?}",
        v.sql.customized,
        sql_text(&v)
    );
}

// A run is checked first, with the app's messages, and a result without an id column empties
// the list.
#[test]
fn cloud_sql_run_validation() {
    let (vr, _, queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    feed_entries(&mut v, 1, 3);
    v.set_stream(CloudStreamState::default());
    v.set_mode(CloudMode::CloudModeSql);
    assert!(
        v.sql.err == "No data captured yet — start the session first."
            && queries.borrow().is_empty()
            && !v.sql.running,
        "with no data: {:?}, {} queries",
        v.sql.err,
        queries.borrow().len()
    );
    v.set_stream(CloudStreamState { has_data: true, ..Default::default() });
    v.sql.text.set("DELETE FROM log_entry");
    v.handle_key(&[0x12]);
    assert!(
        v.sql.err == "Only read-only queries are allowed (SELECT / WITH / PRAGMA / EXPLAIN)."
            && queries.borrow().is_empty(),
        "a write: {:?}, {} queries",
        v.sql.err,
        queries.borrow().len()
    );
    // The error takes the hint's place.
    let _size = set_term_size(30, 100);
    let frame = strip_sgr(&v.frame(30, 100).join("\n"));
    assert!(
        frame.contains("Only read-only queries are allowed") && !frame.contains("to run"),
        "the error isn't in the hint's place:\n{frame}"
    );

    v.sql.text.set("SELECT insert_id FROM log_entry");
    v.handle_key(b"\x1b[13;9u");
    assert!(
        queries.borrow().len() == 1 && v.sql.err.is_empty() && v.sql.running,
        "⌘↩: {} queries, error {:?}, running {}",
        queries.borrow().len(),
        v.sql.err,
        v.sql.running
    );
    answer(&mut v, &queries, id_rows(&["id-2"]), None);
    assert_eq!(listed_messages(&v), strs(&["line 2"]), "listed");
    v.run_sql(false);
    answer(
        &mut v,
        &queries,
        DbResultSet { columns: strs(&["time", "text_payload"]), rows: sql_rows(&[[Some("t"), Some("x")]]) },
        None,
    );
    const MISSING: &str = "Your SQL must SELECT an `insert_id` (or `seq`) column so the matching logs can be shown — e.g. SELECT insert_id, … FROM log_entry …";
    assert!(
        v.sql.err == MISSING && v.listed().is_empty() && v.sql.count == 0 && v.sql.result.is_none(),
        "without an id column: {:?}, {} listed, count {}",
        v.sql.err,
        v.listed().len(),
        v.sql.count
    );
    // A failed query shows jacad's message.
    v.run_sql(false);
    answer(
        &mut v,
        &queries,
        DbResultSet::default(),
        Some(Box::new(RpcError { code: -32000, message: "no such column: nope".into() })),
    );
    assert!(
        v.sql.err == "no such column: nope" && !v.sql.running,
        "a failed query: {:?}, running {}",
        v.sql.err,
        v.sql.running
    );
}

// The list is the result's rows in its order: entries drawn as in Logs mode, dividers centred
// and dim, and the instant search over both.
#[test]
fn cloud_sql_result_mapping() {
    let (vr, _, queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    feed_entries(&mut v, 1, 6);
    v.set_mode(CloudMode::CloudModeSql);
    let result = DbResultSet {
        columns: strs(&["insert_id", "seq", "severity_name", "text_payload", "is_marker"]),
        rows: sql_rows(&[
            vec![Some("id-5"), Some("5"), Some("INFO"), Some("line 5"), Some("0")],
            vec![Some(""), Some("3"), Some("NOTICE"), Some("──  window  ──"), Some("1")],
            vec![Some("id-2"), Some("2"), Some("INFO"), Some("line 2"), Some("0")],
            vec![Some("id-5"), Some("5"), Some("INFO"), Some("line 5"), Some("0")], // an entry shows once
            vec![Some("gone"), None, Some("ERROR"), Some("count 12"), None],
            vec![None, Some("6"), Some("INFO"), Some("by seq"), Some("0")],
        ]),
    };
    answer(&mut v, &queries, result, None);
    assert_eq!(
        listed_messages(&v),
        strs(&["line 5", "──  window  ──", "line 2", "count 12", "line 6"]),
        "listed"
    );
    let list: Vec<CloudEntry> = v.listed().iter().map(|e| CloudEntry::clone(e)).collect();
    assert!(
        list[1].seq == u64::MAX
            && list[3].seq == u64::MAX - 1
            && v.sql_marker(list[1].seq)
            && !v.sql_marker(list[0].seq),
        "divider seqs {} and {}",
        list[1].seq,
        list[3].seq
    );

    let _size = set_term_size(30, 120);
    let frame = v.frame(30, 120);
    let start = (v.list_top - 1) as usize;
    let rows: Vec<String> = frame[start..start + v.row_seq.len()].to_vec();
    assert_eq!(rows.len(), 5, "list rows");
    // An entry row is the Logs mode row.
    let want = render_cloud_row(&list[0], "line 5", 0, false, 120);
    assert_eq!(rows[0], want, "entry row");
    let divider = strip_sgr(&rows[1]);
    let lead = divider.len() - divider.trim_start_matches(' ').len();
    let trail = divider.len() - divider.trim_end_matches(' ').len();
    assert!(
        divider.trim() == "──  window  ──"
            && lead >= 40
            && lead.abs_diff(trail) <= 1
            && rows[1].trim_start_matches(' ').starts_with(SGR_DIM),
        "divider row {:?}",
        rows[1]
    );
    assert!(
        !divider.contains(':') && !strip_sgr(&rows[3]).contains(" E "),
        "a divider has a time or a badge: {divider:?} / {:?}",
        strip_sgr(&rows[3])
    );

    // A divider is neither selected nor opened; an entry is, by its place in the result.
    let click = |v: &mut CloudViewer, row: i64| {
        let y = v.list_top + row;
        v.mouse(MouseEvent { button: 0, x: 60, y, press: true });
    };
    click(&mut v, 1);
    assert!(!v.sel.on && !v.detail_on, "a click on a divider: selected {}, detail {}", v.sel.on, v.detail_on);
    click(&mut v, 2);
    assert!(
        v.detail_on && v.detail.message == "line 2" && v.selected(list[2].seq) && !v.selected(list[0].seq),
        "a click on an entry: detail {} {:?}",
        v.detail_on,
        v.detail.message
    );
    // Stepping in the detail panel passes over the dividers.
    v.handle_key(b"]");
    assert_eq!(v.detail.message, "line 6", "] went to");
    v.handle_key(b"[");
    v.handle_key(b"[");
    assert_eq!(v.detail.message, "line 5", "[ [ went to");
    // A selection runs over positions of the result, without the dividers.
    v.close_detail();
    v.select_entries(Selection { on: true, anchor: list[0].seq, cursor: list[4].seq, ..Default::default() });
    let selected: Vec<String> = v.selected_entries().into_iter().map(|e| e.message).collect();
    assert!(
        selected == strs(&["line 5", "line 2", "line 6"]) && !v.selected(list[1].seq),
        "selected {selected:?}"
    );
    v.select_entries(Selection { on: true, all: true, ..Default::default() });
    assert_eq!(v.selected_entries().len(), 3, "Select All took rows, want the 3 entries");
    v.clear_selection();

    // The search narrows entries and dividers alike.
    v.search.set("window");
    v.refilter();
    assert_eq!(listed_messages(&v), strs(&["──  window  ──"]), "searching window lists");
    v.search.set("line 2");
    v.refilter();
    assert!(
        listed_messages(&v) == strs(&["line 2"]) && v.sql.count == 1,
        "searching line 2 lists {:?}",
        listed_messages(&v)
    );
}

// Only one query is in flight: runs asked for meanwhile happen once, after it, with the text
// as it is then.
#[test]
fn cloud_sql_coalesces_runs() {
    let (vr, _, queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    feed_entries(&mut v, 1, 3);
    v.set_mode(CloudMode::CloudModeSql);
    v.sql.err = "stale".into();
    v.run_sql(false);
    let gen_ = v.sql.gen_;
    v.sql_tick(gen_);
    v.sql.text.set("SELECT insert_id FROM log_entry LIMIT 1");
    v.run_sql(false);
    assert!(
        queries.borrow().len() == 1 && v.sql.rerun && v.sql.running && v.sql.err.is_empty(),
        "while one runs: {} queries, rerun {}, running {}, error {:?}",
        queries.borrow().len(),
        v.sql.rerun,
        v.sql.running,
        v.sql.err
    );
    answer(&mut v, &queries, id_rows(&["id-1"]), None);
    assert!(
        queries.borrow().len() == 1 && first_sql(&queries) == "SELECT insert_id FROM log_entry LIMIT 1",
        "after the first landed: {} queries",
        queries.borrow().len()
    );
    // The run that follows is quiet, so Run doesn't stay on Running….
    assert!(
        !v.sql.running && v.sql.in_flight && !v.sql.rerun,
        "the follow-up run: running {}, in flight {}, rerun {}",
        v.sql.running,
        v.sql.in_flight,
        v.sql.rerun
    );
    answer(&mut v, &queries, id_rows(&["id-3"]), None);
    assert!(
        queries.borrow().is_empty() && !v.sql.in_flight,
        "after both landed: {} queries, in flight {}",
        queries.borrow().len(),
        v.sql.in_flight
    );
    assert_eq!(listed_messages(&v), strs(&["line 3"]), "listed");
}

// The live refresh is quiet: no Running…, no message for a statement that can't run, and an
// error shown stays until a run lands. A refresh that fails keeps the rows, as in the app.
#[test]
fn cloud_sql_live_refresh() {
    let (vr, _, queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    feed_entries(&mut v, 1, 3);
    v.set_mode(CloudMode::CloudModeSql);
    answer(&mut v, &queries, id_rows(&["id-1", "id-2"]), None);

    let gen_ = v.sql.gen_;
    v.sql_tick(gen_);
    assert!(
        queries.borrow().len() == 1 && !v.sql.running,
        "a tick: {} queries, running {}",
        queries.borrow().len(),
        v.sql.running
    );
    assert!(v.sql.timer.is_some(), "a tick didn't schedule the next");
    feed_entries(&mut v, 4, 1);
    answer(&mut v, &queries, id_rows(&["id-4", "id-1"]), None);
    assert_eq!(listed_messages(&v), strs(&["line 4", "line 1"]), "after a refresh");

    // A refresh that fails: the rows stay, and the failure is shown (the app sets it too).
    let gen_ = v.sql.gen_;
    v.sql_tick(gen_);
    answer(&mut v, &queries, DbResultSet::default(), Some("database is locked".into()));
    assert!(
        listed_messages(&v) == strs(&["line 4", "line 1"]) && v.sql.err == "database is locked",
        "after a failed refresh: {:?}, error {:?}",
        listed_messages(&v),
        v.sql.err
    );

    // A statement that can't run is reported on Run, and a refresh then neither runs it nor
    // clears or replaces what Run reported.
    v.sql.text.set("DROP TABLE log_entry");
    v.run_sql(false);
    let shown = v.sql.err.clone();
    let gen_ = v.sql.gen_;
    v.sql_tick(gen_);
    assert!(
        queries.borrow().is_empty() && v.sql.err == shown && !shown.is_empty(),
        "a refresh of a write: {} queries, error {:?}",
        queries.borrow().len(),
        v.sql.err
    );
    v.set_stream(CloudStreamState::default());
    let gen_ = v.sql.gen_;
    v.sql_tick(gen_);
    assert!(
        v.sql.err == shown && queries.borrow().is_empty(),
        "a refresh with no data: error {:?}",
        v.sql.err
    );
    assert_eq!(v.listed().len(), 2, "the rows went with the error");

    // A tick of a refresh that was stopped does nothing.
    v.set_stream(CloudStreamState { has_data: true, ..Default::default() });
    v.sql.text.set("SELECT insert_id FROM log_entry");
    let stale = v.sql.gen_;
    v.stop_sql_refresh();
    v.sql_tick(stale);
    v.set_mode(CloudMode::CloudModeLogs);
    let gen_ = v.sql.gen_;
    v.sql_tick(gen_);
    assert!(queries.borrow().is_empty(), "a stopped refresh ran {} queries", queries.borrow().len());
}

// The Templates menu lists the saved templates and the starters; choosing one sets the text
// and runs. Save… sends the text under a name.
#[test]
fn cloud_sql_templates() {
    let (vr, calls, queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    v.set_mode(CloudMode::CloudModeSql);
    answer(&mut v, &queries, id_rows(&[]), None);
    let mut state = test_cloud_state();
    state.sql_templates = vec![CloudSqlTemplate {
        id: new_uuid(),
        name: "Slow requests".into(),
        sql: "SELECT insert_id FROM log_entry WHERE 1".into(),
    }];
    v.set_cloud_state(state);

    (v.focus, v.sql.stop) = (CloudFocus::CloudSqlBar, SQL_STOP_TEMPLATES.to_string());
    v.handle_key(b"\r");
    let want = strs(&[
        "Saved",
        "Slow requests",
        "Starters",
        "Recent 1000",
        "Errors only",
        "One log per unique label",
        "Flow window (START…END)",
        "",
        "From current filter",
    ]);
    assert_eq!(menu_labels(v.menu.as_ref()), want, "templates menu");
    assert_eq!(v.menu.as_ref().map(|m| m.selected), Some(1), "the menu opens on item");
    v.run_menu_item(0); // a heading does nothing
    assert!(v.menu.is_some(), "a heading closed the menu");
    v.handle_key(b"\r");
    assert!(
        sql_text(&v) == "SELECT insert_id FROM log_entry WHERE 1"
            && v.sql.customized
            && queries.borrow().len() == 1
            && first_sql(&queries) == sql_text(&v),
        "a saved template: text {:?}, {} queries",
        sql_text(&v),
        queries.borrow().len()
    );
    answer(&mut v, &queries, id_rows(&[]), None);

    v.open_sql_templates_menu(1, 1);
    v.run_menu_item(4);
    assert!(
        sql_text(&v) == CLOUD_SQL_ERRORS_ONLY && queries.borrow().len() == 1 && v.sql.running,
        "a starter: text {:?}, {} queries",
        sql_text(&v),
        queries.borrow().len()
    );
    answer(&mut v, &queries, id_rows(&[]), None);

    v.open_sql_templates_menu(1, 1);
    v.run_menu_item(8);
    assert!(
        sql_text(&v) == generated_cloud_sql(&v.cfg) && !v.sql.customized && queries.borrow().len() == 1,
        "From current filter: text {:?}, customized {}, {} queries",
        sql_text(&v),
        v.sql.customized,
        queries.borrow().len()
    );

    // With nothing saved the menu starts at the starters.
    v.sql_templates = Vec::new();
    v.open_sql_templates_menu(1, 1);
    let got = menu_labels(v.menu.as_ref());
    assert!(
        got.first().map(String::as_str) == Some("Starters")
            && got.len() == 7
            && v.menu.as_ref().map(|m| m.selected) == Some(1),
        "templates menu with nothing saved {got:?}"
    );
    v.menu = None;

    // Save…
    v.sql.stop = SQL_STOP_SAVE.to_string();
    v.handle_key(b" ");
    let ok = sheet_as::<CloudForm>(&mut v).is_some_and(|form| {
        form.title == "Save SQL template"
            && form.labels == strs(&["Template name"])
            && form.buttons == strs(&["Save", "Cancel"])
    });
    assert!(ok, "Save… opened another sheet");
    for c in "Mine".chars() {
        v.handle_key(c.to_string().as_bytes());
    }
    v.handle_key(b"\r");
    let c = calls.borrow();
    assert!(
        v.sheet.is_none()
            && c.len() == 1
            && c[0].method == "cloud.saveSqlTemplate"
            && c[0].params == json!({"name": "Mine", "sql": sql_text(&v)}),
        "Save sent {c:?}"
    );
}

// The Labels menu and the Schema popup insert at the editor's cursor.
#[test]
fn cloud_sql_inserts_at_cursor() {
    let (vr, _, queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    v.set_mode(CloudMode::CloudModeSql);
    answer(&mut v, &queries, id_rows(&[]), None);
    v.sql.text.set("SELECT insert_id FROM log_entry WHERE ;");
    (v.sql.text.row, v.sql.text.col) = (0, "SELECT insert_id FROM log_entry WHERE ".len() as i64);
    v.note_sql_text();

    (v.focus, v.sql.stop) = (CloudFocus::CloudSqlBar, SQL_STOP_LABELS.to_string());
    v.handle_key(b"\r");
    assert_eq!(
        menu_labels(v.menu.as_ref()),
        strs(&["Insert a label filter", "user_id", "tag", "region"]),
        "labels menu"
    );
    v.handle_key(b"\x1b[B");
    v.handle_key(b"\r");
    assert_eq!(
        sql_text(&v),
        "SELECT insert_id FROM log_entry WHERE json_extract(labels_json, '$.tag') = '';",
        "after a label"
    );
    assert!(
        v.focus == CloudFocus::CloudSqlBar && v.sql.editing && v.sql.stop == SQL_STOP_EDITOR,
        "after a label the keys are with focus {:?}, stop {:?}",
        v.focus,
        v.sql.stop
    );
    // One undo takes the snippet out again.
    v.handle_key(&[0x1a]);
    assert_eq!(sql_text(&v), "SELECT insert_id FROM log_entry WHERE ;", "after undo");

    // The schema popup: Esc from the text, Shift-Tab back to Schema, Enter.
    v.handle_key(&[0x1b]);
    assert!(
        v.focus == CloudFocus::CloudSqlBar && !v.sql.editing,
        "Esc in the editor: focus {:?}, editing {}",
        v.focus,
        v.sql.editing
    );
    let mut guard = 0;
    while v.sql.stop != SQL_STOP_SCHEMA && guard < 20 {
        v.handle_key(b"\x1b[Z");
        guard += 1;
    }
    v.handle_key(b"\r");
    assert!(is_schema(&mut v), "Schema opened another sheet");
    let _size = set_term_size(40, 120);
    let (b, _, _) = v.popup(40, 120);
    assert!(
        strip_sgr(&b.join("\n")).contains("TABLE  log_entry  —  click a column to insert it"),
        "the schema popup's heading: {:?}",
        b.get(1).map(|r| strip_sgr(r))
    );
    let text = box_words(&b);
    for want in [
        "insert_id TEXT Cloud Logging insertId (unique) — KEEP in SELECT so matching rows show in the list",
        "seq INTEGER Monotonic id — handy for ORDER BY (insert_id is the stable key to KEEP)",
        "ts REAL Unix epoch seconds — datetime(ts,'unixepoch','localtime')",
        "severity INTEGER 100=DEBUG 200=INFO 400=WARNING 500=ERROR 600=CRITICAL",
        "severity_name TEXT ERROR / WARNING / INFO / …",
        "labels_json TEXT Entry labels as JSON — json_extract(labels_json,'$.key')",
        "resource_labels_json TEXT Resource labels JSON — json_extract(resource_labels_json,'$.key')",
        "raw TEXT Full entry JSON",
    ] {
        assert!(text.contains(want), "the schema popup has no {want:?} in {text:?}");
    }
    assert_eq!(CLOUD_SQL_COLUMNS.len(), 16, "columns");
    for _ in 0..5 {
        v.handle_key(b"\x1b[B");
    }
    v.handle_key(b"\r");
    assert!(
        v.sheet.is_none() && sql_text(&v) == "SELECT insert_id FROM log_entry WHERE text_payload;",
        "after a column: {:?}, sheet open {}",
        sql_text(&v),
        v.sheet.is_some()
    );
    // A click on a column inserts it too.
    v.sheet = Some(Box::new(CloudSqlSchema::default()));
    let (_, top, left) = v.popup(40, 120);
    v.mouse(MouseEvent { button: 0, x: left + 4, y: top + 4, press: true });
    assert!(
        v.sheet.is_none() && sql_text(&v) == "SELECT insert_id FROM log_entry WHERE text_payloadinsert_id;",
        "after a click on the first column: {:?}",
        sql_text(&v)
    );
    // A second Esc gives the keys back to the list.
    v.handle_key(&[0x1b]);
    v.handle_key(&[0x1b]);
    assert!(
        v.focus == CloudFocus::CloudList && v.mode == CloudMode::CloudModeSql,
        "Esc Esc: focus {:?}, mode {:?}",
        v.focus,
        v.mode
    );

    // Without label keys the menu says so.
    v.project.label_keys_by_log_name = Default::default();
    v.open_sql_labels_menu(1, 1);
    assert_eq!(
        menu_labels(v.menu.as_ref()),
        strs(&["No labels detected yet — run a session once"]),
        "labels menu without keys"
    );
    v.handle_key(b"\r");
    v.menu = None;
    assert_eq!(
        cloud_sql_label_filter("user_id"),
        "json_extract(labels_json, '$.user_id') = ''",
        "label filter"
    );
}

/// click_sql clicks the SQL bar's head row where label is drawn.
fn click_sql(v: &mut CloudViewer, label: &str) {
    let frame = v.frame(40, 160);
    let row = strip_sgr(frame.get((v.sql.top - 1).max(0) as usize).map_or("", String::as_str));
    let Some(i) = row.find(label) else {
        panic!("no {label:?} to click in {row:?}");
    };
    let y = v.sql.top;
    v.mouse(MouseEvent { button: 0, x: cell_width(&row[..i]) + 1, y, press: true });
}

// The bar's keys and clicks: Tab walks the controls, Run reads Running… while the user's run
// is in flight, and a click in the editor puts the cursor there.
#[test]
fn cloud_sql_bar_keys_and_clicks() {
    let (vr, _, queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    v.set_mode(CloudMode::CloudModeSql);
    let _size = set_term_size(40, 160);
    let frame = v.frame(40, 160);
    assert!(
        strip_sgr(&frame.join("\n")).contains("Running…"),
        "Run doesn't read Running… while the run is in flight"
    );
    answer(&mut v, &queries, id_rows(&[]), None);
    let frame = v.frame(40, 160);
    let head = strip_sgr(&frame[(v.sql.top - 1) as usize]);
    let mut at = 0;
    for label in ["SQL filter · 0 shown · re-runs live", "Labels", "Schema", "Templates", "Save…", "Run"]
    {
        let Some(i) = head[at..].find(label) else {
            panic!("no {label:?} after column {at} in {head:?}");
        };
        at += i + label.len();
    }
    assert!(!head.contains("Ask Claude"), "the bar offers Ask Claude");

    click_sql(&mut v, "Run");
    assert!(
        queries.borrow().len() == 1 && v.focus == CloudFocus::CloudSqlBar && v.sql.stop == SQL_STOP_RUN,
        "a click on Run: {} queries, stop {:?}",
        queries.borrow().len(),
        v.sql.stop
    );
    answer(&mut v, &queries, id_rows(&[]), None);
    click_sql(&mut v, "Schema");
    assert!(is_schema(&mut v), "a click on Schema opened another sheet");
    v.handle_key(&[0x1b]);
    click_sql(&mut v, "Templates");
    let top = v.sql.top;
    assert!(v.menu.as_ref().is_some_and(|m| m.y == top + 1), "a click on Templates opened no menu under it");
    v.handle_key(&[0x1b]);

    // Tab walks every stop and comes back; on the editor it moves on until Enter edits.
    (v.sql.stop, v.sql.editing) = (SQL_STOP_LABELS.to_string(), false);
    let mut seen = Vec::new();
    for _ in SQL_STOPS.iter() {
        seen.push(v.sql.stop.clone());
        v.handle_key(b"\t");
    }
    assert!(seen == strs(&SQL_STOPS) && v.sql.stop == SQL_STOP_LABELS, "Tab went over {seen:?}");
    v.handle_key(b"\x1b[Z");
    v.handle_key(b"\r");
    assert!(
        v.sql.stop == SQL_STOP_EDITOR && v.sql.editing,
        "Shift-Tab Enter: stop {:?}, editing {}",
        v.sql.stop,
        v.sql.editing
    );
    // In the text Tab indents, and Ctrl+R runs without leaving it.
    v.sql.text.set("x");
    v.handle_key(b"\t");
    assert!(sql_text(&v) == "  x" && v.sql.stop == SQL_STOP_EDITOR, "Tab in the text: {:?}", sql_text(&v));
    v.sql.text.set("SELECT seq FROM log_entry\nLIMIT 3");
    v.handle_key(&[0x12]);
    assert!(
        queries.borrow().len() == 1
            && first_sql(&queries) == "SELECT seq FROM log_entry\nLIMIT 3"
            && v.sql.editing,
        "Ctrl+R in the text: {} queries",
        queries.borrow().len()
    );
    answer(&mut v, &queries, id_rows(&[]), None);
    // A click on the second line of the text.
    v.focus = CloudFocus::CloudList;
    v.frame(40, 160);
    let y = v.sql.top + v.sql.edit_first + 1;
    v.mouse(MouseEvent { button: 0, x: 5, y, press: true });
    assert!(
        v.focus == CloudFocus::CloudSqlBar && v.sql.editing && v.sql.text.row == 1 && v.sql.text.col == 3,
        "a click in the text: focus {:?}, cursor {}:{}",
        v.focus,
        v.sql.text.row,
        v.sql.text.col
    );
    // Ctrl+R runs from the list as well, and not in Logs mode.
    v.focus = CloudFocus::CloudList;
    v.handle_key(&[0x12]);
    assert_eq!(queries.borrow().len(), 1, "Ctrl+R on the list ran queries");
    answer(&mut v, &queries, id_rows(&[]), None);
    v.set_mode(CloudMode::CloudModeLogs);
    v.handle_key(&[0x12]);
    assert!(queries.borrow().is_empty(), "Ctrl+R ran a query in Logs mode");
    // The builder bar and the SQL bar show together, the SQL bar under it.
    v.set_mode(CloudMode::CloudModeSql);
    v.show_bar = true;
    v.frame(40, 160);
    assert!(
        v.bar_top != 0 && v.sql.top > v.bar_top && v.list_top == v.sql.top + v.sql.height,
        "builder bar at {}, SQL bar at {}+{}, list at {}",
        v.bar_top,
        v.sql.top,
        v.sql.height,
        v.list_top
    );
    assert_eq!(v.sql.edit_rows, CLOUD_SQL_EDITOR_ROWS, "the editor rows in a tall pane");
    v.frame(16, 160);
    assert!(
        v.sql.top != 0 && v.sql.edit_rows >= 1 && v.sql.edit_rows < CLOUD_SQL_EDITOR_ROWS,
        "in a short pane the SQL bar is at {} with {} editor rows",
        v.sql.top,
        v.sql.edit_rows
    );
}

/// check_sql_frame checks that every row of the frame, the SQL bar and the popup fits the pane.
fn check_sql_frame(v: &mut CloudViewer, name: &str) {
    for size in CLOUD_SESSION_SIZES {
        let (rows, cols) = (size[0], size[1]);
        let _size = set_term_size(rows, cols);
        let frame = v.frame(rows, cols);
        assert!(frame.len() as i64 <= rows, "{name} at {rows}x{cols}: {} rows", frame.len());
        for (i, row) in frame.iter().enumerate() {
            let got = plain_width(row);
            assert!(got <= cols, "{name} at {rows}x{cols}: row {i} is {got} cells: {:?}", strip_sgr(row));
        }
        if v.sql.top > 0 {
            let mut i = v.sql.top - 1;
            while i < v.sql.top - 1 + v.sql.height && i < frame.len() as i64 {
                let got = plain_width(&frame[i as usize]);
                assert_eq!(
                    got,
                    cols,
                    "{name} at {rows}x{cols}: SQL bar row {i}: {:?}",
                    strip_sgr(&frame[i as usize])
                );
                i += 1;
            }
            assert!(
                v.list_top == v.sql.top + v.sql.height && v.sql.edit_rows >= 1,
                "{name} at {rows}x{cols}: bar {}+{}, list at {}, {} editor rows",
                v.sql.top,
                v.sql.height,
                v.list_top,
                v.sql.edit_rows
            );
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
                "{name} at {rows}x{cols}: popup row {i} is {got} cells at column {left}, the border {}: {:?}",
                plain_width(&b[0]),
                strip_sgr(row)
            );
        }
    }
}

// Every row of the SQL bar, the schema popup and the label examples sheet fits the pane.
#[test]
fn cloud_sql_frame_fits() {
    let _home = EnvGuard::set("HOME", &test_temp_dir().to_string_lossy());
    let (vr, _, queries) = test_sql_viewer();
    let mut v = vr.borrow_mut();
    let long = "0123456789 ".repeat(40);
    feed_entries(&mut v, 1, 40);
    v.set_mode(CloudMode::CloudModeSql);
    let marker = format!("── {long} 日本語 ──\nsecond line");
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    for i in 1..=40 {
        rows.push(vec![Some(format!("id-{i}")), Some("INFO".into()), Some("x".into()), Some("0".into())]);
        if i % 7 == 0 {
            rows.push(vec![
                Some(String::new()),
                Some("NOTICE".into()),
                Some(marker.clone()),
                Some("1".into()),
            ]);
        }
    }
    let result = DbResultSet {
        columns: strs(&["insert_id", "severity_name", "text_payload", "is_marker"]),
        rows: sql_rows(&rows),
    };
    answer(&mut v, &queries, result, None);

    check_sql_frame(&mut v, "result with dividers");
    v.scroll(15);
    check_sql_frame(&mut v, "scrolled");
    v.sql.text.set(&format!("{long}\n").repeat(12));
    for stop in SQL_STOPS {
        (v.focus, v.sql.stop, v.sql.editing) =
            (CloudFocus::CloudSqlBar, stop.to_string(), stop == SQL_STOP_EDITOR);
        check_sql_frame(&mut v, &format!("bar on {stop}"));
    }
    v.sql.running = true;
    v.sql.err = format!("near \"FROM\": syntax error {long}");
    check_sql_frame(&mut v, "error");
    v.sql.err = SQL_MISSING_ID_COLUMN.to_string();
    (v.show_bar, v.show_query) = (true, true);
    check_sql_frame(&mut v, "with the builder bar");
    v.select_entries(Selection { on: true, anchor: 4, cursor: 4, ..Default::default() });
    v.open_detail(4);
    check_sql_frame(&mut v, "with the detail panel");
    v.close_detail();
    v.show_bar = false;
    v.focus = CloudFocus::CloudList;

    // The bar alone, at any width and budget.
    for w in (1..=170).step_by(3) {
        for budget in [0, 2, 3, 4, 5, 9, 40] {
            let lines = v.sql_bar_lines(w, budget, 5);
            assert!(
                lines.len() as i64 <= budget && (budget < 3 || lines.len() >= 3),
                "the bar is {} rows in a budget of {budget} at {w} cells",
                lines.len()
            );
            for (i, row) in lines.iter().enumerate() {
                assert_eq!(plain_width(row), w, "bar row {i} in a {w}-cell pane: {:?}", strip_sgr(row));
            }
            for h in &v.sql.hits {
                assert!(
                    h.row >= 0 && h.row < v.sql.edit_first,
                    "a control's span is on row {} of a bar whose text starts at {}",
                    h.row,
                    v.sql.edit_first
                );
            }
        }
        for (i, row) in v.list_column(w, 12).iter().enumerate() {
            assert_eq!(plain_width(row), w, "list row {i} in a {w}-cell column");
        }
    }
    // A bar cut short keeps the focused control's row.
    (v.focus, v.sql.stop, v.sql.editing) = (CloudFocus::CloudSqlBar, SQL_STOP_RUN.to_string(), false);
    let lines = v.sql_bar_lines(40, 3, 5);
    let text = strip_sgr(&lines.join("\n"));
    assert!(text.contains("Running…"), "a bar cut to 3 rows lost the focused control:\n{text}");
    v.focus = CloudFocus::CloudList;

    // The popups.
    v.sql_templates =
        vec![CloudSqlTemplate { name: long.clone(), sql: "SELECT 1".into(), ..Default::default() }];
    let (x, y) = v.anchor("sqlTemplates");
    v.open_sql_templates_menu(x, y);
    check_sql_frame(&mut v, "templates menu");
    let keys: Vec<String> =
        format!("{long} {}", "key ".repeat(30)).split_whitespace().map(str::to_string).collect();
    v.project.label_keys_by_log_name.insert(TEST_LOG_NAME.to_string(), keys);
    v.open_sql_labels_menu(900, 900);
    check_sql_frame(&mut v, "labels menu");
    v.menu = None;
    v.open_save_sql_template();
    if let Some(form) = sheet_as::<CloudForm>(&mut v) {
        form.fields[0].set(&long);
    }
    check_sql_frame(&mut v, "save template");
    v.sheet = Some(Box::new(CloudSqlSchema::default()));
    for i in 0..CLOUD_SQL_COLUMNS.len() {
        if let Some(schema) = sheet_as::<CloudSqlSchema>(&mut v) {
            schema.selected = i as i64;
        }
        check_sql_frame(&mut v, &format!("schema on column {i}"));
    }
    if let Some(schema) = sheet_as::<CloudSqlSchema>(&mut v) {
        schema.selected = 0;
    }
    check_sql_frame(&mut v, "schema back at the top");

    v.sheet = None;
    v.help = true;
    check_sql_frame(&mut v, "help");
}
