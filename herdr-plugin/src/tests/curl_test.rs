//! Port of curl_test.go.

use super::*;
use crate::*;

// The cases of the app's CurlExportTests.
fn curl_txn(method: &str, headers: &[(&str, &str)]) -> NetTransaction {
    NetTransaction {
        method: method.into(),
        url: "https://api.example.com/v1/users?page=2".into(),
        host: "api.example.com".into(),
        request_headers: headers
            .iter()
            .map(|(name, value)| HeaderPair { name: name.to_string(), value: value.to_string() })
            .collect(),
        ..Default::default()
    }
}

#[test]
fn curl_get_omits_method_and_quotes_url() {
    let got = curl_command(&curl_txn("GET", &[("Accept", "application/json")]), &[]);
    let want = "curl 'https://api.example.com/v1/users?page=2' \\\n  -H 'Accept: application/json'";
    assert_eq!(got, want, "got\n{got}\nwant\n{want}");
}

#[test]
fn curl_body_and_method() {
    #[allow(clippy::type_complexity)]
    let cases: Vec<(&str, &str, Vec<(&str, &str)>, &[u8], Vec<&str>, Vec<&str>)> = vec![
        (
            "post",
            "POST",
            vec![("Content-Type", "application/json")],
            br#"{"name":"ada"}"#,
            vec!["-X POST", "-H 'Content-Type: application/json'", r#"--data-raw '{"name":"ada"}'"#],
            vec![],
        ),
        ("get with a body", "GET", vec![], b"hi", vec!["-X GET"], vec![]),
        ("empty body", "POST", vec![], b"", vec!["-X POST"], vec!["--data"]),
        (
            "quotes",
            "POST",
            vec![("X-Note", "it's fine")],
            b"don't",
            vec![r"-H 'X-Note: it'\''s fine'", r"--data-raw 'don'\''t'"],
            vec![],
        ),
        (
            "pseudo-headers and content length",
            "GET",
            vec![
                (":method", "GET"),
                (":authority", "api.example.com"),
                ("Content-Length", "42"),
                ("Accept", "*/*"),
            ],
            b"",
            vec!["-H 'Accept: */*'"],
            vec![":method", ":authority", "Content-Length"],
        ),
        (
            "unknown encoding",
            "GET",
            vec![("Accept-Encoding", "identity")],
            b"",
            vec!["-H 'Accept-Encoding: identity'"],
            vec!["--compressed"],
        ),
        ("binary body", "POST", vec![], &[0x00, 0xFF, 0x10], vec![r"--data-binary $'\x00\xff\x10'"], vec![]),
        ("method with a dash", "M-SEARCH", vec![], b"", vec!["-X 'M-SEARCH'"], vec![]),
    ];
    for (name, method, headers, body, has, hasnt) in cases {
        let got = curl_command(&curl_txn(method, &headers), body);
        for s in has {
            assert!(got.contains(s), "{name}: no {} in\n{got}", go_quote(s));
        }
        for s in hasnt {
            assert!(!got.contains(s), "{name}: {} in\n{got}", go_quote(s));
        }
    }
}

#[test]
fn curl_accept_encoding_becomes_compressed() {
    let got = curl_command(&curl_txn("GET", &[("Accept-Encoding", "gzip, deflate, br")]), &[]);
    assert!(!got.to_lowercase().contains("accept-encoding") && got.ends_with("--compressed"), "got\n{got}");
}

/// u, and the detail's Copy cURL button, copy the selected request with its body.
#[test]
fn net_copies_curl() {
    let mut v = test_net_viewer();
    let _size = set_term_size(30, 120);
    let (copied, _clipboard) = capture_clipboard();
    v.bodies.insert("B".into(), NetBodies { request: br#"{"user":"ada"}"#.to_vec(), ..Default::default() });
    let want = "curl 'https://auth.example.com/login' \\\n  -X POST \\\n  --data-raw '{\"user\":\"ada\"}'";

    v.selected_id = "B".into();
    v.handle_key(b"u");
    let got = copied.recv().unwrap_or_default();
    assert_eq!(got, want, "u copied\n{got}\nwant\n{want}");

    v.detail = true;
    v.draw();
    assert!(!v.tab_hits.is_empty(), "no tab row drawn");
    let x0 = v.tab_hits.last().map_or(0, |button| button.x0);
    let y = v.list_top;
    v.mouse(MouseEvent { button: 0, x: x0, y, press: true });
    let got = copied.recv().unwrap_or_default();
    assert_eq!(got, want, "Copy cURL copied\n{got}\nwant\n{want}");
}

/// curl_method_unicode_17_letter checks that a method of letters new in Unicode 17 (Go's
/// unicode package version) is not quoted, as in Go.
#[test]
fn curl_method_unicode_17_letter() {
    assert!(crate::overridematch::ovr_is_letter('\u{10940}'));
    assert_eq!(method_token("\u{10940}"), "\u{10940}");
}
