//! Port of overrideslist_test.go.

#![allow(clippy::type_complexity)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::*;
use crate::*;

// overrides_test.go's groupA and groupB, and groupC and groupD of its nested tests.
const GROUP_A: &str = "A0000000-0000-4000-8000-00000000000A";
const GROUP_B: &str = "B0000000-0000-4000-8000-00000000000B";
const GROUP_C: &str = "C0000000-0000-4000-8000-0000000000C1";
const GROUP_D: &str = "D0000000-0000-4000-8000-0000000000D1";

#[test]
fn follow_window_cases() {
    // TestFollowWindow
    for (start, selected, room, n, want) in [
        (0, 0, 5, 12, 0),
        (0, 4, 5, 12, 0), // still in view
        (0, 5, 5, 12, 1), // one past the end: move by one
        (5, 7, 5, 12, 5), // a row in view: no move
        (5, 3, 5, 12, 3), // above the window: it starts there
        (8, 11, 5, 9, 4), // the list got shorter: show as many as fit
        (3, 0, 5, 2, 0),  // fewer rules than room
        (2, 2, 0, 12, 2), // no room is one row
    ] {
        let got = follow_window(start, selected, room, n);
        assert_eq!(got, want, "follow_window({start}, {selected}, {room}, {n}) = {got}, want {want}");
    }
}

/// overrides_list_viewer is the network viewer with the overrides list open on twelve rules.
/// It is test_net_viewer's viewer (a NetViewer on a pane that has quit), so it returns what
/// test_net_viewer returns.
pub fn overrides_list_viewer() -> NetFixture {
    let mut v = test_net_viewer();
    let mut rules = Vec::new();
    for i in 0..12 {
        let mut r = new_override_rule();
        r.name = format!("Rule {i:02}");
        r.matcher.pattern = format!("https://api.example.com/{i:02}");
        rules.push(r);
    }
    v.set_overrides(OverridesState { rules, master_enabled: true, ..Default::default() });
    v.open_overrides_list();
    v
}

/// listed_rules is the names of the rules the list popup draws, in order.
fn listed_rules(v: &mut NetViewer, rows: i64) -> Vec<String> {
    let mut names = Vec::new();
    for row in v.list_box(rows, 120).unwrap().rows {
        let plain = SGR.replace_all(&row, "").to_string();
        if let Some(i) = plain.find("Rule ") {
            names.push(plain[i..i + 7].to_string());
        }
    }
    names
}

// Toggling a rule after scrolling leaves the list where it was (it used to jump back so the
// selected rule sat at the bottom, or to the first rule).
#[test]
fn overrides_list_keeps_its_scroll_when_a_rule_is_toggled() {
    let mut v = overrides_list_viewer();
    const ROWS: i64 = 40; // room for six rules
    listed_rules(&mut v, ROWS);
    for _ in 0..9 {
        v.overrides_key(b"\x1b[B");
        listed_rules(&mut v, ROWS);
    }
    let want = ["Rule 04", "Rule 05", "Rule 06", "Rule 07", "Rule 08", "Rule 09"].join(",");
    let got = listed_rules(&mut v, ROWS);
    assert_eq!(got.join(","), want, "scrolled to the tenth rule, the list shows {got:?}");
    // Up three rows: the selection is still in view, so the list holds still.
    for _ in 0..3 {
        v.overrides_key(b"\x1b[A");
        listed_rules(&mut v, ROWS);
    }
    // The toggle's result arrives as a new state with the rule disabled.
    let mut ov = v.overrides.clone();
    ov.rules[6].enabled = false;
    v.set_overrides(ov);
    let got = listed_rules(&mut v, ROWS);
    assert_eq!(got.join(","), want, "after toggling the seventh rule the list shows {got:?}, want {want}");
    // A click on the switch of a rule in view selects it and keeps the list too.
    v.ovui.selected = 5;
    let got = listed_rules(&mut v, ROWS);
    assert_eq!(got.join(","), want, "after selecting a rule in view the list shows {got:?}");
}

// A rule is its name, its pattern and a padding row; a divider row (the margin) separates it from
// the next one, with none after the last. The selection covers the padding row, and so do clicks.
#[test]
fn overrides_list_separates_rules() {
    let mut v = overrides_list_viewer();
    v.ovui.selected = 1;
    let b = v.list_box(40, 120).unwrap();
    let plain: Vec<String> = b
        .rows
        .iter()
        .map(|row| SGR.replace_all(row, "").trim_matches('│').trim_end_matches(' ').to_string())
        .collect();
    let mut dividers = 0;
    for (i, row) in plain.iter().enumerate() {
        if row.trim().is_empty() || !row.trim().trim_matches('─').is_empty() {
            continue;
        }
        dividers += 1;
        assert!(
            plain[i - 1].trim().is_empty() && plain[i - 2].contains("https://api.example.com/"),
            "divider at row {i} does not follow a rule's pattern and padding: {:?} / {:?}",
            plain[i - 2],
            plain[i - 1]
        );
        assert!(
            plain[i + 1].contains("Rule "),
            "divider at row {i} is not followed by the next rule: {:?}",
            plain[i + 1]
        );
    }
    assert_eq!(dividers, 5, "{dividers} dividers between six drawn rules, want 5:\n{}", plain.join("\n"));
    // The second rule's rows: its name, pattern and padding all carry the selection.
    let mut name = -1i64;
    for (i, row) in plain.iter().enumerate() {
        if row.contains("Rule 01") {
            name = i as i64;
        }
    }
    for row in name..name + 3 {
        assert!(
            b.rows[row as usize].contains(SELECTED_ROW_STYLE.as_str()),
            "row {} of the selected rule is not highlighted: {:?}",
            row - name,
            plain[row as usize]
        );
        let n = v.rule_at(row);
        assert_eq!(n, Some(1), "row {} of the selected rule maps to rule {n:?}", row - name);
    }
    assert!(v.rule_at(name + 3).is_none(), "the divider row belongs to a rule");
}

/// pipe_client is a client whose jacad is the other end of a pipe; it records each method called.
/// The jacad end answers every request with `{}`. The second value returns the requests recorded
/// so far, each the JSON object that was sent (`"method"`, `"params"`, `"id"`, `"jsonrpc"`).
/// Use it as the viewer's connection with `v.p = Pane::quit_with(c)` (Go's `v.p.c = c`).
pub fn pipe_client()
-> (Arc<Client>, Arc<dyn Fn() -> Vec<serde_json::Map<String, serde_json::Value>> + Send + Sync>) {
    let (near, far) = UnixStream::pair().unwrap();
    let c = Client::from_stream(near).unwrap();
    let calls: Arc<Mutex<Vec<Map<String, Value>>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&calls);
    thread::spawn(move || {
        let mut out = far.try_clone().unwrap();
        for line in BufReader::new(far).lines() {
            let Ok(line) = line else { break };
            let Ok(req) = serde_json::from_str::<Map<String, Value>>(&line) else { continue };
            let id = req.get("id").cloned().unwrap_or(Value::Null);
            lock(&recorded).push(req);
            let reply = json!({"jsonrpc": "2.0", "id": id, "result": {}});
            if out.write_all(format!("{reply}\n").as_bytes()).is_err() {
                break;
            }
        }
    });
    (c, Arc::new(move || lock(&calls).clone()))
}

#[test]
fn overrides_list_shift_enter_toggles() {
    let mut v = overrides_list_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    v.list_box(40, 120);
    v.overrides_key(b"\x1b[B");
    v.overrides_key(b"\x1b[B");

    for seq in ["\x1b[27;2;13~", "\x1b[13;2u"] {
        let got = key_for(&v.v, seq.as_bytes());
        assert_eq!(
            got,
            seq.as_bytes(),
            "the list popup got {:?} for Shift+Enter {seq:?}",
            String::from_utf8_lossy(&got)
        );
    }
    let k = key_for(&v.v, b"\x1b[27;2;13~");
    v.overrides_key(&k);
    assert!(v.focus == NetFocus::NetOverrides && v.ovui.draft.is_none(), "Shift+Enter opened the editor");
    let deadline = Instant::now() + Duration::from_secs(2);
    while calls().is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let got = calls();
    assert!(got.len() == 1 && got[0]["method"] == "overrides.setEnabled", "calls: {got:?}");
    let params = &got[0]["params"];
    assert!(
        params["id"] == v.overrides.rules[2].id.as_str() && params["enabled"] == false,
        "setEnabled params {params}, want the third rule turned off"
    );

    // Plain Enter still edits.
    let k = key_for(&v.v, b"\r");
    v.overrides_key(&k);
    assert!(v.focus == NetFocus::NetEditor, "Enter didn't open the editor");
}

// Everywhere but the list popup Shift+Enter is Enter, as it was before the terminal reported it.
#[test]
fn shift_enter_is_enter_elsewhere() {
    let v = test_net_viewer();
    let got = key_for(&v.v, b"\x1b[27;2;13~");
    assert_eq!(got, b"\r", "the request list got {:?}", String::from_utf8_lossy(&got));
    let mut v = overrides_list_viewer();
    let rule = v.overrides.rules[0].clone();
    v.open_editor(rule, false, "");
    let got = key_for(&v.v, b"\x1b[13;2u");
    assert_eq!(got, b"\r", "the editor got {:?}", String::from_utf8_lossy(&got));
    let got = key_for(&v.v, b"a");
    assert_eq!(got, b"a", "another key changed: {:?}", String::from_utf8_lossy(&got));
}

// P pauses or resumes all overrides from the request list and its detail.
#[test]
fn overrides_shortcuts() {
    let mut v = overrides_list_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    v.focus = NetFocus::NetList;
    v.handle_key(b"P");
    v.detail = true;
    v.detail_focus = true;
    v.handle_key(b"P");
    let deadline = Instant::now() + Duration::from_secs(2);
    while calls().len() < 2 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let got = calls();
    assert_eq!(got.len(), 2, "calls: {got:?}");
    for call in &got {
        assert!(
            call["method"] == "overrides.setMaster",
            "P sent {}, want overrides.setMaster",
            call["method"]
        );
    }
}

/// grouped_viewer is the network viewer with the overrides list open on two groups (Checkout
/// with rules 0 and 1, Login, off, with rule 2) and two rules in no group (3, and 4, whose
/// group_id names no listed group).
fn grouped_viewer() -> NetFixture {
    let mut v = overrides_list_viewer();
    let mut rules: Vec<OverrideRule> = v.overrides.rules[..5].to_vec();
    for (i, group) in
        [GROUP_A, GROUP_A, GROUP_B, "", "C0000000-0000-4000-8000-00000000000C"].iter().enumerate()
    {
        rules[i].group_id = group.to_string();
    }
    v.set_overrides(OverridesState {
        rules,
        master_enabled: true,
        has_groups: true,
        groups: vec![
            OverrideGroup {
                id: GROUP_A.to_string(),
                name: "Checkout".to_string(),
                enabled: true,
                ..Default::default()
            },
            OverrideGroup {
                id: GROUP_B.to_string(),
                name: "Login".to_string(),
                enabled: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    v.open_overrides_list();
    v
}

/// describe_rows is the list's rows as text: "Name(count)" for a group, "Name(count+groups g)" for
/// a group with groups in it, and the name for a rule.
fn describe_rows(v: &NetViewer) -> Vec<String> {
    let mut out = Vec::new();
    for row in v.ov_rows() {
        if let Some(g) = &row.group {
            if row.groups > 0 {
                out.push(format!("{}({}+{}g)", g.display_name(), row.count, row.groups));
                continue;
            }
            out.push(format!("{}({})", g.display_name(), row.count));
            continue;
        }
        out.push(v.overrides.rules[row.rule as usize].name.clone());
    }
    out
}

/// box_text is the popup as drawn, without styles, one string per row.
fn box_text(v: &mut NetViewer) -> Vec<String> {
    v.list_box(60, 120).unwrap().rows.iter().map(|row| SGR.replace_all(row, "").to_string()).collect()
}

// The list shows each group as one row; Enter opens the group in its own popup, under its name,
// with its rules, its switch and its actions, and Esc goes back.
#[test]
fn override_group_popup() {
    let mut v = grouped_viewer();
    let want = "Checkout(2),Login(1),Rule 03,Rule 04";
    let got = describe_rows(&v).join(",");
    assert_eq!(got, want, "rows = {got}\nwant   {want}");

    // A group that is off is dim; the group row has its marker and count.
    let mut plain: HashMap<&str, String> = HashMap::new();
    for row in v.list_box(60, 120).unwrap().rows {
        let text = SGR.replace_all(&row, "").to_string();
        for name in ["Login", "Checkout"] {
            if text.contains(name) {
                plain.insert(name, row.clone());
            }
        }
    }
    let checkout = SGR.replace_all(&plain["Checkout"], "").to_string();
    assert!(checkout.contains("▸ Checkout") && checkout.contains("(2)"), "group row = {checkout:?}");
    assert!(
        plain["Login"].contains(&(TERTIARY_STYLE.to_string() + "Login")),
        "a group that is off isn't dim: {:?}",
        plain["Login"]
    );

    // Enter on Checkout opens its popup; nothing is sent and the editor stays shut.
    v.ovui.selected = 0;
    v.overrides_key(b"\r");
    assert!(
        v.focus == NetFocus::NetOverrides && v.ovui.draft.is_none() && v.open_group_id() == GROUP_A,
        "Enter on a group: focus {:?}, group {:?}",
        v.focus,
        v.open_group_id()
    );
    let got = describe_rows(&v).join(",");
    assert_eq!(got, "Rule 00,Rule 01", "group rows = {got}");
    let text = box_text(&mut v).join("\n");
    for part in
        ["Checkout", "Group: ON", "Rule 00", "Rule 01", "New override", "Rename group", "Delete group"]
    {
        assert!(text.contains(part), "the group popup lacks {part:?}:\n{text}");
    }
    assert!(
        !text.contains("Rule 03") && !text.contains("Login") && !text.contains("Overrides: ON"),
        "the group popup shows the list of everything:\n{text}"
    );
    let title = box_text(&mut v)[0].clone();
    assert!(title.contains("Checkout"), "title row = {title:?}");

    // Enter on a rule edits it, and closing the editor comes back to the group's popup.
    v.overrides_key(b"\x1b[B");
    v.overrides_key(b"\r");
    assert!(
        v.focus == NetFocus::NetEditor && v.ovui.draft.as_ref().is_some_and(|d| d.rule.name == "Rule 01"),
        "Enter on a rule in the group didn't edit it"
    );
    v.close_editor();
    assert!(
        v.focus == NetFocus::NetOverrides && v.open_group_id() == GROUP_A,
        "after the editor: focus {:?}, group {:?}",
        v.focus,
        v.open_group_id()
    );

    // A new override made here goes in the group.
    v.overrides_key(b"n");
    assert!(
        v.ovui.draft.as_ref().is_some_and(|d| d.rule.group_id == GROUP_A),
        "a new override from the group's popup isn't in it: {:?}",
        v.ovui.draft.as_ref().map(|d| d.rule.clone())
    );
    v.close_editor();

    // Esc goes back to the list, with the group selected; Esc again closes the popup.
    v.overrides_key(b"\x1b");
    assert!(
        v.focus == NetFocus::NetOverrides && v.open_group_id().is_empty() && v.ovui.selected == 0,
        "after Esc: focus {:?}, group {:?}, selected {}",
        v.focus,
        v.open_group_id(),
        v.ovui.selected
    );
    v.overrides_key(b"\x1b");
    assert!(v.focus == NetFocus::NetList, "Esc on the list didn't close it");

    // A group deleted elsewhere closes its popup.
    v.open_overrides_list();
    v.open_group(GROUP_B);
    let mut s = v.overrides.clone();
    s.groups.truncate(1);
    v.set_overrides(s);
    v.list_box(60, 120);
    assert!(v.open_group_id().is_empty(), "the popup of a group that is gone stayed open");
}

// A daemon with no groups shows the list flat, as before; a group_id it sends anyway is ignored.
#[test]
fn override_rows_without_groups() {
    let mut v = overrides_list_viewer();
    let mut rules = v.overrides.rules.clone();
    rules[0].group_id = GROUP_A.to_string();
    v.set_overrides(OverridesState { rules, master_enabled: true, ..Default::default() });
    let rows = describe_rows(&v);
    assert!(rows.len() == 12 && rows[0] == "Rule 00", "rows = {rows:?}");
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    for key in ["N", "g", "r"] {
        v.overrides_key(key.as_bytes());
    }
    assert!(v.ovui.menu.is_none() && v.ovui.rename.is_none(), "a group key acted on a daemon without groups");
    thread::sleep(Duration::from_millis(50));
    let got = calls();
    assert!(got.is_empty(), "calls: {got:?}");

    // An empty state: nothing to select, and no key panics.
    v.set_overrides(OverridesState { master_enabled: true, has_groups: true, ..Default::default() });
    for key in ["\x1b[B", "\r", " ", "x", "K", "J", "g", "r", "d"] {
        v.open_overrides_list();
        v.overrides_key(key.as_bytes());
    }
    v.close_overrides();
    v.open_overrides_list();
    v.list_box(40, 120);
}

/// wait_calls waits for n calls to reach the pipe's jacad. Pass `&calls` from pipe_client.
pub fn wait_calls(
    calls: &Arc<dyn Fn() -> Vec<serde_json::Map<String, serde_json::Value>> + Send + Sync>,
    n: i64,
) -> Vec<serde_json::Map<String, serde_json::Value>> {
    let deadline = Instant::now() + Duration::from_secs(2);
    while (calls().len() as i64) < n && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    let got = calls();
    assert_eq!(got.len() as i64, n, "{} calls, want {n}: {got:?}", got.len());
    got
}

#[test]
fn override_group_actions() {
    let mut v = grouped_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    let rules = v.overrides.rules.clone();

    v.ovui.selected = 1; // Login
    v.overrides_key(b" "); // toggle the group on
    v.overrides_key(b"K"); // move it up
    assert_eq!(
        v.ovui.selected, 0,
        "after moving Login up the selection is on row {}, want 0",
        v.ovui.selected
    );
    v.ovui.selected = 1;
    v.overrides_key(b"r"); // rename
    for k in ["\x15", "A", "u", "t", "h", "\r"] {
        v.overrides_key(k.as_bytes());
    }
    v.ovui.selected = 1;
    v.overrides_key(b"x"); // delete the group, which holds a rule: it asks first
    v.overrides_key(b"\r"); // Delete group

    v.ovui.selected = 2; // Rule 03, in no group
    v.overrides_key(b"g");
    let labels = menu_labels(&v);
    assert!(labels == ["Move to group", "Checkout", "Login"], "picker for a rule in no group: {labels:?}");
    v.overrides_key(b"\x1b[B"); // Login
    v.overrides_key(b"\r");
    v.ovui.selected = 0;
    v.overrides_key(b"\r"); // open Checkout
    v.ovui.selected = 0; // Rule 00
    v.overrides_key(b"g");
    let labels = menu_labels(&v).join(",");
    assert_eq!(labels, "Move to group,Login,,No group", "picker for a grouped rule: {labels}");
    v.overrides_key(b"\x1b[B"); // over the separator to No group
    v.overrides_key(b"\r");

    // K on the first rule of a group doesn't cross out of it; J moves inside it.
    v.ovui.selected = 0;
    v.overrides_key(b"K");
    v.overrides_key(b"J");
    assert_eq!(v.ovui.selected, 1, "after J the selection is on row {}, want 1", v.ovui.selected);

    let mut want: Vec<(&str, Value)> = vec![
        ("overrides.saveGroup", json!({"group": {"id": GROUP_B, "name": "Login", "enabled": true}})),
        ("overrides.moveGroup", json!({"id": GROUP_B, "offset": -1})),
        ("overrides.saveGroup", json!({"group": {"id": GROUP_B, "name": "Auth", "enabled": false}})),
        ("overrides.removeGroup", json!({"id": GROUP_B})),
        ("overrides.setGroup", json!({"id": rules[3].id, "group": GROUP_B})),
        ("overrides.setGroup", json!({"id": rules[0].id})),
        ("overrides.move", json!({"id": rules[0].id, "offset": 1})),
    ];
    // K on the first rule of a group sent nothing. Each call goes out on its own thread, so they
    // are compared in any order. A group's createdAt is left out of the comparison.
    let got = wait_calls(&calls, want.len() as i64);
    for c in got {
        let mut params = c["params"].clone();
        if let Some(g) = params.get_mut("group").and_then(|g| g.as_object_mut()) {
            assert!(g.contains_key("createdAt"), "{}: a group without createdAt: {g:?}", c["method"]);
            g.remove("createdAt");
        }
        let found = want.iter().position(|(method, p)| c["method"] == *method && *p == params);
        match found {
            Some(i) => {
                want.remove(i);
            }
            None => panic!("unexpected call {} {params}", c["method"]),
        }
    }
    assert!(want.is_empty(), "missing calls {want:?}");
}

// menu_labels is the open menu's item labels.
fn menu_labels(v: &NetViewer) -> Vec<String> {
    v.ovui.menu.as_ref().map(|m| m.items.iter().map(|it| it.label.clone()).collect()).unwrap_or_default()
}

// N creates "Untitled group" at the end of the groups, selects it and renames it in place.
#[test]
fn override_new_group() {
    let mut v = grouped_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    v.overrides_key(b"N");
    assert!(
        v.ovui.rename.as_ref().is_some_and(|r| r.name.string() == "Untitled group"),
        "rename = {:?}",
        v.ovui.rename.as_ref().map(|r| (r.group.clone(), r.name.string()))
    );
    let rows = v.ov_rows();
    let sel = rows[v.ovui.selected as usize].clone();
    let rename_id = v.ovui.rename.as_ref().unwrap().group.id.clone();
    assert!(
        sel.group.as_ref().is_some_and(|g| g.id == rename_id) && v.ovui.selected == 2,
        "selected row {}: {sel:?}",
        v.ovui.selected
    );
    let drawn = v
        .list_box(60, 120)
        .unwrap()
        .rows
        .iter()
        .any(|row| SGR.replace_all(row, "").contains("Untitled group"));
    assert!(drawn, "the new group isn't drawn before the daemon lists it");
    let id = rename_id;
    for k in ["\x15", "C", "a", "r", "t", "\r"] {
        v.overrides_key(k.as_bytes());
    }
    // The create and the rename, in either order (each call has its own thread).
    let mut names: HashMap<String, bool> = HashMap::new();
    for c in wait_calls(&calls, 2) {
        let g = &c["params"]["group"];
        assert!(
            c["method"] == "overrides.saveGroup" && g["id"] == id.as_str() && g["enabled"] == true,
            "call {c:?}"
        );
        names.insert(g["name"].as_str().unwrap_or_default().to_string(), true);
    }
    assert!(
        names.contains_key("Untitled group") && names.contains_key("Cart"),
        "saved names {names:?}, want Untitled group and Cart"
    );
    // Esc while renaming keeps the old name and sends nothing.
    v.ovui.selected = 0;
    v.overrides_key(b"r");
    v.overrides_key(b"x");
    v.overrides_key(b"\x1b");
    assert!(v.ovui.rename.is_none() && v.focus == NetFocus::NetOverrides, "Esc didn't end renaming");
    thread::sleep(Duration::from_millis(50));
    let got = calls();
    assert_eq!(got.len(), 2, "Esc sent {:?}", got.get(2..));
}

// A narrow group popup, and a narrow list with groups, wrap their footer buttons rather than
// push out the border, and every button stays clickable where it is drawn.
#[test]
fn override_footers_wrap() {
    let mut v = grouped_viewer();
    let check = |v: &mut NetViewer, name: &str, rows: i64, cols: i64| {
        let (box_, _, _) = v.overrides_box(rows, cols);
        assert!(!box_.is_empty(), "{name}: no popup at {rows}x{cols}");
        for (i, row) in box_.iter().enumerate() {
            let w = plain_width(row);
            assert!(
                w == plain_width(&box_[0]) && w <= cols,
                "{name} at {rows}x{cols}: row {i} is {w} cells, the border {}",
                plain_width(&box_[0])
            );
        }
        for label in ["New override", "Show log"] {
            let mut found = false;
            for h in &v.ovui.hits {
                if (h.row as usize) < box_.len() {
                    let span: String = strip_sgr(&box_[h.row as usize])
                        .chars()
                        .skip(h.x0 as usize)
                        .take((h.x1 - h.x0 + 1) as usize)
                        .collect();
                    if span.contains(label) {
                        found = true;
                    }
                }
            }
            assert!(found, "{name} at {rows}x{cols}: no click target on {label:?}");
        }
    };
    for cols in [40, 41] {
        check(&mut v, "the list", 30, cols);
    }
    v.open_group(GROUP_A);
    for cols in [60, 50, 40] {
        check(&mut v, "the group", 30, cols);
    }
}

// A group name too long for the popup's title is clipped, so the popup keeps a title.
#[test]
fn group_popup_clips_a_long_name() {
    let mut v = grouped_viewer();
    let g =
        OverrideGroup { id: GROUP_A.to_string(), name: "n".repeat(100), enabled: true, ..Default::default() };
    let b = v.group_box(g, 80, 30);
    let title = strip_sgr(&b.rows[0]);
    assert!(
        title.contains('…') && plain_width(&b.rows[0]) == 80,
        "the title row of a group with a long name is {title:?}"
    );
}

/// nested_viewer is the overrides list open on Checkout > Cards > Visa and Login (empty), with
/// Rule 00 in Checkout, Rule 01 in Cards, Rule 02 in Visa and Rule 03 in no group.
fn nested_viewer() -> NetFixture {
    let mut v = overrides_list_viewer();
    let mut rules: Vec<OverrideRule> = v.overrides.rules[..4].to_vec();
    for (i, group) in [GROUP_A, GROUP_B, GROUP_C, ""].iter().enumerate() {
        rules[i].group_id = group.to_string();
    }
    let group = |id: &str, name: &str, parent: &str| OverrideGroup {
        id: id.to_string(),
        name: name.to_string(),
        enabled: true,
        parent_id: parent.to_string(),
        ..Default::default()
    };
    v.set_overrides(OverridesState {
        rules,
        master_enabled: true,
        has_groups: true,
        groups: vec![
            group(GROUP_A, "Checkout", ""),
            group(GROUP_B, "Cards", GROUP_A),
            group(GROUP_C, "Visa", GROUP_B),
            group(GROUP_D, "Login", ""),
        ],
        ..Default::default()
    });
    v.open_overrides_list();
    v
}

fn ov_menu_labels(v: &NetViewer) -> String {
    if v.ovui.menu.is_none() {
        return "<no menu>".to_string();
    }
    menu_labels(v).join(",")
}

// A group's popup lists the groups inside it above its rules. Enter opens a child's popup over
// its parent's, titled with its path; Esc goes back one popup at a time.
#[test]
fn override_nested_group_popups() {
    let mut v = nested_viewer();
    let got = describe_rows(&v).join(",");
    assert_eq!(got, "Checkout(1+1g),Login(0),Rule 03", "top rows = {got}");
    let text = box_text(&mut v).join("\n");
    assert!(text.contains("(1 · 1 group)"), "a group with a group in it doesn't say so:\n{text}");

    v.overrides_key(b"\r"); // Checkout
    let got = describe_rows(&v).join(",");
    assert_eq!(got, "Cards(1+1g),Rule 00", "Checkout rows = {got}");
    v.overrides_key(b"\r"); // Cards
    assert_eq!(v.ovui.groups, [GROUP_A, GROUP_B], "stack = {:?}", v.ovui.groups);
    let got = describe_rows(&v).join(",");
    assert_eq!(got, "Visa(1),Rule 01", "Cards rows = {got}");
    let title = box_text(&mut v)[0].clone();
    assert!(title.contains("Checkout / Cards"), "title row = {title:?}");
    let text = box_text(&mut v).join("\n");
    for part in ["New override", "New group", "Rename group", "Delete group"] {
        assert!(text.contains(part), "the group popup lacks {part:?}");
    }

    // A new override made here goes in Cards.
    v.overrides_key(b"n");
    assert!(
        v.ovui.draft.as_ref().is_some_and(|d| d.rule.group_id == GROUP_B),
        "a new override from Cards isn't in it: {:?}",
        v.ovui.draft.as_ref().map(|d| d.rule.clone())
    );
    v.close_editor();
    assert_eq!(v.open_group_id(), GROUP_B, "the editor came back to {:?}", v.open_group_id());

    // Esc goes to Checkout with Cards selected, then to the list with Checkout selected.
    v.ovui.selected = 1;
    v.overrides_key(b"\x1b");
    assert!(
        v.open_group_id() == GROUP_A && v.ovui.selected == 0,
        "after Esc: group {:?}, selected {}",
        v.open_group_id(),
        v.ovui.selected
    );
    v.overrides_key(b"\x1b");
    assert!(
        v.ovui.groups.is_empty() && v.ovui.selected == 0 && v.focus == NetFocus::NetOverrides,
        "after Esc again: stack {:?}, selected {}",
        v.ovui.groups,
        v.ovui.selected
    );

    // Deleted elsewhere: Cards and Visa go, and the popups go back to Checkout.
    v.open_group(GROUP_A);
    v.open_group(GROUP_B);
    v.open_group(GROUP_C);
    let mut s = v.overrides.clone();
    s.groups = vec![s.groups[0].clone(), s.groups[3].clone()];
    v.set_overrides(s);
    v.list_box(60, 120);
    assert_eq!(v.ovui.groups, [GROUP_A], "after a delete elsewhere the stack is {:?}", v.ovui.groups);

    // Moved elsewhere: Esc follows the group's new place.
    let mut v = nested_viewer();
    v.open_group(GROUP_A);
    v.open_group(GROUP_B);
    let mut s = v.overrides.clone();
    s.groups[1].parent_id = GROUP_D.to_string();
    v.set_overrides(s);
    let title = box_text(&mut v)[0].clone();
    assert!(title.contains("Login / Cards"), "title after a move elsewhere = {title:?}");
    v.overrides_key(b"\x1b");
    assert_eq!(v.open_group_id(), GROUP_D, "Esc after a move elsewhere went to {:?}", v.open_group_id());
}

// A rule under a group that is off is dim, as is a group inside one; the open group says a group
// it is in is off.
#[test]
fn override_nested_group_dimming() {
    let mut v = nested_viewer();
    let mut s = v.overrides.clone();
    s.groups[0].enabled = false; // Checkout
    v.set_overrides(s);
    v.open_group(GROUP_A);
    v.open_group(GROUP_B);
    let (mut visa, mut rule) = (String::new(), String::new());
    let mut text = String::new();
    for row in v.list_box(60, 120).unwrap().rows {
        let plain = SGR.replace_all(&row, "").to_string();
        text += &plain;
        text.push('\n');
        if plain.contains("Visa") {
            visa = row;
        } else if plain.contains("Rule 01") {
            rule = row;
        }
    }
    assert!(
        visa.contains(&(TERTIARY_STYLE.to_string() + "Visa")),
        "a group under a group that is off isn't dim: {visa:?}"
    );
    assert!(
        rule.contains(&(TERTIARY_STYLE.to_string() + "Rule 01")),
        "a rule under a group that is off isn't dim: {rule:?}"
    );
    assert!(
        text.contains("Group: ON (a group it is in is off)"),
        "the popup doesn't say a group above is off:\n{text}"
    );
}

// The pickers: a rule can go to any other group, listed by path; a group can't go into itself,
// a group inside it, or the group it is in.
#[test]
fn override_nested_group_pickers() {
    let mut v = nested_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);

    v.ovui.selected = 2; // Rule 03
    v.overrides_key(b"g");
    let got = ov_menu_labels(&v);
    assert_eq!(
        got, "Move to group,Checkout,Checkout / Cards,Checkout / Cards / Visa,Login",
        "rule picker = {got}"
    );
    v.overrides_key(b"\x1b");

    v.ovui.selected = 0; // Checkout, at the top level
    v.overrides_key(b"g");
    let got = ov_menu_labels(&v);
    assert_eq!(got, "Move to group,Login", "picker for Checkout = {got}");
    v.overrides_key(b"\r"); // into Login

    v.overrides_key(b"\r"); // open Checkout
    v.ovui.selected = 0; // Cards
    v.overrides_key(b"g");
    let got = ov_menu_labels(&v);
    assert_eq!(got, "Move to group,Login,,Top level", "picker for Cards = {got}");
    v.overrides_key(b"\x1b[B"); // over the separator to Top level
    v.overrides_key(b"\r");

    // The right-click menu offers the same move.
    let g = v.overrides.groups[1].clone();
    v.open_group_menu(g, 1, 1);
    let got = ov_menu_labels(&v);
    assert!(got.contains("Move to group"), "group menu = {got}");
    v.ovui.menu = None;

    // Visa is the only group in Cards: K and J send nothing.
    v.open_group(GROUP_B);
    v.ovui.selected = 0;
    v.overrides_key(b"K");
    v.overrides_key(b"J");

    let want = [
        ("overrides.setGroupParent", json!({"id": GROUP_A, "parent": GROUP_D})),
        ("overrides.setGroupParent", json!({"id": GROUP_B})),
    ];
    let got = wait_calls(&calls, want.len() as i64);
    for (method, params) in &want {
        let found = got.iter().any(|c| c["method"] == *method && c["params"] == *params);
        assert!(found, "missing call {method} {params} in {got:?}");
    }
}

// New group in a group's popup makes a group inside it. Deleting a group with things in it asks
// first and says they go with it; an empty group goes at once.
#[test]
fn override_nested_group_new_and_delete() {
    let mut v = nested_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);

    v.open_group(GROUP_A);
    v.overrides_key(b"N");
    assert!(
        v.ovui.rename.as_ref().is_some_and(|r| r.group.parent_id == GROUP_A),
        "rename = {:?}",
        v.ovui.rename.as_ref().map(|r| r.group.clone())
    );
    let got = describe_rows(&v).join(",");
    assert_eq!(got, "Cards(1+1g),Untitled group(0),Rule 00", "rows with the new group = {got}");
    assert_eq!(v.ovui.selected, 1, "selected {}, want the new group", v.ovui.selected);
    v.overrides_key(b"\x1b"); // keep the name
    let new_call = wait_calls(&calls, 1)[0].clone();
    let g = &new_call["params"]["group"];
    assert!(
        new_call["method"] == "overrides.saveGroup" && g["parentID"] == GROUP_A,
        "new group call {new_call:?}"
    );

    v.ovui.selected = 0; // Cards
    v.overrides_key(b"x");
    let got = ov_menu_labels(&v);
    assert_eq!(
        got, "Delete “Cards”?,This also deletes the overrides and groups inside it.,,Delete group,Cancel",
        "confirm = {got}"
    );
    v.overrides_key(b"\x1b[B"); // Cancel
    v.overrides_key(b"\r");
    thread::sleep(Duration::from_millis(50));
    assert_eq!(calls().len(), 1, "Cancel sent a call: {:?}", calls());
    v.overrides_key(b"x");
    v.overrides_key(b"\r"); // Delete group

    // Deleting the open group from its popup goes back to the popup it is in.
    v.open_group(GROUP_B);
    v.open_group(GROUP_C);
    v.overrides_key(b"x"); // Rule 02 is selected: x deletes the rule, not the group
    let visa = v.overrides.groups[2].clone();
    v.confirm_remove_group(visa, 1, 1);
    v.overrides_key(b"\r");
    assert_eq!(v.ovui.groups, [GROUP_A, GROUP_B], "after deleting Visa the stack is {:?}", v.ovui.groups);

    // Login is empty: x deletes it without asking.
    v.close_overrides();
    v.open_overrides_list();
    v.ovui.selected = 1;
    v.overrides_key(b"x");
    assert!(v.ovui.menu.is_none(), "an empty group asked first: {}", ov_menu_labels(&v));

    let mut want: HashMap<String, bool> = HashMap::from([
        (format!("removeGroup {GROUP_B}"), false),
        ("remove".to_string(), false),
        (format!("removeGroup {GROUP_C}"), false),
        (format!("removeGroup {GROUP_D}"), false),
    ]);
    for c in wait_calls(&calls, 5).iter().skip(1) {
        let params = &c["params"];
        let mut key = c["method"].as_str().unwrap_or_default().trim_start_matches("overrides.").to_string();
        if key == "removeGroup" {
            key += &(" ".to_string() + params["id"].as_str().unwrap_or_default());
        }
        assert!(want.contains_key(&key), "unexpected call {c:?}");
        want.insert(key, true);
    }
    for (k, seen) in &want {
        assert!(*seen, "missing {k}");
    }
}
