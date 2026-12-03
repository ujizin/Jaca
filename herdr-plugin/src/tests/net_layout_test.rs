//! Port of net_layout_test.go.

use std::sync::Arc;
use std::time::Duration;

use super::*;
use crate::*;

// Enter opens the detail with the keys; Esc closes it and leaves the list as it was.
#[test]
fn net_detail_focus_and_escape() {
    let mut v = test_net_viewer();
    let _size = set_term_size(30, 150);
    v.handle_key(b"j");
    v.handle_key(b"\r");
    v.draw();
    assert!(v.detail && v.detail_focus, "Enter: detail {}, focus {}", v.detail, v.detail_focus);
    // The arrows scroll the detail and leave the selection; Left and Right switch tabs.
    v.handle_key(b"\x1b[B");
    assert_eq!(v.selected_id, "A", "Down in the detail selected {:?}", v.selected_id);
    v.handle_key(b"\x1b[C");
    assert_eq!(v.tab, TAB_HEADERS, "Right in the detail went to tab {}", v.tab);
    v.handle_key(&[0x1b]);
    assert!(
        !v.detail && !v.detail_focus && v.selected_id == "A",
        "Esc: detail {}, focus {}, selected {:?}; want the detail closed and the list as it was",
        v.detail,
        v.detail_focus,
        v.selected_id
    );
    // Back on the list, Down selects the next request.
    v.handle_key(b"\x1b[B");
    assert_eq!(v.selected_id, "B", "Down on the list selected {:?}", v.selected_id);
}

// A detail opened with a click closes on one Esc too.
#[test]
fn net_detail_escape_after_a_click() {
    let mut v = test_net_viewer();
    let _size = set_term_size(30, 150);
    v.draw();
    let y = v.list_top;
    v.mouse(MouseEvent { button: 0, x: 5, y, press: true });
    v.draw();
    assert!(v.detail && !v.detail_focus, "a click on a row: detail {}, focus {}", v.detail, v.detail_focus);
    v.handle_key(&[0x1b]);
    assert!(!v.detail && !v.selected_id.is_empty(), "Esc: detail {}, selected {:?}", v.detail, v.selected_id);
}

// A click in the detail gives it the keys, and the button at its top closes it.
#[test]
fn net_detail_click_focus() {
    let mut v = test_net_viewer();
    let _size = set_term_size(30, 150);
    v.draw();
    let y = v.list_top;
    v.mouse(MouseEvent { button: 0, x: 5, y, press: true });
    v.draw();
    let (x, y) = (v.detail_content.detail_x + 2, v.detail_content.detail_first + 3);
    v.mouse(MouseEvent { button: 0, x, y, press: true });
    v.draw();
    assert!(v.detail_focus, "a click in the detail didn't give it the keys");
    let (x, y) = (v.close_x0, v.list_top - 1);
    v.mouse(MouseEvent { button: 0, x, y, press: true });
    assert!(!v.detail && !v.detail_focus, "the close button: detail {}, focus {}", v.detail, v.detail_focus);
}

// Esc in the rule editor goes back to where it was opened from: the overrides list, or the
// request list.
#[test]
fn editor_escape_goes_back() {
    let mut v = test_net_viewer();
    v.open_overrides_list();
    v.handle_key(b"\r");
    assert_eq!(v.focus, NetFocus::NetEditor, "Enter on a rule: focus {:?}", v.focus);
    v.handle_key(&[0x1b]);
    assert!(
        v.focus == NetFocus::NetOverrides && v.ovui.draft.is_none(),
        "Esc in an editor opened from the list: focus {:?}, want the list",
        v.focus
    );
    v.handle_key(&[0x1b]);
    assert_eq!(v.focus, NetFocus::NetList, "Esc on the overrides list: focus {:?}", v.focus);
    v.open_editor(blank_rule("example.com"), true, "");
    v.handle_key(&[0x1b]);
    assert_eq!(
        v.focus,
        NetFocus::NetList,
        "Esc in an editor opened from a request: focus {:?}, want the request list",
        v.focus
    );
}

// A path too long for its column keeps its end, and a narrow list gives up Size and Host
// before it gives up the path.
#[test]
fn net_list_keeps_the_path_readable() {
    let mut v = test_net_viewer();
    v.upsert(&[NetTransaction {
        id: "D".into(),
        method: "GET".into(),
        host: "payments.example.com".into(),
        status_code: int_ptr(200),
        url: "https://payments.example.com/v1/customers/12345678-aaaa-bbbb-cccc/card-applications/step"
            .into(),
        ..Default::default()
    }]);
    let rows = v.list_column(67, 8);
    let header = strip_sgr(&rows[0]);
    assert!(
        !header.contains("HOST") && !header.contains("SIZE") && header.contains("TIME"),
        "a 67-cell list shows the columns {header:?}; want Path and Time, without Host and Size"
    );
    let last = strip_sgr(&rows[4]);
    assert!(
        last.contains('…') && last.contains("applications/step"),
        "the long path reads {last:?}; want its end kept"
    );
    let wide = strip_sgr(&v.list_column(150, 8)[0]);
    for col in ["HOST", "PATH", "SIZE", "TIME"] {
        assert!(wide.contains(col), "a 150-cell list has no {col} column: {wide:?}");
    }
}

// A rule's switch is a click target on each of its rows: the name, the pattern and the padding.
#[test]
fn rule_switch_toggles() {
    let mut v = test_net_viewer();
    v.open_overrides_list();
    let (box_, _top, _left) = v.overrides_box(40, 150);
    assert!(!box_.is_empty(), "no overrides popup drawn");
    let rows: Vec<i64> = v.ovui.rule_rows.keys().copied().collect();
    assert_eq!(rows.len(), 3, "the rule is drawn on {} rows", rows.len());
    for row in rows {
        let width = strip_sgr(&box_[row as usize]).chars().count() as i64 - 3;
        let found = v.ovui.hits.iter().any(|h| h.row == row && h.x1 == width && h.x1 - h.x0 >= TOGGLE_CELLS);
        assert!(
            found,
            "box row {row} has no switch target at its right: {:?}",
            strip_sgr(&box_[row as usize])
        );
    }
}

// The banner for an app that came back without the agent: two rows when tall, the button on
// the second, and on the iOS Simulator the setting to relaunch without asking.
#[test]
fn attach_banner() {
    let mut v = test_net_viewer();
    v.device.platform = "iosSimulator".into();
    v.state.attach_state =
        ArmingState { state: "detached".into(), app_id: "com.example.app".into(), ..Default::default() };
    let (tx, writes) = crossbeam_channel::bounded::<bool>(1);
    let _saved = WRITE_BOOL_DEFAULT.set(Arc::new(move |key: &str, value: bool| {
        if key == AUTO_REATTACH_KEY {
            let _ = tx.send(value);
        }
        Ok(())
    }));

    let rows = v.banner(150, true, 4);
    assert!(
        rows.len() == 2
            && strip_sgr(&rows[1]).contains("Relaunch & re-attach")
            && strip_sgr(&rows[1]).contains("Re-attach to iOS Simulator apps automatically"),
        "tall banner: {rows:?}"
    );
    for row in &rows {
        let got = plain_width(row);
        assert_eq!(got, 150, "banner row is {got} cells in 150");
    }
    assert_eq!(v.banner_hits.len(), 2, "{} banner buttons, want 2", v.banner_hits.len());
    let (x, y) = (v.banner_hits[1].x0, v.banner_hits[1].row);
    let hit = v.banner_hit(MouseEvent { x, y, ..Default::default() });
    let wrote = writes.recv_timeout(Duration::from_secs(2)).unwrap_or(false);
    assert!(hit && v.auto_reattach && wrote, "a click on the switch didn't turn the setting on");

    // Short panes keep it to one row with the button at the right; Android has no such setting.
    v.banner_hits = Vec::new();
    v.device.platform = "android".into();
    let short = v.banner(120, false, 4);
    assert!(
        short.len() == 1
            && plain_width(&short[0]) == 120
            && strip_sgr(&short[0]).trim_end_matches(' ').ends_with("Relaunch & re-attach"),
        "short banner: {short:?}"
    );
    v.banner_hits = Vec::new();
    let rows = v.banner(150, true, 4);
    assert!(
        !strip_sgr(&rows[1]).contains("automatically"),
        "the Android banner offers the simulator setting: {:?}",
        rows[1]
    );
}

// The network toolbar keeps its filter at 80 columns, at either height: the chips lose their
// padding, then Export HAR goes, before the filter is left out. A long app name is clipped, and
// no row is wider than the pane.
#[test]
fn net_toolbar_keeps_the_filter() {
    let mut v = test_net_viewer();
    for height in [1, 3] {
        let got = strip_sgr(&v.toolbar(80, height).join("\n"));
        assert!(got.contains("Filter by URL"), "a {height}-row toolbar at 80 columns has no filter: {got:?}");
    }
    v.state.target_package = format!("com.example.{}", "myapplication".repeat(4));
    let got = strip_sgr(&v.toolbar(120, 1).join("\n"));
    assert!(got.contains('…'), "a long app name isn't clipped: {got:?}");
    for cols in 1..=200 {
        for height in [1, 3] {
            for row in v.toolbar(cols, height) {
                let w = cell_width(&strip_sgr(&row));
                assert!(w <= cols, "a {height}-row toolbar is {w} cells in a {cols}-cell pane");
            }
        }
    }
}

// A detail too narrow for every tab keeps the active tab in view, with a click target on it.
#[test]
fn net_detail_keeps_the_active_tab() {
    let mut v = test_net_viewer();
    let _size = set_term_size(30, 80);
    v.handle_key(b"\r");
    v.draw();
    let w = 80 - v.list_w - 1;
    for tab in [TAB_RESPONSE, TAB_TIMING, TAB_OVERVIEW] {
        v.set_tab(tab);
        let row = strip_sgr(&v.detail_column(w, 20)[1]);
        let name = NET_TABS[tab as usize];
        let at = row.find(&format!("{name} ")).map_or(-1, |i| i as i64);
        if at < 1 {
            panic!("at 80 columns the active tab {name} isn't drawn: {row:?}");
        }
        // The detail starts past the list and its divider; the target starts on the tab's leading
        // space.
        let x0 = v.list_w + 2 + row[..at as usize].chars().count() as i64 - 1;
        let found = v.tab_hits.iter().any(|h| h.x0 == x0 && h.x1 == x0 + name.len() as i64 + 1);
        let hits: Vec<(i64, i64)> = v.tab_hits.iter().map(|h| (h.x0, h.x1)).collect();
        assert!(found, "at 80 columns no click target is on the {name} tab (x {x0}): {hits:?}");
    }
}

// The certificate banner fills the pane's width on every row, and wraps a long outcome.
#[test]
fn setup_banner_width() {
    let mut v = test_net_viewer();
    v.state = NetState {
        is_running: true,
        selected_source_id: "mitm".into(),
        proxy_needs_setup: true,
        ..Default::default()
    };
    for cols in [150, 80, 40, 3] {
        let rows = v.setup_banner(cols);
        assert!(!rows.is_empty(), "{cols} cols: no rows");
        for row in &rows {
            let got = plain_width(row);
            assert_eq!(got, cols, "{cols} cols: banner row is {got} cells: {:?}", strip_sgr(row));
        }
    }
    let row = strip_sgr(&v.setup_banner(150)[0]);
    assert!(
        row.contains("Install Jaca's certificate on the device: I install · x dismiss"),
        "prompt: {row:?}"
    );
    v.setup = install_outcome(Ok(InstallCaResult { outcome: "needsUser".into(), ..Default::default() }));
    let rows = v.setup_banner(60);
    assert!(
        rows.len() >= 2 && rows.len() as i64 <= SETUP_BANNER_MAX_ROWS,
        "a long outcome in 60 cols takes {} rows",
        rows.len()
    );
    // Drawn, the banner sits above the list, which moves down to make room.
    let _size = set_term_size(30, 120);
    v.opened = true;
    v.draw();
    let with_banner = v.list_top;
    (v.setup, v.state.proxy_needs_setup) = (SetupBanner::default(), false);
    v.draw();
    assert!(
        with_banner > v.list_top,
        "the list starts at row {with_banner} with the banner and {} without",
        v.list_top
    );
}
