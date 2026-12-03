//! Port of devices_test.go.

use super::*;
use crate::*;

/// The network option of a device is named for the mode it captures with.
#[test]
fn network_option_label_by_mode() {
    let label = |platform: &str, mode: &str| -> String {
        let d = Device {
            id: "d".to_string(),
            platform: platform.to_string(),
            state: "connected".to_string(),
            ..Default::default()
        };
        for option in options_for(&d, mode) {
            if option.entrypoint == "network" {
                return option.title;
            }
        }
        String::new()
    };
    let cases = [
        ("android", MODE_AGENT, "Inspect Network (Agent HTTP)"),
        ("iosSimulator", MODE_AGENT, "Inspect Network (Agent HTTP)"),
        ("android", MODE_MITM, "Inspect Network (MITM HTTP)"),
        ("iosSimulator", MODE_MITM, "Inspect Network (MITM HTTP)"),
        ("mac", MODE_AGENT, "Inspect Network (Chrome)"),
        ("mac", MODE_MITM, "Inspect Network (Chrome)"),
        ("iosDevice", MODE_MITM, ""),
        ("android", "", "Inspect Network (Agent HTTP)"),
    ];
    for (platform, mode, want) in cases {
        let got = label(platform, mode);
        assert_eq!(
            got,
            want,
            "{platform} in {} mode: {}, want {}",
            go_quote(mode),
            go_quote(&got),
            go_quote(want)
        );
    }
}

/// fetch_mode falls back to the agent when jacad's answer names no mode it knows.
#[test]
fn fetch_mode_falls_back_to_agent() {
    let (c, calls) = pipe_client(); // answers every call with {}
    let got = fetch_mode(&c);
    assert_eq!(got, MODE_AGENT, "fetch_mode = {}, want {}", go_quote(&got), go_quote(MODE_AGENT));
    let got = wait_calls(&calls, 1);
    assert!(got[0].get("method").and_then(|m| m.as_str()) == Some("network.mode"), "calls: {got:?}");
}

/// A field with a wrong type is skipped and the other fields keep their values, as Go's
/// `_ = json.Unmarshal` leaves them (checked with a Go run of readHerdrContext).
#[test]
fn herdr_context_keeps_fields_next_to_a_mistyped_one() {
    let ctx = parse_herdr_context(
        r#"{"workspace_id":12,"focused_pane_cwd":"/x","workspace_cwd":"/y","worktree":false}"#,
    );
    assert_eq!(ctx.workspace_id, "");
    assert_eq!(ctx.focused_pane_cwd, "/x");
    assert_eq!(ctx.workspace_cwd, "/y");
    assert_eq!(ctx.worktree, Some(HerdrContextWorktree::default()));

    let ctx = parse_herdr_context(r#"{"workspace_id":"w1","workspace_cwd":5}"#);
    assert_eq!(ctx.workspace_id, "w1");
    assert_eq!(ctx.workspace_cwd, "");

    let ctx = parse_herdr_context(r#"{"worktree":{"checkout_path":"/c","repo_root":7}}"#);
    assert_eq!(
        ctx.worktree,
        Some(HerdrContextWorktree { checkout_path: "/c".to_string(), repo_root: String::new() })
    );
    assert_eq!(parse_herdr_context(r#"{"worktree":null}"#).worktree, None);
    assert_eq!(parse_herdr_context("[1]"), HerdrContext::default());
    assert_eq!(parse_herdr_context("{bad"), HerdrContext::default());
}

/// Keys are read in document order and the last one that names a field wins, a key folds as Go
/// folds it, and a number of any size or a lone surrogate escape does not fail the decode (checked
/// with a Go run of readHerdrContext).
#[test]
fn herdr_context_decodes_keys_and_values_as_go() {
    let id = |raw: &str| parse_herdr_context(raw).workspace_id;
    assert_eq!(id(r#"{"workspace_id":"a","workspace_id":5}"#), "a");
    assert_eq!(id(r#"{"workspace_id":"y","WORKSPACE_ID":"x"}"#), "x");
    assert_eq!(id(r#"{"WORKSPACE_ID":"x","workspace_id":"y"}"#), "y");
    assert_eq!(id(r#"{"workspace_id":"w","n":1e400}"#), "w");
    assert_eq!(id(r#"{"workspace_id":"w","n":123456789012345678901234567890}"#), "w");
    assert_eq!(id(r#"{"workspace_id":"\ud800"}"#), "\u{FFFD}");
    assert_eq!(id(r#"{"workspace_id":"a\ud800A"}"#), "a\u{FFFD}A");
    assert_eq!(id(r#"{"workspace_id":"\ud800\ud800"}"#), "\u{FFFD}\u{FFFD}");
    assert_eq!(id(r#"{"workspace_id":"😀"}"#), "\u{1F600}");
    assert_eq!(id("{\"workſpace_id\":\"s\"}"), "s");
    assert_eq!(id("{\"workspace_ıd\":\"x\"}"), "");
    assert_eq!(id(r#"{"workspace_id":"x"} x"#), "");
    assert_eq!(id(r#"{"workspace_id":"x","n":01}"#), "");
    let ctx = parse_herdr_context(r#"{"worktree":{"repo_root":"a"},"worktree":null}"#);
    assert_eq!(ctx.worktree, None);
    let ctx = parse_herdr_context(r#"{"worktree":{"repo_root":"a"},"worktree":{}}"#);
    assert_eq!(
        ctx.worktree,
        Some(HerdrContextWorktree { checkout_path: String::new(), repo_root: "a".to_string() })
    );
}

/// A mistyped field in herdr's reply leaves the tab id, and a non-null error is set with an
/// empty message, as Go's `_ = json.Unmarshal(out, &reply)` leaves them.
#[test]
fn open_tab_reply_keeps_the_tab_next_to_a_mistyped_field() {
    let reply =
        parse_open_tab_reply(br#"{"error":{"message":5},"result":{"plugin_pane":{"pane":{"tab_id":"t1"}}}}"#);
    assert_eq!(reply, OpenTabReply { error: Some(String::new()), tab_id: "t1".to_string() });
    let reply = parse_open_tab_reply(br#"{"error":false,"result":{"plugin_pane":{"pane":{"tab_id":"t1"}}}}"#);
    assert_eq!(reply, OpenTabReply { error: Some(String::new()), tab_id: "t1".to_string() });
    let reply = parse_open_tab_reply(br#"{"error":{"message":"boom"}}"#);
    assert_eq!(reply.error.as_deref(), Some("boom"));
    let reply = parse_open_tab_reply(br#"{"error":null,"result":{"plugin_pane":{"pane":{"tab_id":7}}}}"#);
    assert_eq!(reply, OpenTabReply::default());
    assert_eq!(parse_open_tab_reply(b"not json"), OpenTabReply::default());
}

/// rel_herdr_dir writes an executable `herdr` script into a new directory and returns the
/// directory, plus the same directory as a path relative to the working directory.
fn rel_herdr_dir(tag: &str, script: &str) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("jaca-herdr-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let bin = dir.join("herdr");
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let cwd = std::env::current_dir().unwrap();
    let up = "../".repeat(cwd.components().count() - 1);
    let rel = format!("{up}{}", dir.strip_prefix("/").unwrap().display());
    (dir, rel)
}

/// Go keeps herdr's raw output for the error line, so each invalid byte is one U+FFFD (one cell).
#[test]
fn open_tab_error_counts_each_invalid_byte() {
    let (dir, _) = rel_herdr_dir("lossy", "#!/bin/sh\nprintf '\\342\\202 failed\\nmore\\n'\nexit 1\n");
    let _bin = EnvGuard::set("HERDR_BIN_PATH", dir.join("herdr").to_str().unwrap());
    let _ws = EnvGuard::set("HERDR_ACTIVE_WORKSPACE_ID", "w1");
    let err = open_tab("devices", "x", &[]).unwrap_err().to_string();
    assert_eq!(err, "\u{FFFD}\u{FFFD} failed");
    assert_eq!(fit(&sanitize(&err), 12), "\u{FFFD}\u{FFFD} failed   ");
}

/// A bare herdr found through a relative $PATH entry is refused, as exec.LookPath does.
#[test]
fn open_tab_refuses_a_herdr_found_relative_to_the_directory() {
    let (_dir, rel) = rel_herdr_dir("dot", "#!/bin/sh\necho '{\"error\":{\"message\":\"DOT HERDR RAN\"}}'\n");
    let _bin = EnvGuard::unset("HERDR_BIN_PATH");
    let _ws = EnvGuard::set("HERDR_ACTIVE_WORKSPACE_ID", "w1");
    let _path = EnvGuard::set("PATH", &format!("{rel}:/usr/bin:/bin"));
    let err = open_tab("devices", "x", &[]).unwrap_err().to_string();
    assert_eq!(err, r#"exec: "herdr": cannot run executable found relative to current directory"#);
    assert_eq!(focus_tab_when_gone(std::ffi::OsStr::new("t1"), i64::MAX), 1);
}

/// The Herdr variables keep their raw bytes, as os.Getenv does; the context JSON is decoded from
/// those bytes, so each invalid byte is one U+FFFD.
#[test]
fn herdr_env_keeps_raw_bytes() {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let _ws = EnvGuard::unset("HERDR_ACTIVE_WORKSPACE_ID");
    let _ctx = EnvGuard::unset("HERDR_PLUGIN_CONTEXT_JSON");
    // SAFETY: tests run one at a time, and the guards above restore both variables.
    unsafe {
        std::env::set_var("HERDR_ACTIVE_WORKSPACE_ID", std::ffi::OsStr::from_bytes(b"w\xE2\x82x"));
        std::env::set_var(
            "HERDR_PLUGIN_CONTEXT_JSON",
            std::ffi::OsStr::from_bytes(b"{\"workspace_id\":\"w\xE2\x82x\"}"),
        );
    }
    assert_eq!(env_or_os("HERDR_ACTIVE_WORKSPACE_ID", "").into_vec(), b"w\xE2\x82x");
    assert_eq!(read_herdr_context().workspace_id, "w\u{FFFD}\u{FFFD}x");
}

/// A herdr that cannot start fails with the text Go's exec.Cmd.Start gives:
/// "fork/exec <path>: <errno text>".
#[test]
fn herdr_start_failure_reads_like_go() {
    let missing = std::ffi::OsStr::new("/nonexistent/herdr");
    let (out, err) = crate::devices::herdr_combined_output(missing, &["plugin".into()]);
    assert!(out.is_empty());
    assert_eq!(
        err.map(|e| e.to_string()).as_deref(),
        Some("fork/exec /nonexistent/herdr: no such file or directory")
    );

    let dir = std::env::temp_dir().join(format!("jaca-herdr-noexec-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let noexec = dir.join("herdr");
    std::fs::write(&noexec, "#!/bin/sh\n").unwrap();
    let (_, err) = crate::devices::herdr_combined_output(noexec.as_os_str(), &["plugin".into()]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(
        err.map(|e| e.to_string()),
        Some(format!("fork/exec {}: permission denied", noexec.display()))
    );
}
