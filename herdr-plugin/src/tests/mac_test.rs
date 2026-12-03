//! Port of mac_test.go.

use std::time::{Duration, Instant};

use super::*;
use crate::*;

#[test]
fn this_mac_is_listed_with_its_one_option() {
    let mut d = DevicePicker::default();
    d.set_devices(vec![Device {
        id: "emulator-5554".to_string(),
        platform: "android".to_string(),
        state: "device".to_string(),
        ..Default::default()
    }]);
    assert!(d.devices.len() == 2 && d.devices[1] == *THIS_MAC, "devices: {:?}", d.devices);
    d.set_devices(Vec::new());
    assert!(d.devices.len() == 1 && d.devices[0] == *THIS_MAC, "without devices: {:?}", d.devices);
    assert!(
        THIS_MAC.is_ready() && THIS_MAC.platform_name() == "macOS",
        "This Mac: ready {}, platform {}",
        THIS_MAC.is_ready(),
        go_quote(&THIS_MAC.platform_name())
    );
    let got = options_for(&THIS_MAC, MODE_AGENT);
    let want = vec![DeviceOption {
        title: "Inspect Network (Chrome)".to_string(),
        entrypoint: "network".to_string(),
        tab: "Jaca network - ".to_string(),
    }];
    assert_eq!(got, want, "options: {got:?}");
}

// mac_capture_keys and mac_toolbar_and_help drive the network viewer (test_net_viewer, its keys,
// toolbar and help), which NET and OVR port. They run once those clusters' code is in.

/// mac_calls sends keys to a capture of This Mac and returns the methods they called.
fn mac_calls(running: bool, keys: &[&str]) -> (Vec<String>, NetFixture) {
    let mut v = test_net_viewer();
    v.device = THIS_MAC.clone();
    v.state = NetState {
        is_running: running,
        has_running_source: running,
        has_selected_mode: true,
        selected_source_id: "browser".to_string(),
        ..Default::default()
    };
    let (c, calls) = pipe_client();
    v.p = Pane::quit_with(c);
    for k in keys {
        v.handle_key(k.as_bytes());
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while calls().len() < keys.len() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut methods = Vec::new();
    for call in calls() {
        let method = call.get("method").and_then(|m| m.as_str()).unwrap_or("").to_string();
        let params = call.get("params").and_then(|p| p.as_object()).cloned().unwrap_or_default();
        assert!(
            !(method == "network.select"
                && params.get("sourceID").and_then(|s| s.as_str()) != Some("browser")),
            "select params: {params:?}"
        );
        methods.push(method);
    }
    (methods, v)
}

#[test]
fn mac_capture_keys() {
    let (got, v) = mac_calls(true, &["b", "a"]);
    assert!(
        got == ["network.openBrowser"] && v.focus != NetFocus::NetApps,
        "running: {got:?}, focus {:?}",
        v.focus
    );
    let (got, _) = mac_calls(false, &["b", "p"]);
    assert!(got == ["network.select"], "stopped: {got:?}");
}

#[test]
fn mac_toolbar_and_help() {
    let mut v = test_net_viewer();
    v.device = THIS_MAC.clone();
    v.state = NetState {
        is_running: true,
        has_running_source: true,
        has_selected_mode: true,
        ..Default::default()
    };
    let bar = v.toolbar(160, 1).join("");
    assert!(
        bar.contains("Open Chrome") && bar.contains("browser") && !bar.contains("Inspect app"),
        "toolbar: {bar:?}"
    );
    let keys = v.help_keys();
    assert!(keys[2] == ["b".to_string(), "Open Chrome".to_string()], "help: {:?}", keys[2]);
    v.state.is_running = false;
    let bar = v.toolbar(160, 1).join("");
    assert!(!bar.contains("Open Chrome"), "stopped toolbar: {bar:?}");
}
