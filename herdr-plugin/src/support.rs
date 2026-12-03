//! Helpers the port needs where Go's standard library had them: errors, Go-compatible JSON,
//! process-wide seams that tests replace, and Go's duration text.

use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

/// AnyError is Go's `error`: any error, with its text from Display.
pub type AnyError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Res is a result whose error is an AnyError.
pub type Res<T> = Result<T, AnyError>;

/// Ignore is the result type of a call whose result is not read (Go's `out` of nil).
pub type Ignore = serde::de::IgnoredAny;

/// GoTime is Go's time.Time: an instant with the offset it is shown in. time.Now() is
/// go_now(); the zero time is go_zero_time() (test it with is_zero_time).
pub type GoTime = chrono::DateTime<chrono::FixedOffset>;

/// go_now is time.Now()'s wall clock: the current time in Go's local zone. Use it for times that
/// are shown or sent; timers use go_now_mono.
pub fn go_now() -> GoTime {
    crate::go_time::local(&chrono::Utc::now().fixed_offset())
}

/// go_now_mono is time.Now() for timing input: the wall time at the first call plus the time a
/// monotonic clock counted since. Go compares two time.Now() values by their monotonic reading,
/// so a wall-clock step (an NTP correction, a manual change) doesn't arm, expire or repeat
/// anything; comparing these values gives the same. As Go's clock, it stops while the machine
/// sleeps, so the value falls behind the wall clock after a sleep: compare it only with another
/// go_now_mono value, never with go_now() or a date from jacad, and never show it.
pub fn go_now_mono() -> GoTime {
    static ANCHOR: std::sync::LazyLock<Option<(Duration, chrono::DateTime<chrono::Utc>)>> =
        std::sync::LazyLock::new(|| monotonic_clock().map(|mono| (mono, chrono::Utc::now())));
    let (Some((start, wall)), Some(mono)) = (*ANCHOR, monotonic_clock()) else {
        return go_now(); // no monotonic clock: the wall clock is all there is
    };
    let elapsed = chrono::TimeDelta::from_std(mono.saturating_sub(start)).unwrap_or(chrono::TimeDelta::MAX);
    crate::go_time::local(&(wall + elapsed).fixed_offset())
}

/// monotonic_clock is the time on the clock Go's runtime reads for its monotonic time (nanotime):
/// it only moves forward and stops while the machine sleeps. On macOS that is CLOCK_UPTIME_RAW
/// (mach_absolute_time), on Linux CLOCK_MONOTONIC. None if it can't be read.
fn monotonic_clock() -> Option<Duration> {
    #[repr(C)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }
    unsafe extern "C" {
        fn clock_gettime(clock: i32, tp: *mut Timespec) -> i32;
    }
    #[cfg(target_os = "macos")]
    const CLOCK: i32 = 8; // CLOCK_UPTIME_RAW
    #[cfg(not(target_os = "macos"))]
    const CLOCK: i32 = 1; // CLOCK_MONOTONIC
    let mut ts = Timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: ts is a valid timespec for the length of the call.
    if unsafe { clock_gettime(CLOCK, &mut ts) } != 0 {
        return None;
    }
    Some(Duration::new(u64::try_from(ts.tv_sec).ok()?, u32::try_from(ts.tv_nsec).ok()?))
}

/// go_zero_time is Go's zero time.Time (January 1, year 1, 00:00:00 UTC).
pub fn go_zero_time() -> GoTime {
    use chrono::TimeZone;
    chrono::FixedOffset::east_opt(0)
        .and_then(|utc| utc.with_ymd_and_hms(1, 1, 1, 0, 0, 0).single())
        .unwrap_or_else(|| chrono::DateTime::<chrono::Utc>::MIN_UTC.fixed_offset())
}

/// is_zero_time is t.IsZero().
pub fn is_zero_time(t: &GoTime) -> bool {
    *t == go_zero_time()
}

/// add_duration is t.Add(d) for a non-negative d.
pub fn add_duration(t: GoTime, d: std::time::Duration) -> GoTime {
    t + chrono::TimeDelta::from_std(d).unwrap_or(chrono::TimeDelta::MAX)
}

/// sub_time is a.Sub(b): negative when a is before b.
pub fn sub_time(a: &GoTime, b: &GoTime) -> chrono::TimeDelta {
    a.signed_duration_since(*b)
}

/// to_std_duration is a TimeDelta as a Duration, zero when negative.
pub fn to_std_duration(d: chrono::TimeDelta) -> std::time::Duration {
    d.to_std().unwrap_or_default()
}

/// key_pairs turns a literal table of keys and what they do into the `[String; 2]` rows the
/// keys popups take (Go's `[][2]string`).
pub fn key_pairs(pairs: &[[&str; 2]]) -> Vec<[String; 2]> {
    pairs.iter().map(|[k, v]| [k.to_string(), v.to_string()]).collect()
}

/// lock locks a mutex. A mutex a panicking thread left poisoned is still used: the data is
/// plain state, and the pane must carry on.
pub fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// unmarshal decodes JSON text into a fresh T the way json.Unmarshal does into a zero value. An
/// unpaired surrogate escape reads as U+FFFD, as in Go.
pub fn unmarshal<T: DeserializeOwned + Default>(data: &str) -> Res<T> {
    crate::go_json::from_str(&crate::netwire::go_surrogate_escapes(data))
}

/// unmarshal_bytes is unmarshal for bytes. As in Go, a byte that is not valid UTF-8 reads as
/// U+FFFD (one per byte); outside a string it is still a syntax error.
pub fn unmarshal_bytes<T: DeserializeOwned + Default>(data: &[u8]) -> Res<T> {
    unmarshal(&go_utf8_lossy(data))
}

/// go_utf8_lossy is data as text with each byte that does not start a valid UTF-8 sequence
/// replaced by U+FFFD, the way Go's utf8.DecodeRune steps over invalid input one byte at a time.
pub fn go_utf8_lossy(data: &[u8]) -> std::borrow::Cow<'_, str> {
    let Err(first) = std::str::from_utf8(data) else {
        return std::borrow::Cow::Borrowed(std::str::from_utf8(data).unwrap_or_default());
    };
    let mut out = String::with_capacity(data.len() + 8);
    let mut rest = data;
    let mut err = Some(first);
    while let Some(e) = err {
        let (valid, after) = rest.split_at(e.valid_up_to());
        out.push_str(std::str::from_utf8(valid).unwrap_or_default());
        let bad = e.error_len().unwrap_or(after.len());
        out.extend(std::iter::repeat_n('\u{FFFD}', bad));
        rest = after.get(bad..).unwrap_or(&[]);
        err = std::str::from_utf8(rest).err();
    }
    out.push_str(std::str::from_utf8(rest).unwrap_or_default());
    std::borrow::Cow::Owned(out)
}

/// go_look_path is exec.LookPath, which exec.Command runs for a name with no slash: the first
/// executable file named `name` in a $PATH directory (an empty entry is the current directory).
/// The error is Go's exec.Error text: not found, or found only through a relative directory.
pub fn go_look_path(name: &str) -> Result<std::path::PathBuf, String> {
    use std::os::unix::ffi::OsStrExt;
    // os.Getenv keeps the bytes as they are: a directory name need not be UTF-8.
    look_path_in(std::env::var_os("PATH").unwrap_or_default().as_bytes(), name)
}

/// look_path_in is go_look_path over the PATH value path.
pub(crate) fn look_path_in(path: &[u8], name: &str) -> Result<std::path::PathBuf, String> {
    use std::os::unix::ffi::OsStrExt;
    // filepath.SplitList gives no directories for an empty PATH.
    let dirs: Vec<&[u8]> = if path.is_empty() { Vec::new() } else { path.split(|&b| b == b':').collect() };
    for dir in dirs {
        let dir: &[u8] = if dir.is_empty() { b"." } else { dir };
        let candidate = std::path::Path::new(std::ffi::OsStr::from_bytes(dir)).join(name);
        if is_executable_file(&candidate) {
            if !candidate.is_absolute() {
                return Err(format!(
                    "exec: {}: cannot run executable found relative to current directory",
                    go_quote(name)
                ));
            }
            return Ok(candidate);
        }
    }
    Err(format!("exec: {}: executable file not found in $PATH", go_quote(name)))
}

/// go_glob is filepath.Glob with its error dropped: the names matching pattern, in Go's order.
/// A malformed pattern gives nothing, or what was found before the bad part was reached.
pub fn go_glob(pattern: &[u8]) -> Vec<Vec<u8>> {
    glob_with_limit(pattern, 0).0
}

/// glob_with_limit is Go's globWithLimit; the flag is set for ErrBadPattern.
fn glob_with_limit(pattern: &[u8], depth: usize) -> (Vec<Vec<u8>>, bool) {
    use std::os::unix::ffi::OsStrExt;
    if depth == 10000 || go_match(pattern, b"").is_err() {
        return (Vec::new(), true);
    }
    if !glob_has_meta(pattern) {
        if std::fs::symlink_metadata(std::ffi::OsStr::from_bytes(pattern)).is_err() {
            return (Vec::new(), false);
        }
        return (vec![pattern.to_vec()], false);
    }
    let split = pattern.iter().rposition(|&b| b == b'/').map_or(0, |i| i + 1);
    let (dir, file) = pattern.split_at(split);
    let dir: &[u8] = match dir {
        b"" => b".",
        b"/" => b"/",
        d => d.get(..d.len() - 1).unwrap_or_default(),
    };
    if !glob_has_meta(dir) {
        return glob_dir(dir, file, Vec::new());
    }
    if dir == pattern {
        return (Vec::new(), true);
    }
    let (dirs, bad) = glob_with_limit(dir, depth + 1);
    if bad {
        return (Vec::new(), true);
    }
    let mut matches = Vec::new();
    for d in dirs {
        let bad;
        (matches, bad) = glob_dir(&d, file, matches);
        if bad {
            return (matches, true);
        }
    }
    (matches, false)
}

/// glob_has_meta is Go's hasMeta on Unix.
fn glob_has_meta(path: &[u8]) -> bool {
    path.iter().any(|b| b"*?[\\".contains(b))
}

/// glob_dir is Go's glob: the names in dir matching pattern, sorted, appended to m. A directory
/// that can't be read adds nothing.
fn glob_dir(dir: &[u8], pattern: &[u8], mut m: Vec<Vec<u8>>) -> (Vec<Vec<u8>>, bool) {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let path = std::path::Path::new(std::ffi::OsStr::from_bytes(dir));
    if !std::fs::metadata(path).is_ok_and(|st| st.is_dir()) {
        return (m, false);
    }
    let Ok(entries) = std::fs::read_dir(path) else { return (m, false) };
    let mut names: Vec<Vec<u8>> = entries.flatten().map(|e| e.file_name().into_vec()).collect();
    names.sort();
    for n in names {
        match go_match(pattern, &n) {
            Err(()) => return (m, true),
            Ok(true) => {
                // filepath.Join(dir, n): dir is already clean and n has no slash.
                let mut joined = match dir {
                    b"." => Vec::new(),
                    b"/" => b"/".to_vec(),
                    d => [d, b"/"].concat(),
                };
                joined.extend_from_slice(&n);
                m.push(joined);
            }
            Ok(false) => {}
        }
    }
    (m, false)
}

/// go_match is filepath.Match on Unix; Err is ErrBadPattern.
fn go_match(mut pattern: &[u8], mut name: &[u8]) -> Result<bool, ()> {
    'pattern: while !pattern.is_empty() {
        let (star, chunk, rest) = glob_scan_chunk(pattern);
        pattern = rest;
        if star && chunk.is_empty() {
            // A trailing * matches the rest of the name unless it has a /.
            return Ok(!name.contains(&b'/'));
        }
        match glob_match_chunk(chunk, name)? {
            Some(t) if t.is_empty() || !pattern.is_empty() => {
                name = t;
                continue;
            }
            _ => {}
        }
        if star {
            let mut i = 0;
            while name.get(i).is_some_and(|&b| b != b'/') {
                // The last chunk must use up the name.
                if let Some(t) = glob_match_chunk(chunk, name.get(i + 1..).unwrap_or_default())?
                    && (!pattern.is_empty() || t.is_empty())
                {
                    name = t;
                    continue 'pattern;
                }
                i += 1;
            }
        }
        return Ok(false);
    }
    Ok(name.is_empty())
}

/// glob_scan_chunk is Go's scanChunk: the leading stars, the chunk up to the next star outside a
/// class, and the rest.
fn glob_scan_chunk(mut pattern: &[u8]) -> (bool, &[u8], &[u8]) {
    let mut star = false;
    while let Some(rest) = pattern.strip_prefix(b"*") {
        pattern = rest;
        star = true;
    }
    let mut in_range = false;
    let mut i = 0;
    while let Some(&b) = pattern.get(i) {
        match b {
            b'\\' if i + 1 < pattern.len() => i += 1,
            b'[' => in_range = true,
            b']' => in_range = false,
            b'*' if !in_range => {
                return (star, pattern.get(..i).unwrap_or_default(), pattern.get(i..).unwrap_or_default());
            }
            _ => {}
        }
        i += 1;
    }
    (star, pattern, b"")
}

/// glob_decode_rune is utf8.DecodeRune: (U+FFFD, 1) for a byte that starts no valid sequence,
/// (U+FFFD, 0) for nothing.
fn glob_decode_rune(s: &[u8]) -> (u32, usize) {
    let n = match s.first() {
        None => return (0xFFFD, 0),
        Some(0x00..=0x7F) => 1,
        Some(0xC2..=0xDF) => 2,
        Some(0xE0..=0xEF) => 3,
        Some(0xF0..=0xF4) => 4,
        Some(_) => return (0xFFFD, 1),
    };
    match s.get(..n).and_then(|b| std::str::from_utf8(b).ok()).and_then(|t| t.chars().next()) {
        Some(c) => (c as u32, n),
        None => (0xFFFD, 1),
    }
}

/// glob_match_chunk is Go's matchChunk: what is left of s after chunk matched its start, None
/// when it doesn't match. A malformed chunk is an error even after the match failed.
fn glob_match_chunk<'a>(mut chunk: &[u8], mut s: &'a [u8]) -> Result<Option<&'a [u8]>, ()> {
    let mut failed = false;
    while let Some(&c) = chunk.first() {
        failed = failed || s.is_empty();
        match c {
            b'[' => {
                let mut r = 0;
                if !failed {
                    let n;
                    (r, n) = glob_decode_rune(s);
                    s = s.get(n..).unwrap_or_default();
                }
                chunk = chunk.get(1..).unwrap_or_default();
                let mut negated = false;
                if let Some(rest) = chunk.strip_prefix(b"^") {
                    negated = true;
                    chunk = rest;
                }
                let (mut matched, mut nrange) = (false, 0);
                loop {
                    if nrange > 0
                        && let Some(rest) = chunk.strip_prefix(b"]")
                    {
                        chunk = rest;
                        break;
                    }
                    let lo;
                    (lo, chunk) = glob_get_esc(chunk)?;
                    let mut hi = lo;
                    if let Some(rest) = chunk.strip_prefix(b"-") {
                        (hi, chunk) = glob_get_esc(rest)?;
                    }
                    matched = matched || (lo <= r && r <= hi);
                    nrange += 1;
                }
                failed = failed || matched == negated;
            }
            b'?' => {
                if !failed {
                    failed = s.first() == Some(&b'/');
                    let (_, n) = glob_decode_rune(s);
                    s = s.get(n..).unwrap_or_default();
                }
                chunk = chunk.get(1..).unwrap_or_default();
            }
            _ => {
                let mut lit = c;
                if c == b'\\' {
                    chunk = chunk.get(1..).unwrap_or_default();
                    lit = *chunk.first().ok_or(())?;
                }
                if !failed {
                    failed = s.first() != Some(&lit);
                    s = s.get(1..).unwrap_or_default();
                }
                chunk = chunk.get(1..).unwrap_or_default();
            }
        }
    }
    Ok(if failed { None } else { Some(s) })
}

/// glob_get_esc is Go's getEsc: one possibly escaped character of a class, and the rest.
fn glob_get_esc(chunk: &[u8]) -> Result<(u32, &[u8]), ()> {
    let mut chunk = match chunk.first() {
        None | Some(b'-') | Some(b']') => return Err(()),
        Some(_) => chunk,
    };
    if let Some(rest) = chunk.strip_prefix(b"\\") {
        if rest.is_empty() {
            return Err(());
        }
        chunk = rest;
    }
    let (r, n) = glob_decode_rune(chunk);
    let rest = chunk.get(n..).unwrap_or_default();
    if (r == 0xFFFD && n == 1) || rest.is_empty() {
        return Err(());
    }
    Ok((r, rest))
}

/// is_executable_file is Go's findExecutable: a file that is not a directory and that this
/// process may execute.
fn is_executable_file(path: &std::path::Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn access(path: *const std::ffi::c_char, mode: i32) -> i32;
    }
    const X_OK: i32 = 1;
    let Ok(st) = std::fs::metadata(path) else { return false };
    if st.is_dir() {
        return false;
    }
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: c_path is a valid NUL-terminated string for the length of the call.
    unsafe { access(c_path.as_ptr(), X_OK) == 0 }
}

/// marshal encodes a value as json.Marshal does: compact, map keys sorted, and <, >, &, U+2028
/// and U+2029 escaped.
pub fn marshal<T: Serialize + ?Sized>(value: &T) -> Res<String> {
    let text = serde_json::to_string(value)?;
    Ok(escape_html(&text))
}

/// marshal_no_escape is marshal without the HTML escaping, as an encoder with SetEscapeHTML(false)
/// writes it.
pub fn marshal_no_escape<T: Serialize + ?Sized>(value: &T) -> Res<String> {
    Ok(serde_json::to_string(value)?)
}

/// must_json is a value's JSON, "null" when it can't be encoded.
pub fn must_json<T: Serialize + ?Sized>(value: &T) -> String {
    marshal(value).unwrap_or_else(|_| "null".to_string())
}

/// escape_html applies json.Marshal's HTML escaping to JSON text. The characters it escapes can
/// only appear inside strings, so the whole text can be rewritten.
pub fn escape_html(json: &str) -> String {
    if !json.contains(['<', '>', '&', '\u{2028}', '\u{2029}']) {
        return json.to_string();
    }
    let mut out = String::with_capacity(json.len() + 16);
    for c in json.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

/// go_duration is time.Duration.String: "1.5s", "300ms", "2m0s", "1h0m0s", "0s".
pub fn go_duration(d: Duration) -> String {
    let nanos = d.as_nanos();
    if nanos == 0 {
        return "0s".to_string();
    }
    if nanos < 1_000_000_000 {
        // Below a second: the largest unit that keeps a leading digit, with a fraction.
        let (unit, scale) = if nanos < 1_000 {
            ("ns", 1u128)
        } else if nanos < 1_000_000 {
            ("µs", 1_000)
        } else {
            ("ms", 1_000_000)
        };
        return format!("{}{unit}", decimal(nanos, scale));
    }
    let total_secs = nanos / 1_000_000_000;
    let frac = nanos % 1_000_000_000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = decimal((total_secs % 60) * 1_000_000_000 + frac, 1_000_000_000);
    if hours > 0 {
        format!("{hours}h{mins}m{secs}s")
    } else if mins > 0 {
        format!("{mins}m{secs}s")
    } else {
        format!("{secs}s")
    }
}

/// decimal is n/scale written with the fraction's trailing zeros dropped.
fn decimal(n: u128, scale: u128) -> String {
    let whole = n / scale;
    let mut frac = n % scale;
    if frac == 0 {
        return whole.to_string();
    }
    let mut digits = scale.to_string().len() - 1;
    while frac.is_multiple_of(10) {
        frac /= 10;
        digits -= 1;
    }
    format!("{whole}.{frac:0digits$}")
}

/// Seam is a process-wide function that tests replace, like Go's package-level `var f = func…`.
/// `get` returns the current one; `set` replaces it until the guard it returns is dropped.
pub struct Seam<F: ?Sized + Send + Sync + 'static> {
    current: RwLock<Option<Arc<F>>>,
    default: fn() -> Arc<F>,
}

impl<F: ?Sized + Send + Sync + 'static> Seam<F> {
    pub const fn new(default: fn() -> Arc<F>) -> Self {
        Seam { current: RwLock::new(None), default }
    }

    pub fn get(&self) -> Arc<F> {
        let current = self.current.read().unwrap_or_else(|e| e.into_inner());
        match current.as_ref() {
            Some(f) => Arc::clone(f),
            None => (self.default)(),
        }
    }

    /// set replaces the function until the returned guard is dropped, which puts back the one
    /// that was there.
    #[must_use = "the seam is restored when the guard is dropped"]
    pub fn set(&'static self, f: Arc<F>) -> SeamGuard<F> {
        let mut current = self.current.write().unwrap_or_else(|e| e.into_inner());
        let previous = current.replace(f);
        SeamGuard { seam: self, previous }
    }
}

pub struct SeamGuard<F: ?Sized + Send + Sync + 'static> {
    seam: &'static Seam<F>,
    previous: Option<Arc<F>>,
}

impl<F: ?Sized + Send + Sync + 'static> Drop for SeamGuard<F> {
    fn drop(&mut self) {
        let mut current = self.seam.current.write().unwrap_or_else(|e| e.into_inner());
        *current = self.previous.take();
    }
}

/// go_quote is strconv.Quote, what `%q` prints for a string: double-quoted, with Go's escapes
/// for quotes, backslashes, control characters and runes that are not printable.
pub fn go_quote(s: &str) -> String {
    go_quote_bytes(s.as_bytes())
}

/// go_quote_bytes is strconv.Quote for a Go string that need not be UTF-8: a byte that does not
/// start a valid UTF-8 sequence is written as \xNN.
pub fn go_quote_bytes(s: &[u8]) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for chunk in s.utf8_chunks() {
        for c in chunk.valid().chars() {
            push_go_escaped_rune(&mut out, c, '"');
        }
        for &b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out.push('"');
    out
}

/// push_go_escaped_rune is strconv's appendEscapedRune for a quoted string (not ASCII-only, not
/// graphic-only).
fn push_go_escaped_rune(out: &mut String, c: char, quote: char) {
    const LOWER_HEX: &[u8; 16] = b"0123456789abcdef";
    if c == quote || c == '\\' {
        out.push('\\');
        out.push(c);
        return;
    }
    if go_is_print(c) {
        out.push(c);
        return;
    }
    let r = c as u32;
    let mut hex = |prefix: char, digits: u32| {
        out.push('\\');
        out.push(prefix);
        for i in (0..digits).rev() {
            out.push(char::from(LOWER_HEX[((r >> (4 * i)) & 0xF) as usize]));
        }
    };
    match c {
        '\x07' => out.push_str("\\a"),
        '\x08' => out.push_str("\\b"),
        '\x0C' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\x0B' => out.push_str("\\v"),
        _ if r < 0x20 || r == 0x7F => hex('x', 2),
        _ if r < 0x10000 => hex('u', 4),
        _ => hex('U', 8),
    }
}

/// go_is_print is unicode.IsPrint: letters, marks, numbers, punctuation, symbols and the ASCII
/// space.
pub fn go_is_print(c: char) -> bool {
    if c.is_ascii() {
        return (' '..='~').contains(&c);
    }
    let r = c as u32;
    GO_PRINT_RANGES
        .binary_search_by(|&(lo, hi)| {
            if hi < r {
                std::cmp::Ordering::Less
            } else if lo > r {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// GO_PRINT_RANGES are the non-ASCII code point ranges unicode.IsPrint accepts, printed by Go
/// 1.27 (Unicode 17.0.0) by walking every code point.
#[rustfmt::skip]
static GO_PRINT_RANGES: &[(u32, u32)] = &[
    // unicode.Version 17.0.0, 740 ranges
    (0xA1, 0xAC), (0xAE, 0x377), (0x37A, 0x37F), (0x384, 0x38A), (0x38C, 0x38C), (0x38E, 0x3A1),
    (0x3A3, 0x52F), (0x531, 0x556), (0x559, 0x58A), (0x58D, 0x58F), (0x591, 0x5C7), (0x5D0, 0x5EA),
    (0x5EF, 0x5F4), (0x606, 0x61B), (0x61D, 0x6DC), (0x6DE, 0x70D), (0x710, 0x74A), (0x74D, 0x7B1),
    (0x7C0, 0x7FA), (0x7FD, 0x82D), (0x830, 0x83E), (0x840, 0x85B), (0x85E, 0x85E), (0x860, 0x86A),
    (0x870, 0x88F), (0x897, 0x8E1), (0x8E3, 0x983), (0x985, 0x98C), (0x98F, 0x990), (0x993, 0x9A8),
    (0x9AA, 0x9B0), (0x9B2, 0x9B2), (0x9B6, 0x9B9), (0x9BC, 0x9C4), (0x9C7, 0x9C8), (0x9CB, 0x9CE),
    (0x9D7, 0x9D7), (0x9DC, 0x9DD), (0x9DF, 0x9E3), (0x9E6, 0x9FE), (0xA01, 0xA03), (0xA05, 0xA0A),
    (0xA0F, 0xA10), (0xA13, 0xA28), (0xA2A, 0xA30), (0xA32, 0xA33), (0xA35, 0xA36), (0xA38, 0xA39),
    (0xA3C, 0xA3C), (0xA3E, 0xA42), (0xA47, 0xA48), (0xA4B, 0xA4D), (0xA51, 0xA51), (0xA59, 0xA5C),
    (0xA5E, 0xA5E), (0xA66, 0xA76), (0xA81, 0xA83), (0xA85, 0xA8D), (0xA8F, 0xA91), (0xA93, 0xAA8),
    (0xAAA, 0xAB0), (0xAB2, 0xAB3), (0xAB5, 0xAB9), (0xABC, 0xAC5), (0xAC7, 0xAC9), (0xACB, 0xACD),
    (0xAD0, 0xAD0), (0xAE0, 0xAE3), (0xAE6, 0xAF1), (0xAF9, 0xAFF), (0xB01, 0xB03), (0xB05, 0xB0C),
    (0xB0F, 0xB10), (0xB13, 0xB28), (0xB2A, 0xB30), (0xB32, 0xB33), (0xB35, 0xB39), (0xB3C, 0xB44),
    (0xB47, 0xB48), (0xB4B, 0xB4D), (0xB55, 0xB57), (0xB5C, 0xB5D), (0xB5F, 0xB63), (0xB66, 0xB77),
    (0xB82, 0xB83), (0xB85, 0xB8A), (0xB8E, 0xB90), (0xB92, 0xB95), (0xB99, 0xB9A), (0xB9C, 0xB9C),
    (0xB9E, 0xB9F), (0xBA3, 0xBA4), (0xBA8, 0xBAA), (0xBAE, 0xBB9), (0xBBE, 0xBC2), (0xBC6, 0xBC8),
    (0xBCA, 0xBCD), (0xBD0, 0xBD0), (0xBD7, 0xBD7), (0xBE6, 0xBFA), (0xC00, 0xC0C), (0xC0E, 0xC10),
    (0xC12, 0xC28), (0xC2A, 0xC39), (0xC3C, 0xC44), (0xC46, 0xC48), (0xC4A, 0xC4D), (0xC55, 0xC56),
    (0xC58, 0xC5A), (0xC5C, 0xC5D), (0xC60, 0xC63), (0xC66, 0xC6F), (0xC77, 0xC8C), (0xC8E, 0xC90),
    (0xC92, 0xCA8), (0xCAA, 0xCB3), (0xCB5, 0xCB9), (0xCBC, 0xCC4), (0xCC6, 0xCC8), (0xCCA, 0xCCD),
    (0xCD5, 0xCD6), (0xCDC, 0xCDE), (0xCE0, 0xCE3), (0xCE6, 0xCEF), (0xCF1, 0xCF3), (0xD00, 0xD0C),
    (0xD0E, 0xD10), (0xD12, 0xD44), (0xD46, 0xD48), (0xD4A, 0xD4F), (0xD54, 0xD63), (0xD66, 0xD7F),
    (0xD81, 0xD83), (0xD85, 0xD96), (0xD9A, 0xDB1), (0xDB3, 0xDBB), (0xDBD, 0xDBD), (0xDC0, 0xDC6),
    (0xDCA, 0xDCA), (0xDCF, 0xDD4), (0xDD6, 0xDD6), (0xDD8, 0xDDF), (0xDE6, 0xDEF), (0xDF2, 0xDF4),
    (0xE01, 0xE3A), (0xE3F, 0xE5B), (0xE81, 0xE82), (0xE84, 0xE84), (0xE86, 0xE8A), (0xE8C, 0xEA3),
    (0xEA5, 0xEA5), (0xEA7, 0xEBD), (0xEC0, 0xEC4), (0xEC6, 0xEC6), (0xEC8, 0xECE), (0xED0, 0xED9),
    (0xEDC, 0xEDF), (0xF00, 0xF47), (0xF49, 0xF6C), (0xF71, 0xF97), (0xF99, 0xFBC), (0xFBE, 0xFCC),
    (0xFCE, 0xFDA), (0x1000, 0x10C5), (0x10C7, 0x10C7), (0x10CD, 0x10CD), (0x10D0, 0x1248), (0x124A, 0x124D),
    (0x1250, 0x1256), (0x1258, 0x1258), (0x125A, 0x125D), (0x1260, 0x1288), (0x128A, 0x128D), (0x1290, 0x12B0),
    (0x12B2, 0x12B5), (0x12B8, 0x12BE), (0x12C0, 0x12C0), (0x12C2, 0x12C5), (0x12C8, 0x12D6), (0x12D8, 0x1310),
    (0x1312, 0x1315), (0x1318, 0x135A), (0x135D, 0x137C), (0x1380, 0x1399), (0x13A0, 0x13F5), (0x13F8, 0x13FD),
    (0x1400, 0x167F), (0x1681, 0x169C), (0x16A0, 0x16F8), (0x1700, 0x1715), (0x171F, 0x1736), (0x1740, 0x1753),
    (0x1760, 0x176C), (0x176E, 0x1770), (0x1772, 0x1773), (0x1780, 0x17DD), (0x17E0, 0x17E9), (0x17F0, 0x17F9),
    (0x1800, 0x180D), (0x180F, 0x1819), (0x1820, 0x1878), (0x1880, 0x18AA), (0x18B0, 0x18F5), (0x1900, 0x191E),
    (0x1920, 0x192B), (0x1930, 0x193B), (0x1940, 0x1940), (0x1944, 0x196D), (0x1970, 0x1974), (0x1980, 0x19AB),
    (0x19B0, 0x19C9), (0x19D0, 0x19DA), (0x19DE, 0x1A1B), (0x1A1E, 0x1A5E), (0x1A60, 0x1A7C), (0x1A7F, 0x1A89),
    (0x1A90, 0x1A99), (0x1AA0, 0x1AAD), (0x1AB0, 0x1ADD), (0x1AE0, 0x1AEB), (0x1B00, 0x1B4C), (0x1B4E, 0x1BF3),
    (0x1BFC, 0x1C37), (0x1C3B, 0x1C49), (0x1C4D, 0x1C8A), (0x1C90, 0x1CBA), (0x1CBD, 0x1CC7), (0x1CD0, 0x1CFA),
    (0x1D00, 0x1F15), (0x1F18, 0x1F1D), (0x1F20, 0x1F45), (0x1F48, 0x1F4D), (0x1F50, 0x1F57), (0x1F59, 0x1F59),
    (0x1F5B, 0x1F5B), (0x1F5D, 0x1F5D), (0x1F5F, 0x1F7D), (0x1F80, 0x1FB4), (0x1FB6, 0x1FC4), (0x1FC6, 0x1FD3),
    (0x1FD6, 0x1FDB), (0x1FDD, 0x1FEF), (0x1FF2, 0x1FF4), (0x1FF6, 0x1FFE), (0x2010, 0x2027), (0x2030, 0x205E),
    (0x2070, 0x2071), (0x2074, 0x208E), (0x2090, 0x209C), (0x20A0, 0x20C1), (0x20D0, 0x20F0), (0x2100, 0x218B),
    (0x2190, 0x2429), (0x2440, 0x244A), (0x2460, 0x2B73), (0x2B76, 0x2CF3), (0x2CF9, 0x2D25), (0x2D27, 0x2D27),
    (0x2D2D, 0x2D2D), (0x2D30, 0x2D67), (0x2D6F, 0x2D70), (0x2D7F, 0x2D96), (0x2DA0, 0x2DA6), (0x2DA8, 0x2DAE),
    (0x2DB0, 0x2DB6), (0x2DB8, 0x2DBE), (0x2DC0, 0x2DC6), (0x2DC8, 0x2DCE), (0x2DD0, 0x2DD6), (0x2DD8, 0x2DDE),
    (0x2DE0, 0x2E5D), (0x2E80, 0x2E99), (0x2E9B, 0x2EF3), (0x2F00, 0x2FD5), (0x2FF0, 0x2FFF), (0x3001, 0x303F),
    (0x3041, 0x3096), (0x3099, 0x30FF), (0x3105, 0x312F), (0x3131, 0x318E), (0x3190, 0x31E5), (0x31EF, 0x321E),
    (0x3220, 0xA48C), (0xA490, 0xA4C6), (0xA4D0, 0xA62B), (0xA640, 0xA6F7), (0xA700, 0xA7DC), (0xA7F1, 0xA82C),
    (0xA830, 0xA839), (0xA840, 0xA877), (0xA880, 0xA8C5), (0xA8CE, 0xA8D9), (0xA8E0, 0xA953), (0xA95F, 0xA97C),
    (0xA980, 0xA9CD), (0xA9CF, 0xA9D9), (0xA9DE, 0xA9FE), (0xAA00, 0xAA36), (0xAA40, 0xAA4D), (0xAA50, 0xAA59),
    (0xAA5C, 0xAAC2), (0xAADB, 0xAAF6), (0xAB01, 0xAB06), (0xAB09, 0xAB0E), (0xAB11, 0xAB16), (0xAB20, 0xAB26),
    (0xAB28, 0xAB2E), (0xAB30, 0xAB6B), (0xAB70, 0xABED), (0xABF0, 0xABF9), (0xAC00, 0xD7A3), (0xD7B0, 0xD7C6),
    (0xD7CB, 0xD7FB), (0xF900, 0xFA6D), (0xFA70, 0xFAD9), (0xFB00, 0xFB06), (0xFB13, 0xFB17), (0xFB1D, 0xFB36),
    (0xFB38, 0xFB3C), (0xFB3E, 0xFB3E), (0xFB40, 0xFB41), (0xFB43, 0xFB44), (0xFB46, 0xFDCF), (0xFDF0, 0xFE19),
    (0xFE20, 0xFE52), (0xFE54, 0xFE66), (0xFE68, 0xFE6B), (0xFE70, 0xFE74), (0xFE76, 0xFEFC), (0xFF01, 0xFFBE),
    (0xFFC2, 0xFFC7), (0xFFCA, 0xFFCF), (0xFFD2, 0xFFD7), (0xFFDA, 0xFFDC), (0xFFE0, 0xFFE6), (0xFFE8, 0xFFEE),
    (0xFFFC, 0xFFFD), (0x10000, 0x1000B), (0x1000D, 0x10026), (0x10028, 0x1003A), (0x1003C, 0x1003D), (0x1003F, 0x1004D),
    (0x10050, 0x1005D), (0x10080, 0x100FA), (0x10100, 0x10102), (0x10107, 0x10133), (0x10137, 0x1018E), (0x10190, 0x1019C),
    (0x101A0, 0x101A0), (0x101D0, 0x101FD), (0x10280, 0x1029C), (0x102A0, 0x102D0), (0x102E0, 0x102FB), (0x10300, 0x10323),
    (0x1032D, 0x1034A), (0x10350, 0x1037A), (0x10380, 0x1039D), (0x1039F, 0x103C3), (0x103C8, 0x103D5), (0x10400, 0x1049D),
    (0x104A0, 0x104A9), (0x104B0, 0x104D3), (0x104D8, 0x104FB), (0x10500, 0x10527), (0x10530, 0x10563), (0x1056F, 0x1057A),
    (0x1057C, 0x1058A), (0x1058C, 0x10592), (0x10594, 0x10595), (0x10597, 0x105A1), (0x105A3, 0x105B1), (0x105B3, 0x105B9),
    (0x105BB, 0x105BC), (0x105C0, 0x105F3), (0x10600, 0x10736), (0x10740, 0x10755), (0x10760, 0x10767), (0x10780, 0x10785),
    (0x10787, 0x107B0), (0x107B2, 0x107BA), (0x10800, 0x10805), (0x10808, 0x10808), (0x1080A, 0x10835), (0x10837, 0x10838),
    (0x1083C, 0x1083C), (0x1083F, 0x10855), (0x10857, 0x1089E), (0x108A7, 0x108AF), (0x108E0, 0x108F2), (0x108F4, 0x108F5),
    (0x108FB, 0x1091B), (0x1091F, 0x10939), (0x1093F, 0x10959), (0x10980, 0x109B7), (0x109BC, 0x109CF), (0x109D2, 0x10A03),
    (0x10A05, 0x10A06), (0x10A0C, 0x10A13), (0x10A15, 0x10A17), (0x10A19, 0x10A35), (0x10A38, 0x10A3A), (0x10A3F, 0x10A48),
    (0x10A50, 0x10A58), (0x10A60, 0x10A9F), (0x10AC0, 0x10AE6), (0x10AEB, 0x10AF6), (0x10B00, 0x10B35), (0x10B39, 0x10B55),
    (0x10B58, 0x10B72), (0x10B78, 0x10B91), (0x10B99, 0x10B9C), (0x10BA9, 0x10BAF), (0x10C00, 0x10C48), (0x10C80, 0x10CB2),
    (0x10CC0, 0x10CF2), (0x10CFA, 0x10D27), (0x10D30, 0x10D39), (0x10D40, 0x10D65), (0x10D69, 0x10D85), (0x10D8E, 0x10D8F),
    (0x10E60, 0x10E7E), (0x10E80, 0x10EA9), (0x10EAB, 0x10EAD), (0x10EB0, 0x10EB1), (0x10EC2, 0x10EC7), (0x10ED0, 0x10ED8),
    (0x10EFA, 0x10F27), (0x10F30, 0x10F59), (0x10F70, 0x10F89), (0x10FB0, 0x10FCB), (0x10FE0, 0x10FF6), (0x11000, 0x1104D),
    (0x11052, 0x11075), (0x1107F, 0x110BC), (0x110BE, 0x110C2), (0x110D0, 0x110E8), (0x110F0, 0x110F9), (0x11100, 0x11134),
    (0x11136, 0x11147), (0x11150, 0x11176), (0x11180, 0x111DF), (0x111E1, 0x111F4), (0x11200, 0x11211), (0x11213, 0x11241),
    (0x11280, 0x11286), (0x11288, 0x11288), (0x1128A, 0x1128D), (0x1128F, 0x1129D), (0x1129F, 0x112A9), (0x112B0, 0x112EA),
    (0x112F0, 0x112F9), (0x11300, 0x11303), (0x11305, 0x1130C), (0x1130F, 0x11310), (0x11313, 0x11328), (0x1132A, 0x11330),
    (0x11332, 0x11333), (0x11335, 0x11339), (0x1133B, 0x11344), (0x11347, 0x11348), (0x1134B, 0x1134D), (0x11350, 0x11350),
    (0x11357, 0x11357), (0x1135D, 0x11363), (0x11366, 0x1136C), (0x11370, 0x11374), (0x11380, 0x11389), (0x1138B, 0x1138B),
    (0x1138E, 0x1138E), (0x11390, 0x113B5), (0x113B7, 0x113C0), (0x113C2, 0x113C2), (0x113C5, 0x113C5), (0x113C7, 0x113CA),
    (0x113CC, 0x113D5), (0x113D7, 0x113D8), (0x113E1, 0x113E2), (0x11400, 0x1145B), (0x1145D, 0x11461), (0x11480, 0x114C7),
    (0x114D0, 0x114D9), (0x11580, 0x115B5), (0x115B8, 0x115DD), (0x11600, 0x11644), (0x11650, 0x11659), (0x11660, 0x1166C),
    (0x11680, 0x116B9), (0x116C0, 0x116C9), (0x116D0, 0x116E3), (0x11700, 0x1171A), (0x1171D, 0x1172B), (0x11730, 0x11746),
    (0x11800, 0x1183B), (0x118A0, 0x118F2), (0x118FF, 0x11906), (0x11909, 0x11909), (0x1190C, 0x11913), (0x11915, 0x11916),
    (0x11918, 0x11935), (0x11937, 0x11938), (0x1193B, 0x11946), (0x11950, 0x11959), (0x119A0, 0x119A7), (0x119AA, 0x119D7),
    (0x119DA, 0x119E4), (0x11A00, 0x11A47), (0x11A50, 0x11AA2), (0x11AB0, 0x11AF8), (0x11B00, 0x11B09), (0x11B60, 0x11B67),
    (0x11BC0, 0x11BE1), (0x11BF0, 0x11BF9), (0x11C00, 0x11C08), (0x11C0A, 0x11C36), (0x11C38, 0x11C45), (0x11C50, 0x11C6C),
    (0x11C70, 0x11C8F), (0x11C92, 0x11CA7), (0x11CA9, 0x11CB6), (0x11D00, 0x11D06), (0x11D08, 0x11D09), (0x11D0B, 0x11D36),
    (0x11D3A, 0x11D3A), (0x11D3C, 0x11D3D), (0x11D3F, 0x11D47), (0x11D50, 0x11D59), (0x11D60, 0x11D65), (0x11D67, 0x11D68),
    (0x11D6A, 0x11D8E), (0x11D90, 0x11D91), (0x11D93, 0x11D98), (0x11DA0, 0x11DA9), (0x11DB0, 0x11DDB), (0x11DE0, 0x11DE9),
    (0x11EE0, 0x11EF8), (0x11F00, 0x11F10), (0x11F12, 0x11F3A), (0x11F3E, 0x11F5A), (0x11FB0, 0x11FB0), (0x11FC0, 0x11FF1),
    (0x11FFF, 0x12399), (0x12400, 0x1246E), (0x12470, 0x12474), (0x12480, 0x12543), (0x12F90, 0x12FF2), (0x13000, 0x1342F),
    (0x13440, 0x13455), (0x13460, 0x143FA), (0x14400, 0x14646), (0x16100, 0x16139), (0x16800, 0x16A38), (0x16A40, 0x16A5E),
    (0x16A60, 0x16A69), (0x16A6E, 0x16ABE), (0x16AC0, 0x16AC9), (0x16AD0, 0x16AED), (0x16AF0, 0x16AF5), (0x16B00, 0x16B45),
    (0x16B50, 0x16B59), (0x16B5B, 0x16B61), (0x16B63, 0x16B77), (0x16B7D, 0x16B8F), (0x16D40, 0x16D79), (0x16E40, 0x16E9A),
    (0x16EA0, 0x16EB8), (0x16EBB, 0x16ED3), (0x16F00, 0x16F4A), (0x16F4F, 0x16F87), (0x16F8F, 0x16F9F), (0x16FE0, 0x16FE4),
    (0x16FF0, 0x16FF6), (0x17000, 0x18CD5), (0x18CFF, 0x18D1E), (0x18D80, 0x18DF2), (0x1AFF0, 0x1AFF3), (0x1AFF5, 0x1AFFB),
    (0x1AFFD, 0x1AFFE), (0x1B000, 0x1B122), (0x1B132, 0x1B132), (0x1B150, 0x1B152), (0x1B155, 0x1B155), (0x1B164, 0x1B167),
    (0x1B170, 0x1B2FB), (0x1BC00, 0x1BC6A), (0x1BC70, 0x1BC7C), (0x1BC80, 0x1BC88), (0x1BC90, 0x1BC99), (0x1BC9C, 0x1BC9F),
    (0x1CC00, 0x1CCFC), (0x1CD00, 0x1CEB3), (0x1CEBA, 0x1CED0), (0x1CEE0, 0x1CEF0), (0x1CF00, 0x1CF2D), (0x1CF30, 0x1CF46),
    (0x1CF50, 0x1CFC3), (0x1D000, 0x1D0F5), (0x1D100, 0x1D126), (0x1D129, 0x1D172), (0x1D17B, 0x1D1EA), (0x1D200, 0x1D245),
    (0x1D2C0, 0x1D2D3), (0x1D2E0, 0x1D2F3), (0x1D300, 0x1D356), (0x1D360, 0x1D378), (0x1D400, 0x1D454), (0x1D456, 0x1D49C),
    (0x1D49E, 0x1D49F), (0x1D4A2, 0x1D4A2), (0x1D4A5, 0x1D4A6), (0x1D4A9, 0x1D4AC), (0x1D4AE, 0x1D4B9), (0x1D4BB, 0x1D4BB),
    (0x1D4BD, 0x1D4C3), (0x1D4C5, 0x1D505), (0x1D507, 0x1D50A), (0x1D50D, 0x1D514), (0x1D516, 0x1D51C), (0x1D51E, 0x1D539),
    (0x1D53B, 0x1D53E), (0x1D540, 0x1D544), (0x1D546, 0x1D546), (0x1D54A, 0x1D550), (0x1D552, 0x1D6A5), (0x1D6A8, 0x1D7CB),
    (0x1D7CE, 0x1DA8B), (0x1DA9B, 0x1DA9F), (0x1DAA1, 0x1DAAF), (0x1DF00, 0x1DF1E), (0x1DF25, 0x1DF2A), (0x1E000, 0x1E006),
    (0x1E008, 0x1E018), (0x1E01B, 0x1E021), (0x1E023, 0x1E024), (0x1E026, 0x1E02A), (0x1E030, 0x1E06D), (0x1E08F, 0x1E08F),
    (0x1E100, 0x1E12C), (0x1E130, 0x1E13D), (0x1E140, 0x1E149), (0x1E14E, 0x1E14F), (0x1E290, 0x1E2AE), (0x1E2C0, 0x1E2F9),
    (0x1E2FF, 0x1E2FF), (0x1E4D0, 0x1E4F9), (0x1E5D0, 0x1E5FA), (0x1E5FF, 0x1E5FF), (0x1E6C0, 0x1E6DE), (0x1E6E0, 0x1E6F5),
    (0x1E6FE, 0x1E6FF), (0x1E7E0, 0x1E7E6), (0x1E7E8, 0x1E7EB), (0x1E7ED, 0x1E7EE), (0x1E7F0, 0x1E7FE), (0x1E800, 0x1E8C4),
    (0x1E8C7, 0x1E8D6), (0x1E900, 0x1E94B), (0x1E950, 0x1E959), (0x1E95E, 0x1E95F), (0x1EC71, 0x1ECB4), (0x1ED01, 0x1ED3D),
    (0x1EE00, 0x1EE03), (0x1EE05, 0x1EE1F), (0x1EE21, 0x1EE22), (0x1EE24, 0x1EE24), (0x1EE27, 0x1EE27), (0x1EE29, 0x1EE32),
    (0x1EE34, 0x1EE37), (0x1EE39, 0x1EE39), (0x1EE3B, 0x1EE3B), (0x1EE42, 0x1EE42), (0x1EE47, 0x1EE47), (0x1EE49, 0x1EE49),
    (0x1EE4B, 0x1EE4B), (0x1EE4D, 0x1EE4F), (0x1EE51, 0x1EE52), (0x1EE54, 0x1EE54), (0x1EE57, 0x1EE57), (0x1EE59, 0x1EE59),
    (0x1EE5B, 0x1EE5B), (0x1EE5D, 0x1EE5D), (0x1EE5F, 0x1EE5F), (0x1EE61, 0x1EE62), (0x1EE64, 0x1EE64), (0x1EE67, 0x1EE6A),
    (0x1EE6C, 0x1EE72), (0x1EE74, 0x1EE77), (0x1EE79, 0x1EE7C), (0x1EE7E, 0x1EE7E), (0x1EE80, 0x1EE89), (0x1EE8B, 0x1EE9B),
    (0x1EEA1, 0x1EEA3), (0x1EEA5, 0x1EEA9), (0x1EEAB, 0x1EEBB), (0x1EEF0, 0x1EEF1), (0x1F000, 0x1F02B), (0x1F030, 0x1F093),
    (0x1F0A0, 0x1F0AE), (0x1F0B1, 0x1F0BF), (0x1F0C1, 0x1F0CF), (0x1F0D1, 0x1F0F5), (0x1F100, 0x1F1AD), (0x1F1E6, 0x1F202),
    (0x1F210, 0x1F23B), (0x1F240, 0x1F248), (0x1F250, 0x1F251), (0x1F260, 0x1F265), (0x1F300, 0x1F6D8), (0x1F6DC, 0x1F6EC),
    (0x1F6F0, 0x1F6FC), (0x1F700, 0x1F7D9), (0x1F7E0, 0x1F7EB), (0x1F7F0, 0x1F7F0), (0x1F800, 0x1F80B), (0x1F810, 0x1F847),
    (0x1F850, 0x1F859), (0x1F860, 0x1F887), (0x1F890, 0x1F8AD), (0x1F8B0, 0x1F8BB), (0x1F8C0, 0x1F8C1), (0x1F8D0, 0x1F8D8),
    (0x1F900, 0x1FA57), (0x1FA60, 0x1FA6D), (0x1FA70, 0x1FA7C), (0x1FA80, 0x1FA8A), (0x1FA8E, 0x1FAC6), (0x1FAC8, 0x1FAC8),
    (0x1FACD, 0x1FADC), (0x1FADF, 0x1FAEA), (0x1FAEF, 0x1FAF8), (0x1FB00, 0x1FB92), (0x1FB94, 0x1FBFA), (0x20000, 0x2A6DF),
    (0x2A700, 0x2B81D), (0x2B820, 0x2CEAD), (0x2CEB0, 0x2EBE0), (0x2EBF0, 0x2EE5D), (0x2F800, 0x2FA1D), (0x30000, 0x3134A),
    (0x31350, 0x33479), (0xE0100, 0xE01EF),
];

/// go_format_float_g is strconv.FormatFloat(f, 'g', -1, 64), how Go's `%v` prints a float64:
/// the shortest digits that read back as f, with an exponent below 1e-4 and from 1e+21 on
/// ("1e+06", "1e-05", "0.0001", "123456.7").
pub fn go_format_float_g(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 { "+Inf" } else { "-Inf" }.to_string();
    }
    let neg = f.is_sign_negative();
    let sign = if neg { "-" } else { "" };
    if f == 0.0 {
        return format!("{sign}0");
    }
    // Rust's `{:e}` gives the same shortest round-trip digits as Go's shortest formatting.
    let (digits, dp) = shortest_digits(f.abs());
    let nd = digits.len() as i64;
    let exp = dp - 1;
    let mut out = String::from(sign);
    if !(-4..6).contains(&exp) {
        // %e with nd-1 digits after the point.
        out.push(char::from(digits.first().copied().unwrap_or(b'0')));
        if nd > 1 {
            out.push('.');
            out.extend(digits.iter().skip(1).map(|&b| char::from(b)));
        }
        out.push('e');
        out.push(if exp < 0 { '-' } else { '+' });
        let e = exp.unsigned_abs();
        if e < 10 {
            out.push('0');
        }
        out.push_str(&e.to_string());
        return out;
    }
    // %f with max(nd-dp, 0) digits after the point.
    if dp > 0 {
        for i in 0..dp {
            out.push(char::from(digits.get(i as usize).copied().unwrap_or(b'0')));
        }
    } else {
        out.push('0');
    }
    let prec = (nd - dp).max(0);
    if prec > 0 {
        out.push('.');
        for i in 0..prec {
            let j = dp + i;
            let d = if j >= 0 { digits.get(j as usize).copied().unwrap_or(b'0') } else { b'0' };
            out.push(char::from(d));
        }
    }
    out
}

/// shortest_digits is the shortest decimal digits that identify a positive, finite f, and the
/// position of the decimal point relative to them (Go's digs.d and digs.dp).
fn shortest_digits(f: f64) -> (Vec<u8>, i64) {
    let text = format!("{f:e}");
    let (mantissa, exp) = text.split_once('e').unwrap_or((text.as_str(), "0"));
    let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    let exp: i64 = exp.parse().unwrap_or(0);
    (digits, exp + 1)
}

/// test_temp_dir is t.TempDir(): a new, empty directory for one test. It is left in place.
#[cfg(test)]
pub fn test_temp_dir() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir();
    loop {
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let dir = base.join(format!("jaca-herdr-test-{}-{n}-{nanos}", std::process::id()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("test_temp_dir: {e}"),
        }
    }
}

/// EnvGuard is t.Setenv: it sets (or unsets) an environment variable and puts the old value back
/// when dropped. Tests run one at a time, so changing the environment is safe.
#[cfg(test)]
pub struct EnvGuard {
    key: String,
    old: Option<std::ffi::OsString>,
}

#[cfg(test)]
impl EnvGuard {
    #[must_use = "the variable is restored when the guard is dropped"]
    pub fn set(key: &str, value: &str) -> EnvGuard {
        let old = std::env::var_os(key);
        // SAFETY: tests run one at a time (RUST_TEST_THREADS=1), so no other thread reads the
        // environment while it changes.
        unsafe { std::env::set_var(key, value) };
        EnvGuard { key: key.to_string(), old }
    }

    #[must_use = "the variable is restored when the guard is dropped"]
    pub fn unset(key: &str) -> EnvGuard {
        let old = std::env::var_os(key);
        // SAFETY: as in set.
        unsafe { std::env::remove_var(key) };
        EnvGuard { key: key.to_string(), old }
    }
}

#[cfg(test)]
impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: as in set.
        unsafe {
            match self.old.take() {
                Some(v) => std::env::set_var(&self.key, v),
                None => std::env::remove_var(&self.key),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // filepath.Match for every pattern and name pair (Go 1.27); None is ErrBadPattern.
    #[rustfmt::skip]
    const MATCH_CASES: &[(&str, &str, Option<bool>)] = &[
        ("abc", "abc", Some(true)), ("abc", "a", Some(false)), ("abc", "a/b", Some(false)), ("abc", "ab", Some(false)),
        ("abc", "abd", Some(false)), ("abc", "a*b", Some(false)), ("abc", "axb", Some(false)), ("abc", "a/b/c", Some(false)),
        ("abc", "ζ", Some(false)), ("abc", "ά", Some(false)), ("abc", "-", Some(false)), ("abc", "]", Some(false)),
        ("abc", "x", Some(false)), ("abc", "d", Some(false)), ("abc", "[dev]", Some(false)), ("abc", "", Some(false)),
        ("*", "abc", Some(true)), ("*", "a", Some(true)), ("*", "a/b", Some(false)), ("*", "ab", Some(true)),
        ("*", "abd", Some(true)), ("*", "a*b", Some(true)), ("*", "axb", Some(true)), ("*", "a/b/c", Some(false)),
        ("*", "ζ", Some(true)), ("*", "ά", Some(true)), ("*", "-", Some(true)), ("*", "]", Some(true)),
        ("*", "x", Some(true)), ("*", "d", Some(true)), ("*", "[dev]", Some(true)), ("*", "", Some(true)),
        ("*c", "abc", Some(true)), ("*c", "a", Some(false)), ("*c", "a/b", Some(false)), ("*c", "ab", Some(false)),
        ("*c", "abd", Some(false)), ("*c", "a*b", Some(false)), ("*c", "axb", Some(false)), ("*c", "a/b/c", Some(false)),
        ("*c", "ζ", Some(false)), ("*c", "ά", Some(false)), ("*c", "-", Some(false)), ("*c", "]", Some(false)),
        ("*c", "x", Some(false)), ("*c", "d", Some(false)), ("*c", "[dev]", Some(false)), ("*c", "", Some(false)),
        ("a*", "abc", Some(true)), ("a*", "a", Some(true)), ("a*", "a/b", Some(false)), ("a*", "ab", Some(true)),
        ("a*", "abd", Some(true)), ("a*", "a*b", Some(true)), ("a*", "axb", Some(true)), ("a*", "a/b/c", Some(false)),
        ("a*", "ζ", Some(false)), ("a*", "ά", Some(false)), ("a*", "-", Some(false)), ("a*", "]", Some(false)),
        ("a*", "x", Some(false)), ("a*", "d", Some(false)), ("a*", "[dev]", Some(false)), ("a*", "", Some(false)),
        ("a*/b", "abc", Some(false)), ("a*/b", "a", Some(false)), ("a*/b", "a/b", Some(true)), ("a*/b", "ab", Some(false)),
        ("a*/b", "abd", Some(false)), ("a*/b", "a*b", Some(false)), ("a*/b", "axb", Some(false)), ("a*/b", "a/b/c", Some(false)),
        ("a*/b", "ζ", Some(false)), ("a*/b", "ά", Some(false)), ("a*/b", "-", Some(false)), ("a*/b", "]", Some(false)),
        ("a*/b", "x", Some(false)), ("a*/b", "d", Some(false)), ("a*/b", "[dev]", Some(false)), ("a*/b", "", Some(false)),
        ("a*b*c*d*e*/f", "abc", Some(false)), ("a*b*c*d*e*/f", "a", Some(false)), ("a*b*c*d*e*/f", "a/b", Some(false)), ("a*b*c*d*e*/f", "ab", Some(false)),
        ("a*b*c*d*e*/f", "abd", Some(false)), ("a*b*c*d*e*/f", "a*b", Some(false)), ("a*b*c*d*e*/f", "axb", Some(false)), ("a*b*c*d*e*/f", "a/b/c", Some(false)),
        ("a*b*c*d*e*/f", "ζ", Some(false)), ("a*b*c*d*e*/f", "ά", Some(false)), ("a*b*c*d*e*/f", "-", Some(false)), ("a*b*c*d*e*/f", "]", Some(false)),
        ("a*b*c*d*e*/f", "x", Some(false)), ("a*b*c*d*e*/f", "d", Some(false)), ("a*b*c*d*e*/f", "[dev]", Some(false)), ("a*b*c*d*e*/f", "", Some(false)),
        ("ab[c]", "abc", Some(true)), ("ab[c]", "a", Some(false)), ("ab[c]", "a/b", Some(false)), ("ab[c]", "ab", Some(false)),
        ("ab[c]", "abd", Some(false)), ("ab[c]", "a*b", Some(false)), ("ab[c]", "axb", Some(false)), ("ab[c]", "a/b/c", Some(false)),
        ("ab[c]", "ζ", Some(false)), ("ab[c]", "ά", Some(false)), ("ab[c]", "-", Some(false)), ("ab[c]", "]", Some(false)),
        ("ab[c]", "x", Some(false)), ("ab[c]", "d", Some(false)), ("ab[c]", "[dev]", Some(false)), ("ab[c]", "", Some(false)),
        ("ab[b-d]", "abc", Some(true)), ("ab[b-d]", "a", Some(false)), ("ab[b-d]", "a/b", Some(false)), ("ab[b-d]", "ab", Some(false)),
        ("ab[b-d]", "abd", Some(true)), ("ab[b-d]", "a*b", Some(false)), ("ab[b-d]", "axb", Some(false)), ("ab[b-d]", "a/b/c", Some(false)),
        ("ab[b-d]", "ζ", Some(false)), ("ab[b-d]", "ά", Some(false)), ("ab[b-d]", "-", Some(false)), ("ab[b-d]", "]", Some(false)),
        ("ab[b-d]", "x", Some(false)), ("ab[b-d]", "d", Some(false)), ("ab[b-d]", "[dev]", Some(false)), ("ab[b-d]", "", Some(false)),
        ("ab[e-g]", "abc", Some(false)), ("ab[e-g]", "a", Some(false)), ("ab[e-g]", "a/b", Some(false)), ("ab[e-g]", "ab", Some(false)),
        ("ab[e-g]", "abd", Some(false)), ("ab[e-g]", "a*b", Some(false)), ("ab[e-g]", "axb", Some(false)), ("ab[e-g]", "a/b/c", Some(false)),
        ("ab[e-g]", "ζ", Some(false)), ("ab[e-g]", "ά", Some(false)), ("ab[e-g]", "-", Some(false)), ("ab[e-g]", "]", Some(false)),
        ("ab[e-g]", "x", Some(false)), ("ab[e-g]", "d", Some(false)), ("ab[e-g]", "[dev]", Some(false)), ("ab[e-g]", "", Some(false)),
        ("ab[^c]", "abc", Some(false)), ("ab[^c]", "a", Some(false)), ("ab[^c]", "a/b", Some(false)), ("ab[^c]", "ab", Some(false)),
        ("ab[^c]", "abd", Some(true)), ("ab[^c]", "a*b", Some(false)), ("ab[^c]", "axb", Some(false)), ("ab[^c]", "a/b/c", Some(false)),
        ("ab[^c]", "ζ", Some(false)), ("ab[^c]", "ά", Some(false)), ("ab[^c]", "-", Some(false)), ("ab[^c]", "]", Some(false)),
        ("ab[^c]", "x", Some(false)), ("ab[^c]", "d", Some(false)), ("ab[^c]", "[dev]", Some(false)), ("ab[^c]", "", Some(false)),
        ("ab[^b-d]", "abc", Some(false)), ("ab[^b-d]", "a", Some(false)), ("ab[^b-d]", "a/b", Some(false)), ("ab[^b-d]", "ab", Some(false)),
        ("ab[^b-d]", "abd", Some(false)), ("ab[^b-d]", "a*b", Some(false)), ("ab[^b-d]", "axb", Some(false)), ("ab[^b-d]", "a/b/c", Some(false)),
        ("ab[^b-d]", "ζ", Some(false)), ("ab[^b-d]", "ά", Some(false)), ("ab[^b-d]", "-", Some(false)), ("ab[^b-d]", "]", Some(false)),
        ("ab[^b-d]", "x", Some(false)), ("ab[^b-d]", "d", Some(false)), ("ab[^b-d]", "[dev]", Some(false)), ("ab[^b-d]", "", Some(false)),
        ("a?b", "abc", Some(false)), ("a?b", "a", Some(false)), ("a?b", "a/b", Some(false)), ("a?b", "ab", Some(false)),
        ("a?b", "abd", Some(false)), ("a?b", "a*b", Some(true)), ("a?b", "axb", Some(true)), ("a?b", "a/b/c", Some(false)),
        ("a?b", "ζ", Some(false)), ("a?b", "ά", Some(false)), ("a?b", "-", Some(false)), ("a?b", "]", Some(false)),
        ("a?b", "x", Some(false)), ("a?b", "d", Some(false)), ("a?b", "[dev]", Some(false)), ("a?b", "", Some(false)),
        ("a\\*b", "abc", Some(false)), ("a\\*b", "a", Some(false)), ("a\\*b", "a/b", Some(false)), ("a\\*b", "ab", Some(false)),
        ("a\\*b", "abd", Some(false)), ("a\\*b", "a*b", Some(true)), ("a\\*b", "axb", Some(false)), ("a\\*b", "a/b/c", Some(false)),
        ("a\\*b", "ζ", Some(false)), ("a\\*b", "ά", Some(false)), ("a\\*b", "-", Some(false)), ("a\\*b", "]", Some(false)),
        ("a\\*b", "x", Some(false)), ("a\\*b", "d", Some(false)), ("a\\*b", "[dev]", Some(false)), ("a\\*b", "", Some(false)),
        ("a[", "abc", None), ("a[", "a", None), ("a[", "a/b", None), ("a[", "ab", None),
        ("a[", "abd", None), ("a[", "a*b", None), ("a[", "axb", None), ("a[", "a/b/c", None),
        ("a[", "ζ", None), ("a[", "ά", None), ("a[", "-", None), ("a[", "]", None),
        ("a[", "x", None), ("a[", "d", None), ("a[", "[dev]", None), ("a[", "", None),
        ("a[^bc", "abc", None), ("a[^bc", "a", None), ("a[^bc", "a/b", None), ("a[^bc", "ab", None),
        ("a[^bc", "abd", None), ("a[^bc", "a*b", None), ("a[^bc", "axb", None), ("a[^bc", "a/b/c", None),
        ("a[^bc", "ζ", None), ("a[^bc", "ά", None), ("a[^bc", "-", None), ("a[^bc", "]", None),
        ("a[^bc", "x", None), ("a[^bc", "d", None), ("a[^bc", "[dev]", None), ("a[^bc", "", None),
        ("[]a]", "abc", None), ("[]a]", "a", None), ("[]a]", "a/b", None), ("[]a]", "ab", None),
        ("[]a]", "abd", None), ("[]a]", "a*b", None), ("[]a]", "axb", None), ("[]a]", "a/b/c", None),
        ("[]a]", "ζ", None), ("[]a]", "ά", None), ("[]a]", "-", None), ("[]a]", "]", None),
        ("[]a]", "x", None), ("[]a]", "d", None), ("[]a]", "[dev]", None), ("[]a]", "", None),
        ("[-]", "abc", None), ("[-]", "a", None), ("[-]", "a/b", None), ("[-]", "ab", None),
        ("[-]", "abd", None), ("[-]", "a*b", None), ("[-]", "axb", None), ("[-]", "a/b/c", None),
        ("[-]", "ζ", None), ("[-]", "ά", None), ("[-]", "-", None), ("[-]", "]", None),
        ("[-]", "x", None), ("[-]", "d", None), ("[-]", "[dev]", None), ("[-]", "", None),
        ("[x-]", "abc", None), ("[x-]", "a", None), ("[x-]", "a/b", None), ("[x-]", "ab", None),
        ("[x-]", "abd", None), ("[x-]", "a*b", None), ("[x-]", "axb", None), ("[x-]", "a/b/c", None),
        ("[x-]", "ζ", None), ("[x-]", "ά", None), ("[x-]", "-", None), ("[x-]", "]", None),
        ("[x-]", "x", None), ("[x-]", "d", None), ("[x-]", "[dev]", None), ("[x-]", "", None),
        ("[\\-]", "abc", Some(false)), ("[\\-]", "a", Some(false)), ("[\\-]", "a/b", Some(false)), ("[\\-]", "ab", Some(false)),
        ("[\\-]", "abd", Some(false)), ("[\\-]", "a*b", Some(false)), ("[\\-]", "axb", Some(false)), ("[\\-]", "a/b/c", Some(false)),
        ("[\\-]", "ζ", Some(false)), ("[\\-]", "ά", Some(false)), ("[\\-]", "-", Some(true)), ("[\\-]", "]", Some(false)),
        ("[\\-]", "x", Some(false)), ("[\\-]", "d", Some(false)), ("[\\-]", "[dev]", Some(false)), ("[\\-]", "", Some(false)),
        ("a\\", "abc", None), ("a\\", "a", None), ("a\\", "a/b", None), ("a\\", "ab", None),
        ("a\\", "abd", None), ("a\\", "a*b", None), ("a\\", "axb", None), ("a\\", "a/b/c", None),
        ("a\\", "ζ", None), ("a\\", "ά", None), ("a\\", "-", None), ("a\\", "]", None),
        ("a\\", "x", None), ("a\\", "d", None), ("a\\", "[dev]", None), ("a\\", "", None),
        ("*x", "abc", Some(false)), ("*x", "a", Some(false)), ("*x", "a/b", Some(false)), ("*x", "ab", Some(false)),
        ("*x", "abd", Some(false)), ("*x", "a*b", Some(false)), ("*x", "axb", Some(false)), ("*x", "a/b/c", Some(false)),
        ("*x", "ζ", Some(false)), ("*x", "ά", Some(false)), ("*x", "-", Some(false)), ("*x", "]", Some(false)),
        ("*x", "x", Some(true)), ("*x", "d", Some(false)), ("*x", "[dev]", Some(false)), ("*x", "", Some(false)),
        ("[a-ζ]*", "abc", Some(true)), ("[a-ζ]*", "a", Some(true)), ("[a-ζ]*", "a/b", Some(false)), ("[a-ζ]*", "ab", Some(true)),
        ("[a-ζ]*", "abd", Some(true)), ("[a-ζ]*", "a*b", Some(true)), ("[a-ζ]*", "axb", Some(true)), ("[a-ζ]*", "a/b/c", Some(false)),
        ("[a-ζ]*", "ζ", Some(true)), ("[a-ζ]*", "ά", Some(true)), ("[a-ζ]*", "-", Some(false)), ("[a-ζ]*", "]", Some(false)),
        ("[a-ζ]*", "x", Some(true)), ("[a-ζ]*", "d", Some(true)), ("[a-ζ]*", "[dev]", Some(false)), ("[a-ζ]*", "", Some(false)),
        ("[!]", "abc", Some(false)), ("[!]", "a", Some(false)), ("[!]", "a/b", Some(false)), ("[!]", "ab", Some(false)),
        ("[!]", "abd", Some(false)), ("[!]", "a*b", Some(false)), ("[!]", "axb", Some(false)), ("[!]", "a/b/c", Some(false)),
        ("[!]", "ζ", Some(false)), ("[!]", "ά", Some(false)), ("[!]", "-", Some(false)), ("[!]", "]", Some(false)),
        ("[!]", "x", Some(false)), ("[!]", "d", Some(false)), ("[!]", "[dev]", Some(false)), ("[!]", "", Some(false)),
        ("a/*", "abc", Some(false)), ("a/*", "a", Some(false)), ("a/*", "a/b", Some(true)), ("a/*", "ab", Some(false)),
        ("a/*", "abd", Some(false)), ("a/*", "a*b", Some(false)), ("a/*", "axb", Some(false)), ("a/*", "a/b/c", Some(false)),
        ("a/*", "ζ", Some(false)), ("a/*", "ά", Some(false)), ("a/*", "-", Some(false)), ("a/*", "]", Some(false)),
        ("a/*", "x", Some(false)), ("a/*", "d", Some(false)), ("a/*", "[dev]", Some(false)), ("a/*", "", Some(false)),
        ("\\[dev]", "abc", Some(false)), ("\\[dev]", "a", Some(false)), ("\\[dev]", "a/b", Some(false)), ("\\[dev]", "ab", Some(false)),
        ("\\[dev]", "abd", Some(false)), ("\\[dev]", "a*b", Some(false)), ("\\[dev]", "axb", Some(false)), ("\\[dev]", "a/b/c", Some(false)),
        ("\\[dev]", "ζ", Some(false)), ("\\[dev]", "ά", Some(false)), ("\\[dev]", "-", Some(false)), ("\\[dev]", "]", Some(false)),
        ("\\[dev]", "x", Some(false)), ("\\[dev]", "d", Some(false)), ("\\[dev]", "[dev]", Some(true)), ("\\[dev]", "", Some(false)),
        ("[dev]", "abc", Some(false)), ("[dev]", "a", Some(false)), ("[dev]", "a/b", Some(false)), ("[dev]", "ab", Some(false)),
        ("[dev]", "abd", Some(false)), ("[dev]", "a*b", Some(false)), ("[dev]", "axb", Some(false)), ("[dev]", "a/b/c", Some(false)),
        ("[dev]", "ζ", Some(false)), ("[dev]", "ά", Some(false)), ("[dev]", "-", Some(false)), ("[dev]", "]", Some(false)),
        ("[dev]", "x", Some(false)), ("[dev]", "d", Some(true)), ("[dev]", "[dev]", Some(false)), ("[dev]", "", Some(false)),
    ];

    #[test]
    fn go_match_matches_go() {
        for &(pattern, name, want) in MATCH_CASES {
            assert_eq!(
                go_match(pattern.as_bytes(), name.as_bytes()).ok(),
                want,
                "Match({pattern:?}, {name:?})"
            );
        }
    }

    // filepath.Glob treats glob characters in the home path as pattern: "[dev]" matches one
    // character, so Go finds no DerivedData jacad under a home named "ana[dev]".
    #[test]
    fn go_glob_reads_the_home_path_as_pattern() {
        let root = std::env::temp_dir().join(format!("jaca-glob-{}", std::process::id()));
        let tail =
            "Library/Developer/Xcode/DerivedData/Jaca-xyz/Build/Products/Debug/Jaca.app/Contents/MacOS";
        for home in ["ana[dev]", "plain", "anad"] {
            let dir = root.join(home).join(tail);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("jacad"), "").unwrap();
        }
        let glob = |home: &str| -> Vec<String> {
            let pattern = format!(
                "{}/{home}/Library/Developer/Xcode/DerivedData/Jaca-*/Build/Products/*/Jaca.app/Contents/MacOS/jacad",
                root.display()
            );
            go_glob(pattern.as_bytes()).into_iter().map(|p| String::from_utf8(p).unwrap()).collect()
        };
        let want = |home: &str| vec![format!("{}/{home}/{tail}/jacad", root.display())];
        assert_eq!(glob("plain"), want("plain"));
        assert_eq!(glob("ana[dev]"), want("anad"));
        assert_eq!(glob("ana[d"), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&root);
    }

    // json.Unmarshal replaces each byte that is not valid UTF-8 with U+FFFD (Go 1.27).
    #[test]
    fn unmarshal_bytes_reads_invalid_utf8_as_go() {
        #[derive(Default, serde::Deserialize)]
        #[serde(default)]
        struct S {
            t: String,
        }
        let s: S = unmarshal_bytes(b"{\"t\":\"a\xe2\x82b\xed\xa0\x80c\xff\xf0\x9f\x98\"}").unwrap();
        assert_eq!(s.t, "a\u{FFFD}\u{FFFD}b\u{FFFD}\u{FFFD}\u{FFFD}c\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}");
        assert!(unmarshal_bytes::<S>(b"{\"t\":\"x\"}\xff").is_err());
    }

    // exec.LookPath's errors (Go 1.27): not found, and found only through a relative entry.
    #[test]
    fn go_look_path_errors_read_as_go() {
        let dir = std::env::temp_dir().join(format!("jaca-lookpath-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("jacad-probe");
        std::fs::write(&bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        {
            let _path = EnvGuard::set("PATH", "/nonexistent");
            assert_eq!(
                go_look_path("stty").unwrap_err(),
                r#"exec: "stty": executable file not found in $PATH"#
            );
        }
        {
            let _path = EnvGuard::set("PATH", "");
            assert_eq!(go_look_path("sh").unwrap_err(), r#"exec: "sh": executable file not found in $PATH"#);
        }
        {
            let _path = EnvGuard::set("PATH", &format!("/nonexistent:{}", dir.display()));
            assert_eq!(go_look_path("jacad-probe").unwrap(), bin);
        }
        {
            let rel = dir.strip_prefix("/").unwrap();
            let _path = EnvGuard::set("PATH", &format!("../../../../../../../../../../../{}", rel.display()));
            assert_eq!(
                go_look_path("jacad-probe").unwrap_err(),
                r#"exec: "jacad-probe": cannot run executable found relative to current directory"#
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // strconv.Quote with Go 1.27's Unicode 17 tables: a letter new in Unicode 17 is printable.
    #[test]
    fn go_quote_knows_unicode_17() {
        assert_eq!(go_quote("\u{10940}"), "\"\u{10940}\"");
        assert_eq!(go_quote("\u{323B0}"), "\"\u{323B0}\"");
        assert_eq!(go_quote("\u{E000}"), "\"\\ue000\"");
        assert!(go_is_print('\u{A1}') && !go_is_print('\u{AD}'));
    }

    // Two go_now_mono values differ by the time that passed, whatever the wall clock does.
    #[test]
    fn go_now_mono_follows_elapsed_time() {
        let a = go_now_mono();
        std::thread::sleep(Duration::from_millis(20));
        let b = go_now_mono();
        let d = sub_time(&b, &a);
        assert!(d >= chrono::TimeDelta::milliseconds(20) && d < chrono::TimeDelta::seconds(5), "{d:?}");
        assert!(sub_time(&go_now(), &b).abs() < chrono::TimeDelta::seconds(5));
    }

    // Go's nanotime on darwin is mach_absolute_time, which stops while the Mac sleeps: the
    // monotonic clock must be the same clock, not one that counts the sleep.
    #[cfg(target_os = "macos")]
    #[test]
    fn monotonic_clock_is_mach_absolute_time() {
        #[repr(C)]
        struct Timebase {
            numer: u32,
            denom: u32,
        }
        unsafe extern "C" {
            fn mach_absolute_time() -> u64;
            fn mach_timebase_info(info: *mut Timebase) -> i32;
        }
        let mut tb = Timebase { numer: 0, denom: 0 };
        // SAFETY: tb is a valid mach_timebase_info_data_t for the length of the call.
        assert_eq!(unsafe { mach_timebase_info(&mut tb) }, 0);
        // SAFETY: mach_absolute_time takes no arguments.
        let ticks = unsafe { mach_absolute_time() };
        let mach =
            Duration::from_nanos((u128::from(ticks) * u128::from(tb.numer) / u128::from(tb.denom)) as u64);
        let mono = monotonic_clock().unwrap();
        assert!(mono.abs_diff(mach) < Duration::from_secs(1), "{mono:?} vs {mach:?}");
    }

    // exec.LookPath reads PATH as bytes: a directory name that is not UTF-8 doesn't hide the rest.
    #[test]
    fn look_path_reads_a_path_that_is_not_utf8() {
        let got = look_path_in(b"/usr/local/bin:/opt/caf\xe9/bin:/usr/bin:/bin", "stty");
        assert_eq!(got, Ok(std::path::PathBuf::from("/bin/stty")));
        assert_eq!(
            look_path_in(b"", "stty"),
            Err("exec: \"stty\": executable file not found in $PATH".to_string())
        );
    }

    // json.Unmarshal parses a number with strconv.ParseFloat, which rounds correctly: 17 digits
    // give the nearest double, not one a ULP away.
    #[test]
    fn unmarshal_rounds_floats_as_parse_float() {
        let l: crate::logfilter::LogLine = unmarshal(r#"{"t":1710512600.0019999,"m":"x"}"#).unwrap();
        assert_eq!(l.time.to_bits(), 0x41d97d16760020c4);
        assert_eq!((l.time * 1e9) as i64, 1710512600001999872);
    }

    #[test]
    fn go_duration_matches_go() {
        let cases = [
            (Duration::from_secs(30), "30s"),
            (Duration::from_secs(600), "10m0s"),
            (Duration::from_millis(1500), "1.5s"),
            (Duration::from_millis(300), "300ms"),
            (Duration::from_secs(3600), "1h0m0s"),
            (Duration::from_secs(3661), "1h1m1s"),
            (Duration::from_micros(1500), "1.5ms"),
            (Duration::from_nanos(12), "12ns"),
            (Duration::ZERO, "0s"),
        ];
        for (d, want) in cases {
            assert_eq!(go_duration(d), want, "{d:?}");
        }
    }

    #[test]
    fn marshal_escapes_like_go() {
        assert_eq!(marshal("a<b>&").unwrap(), "\"a\x5cu003cb\x5cu003e\x5cu0026\"");
    }
}
