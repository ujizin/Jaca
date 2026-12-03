//! Port of logs_test.go.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use super::*;
use crate::*;

fn filter_with(change: impl FnOnce(&mut LogFilter)) -> LogFilter {
    let mut f = LogFilter { hide_system_logs: true, ..Default::default() };
    change(&mut f);
    f.compile();
    f
}

#[test]
fn log_filter_matches() {
    let line = LogLine {
        level: 2,
        tag: "OkHttp".into(),
        pid: 10,
        message: "GET /Users 200".into(),
        ..Default::default()
    };
    let pids =
        |list: &[i32]| -> Option<HashMap<i32, bool>> { Some(list.iter().map(|p| (*p, true)).collect()) };
    let cases: Vec<(&str, LogFilter, LogLine, bool)> = vec![
        ("default keeps a line", filter_with(|_| {}), line.clone(), true),
        ("below the minimum level", filter_with(|f| f.min_level = 3), line.clone(), false),
        ("at the minimum level", filter_with(|f| f.min_level = 2), line.clone(), true),
        ("text in the message, any case", filter_with(|f| f.query = "/users".into()), line.clone(), true),
        ("text in the tag", filter_with(|f| f.query = "okhttp".into()), line.clone(), true),
        ("text nowhere", filter_with(|f| f.query = "POST".into()), line.clone(), false),
        (
            "regex over tag and message",
            filter_with(|f| (f.query, f.is_regex) = (r"^okhttp get .*\d{3}$".into(), true)),
            line.clone(),
            true,
        ),
        (
            "regex that doesn't match",
            filter_with(|f| (f.query, f.is_regex) = (r"5\d\d$".into(), true)),
            line.clone(),
            false,
        ),
        (
            "invalid regex matches nothing",
            filter_with(|f| (f.query, f.is_regex) = ("(".into(), true)),
            line.clone(),
            false,
        ),
        ("regex characters as plain text", filter_with(|f| f.query = "(".into()), line.clone(), false),
        ("pid in the package", filter_with(|f| f.pids = pids(&[10])), line.clone(), true),
        ("pid outside the package", filter_with(|f| f.pids = pids(&[11])), line.clone(), false),
        ("package with no pid yet", filter_with(|f| f.pids = pids(&[])), line.clone(), false),
        (
            "console output ignores the pid filter",
            filter_with(|f| f.pids = pids(&[])),
            LogLine { level: 2, pid: -1, message: "print".into(), console: true, ..Default::default() },
            true,
        ),
        (
            "system logs hidden",
            filter_with(|_| {}),
            LogLine { level: 2, tag: "com.apple.network".into(), ..Default::default() },
            false,
        ),
        (
            "system logs shown",
            filter_with(|f| f.hide_system_logs = false),
            LogLine { level: 2, tag: "com.apple.network".into(), ..Default::default() },
            true,
        ),
        (
            "a marker passes every filter",
            filter_with(|f| (f.min_level, f.query) = (5, "nothing".into())),
            LogLine { marker: true, message: "Process started".into(), ..Default::default() },
            true,
        ),
    ];
    for (name, filter, line, want) in cases {
        let got = filter.matches(&line);
        assert_eq!(got, want, "{name}: matches = {got}, want {want}");
    }
}

#[test]
fn text_input_edits_at_the_end() {
    let mut input = TextInput::default();
    let steps: Vec<(&[u8], bool, &str)> = vec![
        (&[0x7f], false, ""),
        (b"a", true, "a"),
        ("çé".as_bytes(), true, "açé"),
        (&[0x1b, b'[', b'A'], false, "açé"),
        (&[0x7f], true, "aç"),
        (b"x\ty", true, "açxy"),
        (&[0x15], true, ""),
        (&[0x15], false, ""),
    ];
    for (i, (key, want_changed, want)) in steps.into_iter().enumerate() {
        let changed = input.handle(key);
        assert!(
            changed == want_changed && input.string() == want,
            "step {i}: changed = {changed}, text = {:?}; want {want_changed}, {want:?}",
            input.string()
        );
    }
}

#[test]
fn tail_cells_() {
    for (input, w, want) in [("abc", 5, "abc"), ("abcdef", 3, "def"), ("日本語", 4, "本語"), ("abc", 0, "")]
    {
        let got = tail_cells(input, w);
        assert_eq!(got, want, "tail_cells({input:?}, {w}) = {got:?}, want {want:?}");
    }
}

/// SGR matches an SGR escape sequence (Go's `sgr`, term.go's sgrPattern), to read drawn rows as
/// plain text: `SGR.replace_all(row, "")`.
pub static SGR: LazyLock<regex::Regex> = LazyLock::new(|| {
    // SGR_PATTERN is a constant that compiles.
    regex::Regex::new(SGR_PATTERN).unwrap()
});

fn plain(s: &str) -> String {
    SGR.replace_all(s, "").into_owned()
}

// The toolbar and status bar never exceed the pane width, whatever it is: a wider row would
// wrap and scroll the frame.
#[test]
fn log_viewer_rows_fit_the_pane() {
    let mut v = LogViewer {
        device: Device {
            id: "x".into(),
            platform: "iosSimulator".into(),
            model: "iPhone 17 Pro Max".into(),
            ..Default::default()
        },
        follow: true,
        ..Default::default()
    };
    v.search.set("a long filter text that will not fit in a narrow field");
    v.pkg.set("com.example.app");
    (v.total, v.dropped, v.paused) = (123456, 789, true);
    for cols in 1..=200 {
        for focus in [LogFocus::FocusLog, LogFocus::FocusSearch, LogFocus::FocusPackage] {
            v.focus = focus;
            for height in [1, 3] {
                for row in v.toolbar(cols, height) {
                    let w = cell_width(&plain(&row));
                    assert!(
                        w <= cols,
                        "a {height}-row toolbar is {w} cells in a {cols}-cell pane (focus {focus:?})"
                    );
                }
            }
        }
        let w = cell_width(&plain(&v.status_bar(cols)));
        assert!(w <= cols, "status bar is {w} cells in a {cols}-cell pane");
    }
}

// At 80 columns both text fields are drawn, at either toolbar height: the chips lose their
// padding before a field is left out.
#[test]
fn log_toolbar_keeps_both_fields() {
    for platform in ["android", "iosSimulator"] {
        let mut v = LogViewer {
            device: Device {
                id: "x".into(),
                platform: platform.into(),
                model: "Pixel 9".into(),
                ..Default::default()
            },
            follow: true,
            ..Default::default()
        };
        for height in [1, 3] {
            let got = plain(&v.toolbar(80, height).join("\n"));
            // The package field can be too narrow for its whole placeholder.
            for want in ["Filter text", "Packag"] {
                assert!(
                    got.contains(want),
                    "{platform}, a {height}-row toolbar at 80 columns has no {want:?} field: {got:?}"
                );
            }
        }
    }
}

#[test]
fn app_value_by_platform() {
    let mut v = LogViewer {
        apps: vec![AppEntry { id: "com.example".into(), name: Some("Example".into()), ..Default::default() }],
        ..Default::default()
    };
    v.device.platform = "android".into();
    let got = v.app_value(1);
    assert_eq!(got, "com.example", "android targets {got:?}, want the package id");
    v.device.platform = "iosDevice".into();
    let got = v.app_value(1);
    assert_eq!(got, "Example", "a physical iOS device targets {got:?}, want the process name");
    let got = v.app_value(0);
    assert_eq!(got, "", "All processes targets {got:?}, want empty");
    let got = v.app_value(7);
    assert_eq!(got, "", "a row past the list targets {got:?}, want empty");
}

// A log row is exactly the pane's width at any size, markers included, so rows never wrap.
#[test]
fn render_log_line_fills_the_pane() {
    let lines = [
        LogLine { level: 0, tag: "Tag".into(), pid: 123, message: "short".into(), ..Default::default() },
        LogLine {
            level: 4,
            tag: "a.very.long.tag.name.that.overflows.its.column".into(),
            pid: 99999,
            message: "a long message that runs well past the right edge of any narrow pane, 日本語".into(),
            ..Default::default()
        },
        LogLine { level: 9, message: "a level this build doesn't know".into(), ..Default::default() },
        LogLine { marker: true, message: "Process died".into(), ..Default::default() },
        LogLine {
            marker: true,
            critical: true,
            message: "FATAL EXCEPTION in a process with quite a long name indeed".into(),
            ..Default::default()
        },
    ];
    for cols in 1..=200 {
        for (i, l) in lines.iter().enumerate() {
            let w = cell_width(&plain(&render_log_line(l, cols)));
            assert_eq!(w, cols, "line {i} is {w} cells in a {cols}-cell pane");
        }
    }
}

#[test]
#[allow(clippy::type_complexity)]
fn split_input_() {
    let cases: Vec<(&str, &[u8], Vec<&[u8]>, &[u8])> = vec![
        ("one key", b"j", vec![b"j"], b""),
        ("repeated keys count one by one", b"jjk", vec![b"j", b"j", b"k"], b""),
        ("an arrow", b"\x1b[A", vec![b"\x1b[A"], b""),
        ("Esc on its own", b"\x1b", vec![b"\x1b"], b""),
        ("keys around a sequence", b"a\x1b[5~b", vec![b"a", b"\x1b[5~", b"b"], b""),
        (
            "two mouse reports in one read",
            b"\x1b[<64;10;5M\x1b[<0;3;1M",
            vec![b"\x1b[<64;10;5M", b"\x1b[<0;3;1M"],
            b"",
        ),
        ("a report cut short waits for the rest", b"x\x1b[<0;12", vec![b"x"], b"\x1b[<0;12"),
        ("a character cut short waits for the rest", b"a\xc3", vec![b"a"], b"\xc3"),
        ("a paste stays whole", b"com.example.app", vec![b"com.example.app"], b""),
        ("an arrow in application mode", b"\x1bOA", vec![b"\x1bOA"], b""),
    ];
    for (name, input, want_keys, want_rest) in cases {
        let (keys, rest) = split_input(input);
        let want: Vec<Vec<u8>> = want_keys.iter().map(|k| k.to_vec()).collect();
        assert!(
            keys == want && rest == want_rest,
            "{name}: keys {:?} rest {:?}, want {:?} {:?}",
            keys.iter().map(|k| go_quote_bytes(k)).collect::<Vec<_>>(),
            go_quote_bytes(&rest),
            want_keys.iter().map(|k| go_quote_bytes(k)).collect::<Vec<_>>(),
            go_quote_bytes(want_rest)
        );
    }
}

#[test]
fn parse_mouse_() {
    let m = parse_mouse(b"\x1b[<0;12;3M");
    assert!(m == Some(MouseEvent { button: 0, x: 12, y: 3, press: true }), "press parsed as {m:?}");
    let m = parse_mouse(b"\x1b[<65;1;40m");
    assert!(m.is_some_and(|m| m.button == 65 && !m.press), "release parsed as {m:?}");
    for bad in ["\x1b[A", "\x1b[<0;1M", "\x1b[<a;1;1M", "j"] {
        assert!(parse_mouse(bad.as_bytes()).is_none(), "{bad:?} parsed as a mouse report");
    }
}

// A click lands on what is drawn under it: a level chip sets the level, a field takes the focus.
#[test]
fn toolbar_clicks() {
    let mut v = LogViewer {
        device: Device { platform: "android".into(), ..Default::default() },
        follow: true,
        ..Default::default()
    };
    let rows = v.toolbar(160, 3);
    let plain_row = plain(&rows[1]);
    let column = |label: &str| -> i64 {
        let Some(i) = plain_row.find(label) else {
            panic!("{label:?} is not in the toolbar: {plain_row:?}");
        };
        cell_width(&plain_row[..i]) + 1
    };
    v.mouse(MouseEvent { button: 0, x: column("W"), y: 1, press: true });
    assert_eq!(v.filter.min_level, 3, "a click on W set level {}, want 3", v.filter.min_level);
    v.mouse(MouseEvent { button: 0, x: column(".*"), y: 3, press: true });
    assert!(v.filter.is_regex, "a click on .* didn't turn regex on");
    v.toolbar(160, 3);
    v.mouse(MouseEvent { button: 0, x: column("Package id…") + 2, y: 2, press: true });
    assert_eq!(v.focus, LogFocus::FocusPackage, "a click on the package field left focus {:?}", v.focus);
    v.mouse(MouseEvent { button: 0, x: column("W"), y: 2, press: false });
    assert_eq!(v.focus, LogFocus::FocusPackage, "a button release acted as a click");
}

// The keys popup fits any pane, and is dismissed by the same key that opens it or by a click.
#[test]
fn help_popup() {
    let mut v = LogViewer {
        device: Device { platform: "android".into(), ..Default::default() },
        follow: true,
        ..Default::default()
    };
    for rows in 1..=40 {
        for cols in 1..=120 {
            let box_ = v.help_box(rows, cols);
            assert!(box_.len() as i64 <= rows, "the popup is {} rows in a {rows}-row pane", box_.len());
            for row in &box_ {
                let w = cell_width(&plain(row));
                assert!(w <= cols, "a popup row is {w} cells in a {cols}-cell pane");
            }
        }
    }
    // A help popup too tall for the pane gives up its blank rows, then takes two columns, before
    // it cuts keys: Quit, the last key, stays.
    let nv = test_net_viewer();
    let (cv, _) = test_cloud_viewer();
    let cloud_keys = cv.borrow().help_keys();
    for (name, keys, rows, cols) in [("network", nv.help_keys(), 24, 80), ("cloud", cloud_keys, 20, 160)] {
        let box_ = keys_box(&keys, rows, cols);
        assert!(
            !box_.is_empty() && box_.len() as i64 <= rows,
            "the {name} help is {} rows in a {rows}-row pane",
            box_.len()
        );
        let got = plain(&box_.join("\n"));
        assert!(got.contains("Quit"), "the {name} help at {rows}x{cols} has no Quit:\n{got}");
        for (i, row) in box_.iter().enumerate() {
            let w = plain_width(row);
            assert!(
                w == plain_width(&box_[0]) && w <= cols,
                "the {name} help: row {i} is {w} cells, the border {}",
                plain_width(&box_[0])
            );
        }
    }
    v.handle_key(b"?");
    assert_eq!(v.focus, LogFocus::FocusHelp, "? didn't open the popup");
    v.handle_key(b"1");
    assert!(
        v.focus == LogFocus::FocusHelp && v.filter.min_level == 0,
        "a key reached the viewer under the popup"
    );
    v.handle_key(&[0x1b]);
    assert_eq!(v.focus, LogFocus::FocusLog, "Esc didn't dismiss the popup");
    v.handle_key(b"?");
    v.mouse(MouseEvent { button: 0, x: 1, y: 1, press: true });
    assert_eq!(v.focus, LogFocus::FocusLog, "a click didn't dismiss the popup");
}

#[test]
fn copy_format() {
    let at = go_time::date(2024, 3, 15, 14, 23, 45, 678_000_000, go_time::Loc::Local);
    let line = LogLine {
        time: at.timestamp_nanos_opt().unwrap_or_default() as f64 / 1e9,
        level: 4,
        tag: "AuthService".into(),
        pid: 1234,
        message: "Login failed for user 42".into(),
        ..Default::default()
    };
    let fmt = |template: &str, date_format: &str| LogCopyFormat {
        template: template.into(),
        date_format: date_format.into(),
    };
    let cases = [
        (
            DEFAULT_COPY_FORMAT.clone(),
            line.clone(),
            "14:23:45.678 Error AuthService  Login failed for user 42",
        ),
        (fmt("[{level}] {message}", ""), line.clone(), "[Error] Login failed for user 42"),
        (
            fmt("{date} {tag}  {message}", "yyyy-MM-dd HH:mm:ss"),
            line.clone(),
            "2024-03-15 14:23:45 AuthService  Login failed for user 42",
        ),
        (fmt("{date}  {message}", "mm:ss"), line.clone(), "23:45  Login failed for user 42"),
        (
            fmt("{levelShort} {pid} {unknown} {message}", ""),
            line.clone(),
            "E 1234 {unknown} Login failed for user 42",
        ),
        // An empty token takes one neighbouring space with it.
        (
            fmt("[{level}] {tag} {message}", ""),
            LogLine { level: 2, message: "hi".into(), ..Default::default() },
            "[Info] hi",
        ),
        (fmt("{date} {message}", ""), line.clone(), "Login failed for user 42"),
    ];
    for (format, l, want) in cases {
        let got = format.render(&l);
        assert_eq!(got, want, "{:?} rendered {got:?}, want {want:?}", format.template);
    }
    let got = render_lines(
        &[line.clone(), LogLine { level: 2, message: "ok".into(), ..Default::default() }],
        &DEFAULT_COPY_FORMAT,
        true,
    );
    assert_eq!(got, "[E] Login failed for user 42\n[I] ok", "messages only rendered {got:?}");
    let got = format_swift_date(&at, "hh:mm a 'at' yy");
    assert_eq!(got, "02:23 PM at 24", "format_swift_date = {got:?}");
}

// The saved format survives a round trip, and an old or broken file reads as the default.
#[test]
fn copy_format_file() {
    let path = test_temp_dir().join("sub").join("log-copy-format.json");
    let path = path.to_string_lossy().into_owned();
    let got = load_copy_format(&path);
    assert_eq!(got, *DEFAULT_COPY_FORMAT, "a missing file loaded {got:?}");
    let want = COPY_PRESETS[4].format.clone();
    save_copy_format(&path, &want).unwrap();
    let got = load_copy_format(&path);
    assert_eq!(got, want, "loaded {got:?}, want {want:?}");
    std::fs::write(&path, r#"{"template":"{message}"}"#).unwrap();
    let got = load_copy_format(&path);
    assert_eq!(
        got,
        LogCopyFormat { template: "{message}".into(), date_format: DEFAULT_COPY_FORMAT.date_format.clone() },
        "a file missing a key loaded {got:?}"
    );
    std::fs::write(&path, "not json").unwrap();
    let got = load_copy_format(&path);
    assert_eq!(got, *DEFAULT_COPY_FORMAT, "a broken file loaded {got:?}");
}

/// capture_clipboard replaces the pasteboard for a test and returns what gets copied (a channel
/// that holds 4, as in Go), with the guard that puts the real one back when it is dropped (Go's
/// t.Cleanup): `let (copied, _clipboard) = capture_clipboard();`.
#[allow(clippy::type_complexity)]
pub fn capture_clipboard()
-> (crossbeam_channel::Receiver<String>, SeamGuard<dyn Fn(&str) -> Res<()> + Send + Sync>) {
    let (tx, copied) = crossbeam_channel::bounded::<String>(4);
    let guard = COPY_TO_CLIPBOARD.set(Arc::new(move |text: &str| {
        let _ = tx.send(text.to_string());
        Ok(())
    }));
    (copied, guard)
}

/// selection_viewer is a viewer showing three of its five lines (seqs 2 to 4), as if drawn.
fn selection_viewer() -> LogViewer {
    // A pane that has quit: results posted to it (the copy after a rest) are dropped.
    let mut v = LogViewer {
        device: Device { platform: "android".into(), ..Default::default() },
        ..Default::default()
    };
    for seq in 1..=5u64 {
        v.visible.push(LogLine {
            seq,
            level: 2,
            tag: "Tag".into(),
            message: format!("line {seq}"),
            ..Default::default()
        });
    }
    (v.offset, v.log_top, v.row_lines) = (1, 4, v.visible[1..4].to_vec());
    v
}

pub fn seqs(lines: &[LogLine]) -> Vec<u64> {
    lines.iter().map(|l| l.seq).collect()
}

fn home_env() -> EnvGuard {
    EnvGuard::set("HOME", &test_temp_dir().to_string_lossy())
}

// One click selects the line under it and copies it whole; a drag extends the selection line by
// line in either direction; the toolbar selects nothing.
#[test]
fn click_and_drag_select_lines() {
    let (copied, _clipboard) = capture_clipboard();
    let _home = home_env(); // no saved copy format: the default applies
    let mut v = selection_viewer();

    v.mouse(MouseEvent { button: 0, x: 3, y: 2, press: true });
    assert!(!v.sel.on, "a press on the toolbar selected a line");
    v.mouse(MouseEvent { button: 0, x: 3, y: 5, press: true });
    v.mouse(MouseEvent { button: 0, x: 3, y: 5, press: false });
    let got = seqs(v.selected_lines());
    assert_eq!(got, vec![3], "a click selected lines {got:?}, want [3]");
    match copied.recv_timeout(Duration::from_secs(2)) {
        Ok(text) => assert!(text.ends_with("Info Tag  line 3"), "a click copied {text:?}"),
        Err(_) => panic!("a click copied nothing"),
    }

    v.mouse(MouseEvent { button: 0, x: 3, y: 6, press: true });
    v.mouse(MouseEvent { button: MOUSE_DRAG, x: 9, y: 4, press: true });
    let got = seqs(v.selected_lines());
    assert_eq!(got, vec![2, 3, 4], "an upward drag selected lines {got:?}, want [2 3 4]");
    v.mouse(MouseEvent { button: MOUSE_DRAG, x: 9, y: 5, press: false });
    let text = copied.recv().unwrap();
    assert!(
        text.matches('\n').count() == 1 && text.ends_with("line 4"),
        "the drag copied {text:?}, want lines 3 and 4"
    );
    assert!(!v.sel.dragging && v.sel.on, "releasing the button ended the selection, or left the drag going");
    v.handle_key(&[0x1b]);
    assert!(!v.sel.on, "Esc didn't drop the selection");
}

// Dragging past the top or bottom of the log lines scrolls that way and takes the selection
// with it, to the buffer's ends.
#[test]
fn drag_past_the_edge_scrolls() {
    let (_copied, _clipboard) = capture_clipboard();
    let mut v = selection_viewer();
    let (rows, _) = term_size();
    let room = rows - toolbar_rows(rows) - 1;
    for seq in 6..=(room as u64 + 20) {
        // more lines than fit on screen
        v.visible.push(LogLine { seq, ..Default::default() });
    }
    v.offset = 5;
    let (start, end) = v.window();
    v.row_lines = v.visible[start as usize..end as usize].to_vec();
    let anchor = v.row_lines[2].seq;

    v.mouse(MouseEvent { button: 0, x: 3, y: v.log_top + 2, press: true });
    v.mouse(MouseEvent { button: MOUSE_DRAG, x: 3, y: v.log_top - 1, press: true });
    assert!(
        v.sel.edge == -1 && v.offset == 6,
        "a drag above the lines left edge {}, offset {}; want -1, 6",
        v.sel.edge,
        v.offset
    );
    for _ in 0..3 {
        // the scheduled repeats
        v.edge_scroll();
    }
    let (top, _) = v.window();
    assert!(
        v.offset == 9 && v.sel.cursor == v.visible[top as usize].seq && v.sel.anchor == anchor,
        "after scrolling up: offset {}, selection {}..{}, top line {}",
        v.offset,
        v.sel.anchor,
        v.sel.cursor,
        v.visible[top as usize].seq
    );
    v.mouse(MouseEvent {
        button: MOUSE_DRAG,
        x: 3,
        y: v.log_top + v.row_lines.len() as i64 + 3,
        press: true,
    });
    for _ in 0..50 {
        v.edge_scroll();
    }
    let last = v.visible[v.visible.len() - 1].seq;
    assert!(
        v.offset == 0 && v.sel.cursor == last,
        "after scrolling down: offset {}, selection ends on {}, want the last line {last}",
        v.offset,
        v.sel.cursor
    );
    assert!(!v.follow, "the view went back to following the tail under a selection");
    v.mouse(MouseEvent { button: MOUSE_DRAG, x: 3, y: v.log_top + 1, press: false });
    let offset = v.offset;
    v.edge_scroll();
    assert!(v.offset == offset && !v.sel.scrolling, "the view kept scrolling after the button was released");
}

// A right click opens the app's row menu on the selection.
#[test]
fn row_menu() {
    let (_copied, _clipboard) = capture_clipboard();
    let mut v = selection_viewer();

    // A right click on a line selects it and offers the single-line labels.
    v.mouse(MouseEvent { button: 2, x: 5, y: 5, press: true });
    let got = seqs(v.selected_lines());
    assert!(
        v.focus == LogFocus::FocusMenu && got == vec![3],
        "a right click selected {got:?} with focus {:?}",
        v.focus
    );
    let labels = |v: &LogViewer| {
        let menu = v.menu.as_ref().unwrap();
        format!("{}|{}", menu.items[0].label, menu.items[1].label)
    };
    let got = labels(&v);
    assert_eq!(got, "Copy Line|Copy Message only", "menu labels {got:?}");
    let menu = v.menu.as_mut().unwrap();
    let box_ = menu.box_(30, 80);
    assert!(
        menu.item_at(menu.left + 2, menu.top + 1) == 0 && menu.item_at(menu.left + 2, menu.top + 4) == -1,
        "menu hit testing is off: {box_:?}"
    );
    // Down skips the separator; Enter on Select All takes every line, on screen or not.
    for _ in 0..3 {
        v.handle_key(b"j");
    }
    let selected = v.menu.as_ref().unwrap().selected;
    assert_eq!(selected, 4, "three steps down landed on item {selected}, want Select All (4)");
    v.handle_key(b"\r");
    assert!(
        v.focus == LogFocus::FocusLog && v.selected_lines().len() == 5,
        "Select All selected {} lines, want 5",
        v.selected_lines().len()
    );
    // With several lines selected, a right click inside keeps them and counts them.
    v.mouse(MouseEvent { button: 2, x: 5, y: 4, press: true });
    let got = labels(&v);
    assert_eq!(got, "Copy 5 Lines|Copy 5 Messages only", "menu labels {got:?}");
    v.handle_key(&[0x1b]);
    assert!(
        v.focus == LogFocus::FocusLog && v.sel.on,
        "Esc on the menu didn't close it and keep the selection"
    );
    // A menu that would run off the pane is moved inside it.
    v.open_row_menu(79, 29);
    let menu = v.menu.as_mut().unwrap();
    let box_ = menu.box_(30, 80);
    assert!(
        !(menu.left + menu.width - 1 > 80 || menu.top + box_.len() as i64 - 1 > 30),
        "the menu runs off the pane: left {} width {} top {} rows {}",
        menu.left,
        menu.width,
        menu.top,
        box_.len()
    );
}

// Shift+PgDn follows the tail again; scrolling up leaves it, scrolling down doesn't.
#[test]
fn follow_tail_keys() {
    let mut v = selection_viewer();
    for seq in 6..=200u64 {
        // more lines than fit on screen
        v.visible.push(LogLine { seq, ..Default::default() });
    }
    (v.offset, v.follow) = (0, true);
    v.handle_key(b"j");
    assert!(v.follow, "scrolling down left Follow tail");
    v.handle_key(b"k");
    assert!(
        !v.follow && v.offset == 1,
        "scrolling up kept Follow tail: follow {}, offset {}",
        v.follow,
        v.offset
    );
    v.handle_key(b"\x1b[6;2~");
    assert!(v.follow && v.offset == 0, "Shift+PgDn left follow {}, offset {}", v.follow, v.offset);
}

// The Copy format popup: a preset fills the fields, the example follows what is typed, and
// nothing is saved before Save.
#[test]
fn format_editor() {
    let home = test_temp_dir();
    let _home = EnvGuard::set("HOME", &home.to_string_lossy());
    let mut v = selection_viewer();
    v.handle_key(b"y");
    assert!(
        v.focus == LogFocus::FocusFormat && v.editor.as_ref().unwrap().focus == 0,
        "y opened focus {:?} on stop {}, want the popup on the preset in use",
        v.focus,
        v.editor.as_ref().map_or(-1, |e| e.focus)
    );
    for rows in 1..=40 {
        for cols in 1..=120 {
            let box_ = v.editor.as_mut().unwrap().box_(rows, cols);
            assert!(box_.len() as i64 <= rows, "the popup is {} rows in a {rows}-row pane", box_.len());
            for row in &box_ {
                let w = cell_width(&plain(row));
                assert!(w <= cols, "a popup row is {w} cells in a {cols}-cell pane");
            }
        }
    }
    // Down to the third preset, Enter takes it.
    v.handle_key(b"\x1b[B");
    v.handle_key(b"\x1b[B");
    v.handle_key(b"\r");
    let got = v.editor.as_ref().unwrap().format();
    assert_eq!(got, COPY_PRESETS[2].format, "the third preset set {got:?}");
    let got = v.editor.as_ref().unwrap().format().render_sample();
    assert_eq!(got, "[ERROR] Login failed for user 42", "example {got:?}");
    // A click on the FORMAT field focuses it; typing edits the template.
    // In the full layout the fields sit two rows under their labels, FORMAT on the left.
    let box_ = v.editor.as_mut().unwrap().box_(40, 120);
    let mut labels = 0;
    for (i, row) in box_.iter().enumerate() {
        if row.contains("DATE FORMAT") {
            labels = i as i64;
        }
    }
    let (left, top) = (v.editor.as_ref().unwrap().left, v.editor.as_ref().unwrap().top);
    v.mouse(MouseEvent { button: 0, x: left + 10, y: top + labels + 2, press: true });
    let focus = v.editor.as_ref().unwrap().focus;
    assert_eq!(
        focus,
        COPY_PRESETS.len() as i64 + EDIT_TEMPLATE,
        "a click on the FORMAT field focused stop {focus}"
    );
    v.handle_key(b"!");
    let got = v.editor.as_ref().unwrap().format().template;
    assert_eq!(got, "[{level}] {message}!", "typing in the field gave {got:?}");
    assert!(
        std::fs::metadata(home.join(".jaca").join("log-copy-format.json")).is_err(),
        "the format was saved before Save"
    );
    // Esc cancels: nothing saved. Reopened, Tab to Save and Enter saves.
    v.handle_key(&[0x1b]);
    assert!(
        v.focus == LogFocus::FocusLog && load_copy_format(&copy_format_path()) == *DEFAULT_COPY_FORMAT,
        "Esc didn't close the popup without saving"
    );
    v.handle_key(b"y");
    v.handle_key(b"\x1b[B");
    v.handle_key(b"\r"); // the second preset
    while v.editor.as_ref().unwrap().focus != COPY_PRESETS.len() as i64 + EDIT_SAVE {
        v.handle_key(b"\t");
    }
    v.handle_key(b"\r");
    assert!(
        v.focus == LogFocus::FocusLog && load_copy_format(&copy_format_path()) == COPY_PRESETS[1].format,
        "Save left focus {:?} and saved {:?}",
        v.focus,
        load_copy_format(&copy_format_path())
    );
}

// Help and Copy format in the status bar are clickable where they are drawn.
#[test]
fn status_bar_buttons() {
    let _home = home_env();
    let mut v = selection_viewer();
    let (rows, cols) = term_size();
    let bar = plain(&v.status_bar(cols));
    let column = |label: &str| cell_width(&bar[..bar.find(label).unwrap()]) + 1;
    assert!(
        v.help_x0 == column("Help") && v.format_x0 == column("Copy format"),
        "buttons recorded at {} and {}, drawn at {} and {}",
        v.help_x0,
        v.format_x0,
        column("Help"),
        column("Copy format")
    );
    v.mouse(MouseEvent { button: 0, x: v.help_x0 + 1, y: rows, press: true });
    assert_eq!(v.focus, LogFocus::FocusHelp, "a click on Help left focus {:?}", v.focus);
    v.handle_key(&[0x1b]);
    v.mouse(MouseEvent { button: 0, x: v.format_x1, y: rows, press: true });
    assert_eq!(v.focus, LogFocus::FocusFormat, "a click on Copy format left focus {:?}", v.focus);
}

// The arrow at the right end of the package field opens the installed-apps list; the rest of
// the field takes the focus.
#[test]
fn package_field_arrow() {
    for height in [1, 3] {
        let mut v = selection_viewer();
        v.apps_loaded = true; // nothing to fetch
        let rows = v.toolbar(160, height);
        let plain_row = plain(&rows[rows.len() / 2]);
        let arrow = cell_width(&plain_row[..plain_row.find('▼').unwrap()]) + 1;
        v.mouse(MouseEvent { button: 0, x: arrow, y: 1, press: true });
        assert_eq!(
            v.focus,
            LogFocus::FocusApps,
            "height {height}: a click on the arrow left focus {:?}",
            v.focus
        );
        v.focus = LogFocus::FocusLog;
        v.mouse(MouseEvent { button: 0, x: arrow - 8, y: 1, press: true });
        assert_eq!(
            v.focus,
            LogFocus::FocusPackage,
            "height {height}: a click on the field left focus {:?}",
            v.focus
        );
    }
}

// The pane resolves Herdr's theme as Herdr does: the built-in theme named in its config, with
// the [theme.custom] colors on top.
#[test]
fn herdr_theme() {
    let (name, custom) = read_herdr_theme(
        r##"
onboarding = false

[theme]
name = "TokyoNight"   # an alias, any case
auto_switch = false

[theme.custom]
red = "#ff0000"  # with a comment
green = 'lightgreen'
yellow = "reset"
blue = not-a-string

[theme.custom.dark]
red = "#000000"

[ui]
name = "not the theme"
"##,
    );
    let want: HashMap<String, String> = [("red", "#ff0000"), ("green", "lightgreen"), ("yellow", "reset")]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    assert!(name == "TokyoNight" && custom == want, "read name {name:?}, custom {custom:?}");
    let theme = resolve_herdr_theme(&name, &custom);
    // Herdr's keybinds panel: text on panel_bg, an accent border.
    let got = theme_panel(&theme);
    assert_eq!(got, "\x1b[38;2;192;202;245;48;2;26;27;38m", "tokyo-night panel style {got:?}");
    let got = theme_accent(&theme);
    assert_eq!(got, "\x1b[38;2;122;162;247m", "tokyo-night accent {got:?}");
    for (token, fallback, want) in [
        ("red", "31", "38;2;255;0;0"),      // overridden
        ("green", "32", "92"),              // overridden with a name
        ("yellow", "33", "33"),             // a reset alias keeps the terminal's color
        ("blue", "34", "38;2;122;162;247"), // the theme's
    ] {
        let got = theme_fg(&theme, token, fallback);
        assert_eq!(got, want, "{token}: {got:?}, want {want:?}");
    }
    // No name is Herdr's default theme; an unknown one, or terminal, leaves the palette's colors.
    let got = resolve_herdr_theme("", &HashMap::new()).get("panel_bg").cloned().unwrap_or_default();
    assert_eq!(got, "#181825", "default theme panel_bg {got:?}, want catppuccin's");
    for name in ["terminal", "a-theme-from-the-future"] {
        let theme = resolve_herdr_theme(name, &HashMap::new());
        assert!(
            theme_panel(&theme).is_empty() && theme_fg(&theme, "red", "31") == "31",
            "theme {name:?} gave colors: {theme:?}"
        );
    }
    let panel: HashMap<String, String> = [("panel_bg", "reset"), ("text", "#ffffff")]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let got = theme_panel(&panel);
    assert_eq!(got, "\x1b[38;2;255;255;255m", "panel style with panel_bg reset {got:?}, want text alone");
    let params = color_params("#abc", true);
    assert_eq!(params.as_deref(), Some("48;2;170;187;204"), "short hex background: {params:?}");
    for bad in ["", "#12345", "rgb(1,2)", "rgb(1,2,300)", "transparent", "chartreuse"] {
        assert!(color_params(bad, false).is_none(), "{bad:?} parsed as a color");
    }
    for (name, palette) in HERDR_BUILTIN_THEMES.iter() {
        for (token, color) in palette {
            assert!(color_params(color, false).is_some(), "{name}.{token} = {color:?} isn't a color");
        }
    }
}

// A Copy format popup cut to fit a short pane keeps Save, and Save's click target is on the row
// that shows it.
#[test]
fn short_format_editor_keeps_save() {
    let mut editor = new_format_editor(&DEFAULT_COPY_FORMAT);
    let save = COPY_PRESETS.len() as i64 + EDIT_SAVE;
    for rows in 5..=24 {
        let box_ = editor.box_(rows, 80);
        assert!(
            !box_.is_empty() && box_.len() as i64 <= rows,
            "at {rows} rows the popup is {} rows",
            box_.len()
        );
        let mut found = false;
        for h in &editor.hits {
            if h.row >= box_.len() as i64 {
                panic!("at {rows} rows a click target is on row {} of a {}-row box", h.row, box_.len());
            }
            if h.focus == save {
                found = plain(&box_[h.row as usize]).contains("Save");
            }
        }
        assert!(found, "at {rows} rows Save isn't clickable where it is drawn:\n{}", plain(&box_.join("\n")));
    }
}

// Every row of a popup is the same width, so its right border is one straight line.
#[test]
fn popup_rows_are_one_width() {
    let mut v = selection_viewer();
    v.open_row_menu(5, 5);
    let mut editor = new_format_editor(&DEFAULT_COPY_FORMAT);
    let boxes = [
        ("help", v.help_box(40, 120)),
        ("menu", v.menu.as_mut().unwrap().box_(40, 120)),
        ("format", editor.box_(40, 120)),
        ("compact format", editor.box_(20, 60)),
    ];
    for (name, box_) in boxes {
        assert!(!box_.is_empty(), "{name}: no popup");
        for (i, row) in box_.iter().enumerate() {
            let (w, want) = (cell_width(&plain(row)), cell_width(&plain(&box_[0])));
            assert_eq!(w, want, "{name}: row {i} is {w} cells, the top border {want}");
        }
    }
}

/// The text filter lowercases rune by rune, as Go's strings.ToLower does: no final-sigma rule, and
/// U+0130 maps to a plain 'i'.
#[test]
fn log_filter_lowers_like_go() {
    let line = |message: &str| LogLine {
        level: 2,
        tag: "T".into(),
        pid: 1,
        message: message.into(),
        ..Default::default()
    };
    let sigma = filter_with(|f| f.query = "ΟΣ".into());
    assert!(sigma.matches(&line("ΟΣΤΑ")), "the query ΟΣ matches ΟΣΤΑ in Go");
    let dotted = filter_with(|f| f.query = "İs".into());
    assert!(dotted.matches(&line("this")), "the query İs is \"is\" in Go");
}

// devices.apps: a field of another type keeps its zero value and the rest of the list still
// decodes, as json.Unmarshal fills a []appEntry (Go: 2 entries, b with isUserApp false).
#[test]
fn apps_list_keeps_entries_with_a_bad_field() {
    let raw = r#"[{"id":"a","name":"A","isUserApp":true},{"id":"b","isUserApp":"yes"}]"#;
    let list = crate::rpc::decode_result::<Vec<AppEntry>>(Ok(Some(crate::rpc::raw_json(raw)))).unwrap();
    assert_eq!(
        list,
        vec![
            AppEntry { id: "a".into(), name: Some("A".into()), is_user_app: true },
            AppEntry { id: "b".into(), name: None, is_user_app: false },
        ]
    );
}

// A name of another type is a non-nil *string to "" in Go, so display() is "".
#[test]
fn apps_list_name_of_another_type_is_empty() {
    let raw = r#"[{"id":"a","name":5,"isUserApp":true},{"id":"b"},7,null,{"ID":"c","name":null}]"#;
    let list = crate::rpc::decode_result::<Vec<AppEntry>>(Ok(Some(crate::rpc::raw_json(raw)))).unwrap();
    assert_eq!(
        list,
        vec![
            AppEntry { id: "a".into(), name: Some(String::new()), is_user_app: true },
            AppEntry { id: "b".into(), name: None, is_user_app: false },
            AppEntry::default(),
            AppEntry::default(),
            AppEntry { id: "c".into(), name: None, is_user_app: false },
        ]
    );
    assert_eq!(list[0].display(), "");
    assert!(
        crate::rpc::decode_result::<Vec<AppEntry>>(Ok(Some(crate::rpc::raw_json(r#"{"id":"a"}"#)))).is_err()
    );
}

// A failed Save gives Go's PathError text: MkdirAll's ENOTDIR when a file is in the path, and
// os.WriteFile's "open <tmp>: ..." when the folder is read-only.
#[test]
fn copy_format_save_errors() {
    use std::os::unix::fs::PermissionsExt;
    let base = test_temp_dir();
    let file = base.join("jaca");
    std::fs::write(&file, "").unwrap();
    let path = file.join("log-copy-format.json").to_string_lossy().into_owned();
    let got = save_copy_format(&path, &DEFAULT_COPY_FORMAT).unwrap_err().to_string();
    assert_eq!(got, format!("mkdir {}: not a directory", file.display()));

    let ro = base.join("ro");
    std::fs::create_dir(&ro).unwrap();
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o500)).unwrap();
    let path = ro.join("log-copy-format.json").to_string_lossy().into_owned();
    let got = save_copy_format(&path, &DEFAULT_COPY_FORMAT).unwrap_err().to_string();
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(got, format!("open {path}.tmp: permission denied"));
}

// An export to a read-only file gives os.WriteFile's "open <path>: permission denied".
#[test]
fn export_write_error_is_go_path_error() {
    use std::os::unix::fs::PermissionsExt;
    let path = test_temp_dir().join("ro.log");
    std::fs::write(&path, "").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    let path = path.to_string_lossy().into_owned();
    let got = crate::logcopy::go_write_file(&path, b"x", 0o644).unwrap_err().to_string();
    assert_eq!(got, format!("open {path}: permission denied"));
}

// A number past f64 range is skipped in an unknown field and zeroes only a known field, as
// json.Unmarshal does (Go: 2 entries, a and b).
#[test]
fn apps_list_keeps_entries_with_a_huge_number() {
    let raw = r#"[{"id":"a","x":1e400},{"id":"b","isUserApp":1e400,"name":1e400}]"#;
    let list = crate::rpc::decode_result::<Vec<AppEntry>>(Ok(Some(crate::rpc::raw_json(raw)))).unwrap();
    assert_eq!(
        list,
        vec![
            AppEntry { id: "a".into(), name: None, is_user_app: false },
            AppEntry { id: "b".into(), name: Some(String::new()), is_user_app: false },
        ]
    );
}

// A run of 65536 or more letters pads like Go's "%0*d" (no panic), and above 1e6 it writes
// Go's "%!(BADWIDTH)".
#[test]
fn format_swift_date_pads_a_wide_run() {
    let at = go_time::date(2026, 1, 2, 5, 6, 7, 0, go_time::Loc::Local);
    let got = format_swift_date(&at, &"H".repeat(70000));
    assert_eq!(got.len(), 70000);
    assert!(got.starts_with("00000") && got.ends_with("05"), "format_swift_date = {:?}", &got[69990..]);
    assert_eq!(format_swift_date(&at, &"H".repeat(1_000_001)), "%!(BADWIDTH)5");
}

// json.Unmarshal ignores a null for a string, so a repeated key keeps the last string, also
// when the later copy differs in case (Go 1.27's loadCopyFormat).
#[test]
fn copy_format_repeated_key_keeps_value_on_null() {
    let path = test_temp_dir().join("log-copy-format.json");
    let path = path.to_string_lossy().into_owned();
    for (input, template, date_format) in [
        (r#"{"template":"a","template":null}"#, "a", "HH:mm:ss.SSS"),
        (r#"{"template":"a","TEMPLATE":null}"#, "a", "HH:mm:ss.SSS"),
        (r#"{"dateFormat":"x","dateFormat":null,"template":"t"}"#, "t", "x"),
    ] {
        std::fs::write(&path, input).unwrap();
        let got = load_copy_format(&path);
        let want = LogCopyFormat { template: template.into(), date_format: date_format.into() };
        assert_eq!(got, want, "load_copy_format({input})");
    }
}

// copyFormatPath is filepath.Join: it cleans a $HOME with ".." in it, so the saved format loads.
#[test]
fn copy_format_path_is_cleaned() {
    let base = test_temp_dir();
    std::fs::create_dir_all(base.join("h").join(".jaca")).unwrap();
    std::fs::write(
        base.join("h").join(".jaca").join("log-copy-format.json"),
        r#"{"template":"SAVED {message}","dateFormat":""}"#,
    )
    .unwrap();
    let home = format!("{}/missing/../h", base.display());
    let _home = EnvGuard::set("HOME", &home);
    let path = copy_format_path();
    assert_eq!(path, format!("{}/h/.jaca/log-copy-format.json", base.display()));
    assert_eq!(load_copy_format(&path).template, "SAVED {message}");
}

// Go's decoder reads every occurrence of a key into the same field: a later value of the wrong
// type leaves the earlier one, and a null sets the *string name to nil (Go 1.27).
#[test]
fn app_entry_repeated_keys_keep_value_on_type_error() {
    let got = unmarshal::<Vec<AppEntry>>(
        r#"[{"id":"a","id":5,"name":"x","name":5,"isUserApp":true,"isUserApp":"y"}]"#,
    )
    .unwrap();
    assert_eq!(got, vec![AppEntry { id: "a".into(), name: Some("x".into()), is_user_app: true }]);
    let got = unmarshal::<Vec<AppEntry>>(r#"[{"Id":"a","iD":7}]"#).unwrap();
    assert_eq!(got, vec![AppEntry { id: "a".into(), name: None, is_user_app: false }]);
    let got = unmarshal::<Vec<AppEntry>>(r#"[{"name":5},{"name":"x","name":null},{"name":null,"name":5}]"#)
        .unwrap();
    let names: Vec<Option<String>> = got.into_iter().map(|a| a.name).collect();
    assert_eq!(names, vec![Some(String::new()), None, Some(String::new())]);
}
