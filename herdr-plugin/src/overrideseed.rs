//! Port of overrideseed.go.
//!
//! Turning a captured request into a rule (OverrideSeeding.swift, OverridesModel.seed), and the
//! rule-owned body store both processes read (OverrideRuleStore.swift, OverrideBodyLoader).

use std::path::PathBuf;

use crate::*;

/// seed_pattern is OverrideSeeding.pattern: scheme://host + path, without the port and the
/// query. The matcher ignores the query unless the pattern names one, so carrying it over would
/// imply a constraint that isn't applied. A URL that doesn't parse is its own pattern.
pub fn seed_pattern(t: &NetTransaction) -> String {
    let u = match GoUrl::parse(&t.url) {
        Ok(u) if !u.hostname().is_empty() => u,
        _ => return t.url.clone(),
    };
    let (mut scheme, mut path) = (u.scheme.clone(), u.path.clone());
    if scheme.is_empty() {
        scheme = "https".to_string();
    }
    if path.is_empty() {
        path = "/".to_string();
    }
    format!("{scheme}://{}{path}", url_host(&u))
}

/// seed_name is OverrideSeeding.name: the method and the last path segment, or the host for a
/// request to the root.
pub fn seed_name(t: &NetTransaction) -> String {
    let mut last = t.host.clone();
    let path = decoded_url_path(&t.url);
    if let Some(segment) = path.split('/').rfind(|s| !s.is_empty()) {
        last = segment.to_string();
    }
    format!("{} {last}", t.method)
}

/// seed_headers is OverrideSeeding.headers: the response headers worth copying, which is all but
/// the framing headers Jaca recomputes and its own markers. With none left the rule gets a JSON
/// content type.
pub fn seed_headers(headers: &[HeaderPair]) -> Vec<HeaderPair> {
    let mut kept = Vec::new();
    for h in headers {
        match cw_go_lower(&h.name).as_str() {
            "content-length" | "content-encoding" | "transfer-encoding" | "connection" => continue,
            _ => {}
        }
        if !is_jaca_internal_header(&h.name) {
            kept.push(h.clone());
        }
    }
    if kept.is_empty() {
        return vec![HeaderPair { name: "Content-Type".to_string(), value: "application/json".to_string() }];
    }
    kept
}

/// seed_rule is OverridesModel.seed + OverrideSeeding: a new rule that answers this request with
/// the response it got. response_body is the fetched body (may be empty); the rule takes its own
/// copy, pretty-printed when it is JSON.
///
/// The error is only ever a body too large to inline that couldn't be written to the blob
/// store. The rule is still returned, with the body make_body_ref fell back to.
pub fn seed_rule(t: &NetTransaction, response_body: &[u8]) -> (OverrideRule, Option<AnyError>) {
    let mut rule = new_override_rule();
    rule.name = seed_name(t);
    rule.matcher = RuleMatcher {
        pattern: seed_pattern(t),
        kind: "glob".to_string(),
        methods: vec![cw_go_upper(&t.method)],
    };
    rule.routed_hosts = derived_routed_hosts(&rule.matcher);

    let pretty = pretty_json(response_body, &t.response_content_type);
    let body = pretty.as_ref().map_or(response_body, |p| p.as_bytes());
    let status = t.status_code.unwrap_or(200);
    let (ref_, err) = make_body_ref_bytes(body);
    rule.action = RuleAction {
        kind: "respond".to_string(),
        respond: RespondSpec { status_code: status, headers: seed_headers(&t.response_headers), body: ref_ },
        ..RuleAction::default()
    };
    (rule, err)
}

/// seed_warning is OverrideSeeding.warning: why a seeded rule may not reproduce the captured
/// response, "" when nothing stands in the way.
pub fn seed_warning(t: &NetTransaction, response_body: &[u8]) -> String {
    let content_type = cw_go_lower(&t.response_content_type);
    if content_type.contains("text/event-stream") || content_type.contains("application/grpc") {
        return "This is a streamed response. Jaca can't capture streamed bodies, and an \
                override replies with one complete body — the app's stream will end after your payload."
            .to_string();
    }
    if response_body.len() >= 1024 * 1024 {
        return "The captured body hit the 1 MB cap and is truncated. Sending it as-is would \
                return a truncated payload."
            .to_string();
    }
    if !content_type.is_empty() && !is_textual_content_type(&content_type) {
        return "Binary responses are captured as text and can't be reproduced byte-for-byte.".to_string();
    }
    String::new()
}

pub fn is_textual_content_type(content_type: &str) -> bool {
    for textual in ["json", "text", "xml", "javascript", "x-www-form-urlencoded"] {
        if content_type.contains(textual) {
            return true;
        }
    }
    false
}

/// blank_rule is OverrideEditorSheet.blankRule: a new rule for "create without a captured
/// request", pointed at seed_host when there is one.
pub fn blank_rule(seed_host: &str) -> OverrideRule {
    let mut rule = new_override_rule();
    if !seed_host.is_empty() {
        rule.matcher.pattern = format!("https://{seed_host}/");
        rule.routed_hosts = vec![cw_go_lower(seed_host)];
    }
    rule
}

/// overrides_dir is OverrideRuleStore.directory: ~/.jaca/network-overrides, or
/// $JACA_OVERRIDES_DIR, which tests set so they never touch the user's rules.
pub fn overrides_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("JACA_OVERRIDES_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    join_path(&join_path(&home_dir(), ".jaca"), "network-overrides")
}

/// override_bodies_dir holds the payloads too large to inline, one <UUID>.bin each.
pub fn override_bodies_dir() -> PathBuf {
    join_path(&overrides_dir(), "bodies")
}

/// join_path is filepath.Join(dir, name): the path cleaned by its text, so "a/../b" is "b" and
/// "./x" is "x" before the system looks at it.
pub(crate) fn join_path(dir: &std::path::Path, name: &str) -> PathBuf {
    use crate::herdrtheme::{join_clean_bytes, os_path};
    os_path(join_clean_bytes(&[dir.as_os_str().as_encoded_bytes(), name.as_bytes()]))
}

/// make_body_ref is OverrideRuleStore.makeBodyRef for an edited body: none when empty, inline up
/// to INLINE_BODY_LIMIT bytes, otherwise a blob written to bodies/<UUID>.bin. The daemon deletes
/// blobs no saved rule refers to after a day, so one written for a rule that is never saved
/// doesn't stay.
///
/// The error is only ever the blob that couldn't be written. The ref returned with it is the
/// app's fallback, the whole text inline, so the body isn't lost.
pub fn make_body_ref(text: &str) -> (BodyRef, Option<AnyError>) {
    make_body_ref_bytes(text.as_bytes())
}

pub fn make_body_ref_bytes(data: &[u8]) -> (BodyRef, Option<AnyError>) {
    let none = || BodyRef { kind: "none".to_string(), ..BodyRef::default() };
    if data.is_empty() {
        return (none(), None);
    }
    let text = std::str::from_utf8(data).ok();
    let inline =
        |text: &str| BodyRef { kind: "inline".to_string(), text: text.to_string(), ..BodyRef::default() };
    if let Some(text) = text
        && data.len() as i64 <= INLINE_BODY_LIMIT
    {
        return (inline(text), None);
    }
    let filename = format!("{}.bin", new_uuid());
    if let Err(err) = write_body_blob(&filename, data) {
        if let Some(text) = text {
            return (inline(text), Some(err));
        }
        return (none(), Some(err));
    }
    (BodyRef { kind: "blob".to_string(), filename, ..BodyRef::default() }, None)
}

/// write_body_blob writes a blob in one step, so the daemon never serves half a body. Captured
/// responses can hold credentials, so the file is the user's alone.
pub fn write_body_blob(filename: &str, data: &[u8]) -> Res<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let path_err = |op: &str, path: &std::path::Path, e: &std::io::Error| -> AnyError {
        format!("{op} {}: {}", path.display(), crate::rpc::go_errno_text(e)).into()
    };
    let dir = override_bodies_dir();
    go_mkdir_all(&dir, 0o700).map_err(|(p, e)| path_err("mkdir", &p, &e))?;
    let path = join_path(&dir, filename);
    let mut tmp = path.clone().into_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| path_err("open", &tmp, &e))?;
        file.write_all(data).map_err(|e| path_err("write", &tmp, &e))?;
    }
    if let Err(err) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "rename {} {}: {}",
            tmp.display(),
            path.display(),
            crate::rpc::go_errno_text(&err)
        )
        .into());
    }
    Ok(())
}

/// ENOTDIR is the errno for "not a directory" on macOS and Linux.
const ENOTDIR: i32 = 20;

/// go_mkdir_all is os.MkdirAll: the error names the path component that failed, as Go's
/// PathError does, so a regular file in the way reads "mkdir <that file>: not a directory".
pub(crate) fn go_mkdir_all(path: &std::path::Path, mode: u32) -> Result<(), (PathBuf, std::io::Error)> {
    use std::os::unix::fs::DirBuilderExt;
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => return Ok(()),
        Ok(_) => return Err((path.to_path_buf(), std::io::Error::from_raw_os_error(ENOTDIR))),
        Err(_) => {}
    }
    let s = path.as_os_str().as_encoded_bytes();
    let mut i = s.len();
    while i > 0 && s[i - 1] == b'/' {
        i -= 1;
    }
    let mut j = i;
    while j > 0 && s[j - 1] != b'/' {
        j -= 1;
    }
    if j > 1 {
        let parent =
            std::path::Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(&s[..j - 1]));
        go_mkdir_all(parent, mode)?;
    }
    if let Err(err) = std::fs::DirBuilder::new().mode(mode).create(path) {
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
            return Ok(());
        }
        return Err((path.to_path_buf(), err));
    }
    Ok(())
}

/// load_body_bytes is OverrideBodyLoader.data: the bytes a body ref stands for (empty for none).
/// A blob must be a plain file name inside bodies/, since rules.json is hand-editable.
pub fn load_body_bytes(ref_: &BodyRef) -> Res<Vec<u8>> {
    match ref_.kind.as_str() {
        "inline" => Ok(ref_.text.as_bytes().to_vec()),
        "blob" => {
            let name = &ref_.filename;
            if name.is_empty() || name == "." || name == ".." || name.contains('/') {
                return Err(format!("open {name}: invalid argument").into());
            }
            Ok(std::fs::read(join_path(&override_bodies_dir(), name))?)
        }
        "file" => Ok(std::fs::read(&ref_.path)?),
        _ => Ok(Vec::new()),
    }
}

/// load_body_text is the body as the editor shows it: "" for none, the blob's or file's text
/// otherwise. The error is a blob or file that can't be read. A body that isn't UTF-8 reads as
/// "" with no error, as in the app's editor.
pub fn load_body_text(ref_: &BodyRef) -> Res<String> {
    let data = load_body_bytes(ref_)?;
    match String::from_utf8(data) {
        Ok(text) => Ok(text),
        Err(_) => Ok(String::new()),
    }
}
