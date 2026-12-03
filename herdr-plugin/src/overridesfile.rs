//! Port of overridesfile.go: the overrides popups' Export and Import, through the macOS file
//! dialogs and jacad's overrides.export and overrides.import.

#![allow(clippy::type_complexity)]

use std::collections::HashMap;
use std::process::Command;
use std::sync::Arc;

use crate::*;

/// OVERRIDES_FORMAT is the "format" of a file made by the app's Export… (OverrideBundle).
pub const OVERRIDES_FORMAT: &str = "jaca.overrides";

// The macOS dialogs that pick the files. Seams, so the tests answer them.

/// CHOOSE_EXPORT_PATH is the save dialog: the suggested file name → the chosen path, empty when
/// the user cancels. It runs off the loop.
pub static CHOOSE_EXPORT_PATH: Seam<dyn Fn(&str) -> Res<String> + Send + Sync> =
    Seam::new(|| Arc::new(choose_save_path));

/// CHOOSE_IMPORT_PATH is the open dialog: the chosen path, empty when the user cancels. It runs
/// off the loop.
pub static CHOOSE_IMPORT_PATH: Seam<dyn Fn() -> Res<String> + Send + Sync> =
    Seam::new(|| Arc::new(choose_open_path));

/// choose_export_path calls the current CHOOSE_EXPORT_PATH.
pub fn choose_export_path(name: &str) -> Res<String> {
    (CHOOSE_EXPORT_PATH.get())(name)
}

/// choose_import_path calls the current CHOOSE_IMPORT_PATH.
pub fn choose_import_path() -> Res<String> {
    (CHOOSE_IMPORT_PATH.get())()
}

/// choose_open_path shows the macOS open dialog for a JSON file, starting in Downloads, and
/// returns the chosen path: empty when the user cancels.
pub fn choose_open_path() -> Res<String> {
    use std::os::unix::ffi::OsStrExt;
    choose_open_path_in(std::env::var_os("PATH").unwrap_or_default().as_bytes())
}

/// choose_open_path_in is choose_open_path with osascript looked up in the PATH value path, as
/// exec.Command does: a failed lookup or start returns Go's exec error text.
pub fn choose_open_path_in(path: &[u8]) -> Res<String> {
    let bin = look_path_in(path, "osascript")?;
    let mut cmd = Command::new(&bin);
    cmd.args([
        "-e",
        "tell current application to activate",
        "-e",
        r#"set f to choose file of type {"public.json"} default location (path to downloads folder)"#,
        "-e",
        "return POSIX path of f",
    ]);
    // CombinedOutput: what the dialog printed and what it complained about, in the order written.
    let (status, combined) = crate::rpc::combined_output(&mut cmd)
        .map_err(|e| format!("fork/exec {}: {}", bin.display(), crate::rpc::go_errno_text(&e)))?;
    let text = String::from_utf8_lossy(&combined).trim().to_string();
    if status.success() {
        return Ok(text);
    }
    if text.contains("-128") {
        // userCanceledErr
        return Ok(String::new());
    }
    if !text.is_empty() {
        return Err(text.into());
    }
    Err(exit_status_text(&status).into())
}

/// overrides_export_name is the file name Export suggests (OverrideBundle.suggestedFilename).
pub fn overrides_export_name(g: Option<&OverrideGroup>) -> String {
    let Some(g) = g else { return "Jaca overrides.json".to_string() };
    let name = g.name.trim().replace(['/', ':'], "-");
    if name.is_empty() {
        return "Jaca overrides.json".to_string();
    }
    name + ".json"
}

/// ERR_NOT_OVERRIDES is why a file can't be imported, as the app's alert says it. Go compared the
/// error value; here the error's text is this string (`err.to_string() == ERR_NOT_OVERRIDES`).
pub const ERR_NOT_OVERRIDES: &str = "Couldn't import overrides: The file isn't a Jaca overrides export.";

/// check_overrides_file is Ok for a file made by Export, ERR_NOT_OVERRIDES for any other content.
pub fn check_overrides_file(data: &[u8]) -> Res<()> {
    // The exact key: encoding/json would also take "FORMAT", which jacad refuses.
    // The values stay raw, as Go's map[string]json.RawMessage: a deeply nested value doesn't hit
    // serde_json's recursion limit of 128.
    let head = unmarshal_bytes::<HashMap<String, Box<serde_json::value::RawValue>>>(data);
    let format = match &head {
        Ok(head) => head.get("format").and_then(|f| unmarshal::<String>(f.get()).ok()),
        Err(_) => None,
    };
    if format.as_deref() != Some(OVERRIDES_FORMAT) {
        return Err(ERR_NOT_OVERRIDES.into());
    }
    Ok(())
}

// json_indent is json.Indent(dst, raw, prefix, indent) as text: the same tokens, keys in the
// order they came, numbers as written, laid out one value per line.
fn json_indent(raw: &str, prefix: &str, indent: &str) -> Res<String> {
    // json.Indent refuses what isn't one valid JSON value.
    serde_json::from_str::<Ignore>(raw)?;
    const SPACE: &[char] = &[' ', '\t', '\r', '\n'];
    // Leading space is dropped; trailing space is copied as it is.
    let body = raw.trim_start_matches(SPACE);
    let end = body.trim_end_matches(SPACE).len();
    let (value, trailing) = body.split_at(end);
    let mut out = String::with_capacity(value.len() * 2);
    let mut depth = 0usize;
    let mut need_indent = false;
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.push_str(prefix);
        for _ in 0..depth {
            out.push_str(indent);
        }
    };
    let mut chars = value.chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, ' ' | '\t' | '\r' | '\n') {
            continue;
        }
        if need_indent && c != ']' && c != '}' {
            need_indent = false;
            depth += 1;
            newline(&mut out, depth);
        }
        match c {
            '"' => {
                out.push(c);
                while let Some(s) = chars.next() {
                    out.push(s);
                    if s == '\\' {
                        if let Some(e) = chars.next() {
                            out.push(e);
                        }
                    } else if s == '"' {
                        break;
                    }
                }
            }
            '{' | '[' => {
                // Delay the indent so an empty object or array stays "{}" or "[]".
                out.push(c);
                need_indent = true;
            }
            ',' => {
                out.push(c);
                newline(&mut out, depth);
            }
            ':' => {
                out.push(c);
                out.push(' ');
            }
            '}' | ']' => {
                if need_indent {
                    // the "{}" or "[]" case
                    need_indent = false;
                } else {
                    depth = depth.saturating_sub(1);
                    newline(&mut out, depth);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out.push_str(trailing);
    Ok(out)
}

/// import_params is overrides.import's params as json.Marshal writes Go's map: the file's bytes
/// compacted and otherwise unchanged (json.RawMessage), then "parent" only when there is one.
pub fn import_params(data: &[u8], parent: &str) -> Res<Vec<u8>> {
    let mut out = br#"{"bundle":"#.to_vec();
    out.extend(crate::rpc::json_compact_bytes(data));
    if !parent.is_empty() {
        out.extend_from_slice(br#","parent":"#);
        out.extend(serde_json::to_vec(parent)?);
    }
    out.push(b'}');
    Ok(out)
}

/// write_export is os.WriteFile(path, data, 0o644).
pub fn write_export(path: &str, data: &[u8]) -> Res<()> {
    crate::logcopy::go_write_file(path, data, 0o644)
}

/// read_import is os.ReadFile(path): its errors read "open <path>: <errno>" or
/// "read <path>: <errno>", as Go's PathError does.
pub fn read_import(path: &str) -> Res<Vec<u8>> {
    use std::io::Read;
    let errno = crate::rpc::go_errno_text;
    let mut f = std::fs::File::open(path).map_err(|e| format!("open {path}: {}", errno(&e)))?;
    let mut data = Vec::new();
    f.read_to_end(&mut data).map_err(|e| format!("read {path}: {}", errno(&e)))?;
    Ok(data)
}

impl NetViewer {
    /// export_overrides saves the library, or one group with the groups inside it, where the macOS
    /// save dialog says. The path shows in the popup and under the toolbar, as an exported HAR's
    /// does.
    pub fn export_overrides(&mut self, g: Option<&OverrideGroup>) {
        let mut params = serde_json::Map::new();
        if let Some(g) = g {
            params.insert("group".to_string(), serde_json::Value::from(g.id.clone()));
        }
        let name = overrides_export_name(g);
        let choose = CHOOSE_EXPORT_PATH.get();
        self.err = String::new();
        self.saved = String::new();
        self.ovui.file_note = String::new();
        self.ovui.file_error = false;
        let c = self.p.client();
        let me = self.me.clone();
        self.p.go(
            move || -> Result<String, String> {
                let work = || -> Res<String> {
                    let raw = c.call::<Option<Box<serde_json::value::RawValue>>>(
                        "overrides.export",
                        serde_json::Value::Object(params),
                    )?;
                    let raw = raw.map_or_else(|| "null".to_string(), |r| r.get().to_string());
                    let pretty = json_indent(&raw, "", "  ")?;
                    let path = choose(&name)?;
                    if !path.is_empty() {
                        write_export(&path, (pretty + "\n").as_bytes())?;
                    }
                    Ok(path)
                };
                work().map_err(|e| e.to_string())
            },
            move |r| {
                with_mut(&me, |v| match r {
                    Err(err) => {
                        v.err = err.clone();
                        v.ovui.file_note = err;
                        v.ovui.file_error = true;
                    }
                    Ok(path) => {
                        v.saved = path.clone(); // empty when the dialog was cancelled
                        v.ovui.file_note = path;
                    }
                });
            },
        );
    }

    /// import_overrides adds the groups and rules of a file picked in the macOS open dialog, as
    /// copies, in the group parent ("" for the top level). The daemon's activity line says what
    /// it added.
    pub fn import_overrides(&mut self, parent: &str) {
        let choose = CHOOSE_IMPORT_PATH.get();
        self.err = String::new();
        self.saved = String::new();
        self.ovui.file_note = String::new();
        self.ovui.file_error = false;
        let c = self.p.client();
        let me = self.me.clone();
        let parent = parent.to_string();
        self.p.go(
            move || -> Option<String> {
                let work = || -> Res<()> {
                    let path = choose()?;
                    if !path.is_empty() {
                        let data = read_import(&path)?;
                        check_overrides_file(&data)?;
                        // The file's bytes go as they are (json.RawMessage), keys in their order.
                        let params = import_params(&data, &parent)?;
                        c.call_json_bytes::<Ignore>("overrides.import", params)?;
                    }
                    Ok(())
                };
                work().err().map(|e| e.to_string())
            },
            move |err| {
                if let Some(err) = err {
                    with_mut(&me, |v| {
                        v.err = err.clone();
                        v.ovui.file_note = err;
                        v.ovui.file_error = true;
                    });
                }
            },
        );
    }
}
