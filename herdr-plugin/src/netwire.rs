//! Port of netwire.go: the network capture's wire types (transactions, capture state, modes) and
//! the formatting the network pane shares with the app.

use chrono::TimeDelta;
use serde::{Deserialize, Serialize};

use crate::*;

/// HeaderPair mirrors HeaderPair. A missing name or value decodes as "".
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct HeaderPair {
    #[serde(rename = "name")]
    pub name: String,
    #[serde(rename = "value")]
    pub value: String,
}

/// NetTransaction mirrors NetworkTransaction's wire format. Bodies are absent on events and
/// lists; bodies_evicted says there are bodies to fetch with network.body.
///
/// The wire omits what the app holds as nil, so "" stands for a missing responseContentType,
/// error, overriddenByRuleID and httpStack. An httpStack of "" is unknown, never unsupported.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct NetTransaction {
    #[serde(rename = "id")]
    pub id: String,
    #[serde(rename = "method")]
    pub method: String,
    #[serde(rename = "url")]
    pub url: String,
    #[serde(rename = "host")]
    pub host: String,
    #[serde(rename = "scheme")]
    pub scheme: String,
    #[serde(rename = "requestHeaders")]
    pub request_headers: Vec<HeaderPair>,
    #[serde(rename = "responseHeaders")]
    pub response_headers: Vec<HeaderPair>,
    #[serde(rename = "statusCode")]
    pub status_code: Option<i64>,
    #[serde(rename = "responseContentType")]
    pub response_content_type: String,
    #[serde(rename = "startedAt", with = "wire_time")]
    pub started_at: GoTime,
    #[serde(rename = "responseReceivedAt", with = "wire_time_opt")]
    pub response_received_at: Option<GoTime>,
    #[serde(rename = "finishedAt", with = "wire_time_opt")]
    pub finished_at: Option<GoTime>,
    #[serde(rename = "requestBytes")]
    pub request_bytes: i64,
    #[serde(rename = "responseBytes")]
    pub response_bytes: i64,
    #[serde(rename = "error")]
    pub error: String,
    #[serde(rename = "callStack")]
    pub call_stack: Vec<String>,
    #[serde(rename = "bodiesEvicted")]
    pub bodies_evicted: bool,
    #[serde(rename = "overriddenByRuleID")]
    pub overridden_by_rule_id: String,
    #[serde(rename = "httpStack")]
    pub http_stack: String,
}

/// The zero value of Go's netTransaction: started_at is Go's zero time, not the Unix epoch.
impl Default for NetTransaction {
    fn default() -> Self {
        NetTransaction {
            id: String::new(),
            method: String::new(),
            url: String::new(),
            host: String::new(),
            scheme: String::new(),
            request_headers: Vec::new(),
            response_headers: Vec::new(),
            status_code: None,
            response_content_type: String::new(),
            started_at: go_zero_time(),
            response_received_at: None,
            finished_at: None,
            request_bytes: 0,
            response_bytes: 0,
            error: String::new(),
            call_stack: Vec::new(),
            bodies_evicted: false,
            overridden_by_rule_id: String::new(),
            http_stack: String::new(),
        }
    }
}

/// wire_time is how Go's time.Time goes over JSON: RFC 3339 text with the fraction it has
/// (RFC3339Nano on the way out), and a null that leaves the zero time.
mod wire_time {
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::*;

    pub fn serialize<S: Serializer>(t: &GoTime, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&go_time::format(t, go_time::RFC3339_NANO))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<GoTime, D::Error> {
        // Go's time.Time.UnmarshalJSON returns at once for a null, so the field keeps the value
        // it had: the zero time, or an earlier occurrence of a repeated key.
        match KeepOnNull::deserialize(deserializer)?.0 {
            None => Ok(go_zero_time()),
            Some(text) => go_time::parse(go_time::RFC3339, &text).map_err(D::Error::custom),
        }
    }

    /// KeepOnNull is the text of a time.Time field. go_json gives a newtype the scalar rules: a
    /// null is None, and a repeated key takes the last value that is not null. An Option would
    /// restart at a null.
    struct KeepOnNull(Option<String>);

    impl<'de> Deserialize<'de> for KeepOnNull {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct KeepVisitor;
            impl<'de> serde::de::Visitor<'de> for KeepVisitor {
                type Value = KeepOnNull;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("a string or null")
                }
                fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
                    Option::<String>::deserialize(d).map(KeepOnNull)
                }
                fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                    Ok(KeepOnNull(None))
                }
                fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                    Ok(KeepOnNull(None))
                }
            }
            deserializer.deserialize_newtype_struct("KeepOnNull", KeepVisitor)
        }
    }
}

/// wire_time_opt is wire_time for a *time.Time: null is None.
mod wire_time_opt {
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::*;

    pub fn serialize<S: Serializer>(t: &Option<GoTime>, serializer: S) -> Result<S::Ok, S::Error> {
        match t {
            Some(t) => serializer.serialize_str(&go_time::format(t, go_time::RFC3339_NANO)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<GoTime>, D::Error> {
        match Option::<String>::deserialize(deserializer)? {
            None => Ok(None),
            Some(text) => go_time::parse(go_time::RFC3339, &text).map(Some).map_err(D::Error::custom),
        }
    }
}

impl NetTransaction {
    /// status_text is NetworkTransaction.statusText: "ERR" for a failed request, "…" while there
    /// is no status yet, otherwise the code.
    pub fn status_text(&self) -> String {
        if !self.error.is_empty() {
            return "ERR".to_string();
        }
        match self.status_code {
            None => "…".to_string(),
            Some(code) => code.to_string(),
        }
    }

    /// path is NetworkTransaction.path: the URL's decoded path, or, when it has none, the whole
    /// URL if it starts with the scheme and "/" otherwise.
    pub fn path(&self) -> String {
        let p = decoded_url_path(&self.url);
        if !p.is_empty() {
            return p;
        }
        if self.url.starts_with(&self.scheme) {
            return self.url.clone();
        }
        "/".to_string()
    }

    /// duration is the total time once the request finished.
    pub fn duration(&self) -> Option<TimeDelta> {
        self.finished_at.as_ref().map(|f| sub_time(f, &self.started_at))
    }

    /// ttfb is the time to the first response byte.
    pub fn ttfb(&self) -> Option<TimeDelta> {
        self.response_received_at.as_ref().map(|r| sub_time(r, &self.started_at))
    }

    pub fn display_request_headers(&self) -> Vec<HeaderPair> {
        without_jaca_headers(&self.request_headers)
    }

    pub fn display_response_headers(&self) -> Vec<HeaderPair> {
        without_jaca_headers(&self.response_headers)
    }

    /// request_content_type is the request's content-type header value, "" when it has none.
    pub fn request_content_type(&self) -> String {
        for h in &self.request_headers {
            if h.name.eq_ignore_ascii_case("content-type") {
                return h.value.clone();
            }
        }
        String::new()
    }
}

/// decoded_url_path is URLComponents(string:)?.path: the percent-decoded path, "" when the text
/// doesn't parse or has none. For "host:port", which parses as a scheme and an opaque rest, the
/// rest is the path, as URLComponents has it.
pub fn decoded_url_path(raw_url: &str) -> String {
    let Ok(u) = GoUrl::parse(raw_url) else {
        return String::new();
    };
    if u.path.is_empty() && !u.opaque.is_empty() {
        if let Ok(decoded) = path_unescape_bytes(&u.opaque) {
            return go_utf8_lossy(&decoded).into_owned();
        }
        return u.opaque;
    }
    u.path
}

/// is_jaca_internal_header is JacaHeaders.isJacaInternal: the X-Jaca-* headers are Jaca's own
/// markers, not something the app or the server sent.
pub fn is_jaca_internal_header(name: &str) -> bool {
    cw_go_lower(name).starts_with("x-jaca-")
}

pub fn without_jaca_headers(headers: &[HeaderPair]) -> Vec<HeaderPair> {
    let mut kept = Vec::new();
    for h in headers {
        if !is_jaca_internal_header(&h.name) {
            kept.push(h.clone());
        }
    }
    kept
}

/// NetState mirrors NetworkCaptureState. A missing or unreadable attachState is idle.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct NetState {
    #[serde(rename = "isRunning")]
    pub is_running: bool,
    #[serde(rename = "isConnecting")]
    pub is_connecting: bool,
    #[serde(rename = "statusMessage")]
    pub status_message: String,
    #[serde(rename = "selectedSourceID")]
    pub selected_source_id: String,
    #[serde(rename = "hasSelectedMode")]
    pub has_selected_mode: bool,
    #[serde(rename = "targetPackage")]
    pub target_package: String,
    #[serde(rename = "attachState")]
    pub attach_state: ArmingState,
    #[serde(rename = "interceptWired")]
    pub intercept_wired: bool,
    #[serde(rename = "interceptCapabilities")]
    pub intercept_capabilities: i64,
    #[serde(rename = "hasRunningSource")]
    pub has_running_source: bool,
    #[serde(rename = "boundPort")]
    pub bound_port: i64,
    #[serde(rename = "proxyNeedsSetup")]
    pub proxy_needs_setup: bool,
    #[serde(rename = "caReady")]
    pub ca_ready: bool,
    /// The sources the chooser offers in the current mode. None when jacad doesn't send them (a
    /// jacad from before the mode); an empty list when the device has none.
    #[serde(rename = "offeredSourceIDs")]
    pub offered_source_ids: Option<Vec<String>>,
}

// The capture source ids that network.select takes (HTTPDebuggingSourceID).
pub const SOURCE_AGENT: &str = "agent";
pub const SOURCE_MITM: &str = "mitm";
pub const SOURCE_BROWSER: &str = "browser";
pub const SOURCE_COMPANION: &str = "companion";

// The network inspection modes, by their wire names (NetworkInspectionMode.wireName).
pub const MODE_AGENT: &str = "agent";
pub const MODE_MITM: &str = "mitm";

/// NetModeState mirrors NetworkModeController.State: the result of network.mode and the payload
/// of the network.mode topic.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct NetModeState {
    #[serde(rename = "mode")]
    pub mode: String,
    #[serde(rename = "switching")]
    pub switching: bool,
}

/// InstallCaResult mirrors NetworkArea.InstallCAResult. outcome is "installed", "needsUser" or
/// "failed". message is set only for "failed", and reboot_advised only after a simulator install.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct InstallCaResult {
    #[serde(rename = "outcome")]
    pub outcome: String,
    #[serde(rename = "message")]
    pub message: String,
    #[serde(rename = "rebootAdvised")]
    pub reboot_advised: bool,
}

/// format_net_size is NetworkFormatting.size.
pub fn format_net_size(bytes: i64) -> String {
    if bytes <= 0 {
        return "—".to_string();
    }
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        return format!("{:.1} KB", bytes as f64 / 1024.0);
    }
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

/// format_net_duration is NetworkFormatting.duration: whole milliseconds under a second, seconds
/// with two decimals from there, "—" when there is no duration yet (Go's `ok` false is None).
pub fn format_net_duration(d: Option<TimeDelta>) -> String {
    let Some(d) = d else {
        return "—".to_string();
    };
    // Go's Duration is int64 nanoseconds, saturated by time.Time.Sub.
    let nanos = d.num_nanoseconds().unwrap_or(if d < TimeDelta::zero() { i64::MIN } else { i64::MAX });
    if nanos < 1_000_000_000 {
        return format!("{} ms", nanos / 1_000_000);
    }
    let seconds = (nanos / 1_000_000_000) as f64 + (nanos % 1_000_000_000) as f64 / 1e9;
    format!("{seconds:.2} s")
}

/// net_body_text is NetworkFormatting.bodyText: JSON pretty-printed with sorted keys when the
/// content type says JSON and the body parses, other text as it is, and a size summary for
/// bytes that aren't UTF-8.
pub fn net_body_text(body: &[u8], content_type: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    if let Some(pretty) = pretty_json(body, content_type) {
        return pretty;
    }
    if let Ok(text) = std::str::from_utf8(body) {
        return text.to_string();
    }
    format!("<{} binary data>", format_net_size(body.len() as i64))
}

/// pretty_json reformats a JSON object or array with sorted keys and a two-space indent, when the
/// content type contains "json". A bare number or string is left alone, as JSONSerialization
/// rejects a top-level fragment. Numbers keep the digits they were written with.
pub fn pretty_json(data: &[u8], content_type: &str) -> Option<String> {
    if !cw_go_lower(content_type).contains("json") {
        return None;
    }
    let start = data.iter().position(|c| !matches!(c, b' ' | b'\t' | b'\r' | b'\n'))?;
    if data[start] != b'{' && data[start] != b'[' {
        return None;
    }
    let (nodes, root) = parse_pretty_json(data)?;
    Some(write_pretty_json(&nodes, root))
}

/// new_uuid is a random (version 4) UUID in the form Swift's uuidString prints: uppercase, with
/// dashes. The daemon keys rules and transactions by that form.
pub fn new_uuid() -> String {
    let mut b = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| {
        use std::io::Read;
        f.read_exact(&mut b)
    });
    if read.is_err() {
        // No entropy source: fall back to the clock, so the id is still unique in this process.
        let mut now = go_now().timestamp_nanos_opt().unwrap_or_default() as u64;
        for (i, byte) in b.iter_mut().enumerate() {
            *byte = (now >> (8 * (i % 8))) as u8;
            now = now.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        }
    }
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let hex = |part: &[u8]| part.iter().map(|c| format!("{c:02X}")).collect::<String>();
    format!("{}-{}-{}-{}-{}", hex(&b[0..4]), hex(&b[4..6]), hex(&b[6..8]), hex(&b[8..10]), hex(&b[10..16]))
}

/// is_uuid reports whether s has the 8-4-4-4-12 hex form UUID(uuidString:) accepts.
pub fn is_uuid(s: &str) -> bool {
    if s.len() != 36 {
        return false;
    }
    for (i, &c) in s.as_bytes().iter().enumerate() {
        match i {
            8 | 13 | 18 | 23 => {
                if c != b'-' {
                    return false;
                }
            }
            _ => {
                if !is_hex_byte(c) {
                    return false;
                }
            }
        }
    }
    true
}

pub fn is_hex_byte(c: u8) -> bool {
    c.is_ascii_digit() || (b'a'..=b'f').contains(&c) || (b'A'..=b'F').contains(&c)
}

/// PrettyNode is one decoded JSON value. Children are indexes into the node list, so neither
/// parsing, writing nor dropping a deeply nested value recurses.
enum PrettyNode {
    /// A number, literal or string, already in the form Go's encoder writes it.
    Scalar(String),
    Array(Vec<usize>),
    /// Members sorted by key; the last of a repeated key wins, as in a Go map.
    Object(Vec<(String, usize)>),
}

/// PRETTY_MAX_DEPTH is the nesting depth Go's json scanner accepts (maxNestingDepth).
const PRETTY_MAX_DEPTH: usize = 10000;

/// parse_pretty_json decodes data as json.Decoder with UseNumber does: one value, then only
/// whitespace, at most PRETTY_MAX_DEPTH levels deep. It returns the nodes and the root index.
fn parse_pretty_json(data: &[u8]) -> Option<(Vec<PrettyNode>, usize)> {
    struct Frame {
        node: usize,
        object: bool,
        items: Vec<usize>,
        members: std::collections::BTreeMap<String, usize>,
        key: String,
    }
    let skip_ws = |pos: &mut usize| {
        while *pos < data.len() && matches!(data[*pos], b' ' | b'\t' | b'\r' | b'\n') {
            *pos += 1;
        }
    };
    // read_key reads `"key" :` and leaves pos at the member's value.
    let read_key = |pos: &mut usize| -> Option<String> {
        skip_ws(pos);
        let key = parse_go_json_string(data, pos)?;
        skip_ws(pos);
        if data.get(*pos) != Some(&b':') {
            return None;
        }
        *pos += 1;
        Some(key)
    };
    let mut nodes: Vec<PrettyNode> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut pos = 0;
    loop {
        // Read one value at pos.
        skip_ws(&mut pos);
        let mut done = match *data.get(pos)? {
            c @ (b'{' | b'[') => {
                pos += 1;
                if stack.len() >= PRETTY_MAX_DEPTH {
                    return None;
                }
                nodes.push(PrettyNode::Scalar(String::new()));
                let mut frame = Frame {
                    node: nodes.len() - 1,
                    object: c == b'{',
                    items: Vec::new(),
                    members: std::collections::BTreeMap::new(),
                    key: String::new(),
                };
                skip_ws(&mut pos);
                let close = if frame.object { b'}' } else { b']' };
                if data.get(pos) == Some(&close) {
                    pos += 1;
                    nodes[frame.node] = if frame.object {
                        PrettyNode::Object(Vec::new())
                    } else {
                        PrettyNode::Array(Vec::new())
                    };
                    Some(frame.node)
                } else {
                    if frame.object {
                        frame.key = read_key(&mut pos)?;
                    }
                    stack.push(frame);
                    None
                }
            }
            b'"' => {
                let s = parse_go_json_string(data, &mut pos)?;
                let mut text = String::new();
                push_go_json_string(&mut text, &s);
                nodes.push(PrettyNode::Scalar(text));
                Some(nodes.len() - 1)
            }
            b't' | b'f' | b'n' => {
                let word: &[u8] = match data[pos] {
                    b't' => b"true",
                    b'f' => b"false",
                    _ => b"null",
                };
                if !data[pos..].starts_with(word) {
                    return None;
                }
                pos += word.len();
                nodes.push(PrettyNode::Scalar(String::from_utf8_lossy(word).into_owned()));
                Some(nodes.len() - 1)
            }
            _ => {
                let end = scan_json_number(data, pos)?;
                nodes.push(PrettyNode::Scalar(String::from_utf8_lossy(&data[pos..end]).into_owned()));
                pos = end;
                Some(nodes.len() - 1)
            }
        };
        // Attach each finished value to its container, closing containers that end here.
        while let Some(value) = done.take() {
            let Some(frame) = stack.last_mut() else {
                skip_ws(&mut pos);
                // Anything after the first value makes the body invalid JSON.
                return (pos == data.len()).then_some((nodes, value));
            };
            if frame.object {
                frame.members.insert(std::mem::take(&mut frame.key), value);
            } else {
                frame.items.push(value);
            }
            skip_ws(&mut pos);
            match *data.get(pos)? {
                b',' => {
                    pos += 1;
                    if frame.object {
                        frame.key = read_key(&mut pos)?;
                    }
                }
                c if c == if frame.object { b'}' } else { b']' } => {
                    pos += 1;
                    let frame = stack.pop()?;
                    nodes[frame.node] = if frame.object {
                        PrettyNode::Object(frame.members.into_iter().collect())
                    } else {
                        PrettyNode::Array(frame.items)
                    };
                    done = Some(frame.node);
                }
                _ => return None,
            }
        }
    }
}

/// scan_json_number returns the end of the JSON number that starts at pos.
fn scan_json_number(data: &[u8], mut pos: usize) -> Option<usize> {
    let digits = |pos: &mut usize| {
        let start = *pos;
        while *pos < data.len() && data[*pos].is_ascii_digit() {
            *pos += 1;
        }
        *pos > start
    };
    if data.get(pos) == Some(&b'-') {
        pos += 1;
    }
    match data.get(pos)? {
        b'0' => pos += 1,
        b'1'..=b'9' => {
            digits(&mut pos);
        }
        _ => return None,
    }
    if data.get(pos) == Some(&b'.') {
        pos += 1;
        if !digits(&mut pos) {
            return None;
        }
    }
    if matches!(data.get(pos), Some(b'e' | b'E')) {
        pos += 1;
        if matches!(data.get(pos), Some(b'+' | b'-')) {
            pos += 1;
        }
        if !digits(&mut pos) {
            return None;
        }
    }
    Some(pos)
}

/// json_hex_unit reads the four hex digits at `at`.
fn json_hex_unit(data: &[u8], at: usize) -> Option<u32> {
    let digits = data.get(at..at + 4)?;
    if !digits.iter().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

/// json_surrogate_pair returns the character that the \u escapes of unit and of the six bytes at
/// `at` encode together, when unit is a high surrogate and those bytes escape a low surrogate.
fn json_surrogate_pair(data: &[u8], unit: u32, at: usize) -> Option<char> {
    if !(0xD800..0xDC00).contains(&unit) || data.get(at..at + 2) != Some(b"\\u") {
        return None;
    }
    let low = json_hex_unit(data, at + 2)?;
    if !(0xDC00..0xE000).contains(&low) {
        return None;
    }
    char::from_u32(0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00))
}

/// parse_go_json_string reads the JSON string at pos as Go's decoder does: a bad UTF-8 byte or an
/// unpaired UTF-16 surrogate escape becomes U+FFFD. It leaves pos after the closing quote.
fn parse_go_json_string(data: &[u8], pos: &mut usize) -> Option<String> {
    if data.get(*pos) != Some(&b'"') {
        return None;
    }
    let mut i = *pos + 1;
    let mut out = String::new();
    loop {
        match *data.get(i)? {
            b'"' => break,
            c if c < 0x20 => return None,
            b'\\' => {
                let escaped = *data.get(i + 1)?;
                i += 2;
                match escaped {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let unit = json_hex_unit(data, i)?;
                        i += 4;
                        if !(0xD800..0xE000).contains(&unit) {
                            out.push(char::from_u32(unit)?);
                        } else if let Some(c) = json_surrogate_pair(data, unit, i) {
                            out.push(c);
                            i += 6;
                        } else {
                            out.push('\u{FFFD}');
                        }
                    }
                    _ => return None,
                }
            }
            c if c < 0x80 => {
                out.push(c as char);
                i += 1;
            }
            _ => {
                // Take the longest valid UTF-8 run; each byte of a bad sequence is one U+FFFD.
                let end = data[i..].iter().position(|&c| c < 0x80).map_or(data.len(), |n| i + n);
                match std::str::from_utf8(&data[i..end]) {
                    Ok(s) => {
                        out.push_str(s);
                        i = end;
                    }
                    Err(e) if e.valid_up_to() > 0 => {
                        out.push_str(std::str::from_utf8(&data[i..i + e.valid_up_to()]).ok()?);
                        i += e.valid_up_to();
                    }
                    Err(_) => {
                        out.push('\u{FFFD}');
                        i += 1;
                    }
                }
            }
        }
    }
    *pos = i + 1;
    Some(out)
}

/// write_pretty_json writes the value at root the way Go's encoder with a two-space indent and
/// SetEscapeHTML(false) writes it.
fn write_pretty_json(nodes: &[PrettyNode], root: usize) -> String {
    let indent = |out: &mut String, depth: usize| {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
    };
    // open writes a scalar or an empty container whole, and the opening bracket of any other.
    let open = |out: &mut String, stack: &mut Vec<(usize, usize)>, node: usize| match &nodes[node] {
        PrettyNode::Scalar(text) => out.push_str(text),
        PrettyNode::Array(items) if items.is_empty() => out.push_str("[]"),
        PrettyNode::Object(members) if members.is_empty() => out.push_str("{}"),
        PrettyNode::Array(_) => {
            out.push('[');
            stack.push((node, 0));
        }
        PrettyNode::Object(_) => {
            out.push('{');
            stack.push((node, 0));
        }
    };
    let mut out = String::new();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    open(&mut out, &mut stack, root);
    while let Some(&(node, next)) = stack.last() {
        let depth = stack.len();
        let (count, close) = match &nodes[node] {
            PrettyNode::Array(items) => (items.len(), ']'),
            PrettyNode::Object(members) => (members.len(), '}'),
            PrettyNode::Scalar(_) => (0, ' '),
        };
        if next == count {
            indent(&mut out, depth - 1);
            out.push(close);
            stack.pop();
            continue;
        }
        if next > 0 {
            out.push(',');
        }
        indent(&mut out, depth);
        if let Some(top) = stack.last_mut() {
            top.1 += 1;
        }
        let child = match &nodes[node] {
            PrettyNode::Array(items) => items[next],
            PrettyNode::Object(members) => {
                push_go_json_string(&mut out, &members[next].0);
                out.push_str(": ");
                members[next].1
            }
            PrettyNode::Scalar(_) => continue,
        };
        open(&mut out, &mut stack, child);
    }
    out
}

/// go_surrogate_escapes rewrites each \u escape of a UTF-16 surrogate that has no partner as
/// \ufffd. Go's decoder reads such an escape as U+FFFD, where serde_json refuses the text.
/// Call it on JSON text before serde_json reads it.
pub fn go_surrogate_escapes(text: &str) -> std::borrow::Cow<'_, str> {
    let b = text.as_bytes();
    let mut out: Option<String> = None;
    let (mut i, mut copied, mut in_string) = (0, 0, false);
    while i < b.len() {
        match b[i] {
            b'"' => {
                in_string = !in_string;
                i += 1;
            }
            b'\\' if in_string => {
                let Some(unit) = json_hex_unit(b, i + 2).filter(|_| b.get(i + 1) == Some(&b'u')) else {
                    i += 2;
                    continue;
                };
                if !(0xD800..0xE000).contains(&unit) {
                    i += 6;
                } else if json_surrogate_pair(b, unit, i + 6).is_some() {
                    i += 12;
                } else {
                    let buf = out.get_or_insert_with(String::new);
                    buf.push_str(&text[copied..i]);
                    buf.push_str("\\ufffd");
                    i += 6;
                    copied = i;
                }
            }
            _ => i += 1,
        }
    }
    match out {
        None => std::borrow::Cow::Borrowed(text),
        Some(mut buf) => {
            buf.push_str(&text[copied..]);
            std::borrow::Cow::Owned(buf)
        }
    }
}

/// push_go_json_string writes a string as Go's encoder does with SetEscapeHTML(false).
fn push_go_json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || c == '\u{2028}' || c == '\u{2029}' => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod pretty_json_tests {
    use super::{go_surrogate_escapes, pretty_json};

    /// The outputs are Go's prettyJSON outputs for the same bodies.
    #[test]
    fn go_string_decoding() {
        let cases: [(&[u8], Option<&str>); 12] = [
            (br#"{"b":2,"a":"\ud83d"}"#, Some("{\n  \"a\": \"\u{FFFD}\",\n  \"b\": 2\n}")),
            (
                "[\"\\ud83dx\",\"\\udc00\u{1F600}\",\"\\ud83dA\",\"\\ud83d\u{1F600}\", \"a\\u0000\u{2028}/\\/<>&\"]".as_bytes(),
                Some("[\n  \"\u{FFFD}x\",\n  \"\u{FFFD}\u{1F600}\",\n  \"\u{FFFD}A\",\n  \"\u{FFFD}\u{1F600}\",\n  \"a\\u0000\\u2028//<>&\"\n]"),
            ),
            (b"[\"\xe2\x82z\xff\"]", Some("[\n  \"\u{FFFD}\u{FFFD}z\u{FFFD}\"\n]")),
            (b"[1.50e+3,-0,true,null]", Some("[\n  1.50e+3,\n  -0,\n  true,\n  null\n]")),
            (b"[01]", None),
            (br#"{"a":1,"a":2}"#, Some("{\n  \"a\": 2\n}")),
            (b"[1] ", Some("[\n  1\n]")),
            (b"[1] x", None),
            (b"[1]]", None),
            (b"[\"\t\"]", None),
            (br#"["\x"]"#, None),
            (br#"{"e":{},"a":[[],{"k":[1,{"z":null}]}]}"#, Some("{\n  \"a\": [\n    [],\n    {\n      \"k\": [\n        1,\n        {\n          \"z\": null\n        }\n      ]\n    }\n  ],\n  \"e\": {}\n}")),
        ];
        for (body, want) in cases {
            assert_eq!(
                pretty_json(body, "application/json").as_deref(),
                want,
                "body {:?}",
                String::from_utf8_lossy(body)
            );
        }
    }

    /// Go's decoder accepts 10000 levels of nesting and refuses one more. Neither may overflow
    /// the stack, even on a small thread.
    #[test]
    fn deep_nesting() {
        let worker = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let nest = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
                let ok = pretty_json(nest(10000).as_bytes(), "json").is_some();
                let over = pretty_json(nest(10001).as_bytes(), "json").is_some();
                let huge = pretty_json(nest(50000).as_bytes(), "json").is_some();
                (ok, over, huge)
            })
            .unwrap();
        assert_eq!(worker.join().unwrap(), (true, false, false));
    }

    /// Each unpaired surrogate escape becomes \ufffd; a pair and other escapes stay.
    #[test]
    fn surrogate_escapes() {
        let cases = [
            (r#"{"a":"x"}"#, r#"{"a":"x"}"#),
            (r#"["\ud83d\ude00","\u00e9\\ud83d"]"#, r#"["\ud83d\ude00","\u00e9\\ud83d"]"#),
            (
                r#"["\ud83d","\udc00\ud83d\ude00","\ud83d\ud83d\ude00","\ud83dA"]"#,
                r#"["\ufffd","\ufffd\ud83d\ude00","\ufffd\ud83d\ude00","\ufffdA"]"#,
            ),
            (r#"{"\uD83D":1}"#, r#"{"\ufffd":1}"#),
        ];
        for (text, want) in cases {
            assert_eq!(go_surrogate_escapes(text), want, "text {text}");
            let parsed: Result<serde_json::Value, _> = serde_json::from_str(&go_surrogate_escapes(text));
            assert!(parsed.is_ok(), "text {text}");
        }
    }
}
