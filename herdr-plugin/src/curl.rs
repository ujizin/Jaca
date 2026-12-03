//! Port of curl.go.

use crate::*;

/// curl_command is the app's CurlExport.command: the request as a curl command that runs
/// as-is, with body as its request body (empty when it has none).
pub fn curl_command(t: &NetTransaction, body: &[u8]) -> String {
    let mut parts = vec![format!("curl {}", shell_quote(&t.url))];

    let method = cw_go_upper(&t.method);
    // curl sends GET, or POST once there is a body: the method is spelled out only otherwise.
    if method != "GET" || !body.is_empty() {
        parts.push(format!("-X {}", method_token(&method)));
    }

    let mut compressed = false;
    for h in &t.request_headers {
        let name = cw_go_lower(&h.name);
        // HTTP/2 pseudo-headers aren't headers, and curl sets Content-Length from the body.
        if name.starts_with(':') || name == "content-length" {
            continue;
        }
        // Without --compressed curl prints the compressed bytes, so the flag takes the header's place.
        if name == "accept-encoding" && is_compression_offer(&h.value) {
            compressed = true;
            continue;
        }
        parts.push(format!("-H {}", shell_quote(&format!("{}: {}", h.name, h.value))));
    }

    if !body.is_empty() {
        parts.push(data_argument(body));
    }
    if compressed {
        parts.push("--compressed".to_string());
    }
    parts.join(" \\\n  ")
}

pub fn method_token(method: &str) -> String {
    for r in method.chars() {
        if !ovr_is_letter(r) {
            return shell_quote(method);
        }
    }
    method.to_string()
}

pub fn is_compression_offer(value: &str) -> bool {
    let lowered = cw_go_lower(value);
    for coding in ["gzip", "deflate", "br", "zstd"] {
        if lowered.contains(coding) {
            return true;
        }
    }
    false
}

/// data_argument is the body as text, or byte by byte in ANSI-C quotes when it isn't UTF-8.
pub fn data_argument(body: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(body) {
        return format!("--data-raw {}", shell_quote(text));
    }
    let mut b = String::new();
    for c in body {
        b.push_str(&format!("\\x{c:02x}"));
    }
    format!("--data-binary $'{b}'")
}
