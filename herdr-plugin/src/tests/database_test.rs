//! Port of database_test.go.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use super::*;
use crate::*;

/// DbCall is one call the viewer made to jacad.
#[derive(Clone, Debug)]
struct DbCall {
    method: String,
    params: Value,
    timeout: Duration,
}

/// DbFakeState stands in for jacad: it records each call and answers with the JSON its method
/// has here, or with the error. It sits behind a mutex because the viewer's call seam is Send.
struct DbFakeState {
    made: Vec<DbCall>,
    results: HashMap<String, String>,
    errs: HashMap<String, String>,
    /// database.rows, when set
    rows: Option<fn(&str, i64, i64) -> String>,
    /// jacad holds the session
    session: bool,
    /// listings and pulls in flight,
    chained: i64,
    /// and whether two ever were at once
    overlap: bool,
}

/// DbTimer is what the viewer asked to run later.
type DbTimer = (Duration, Box<dyn FnOnce(&mut DbViewer)>);

/// DbQueue holds the replies that wait to be run in any order.
type DbQueue = Rc<RefCell<Vec<Then<DbViewer>>>>;

/// DbFake is Go's dbFake: the fake jacad and the timers the viewer asked for.
struct DbFake {
    state: Arc<Mutex<DbFakeState>>,
    timers: Rc<RefCell<Vec<DbTimer>>>,
}

impl DbFake {
    fn st(&self) -> std::sync::MutexGuard<'_, DbFakeState> {
        lock(&self.state)
    }

    /// fire runs the oldest timer.
    fn fire(&self, v: &mut DbViewer) {
        let timer = {
            let mut timers = self.timers.borrow_mut();
            assert!(!timers.is_empty(), "no timer is waiting");
            timers.remove(0)
        };
        (timer.1)(v);
    }

    fn timers_len(&self) -> usize {
        self.timers.borrow().len()
    }

    /// methods is the calls made since the last time it was asked, by name.
    fn methods(&self) -> Vec<String> {
        let mut st = self.st();
        let out = st.made.iter().map(|c| c.method.clone()).collect();
        st.made.clear();
        out
    }

    fn made(&self) -> Vec<DbCall> {
        self.st().made.clone()
    }

    fn clear(&self) {
        self.st().made.clear();
    }

    fn last(&self, method: &str) -> DbCall {
        let st = self.st();
        match st.made.iter().rev().find(|c| c.method == method) {
            Some(c) => c.clone(),
            None => panic!("no {method} call among {}", st.made.len()),
        }
    }

    fn set_err(&self, method: &str, msg: &str) {
        self.st().errs.insert(method.to_string(), msg.to_string());
    }

    fn del_err(&self, method: &str) {
        self.st().errs.remove(method);
    }

    fn set_result(&self, method: &str, result: &str) {
        self.st().results.insert(method.to_string(), result.to_string());
    }
}

/// db_fake_call is Go's dbFake.call.
fn db_fake_call(
    f: &Arc<Mutex<DbFakeState>>,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Res<Option<Box<serde_json::value::RawValue>>> {
    let mut st = lock(f);
    st.made.push(DbCall { method: method.to_string(), params: params.clone(), timeout });
    if let Some(msg) = st.errs.get(method) {
        return Err(msg.clone().into());
    }
    let mut result = st.results.get(method).cloned();
    if method == "database.rows"
        && let Some(rows) = st.rows
    {
        let table = match &params["table"] {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        result = Some(rows(&table, params["limit"].as_i64().unwrap(), params["offset"].as_i64().unwrap()));
    } else if method == "database.open" {
        result = Some(format!(
            r#"{{"id":{},"existed":{}}}"#,
            go_quote(params["id"].as_str().unwrap_or_default()),
            st.session
        ));
        st.session = true;
    } else if method == "database.close" {
        st.session = false;
    }
    match result {
        None => Err("no reply".into()),
        Some(result) => Ok(Some(raw_json(&result))),
    }
}

/// db_page is a page of the users table: 250 rows in all.
fn db_page(table: &str, limit: i64, offset: i64) -> String {
    let mut rs = DbResultSet {
        columns: vec!["id".into(), "name".into(), "payload".into(), "deleted_at".into()],
        rows: Vec::new(),
    };
    let mut i = offset;
    while i < offset + limit && i < 250 {
        let (id, name, payload) =
            (format!("{}", i + 1), format!("{table} {}", i + 1), r#"{"b":1,"a":[true,null]}"#.to_string());
        rs.rows.push(vec![Some(id), Some(name), Some(payload), None]);
        i += 1;
    }
    serde_json::to_string(&rs).unwrap()
}

/// test_db_viewer is a viewer on a pane that has quit, whose calls go to a fake jacad. With queue
/// None each call's reply is handled at once; else the replies wait there to be run in any order.
fn test_db_viewer(queue: Option<DbQueue>) -> (DbViewer, DbFake) {
    let device = Device {
        id: "emulator-5554".into(),
        platform: "android".into(),
        model: "Pixel 8".into(),
        state: "connected".into(),
    };
    let rc = make_db_viewer(&Pane::quit_pane(), device, None);
    let mut v = match Rc::try_unwrap(rc) {
        Ok(cell) => cell.into_inner(),
        Err(_) => panic!("the viewer is shared"),
    };
    let results: HashMap<String, String> = [
        ("database.close", "true"),
        ("devices.apps", r#"[{"id":"com.android.settings","isUserApp":false},{"id":"com.example.shop","name":"Shop","isUserApp":true}]"#),
        ("database.databases", r#"[{"name":"app.db","path":"databases/app.db"},{"name":"cache.db","path":"databases/cache.db"}]"#),
        ("database.pull", r#"[{"name":"users","rowCount":250},{"name":"odd\"name","rowCount":3}]"#),
        ("database.query", r#"{"columns":["n"],"rows":[["1"]]}"#),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let fake = DbFake {
        state: Arc::new(Mutex::new(DbFakeState {
            made: Vec::new(),
            results,
            errs: HashMap::new(),
            rows: Some(db_page),
            session: false,
            chained: 0,
            overlap: false,
        })),
        timers: Rc::new(RefCell::new(Vec::new())),
    };
    let state = Arc::clone(&fake.state);
    v.calls.call = Arc::new(move |method: &str, params: Value, timeout: Duration| {
        db_fake_call(&state, method, params, timeout)
    });
    let timers = Rc::clone(&fake.timers);
    v.calls.after =
        Rc::new(move |d: Duration, f: Box<dyn FnOnce(&mut DbViewer)>| timers.borrow_mut().push((d, f)));
    let state = Arc::clone(&fake.state);
    v.calls.spawn = Rc::new(move |o: &mut DbViewer, work: Work<DbViewer>| {
        let before = lock(&state).made.len();
        let mut done = work();
        // A listing or a pull is in flight from its call until its reply is handled.
        {
            let mut st = lock(&state);
            if st.made.len() > before {
                let m = st.made[before].method.clone();
                if m == "database.databases" || m == "database.pull" {
                    st.chained += 1;
                    st.overlap = st.overlap || st.chained > 1;
                    let reply = done;
                    let state = Arc::clone(&state);
                    done = Box::new(move |v: &mut DbViewer| {
                        lock(&state).chained -= 1;
                        reply(v);
                    });
                }
            }
        }
        match &queue {
            None => done(o),
            Some(queue) => queue.borrow_mut().push(done),
        }
    });
    (v, fake)
}

/// db_take is the reply waiting at i (Go's queue[i]), leaving a no-op in its place.
fn db_take(queue: &DbQueue, i: usize) -> Then<DbViewer> {
    let mut q = queue.borrow_mut();
    assert!(i < q.len(), "no reply {i} is waiting");
    std::mem::replace(&mut q[i], Box::new(|_: &mut DbViewer| {}))
}

/// db_next runs the oldest reply that waits.
fn db_next(queue: &DbQueue, v: &mut DbViewer) {
    let done = {
        let mut q = queue.borrow_mut();
        assert!(!q.is_empty(), "no reply is waiting");
        q.remove(0)
    };
    done(v);
}

/// db_run runs the replies until none waits.
fn db_run(queue: &DbQueue, v: &mut DbViewer) {
    while !queue.borrow().is_empty() {
        db_next(queue, v);
    }
}

/// opened_db_viewer has picked the Shop app: its first database is pulled and the first page of
/// its first table shows.
fn opened_db_viewer() -> (DbViewer, DbFake) {
    let (mut v, fake) = test_db_viewer(None);
    v.start();
    v.handle_key(b"\r");
    assert!(
        v.app_id == "com.example.shop" && v.result.is_some(),
        "picking the first app left app {:?}, result {:?}, error {:?}",
        v.app_id,
        v.result,
        v.err
    );
    fake.methods();
    (v, fake)
}

/// db_text is the detail's content lines as last drawn, without their styles.
fn db_text(v: &DbViewer) -> Vec<String> {
    v.detail_content.detail_drawn.iter().map(|line| SGR.replace_all(line, "").into_owned()).collect()
}

/// db_find is where text starts in a frame: its row and column (1-based), 0 when it isn't there.
fn db_find(frame: &[String], text: &str) -> (i64, i64) {
    for (i, row) in frame.iter().enumerate() {
        let plain = SGR.replace_all(row, "");
        if let Some(at) = plain.find(text) {
            return (i as i64 + 1, cell_width(&plain[..at]) + 1);
        }
    }
    (0, 0)
}

fn db_click_on(v: &mut DbViewer, frame: &[String], text: &str, button: i64) {
    let (y, x) = db_find(frame, text);
    assert!(y != 0, "{text:?} is not on screen:\n{}", frame_text(frame));
    v.mouse(MouseEvent { button, x, y, press: true });
    v.mouse(MouseEvent { button, x, y, press: false });
}

/// db_recv is Go's `<-copied`, with a time limit so a missing copy fails instead of hanging.
fn db_recv(copied: &crossbeam_channel::Receiver<String>) -> String {
    copied.recv_timeout(Duration::from_secs(10)).expect("nothing was copied")
}

fn text_of(v: &mut DbViewer, rows: i64, cols: i64) -> String {
    frame_text(&v.screen_rows(rows, cols))
}

fn menu_labels(v: &DbViewer) -> Vec<String> {
    v.menu.as_ref().map(|m| m.items.iter().map(|it| it.label.clone()).collect()).unwrap_or_default()
}

fn device_json(v: &DbViewer) -> Value {
    serde_json::to_value(&v.device).unwrap()
}

#[test]
fn database_flow() {
    let (mut v, fake) = test_db_viewer(None);
    v.start();
    // It opens on the apps, as the app's tab loads them when it opens.
    let got = fake.methods();
    assert_eq!(got, ["database.open", "devices.apps"], "opening called {got:?}");
    assert!(
        v.focus == DbFocus::DbApps && text_of(&mut v, 30, 100).contains("Search apps…"),
        "the apps aren't showing:\n{}",
        text_of(&mut v, 30, 100)
    );
    // Left without a pick, the pane says what to do.
    v.handle_key(&[0x1b]);
    let text = text_of(&mut v, 30, 100);
    assert!(
        text.contains("Pick an app ▼") && text.contains("Pick an app to browse its local database."),
        "with no app picked:\n{text}"
    );
    assert!(
        !(text.contains("SELECT") || text.contains("snapshot") || text.contains("DB")),
        "controls that need an app are showing:\n{text}"
    );

    // Picking an app lists its databases, pulls the first and loads its first table.
    v.handle_key(b"a");
    fake.methods();
    v.handle_key(b"\r"); // user apps come first
    let got = fake.methods();
    assert_eq!(
        got,
        ["database.databases", "database.pull", "database.rows"],
        "picking an app called {got:?}"
    );
    fake.clear();
    v.refresh();
    let c = fake.last("database.pull");
    assert!(
        c.params["database"] == "databases/app.db"
            && c.params["package"] == "com.example.shop"
            && c.params["id"] == v.id.as_str()
            && c.timeout == Duration::from_secs(120),
        "the pull was {c:?}"
    );
    let c = fake.last("database.rows");
    assert!(
        c.params["table"] == "users"
            && c.params["database"] == "databases/app.db"
            && c.params["limit"] == 100
            && c.params["offset"] == 0,
        "the first page was {c:?}"
    );
    assert_eq!(v.sql.string(), r#"SELECT * FROM "users""#, "the SQL box holds {:?}", v.sql.string());
    let text = text_of(&mut v, 30, 100);
    for want in [
        "Shop ▼",
        "DB",
        "app.db ▼",
        "Table",
        "users ▼",
        "snapshot",
        "Refresh",
        r#"SELECT * FROM "users""#,
        "Run",
        "id",
        "deleted_at",
        "users 1",
        "NULL",
        "Prev",
        "page 1",
        "Next",
        "100 rows",
        "Help",
        "Pixel 8",
    ] {
        assert!(text.contains(want), "{want:?} is missing:\n{text}");
    }

    // Next and Prev page through the table.
    let offset = |fake: &DbFake| fake.last("database.rows").params["offset"].clone();
    v.handle_key(b"]");
    assert!(v.page == 1 && offset(&fake) == 100, "after Next: page {}, offset {}", v.page, offset(&fake));
    v.handle_key(b"n");
    let n = v.result.as_ref().unwrap().rows.len();
    assert!(
        v.page == 2 && offset(&fake) == 200 && n == 50,
        "the last page: page {}, offset {}, {n} rows",
        v.page,
        offset(&fake)
    );
    fake.clear();
    v.handle_key(b"]"); // a short page has none after it
    assert!(fake.made().is_empty() && v.page == 2, "Next on the last page called {:?}", fake.methods());
    let text = text_of(&mut v, 30, 100);
    assert!(text.contains("page 3") && text.contains("50 rows"), "the last page reads:\n{text}");
    v.handle_key(b"[");
    v.handle_key(b"p");
    assert!(v.page == 0 && offset(&fake) == 0, "after Prev twice: page {}, offset {}", v.page, offset(&fake));
    fake.clear();
    v.handle_key(b"[");
    assert!(fake.made().is_empty(), "Prev on the first page called {:?}", fake.methods());

    // The Table menu lists each table with its row count, and picks by position.
    v.screen_rows(30, 100);
    v.handle_key(b"t");
    let labels = menu_labels(&v);
    assert!(
        v.focus == DbFocus::DbMenu
            && labels.len() == 2
            && labels[0] == "users (250)"
            && labels[1] == r#"odd"name (3)"#,
        "the Table menu is {labels:?}"
    );
    let (table_x, bar_rows) = (v.table_x, v.bar_rows);
    let menu = v.menu.as_mut().unwrap();
    let box_ = menu.box_(30, 100);
    assert!(
        !box_.is_empty() && menu.left == table_x && menu.top == bar_rows + 1,
        "the menu opened at {},{}, the control is at column {table_x}",
        menu.left,
        menu.top
    );
    v.handle_key(b"j");
    v.handle_key(b"\r");
    let c = fake.last("database.rows");
    assert!(
        c.params["table"] == r#"odd"name"# && v.table == 1 && v.focus == DbFocus::DbGrid,
        "choosing the second table asked for {:?} (table {})",
        c.params,
        v.table
    );
    assert_eq!(v.sql.string(), r#"SELECT * FROM "odd""name""#, "a quote in the name");

    // A custom query runs on the snapshot and lets go of the table.
    v.handle_key(b"s");
    assert!(v.focus == DbFocus::DbEditor, "s didn't focus the SQL box");
    v.sql.set("SELECT 1 AS n");
    fake.clear();
    v.handle_key(b"\r"); // the app's field submits on Return
    let c = fake.last("database.query");
    assert!(
        c.params["sql"] == "SELECT 1 AS n"
            && c.params["database"] == "databases/app.db"
            && c.timeout == Duration::from_secs(120),
        "the query was {c:?}"
    );
    let columns = v.result.as_ref().unwrap().columns.clone();
    assert!(
        v.table_name().is_none() && columns == ["n"],
        "after a query: table {}, columns {columns:?}",
        v.table
    );
    v.handle_key(&[0x1b]);
    let text = text_of(&mut v, 30, 100);
    assert!(
        text.contains("— ▼")
            && !text.contains("users ▼")
            && !text.contains("page 1")
            && !text.contains("Prev"),
        "after a query the Table control and the pagination read:\n{text}"
    );
    fake.clear();
    v.handle_key(b"]");
    assert!(fake.made().is_empty(), "Next with no table called {:?}", fake.methods());
    // Ctrl+R and ⌘↩ run it from anywhere.
    for key in ["\x12", "\x1b[13;9u"] {
        fake.clear();
        v.handle_key(key.as_bytes());
        let got = fake.methods();
        assert_eq!(got, ["database.query"], "{key:?} called {got:?}");
    }

    // Refresh pulls again and goes back to the first table's first page.
    v.handle_key(b"r");
    let got = fake.methods();
    assert_eq!(got, ["database.pull", "database.rows"], "Refresh called {got:?}");
    assert!(
        v.table == 0 && v.page == 0 && v.sql.string() == r#"SELECT * FROM "users""#,
        "after Refresh: table {}, page {}, SQL {:?}",
        v.table,
        v.page,
        v.sql.string()
    );

    // The other database, by its place in the DB menu.
    v.screen_rows(30, 100);
    v.handle_key(b"d");
    let labels = menu_labels(&v);
    assert!(labels.len() == 2 && labels[1] == "cache.db", "the DB menu is {labels:?}");
    let act = v.menu.as_ref().unwrap().items[1].act.clone().unwrap();
    act(&mut v);
    let c = fake.last("database.pull");
    assert!(
        c.params["database"] == "databases/cache.db" && v.selected_db == 1,
        "the second database pulled {:?}",
        c.params
    );

    // Leaving closes the session.
    let (close, id) = v.p.live();
    assert!(close == "database.close" && id == v.id, "the pane's live session is {close:?} {id:?}");
    fake.clear();
    v.leave(true);
    let c = fake.last("database.close");
    assert!(
        c.params["id"] == v.id.as_str() && v.p.live().1.is_empty(),
        "leaving called {c:?}, live id {:?}",
        v.p.live().1
    );
}

#[test]
fn database_open_carries_the_device() {
    let (mut v, fake) = test_db_viewer(None);
    v.start();
    let c = fake.last("database.open");
    assert!(
        c.params["id"] == v.id.as_str() && is_uuid(&v.id) && c.params["device"] == device_json(&v),
        "database.open was {:?}",
        c.params
    );
    let c = fake.last("devices.apps");
    assert!(c.params["deviceID"] == "emulator-5554", "devices.apps was {:?}", c.params);
    // An app picked before the session is there waits for it.
    let queue: DbQueue = Rc::new(RefCell::new(Vec::new()));
    let (mut v, fake) = test_db_viewer(Some(Rc::clone(&queue)));
    v.start();
    v.apps.loaded(vec![AppEntry { id: "com.example.shop".into(), is_user_app: true, ..Default::default() }]);
    v.handle_key(b"\r");
    let got = fake.methods();
    assert!(
        got == ["database.open", "devices.apps"] && v.loading(),
        "before the session opened: {got:?}, loading {}",
        v.loading()
    );
    db_take(&queue, 0)(&mut v);
    let got = fake.methods();
    assert_eq!(got, ["database.databases"], "once it opened: {got:?}");
    let got = text_of(&mut v, 24, 80);
    assert!(got.contains("shop ▼"), "an app with no name shows as:\n{got}");
}

// Go opens with a nil out, so a database.open reply without a result is a success: the session
// is live and the step that waited for it goes out.
#[test]
fn database_open_without_a_result_opens() {
    let queue: DbQueue = Rc::new(RefCell::new(Vec::new()));
    let (mut v, fake) = test_db_viewer(Some(Rc::clone(&queue)));
    let state = Arc::clone(&fake.state);
    v.calls.call = Arc::new(move |method: &str, params: Value, timeout: Duration| {
        if method == "database.open" {
            // The live seam's answer to {"jsonrpc":"2.0","id":N}.
            lock(&state).made.push(DbCall { method: method.to_string(), params, timeout });
            return Err(Box::new(MissingJson));
        }
        db_fake_call(&state, method, params, timeout)
    });
    v.start();
    v.apps.loaded(vec![AppEntry { id: "com.example.shop".into(), is_user_app: true, ..Default::default() }]);
    v.handle_key(b"\r");
    fake.methods();
    db_take(&queue, 0)(&mut v);
    let got = fake.methods();
    assert!(
        v.opened && v.err.is_empty() && got == ["database.databases"],
        "after an open with no result: opened {}, error {:?}, called {got:?}",
        v.opened,
        v.err
    );
}

// A listing or a pull never goes out while another is in flight: jacad would run both and keep
// whichever finished last. The last thing asked for goes out when the reply arrives, and that
// reply is dropped.
#[test]
fn database_steps_go_out_one_at_a_time() {
    let queue: DbQueue = Rc::new(RefCell::new(Vec::new()));
    let (mut v, fake) = test_db_viewer(Some(Rc::clone(&queue)));
    v.start();
    db_run(&queue, &mut v);
    v.focus = DbFocus::DbGrid;
    fake.methods();

    // Two apps picked one after the other, before the first one's listing is back.
    v.select_app("com.android.settings");
    v.select_app("com.example.shop");
    let made = fake.made();
    assert!(
        queue.borrow().len() == 1 && made.len() == 1 && made[0].params["package"] == "com.android.settings",
        "after two picks {} calls are out: {made:?}",
        queue.borrow().len()
    );
    fake.methods();
    db_next(&queue, &mut v);
    assert!(
        v.databases.is_empty() && v.loading(),
        "the first app's listing was taken: {} databases",
        v.databases.len()
    );
    let made = fake.made();
    assert!(
        made.len() == 1
            && made[0].method == "database.databases"
            && made[0].params["package"] == "com.example.shop",
        "after the first listing came back: {made:?}"
    );
    fake.methods();
    db_next(&queue, &mut v);
    assert!(
        v.databases.len() == 2 && v.selected_db == 0 && queue.borrow().len() == 1,
        "the second app's listing: {} databases, {} calls out",
        v.databases.len(),
        queue.borrow().len()
    );

    // The second database chosen before the first one's pull is back.
    v.select_database(1);
    let got = fake.methods();
    assert!(
        got == ["database.pull"] && queue.borrow().len() == 1,
        "with a pull in flight, choosing a database called {got:?}"
    );
    db_next(&queue, &mut v);
    assert!(
        v.tables.is_empty() && !v.pulled && v.loading(),
        "the first pull was taken: {} tables, pulled {}",
        v.tables.len(),
        v.pulled
    );
    let made = fake.made();
    assert!(
        made.len() == 1
            && made[0].method == "database.pull"
            && made[0].params["database"] == "databases/cache.db",
        "after the first pull came back: {made:?}"
    );
    db_run(&queue, &mut v);
    assert!(
        v.selected_db == 1
            && v.pulled_path == "databases/cache.db"
            && v.table == 0
            && v.result.is_some()
            && !v.loading(),
        "the last choice: database {}, pulled {:?}, table {}",
        v.selected_db,
        v.pulled_path,
        v.table
    );
    let c = fake.last("database.rows");
    assert!(c.params["database"] == "databases/cache.db", "the rows were read from {}", c.params["database"]);

    // Refresh pressed three times: one pull out, and one more after it for the rest.
    fake.methods();
    v.refresh();
    v.refresh();
    v.refresh();
    db_run(&queue, &mut v);
    let got = fake.methods();
    assert_eq!(got, ["database.pull", "database.pull", "database.rows"], "three refreshes called {got:?}");
    // An app picked while a pull is in flight: the listing waits for it.
    v.refresh();
    v.select_app("com.android.settings");
    let got = fake.methods();
    assert_eq!(got, ["database.pull"], "an app picked during a pull called {got:?}");
    db_run(&queue, &mut v);
    assert!(!fake.st().overlap, "a listing and a pull were in flight together");
    assert!(
        v.app_id == "com.android.settings" && v.selected_db == 0 && v.result.is_some(),
        "after the app picked during a pull: app {:?}, database {}",
        v.app_id,
        v.selected_db
    );
}

// A reply to a page or a query that another one replaced changes nothing, and neither of them
// costs the pane the reply to a pull.
#[test]
fn database_stale_replies_are_dropped() {
    let queue: DbQueue = Rc::new(RefCell::new(Vec::new()));
    let (mut v, fake) = test_db_viewer(Some(Rc::clone(&queue)));
    v.start();
    db_run(&queue, &mut v);
    v.handle_key(b"\r");
    db_run(&queue, &mut v);
    assert!(
        v.table == 0 && v.result.is_some() && !v.loading(),
        "the flow stopped at table {}, result {:?}",
        v.table,
        v.result.is_some()
    );
    let rows_len = |v: &DbViewer| v.result.as_ref().map_or(0, |rs| rs.rows.len());

    // Two pages asked for: the first one's rows come late.
    v.next_page();
    v.next_page();
    let (late, current) = {
        let mut q = queue.borrow_mut();
        let current = q.remove(1);
        (q.remove(0), current)
    };
    queue.borrow_mut().clear();
    current(&mut v);
    assert!(v.page == 2 && rows_len(&v) == 50, "page {} with {} rows", v.page, rows_len(&v));
    late(&mut v);
    assert!(
        rows_len(&v) == 50 && !v.loading(),
        "a late page replaced the rows: {} rows, loading {}",
        rows_len(&v),
        v.loading()
    );

    // A query replaced by a table: its result and its error come late.
    for failed in [false, true] {
        fake.del_err("database.query");
        if failed {
            fake.set_err("database.query", "SQLite: no such table: x");
        }
        v.sql.set("SELECT * FROM x");
        v.run_query();
        v.select_table(1);
        let (late, current) = {
            let mut q = queue.borrow_mut();
            let current = q.remove(1);
            let late = q.remove(0);
            q.clear();
            (late, current)
        };
        current(&mut v);
        late(&mut v);
        let columns = v.result.as_ref().map(|rs| rs.columns.clone()).unwrap_or_default();
        assert!(
            v.table == 1 && columns.len() == 4 && v.err.is_empty(),
            "a late query (failed {failed}) changed the pane: table {}, columns {columns:?}, error {:?}",
            v.table,
            v.err
        );
    }

    // Next during a Refresh: the page comes back first, and the pull is still taken.
    fake.set_result("database.pull", r#"[{"name":"fresh","rowCount":7}]"#);
    v.select_table(0);
    db_run(&queue, &mut v);
    v.refresh();
    v.next_page();
    assert!(
        queue.borrow().len() == 2,
        "{} replies waiting, want the pull and the page",
        queue.borrow().len()
    );
    let (pull, page) = {
        let mut q = queue.borrow_mut();
        let page = q.remove(1);
        let pull = q.remove(0);
        (pull, page)
    };
    page(&mut v);
    assert!(
        v.page == 1 && v.loading(),
        "the page during a refresh: page {}, loading {}",
        v.page,
        v.loading()
    );
    pull(&mut v);
    assert!(
        v.tables.len() == 1 && v.tables[0].name == "fresh" && v.table == 0 && v.page == 0,
        "the refresh was lost: tables {:?}, page {}",
        v.tables,
        v.page
    );
    db_run(&queue, &mut v);
    let c = fake.last("database.rows");
    assert!(
        c.params["table"] == "fresh" && c.params["offset"] == 0 && !v.loading(),
        "after the refresh the rows asked for were {:?}",
        c.params
    );
    // The other way round: the pull comes back first, and the page of the old snapshot is dropped.
    {
        let rs = v.result.as_mut().unwrap();
        let more = 100 - rs.rows.len();
        rs.rows.extend(std::iter::repeat_n(Vec::new(), more));
    }
    v.refresh();
    v.next_page();
    let (pull, page) = {
        let mut q = queue.borrow_mut();
        let page = q.remove(1);
        let pull = q.remove(0);
        (pull, page)
    };
    pull(&mut v);
    page(&mut v);
    assert!(v.page == 0, "a page of the snapshot before was taken: page {}", v.page);
    db_run(&queue, &mut v);

    // A reply after the pane was left changes nothing.
    {
        let rs = v.result.as_mut().unwrap();
        rs.rows.extend(std::iter::repeat_n(Vec::new(), 100));
        rs.rows.truncate(100);
    }
    v.next_page();
    v.leave(false);
    let rows = v.result.clone();
    db_run(&queue, &mut v);
    assert!(v.result == rows, "a reply after leaving replaced the rows");
}

// The session is touched every four minutes, and one jacad no longer holds is opened and
// pulled again by the next thing that needs it.
#[test]
fn database_session_is_kept_and_recovered() {
    let (mut v, fake) = opened_db_viewer();
    {
        let timers = fake.timers.borrow();
        assert!(
            timers.len() == 1 && timers[0].0 == Duration::from_secs(240),
            "the timers are {} long",
            timers.len()
        );
    }
    fake.fire(&mut v);
    let got = fake.made();
    assert!(
        got.len() == 1
            && got[0].method == "database.open"
            && got[0].params["id"] == v.id.as_str()
            && got[0].params["device"] == device_json(&v),
        "the touch called {got:?}"
    );
    {
        let timers = fake.timers.borrow();
        assert!(
            timers.len() == 1 && timers[0].0 == Duration::from_secs(240) && v.pulled,
            "after a touch: {} timers, pulled {}",
            timers.len(),
            v.pulled
        );
    }

    // jacad closed the idle session: the touch brings back an empty one, and the next page
    // pulls the database again.
    fake.st().session = false;
    fake.fire(&mut v);
    assert!(!v.pulled, "a session that came back empty still counts as pulled");
    fake.methods();
    v.next_page();
    let got = fake.methods();
    assert!(
        got == ["database.pull", "database.rows"] && v.pulled && v.page == 0 && v.err.is_empty(),
        "the next page after that called {got:?} (pulled {}, page {}, error {:?})",
        v.pulled,
        v.page,
        v.err
    );

    // A call answered with "No database session": shown, and the next action opens it again.
    fake.set_err("database.rows", &format!("No database session {}.", v.id));
    v.next_page();
    assert!(
        !v.opened && !v.pulled && v.p.live().1.is_empty() && v.err.starts_with("No database session "),
        "after the session was lost: opened {}, pulled {}, error {:?}",
        v.opened,
        v.pulled,
        v.err
    );
    let frame = v.screen_rows(24, 100);
    assert!(
        db_red_row(&frame, &v.err) == v.edit_top + v.edit_rows,
        "the error isn't under the SQL box:\n{}",
        frame_text(&frame)
    );
    fake.del_err("database.rows");
    fake.st().session = false;
    fake.methods();
    v.handle_key(b"\x12"); // Run
    let got = fake.methods();
    assert_eq!(got, ["database.open", "database.pull", "database.rows"], "the next action called {got:?}");
    assert!(
        v.opened && v.pulled && v.err.is_empty() && v.p.live().1 == v.id && v.table == 0,
        "after recovering: opened {}, pulled {}, error {:?}",
        v.opened,
        v.pulled,
        v.err
    );
    // The same from a pull, and from an app with nothing selected yet.
    fake.set_err("database.pull", &format!("No database session {}.", v.id));
    v.refresh();
    fake.del_err("database.pull");
    fake.methods();
    v.refresh();
    let got = fake.methods();
    assert!(
        got == ["database.open", "database.pull", "database.rows"] && v.err.is_empty(),
        "Refresh after a lost session called {got:?} (error {:?})",
        v.err
    );
    // jacad holds another database than the pane thinks.
    fake.set_err("database.query", &format!("No database pulled in session {}.", v.id));
    v.run_query();
    fake.del_err("database.query");
    fake.methods();
    assert!(!v.pulled && v.opened, "after \"No database pulled\": pulled {}, opened {}", v.pulled, v.opened);
    v.run_query();
    let got = fake.methods();
    assert_eq!(got, ["database.pull", "database.rows"], "the next run called {got:?}");

    // A pane that was left touches nothing more.
    v.leave(true);
    fake.methods();
    let timers = fake.timers_len();
    fake.fire(&mut v);
    assert!(
        fake.made().is_empty() && fake.timers_len() == timers - 1,
        "a left pane touched: {:?}",
        fake.methods()
    );
}

// After another app or database is chosen the snapshot of the one before is not read, and the
// run keys do nothing while the SQL box isn't showing.
#[test]
fn database_run_needs_the_box_and_its_snapshot() {
    let (mut v, fake) = opened_db_viewer();
    fake.set_err("database.databases", "The app must be debuggable to read its database (run-as failed).");
    v.select_app("com.android.settings");
    assert!(
        !v.pulled && !v.shows_sql(),
        "after an app that failed: pulled {}, SQL box {}",
        v.pulled,
        v.shows_sql()
    );
    v.sql.set("SELECT * FROM users");
    fake.methods();
    for key in ["\x12", "\x1b[13;9u", "]", "[", "n", "p"] {
        v.handle_key(key.as_bytes());
    }
    v.focus = DbFocus::DbEditor;
    v.handle_key(b"\r");
    v.run_query();
    assert!(
        fake.made().is_empty() && v.focus == DbFocus::DbGrid,
        "with no SQL box the keys called {:?} (focus {:?})",
        fake.methods(),
        v.focus
    );
    assert_eq!(
        v.err, "The app must be debuggable to read its database (run-as failed).",
        "the error became {:?}",
        v.err
    );
    // A database whose pull fails leaves nothing to read either.
    let (mut v, fake) = opened_db_viewer();
    fake.set_err("database.pull", "adb failed");
    v.select_database(1);
    fake.methods();
    v.handle_key(b"\x12");
    assert!(
        !v.pulled && fake.made().is_empty(),
        "after a pull that failed: pulled {}, calls {:?}",
        v.pulled,
        fake.methods()
    );
}

#[test]
fn database_is_read_only() {
    for (sql, want) in [
        ("SELECT 1", true),
        ("select * from t", true),
        ("SeLeCt 1", true),
        ("  \t\n\rSELECT 1", true),
        ("WITH x AS (SELECT 1) SELECT * FROM x", true),
        ("PRAGMA table_info(t)", true),
        ("EXPLAIN QUERY PLAN SELECT 1", true),
        ("selectx", true),
        ("select", true),
        ("with", true),
        ("-- why\nSELECT 1", true),
        ("-- a\n-- b\n  /* c */ select 1", true),
        ("/* a */ /* b */\nSELECT 1", true),
        ("/**/SELECT 1", true),
        ("/*/ SELECT 1", true),
        ("/* DELETE */ SELECT 1", true),
        ("--\nSELECT 1", true),
        ("-- SELECT 1", false),
        ("/* SELECT 1", false),
        ("/* a */", false),
        ("", false),
        ("   ", false),
        ("DELETE FROM t", false),
        ("UPDATE t SET a=1", false),
        ("INSERT INTO t VALUES (1)", false),
        ("DROP TABLE t", false),
        ("; SELECT 1", false),
        ("(SELECT 1)", false),
        ("sel", false),
        ("VACUUM", false),
        ("ATTACH 'x' AS y", false),
        ("- - x\nSELECT 1", false),
        ("-- x\n DELETE FROM t -- SELECT", false),
        ("/* SELECT */ DELETE FROM t", false),
        ("\u{a0}SELECT 1", false),
        ("\x0bSELECT 1", false),
        // In Swift a carriage return and line feed are one character: neither whitespace to
        // drop nor the end of a line comment.
        ("\r\nSELECT 1", false),
        ("\n\rSELECT 1", true),
        ("-- a\r\nSELECT 1", false),
        ("-- a\r\n-- b\nSELECT 1", true),
        ("\r \r\nSELECT 1", false),
        // A letter with a combining mark is another character.
        ("select\u{301} 1", false),
        ("WITH\u{308}", false),
    ] {
        let got = db_is_read_only(sql);
        assert_eq!(got, want, "{sql:?}: read-only {got}, want {want}");
    }
    for (sql, want) in [
        ("  x", "x"),
        ("-- a\nx", "x"),
        ("-- a", ""),
        ("/* a */x", "x"),
        ("/* a", ""),
        (" /* a */ -- b\n /* c */ x -- d", "x -- d"),
        ("x", "x"),
        ("", ""),
    ] {
        let got = db_strip_leading_comments(sql);
        assert_eq!(got, want, "{sql:?} stripped to {got:?}, want {want:?}");
    }
}

/// db_red_row is the first screen row drawn in red with this text, 0 when there is none.
fn db_red_row(frame: &[String], text: &str) -> i64 {
    let needle = format!("{}{text}", *SGR_RED);
    for (i, row) in frame.iter().enumerate() {
        if row.contains(&needle) {
            return i as i64 + 1;
        }
    }
    0
}

#[test]
fn database_errors() {
    const NOT_DEBUGGABLE: &str = "The app must be debuggable to read its database (run-as failed).";
    const UNSUPPORTED: &str = "Database browsing isn't supported on this platform yet.";

    // With nothing to show the error has the pane, in red, and there is no SQL box.
    for (method, msg) in [
        ("database.databases", NOT_DEBUGGABLE),
        ("database.open", UNSUPPORTED),
        ("database.pull", "adb failed"),
    ] {
        let (mut v, fake) = test_db_viewer(None);
        fake.set_err(method, msg);
        v.start();
        v.handle_key(b"\r");
        let frame = v.screen_rows(24, 100);
        let row = db_red_row(&frame, msg);
        assert!(
            (4..=20).contains(&row) && !v.loading(),
            "{method} failing: the error is on row {row} (loading {}):\n{}",
            v.loading(),
            frame_text(&frame)
        );
        let text = frame_text(&frame);
        assert!(
            !(text.contains("SELECT") || text.contains("Run")),
            "{method} failing: the SQL box shows:\n{text}"
        );
        if method == "database.pull" {
            continue;
        }
        // Picking the app again tries again.
        fake.del_err(method);
        v.handle_key(b"a");
        v.handle_key(b"\r");
        assert!(
            v.err.is_empty() && v.result.is_some(),
            "{method}: after it works again: error {:?}, result {:?}",
            v.err,
            v.result.is_some()
        );
    }

    // No database: the app's text, in red like its other errors.
    let (mut v, fake) = test_db_viewer(None);
    fake.set_result("database.databases", "[]");
    v.start();
    v.handle_key(b"\r");
    let frame = v.screen_rows(24, 100);
    assert!(
        db_red_row(&frame, "No SQLite database found for this app.") != 0,
        "an app with no database:\n{}",
        frame_text(&frame)
    );
    let got = fake.methods();
    assert!(
        got.last().map(String::as_str) == Some("database.databases"),
        "with no database the viewer went on to {got:?}"
    );

    // With rows on screen the error goes on the line under the SQL box and the rows stay.
    for msg in [
        "SQLite: no such table: nope",
        "The result has more than 50000 rows. Add a LIMIT to the query.",
        "The result is larger than 64 MB. Select fewer rows or columns.",
        "SQLite: interrupted",
    ] {
        let (mut v, fake) = opened_db_viewer();
        fake.set_err("database.query", msg);
        v.sql.set("SELECT * FROM nope");
        v.run_query();
        let frame = v.screen_rows(24, 100);
        let (bar, _) = db_find(&frame, "SELECT * FROM nope");
        let row = db_red_row(&frame, msg);
        assert!(
            bar != 0 && row == bar + 1,
            "the query's error is on row {row}, the SQL box on {bar}:\n{}",
            frame_text(&frame)
        );
        let text = frame_text(&frame);
        assert!(
            text.contains("users 1") && !text.contains("page 1") && text.contains("— ▼"),
            "after a failed query the rows stay and the table is let go:\n{text}"
        );
    }

    // A statement that is not read-only is refused here, as the app refuses it: its message,
    // nothing sent, and the result, the table and its pages as they were.
    let (mut v, fake) = opened_db_viewer();
    v.next_page();
    let result = v.result.clone();
    fake.methods();
    for sql in ["DELETE FROM users", "", "-- SELECT\nDROP TABLE users"] {
        v.sql.set(sql);
        v.handle_key(b"\x12");
        let frame = v.screen_rows(24, 100);
        let row = db_red_row(&frame, "Only read-only queries (SELECT/WITH/PRAGMA/EXPLAIN) are allowed.");
        assert!(
            row == v.edit_top + v.edit_rows,
            "{sql:?}: the read-only message is on row {row}:\n{}",
            frame_text(&frame)
        );
        let text = frame_text(&frame);
        assert!(
            fake.made().is_empty()
                && v.table == 0
                && v.page == 1
                && v.result == result
                && !v.loading()
                && text.contains("page 2"),
            "{sql:?}: a refused statement changed the pane (calls {:?}, table {}, page {}):\n{text}",
            fake.methods(),
            v.table,
            v.page
        );
    }
    // The next call that works takes the error away.
    v.sql.set("SELECT 1");
    v.run_query();
    let frame = v.screen_rows(24, 100);
    assert!(v.err.is_empty() && !frame.join("").contains(SGR_RED.as_str()), "the error stayed: {:?}", v.err);

    // A page that fails keeps the rows of the page before it.
    let (mut v, fake) = opened_db_viewer();
    fake.set_err("database.rows", "SQLite: database disk image is malformed");
    v.next_page();
    let frame = v.screen_rows(24, 100);
    assert!(
        db_red_row(&frame, "SQLite: database disk image is malformed") == v.edit_top + v.edit_rows
            && frame_text(&frame).contains("users 1"),
        "a failed page:\n{}",
        frame_text(&frame)
    );

    // A long error wraps onto a second row and is cut there.
    v.err = "no such column ".repeat(30);
    let frame = v.screen_rows(24, 60);
    let got = frame.join("").matches(SGR_RED.as_str()).count();
    assert_eq!(got, 2, "a long error took {got} rows");
    check_widths("long error", &frame, 24, 60);
}

#[test]
fn database_empty_states() {
    // A database with no tables: nothing selected, the SQL box usable.
    let (mut v, fake) = test_db_viewer(None);
    fake.set_result("database.pull", "[]");
    v.start();
    v.handle_key(b"\r");
    let text = text_of(&mut v, 24, 100);
    assert!(
        text.contains("No table selected.") && text.contains("SELECT … (read-only)") && text.contains("Run"),
        "a database with no tables:\n{text}"
    );
    assert!(
        !(text.contains("Table") || text.contains("Prev") || !text.contains("snapshot")),
        "a database with no tables shows the wrong controls:\n{text}"
    );
    v.handle_key(b"s");
    for key in "SELECT 1".chars() {
        v.handle_key(key.to_string().as_bytes());
    }
    v.handle_key(b"\r");
    let c = fake.last("database.query");
    assert!(
        c.params["sql"] == "SELECT 1" && v.result.is_some(),
        "a query typed with no table: {:?}",
        c.params
    );

    // A statement that returns no columns.
    fake.set_result("database.query", r#"{"columns":[],"rows":[]}"#);
    v.run_query();
    let text = text_of(&mut v, 24, 100);
    assert!(text.contains("Query returned no columns.") && !text.contains("rows"), "no columns:\n{text}");

    // While the snapshot is pulled.
    let queue: DbQueue = Rc::new(RefCell::new(Vec::new()));
    let (mut v, _fake) = test_db_viewer(Some(Rc::clone(&queue)));
    v.start();
    db_take(&queue, 0)(&mut v); // the session
    db_take(&queue, 1)(&mut v); // the apps
    v.handle_key(b"\r");
    db_take(&queue, 2)(&mut v); // the databases; the pull of the first one waits
    queue.borrow_mut().drain(..3);
    assert!(
        queue.borrow().len() == 1 && v.selected_db == 0 && v.loading(),
        "{} replies waiting, database {}, loading {}",
        queue.borrow().len(),
        v.selected_db,
        v.loading()
    );
    let text = text_of(&mut v, 24, 100);
    assert!(text.contains("Loading…") && text.contains(CLOUD_GLYPH_LOADING), "while pulling:\n{text}");
    // Run does nothing until a snapshot is there.
    let before = queue.borrow().len();
    v.run_query();
    assert!(queue.borrow().len() == before, "a query ran with no snapshot");

    // A table with no rows: its columns, no rows, no page after it.
    let (mut v, fake) = test_db_viewer(None);
    fake.st().rows = Some(|_: &str, _: i64, _: i64| r#"{"columns":["id"],"rows":[]}"#.to_string());
    v.start();
    v.handle_key(b"\r");
    let text = text_of(&mut v, 24, 100);
    assert!(
        text.contains("0 rows") && text.contains("page 1") && !v.has_next_page(),
        "an empty table:\n{text}"
    );
    v.handle_key(b"\r");
    v.handle_key(b"C");
    assert!(!v.detail, "Enter opened a detail with no row");
}

#[test]
fn database_pagination() {
    let (mut v, fake) = opened_db_viewer();
    let frame = v.screen_rows(24, 100);
    let (y, _) = db_find(&frame, "page 1");
    assert!(y == 23, "the pagination bar is on row {y} of 24:\n{}", frame_text(&frame));
    let bar = |frame: &[String]| frame[(y - 1) as usize].clone();
    // On the first page Prev is dim and does nothing; Next is a button.
    assert!(
        bar(&frame).contains(&format!("{SGR_DIM}Prev")) && bar(&frame).contains(&format!("{SGR_UNDER}Next")),
        "the first page's bar: {:?}",
        bar(&frame)
    );
    db_click_on(&mut v, &frame, "Prev", 0);
    assert!(fake.made().is_empty(), "a click on a dim Prev called {:?}", fake.methods());
    db_click_on(&mut v, &frame, "Next", 0);
    assert!(v.page == 1, "a click on Next left page {}", v.page);
    let frame = v.screen_rows(24, 100);
    assert!(
        bar(&frame).contains(&format!("{SGR_UNDER}Prev")) && frame_text(&frame).contains("page 2"),
        "the second page's bar: {:?}",
        bar(&frame)
    );
    db_click_on(&mut v, &frame, "Next", 0);
    let frame = v.screen_rows(24, 100);
    let plain = SGR.replace_all(&bar(&frame), "").into_owned();
    assert!(
        bar(&frame).contains(&format!("{SGR_DIM}Next")) && plain.trim_end_matches(' ').ends_with("50 rows"),
        "the last page's bar: {:?}",
        bar(&frame)
    );
    db_click_on(&mut v, &frame, "Prev", 0);
    assert!(v.page == 1, "a click on Prev left page {}", v.page);
    // A page of exactly 100 rows may have another after it, as in the app.
    v.result.as_mut().unwrap().rows.truncate(99);
    assert!(!v.has_next_page(), "99 rows have a next page");
}

#[test]
fn database_row_detail() {
    let (mut v, _fake) = opened_db_viewer();
    let (copied, _clipboard) = capture_clipboard();
    let frame = v.screen_rows(40, 140);
    assert!(!(v.detail || v.detail_x0 != 0), "the detail is open before a row was chosen");
    // A click on a row opens its detail; a click on it again closes it.
    db_click_on(&mut v, &frame, "users 3", 0);
    assert!(v.detail && v.cursor == 2, "a click on the third row: detail {}, row {}", v.detail, v.cursor);
    let frame = v.screen_rows(40, 140);
    db_click_on(&mut v, &frame, "users 3", 0);
    assert!(!v.detail, "a second click left the detail open");
    v.handle_key(b"j");
    v.handle_key(b"\r");
    assert!(v.detail && v.cursor == 3, "Enter on the fourth row: detail {}, row {}", v.detail, v.cursor);

    // Fields: each column's name over its whole value.
    let frame = v.screen_rows(40, 140);
    let text = frame_text(&frame);
    assert!(
        text.contains(" Fields ")
            && text.contains(" JSON ")
            && text.contains(" Copy JSON ")
            && text.contains("esc close"),
        "the detail's header:\n{text}"
    );
    let want = [
        "id",
        "4",
        "",
        "name",
        "users 4",
        "",
        "payload",
        r#"{"b":1,"a":[true,null]}"#,
        "",
        "deleted_at",
        "NULL",
        "",
    ];
    assert_eq!(db_text(&v), want, "the fields are {:?}", db_text(&v));

    // JSON: the row as the app writes it.
    const ROW: &str = "{\n  \"id\": 4,\n  \"name\": \"users 4\",\n  \"payload\": {\n    \"a\" : [\n      true,\n      null\n    ],\n    \"b\" : 1\n  },\n  \"deleted_at\": null\n}";
    db_click_on(&mut v, &frame, " JSON ", 0);
    assert!(v.tab == DB_TAB_JSON, "a click on JSON didn't switch the tab");
    v.screen_rows(40, 140);
    let got = db_text(&v).join("\n");
    assert_eq!(got, ROW, "the JSON tab reads:\n{got}");
    v.handle_key(b"\t");
    assert!(v.tab == DB_TAB_FIELDS, "Tab didn't go back to Fields");
    v.handle_key(b"2");
    assert!(v.tab == DB_TAB_JSON, "2 didn't open JSON");

    // Copy JSON, by its button and by C.
    let frame = v.screen_rows(40, 140);
    db_click_on(&mut v, &frame, " Copy JSON ", 0);
    let got = db_recv(&copied);
    assert_eq!(got, ROW, "Copy JSON copied {got:?}");
    v.handle_key(b"C");
    let got = db_recv(&copied);
    assert_eq!(got, ROW, "C copied {got:?}");

    // The detail follows the cursor, and Esc closes it before it leaves the pane.
    v.handle_key(b"1");
    v.handle_key(b"k");
    v.screen_rows(40, 140);
    assert!(db_text(&v)[1] == "3", "after moving up the detail shows row {:?}", db_text(&v)[1]);
    let left = Rc::new(Cell::new(false));
    let l = Rc::clone(&left);
    v.back = Some(Rc::new(move || l.set(true)));
    v.handle_key(&[0x1b]);
    assert!(!(v.detail || left.get()), "Esc: detail {}, left {}", v.detail, left.get());
    v.handle_key(&[0x1b]);
    assert!(left.get() && v.left, "a second Esc didn't go back");
}

/// db_at is a mouse event on a content line and cell of the detail (the test's at closure).
fn db_at(v: &DbViewer, line: i64, col: i64, button: i64, press: bool) -> MouseEvent {
    let d = &v.detail_content;
    MouseEvent { button, x: d.detail_x + col, y: d.detail_first + line - d.detail_top, press }
}

#[test]
fn database_detail_selection() {
    let (mut v, _fake) = opened_db_viewer();
    let (copied, _clipboard) = capture_clipboard();
    let long = "abcdefghij".repeat(12);
    v.result.as_mut().unwrap().rows[0][1] = Some(long.clone());
    v.toggle_row(0);
    v.screen_rows(40, 140);
    // The long value wrapped: lines 4 on are its parts.
    let text = db_text(&v);
    let (l4, l5) = (text[4].len(), text[5].len());
    assert!(
        v.detail_content.detail_meta[5].cont && format!("{}{}", text[4], text[5]) == long[..l4 + l5],
        "the long value didn't wrap: {text:?}"
    );
    // A drag over two of its lines copies them as one piece.
    v.mouse(db_at(&v, 4, 2, 0, true));
    v.mouse(db_at(&v, 5, 3, MOUSE_DRAG, true));
    v.mouse(db_at(&v, 5, 3, 0, false));
    let (got, want) = (db_recv(&copied), long[2..l4 + 4].to_string());
    assert_eq!(got, want, "the drag copied {got:?}, want {want:?}");
    assert!(
        v.screen_rows(40, 140).join("").contains(&format!("{SGR_REV}cdefghij")),
        "the selection isn't drawn"
    );
    // A double click copies the whole value.
    v.detail_content.last_press = go_zero_time();
    v.mouse(db_at(&v, 5, 1, 0, true));
    v.mouse(db_at(&v, 5, 1, 0, false));
    v.mouse(db_at(&v, 5, 1, 0, true));
    let got = db_recv(&copied);
    assert_eq!(got, long, "a double click copied {got:?}");
    v.mouse(db_at(&v, 5, 1, 0, false));
    // A right click offers Copy for the value under it.
    v.detail_content.dsel = DetailSel::default();
    v.mouse(db_at(&v, 1, 0, 2, true));
    let labels = menu_labels(&v);
    assert!(v.focus == DbFocus::DbMenu && labels == ["Copy"], "a right click opened {labels:?}");
    v.handle_key(b"\r");
    let got = db_recv(&copied);
    assert!(got == "1" && v.focus == DbFocus::DbGrid, "Copy copied {got:?}");
    // A click on a column's name selects nothing.
    v.mouse(db_at(&v, 0, 1, 0, true));
    v.mouse(db_at(&v, 0, 1, 0, false));
    if let Ok(text) = copied.try_recv() {
        panic!("a click copied {text:?}");
    }
    // A copy shows the notice.
    v.calls.spawn = Rc::new(|o: &mut DbViewer, work: Work<DbViewer>| work()(o));
    v.copy("x");
    db_recv(&copied);
    assert!(v.snack.text == "Copied", "after a copy the notice reads {:?}", v.snack.text);
}

/// db_double is a double click on a content line of the detail.
fn db_double(v: &mut DbViewer, line: i64) {
    v.detail_content.last_press = go_zero_time();
    for _ in 0..2 {
        let d = &v.detail_content;
        let (x, y) = (d.detail_x + 1, d.detail_first + line - d.detail_top);
        v.mouse(MouseEvent { button: 0, x, y, press: true });
        v.mouse(MouseEvent { button: 0, x, y, press: false });
    }
}

// A double click selects exactly what it copies.
#[test]
fn database_detail_double_click() {
    let (mut v, _fake) = opened_db_viewer();
    let (copied, _clipboard) = capture_clipboard();
    let poem = format!("line one\n{}\n\nline four", "two ".repeat(40).trim());
    v.result.as_mut().unwrap().rows[0][1] = Some(poem.clone());
    v.toggle_row(0);
    v.screen_rows(40, 140);
    // Fields: a value with line breaks is selected over all of its lines, wrapped ones too.
    let text = db_text(&v);
    assert!(
        text[4] == "line one"
            && v.detail_content.detail_meta[6].cont
            && text[9] == "line four"
            && text[11] == "payload",
        "the value's lines are {:?}",
        &text[..12]
    );
    for line in [4, 6, 7, 9] {
        db_double(&mut v, line);
        let got = db_recv(&copied);
        assert_eq!(got, poem, "a double click on line {line} copied {got:?}");
        let (l0, _, l1, _) = v.detail_content.dsel.ordered();
        let selected = v.detail_content.selected_detail_text();
        assert!(
            l0 == 4 && l1 == 9 && selected == poem,
            "a double click on line {line} selected lines {l0} to {l1}: {selected:?}"
        );
    }
    db_double(&mut v, 1); // the id, a value of one line
    let got = db_recv(&copied);
    let selected = v.detail_content.selected_detail_text();
    assert!(
        got == "1" && selected == "1",
        "a double click on the id copied {got:?} and selected {selected:?}"
    );

    // JSON: a line is a value. A long one that wrapped comes back whole.
    v.set_tab(DB_TAB_JSON);
    v.screen_rows(40, 140);
    let text = db_text(&v);
    assert!(
        text[1] == r#"  "id": 1,"# && v.detail_content.detail_meta[3].cont,
        "the JSON's lines are {:?}",
        &text[..5]
    );
    db_double(&mut v, 1);
    let got = db_recv(&copied);
    let selected = v.detail_content.selected_detail_text();
    assert!(
        got == r#"  "id": 1,"# && selected == got,
        "a double click on a JSON line copied {got:?} and selected {selected:?}"
    );
    db_double(&mut v, 3);
    let want = format!(r#"  "name": {},"#, db_quote(&poem));
    let got = db_recv(&copied);
    let selected = v.detail_content.selected_detail_text();
    assert!(
        got == want && selected == want,
        "a double click on a wrapped JSON line copied {got:?} and selected {selected:?}"
    );
    // Copy JSON and C still copy the document.
    v.handle_key(b"C");
    let got = db_recv(&copied);
    let rs = v.result.as_ref().unwrap();
    assert!(got == db_row_json(&rs.columns, &rs.rows[0]) && got.starts_with("{\n"), "C copied {got:?}");
}

// A row of huge cells costs a frame no more than a row of long ones: a value is laid out over
// a bounded number of lines, a frame looks only at the lines on screen, and the row's JSON is
// built for the JSON tab or a copy, not for Fields.
//
// Not ported: Go's bounds on the bytes each step allocates (runtime.MemStats.TotalAlloc).
// Rust has no allocation counter without a global allocator, and the bounds don't hold as they
// are: DbResultSet keeps a cell as a String and DetailLine.value is an Rc<str>, so laying out a
// row copies each of its values once (four 5 MB cells, 20 MB) where Go shares the string. The
// layout's other bounds (lines per value, lines of the JSON tab, what is copied) are checked.
#[test]
fn database_huge_cells_stay_cheap() {
    const CELL: usize = 5 << 20;
    let (mut v, _fake) = opened_db_viewer();
    let (copied, _clipboard) = capture_clipboard();
    let mut rs =
        DbResultSet { columns: vec!["a".into(), "b".into(), "c".into(), "d".into()], rows: Vec::new() };
    for r in 0..3 {
        let mut row: Vec<Option<String>> = Vec::new();
        for c in 0..4 {
            row.push(Some(format!("{r}{c} 23456789abcde\n").repeat(CELL / 16)));
        }
        rs.rows.push(row);
    }
    let one = "x".repeat(CELL); // one line of 5 MB
    rs.rows[2][0] = Some(one.clone());
    v.set_result(Some(rs));
    v.toggle_row(0);
    v.screen_rows(40, 140);
    let n = v.detail_content.detail_meta.len() as i64;
    assert!(
        (4 * CLOUD_DETAIL_LINES..=4 * (CLOUD_DETAIL_LINES + 2)).contains(&n),
        "four huge values are laid out over {n} lines"
    );
    // A frame of what is already laid out, and a move to another row.
    v.screen_rows(40, 140);
    for key in ["j", "j", "k"] {
        v.handle_key(key.as_bytes());
        v.screen_rows(40, 140);
    }
    // The value of one 5 MB line is cut to what its lines can show.
    v.move_to(2);
    v.screen_rows(40, 140);
    let n = v.detail_content.detail_meta.len() as i64;
    assert!(
        n <= 4 * (CLOUD_DETAIL_LINES + 2) && v.detail_content.detail_meta[1].value.len() == CELL,
        "a 5 MB line is laid out over {n} lines"
    );
    // The JSON tab is bounded too, and scrolling it is as cheap as any frame.
    v.set_tab(DB_TAB_JSON);
    v.screen_rows(40, 140);
    let n = v.detail_content.detail_meta.len() as i64;
    assert!(n != 0 && n <= CLOUD_DETAIL_LINES * 6, "the JSON of a huge row is laid out over {n} lines");
    v.detail_content.detail_top = 900;
    v.screen_rows(40, 140);
    // What is copied is whole.
    v.handle_key(b"C");
    let got = db_recv(&copied);
    assert!(got.len() >= 3 * CELL && got.ends_with("\n}"), "C copied {} bytes", got.len());
    v.set_tab(DB_TAB_FIELDS);
    v.screen_rows(40, 140);
    v.detail_content.last_press = go_zero_time();
    for _ in 0..2 {
        let d = &v.detail_content;
        let (x, y) = (d.detail_x + 1, d.detail_first + 1);
        v.mouse(MouseEvent { button: 0, x, y, press: true });
        v.mouse(MouseEvent { button: 0, x, y, press: false });
    }
    let got = db_recv(&copied);
    assert!(got == one, "a double click on the huge value copied {} bytes", got.len());
}

#[test]
fn database_grid_scrolling() {
    let (mut v, _fake) = opened_db_viewer();
    let mut wide = DbResultSet::default();
    for c in 0..12 {
        wide.columns.push(format!("col{c:02}"));
    }
    for r in 0..40 {
        let row = (0..12).map(|c| Some(format!("r{r}c{c:02}"))).collect();
        wide.rows.push(row);
    }
    v.set_result(Some(wide));
    let frame = v.screen_rows(24, 100); // four whole columns
    let text = frame_text(&frame);
    assert!(
        text.contains("col00") && text.contains("col03") && !text.contains("col04"),
        "a 100-cell pane shows:\n{}",
        frame[4]
    );
    // The header and the first cell of each column line up, 25 cells apart.
    let (_, x) = db_find(&frame, "col01");
    assert!(x == 26, "the second column starts at {x}");
    let (_, x) = db_find(&frame, "r0c01");
    assert!(x == 26, "the second column's first value starts at {x}");
    v.handle_key(b"\x1b[D");
    assert!(v.left_col == 0, "← at the first column moved to {}", v.left_col);
    for _ in 0..30 {
        v.handle_key(b"\x1b[C");
        v.screen_rows(24, 100);
    }
    assert!(v.left_col == 8, "→ stopped at column {}, want 8 (the last four whole)", v.left_col);
    let text = text_of(&mut v, 24, 100);
    assert!(text.contains("col11") && !text.contains("col07"), "scrolled to the end:\n{text}");
    // A wider pane holds more columns, so the scroll comes back in.
    v.screen_rows(24, 200);
    assert!(v.left_col == 4, "in a 200-cell pane the grid starts at column {}", v.left_col);
    // The wheel sideways, or with Shift.
    v.left_col = 2;
    v.mouse(MouseEvent { button: 68, x: 5, y: 8, press: true });
    v.mouse(MouseEvent { button: 66, x: 5, y: 8, press: true });
    v.mouse(MouseEvent { button: 66, x: 5, y: 8, press: true });
    assert!(v.left_col == 0, "the wheel left stopped at {}", v.left_col);
    v.mouse(MouseEvent { button: 69, x: 5, y: 8, press: true });
    v.mouse(MouseEvent { button: 67, x: 5, y: 8, press: true });
    assert!(v.left_col == 2, "the wheel right stopped at {}", v.left_col);

    // Rows: the keys move the cursor and the view follows; the wheel scrolls without it.
    v.screen_rows(24, 100);
    let room = v.grid_rows;
    v.handle_key(b"\x1b[6~");
    assert!(v.cursor == room, "PgDn moved to row {}, a page is {room}", v.cursor);
    v.handle_key(b"\x1b[F");
    v.screen_rows(24, 100);
    assert!(v.cursor == 39 && v.top == 40 - room, "End: row {}, first drawn {}", v.cursor, v.top);
    v.handle_key(b"\x1b[B");
    assert!(v.cursor == 39, "↓ on the last row moved to {}", v.cursor);
    v.handle_key(b"\x1b[H");
    v.handle_key(b"\x1b[A");
    v.screen_rows(24, 100);
    assert!(v.cursor == 0 && v.top == 0, "Home: row {}, first drawn {}", v.cursor, v.top);
    v.mouse(MouseEvent { button: 65, x: 5, y: 8, press: true });
    v.screen_rows(24, 100);
    assert!(v.top == 3 && v.cursor == 0, "the wheel: first drawn {}, row {}", v.top, v.cursor);
    for _ in 0..40 {
        v.mouse(MouseEvent { button: 65, x: 5, y: 8, press: true });
    }
    v.screen_rows(24, 100);
    assert!(v.top == 40 - room, "the wheel scrolled to {}, past the last page at {}", v.top, 40 - room);
    // The selected row is a bar across the grid.
    v.move_to(5);
    let frame = v.screen_rows(24, 100);
    let (y, _) = db_find(&frame, "r5c02");
    let row = if y > 0 { frame[(y - 1) as usize].clone() } else { String::new() };
    assert!(
        y != 0 && row.starts_with(&format!("{SGR_REV}{SGR_BOLD}")) && plain_width(&row) == 100,
        "the selected row: {row:?}"
    );
}

#[test]
fn database_toolbar_and_editor_mouse() {
    let (mut v, fake) = opened_db_viewer();
    let frame = v.screen_rows(30, 120);
    db_click_on(&mut v, &frame, "Refresh", 0);
    let got = fake.methods();
    assert_eq!(got, ["database.pull", "database.rows"], "a click on Refresh called {got:?}");
    db_click_on(&mut v, &frame, "app.db", 0);
    assert!(
        v.focus == DbFocus::DbMenu && menu_labels(&v).len() == 2,
        "a click on the DB control: focus {:?}",
        v.focus
    );
    // A click on a menu item picks it; a click elsewhere closes the menu.
    let menu = v.menu.as_mut().unwrap();
    let box_ = menu.box_(30, 120);
    let (x, y) = (menu.left + 2, menu.top + 2);
    v.mouse(MouseEvent { button: 0, x, y, press: true });
    assert!(
        !box_.is_empty() && v.selected_db == 1 && v.focus == DbFocus::DbGrid,
        "a click on the second database: database {}",
        v.selected_db
    );
    let frame = v.screen_rows(30, 120);
    db_click_on(&mut v, &frame, "users ▼", 0);
    v.menu.as_mut().unwrap().box_(30, 120);
    v.mouse(MouseEvent { button: 0, x: 100, y: 25, press: true });
    assert!(
        v.focus == DbFocus::DbGrid && v.menu.is_none() && v.table == 0,
        "a click outside the menu: focus {:?}, table {}",
        v.focus,
        v.table
    );
    db_click_on(&mut v, &frame, "Shop ▼", 0);
    assert!(v.focus == DbFocus::DbApps, "a click on the app button didn't open the apps");
    v.handle_key(&[0x1b]);

    // A click in the SQL box gives it the keys, at that cell; Run runs it.
    let frame = v.screen_rows(30, 120);
    let (y, x) = db_find(&frame, "FROM");
    v.mouse(MouseEvent { button: 0, x, y, press: true });
    assert!(
        v.focus == DbFocus::DbEditor && v.sql.col == "SELECT * ".len() as i64,
        "a click in the SQL box: focus {:?}, cursor {}",
        v.focus,
        v.sql.col
    );
    v.handle_key(b"x");
    assert_eq!(v.sql.string(), r#"SELECT * xFROM "users""#, "typing in the box");
    // Alt+Enter breaks the line, and the box grows to three rows.
    v.handle_key(b"\x1b\r");
    v.handle_key(b"\x1b\r");
    v.handle_key(b"\x1b\r");
    v.screen_rows(30, 120);
    assert!(
        v.sql.lines.len() == 4 && v.edit_rows == 3,
        "after three line breaks: {} lines in {} rows",
        v.sql.lines.len(),
        v.edit_rows
    );
    // q is text here, and Ctrl+C copies the selection instead of quitting.
    let (copied, _clipboard) = capture_clipboard();
    assert!(!(v.handle_key(b"q") || v.handle_key(&[0x03])), "a key in the SQL box quit the pane");
    v.handle_key(&[0x01]);
    v.handle_key(&[0x03]);
    let got = db_recv(&copied);
    assert!(got.starts_with("SELECT * x\n\n\nq"), "Ctrl+C copied {got:?}");
    fake.clear();
    let frame = v.screen_rows(30, 120);
    db_click_on(&mut v, &frame, " Run ", 0);
    let c = fake.last("database.query");
    assert!(
        c.params["sql"].as_str().unwrap_or_default().starts_with("SELECT * x\n"),
        "Run sent {:?}",
        c.params
    );
    v.handle_key(&[0x1b]);
    assert!(v.focus == DbFocus::DbGrid && v.handle_key(b"q"), "Esc didn't give the keys back");

    // Help, from the status bar and from the key.
    let frame = v.screen_rows(30, 120);
    db_click_on(&mut v, &frame, "Help", 0);
    assert!(v.focus == DbFocus::DbHelp, "a click on Help didn't open the keys");
    let box_ = keys_box(&v.help_keys(), 30, 120);
    let text = frame_text(&box_);
    assert!(text.contains("Copy JSON") && text.contains("Row details"), "the keys popup:\n{text}");
    v.handle_key(b"?");
    assert!(v.focus == DbFocus::DbGrid, "? didn't close the keys");
    // With no app picked a click on the pane, or Enter, opens the apps.
    let (mut v, _fake) = test_db_viewer(None);
    v.start();
    v.handle_key(&[0x1b]);
    v.screen_rows(30, 120);
    v.mouse(MouseEvent { button: 0, x: 40, y: 15, press: true });
    assert!(v.focus == DbFocus::DbApps, "a click with no app picked didn't open the apps");
    v.handle_key(&[0x1b]);
    v.handle_key(b"\r");
    assert!(v.focus == DbFocus::DbApps, "Enter with no app picked didn't open the apps");
    assert!(v.handle_key(&[0x03]), "Ctrl+C in the apps didn't quit");
}

/// db_nasty is a result whose text tries to break the frame: wide and combining characters,
/// controls, escapes, direction marks, line breaks and a 10,000-character cell.
fn db_nasty() -> DbResultSet {
    let values: Vec<String> = vec![
        "長い値".repeat(3400),
        "\x1b[31mred\x1b[0m \x1b]0;title\x07 \x1b[2J\x1b[H".to_string(),
        "tab\there\r\nline two\u{202e}gnp.exe\u{2066}\u{85}\u{9b}31m".to_string(),
        "x".repeat(10000),
        "e\u{301}\u{301}\u{301} 👩\u{200d}👩\u{200d}👧 🇧🇷 ✓".to_string(),
        String::new(),
        format!(r#"{{"k":"{}"}}"#, "v".repeat(3000)),
    ];
    let mut rs = DbResultSet::default();
    for i in 0..9 {
        let value = &values[i % values.len()];
        // Go cuts the value at 40 bytes, which can split a character: Rust's String can't hold
        // the half character, so it becomes U+FFFD here.
        let head = String::from_utf8_lossy(&value.as_bytes()[..value.len().min(40)]).into_owned();
        rs.columns.push(format!("{head}{i}"));
    }
    for r in 0..30 {
        let row = (0..9)
            .map(|c| if (r + c) % 5 != 4 { Some(values[(r + c) % values.len()].clone()) } else { None })
            .collect();
        rs.rows.push(row);
    }
    rs.rows.push(vec![Some(values[0].clone())]); // rows shorter than the columns
    rs.rows.push(Vec::new());
    rs
}

#[test]
fn database_frames_fit_the_pane() {
    #[allow(clippy::type_complexity)]
    let mut states: Vec<(&str, fn(&mut DbViewer))> = vec![
        ("apps", |v| v.focus = DbFocus::DbApps),
        ("no app", |v| v.app_id = String::new()),
        ("error", |v| {
            (v.result, v.tables, v.err) = (None, Vec::new(), "失敗 \x1b[7m".repeat(200));
        }),
        ("loading", |v| (v.result, v.reading) = (None, true)),
        ("no table", |v| (v.result, v.tables, v.table) = (None, Vec::new(), -1)),
        ("no column", |v| v.result = Some(DbResultSet::default())),
        ("grid", |v| (v.cursor, v.left_col) = (7, 3)),
        ("grid error", |v| v.err = format!("{} {}", "x".repeat(500), "語".repeat(300))),
        ("query", |v| v.table = -1),
        ("fields", |v| (v.cursor, v.detail) = (3, true)),
        ("json", |v| {
            (v.cursor, v.detail, v.tab, v.detail_content.detail_top) = (6, true, DB_TAB_JSON, 4);
        }),
        ("short row", |v| (v.cursor, v.detail) = (30, true)),
        ("empty row", |v| (v.cursor, v.detail, v.tab) = (31, true, DB_TAB_JSON)),
        ("editor", |v| {
            v.focus = DbFocus::DbEditor;
            v.sql.set(&format!("a\nb\u{85}\u{202e}\nc\nd {}", "長".repeat(400)));
        }),
        ("empty box", |v| {
            v.focus = DbFocus::DbEditor;
            v.sql.set("");
        }),
        ("past bounds", |v| {
            (v.cursor, v.top, v.left_col, v.selected_db, v.table, v.detail) = (900, 900, 900, 7, 9, true);
        }),
        ("selection", |v| {
            v.detail = true;
            v.detail_content.dsel =
                DetailSel { on: true, line0: 0, col0: 3, line1: 40, col1: 1 << 20, ..Default::default() };
        }),
    ];
    states.sort_by_key(|(name, _)| *name);
    let name = format!("bad\x1b[41m\u{202e}app{}", "名".repeat(60));
    for (state, set) in &states {
        let (mut v, _fake) = opened_db_viewer();
        v.apps.apps.push(AppEntry { id: name.clone(), name: Some(name.clone()), is_user_app: true });
        v.app_id = name.clone();
        v.device.model = name.clone();
        v.databases = vec![RemoteDb { name: name.clone(), path: name.clone() }, RemoteDb::default()];
        v.tables = vec![
            DbTable { name: name.clone(), row_count: 1 << 40 },
            DbTable { name: String::new(), row_count: -1 },
        ];
        v.set_result(Some(db_nasty()));
        set(&mut v);
        let mut rows = 1;
        while rows <= 60 {
            let mut cols = 1;
            while cols <= 200 {
                let frame = v.screen_rows(rows, cols);
                check_widths(&format!("{state} at {rows}x{cols}"), &frame, rows, cols);
                for (i, row) in frame.iter().enumerate() {
                    let plain = SGR.replace_all(row, "");
                    if plain.contains(['\x1b', '\r', '\n', '\t', '\u{85}', '\u{9b}', '\u{202e}', '\u{2066}'])
                    {
                        panic!("{state} at {rows}x{cols}: row {i} carries a control character: {plain:?}");
                    }
                }
                // The popups over it, and every key and click the pane takes.
                let opens: [fn(&mut DbViewer); 2] = [DbViewer::open_db_menu, DbViewer::open_table_menu];
                for open in opens {
                    open(&mut v);
                    if let Some(menu) = v.menu.as_mut() {
                        let box_ = menu.box_(rows, cols);
                        let first_w = box_.first().map_or(0, |row| plain_width(row));
                        if box_.len() as i64 > rows
                            || (!box_.is_empty() && (first_w > cols || menu.left < 1 || menu.top < 1))
                        {
                            panic!(
                                "{state} at {rows}x{cols}: the menu is {} rows of {first_w} cells at {},{}",
                                box_.len(),
                                menu.left,
                                menu.top
                            );
                        }
                    }
                    (v.menu, v.focus) = (None, DbFocus::DbGrid);
                }
                let box_ = keys_box(&v.help_keys(), rows, cols);
                if box_.len() as i64 > rows || box_.first().is_some_and(|row| plain_width(row) > cols) {
                    panic!("{state} at {rows}x{cols}: the keys popup doesn't fit");
                }
                set(&mut v);
                cols += 1 + cols / 6;
            }
            rows += 1 + rows / 4;
        }
    }

    // At the sizes a pane really has, the rows fit as they are built, without the last cut.
    let (mut v, _fake) = opened_db_viewer();
    v.set_result(Some(db_nasty()));
    for detail in [false, true] {
        v.detail = detail;
        for size in [[24, 80], [30, 100], [40, 160], [60, 200], [12, 50], [8, 30], [50, 61], [20, 44]] {
            let frame = v.frame(size[0], size[1]);
            check_widths(
                &format!("built at {}x{} (detail {detail})", size[0], size[1]),
                &frame,
                size[0],
                size[1],
            );
        }
    }
}

// Keys and clicks anywhere, in any state and at any size, are taken without a panic.
#[test]
fn database_input_never_panics() {
    let (_copied, _clipboard) = capture_clipboard();
    let keys = [
        "\r",
        "\x1b",
        "j",
        "k",
        "h",
        "l",
        "g",
        "G",
        "\t",
        "\x1b[Z",
        "1",
        "2",
        "a",
        "d",
        "t",
        "r",
        "s",
        "/",
        "[",
        "]",
        "p",
        "n",
        "C",
        "?",
        "\x1b[A",
        "\x1b[B",
        "\x1b[C",
        "\x1b[D",
        "\x1b[H",
        "\x1b[F",
        "\x1b[5~",
        "\x1b[6~",
        "\x12",
        "\x1b[13;9u",
        "\x18",
        "\x01",
        "\x7f",
        "x",
        "\x1b\r",
        "\x1b[99;9u",
    ];
    for size in [[1, 1], [2, 3], [5, 12], [12, 40], [24, 80], [60, 200]] {
        let (mut v, fake) = opened_db_viewer();
        v.set_result(Some(db_nasty()));
        for round in 0..3 {
            for (i, key) in keys.iter().enumerate() {
                let i = i as i64;
                v.handle_key(key.as_bytes());
                v.screen_rows(size[0], size[1]);
                for button in [0, 2, 64, 65, 66, 67, 68, 69, MOUSE_DRAG, 3] {
                    let (x, y) = (1 + (i * 7 + button) % size[1], 1 + (i * 3 + round) % size[0]);
                    v.mouse(MouseEvent { button, x, y, press: true });
                    v.mouse(MouseEvent { button, x: x + 1, y, press: false });
                    v.screen_rows(size[0], size[1]);
                }
                if let Some(menu) = v.menu.as_mut() {
                    menu.box_(size[0], size[1]);
                }
            }
            // The next round with no result, then with nothing at all.
            if round == 0 {
                v.result = None;
            } else {
                fake.set_err("database.rows", "failed");
                fake.set_err("database.pull", "failed");
                (v.databases, v.tables, v.selected_db, v.table) = (Vec::new(), Vec::new(), -1, -1);
            }
        }
    }
}

#[test]
fn database_device_option() {
    let titles =
        |d: Device| -> Vec<String> { options_for(&d, MODE_AGENT).into_iter().map(|o| o.title).collect() };
    for (platform, want) in [
        ("android", vec!["Start Logcat", "Inspect Network (Agent HTTP)", "Browse Database"]),
        ("iosSimulator", vec!["Start Logcat", "Inspect Network (Agent HTTP)", "Browse Database"]),
        ("iosDevice", vec!["Start Logcat", "Browse Database"]),
    ] {
        let got = titles(Device {
            id: "d".into(),
            platform: platform.into(),
            state: "connected".into(),
            ..Default::default()
        });
        assert_eq!(got, want, "{platform} offers {got:?}, want {want:?}");
    }
    let options = options_for(&Device { platform: "android".into(), ..Default::default() }, MODE_AGENT);
    let last = options.last().unwrap();
    assert!(
        last.entrypoint == "database" && last.tab == "Jaca database - ",
        "the database option is {last:?}"
    );
    let got = db_table_query(r#"a"b"#);
    assert_eq!(got, r#"SELECT * FROM "a""b""#, "the table's statement: {got}");
}

/// str_ptr is Go's strPtr: a cell that is there.
fn str_ptr(s: &str) -> Option<String> {
    Some(s.to_string())
}

// The values are checked against what the app writes: Swift's Int and Double round trips for
// a plain value, and JSONSerialization's pretty printing (read off Foundation itself) for a
// value that is a JSON object or array.
#[test]
fn database_json_value() {
    let nested = |foundation: &str| foundation.replace('\n', "\n  ");
    let cases: Vec<(String, String)> = vec![
        // Integers and doubles stay unquoted when their text round-trips.
        ("1".into(), "1".into()),
        ("0".into(), "0".into()),
        ("-42".into(), "-42".into()),
        ("9223372036854775807".into(), "9223372036854775807".into()),
        ("1.0".into(), "1.0".into()),
        ("1.5".into(), "1.5".into()),
        ("-0.25".into(), "-0.25".into()),
        ("0.1".into(), "0.1".into()),
        ("100000.0".into(), "100000.0".into()),
        ("0.0001".into(), "0.0001".into()),
        ("0.0".into(), "0.0".into()),
        ("-0.0".into(), "-0.0".into()),
        ("1e-05".into(), "1e-05".into()),
        ("1.5e-07".into(), "1.5e-07".into()),
        ("1e+20".into(), "1e+20".into()),
        ("1.7976931348623157e+308".into(), "1.7976931348623157e+308".into()),
        ("5e-324".into(), "5e-324".into()),
        ("nan".into(), "nan".into()),
        ("inf".into(), "inf".into()),
        ("-inf".into(), "-inf".into()),
        // Anything else is a string.
        ("01".into(), r#""01""#.into()),
        ("1e5".into(), r#""1e5""#.into()),
        ("1E5".into(), r#""1E5""#.into()),
        ("+1".into(), r#""+1""#.into()),
        ("-0".into(), r#""-0""#.into()),
        (" 1".into(), r#"" 1""#.into()),
        ("1 ".into(), r#""1 ""#.into()),
        ("1.".into(), r#""1.""#.into()),
        (".5".into(), r#"".5""#.into()),
        ("1.50".into(), r#""1.50""#.into()),
        ("100000".into(), "100000".into()),
        ("1e+5".into(), r#""1e+5""#.into()),
        ("0x10".into(), r#""0x10""#.into()),
        ("1_000".into(), r#""1_000""#.into()),
        ("9223372036854775808".into(), r#""9223372036854775808""#.into()),
        ("NaN".into(), r#""NaN""#.into()),
        ("Infinity".into(), r#""Infinity""#.into()),
        ("0.00001".into(), r#""0.00001""#.into()),
        ("1e+15".into(), r#""1e+15""#.into()),
        ("1000000000000000.0".into(), r#""1000000000000000.0""#.into()),
        ("1e+16".into(), r#""1e+16""#.into()),
        ("".into(), r#""""#.into()),
        ("text".into(), r#""text""#.into()),
        ("true".into(), r#""true""#.into()),
        ("null".into(), r#""null""#.into()),
        // The app's escaping: the backslash, the quote, the line break and the tab.
        ("say \"hi\"".into(), r#""say \"hi\"""#.into()),
        ("a\nb".into(), r#""a\nb""#.into()),
        ("a\tb".into(), r#""a\tb""#.into()),
        (r"C:\dir".into(), r#""C:\\dir""#.into()),
        ("a\rb/c".into(), "\"a\rb/c\"".into()),
        ("a\\\"\n\tb".into(), r#""a\\\"\n\tb""#.into()),
        ("\u{e9}\u{1F600}".into(), "\"\u{e9}\u{1F600}\"".into()),
        // Nested JSON: Foundation's output with the app's indent after each of its line breaks.
        (
            r#"{"b":1,"a":[1,2,{"x":null}],"c":{}, "d":[], "e":true,"f":false}"#.into(),
            nested("{\n  \"a\" : [\n    1,\n    2,\n    {\n      \"x\" : null\n    }\n  ],\n  \"b\" : 1,\n  \"c\" : {\n\n  },\n  \"d\" : [\n\n  ],\n  \"e\" : true,\n  \"f\" : false\n}"),
        ),
        ("[]".into(), "[\n  \n  ]".into()),
        ("{}".into(), "{\n  \n  }".into()),
        ("[[]]".into(), nested("[\n  [\n\n  ]\n]")),
        ("[{}]".into(), nested("[\n  {\n\n  }\n]")),
        (" [1]".into(), nested("[\n  1\n]")),
        ("\t[1] \n".into(), nested("[\n  1\n]")),
        ("[1,]".into(), nested("[\n  1\n]")),
        ("\r\n[1]".into(), "\"\r\\n[1]\"".into()),
        (r#"{"a":2,"b":3,"a":1,}"#.into(), nested("{\n  \"a\" : 2,\n  \"b\" : 3\n}")),
        (
            "[\"a/b\",\"q\\\"q\",\"nl\\n\",\"\x5cu0001\x5cu001f\",\"\x5cu00e9\x5cud83d\x5cude00\"]".into(),
            nested("[\n  \"a\\/b\",\n  \"q\\\"q\",\n  \"nl\\n\",\n  \"\x5cu0001\x5cu001f\",\n  \"\u{e9}\u{1F600}\"\n]"),
        ),
        (
            "[1.0, 1.5, 0.1, 1e2, 1e20, -0, -0.0, 0.0001, 1E-7, 1.10, 4.35, 1e22, 1e23, 5e-324]".into(),
            nested("[\n  1,\n  1.5,\n  0.10000000000000001,\n  100,\n  1e+20,\n  0,\n  -0,\n  0.0001,\n  9.9999999999999995e-08,\n  1.1000000000000001,\n  4.3499999999999996,\n  1e+22,\n  9.9999999999999992e+22,\n  4.9406564584124654e-324\n]"),
        ),
        (
            "[12345678901234567890, -9223372036854775809, 123456789012345678901234567890, 3.14159265358979323846, 0.30000000000000000000, 1.23456789012345678901e5, 123456789012345678e3, 12345678901234567e3, 0.000000000000000001, 340282366920938463463374607431768211456, -0.000000000000000000]".into(),
            nested("[\n  12345678901234567890,\n  -9223372036854775809,\n  123456789012345678901234567890,\n  3.14159265358979323846,\n  0.3,\n  123456.789012345678901,\n  123456789012345678000,\n  1.2345678901234567e+19,\n  0.000000000000000001,\n  340282366920938463463374607431768211450,\n  0\n]"),
        ),
        (
            r#"{"UserName":1,"userId":2,"user_id":3,"ID":4,"id":5,"createdAt":6,"created_at":7}"#.into(),
            nested("{\n  \"created_at\" : 7,\n  \"createdAt\" : 6,\n  \"id\" : 5,\n  \"ID\" : 4,\n  \"user_id\" : 3,\n  \"userId\" : 2,\n  \"UserName\" : 1\n}"),
        ),
        // What Foundation doesn't read as an object or an array stays a string.
        ("[1] x".into(), r#""[1] x""#.into()),
        ("\n[1]".into(), r#""\n[1]""#.into()),
        ("[01]".into(), r#""[01]""#.into()),
        ("[,1]".into(), r#""[,1]""#.into()),
        ("[1,,2]".into(), r#""[1,,2]""#.into()),
        ("{a:1}".into(), r#""{a:1}""#.into()),
        ("[NaN]".into(), r#""[NaN]""#.into()),
        ("[1e400]".into(), r#""[1e400]""#.into()),
        ("[\"\x5cud83d\"]".into(), "\"[\\\"\\\x5cud83d\\\"]\"".into()),
        ("[\"a\tb\"]".into(), r#""[\"a\tb\"]""#.into()),
        ("[1".into(), r#""[1""#.into()),
        (r#"{"a":1}{}"#.into(), r#""{\"a\":1}{}""#.into()),
        ("[tru]".into(), r#""[tru]""#.into()),
        ("[1.]".into(), r#""[1.]""#.into()),
        ("[1.0000000000000000000e-110]".into(), r#""[1.0000000000000000000e-110]""#.into()),
        (r#""text""#.into(), r#""\"text\"""#.into()),
        (format!("{}{}", "[".repeat(514), "]".repeat(514)), format!("\"{}{}\"", "[".repeat(514), "]".repeat(514))),
        (
            format!("{}1{}", r#"{"a":"#.repeat(513), "}".repeat(513)),
            format!("\"{}1{}\"", r#"{\"a\":"#.repeat(513), "}".repeat(513)),
        ),
    ];
    for (value, want) in &cases {
        let got = db_json_value(Some(value), "  ");
        assert_eq!(&got, want, "{value:?}:\n got {got:?}\nwant {want:?}");
    }
    let got = db_json_value(None, "  ");
    assert_eq!(got, "null", "NULL is {got:?}");
    // The deepest nesting Foundation reads: 513 arrays, or 512 objects around a value.
    for deep in [
        format!("{}{}", "[".repeat(513), "]".repeat(513)),
        format!("{}1{}", r#"{"a":"#.repeat(512), "}".repeat(512)),
    ] {
        let got = db_json_value(Some(&deep), "  ");
        assert!(!got.starts_with('"'), "{}… was not embedded", &deep[..20]);
    }
}

#[test]
fn database_row_json() {
    let columns: Vec<String> =
        ["z", "a", r#"q"uote"#, "nested", "none"].iter().map(|s| s.to_string()).collect();
    let row = vec![str_ptr("1"), str_ptr("x"), str_ptr("1.0"), str_ptr(r#"{"k":[]}"#), None];
    // The app indents the nested value by putting two spaces after each of its line breaks,
    // the one of an empty array's blank line too.
    let want = "{\n  \"z\": 1,\n  \"a\": \"x\",\n  \"q\\\"uote\": 1.0,\n  \"nested\": {\n    \"k\" : [\n  \n    ]\n  },\n  \"none\": null\n}";
    let got = db_row_json(&columns, &row);
    assert_eq!(got, want, "got:\n{got}\nwant:\n{want}");
    let got = db_row_json(&[], &[]);
    assert_eq!(got, "{\n}", "no columns: {got:?}");
    // A row shorter than its columns ends where it ends; one longer has no name for the rest.
    let got = db_row_json(&columns, &row[..1]);
    assert_eq!(got, "{\n  \"z\": 1\n}", "a short row: {got:?}");
    let got = db_row_json(&columns[..1], &row);
    assert_eq!(got, "{\n  \"z\": 1\n}", "a long row: {got:?}");
}

// 79901738315358.62 is exactly 79901738315358.625: Go's shortest digits break the tie to
// even, so ".62" round-trips and ".63" does not.
#[test]
fn database_swift_double_tie_to_even() {
    assert!(db_is_swift_double("79901738315358.62"));
    assert!(!db_is_swift_double("79901738315358.63"));
    assert_eq!(db_json_value(Some("79901738315358.62"), "  "), "79901738315358.62");
    assert_eq!(db_json_value(Some("79901738315358.63"), "  "), "\"79901738315358.63\"");
}

// The order JSONSerialization's .sortedKeys gave for these keys.
#[test]
fn database_json_key_order() {
    let wants: Vec<Vec<String>> = vec![
        [
            "", " ", "_", "1", "2", "10", "a", "A", "a2", "a9", "a10", "ab", "aB", "Ab", "b", "B", "e", "é",
            "z", "Z",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789aAbBcCyYzZ".chars().map(|c| c.to_string()).collect(),
        [
            "-1", "-2", "😀", "1", "01", "001", "1.5", "1.10", "1a", "1A", "ä", "a a", "a_a", "a-a", "a.a",
            "a1", "a01", "A1", "aa", "ad", "ae", "Æ", "af", "e", "E", "é", "É", "ea", "éa", "ss", "ß", "st",
            "x1.5", "x1.10", "zz", "日本",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        ["created_at", "createdAt", "id", "ID", "user_id", "userId", "UserName"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        ["a", "A", "á", "ä", "Ä", "a b", "a1", "ä1", "ab", "Ab", "äb", "b"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        ["x 9", "x-9", "x9", "x09", "X9", "x9.5", "x9a", "x10", "x10a"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
    ];
    for want in wants {
        let mut got = want.clone();
        got.sort();
        got.reverse();
        got.sort_by(|a, b| {
            if foundation_key_less(a, b) {
                std::cmp::Ordering::Less
            } else if foundation_key_less(b, a) {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        });
        assert_eq!(got, want, "sorted:\n got {got:?}\nwant {want:?}");
    }
}

#[test]
fn database_cell_text() {
    let cases: Vec<(String, i64, &str)> = vec![
        ("short".into(), 8, "short   "),
        ("exactly8".into(), 8, "exactly8"),
        ("more than eight".into(), 8, "more th…"),
        ("".into(), 3, "   "),
        ("a\tb\nc".into(), 10, "a    bc   "),
        ("\x1b[31mred".into(), 5, "red  "),
        ("日本語日本語".into(), 5, "日本…"),
        ("日".into(), 1, "…"),
        ("x".into(), 0, ""),
        (format!("{}end", "\x1b[0m".repeat(4000)), 6, "…     "),
    ];
    for (value, w, want) in cases {
        let got = db_cell_text(&value, w);
        let head: String = value.chars().take(20).collect();
        assert!(got == want && cell_width(&got) == w.max(0), "{head:?} in {w} cells: {got:?}");
    }
    // A huge value is not read past its start.
    let huge = "x".repeat(10000);
    let got = db_cell_text(&huge, 24);
    assert_eq!(got, format!("{}…", "x".repeat(23)), "a 10,000-character cell: {got:?}");
}

/// gone_viewer_open opens a session from a viewer on a running pane, drops the viewer before the
/// open answers (a back replaced it), then lets database.open answer, ok or with an error. It
/// returns the pane, how long the loop took to handle the reply, and the database.close calls
/// with the thread each ran on.
fn gone_viewer_open(open_ok: bool) -> (Pane, Duration, Arc<Mutex<Vec<std::thread::ThreadId>>>) {
    let p = Pane::new(Client::closed_client());
    let device = Device { id: "emulator-5554".into(), platform: "android".into(), ..Default::default() };
    let v = make_db_viewer(&p, device, None);
    let closes = Arc::new(Mutex::new(Vec::new()));
    let (release_tx, release_rx) = crossbeam_channel::bounded::<()>(1);
    let c = Arc::clone(&closes);
    v.borrow_mut().calls.call = Arc::new(move |method: &str, _params: Value, _timeout: Duration| {
        match method {
            "database.open" => {
                let _ = release_rx.recv();
                if open_ok { Ok(Some(raw_json(r#"{"existed":false}"#))) } else { Err("open failed".into()) }
            }
            "database.close" => {
                std::thread::sleep(Duration::from_millis(500)); // a slow jacad
                lock(&c).push(std::thread::current().id());
                Ok(Some(raw_json("true")))
            }
            _ => Err("no reply".into()),
        }
    });
    v.borrow_mut().open();
    drop(v);
    release_tx.send(()).unwrap();
    let start = std::time::Instant::now();
    assert!(p.run_next(Duration::from_secs(5)), "the open never answered");
    (p, start.elapsed(), closes)
}

#[test]
fn db_open_reply_to_gone_viewer_closes_off_the_loop() {
    let (_p, took, closes) = gone_viewer_open(true);
    assert!(took < Duration::from_millis(250), "the loop blocked {took:?} on the reply");
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while lock(&closes).is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let closes = lock(&closes).clone();
    assert_eq!(closes.len(), 1, "the opened session was not closed once: {closes:?}");
    assert_ne!(closes[0], std::thread::current().id(), "the close ran on the loop");
}

#[test]
fn db_failed_open_reply_to_gone_viewer_closes_nothing() {
    let (_p, took, closes) = gone_viewer_open(false);
    assert!(took < Duration::from_millis(250), "the loop blocked {took:?} on the reply");
    std::thread::sleep(Duration::from_millis(700));
    assert!(lock(&closes).is_empty(), "a failed open was closed");
}

/// Go's unicode tables are at Unicode 17: U+16EBB is a letter and U+1ACF is a mark there,
/// so the key order and the read-only check follow Go (outputs taken from the Go build).
#[test]
fn test_db_unicode17_letters_and_marks() {
    let got = db_json_value(Some("{\"a\":1,\"\u{16EBB}\":2}"), "");
    assert_eq!(got, "{\n  \"a\" : 1,\n  \"\u{16EBB}\" : 2\n}");
    assert!(!db_is_read_only("select\u{1ACF} 1"));
    assert!(!db_is_read_only("select\u{0300} 1"));
    assert!(db_is_read_only("select 1"));
}

/// A raw 0xFF byte in JACA_HERDR_DEVICE reads as U+FFFD, as with os.Getenv and json.Unmarshal in
/// Go: the viewer opens for the device instead of the picker.
#[test]
fn test_device_from_env_bytes_invalid_utf8() {
    let d = device_from_env_bytes(b"{\"id\":\"emulator-5554\",\"model\":\"Pixel\xff\"}").expect("device");
    assert_eq!(d.id, "emulator-5554");
    assert_eq!(d.model, "Pixel\u{FFFD}");
    assert!(device_from_env_bytes(b"").is_none());
    assert!(device_from_env_bytes(b"{\"model\":\"Pixel\"}").is_none());
}
