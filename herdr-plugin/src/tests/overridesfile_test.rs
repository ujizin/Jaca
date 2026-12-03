//! Port of overridesfile_test.go.

#![allow(clippy::type_complexity)]

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::*;
use crate::*;

#[test]
fn overrides_export_name_cases() {
    // TestOverridesExportName
    for (group, want) in [
        (None, "Jaca overrides.json"),
        (
            Some(OverrideGroup { name: "Loans/declined".to_string(), ..Default::default() }),
            "Loans-declined.json",
        ),
        (Some(OverrideGroup { name: "  ".to_string(), ..Default::default() }), "Jaca overrides.json"),
    ] {
        let got = overrides_export_name(group.as_ref());
        assert_eq!(got, want, "overrides_export_name({group:?}) = {got:?}, want {want:?}");
    }
}

#[test]
fn check_overrides_file_cases() {
    // TestCheckOverridesFile
    if let Err(err) = check_overrides_file(br#"{"format":"jaca.overrides","rules":[]}"#) {
        panic!("an export: {err}");
    }
    for text in [r#"[]"#, r#"{"rules":[]}"#, r#"{"format":"postman"}"#, "not json", ""] {
        let err = check_overrides_file(text.as_bytes()).err().map(|e| e.to_string());
        assert_eq!(err.as_deref(), Some(ERR_NOT_OVERRIDES), "{text:?}: {err:?}, want ERR_NOT_OVERRIDES");
    }
}

// wait_file waits up to two seconds for path to exist.
fn wait_file(path: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if path.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

// e exports the whole list from the list popup, and the open group from a group's popup, to the
// path the save dialog gives.
#[test]
fn overrides_export_key() {
    let mut v = overrides_list_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    let dir = test_temp_dir();
    let asked: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let (seen, into) = (Arc::clone(&asked), dir.clone());
    // The guard puts choose_save_path back when the test ends (Go's t.Cleanup).
    let _g = CHOOSE_EXPORT_PATH.set(Arc::new(move |name: &str| -> Res<String> {
        lock(&seen).push(name.to_string());
        Ok(into.join(name).to_string_lossy().into_owned())
    }));

    v.overrides_key(b"e");
    let got = wait_calls(&calls, 1);
    assert!(got.len() == 1 && got[0]["method"] == "overrides.export", "calls: {got:?}");
    let params = got[0].get("params").and_then(|p| p.as_object()).cloned().unwrap_or_default();
    assert!(params.is_empty(), "the whole list is exported with no group, sent {params:?}");
    let path = dir.join("Jaca overrides.json");
    wait_file(&path);
    let data = std::fs::read(&path);
    assert!(
        data.as_ref().is_ok_and(|d| String::from_utf8_lossy(d).trim() == "{}"),
        "the file holds {data:?}, want what jacad sent"
    );

    let g = new_override_group("Deals");
    let mut ov = v.overrides.clone();
    ov.groups = vec![g.clone()];
    ov.has_groups = true;
    v.set_overrides(ov);
    v.open_group(&g.id);
    v.overrides_key(b"e");
    let got = wait_calls(&calls, 2);
    assert!(got.len() == 2 && got[1]["params"]["group"] == g.id.as_str(), "calls: {got:?}");
    wait_file(&dir.join("Deals.json"));
    let asked = lock(&asked);
    assert!(asked.len() == 2 && asked[1] == "Deals.json", "the dialog suggested {asked:?}");
}

// i imports the picked file into the open group; a file that isn't an export sends nothing.
#[test]
fn overrides_import_key() {
    let mut v = overrides_list_viewer();
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    let dir = test_temp_dir();
    let (good, bad) = (dir.join("good.json"), dir.join("bad.json"));
    std::fs::write(&good, br#"{"format":"jaca.overrides","rules":[]}"#).unwrap();
    std::fs::write(&bad, b"[]").unwrap();
    let (picks_tx, picks) = crossbeam_channel::bounded::<String>(2);
    let (picked_tx, picked) = crossbeam_channel::bounded::<()>(2);
    // The guard puts choose_open_path back when the test ends (Go's t.Cleanup).
    let _g = CHOOSE_IMPORT_PATH.set(Arc::new(move || -> Res<String> {
        let path = picks.recv().unwrap_or_default();
        let _ = picked_tx.send(());
        Ok(path)
    }));

    picks_tx.send(bad.to_string_lossy().into_owned()).unwrap();
    v.overrides_key(b"i");
    picked.recv().unwrap();
    thread::sleep(Duration::from_millis(100)); // the read and the check run after the dialog
    let got = calls();
    assert!(got.is_empty(), "a file that isn't an export was sent: {got:?}");

    let g = new_override_group("Deals");
    let mut ov = v.overrides.clone();
    ov.groups = vec![g.clone()];
    ov.has_groups = true;
    v.set_overrides(ov);
    v.open_group(&g.id);
    picks_tx.send(good.to_string_lossy().into_owned()).unwrap();
    v.overrides_key(b"i");
    let got = wait_calls(&calls, 1);
    assert!(got.len() == 1 && got[0]["method"] == "overrides.import", "calls: {got:?}");
    let params = &got[0]["params"];
    let bundle = &params["bundle"];
    assert!(
        params["parent"] == g.id.as_str() && bundle["format"] == "jaca.overrides",
        "import params {params:?}, want the file into the open group"
    );
}

// The list's footer has Import, and Export once there is something to export.
#[test]
fn overrides_footer_has_import_and_export() {
    let mut v = overrides_list_viewer();
    let footer = |v: &mut NetViewer| -> String {
        SGR.replace_all(&v.list_box(40, 120).unwrap().rows.join("\n"), "").to_string()
    };
    let text = footer(&mut v);
    assert!(
        text.contains(" Import ") && text.contains(" Export "),
        "the footer lacks Import or Export:\n{text}"
    );
    v.set_overrides(OverridesState { master_enabled: true, ..Default::default() });
    let text = footer(&mut v);
    assert!(
        text.contains(" Import ") && !text.contains(" Export "),
        "an empty list offers Import only:\n{text}"
    );
}

// Where an export went, or why it failed, shows in the popup, which can cover the line under the
// toolbar, until the popup closes.
#[test]
fn overrides_file_note_shows_in_the_popup() {
    let mut v = overrides_list_viewer();
    let text = |v: &mut NetViewer| -> String {
        SGR.replace_all(&v.list_box(40, 120).unwrap().rows.join("\n"), "").to_string()
    };
    v.ovui.file_note = "/tmp/Jaca overrides.json".to_string();
    let t = text(&mut v);
    assert!(t.contains("↓ /tmp/Jaca overrides.json"), "the export path isn't in the popup:\n{t}");
    v.ovui.file_note = ERR_NOT_OVERRIDES.to_string();
    v.ovui.file_error = true;
    let t = text(&mut v);
    assert!(t.contains("isn't a Jaca overrides export"), "the import error isn't in the popup:\n{t}");
    v.close_overrides();
    v.open_overrides_list();
    assert!(!text(&mut v).contains("isn't a Jaca overrides export"), "the note outlived the popup");
}

/// A value nested deeper than serde_json's limit of 128 still passes, as Go's json.RawMessage
/// head does; a format that isn't a string doesn't.
#[test]
fn check_overrides_file_deep_nesting() {
    let deep = format!(r#"{{"format":"jaca.overrides","x":{}1{}}}"#, "[".repeat(200), "]".repeat(200));
    let got = check_overrides_file(deep.as_bytes()).map_err(|e| e.to_string());
    assert!(got.is_ok(), "deep nesting: {got:?}");
    for text in [r#"{"format":1}"#, r#"{"format":null}"#, r#"null"#, r#"{"FORMAT":"jaca.overrides"}"#] {
        let err = check_overrides_file(text.as_bytes()).err().map(|e| e.to_string());
        assert_eq!(err.as_deref(), Some(ERR_NOT_OVERRIDES), "{text:?}");
    }
}

#[test]
fn import_and_export_errors_read_like_go_path_errors() {
    // Go: os.ReadFile and os.WriteFile fail with a *PathError ("open <path>: <errno>").
    let err = read_import("/nonexistent-dir/x.json").err().map(|e| e.to_string());
    assert_eq!(err.as_deref(), Some("open /nonexistent-dir/x.json: no such file or directory"));
    let err = write_export("/nonexistent-dir/Jaca overrides.json", b"{}\n").err().map(|e| e.to_string());
    assert_eq!(err.as_deref(), Some("open /nonexistent-dir/Jaca overrides.json: no such file or directory"));
}

#[test]
fn import_params_keep_the_file_bytes() {
    // Go: json.Marshal of {"bundle": json.RawMessage(data)} compacts the file and keeps invalid
    // UTF-8 as it is; the request line escapes only <, > and &.
    let data = b"{\"format\": \"jaca.overrides\",\n \"groups\":[{\"name\":\"a\xffb\xe2\x82c\"}]}";
    check_overrides_file(data).expect("Go accepts invalid UTF-8 in a string");
    let params = import_params(data, "").expect("params");
    assert_eq!(
        params,
        b"{\"bundle\":{\"format\":\"jaca.overrides\",\"groups\":[{\"name\":\"a\xffb\xe2\x82c\"}]}}".to_vec()
    );
    let params = import_params(br#"{"format":"jaca.overrides","name":"a<b"}"#, "g1").expect("params");
    let line = crate::rpc::escape_html_bytes(&params);
    assert_eq!(
        String::from_utf8(line).unwrap(),
        r#"{"bundle":{"format":"jaca.overrides","name":"a\u003cb"},"parent":"g1"}"#
    );
    assert_eq!(
        crate::rpc::escape_html_bytes("\"\u{2028}\u{2029}&>\"".as_bytes()),
        br#""\u2028\u2029\u0026\u003e""#.to_vec()
    );
}

/// With no osascript on PATH, the open dialog fails with exec.Command's lookup error, as Go's
/// chooseOpenPath does.
#[test]
fn choose_open_path_missing_osascript() {
    let err = choose_open_path_in(b"/nonexistent").unwrap_err();
    assert_eq!(err.to_string(), "exec: \"osascript\": executable file not found in $PATH");
}
