//! Port of logcopy.go: the copy format the app and the pane share, and a log line as it reads in
//! that format.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use crate::*;

/// LogCopyFormat mirrors LogCopyFormat (Sources/Core/Logs/LogCopyFormat.swift): how a copied log
/// line reads. The app keeps the chosen one in ~/.jaca/log-copy-format.json and the pane reads
/// and writes the same file, so both copy the same way.
///
/// Default is Go's zero value (both strings empty), not DEFAULT_COPY_FORMAT.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LogCopyFormat {
    #[serde(rename = "template")]
    pub template: String,
    #[serde(rename = "dateFormat")]
    pub date_format: String,
}

pub static DEFAULT_COPY_FORMAT: LazyLock<LogCopyFormat> = LazyLock::new(|| LogCopyFormat {
    template: "{date} {level} {tag}  {message}".to_string(),
    date_format: "HH:mm:ss.SSS".to_string(),
});

/// CopyPreset is one entry of COPY_PRESETS (an anonymous struct in Go).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CopyPreset {
    pub name: String,
    pub format: LogCopyFormat,
}

/// COPY_PRESETS are LogCopyPresets.all, names included.
pub static COPY_PRESETS: LazyLock<Vec<CopyPreset>> = LazyLock::new(|| {
    let preset = |name: &str, template: &str, date_format: &str| CopyPreset {
        name: name.to_string(),
        format: LogCopyFormat { template: template.to_string(), date_format: date_format.to_string() },
    };
    vec![
        preset("Time · level · tag · message", "{date} {level} {tag}  {message}", "HH:mm:ss.SSS"),
        preset("Message only", "{message}", ""),
        preset("[level] message", "[{level}] {message}", ""),
        preset("Minutes:seconds · message", "{date}  {message}", "mm:ss"),
        preset("Full date · tag · message", "{date} {tag}  {message}", "yyyy-MM-dd HH:mm:ss"),
        preset("[level] time · tag · message", "[{level}] {date} {tag}  {message}", "HH:mm:ss"),
    ]
});

/// LEVEL_NAME matches LogLevel.name.
pub const LEVEL_NAME: &[&str] = &["Verbose", "Debug", "Info", "Warn", "Error", "Fatal"];

pub fn copy_format_path() -> String {
    // filepath.Join cleans the path. A $HOME that is not UTF-8 goes through to_string_lossy.
    let home = home_dir();
    let joined = join_clean_bytes(&[home.as_os_str().as_encoded_bytes(), b".jaca", b"log-copy-format.json"]);
    os_path(joined).to_string_lossy().into_owned()
}

/// SavedCopyFormat is the file's keys as decoded over the default: a key that is missing (or
/// null) keeps the default's value, as json.Unmarshal into a filled value does.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct SavedCopyFormat {
    #[serde(rename = "template", deserialize_with = "keep_on_null")]
    template: Option<String>,
    #[serde(rename = "dateFormat", deserialize_with = "keep_on_null")]
    date_format: Option<String>,
}

/// keep_on_null reads every occurrence of a string key in order, as json.Unmarshal does: a null
/// leaves what an earlier occurrence set, so the last string wins (None when there is none). A
/// value that is not a string fails the decode, as Go's error does.
fn keep_on_null<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let mut value = None;
    for raw in crate::projectswire::KeyOccurrences::deserialize(d)?.0 {
        if raw.get().trim_start() == "null" {
            continue;
        }
        value = Some(unmarshal::<String>(raw.get()).map_err(serde::de::Error::custom)?);
    }
    Ok(value)
}

/// load_copy_format reads the saved format. A missing or unreadable file, or a missing key, gives
/// the default, as in the app.
pub fn load_copy_format(path: &str) -> LogCopyFormat {
    let mut format = DEFAULT_COPY_FORMAT.clone();
    let Ok(data) = std::fs::read(path) else { return DEFAULT_COPY_FORMAT.clone() };
    let Ok(saved) = unmarshal_bytes::<SavedCopyFormat>(&data) else { return DEFAULT_COPY_FORMAT.clone() };
    if let Some(template) = saved.template {
        format.template = template;
    }
    if let Some(date_format) = saved.date_format {
        format.date_format = date_format;
    }
    format
}

/// save_copy_format replaces the saved format in one step, so the app never reads half a file.
/// Like Go's saveCopyFormat, it leaves the .tmp file in place when the rename fails.
pub fn save_copy_format(path: &str, format: &LogCopyFormat) -> Res<()> {
    let data = marshal(format)?;
    let dir = std::path::Path::new(path).parent().map(|d| d.to_path_buf()).unwrap_or_default();
    if !dir.as_os_str().is_empty() {
        crate::overrideseed::go_mkdir_all(&dir, 0o700)
            .map_err(|(p, e)| format!("mkdir {}: {}", p.display(), crate::rpc::go_errno_text(&e)))?;
    }
    let tmp = format!("{path}.tmp");
    go_write_file(&tmp, data.as_bytes(), 0o644)?;
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("rename {tmp} {path}: {}", crate::rpc::go_errno_text(&e)))?;
    Ok(())
}

/// go_write_file is Go's os.WriteFile: its errors read "open <path>: <errno>" or
/// "write <path>: <errno>", as Go's PathError does.
pub(crate) fn go_write_file(path: &str, data: &[u8], mode: u32) -> Res<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)
        .map_err(|e| format!("open {path}: {}", crate::rpc::go_errno_text(&e)))?;
    f.write_all(data).map_err(|e| format!("write {path}: {}", crate::rpc::go_errno_text(&e)))?;
    Ok(())
}

impl LogCopyFormat {
    /// render is one line in this format, with LogLine.copyFields' tokens.
    pub fn render(&self, l: &LogLine) -> String {
        let (mut level, mut short) = ("", "");
        if l.level >= 0
            && let (Some(name), Some(s)) =
                (LEVEL_NAME.get(l.level as usize), LEVEL_SHORT.get(l.level as usize))
        {
            (level, short) = (name, s);
        }
        let mut pid = String::new();
        if l.pid > 0 {
            pid = l.pid.to_string();
        }
        let values = token_values(&[
            ("date", format_swift_date(&go_time::unix(0, (l.time * 1e9) as i64), &self.date_format)),
            ("level", level.to_string()),
            ("levelShort", short.to_string()),
            ("tag", l.tag.clone()),
            ("message", l.message.clone()),
            ("pid", pid),
            ("process", l.process.clone()),
        ]);
        substitute_tokens(&self.template, &values)
    }

    /// render_sample is the format applied to LogCopyPresets.sample, the row the app's sheet uses
    /// to show what a format produces.
    pub fn render_sample(&self) -> String {
        let at = go_time::date(2024, 3, 15, 14, 23, 45, 678_000_000, go_time::Loc::Local);
        let values = token_values(&[
            ("date", format_swift_date(&at, &self.date_format)),
            ("level", "ERROR".to_string()),
            ("levelShort", "E".to_string()),
            ("tag", "AuthService".to_string()),
            ("message", "Login failed for user 42".to_string()),
            ("pid", "1234".to_string()),
            ("logId", "stdout".to_string()),
            ("trace", "a1b2c3".to_string()),
        ]);
        substitute_tokens(&self.template, &values)
    }
}

/// token_values is a map literal of token values.
fn token_values(pairs: &[(&str, String)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

/// COPY_TOKENS are LogCopyFormat.knownTokens, the ones the app's Copy format sheet lists.
pub const COPY_TOKENS: &[&str] = &["date", "level", "levelShort", "tag", "message", "pid", "logId", "trace"];

/// render_lines is the clipboard text for lines: each in the saved format, or as LogClipboard's
/// "messages only" form, a level prefix and the message.
pub fn render_lines(lines: &[LogLine], format: &LogCopyFormat, messages_only: bool) -> String {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    for l in lines {
        if !messages_only {
            out.push(format.render(l));
            continue;
        }
        let mut short = "?";
        if l.level >= 0
            && let Some(s) = LEVEL_SHORT.get(l.level as usize)
        {
            short = s;
        }
        out.push(format!("[{short}] {}", l.message));
    }
    out.join("\n")
}

/// substitute_tokens is LogCopyFormat.substitute: it fills {token}s, leaves unknown ones literal,
/// and when a known token is empty drops one space next to it, so "[{level}] {tag} {message}"
/// with no tag is "[E] message".
pub fn substitute_tokens(template: &str, values: &HashMap<String, String>) -> String {
    let chars: Vec<char> = template.chars().collect();
    let mut out: Vec<char> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let mut end: Option<usize> = None;
        if chars[i] == '{' {
            for (j, &c) in chars.iter().enumerate().skip(i + 1) {
                if c == '}' {
                    end = Some(j);
                    break;
                }
            }
        }
        let mut value: Option<&String> = None;
        if let Some(end) = end {
            let name: String = chars[i + 1..end].iter().collect();
            value = values.get(&name);
        }
        let (Some(end), Some(value)) = (end, value) else {
            out.push(chars[i]);
            i += 1;
            continue;
        };
        if !value.is_empty() {
            out.extend(value.chars());
        } else if out.last() == Some(&' ') {
            out.pop();
        } else if chars.get(end + 1) == Some(&' ') {
            i = end + 2;
            continue;
        }
        i = end + 1;
    }
    out.into_iter().collect()
}

/// pad_go appends v as Go's fmt "%0*d" with width n: zero-padded after the sign, and
/// "%!(BADWIDTH)" before v when n is above Go's limit of 1e6.
fn pad_go(b: &mut String, v: i64, n: usize) {
    if n > 1_000_000 {
        b.push_str("%!(BADWIDTH)");
        b.push_str(&v.to_string());
        return;
    }
    let digits = v.unsigned_abs().to_string();
    let sign = if v < 0 { "-" } else { "" };
    b.push_str(sign);
    b.push_str(&"0".repeat(n.saturating_sub(sign.len() + digits.len())));
    b.push_str(&digits);
}

/// format_swift_date formats t with a DateFormatter pattern, for the fields a log timestamp uses:
/// y M d H h m s S a and quoted text. Other pattern letters are written as they are.
pub fn format_swift_date(t: &GoTime, pattern: &str) -> String {
    use chrono::{Datelike, Timelike};

    let mut b = String::new();
    let rs: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < rs.len() {
        if rs[i] == '\'' {
            // quoted literal; '' is a quote
            let mut j = i + 1;
            while j < rs.len() && rs[j] != '\'' {
                j += 1;
            }
            if j == i + 1 {
                b.push('\'');
            } else {
                b.extend(&rs[i + 1..j]);
            }
            i = (j + 1).min(rs.len());
            continue;
        }
        let mut n = 1;
        while i + n < rs.len() && rs[i + n] == rs[i] {
            n += 1;
        }
        let pad = |b: &mut String, v: i64| pad_go(b, v, n);
        let hour = i64::from(t.hour());
        match rs[i] {
            'y' => {
                if n == 2 {
                    pad(&mut b, i64::from(t.year()) % 100);
                } else {
                    pad(&mut b, i64::from(t.year()));
                }
            }
            'M' => {
                if n >= 4 {
                    b.push_str(&go_time::format(t, "January"));
                } else if n == 3 {
                    b.extend(go_time::format(t, "January").chars().take(3));
                } else {
                    pad(&mut b, i64::from(t.month()));
                }
            }
            'd' => pad(&mut b, i64::from(t.day())),
            'H' => pad(&mut b, hour),
            'h' => pad(&mut b, (hour + 11) % 12 + 1),
            'm' => pad(&mut b, i64::from(t.minute())),
            's' => pad(&mut b, i64::from(t.second())),
            'S' => {
                // the first n digits of the fraction
                let frac = format!("{:09}", t.nanosecond() % 1_000_000_000);
                b.push_str(frac.get(..n.min(9)).unwrap_or(""));
            }
            'a' => {
                if hour < 12 {
                    b.push_str("AM");
                } else {
                    b.push_str("PM");
                }
            }
            _ => b.extend(&rs[i..i + n]),
        }
        i += n;
    }
    b
}
