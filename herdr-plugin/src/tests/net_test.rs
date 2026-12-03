//! Port of net_test.go.

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::time::Duration;

use super::*;
use crate::*;

/// NetFixture is the viewer test_net_viewer builds, with the environment it set for the test:
/// dropping it puts JACA_OVERRIDES_DIR back, as Go's t.Setenv does when the test ends. It derefs
/// to the viewer, so a test uses it as a Go test uses the *netViewer (`v.handle_key(b"j")`,
/// `v.visible`, `v.p = Pane::quit_with(c)`); `&mut v.v` (or `&mut *v`) is the viewer itself.
pub struct NetFixture {
    pub v: NetViewer,
    _env: EnvGuard,
}

impl Deref for NetFixture {
    type Target = NetViewer;

    fn deref(&self) -> &NetViewer {
        &self.v
    }
}

impl DerefMut for NetFixture {
    fn deref_mut(&mut self) -> &mut NetViewer {
        &mut self.v
    }
}

/// test_net_viewer is a viewer on a pane that has quit (posted results are dropped), holding three
/// captured requests and one saved rule that matches the second.
pub fn test_net_viewer() -> NetFixture {
    let env = EnvGuard::set("JACA_OVERRIDES_DIR", &test_temp_dir().to_string_lossy());
    let mut v = NetViewer {
        p: Pane::quit_pane(),
        device: Device {
            id: "emulator-5554".into(),
            platform: "android".into(),
            model: "Pixel 8".into(),
            ..Default::default()
        },
        id: new_uuid(),
        mode: MODE_AGENT.to_string(),
        opened: true,
        ..Default::default()
    };
    let txns: Vec<NetTransaction> = unmarshal(
        r#"[
		{"id":"A","method":"GET","url":"https://api.example.com/users/42?expand=1","host":"api.example.com","scheme":"https",
		 "startedAt":"2026-10-06T12:00:01.250Z","finishedAt":"2026-10-06T12:00:01.480Z","responseReceivedAt":"2026-10-06T12:00:01.470Z",
		 "statusCode":200,"responseContentType":"application/json","requestBytes":0,"responseBytes":17,
		 "requestHeaders":[{"name":"Accept","value":"application/json"}],
		 "responseHeaders":[{"name":"Content-Type","value":"application/json"},{"name":"X-Jaca-App","value":"hidden"}],"httpStack":"okhttp3"},
		{"id":"B","method":"POST","url":"https://auth.example.com/login","host":"auth.example.com","scheme":"https",
		 "startedAt":"2026-10-06T12:00:02.000Z","finishedAt":"2026-10-06T12:00:02.100Z","statusCode":401,"requestBytes":12,"responseBytes":0},
		{"id":"C","method":"GET","url":"https://cdn.example.com/a.png","host":"cdn.example.com","scheme":"https",
		 "startedAt":"2026-10-06T12:00:03.000Z","requestBytes":0,"responseBytes":0}
	]"#,
    )
    .unwrap();
    v.upsert(&txns);
    let mut rule = new_override_rule();
    (rule.name, rule.matcher.pattern, rule.routed_hosts) = (
        "Login stub".to_string(),
        "https://auth.example.com/login".to_string(),
        vec!["auth.example.com".to_string()],
    );
    let hit_counts = HashMap::from([(rule.id.clone(), 3)]);
    v.set_overrides(OverridesState {
        rules: vec![rule],
        master_enabled: true,
        hit_counts,
        ..Default::default()
    });
    v.state = NetState {
        is_running: true,
        has_running_source: true,
        has_selected_mode: true,
        target_package: "com.example.app".to_string(),
        intercept_wired: true,
        intercept_capabilities: CAP_DESKTOP_TERMINATED,
        ..Default::default()
    };
    NetFixture { v, _env: env }
}

pub fn plain_width(s: &str) -> i64 {
    cell_width(&SGR.replace_all(s, ""))
}

/// int_ptr is Go's intPtr: a status code that is there.
pub fn int_ptr(n: i64) -> Option<i64> {
    Some(n)
}

/// recv_copied is Go's `<-copied`, failing the test instead of waiting forever.
fn recv_copied(copied: &crossbeam_channel::Receiver<String>) -> String {
    copied.recv_timeout(Duration::from_secs(2)).expect("nothing was copied")
}

fn txn(id: &str, method: &str, url: &str, host: &str, status: Option<i64>) -> NetTransaction {
    NetTransaction {
        id: id.into(),
        method: method.into(),
        url: url.into(),
        host: host.into(),
        status_code: status,
        ..Default::default()
    }
}

fn params(got: &serde_json::Map<String, serde_json::Value>) -> serde_json::Value {
    got.get("params").cloned().unwrap_or(serde_json::Value::Null)
}

fn method(got: &serde_json::Map<String, serde_json::Value>) -> String {
    got.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string()
}

#[test]
fn net_list_filter_and_selection() {
    let mut v = test_net_viewer();
    assert_eq!(v.visible.len(), 3, "{} requests visible, want 3", v.visible.len());
    // An update for a known id replaces it in place; the order stays the arrival order.
    v.upsert(&[txn("C", "GET", "https://cdn.example.com/a.png", "cdn.example.com", int_ptr(304))]);
    assert!(
        v.txns.len() == 3 && v.txns[2].status_text() == "304",
        "after an update: {} requests, the third reads {:?}",
        v.txns.len(),
        v.txns[2].status_text()
    );
    v.filter.set("AUTH");
    v.refilter();
    assert!(
        v.visible.len() == 1 && v.txns[v.visible[0] as usize].id == "B",
        "filter by host kept {:?}",
        v.visible
    );
    v.filter.set("post");
    v.refilter();
    assert_eq!(v.visible.len(), 1, "filter by method kept {}", v.visible.len());
    v.filter.set("");
    v.refilter();
    v.handle_key(b"j");
    v.handle_key(b"j");
    assert_eq!(v.selected_id, "B", "two steps down selected {:?}, want B", v.selected_id);
    v.handle_key(b"\r");
    assert!(v.detail, "Enter didn't open the detail pane");
    v.handle_key(b"\t");
    assert_eq!(v.tab, TAB_HEADERS, "Tab moved to tab {}", v.tab);
    v.handle_key(&[0x1b]);
    assert!(!v.detail, "Esc didn't close the detail pane");
}

// Every row of the list and of the detail pane is exactly its column's width, at any size.
#[test]
fn net_columns_fill_their_width() {
    let mut v = test_net_viewer();
    (v.selected_id, v.detail) = ("A".into(), true);
    v.bodies.insert(
        "A".into(),
        NetBodies { response: br#"{"name":"Ada","tags":["x","y"]}"#.to_vec(), ..Default::default() },
    );
    let mut w = 1;
    while w <= 160 {
        for (i, row) in v.list_column(w, 12).iter().enumerate() {
            let got = plain_width(row);
            assert_eq!(got, w, "list row {i} is {got} cells in a {w}-cell column");
        }
        for tab in 0..NET_TABS.len() as i64 {
            v.tab = tab;
            for (i, row) in v.detail_column(w, 12).iter().enumerate() {
                let got = plain_width(row);
                assert!(
                    got == w || got == 0,
                    "detail row {i} (tab {tab}) is {got} cells in a {w}-cell column"
                );
            }
        }
        for row in v.toolbar(w, 3) {
            let got = plain_width(&row);
            assert!(got <= w, "toolbar is {got} cells in a {w}-cell pane");
        }
        let got = plain_width(&v.status_bar(w));
        assert!(got <= w, "status bar is {got} cells in a {w}-cell pane");
        w += 3;
    }
}

#[test]
fn net_detail_content() {
    let mut v = test_net_viewer();
    (v.selected_id, v.detail) = ("A".into(), true);
    v.bodies.insert("A".into(), NetBodies { response: br#"{"b":1,"a":2}"#.to_vec(), ..Default::default() });
    let mut text = |tab: i64| -> String {
        v.tab = tab;
        let (lines, _) = v.detail_lines(&v.txns[0], 80);
        SGR.replace_all(&lines.join("\n"), "").into_owned()
    };
    let got = text(TAB_OVERVIEW);
    assert!(
        got.contains("URL")
            && got.contains("https://api.example.com/users/42?expand=1")
            && got.contains("RESPONSE SIZE"),
        "overview: {got:?}"
    );
    let got = text(TAB_HEADERS);
    assert!(
        got.contains("REQUEST HEADERS")
            && got.contains("Copy Response Headers")
            && !got.contains("X-Jaca-App"),
        "headers: {got:?}"
    );
    let got = text(TAB_REQUEST);
    assert_eq!(got, "No body.", "request body: {got:?}");
    // JSON is shown pretty-printed with sorted keys, under the Copy button.
    let got = text(TAB_RESPONSE);
    assert!(
        got.trim_start_matches(' ').starts_with("Copy \n\n{")
            && got.find(r#""a""#).map_or(-1, |i| i as i64) <= got.find(r#""b""#).map_or(-1, |i| i as i64),
        "response body: {got:?}"
    );
    let got = text(TAB_TIMING);
    assert!(got.contains("TIME TO FIRST BYTE") && got.contains("220 ms"), "timing: {got:?}");
}

// The request menu is the app's: its first item depends on whether a rule already answers it.
#[test]
fn net_row_menu() {
    let mut v = test_net_viewer();
    let labels = |v: &mut NetViewer, id: &str| -> Vec<String> {
        let t = v.txns[v.index[id] as usize].clone();
        v.open_row_menu(&t, 5, 5);
        v.menu.as_ref().unwrap().items.iter().map(|it| it.label.clone()).collect()
    };
    let want = [
        "Override response…",
        "",
        "Copy as cURL",
        "Copy URL",
        "Copy response body",
        "",
        "Filter by this host",
    ];
    let got = labels(&mut v.v, "A");
    assert_eq!(got, want, "menu for an unmatched request: {got:?}");
    let want = [
        "Edit override “Login stub”",
        "Add another override…",
        "",
        "Copy as cURL",
        "Copy URL",
        "Copy response body",
        "",
        "Filter by this host",
    ];
    let got = labels(&mut v.v, "B");
    assert_eq!(got, want, "menu for a matched request: {got:?}");
    let act = v.menu.as_ref().unwrap().items.last().unwrap().act.clone().unwrap();
    act(&mut v.v);
    assert!(
        v.filter.string() == "auth.example.com" && v.visible.len() == 1,
        "Filter by this host left filter {:?}, {} visible",
        v.filter.string(),
        v.visible.len()
    );
    let b = v.badge(&v.txns[1]);
    assert!(b.kind == "willApply" && b.text == "Login stub", "badge for a matched request: {b:?}");
    let b = v.badge(&v.txns[0]);
    assert_eq!(b.kind, "", "badge for an unmatched request: {b:?}");
}

// Shift+O on a request opens the editor filled from it, and saving builds the rule the app would.
#[test]
fn override_a_request() {
    let mut v = test_net_viewer();
    v.selected_id = "A".into();
    v.bodies.insert("A".into(), NetBodies { response: br#"{"name":"Ada"}"#.to_vec(), ..Default::default() });
    v.handle_key(b"O");
    {
        let d = v.ovui.draft.as_ref();
        assert!(
            v.focus == NetFocus::NetEditor && d.is_some_and(|d| d.is_new),
            "Shift+O left focus {:?}, draft {}",
            v.focus,
            d.is_some()
        );
        let d = d.unwrap();
        assert!(
            d.name.string() == "GET 42"
                && d.match_.string() == "https://api.example.com/users/42"
                && d.methods.get("GET").copied().unwrap_or(false)
                && d.respond
                && d.status.string() == "200",
            "seeded draft: name {:?} match {:?} methods {:?} respond {} status {:?}",
            d.name.string(),
            d.match_.string(),
            d.methods,
            d.respond,
            d.status.string()
        );
        assert!(d.body.string().contains(r#""name": "Ada""#), "seeded body {:?}", d.body.string());
        assert_eq!(d.blocked(), "", "a seeded rule can't be saved: {:?}", d.blocked());
        let rule = d.build().unwrap();
        assert!(
            rule.action.kind == "respond"
                && rule.action.respond.status_code == 200
                && rule.routed_hosts == ["api.example.com"]
                && rule.matcher.methods == ["GET"]
                && rule.action.respond.body.kind == "inline",
            "built rule: {rule:?}"
        );
    }
    // On a request a rule already answers, Shift+O edits that rule.
    v.close_editor();
    v.selected_id = "B".into();
    v.handle_key(b"O");
    let d = v.ovui.draft.as_ref();
    assert!(
        d.is_some_and(|d| !d.is_new && d.name.string() == "Login stub"),
        "Shift+O on a matched request opened {:?}",
        d.map(|d| d.name.string())
    );
}

#[test]
fn rule_draft_validation_and_action() {
    let mut v = test_net_viewer();
    v.open_editor(blank_rule(""), true, "");
    {
        let d = v.ovui.draft.as_mut().unwrap();
        let got = d.blocked();
        assert_eq!(got, "Enter a URL or pattern to match.", "blank rule: {got:?}");
        d.match_.set("https://*.example.com/v1/**");
        let got = d.blocked();
        assert_eq!(got, "Add at least one host to route.", "a pattern with no literal host: {got:?}");
        d.hosts.set(" API.example.com, , auth.example.com ");
        d.sync = routed_hosts_after_user_edit(&d.parsed_hosts());
        let got = d.routed_hosts();
        assert!(
            d.blocked().is_empty() && got == ["api.example.com", "auth.example.com"],
            "typed hosts: {got:?}, blocked {:?}",
            d.blocked()
        );
        d.kind = "regex".into();
        d.match_.set("https://api\\.example\\.com/(");
        let got = d.blocked();
        assert_eq!(got, "Fix the pattern to save.", "a broken regex: {got:?}");
    }
    // Switching a fresh "Don't send" rule to "Send and override" drops its untouched defaults, so
    // the real response's status and headers show through, and merges headers.
    v.open_editor(blank_rule("api.example.com"), true, "");
    let d = v.ovui.draft.as_mut().unwrap();
    d.set_respond(false);
    let rule = d.build().unwrap();
    let edit = &rule.action.edit;
    assert!(
        rule.action.kind == "editResponse"
            && edit.status_code.is_none()
            && edit.headers.is_empty()
            && edit.header_mode == "merge"
            && edit.body.is_none(),
        "send-and-override from defaults: {edit:?}"
    );
    // A blank name becomes the pattern; a long body goes to a blob file.
    d.name.set("  ");
    d.set_respond(true);
    d.body.set(&"x".repeat(5000));
    let rule = d.build().unwrap();
    assert!(
        rule.name == "https://api.example.com/" && rule.action.respond.body.kind == "blob",
        "name {:?}, body kind {:?}",
        rule.name,
        rule.action.respond.body.kind
    );
    let text = load_body_text(&rule.action.respond.body).unwrap_or_default();
    assert_eq!(text.len(), 5000, "the blob holds {} bytes", text.len());
}

// The override popups keep one width on every row and fit the pane.
#[test]
fn override_popups_fit() {
    let mut v = test_net_viewer();
    let check = |v: &mut NetViewer, name: &str| {
        for size in [[40, 160], [30, 100], [24, 80], [60, 220]] {
            let (box_, _, _) = v.overrides_box(size[0], size[1]);
            assert!(!box_.is_empty(), "{name}: no popup at {}x{}", size[0], size[1]);
            assert!(box_.len() as i64 <= size[0], "{name}: {} rows in a {}-row pane", box_.len(), size[0]);
            for (i, row) in box_.iter().enumerate() {
                let w = plain_width(row);
                assert!(
                    w == plain_width(&box_[0]) && w <= size[1],
                    "{name} at {}x{}: row {i} is {w} cells, the border {}",
                    size[0],
                    size[1],
                    plain_width(&box_[0])
                );
            }
        }
    };
    v.open_overrides_list();
    check(&mut v.v, "list");
    let got =
        SGR.replace_all(&v.list_box(40, 160).map(|b| b.rows.join("\n")).unwrap_or_default(), "").into_owned();
    assert!(
        got.contains("Login stub") && got.contains("3×"),
        "the list doesn't show the rule and its hit count: {got:?}"
    );
    let rule = v.overrides.rules[0].clone();
    v.open_editor(rule, false, "");
    check(&mut v.v, "editor");
    v.ovui.draft.as_mut().unwrap().headers_tab = true;
    check(&mut v.v, "editor headers");
}

// An editor cut to fit a short pane keeps its click targets on the rows that show them: Save is
// clicked where it is drawn, and no target sits below the box.
#[test]
fn cut_editor_keeps_its_click_targets() {
    let mut v = test_net_viewer();
    let rule = v.overrides.rules[0].clone();
    v.open_editor(rule, false, "");
    for size in [[16, 80], [20, 80]] {
        let (box_, _, _) = v.overrides_box(size[0], size[1]);
        assert!(
            !box_.is_empty() && box_.len() as i64 <= size[0],
            "at {}x{} the editor is {} rows",
            size[0],
            size[1],
            box_.len()
        );
        let mut save_row = -1;
        for (i, row) in box_.iter().enumerate() {
            if strip_sgr(row).contains("  Save  ") {
                save_row = i as i64;
            }
        }
        assert!(save_row >= 0, "at {}x{} the editor draws no Save", size[0], size[1]);
        let mut on_save = false;
        for h in &v.ovui.hits {
            assert!(
                h.row < box_.len() as i64,
                "at {}x{} a click target is on row {} of a {}-row box",
                size[0],
                size[1],
                h.row,
                box_.len()
            );
            if h.row == save_row && h.x1 >= plain_width(&box_[save_row as usize]) - 4 {
                on_save = true;
            }
        }
        assert!(on_save, "at {}x{} no click target is on Save's row {save_row}", size[0], size[1]);
    }
}

#[test]
fn text_area() {
    let mut a = TextArea::default();
    a.set("ab\ncd");
    let steps = [
        ("X", "Xab\ncd"),
        ("\x1b[B", "Xab\ncd"),
        ("\x1b[F", "Xab\ncd"),
        ("!", "Xab\ncd!"),
        ("\r", "Xab\ncd!\n"),
        ("e\nf", "Xab\ncd!\ne\nf"),
        ("\x7f", "Xab\ncd!\ne\n"),
        ("\x7f", "Xab\ncd!\ne"),
        ("\x1b[H", "Xab\ncd!\ne"),
        ("\x7f", "Xab\ncd!e"),
        ("\x1b[3~", "Xab\ncd!"),
    ];
    for (i, (key, want)) in steps.iter().enumerate() {
        a.handle(key.as_bytes(), 5);
        let got = a.string();
        assert_eq!(got, *want, "step {i} ({key:?}): {got:?}, want {want:?}");
    }
    for row in a.view(4, 3, true) {
        let w = plain_width(&row);
        assert_eq!(w, 4, "a view row is {w} cells, want 4");
    }
}

// Hosts that came from the pattern don't outlive it: changing the pattern to one that names no
// host asks for hosts again, as the app does.
#[test]
fn draft_hosts_follow_the_pattern() {
    let mut v = test_net_viewer();
    v.open_editor(blank_rule("api.a.com"), true, "");
    let got = v.ovui.draft.as_ref().unwrap().routed_hosts();
    assert_eq!(got, ["api.a.com"], "a seeded rule routes {got:?}");
    v.ovui.draft.as_mut().unwrap().stop = EditorStop { kind: "match".into(), ..Default::default() };
    let n = v.ovui.draft.as_ref().unwrap().match_.string().chars().count();
    for _ in 0..n {
        v.editor_key(&[0x7f]);
    }
    for r in "https://*.b.com/v1/**".chars() {
        v.editor_key(r.to_string().as_bytes());
    }
    {
        let d = v.ovui.draft.as_ref().unwrap();
        let got = d.blocked();
        assert!(
            d.routed_hosts().is_empty() && got == "Add at least one host to route.",
            "after the pattern lost its host: hosts {:?}, blocked {got:?}",
            d.routed_hosts()
        );
    }
    v.ovui.draft.as_mut().unwrap().stop = EditorStop { kind: "hosts".into(), ..Default::default() };
    for r in "API.b.com".chars() {
        v.editor_key(r.to_string().as_bytes());
    }
    let d = v.ovui.draft.as_mut().unwrap();
    let got = d.routed_hosts();
    assert!(
        d.blocked().is_empty() && got == ["api.b.com"],
        "typed hosts: {got:?}, blocked {:?}",
        d.blocked()
    );
    // A regex the app's engine may accept and Go's doesn't is not blocked from saving.
    d.kind = "regex".into();
    d.match_.set(r"https://api\.b\.com/(?!v1).*");
    let got = d.blocked();
    assert_eq!(got, "", "an ICU-only regex is blocked: {got:?}");
}

// Bodies fetched while a request was in flight are fetched again once it has finished.
#[test]
fn bodies_fetched_in_flight_are_not_final() {
    let mut v = test_net_viewer();
    let txn = NetTransaction { id: "C".into(), bodies_evicted: true, ..Default::default() };
    v.bodies.insert("C".into(), NetBodies { request: b"q".to_vec(), ..Default::default() });
    let (_, ok) = v.held_bodies(&txn);
    assert!(!ok, "bodies fetched before the response count as all there is");
    v.body_final.insert("C".into(), true);
    let (held, ok) = v.held_bodies(&txn);
    assert!(
        ok && held.is_some_and(|h| h.request == b"q"),
        "bodies fetched after the request finished aren't served from the cache"
    );
    let (_, ok) = v.held_bodies(&NetTransaction { id: "D".into(), ..Default::default() });
    assert!(ok, "a request with no bodies still wants a fetch");
}

// A pane too small to draw a popup doesn't let it be edited or saved unseen.
#[test]
fn hidden_popup_takes_no_input() {
    let mut v = test_net_viewer();
    v.open_editor(blank_rule("api.a.com"), true, "");
    let (box_, _, _) = v.overrides_box(10, 50);
    assert!(box_.is_empty() && v.ovui.hidden, "the editor drew in a 10x50 pane, or isn't marked hidden");
    v.editor_key(b"x");
    v.overrides_key(b"x");
    let got = v.ovui.draft.as_ref().unwrap().name.string();
    assert!(got == "x" || got.is_empty(), "unexpected name {got:?}");
    v.ovui.draft.as_mut().unwrap().name.set("");
    v.overrides_key(b"y");
    assert!(v.ovui.draft.as_ref().unwrap().name.string().is_empty(), "a key edited a popup that isn't drawn");
    v.overrides_key(&[0x1b]);
    assert_eq!(v.focus, NetFocus::NetList, "Esc didn't close the hidden popup");
}

// The timeline strip is the pane's width, and dragging across it filters the list to the
// requests in that time range; a plain click clears the range.
#[test]
fn timeline_range() {
    let mut v = test_net_viewer();
    const COLS: i64 = 101;
    let strip = v.timeline(COLS);
    assert_eq!(strip.len() as i64, TIMELINE_LANES, "the timeline has {} rows", strip.len());
    for (i, row) in strip.iter().enumerate() {
        let w = plain_width(row);
        assert_eq!(w, COLS, "timeline row {i} is {w} cells, want {COLS}");
    }
    (v.timeline_top, v.timeline_cols) = (5, COLS);
    // The requests start at 1.25s, 2.0s and 3.0s: the first half of the strip holds two of them.
    v.mouse(MouseEvent { button: 0, x: 1, y: 5, press: true });
    v.mouse(MouseEvent { button: MOUSE_DRAG, x: 50, y: 6, press: true });
    v.mouse(MouseEvent { button: 0, x: 50, y: 6, press: false });
    assert!(
        v.range_set && v.visible.len() == 2,
        "a drag over the first half kept {} requests (range set: {})",
        v.visible.len(),
        v.range_set
    );
    let w = plain_width(&v.timeline(COLS)[0]);
    assert_eq!(w, COLS, "with a range, the first row is {w} cells");
    v.mouse(MouseEvent { button: 0, x: 30, y: 5, press: true });
    v.mouse(MouseEvent { button: 0, x: 30, y: 5, press: false });
    assert!(
        !v.range_set && v.visible.len() == 3,
        "a plain click left the range set ({}) and {} requests",
        v.range_set,
        v.visible.len()
    );
}

// Backspace deletes the selected request from the list for good: a later update for it is
// ignored.
#[test]
fn delete_request() {
    let mut v = test_net_viewer();
    v.select_row(1);
    v.handle_key(&[0x7f]);
    assert!(
        v.txns.len() == 2 && v.selected_id == "C",
        "after Backspace: {} requests, selected {:?}",
        v.txns.len(),
        v.selected_id
    );
    v.upsert(&[txn("B", "POST", "https://auth.example.com/login", "auth.example.com", None)]);
    assert_eq!(v.txns.len(), 2, "an update brought the deleted request back");
    v.handle_key(&[0x7f]);
    v.handle_key(&[0x7f]);
    v.handle_key(&[0x7f]); // nothing left: no crash
    assert!(
        v.txns.is_empty() && !v.detail,
        "after deleting everything: {} requests, detail {}",
        v.txns.len(),
        v.detail
    );
}

// Ctrl+Z undoes the body edit a step at a time (a run of typing is one step) and Ctrl+Y redoes.
#[test]
fn text_area_undo() {
    let mut a = TextArea::default();
    a.set("{}");
    let (undo, redo): (&[u8], &[u8]) = (&[0x1a], &[0x19]);
    assert!(!a.handle(undo, 5), "undo with no history changed the text");
    for r in "abc".chars() {
        a.handle(r.to_string().as_bytes(), 5);
    }
    a.handle(b"\r", 5);
    a.handle(b"pasted text", 5);
    a.handle(&[0x7f], 5);
    a.handle(&[0x7f], 5);
    let want = ["abc\npasted text{}", "abc\n{}", "abc{}", "{}"];
    let got = a.string();
    assert_eq!(got, "abc\npasted te{}", "after the edits: {got:?}");
    for (i, w) in want.iter().enumerate() {
        assert!(a.handle(undo, 5) && a.string() == *w, "undo {}: {:?}, want {w:?}", i + 1, a.string());
    }
    assert!(!a.handle(undo, 5), "undo went past the opened text");
    assert!(a.handle(redo, 5) && a.string() == "abc{}", "redo: {:?}", a.string());
    // A new edit drops what could be redone; Format is one step.
    a.handle(b"!", 5);
    assert!(!a.handle(redo, 5), "redo survived a new edit");
    a.replace("formatted");
    a.handle(undo, 5);
    let got = a.string();
    assert_eq!(got, "abc!{}", "undo after a replace: {got:?}");
    // The Kitty-protocol form of ⌘Z undoes too.
    assert!(a.handle(b"\x1b[122;9u", 5) && a.string() == "abc{}", "⌘Z as a Kitty key: {:?}", a.string());
}

// Shift+Down and Shift+Up select a run of requests, and Backspace deletes the run.
#[test]
fn select_and_delete_several() {
    let mut v = test_net_viewer();
    v.select_row(0);
    v.handle_key(b"\x1b[1;2B");
    let sel = v.selection();
    assert!(
        sel == Some((0, 1)) && v.selected_id == "B",
        "Shift+Down selected rows {sel:?}, cursor {:?}",
        v.selected_id
    );
    // A plain move goes back to one selected request.
    v.handle_key(b"j");
    let (first, last) = v.selection().unwrap_or((0, 0));
    assert!(first == 2 && last == 2, "a plain move left rows {first}..{last} selected");
    v.handle_key(b"\x1b[1;2A");
    let (first, last) = v.selection().unwrap_or((0, 0));
    assert!(first == 1 && last == 2, "Shift+Up selected rows {first}..{last}, want 1..2");
    v.handle_key(&[0x7f]);
    assert!(
        v.txns.len() == 1 && v.txns[0].id == "A" && v.selected_id == "A",
        "after deleting two: {} requests, selected {:?}",
        v.txns.len(),
        v.selected_id
    );
    // Shift+PgDn from the first row selects to the end.
    let mut w = test_net_viewer();
    w.select_row(0);
    w.list_rows = 10;
    w.handle_key(b"\x1b[6;2~");
    let (first, last) = w.selection().unwrap_or((0, 0));
    assert!(first == 0 && last == 2, "Shift+PgDn selected rows {first}..{last}, want 0..2");
}

// Shift with a movement key selects in the body; typing or deleting replaces the selection.
#[test]
fn text_area_selection() {
    let mut a = TextArea::default();
    a.set("hello world\nsecond line");
    let key = |a: &mut TextArea, keys: &[&str]| {
        for k in keys {
            a.handle(k.as_bytes(), 5);
        }
    };
    const SHIFT_RIGHT: &str = "\x1b[1;2C";
    const SHIFT_LEFT: &str = "\x1b[1;2D";
    const SHIFT_DOWN: &str = "\x1b[1;2B";
    const SHIFT_END: &str = "\x1b[1;2F";
    const SHIFT_ALT_RIGHT: &str = "\x1b[1;4C";
    key(&mut a, &[SHIFT_RIGHT, SHIFT_RIGHT, SHIFT_RIGHT, SHIFT_RIGHT, SHIFT_RIGHT]);
    let got = a.selected_text();
    assert_eq!(got, "hello", "five Shift+Right selected {got:?}");
    key(&mut a, &[SHIFT_LEFT]);
    let got = a.selected_text();
    assert_eq!(got, "hell", "Shift+Left shrank it to {got:?}");
    key(&mut a, &["\x7f"]);
    let got = a.string();
    assert!(got == "o world\nsecond line" && !a.selecting, "Backspace on a selection left {got:?}");
    // A selection across lines, replaced by typing.
    key(&mut a, &["\x1b[F", SHIFT_DOWN, SHIFT_END]);
    let got = a.selected_text();
    assert_eq!(got, "\nsecond line", "selection across lines: {got:?}");
    key(&mut a, &["!"]);
    let got = a.string();
    assert_eq!(got, "o world!", "typing over a selection left {got:?}");
    // Undo brings the replaced text back in one step.
    key(&mut a, &["\x1a"]);
    let got = a.string();
    assert_eq!(got, "o world\nsecond line", "undo after typing over a selection: {got:?}");
    // By word, select all, cut, and a plain move dropping the selection.
    key(&mut a, &["\x1b[H", SHIFT_ALT_RIGHT]);
    let got = a.selected_text();
    assert_eq!(got, "second", "Shift+Alt+Right selected {got:?}");
    key(&mut a, &["\x1b[C"]);
    assert_eq!(a.selected_text(), "", "a plain move kept the selection");
    key(&mut a, &["\x01"]);
    let got = a.cut();
    assert!(
        got == "o world\nsecond line" && a.string().is_empty(),
        "select all then cut: {got:?}, left {:?}",
        a.string()
    );
    // A click then a drag selects with the mouse.
    a.set("abcdef\nghijkl");
    a.view(20, 5, true);
    a.click(0, 2);
    a.drag_to(1, 3);
    let got = a.selected_text();
    assert_eq!(got, "cdef\nghi", "drag selected {got:?}");
    for row in a.view(8, 3, true) {
        let w = plain_width(&row);
        assert_eq!(w, 8, "a view row with a selection is {w} cells, want 8");
    }
}

// One-line fields edit at the cursor, which the arrows, Home and End move.
#[test]
fn text_input_cursor() {
    let mut input = TextInput::default();
    input.set("hello world");
    for (key, want) in [
        ("\x1b[D", "hello world"),
        ("\x1b[D", "hello world"),
        ("X", "hello worXld"),
        ("\x1b[H", "hello worXld"),
        (">", ">hello worXld"),
        ("\x1b[3~", ">ello worXld"),
        ("\x1b[F", ">ello worXld"),
        ("\x17", ">ello "),
        ("\x1b[1;3D", ">ello "),
        ("\x7f", "ello "),
        ("\x15", ""),
    ] {
        input.handle(key.as_bytes());
        let got = input.string();
        assert_eq!(got, want, "after {key:?}: {got:?}, want {want:?}");
    }
    input.set("a long value that does not fit the field");
    for w in 1..=50 {
        for pos in [0, 5, input.text.len() as i64] {
            input.pos = pos;
            let got = plain_width(&render_field(&input, "placeholder", true, w, SGR_UNDER));
            assert_eq!(got, w, "a {w}-cell field with the cursor at {pos} is {got} cells");
        }
    }
}

// In the body Tab indents; Esc hands the keys back to moving between fields, and a second Esc
// closes the editor.
#[test]
fn body_tab_and_escape() {
    let mut v = test_net_viewer();
    v.open_editor(blank_rule("api.a.com"), true, "");
    let stop = |kind: &str| EditorStop { kind: kind.into(), ..Default::default() };
    let draft = |v: &NetViewer| -> (String, String, bool) {
        let d = v.ovui.draft.as_ref().unwrap();
        (d.body.string(), d.stop.kind.clone(), d.body_nav)
    };
    v.ovui.draft.as_mut().unwrap().stop = stop("body");
    v.editor_key(b"{");
    v.editor_key(b"\r");
    v.editor_key(b"\t");
    v.editor_key(b"x");
    let (body, kind, _) = draft(&v.v);
    assert!(body == "{\n  x" && kind == "body", "Tab in the body: text {body:?}, focus {kind:?}");
    v.editor_key(&[0x1b]);
    assert!(
        v.focus == NetFocus::NetEditor && draft(&v.v).2,
        "Esc in the body closed the editor, or didn't leave the text"
    );
    v.editor_key(b"y");
    let (body, _, _) = draft(&v.v);
    assert_eq!(body, "{\n  x", "a key edited the body after Esc: {body:?}");
    v.editor_key(b"\t");
    let (_, kind, nav) = draft(&v.v);
    assert!(kind != "body" && !nav, "Tab after Esc left the focus on {kind:?}");
    // Shift+Tab in the body takes the indent back off; after Esc it moves to the field before.
    {
        let d = v.ovui.draft.as_mut().unwrap();
        (d.stop, d.body_nav) = (stop("body"), false);
    }
    v.editor_key(b"\x1b[Z");
    let (body, kind, _) = draft(&v.v);
    assert!(body == "{\nx" && kind == "body", "Shift+Tab in the body: text {body:?}, focus {kind:?}");
    v.editor_key(&[0x1a]); // undo the outdent
    v.editor_key(&[0x1b]);
    v.editor_key(b"\x1b[Z");
    let (_, kind, _) = draft(&v.v);
    assert_eq!(kind, "format", "Shift+Tab after Esc went to {kind:?}");
    // Esc+Tab arriving as one key leaves the body forwards.
    v.ovui.draft.as_mut().unwrap().stop = stop("body");
    v.editor_key(b"\x1b\t");
    let (_, kind, _) = draft(&v.v);
    assert_eq!(kind, "enabled", "Esc+Tab from the body went to {kind:?}");
    // ⌘A, ⌘X as Herdr forwards them: select all, then cut.
    let (copied, _clipboard) = capture_clipboard();
    {
        let d = v.ovui.draft.as_mut().unwrap();
        (d.stop, d.body_nav) = (stop("body"), false);
    }
    v.editor_key(b"\x1b[97;9u");
    v.editor_key(b"\x1b[120;9u");
    let got = recv_copied(&copied);
    let (body, _, _) = draft(&v.v);
    assert!(got == "{\n  x" && body.is_empty(), "⌘A then ⌘X copied {got:?} and left {body:?}");
    v.editor_key(&[0x1b]);
    v.editor_key(&[0x1b]);
    assert_eq!(v.focus, NetFocus::NetList, "a second Esc didn't close the editor");
}

// Tab over several selected lines indents them all, Shift+Tab takes a level off each, and the
// selection stays on the same text.
#[test]
fn text_area_block_indent() {
    let mut a = TextArea::default();
    a.set("a\n  b\n c\nd");
    let key = |a: &mut TextArea, keys: &[&str]| {
        for k in keys {
            a.handle(k.as_bytes(), 5);
        }
    };
    const SHIFT_DOWN: &str = "\x1b[1;2B";
    const SHIFT_TAB: &str = "\x1b[Z";
    key(&mut a, &[SHIFT_DOWN, SHIFT_DOWN, SHIFT_DOWN]); // lines 1 to 3, reaching only the start of the fourth
    key(&mut a, &["\t"]);
    let got = a.string();
    assert_eq!(got, "  a\n    b\n   c\nd", "Tab over three lines: {got:?}");
    let got = a.selected_text();
    assert_eq!(got, "a\n    b\n   c\n", "the selection after indenting: {got:?}");
    key(&mut a, &[SHIFT_TAB]);
    let got = a.string();
    assert_eq!(got, "a\n  b\n c\nd", "Shift+Tab: {got:?}");
    key(&mut a, &[SHIFT_TAB]);
    key(&mut a, &[SHIFT_TAB]); // nothing left to take: no change, no undo step
    let got = a.string();
    assert_eq!(got, "a\nb\nc\nd", "Shift+Tab to the margin: {got:?}");
    key(&mut a, &["\x1a"]);
    let got = a.string();
    assert_eq!(got, "a\n  b\n c\nd", "undo of one outdent: {got:?}");
    // With no selection Shift+Tab acts on the cursor's line and keeps the cursor on its text.
    a.set("    key");
    key(&mut a, &["\x1b[F", SHIFT_TAB, "!"]);
    let got = a.string();
    assert_eq!(got, "  key!", "Shift+Tab on the cursor's line: {got:?}");
}

// Ctrl+S, and ⌘S as Herdr forwards it, save the rule editor and the Copy format popup.
#[test]
fn save_shortcut() {
    for key in ["\x13", "\x1b[115;9u"] {
        let _home = EnvGuard::set("HOME", &test_temp_dir().to_string_lossy());
        let mut editor = new_format_editor(&DEFAULT_COPY_FORMAT);
        let got = editor.key(key.as_bytes());
        assert_eq!(got, EditorAction::EditorSave, "{key:?} in the Copy format popup: action {got:?}");
        let mut v = test_net_viewer();
        v.p = Pane::quit_pane();
        v.open_editor(blank_rule(""), true, ""); // nothing to match yet: saving is blocked
        v.editor_key(key.as_bytes());
        assert_eq!(v.focus, NetFocus::NetEditor, "{key:?} saved a rule that can't be saved");
    }
}

// Text in the detail content is selected by dragging and copied on release; a value that
// wrapped comes back in one piece. A double click copies the whole value, a right click offers
// Copy, and the copy buttons are pressed on their own cells only.
#[test]
fn net_detail_selection() {
    let mut v = test_net_viewer();
    let _size = set_term_size(30, 120);
    let (copied, _clipboard) = capture_clipboard();
    (v.selected_id, v.detail) = ("A".into(), true);
    v.draw();
    assert!(!v.detail_content.detail_meta.is_empty(), "no detail content drawn");
    let line = |v: &NetViewer, prefix: &str| -> i64 {
        for (i, text) in v.detail_content.detail_text.iter().enumerate() {
            if text.starts_with(prefix) {
                return i as i64;
            }
        }
        panic!("no detail line starts with {prefix:?}: {:?}", v.detail_content.detail_text);
    };
    let at = |v: &NetViewer, line: i64, col: i64, button: i64, press: bool| -> MouseEvent {
        let d = &v.detail_content;
        MouseEvent { button, x: d.detail_x + col, y: d.detail_first + line - d.detail_top, press }
    };
    let (url, method) = (line(&v.v, "URL"), line(&v.v, "METHOD"));
    let x = v.detail_content.detail_meta[url as usize].value_x;
    let method_x = v.detail_content.detail_meta[method as usize].value_x;

    // A drag from the URL's first cell to the method's value.
    let m = at(&v.v, url, x, 0, true);
    v.mouse(m);
    let m = at(&v.v, method, method_x + 2, MOUSE_DRAG, true);
    v.mouse(m);
    let m = at(&v.v, method, method_x + 2, 0, false);
    v.mouse(m);
    let got = recv_copied(&copied);
    assert!(
        got.starts_with("https://api.example.com/users/42?expand=1")
            && got.ends_with("GET")
            && got.matches('\n').count() == 1,
        "the drag copied {got:?}"
    );
    v.draw();

    // A click selects nothing and copies nothing.
    let m = at(&v.v, url, x + 3, 0, true);
    v.mouse(m);
    let m = at(&v.v, url, x + 3, 0, false);
    v.mouse(m);
    std::thread::sleep(Duration::from_millis(50));
    if let Ok(text) = copied.try_recv() {
        panic!("a click copied {text:?}");
    }
    assert!(!v.detail_content.dsel.on, "a click left a selection");

    // A double click copies the whole value.
    v.detail_content.last_press = go_zero_time();
    let m = at(&v.v, method, 1, 0, true);
    v.mouse(m);
    let m = at(&v.v, method, 1, 0, false);
    v.mouse(m);
    let m = at(&v.v, method, 1, 0, true);
    v.mouse(m);
    let got = recv_copied(&copied);
    assert_eq!(got, "GET", "a double click copied {got:?}");
    let m = at(&v.v, method, 1, 0, false);
    v.mouse(m);

    // A right click offers Copy for the value under it.
    v.detail_content.dsel = DetailSel::default();
    let m = at(&v.v, url, x + 1, 2, true);
    v.mouse(m);
    let menu = v.menu.as_ref();
    assert!(
        menu.is_some_and(|m| m.items.len() == 1 && m.items[0].label == "Copy"),
        "right click opened {:?}",
        menu.map(|m| m.items.iter().map(|it| it.label.clone()).collect::<Vec<_>>())
    );
    let act = v.menu.as_ref().unwrap().items[0].act.clone().unwrap();
    act(&mut v.v);
    let got = recv_copied(&copied);
    assert_eq!(got, "https://api.example.com/users/42?expand=1", "Copy copied {got:?}");
    (v.menu, v.focus) = (None, NetFocus::NetList);

    // The Copy button of a section is pressed on its cells, not on the rest of its line.
    v.set_tab(TAB_HEADERS);
    v.draw();
    let button = v.detail_content.detail_meta.iter().position(|l| l.act.is_some());
    let Some(button) = button else { panic!("no copy button on the headers tab") };
    let button = button as i64;
    let m = at(&v.v, button, 0, 0, true);
    v.mouse(m);
    let m = at(&v.v, button, 0, 0, false);
    v.mouse(m);
    std::thread::sleep(Duration::from_millis(50));
    if let Ok(text) = copied.try_recv() {
        panic!("a click beside the button copied {text:?}");
    }
    let x1 = v.detail_content.detail_meta[button as usize].x1;
    let m = at(&v.v, button, x1 - 1, 0, true);
    v.mouse(m);
    let got = recv_copied(&copied);
    assert!(got.contains(": "), "the button copied {got:?}");
}

// An update of the network.mode topic sets the mode; a name this client doesn't know is ignored.
#[test]
fn mode_topic() {
    let mut v = test_net_viewer();
    v.handle_event(Event::new("network.mode", r#"{"mode":"mitm","switching":false}"#));
    assert_eq!(v.mode, MODE_MITM, "mode = {:?}, want mitm", v.mode);
    v.handle_event(Event::new("network.mode", r#"{"mode":"later","switching":true}"#));
    assert_eq!(v.mode, MODE_MITM, "an unknown mode changed it to {:?}", v.mode);
    let topics = v.topics();
    assert_eq!(
        topics.last().map(String::as_str),
        Some("network.mode"),
        "topics {topics:?} leave out network.mode"
    );
    // The simulator's auto re-attach switch exists in Agent HTTPS debugging only.
    v.device.platform = "iosSimulator".into();
    v.state.attach_state =
        ArmingState { state: "detached".into(), app_id: "com.example.app".into(), ..Default::default() };
    assert!(!v.offers_auto_reattach(), "MITM mode offers auto re-attach");
    v.handle_event(Event::new("network.mode", r#"{"mode":"agent","switching":false}"#));
    assert!(v.offers_auto_reattach(), "Agent mode doesn't offer auto re-attach");
}

// M opens the two modes; choosing the other one calls network.setMode with its wire name.
#[test]
fn mode_menu() {
    let mut v = test_net_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    v.handle_key(b"M");
    assert!(
        v.focus == NetFocus::NetMenu && v.menu.as_ref().is_some_and(|m| m.items.len() == 2),
        "M: focus {:?}, menu {}",
        v.focus,
        v.menu.is_some()
    );
    {
        let menu = v.menu.as_ref().unwrap();
        assert!(
            menu.items[0].label == "Agent HTTPS debugging"
                && menu.items[1].label == "MITM HTTPS debugging"
                && menu.selected == 0,
            "menu items {:?}, {:?}, selected {}",
            menu.items[0].label,
            menu.items[1].label,
            menu.selected
        );
    }
    v.handle_key(b"\x1b[B");
    v.handle_key(b"\r");
    let got = wait_calls(&calls, 1);
    assert!(
        method(&got[0]) == "network.setMode" && params(&got[0]) == serde_json::json!({ "mode": "mitm" }),
        "call: {:?}",
        got[0]
    );
    // Choosing the current mode calls nothing.
    v.handle_key(b"M");
    v.handle_key(b"\r");
    std::thread::sleep(Duration::from_millis(50));
    let n = calls().len();
    assert_eq!(n, 1, "the current mode made {n} calls");
    let found = v.help_keys().iter().any(|k| k[0] == "M" && k[1] == "inspection mode");
    assert!(found, "the help keys leave out M");
}

// The chooser shows a row for each offered source this client can start. Enter on the device
// proxy selects it with no package; Enter on the agent opens the app list.
#[test]
fn chooser_rows_by_offered() {
    let mut v = test_net_viewer();
    (v.txns, v.visible, v.index) = (Vec::new(), Vec::new(), HashMap::new());
    v.state = NetState { offered_source_ids: Some(vec!["mitm".into()]), ..Default::default() };
    assert!(v.shows_chooser(), "no chooser");
    v.list_top = 4;
    let text = strip_all(&v.list_column(100, 20)).join("\n");
    assert!(
        text.contains(" Device proxy ")
            && !text.contains("Inspect app")
            && text.contains("Decrypt HTTPS device-wide through a proxy the device is set to trust."),
        "mitm chooser:\n{text}"
    );
    assert_eq!(v.transport(), TRANSPORT_MITM_PROXY, "transport before a choice = {:?}", v.transport());
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    v.handle_key(b"\r");
    let got = wait_calls(&calls, 1);
    assert!(
        method(&got[0]) == "network.select"
            && params(&got[0]) == serde_json::json!({ "id": v.id, "sourceID": "mitm" }),
        "Enter on the device proxy: {:?}",
        got[0]
    );
    assert_ne!(v.focus, NetFocus::NetApps, "the device proxy opened the app list");

    // Both offered: two rows, Down moves to the second, and a click on a row chooses it.
    v.state = NetState {
        offered_source_ids: Some(vec!["agent".into(), "mitm".into(), "companion".into()]),
        ..Default::default()
    };
    v.chooser_row = 0;
    v.chooser_hits = Vec::new();
    let text = strip_all(&v.list_column(100, 30)).join("\n");
    assert!(
        text.contains(" Inspect app ") && text.contains(" Device proxy ") && v.chooser_hits.len() == 2,
        "two-row chooser ({} hits):\n{text}",
        v.chooser_hits.len()
    );
    v.handle_key(b"\x1b[B");
    assert_eq!(v.chooser_row, 1, "Down moved to row {}", v.chooser_row);
    v.handle_key(b"\x1b[B");
    assert_eq!(v.chooser_row, 1, "Down past the end moved to row {}", v.chooser_row);
    let y = v.chooser_hits[0].x0;
    v.mouse(MouseEvent { button: 0, x: 4, y, press: true });
    assert_eq!(v.focus, NetFocus::NetApps, "a click on Inspect app: focus {:?}", v.focus);
    v.focus = NetFocus::NetList;

    // A jacad without offered sources has the agent alone; a device with none shows no rows.
    v.state = NetState::default();
    let got = v.chooser_sources();
    assert_eq!(got, ["agent"], "old jacad: {got:?}");
    v.state = NetState { offered_source_ids: Some(Vec::new()), ..Default::default() };
    v.chooser_hits = Vec::new();
    let text = strip_all(&v.list_column(100, 20)).join("\n");
    assert!(!text.contains("Choose how") && v.chooser_hits.is_empty(), "no sources:\n{text}");
    v.handle_key(b"\r");
    v.handle_key(b"a");
    assert_ne!(v.focus, NetFocus::NetApps, "the app list opened with no agent offered");
}

// p starts a stopped device proxy capture again, with no package.
#[test]
fn toggle_restarts_device_proxy() {
    let mut v = test_net_viewer();
    v.state = NetState {
        has_selected_mode: true,
        selected_source_id: "mitm".into(),
        offered_source_ids: Some(vec!["mitm".into()]),
        ..Default::default()
    };
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    v.handle_key(b"p");
    let got = wait_calls(&calls, 1);
    assert!(
        method(&got[0]) == "network.select"
            && params(&got[0]) == serde_json::json!({ "id": v.id, "sourceID": "mitm" }),
        "p: {:?}",
        got[0]
    );
}

// I installs the certificate through jacad, on Android and on the iOS Simulator.
#[test]
fn install_ca_key() {
    for platform in ["android", "iosSimulator"] {
        let mut v = test_net_viewer();
        v.device.platform = platform.into();
        v.state = NetState {
            is_running: true,
            selected_source_id: "mitm".into(),
            proxy_needs_setup: true,
            ..Default::default()
        };
        let (c, calls) = pipe_client();
        v.p = Pane::quit_with(c);
        v.handle_key(b"I");
        let got = wait_calls(&calls, 1);
        assert!(
            method(&got[0]) == "network.installCA" && params(&got[0]) == serde_json::json!({ "id": v.id }),
            "{platform}: I called {:?}",
            got[0]
        );
        assert!(!v.setup.busy.is_empty() && v.shows_setup_banner(), "{platform}: no progress in the banner");
        // A second I while the first runs calls nothing.
        v.handle_key(b"I");
        std::thread::sleep(Duration::from_millis(50));
        let n = calls().len();
        assert_eq!(n, 1, "{platform}: {n} calls after a second I");
    }
    // No certificate to install on a physical iOS device, or for an agent capture with no banner.
    let mut v = test_net_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    v.handle_key(b"I");
    v.device.platform = "iosDevice".into();
    v.state = NetState { selected_source_id: "mitm".into(), proxy_needs_setup: true, ..Default::default() };
    v.handle_key(b"I");
    std::thread::sleep(Duration::from_millis(50));
    let n = calls().len();
    assert_eq!(n, 0, "{n} calls, want none: {:?}", calls());
}

// x dismisses the prompt here and in jacad.
#[test]
fn dismiss_setup_banner() {
    let mut v = test_net_viewer();
    v.state = NetState {
        is_running: true,
        selected_source_id: "mitm".into(),
        proxy_needs_setup: true,
        ..Default::default()
    };
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    assert!(v.shows_setup_banner(), "no banner");
    v.handle_key(b"x");
    let got = wait_calls(&calls, 1);
    assert!(
        method(&got[0]) == "network.clearProxyNeedsSetup" && !v.shows_setup_banner(),
        "x: {:?}, banner {}",
        got[0],
        v.shows_setup_banner()
    );
    // With the certificate ready there is no prompt.
    v.state = NetState { proxy_needs_setup: true, ca_ready: true, ..Default::default() };
    assert!(!v.shows_setup_banner(), "banner with the certificate ready");
}

// What each network.installCA outcome shows, and the reboot a simulator install offers.
#[test]
fn install_outcome_test() {
    let result = |outcome: &str, message: &str, reboot: bool| -> Res<InstallCaResult> {
        Ok(InstallCaResult { outcome: outcome.into(), message: message.into(), reboot_advised: reboot })
    };
    let got = install_outcome(result("installed", "", false));
    assert!(
        got.outcome == "Jaca's certificate is installed in the device's system store."
            && !got.offer_reboot
            && !got.failed,
        "installed: {got:?}"
    );
    let got = install_outcome(result("needsUser", "", false));
    assert!(
        got.outcome.starts_with("Jaca copied its certificate to Download/JacaProxyCA.pem."),
        "needsUser: {got:?}"
    );
    let got = install_outcome(result("failed", "Couldn't copy the certificate to the device.", false));
    assert!(got.failed && got.outcome == "Couldn't copy the certificate to the device.", "failed: {got:?}");
    let got = install_outcome(Err("network.installCA: no reply".into()));
    assert!(got.failed && !got.outcome.is_empty(), "call error: {got:?}");
    let got = install_outcome(result("later", "", false));
    assert_eq!(got, SetupBanner::default(), "unknown outcome: {got:?}");
    let sim = install_outcome(result("installed", "", true));
    assert!(sim.offer_reboot, "simulator install: {sim:?}");
    let mut v = test_net_viewer();
    v.device.platform = "iosSimulator".into();
    v.setup = sim;
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    v.handle_key(b"B");
    let got = wait_calls(&calls, 1);
    assert!(
        method(&got[0]) == "network.rebootSimulator" && params(&got[0]) == serde_json::json!({ "id": v.id }),
        "B: {:?}",
        got[0]
    );
}

pub fn strip_all(rows: &[String]) -> Vec<String> {
    rows.iter().map(|r| strip_sgr(r)).collect()
}

// A mode switch reopens the chooser and keeps the old SelectedSourceID. The transport then
// follows the first offered source, not the stale one.
#[test]
fn source_id_ignores_a_stale_selection_at_the_chooser() {
    let mut v = test_net_viewer();
    v.state = NetState {
        has_selected_mode: false,
        selected_source_id: "agent".into(),
        offered_source_ids: Some(vec!["mitm".into()]),
        ..Default::default()
    };
    let got = v.source_id();
    assert_eq!(got, "mitm", "sourceID = {got:?}, want mitm");
    (v.state.has_selected_mode, v.state.selected_source_id) = (true, "mitm".into());
    let got = v.source_id();
    assert_eq!(got, "mitm", "chosen sourceID = {got:?}, want mitm");
}

// R re-attaches a detached agent, so the help lists it only where the agent is offered.
#[test]
fn help_lists_relaunch_only_for_the_simulator_agent() {
    let mut v = test_net_viewer();
    v.device = Device {
        id: "SIM-1".into(),
        platform: "iosSimulator".into(),
        model: "iPhone".into(),
        ..Default::default()
    };
    let has = |v: &NetViewer| v.help_keys().iter().any(|k| k[0] == "R");
    v.state = NetState { offered_source_ids: Some(vec!["mitm".into()]), ..Default::default() };
    assert!(!has(&v.v), "the MITM simulator capture lists R");
    v.state = NetState { offered_source_ids: Some(vec!["agent".into()]), ..Default::default() };
    assert!(has(&v.v), "the agent simulator capture leaves out R");
}

// "Copy response body" puts the body's bytes on the clipboard unchanged, as Go's
// copyToClipboard(string(b.Response)) does, even when they are not UTF-8.
#[test]
fn copy_response_body_keeps_bytes() {
    let mut v = test_net_viewer();
    let (tx, copied) = crossbeam_channel::bounded::<Vec<u8>>(4);
    let _clipboard = COPY_BYTES_TO_CLIPBOARD.set(std::sync::Arc::new(move |b: &[u8]| {
        let _ = tx.send(b.to_vec());
        Ok(())
    }));
    v.bodies.insert("A".into(), NetBodies { request: Vec::new(), response: b"caf\xe9".to_vec() });
    let t = v.txns[v.index["A"] as usize].clone();
    v.open_row_menu(&t, 5, 5);
    let item = v.menu.as_ref().unwrap().items.iter().find(|it| it.label == "Copy response body").cloned();
    let act = item.unwrap().act.unwrap();
    act(&mut v.v);
    let got = copied.recv_timeout(Duration::from_secs(3)).expect("nothing copied");
    assert_eq!(got, vec![0x63, 0x61, 0x66, 0xe9], "copied {got:x?}");
}

// After an events.dropped note for net.state, network.open may answer once the viewer has left
// and been dropped (Esc back to the device picker). The capture it may have recreated is closed,
// as Go's posted closure does with v.left.
#[test]
fn dropped_state_reply_after_the_viewer_is_gone_closes_the_capture() {
    for keep in [true, false] {
        let (c, calls) = pipe_client();
        let p = Pane::new(c);
        let v = std::rc::Rc::new(std::cell::RefCell::new(NetViewer {
            p: p.clone(),
            device: Device { id: "emulator-5554".into(), platform: "android".into(), ..Default::default() },
            id: "cap-1".into(),
            mode: MODE_AGENT.to_string(),
            ..Default::default()
        }));
        v.borrow_mut().me = std::rc::Rc::downgrade(&v);
        v.borrow_mut().handle_event(Event::new("events.dropped", r#"{"topic":"net.state.cap-1","count":1}"#));
        v.borrow_mut().left = true;
        let held = if keep { Some(v) } else { None };
        assert!(p.run_next(Duration::from_secs(3)), "keep {keep}: no reply");
        let got: Vec<String> = wait_calls(&calls, 3).iter().map(|c| method(c).to_string()).collect();
        assert_eq!(
            got,
            ["network.open", "events.unsubscribe", "network.close"],
            "keep {keep}: calls {got:?}"
        );
        drop(held);
    }
}

/// The request filter lowers text as Go's strings.ToLower: rune by rune, 'İ' to 'i', and no
/// final sigma.
#[test]
fn test_net_filter_lowers_like_go() {
    let mut v = test_net_viewer();
    v.filter.set("İ");
    v.refilter();
    assert_eq!(v.visible, vec![0, 1], "filter İ");
    let t = NetTransaction {
        url: "https://x/ΟΔΟΣ".into(),
        host: "h".into(),
        method: "GET".into(),
        ..Default::default()
    };
    assert!(v.matches_filter(&t, "οδοσ"));
    let t = NetTransaction { url: "https://İstanbul.example/a".into(), ..Default::default() };
    assert!(v.matches_filter(&t, "ist"));
}

/// The app picker filters and sorts on Go's strings.ToLower.
#[test]
fn test_app_picker_lowers_like_go() {
    let app = |id: &str, name: &str| AppEntry { id: id.into(), name: Some(name.into()), is_user_app: true };
    let mut a = AppPicker::default();
    a.loaded(vec![app("a.b", "izmir"), app("c.d", "İstanbul Rides"), app("e.f", "ΟΔΟΣ")]);
    let order: Vec<String> = a.apps.iter().map(|x| x.id.clone()).collect();
    assert_eq!(order, ["c.d", "a.b", "e.f"]);
    a.query.set("ist");
    assert_eq!(a.filtered().len(), 1, "ist");
    a.query.set("οδοσ");
    assert_eq!(a.filtered().len(), 1, "οδοσ");
}

/// Bodies decode base64 as Go's non-strict StdEncoding: non-zero trailing bits are dropped.
#[test]
fn test_net_bodies_accept_trailing_bits() {
    let b: NetBodies = serde_json::from_str(r#"{"response":"QR=="}"#).expect("decode");
    assert_eq!(b.response, b"A");
    assert_eq!(go_std_decode("QR==\r\n").expect("decode"), b"A");
    assert!(go_std_decode("QQ").is_err(), "padding is required");
}

/// Export HAR shows a failed write as Go's os.WriteFile error: "open <path>: <errno text>".
#[test]
fn test_net_write_file_error_reads_as_go_path_error() {
    let dir = std::env::temp_dir().join(format!("jaca-net-har-err-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let d = dir.to_string_lossy().to_string();
    let err = net_write_file(&d, b"{}").expect_err("a directory is not writable as a file");
    assert_eq!(err.to_string(), format!("open {d}: is a directory"));
    let missing = format!("{d}/no/Network · Pixel 7.har");
    let err = net_write_file(&missing, b"{}").expect_err("the parent is missing");
    assert_eq!(err.to_string(), format!("open {missing}: no such file or directory"));
    let ok = format!("{d}/Network · Pixel 7.har");
    net_write_file(&ok, b"{}").expect("write");
    assert_eq!(std::fs::read(&ok).expect("read"), b"{}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// network.transactions with a field of the wrong type keeps every element, as Go's
/// json.Unmarshal does, and reports the error.
#[test]
fn test_decode_txns_keeps_elements_after_a_type_error() {
    let raw = r#"[{"id":"a","statusCode":"200","url":"https://x/a"},{"id":"b","statusCode":201},{"id":"c","statusCode":404}]"#;
    let (txns, err) = decode_txns(raw);
    assert!(err.is_some(), "the type error is reported");
    let got: Vec<(&str, Option<i64>)> = txns.iter().map(|t| (t.id.as_str(), t.status_code)).collect();
    // Go allocates the *int before the mismatch, so a's status is 0, not nil.
    assert_eq!(got, vec![("a", Some(0)), ("b", Some(201)), ("c", Some(404))]);
    assert_eq!(txns[0].url, "https://x/a");

    let raw = r#"[{"id":"a","requestHeaders":[{"name":1,"value":"v"},{"name":"n","value":"w"}],"callStack":["x",2,"z"],"requestBytes":1.5,"responseBytes":7,"finishedAt":5},5,{"id":"c"}]"#;
    let (txns, err) = decode_txns(raw);
    assert!(err.is_some());
    assert_eq!(txns.len(), 3);
    let a = &txns[0];
    assert_eq!(
        a.request_headers,
        vec![
            HeaderPair { name: String::new(), value: "v".into() },
            HeaderPair { name: "n".into(), value: "w".into() }
        ]
    );
    assert_eq!(a.call_stack, vec!["x".to_string(), String::new(), "z".to_string()]);
    assert_eq!((a.request_bytes, a.response_bytes), (0, 7));
    assert_eq!(a.finished_at, Some(go_zero_time()));
    assert_eq!(txns[1], NetTransaction::default());
    assert_eq!(txns[2].id, "c");

    // Not an array, or not JSON: Go decodes nothing.
    let (txns, err) = decode_txns(r#"{"id":"a"}"#);
    assert!(txns.is_empty() && err.is_some());
    let (txns, err) = decode_txns("[{");
    assert!(txns.is_empty() && err.is_some());
    // A good reply has no error.
    let (txns, err) = decode_txns(r#"[{"id":"a"}]"#);
    assert!(err.is_none());
    assert_eq!(txns.len(), 1);
}

/// Bodies decode an array of byte numbers as Go's encoding/json does for a []byte, and reject
/// a number that is not a byte.
#[test]
fn test_net_bodies_accept_byte_arrays() {
    let b: Option<NetBodies> =
        serde_json::from_str(r#"{"request":[104,105],"response":"aGk="}"#).expect("decode");
    let b = b.unwrap();
    assert_eq!((b.request.as_slice(), b.response.as_slice()), (&b"hi"[..], &b"hi"[..]));
    assert!(serde_json::from_str::<NetBodies>(r#"{"request":[256]}"#).is_err(), "256 is not a byte");
    let b: NetBodies = serde_json::from_str(r#"{"request":null}"#).expect("decode null");
    assert!(b.request.is_empty());
}

/// The applied badge matches rule ids as Go's strings.EqualFold: simple case folding, char by
/// char.
#[test]
fn test_net_badge_matches_rule_ids_like_equal_fold() {
    for (id, applied_by, want) in
        [("rule-İ", "RULE-i\u{307}", ""), ("ſ-1", "S-1", "applied"), ("ΟΔΟΣ", "οδοσ", "applied")]
    {
        let mut v = test_net_viewer();
        let mut rule = new_override_rule();
        (rule.id, rule.name) = (id.to_string(), "Named".to_string());
        v.set_overrides(OverridesState { rules: vec![rule], master_enabled: false, ..Default::default() });
        let badge =
            v.badge(&NetTransaction { overridden_by_rule_id: applied_by.into(), ..Default::default() });
        assert_eq!(badge.kind, want, "{id:?} vs {applied_by:?}");
        if !want.is_empty() {
            assert_eq!(badge.text, "Named");
        }
    }
    assert!(equal_fold("Kelvin", "\u{212A}ELVIN"));
    assert!(!equal_fold("ı", "I"), "dotless i has no simple fold in Go");
    assert!(!equal_fold("ab", "a"));
}

/// Copy as cURL still copies when network.body answers after the viewer has gone (Esc back to
/// the device picker), as Go's goroutine, which holds the viewer, still runs then.
#[test]
fn copy_curl_after_the_viewer_is_gone_still_copies() {
    let (tx, copied) = crossbeam_channel::bounded::<String>(4);
    let _clipboard = COPY_TO_CLIPBOARD.set(std::sync::Arc::new(move |text: &str| {
        let _ = tx.send(text.to_string());
        Ok(())
    }));
    let (c, _calls) = pipe_client();
    let p = Pane::new(c);
    let v = std::rc::Rc::new(std::cell::RefCell::new(NetViewer {
        p: p.clone(),
        id: "cap-1".into(),
        mode: MODE_AGENT.to_string(),
        ..Default::default()
    }));
    v.borrow_mut().me = std::rc::Rc::downgrade(&v);
    let t = NetTransaction {
        id: "T".into(),
        method: "GET".into(),
        url: "https://api.example.com/x".into(),
        bodies_evicted: true,
        ..Default::default()
    };
    v.borrow_mut().copy_curl(&t);
    drop(v);
    assert!(p.run_next(Duration::from_secs(3)), "no network.body reply");
    let got = copied.recv_timeout(Duration::from_secs(3)).expect("nothing copied");
    assert_eq!(got, curl_command(&t, &[]));
}
