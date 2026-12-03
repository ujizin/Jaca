//! Go's time layouts (time.Format, time.Parse, time.ParseInLocation) and time.Unix / time.Date,
//! ported from Go's time/format.go so call sites keep the Go layout strings.
//!
//! A GoTime keeps an offset, not a Go Location: a zone abbreviation ("MST" in a layout) is
//! written as "UTC" for a zero offset and as the numeric offset ("-0300") otherwise, and parsing
//! an abbreviation other than UTC or GMT±h gives a zero offset (Go looks it up in the local
//! zone's names).

use chrono::{Datelike, FixedOffset, TimeZone, Timelike};

use crate::*;

pub const LAYOUT: &str = "01/02 03:04:05PM '06 -0700";
pub const ANSIC: &str = "Mon Jan _2 15:04:05 2006";
pub const UNIX_DATE: &str = "Mon Jan _2 15:04:05 MST 2006";
pub const RUBY_DATE: &str = "Mon Jan 02 15:04:05 -0700 2006";
pub const RFC822: &str = "02 Jan 06 15:04 MST";
pub const RFC822Z: &str = "02 Jan 06 15:04 -0700";
pub const RFC850: &str = "Monday, 02-Jan-06 15:04:05 MST";
pub const RFC1123: &str = "Mon, 02 Jan 2006 15:04:05 MST";
pub const RFC1123Z: &str = "Mon, 02 Jan 2006 15:04:05 -0700";
pub const RFC3339: &str = "2006-01-02T15:04:05Z07:00";
pub const RFC3339_NANO: &str = "2006-01-02T15:04:05.999999999Z07:00";
pub const KITCHEN: &str = "3:04PM";
pub const STAMP: &str = "Jan _2 15:04:05";
pub const STAMP_MILLI: &str = "Jan _2 15:04:05.000";
pub const STAMP_MICRO: &str = "Jan _2 15:04:05.000000";
pub const STAMP_NANO: &str = "Jan _2 15:04:05.000000000";
pub const DATE_TIME: &str = "2006-01-02 15:04:05";
pub const DATE_ONLY: &str = "2006-01-02";
pub const TIME_ONLY: &str = "15:04:05";

// The layout elements (Go's std* constants). The low bits name the element; the flags say what
// it needs, the argument above STD_ARG_SHIFT is a fractional second's digit count.
const STD_NEED_DATE: i64 = 1 << 8;
const STD_NEED_YDAY: i64 = 1 << 9;
const STD_NEED_CLOCK: i64 = 1 << 10;
const STD_ARG_SHIFT: i64 = 16;
const STD_SEPARATOR_SHIFT: i64 = 28;
const STD_MASK: i64 = (1 << STD_ARG_SHIFT) - 1;

const STD_LONG_MONTH: i64 = 1 + STD_NEED_DATE; // "January"
const STD_MONTH: i64 = 2 + STD_NEED_DATE; // "Jan"
const STD_NUM_MONTH: i64 = 3 + STD_NEED_DATE; // "1"
const STD_ZERO_MONTH: i64 = 4 + STD_NEED_DATE; // "01"
const STD_LONG_WEEK_DAY: i64 = 5 + STD_NEED_DATE; // "Monday"
const STD_WEEK_DAY: i64 = 6 + STD_NEED_DATE; // "Mon"
const STD_DAY: i64 = 7 + STD_NEED_DATE; // "2"
const STD_UNDER_DAY: i64 = 8 + STD_NEED_DATE; // "_2"
const STD_ZERO_DAY: i64 = 9 + STD_NEED_DATE; // "02"
const STD_UNDER_YEAR_DAY: i64 = 10 + STD_NEED_YDAY; // "__2"
const STD_ZERO_YEAR_DAY: i64 = 11 + STD_NEED_YDAY; // "002"
const STD_HOUR: i64 = 12 + STD_NEED_CLOCK; // "15"
const STD_HOUR12: i64 = 13 + STD_NEED_CLOCK; // "3"
const STD_ZERO_HOUR12: i64 = 14 + STD_NEED_CLOCK; // "03"
const STD_MINUTE: i64 = 15 + STD_NEED_CLOCK; // "4"
const STD_ZERO_MINUTE: i64 = 16 + STD_NEED_CLOCK; // "04"
const STD_SECOND: i64 = 17 + STD_NEED_CLOCK; // "5"
const STD_ZERO_SECOND: i64 = 18 + STD_NEED_CLOCK; // "05"
const STD_LONG_YEAR: i64 = 19 + STD_NEED_DATE; // "2006"
const STD_YEAR: i64 = 20 + STD_NEED_DATE; // "06"
const STD_PM: i64 = 21 + STD_NEED_CLOCK; // "PM"
const STD_PM_LOWER: i64 = 22 + STD_NEED_CLOCK; // "pm"
const STD_TZ: i64 = 23; // "MST"
const STD_ISO8601_TZ: i64 = 24; // "Z0700"  // prints Z for UTC
const STD_ISO8601_SECONDS_TZ: i64 = 25; // "Z070000"
const STD_ISO8601_SHORT_TZ: i64 = 26; // "Z07"
const STD_ISO8601_COLON_TZ: i64 = 27; // "Z07:00" // prints Z for UTC
const STD_ISO8601_COLON_SECONDS_TZ: i64 = 28; // "Z07:00:00"
const STD_NUM_TZ: i64 = 29; // "-0700"  // always numeric
const STD_NUM_SECONDS_TZ: i64 = 30; // "-070000"
const STD_NUM_SHORT_TZ: i64 = 31; // "-07"    // always numeric
const STD_NUM_COLON_TZ: i64 = 32; // "-07:00" // always numeric
const STD_NUM_COLON_SECONDS_TZ: i64 = 33; // "-07:00:00"
const STD_FRAC_SECOND0: i64 = 34; // ".0", ".00", ... , trailing zeros included
const STD_FRAC_SECOND9: i64 = 35; // ".9", ".99", ..., trailing zeros omitted

/// The std values for "01", "02", ..., "06".
const STD0X: [i64; 6] =
    [STD_ZERO_MONTH, STD_ZERO_DAY, STD_ZERO_HOUR12, STD_ZERO_MINUTE, STD_ZERO_SECOND, STD_YEAR];

const LONG_DAY_NAMES: [&str; 7] =
    ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const SHORT_DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const SHORT_MONTH_NAMES: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const LONG_MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn starts_with_lower_case(s: &[u8]) -> bool {
    s.first().is_some_and(|c| c.is_ascii_lowercase())
}

fn std_frac_second(code: i64, n: i64, c: u8) -> i64 {
    if c == b'.' {
        return code | ((n & 0xfff) << STD_ARG_SHIFT);
    }
    code | ((n & 0xfff) << STD_ARG_SHIFT) | (1 << STD_SEPARATOR_SHIFT)
}

fn digits_len(std: i64) -> i64 {
    (std >> STD_ARG_SHIFT) & 0xfff
}

fn separator(std: i64) -> u8 {
    if (std >> STD_SEPARATOR_SHIFT) == 0 { b'.' } else { b',' }
}

fn is_digit(s: &[u8], i: usize) -> bool {
    s.get(i).is_some_and(u8::is_ascii_digit)
}

/// next_std_chunk finds the first layout element in layout: the text before it, the element (0
/// for none) and the text after.
fn next_std_chunk(layout: &[u8]) -> (&[u8], i64, &[u8]) {
    let at = |a: usize, b: usize| layout.get(a..b).unwrap_or(&[]);
    let mut i = 0;
    while i < layout.len() {
        let c = layout[i];
        let prefix = &layout[..i];
        match c {
            b'J' => {
                // January, Jan
                if at(i, i + 3) == b"Jan" {
                    if at(i, i + 7) == b"January" {
                        return (prefix, STD_LONG_MONTH, &layout[i + 7..]);
                    }
                    if !starts_with_lower_case(&layout[i + 3..]) {
                        return (prefix, STD_MONTH, &layout[i + 3..]);
                    }
                }
            }
            b'M' => {
                // Monday, Mon, MST
                if layout.len() >= i + 3 {
                    if at(i, i + 3) == b"Mon" {
                        if at(i, i + 6) == b"Monday" {
                            return (prefix, STD_LONG_WEEK_DAY, &layout[i + 6..]);
                        }
                        if !starts_with_lower_case(&layout[i + 3..]) {
                            return (prefix, STD_WEEK_DAY, &layout[i + 3..]);
                        }
                    }
                    if at(i, i + 3) == b"MST" {
                        return (prefix, STD_TZ, &layout[i + 3..]);
                    }
                }
            }
            b'0' => {
                // 01, 02, 03, 04, 05, 06, 002
                if let Some(&d) = layout.get(i + 1)
                    && (b'1'..=b'6').contains(&d)
                {
                    return (prefix, STD0X[usize::from(d - b'1')], &layout[i + 2..]);
                }
                if at(i + 1, i + 3) == b"02" {
                    return (prefix, STD_ZERO_YEAR_DAY, &layout[i + 3..]);
                }
            }
            b'1' => {
                // 15, 1
                if layout.get(i + 1) == Some(&b'5') {
                    return (prefix, STD_HOUR, &layout[i + 2..]);
                }
                return (prefix, STD_NUM_MONTH, &layout[i + 1..]);
            }
            b'2' => {
                // 2006, 2
                if at(i, i + 4) == b"2006" {
                    return (prefix, STD_LONG_YEAR, &layout[i + 4..]);
                }
                return (prefix, STD_DAY, &layout[i + 1..]);
            }
            b'_' => {
                // _2, _2006, __2
                if layout.get(i + 1) == Some(&b'2') {
                    // _2006 is really a literal _, followed by stdLongYear
                    if at(i + 1, i + 5) == b"2006" {
                        return (&layout[..i + 1], STD_LONG_YEAR, &layout[i + 5..]);
                    }
                    return (prefix, STD_UNDER_DAY, &layout[i + 2..]);
                }
                if at(i + 1, i + 3) == b"_2" {
                    return (prefix, STD_UNDER_YEAR_DAY, &layout[i + 3..]);
                }
            }
            b'3' => return (prefix, STD_HOUR12, &layout[i + 1..]),
            b'4' => return (prefix, STD_MINUTE, &layout[i + 1..]),
            b'5' => return (prefix, STD_SECOND, &layout[i + 1..]),
            b'P' => {
                // PM
                if layout.get(i + 1) == Some(&b'M') {
                    return (prefix, STD_PM, &layout[i + 2..]);
                }
            }
            b'p' => {
                // pm
                if layout.get(i + 1) == Some(&b'm') {
                    return (prefix, STD_PM_LOWER, &layout[i + 2..]);
                }
            }
            b'-' => {
                // -070000, -07:00:00, -0700, -07:00, -07
                if at(i, i + 7) == b"-070000" {
                    return (prefix, STD_NUM_SECONDS_TZ, &layout[i + 7..]);
                }
                if at(i, i + 9) == b"-07:00:00" {
                    return (prefix, STD_NUM_COLON_SECONDS_TZ, &layout[i + 9..]);
                }
                if at(i, i + 5) == b"-0700" {
                    return (prefix, STD_NUM_TZ, &layout[i + 5..]);
                }
                if at(i, i + 6) == b"-07:00" {
                    return (prefix, STD_NUM_COLON_TZ, &layout[i + 6..]);
                }
                if at(i, i + 3) == b"-07" {
                    return (prefix, STD_NUM_SHORT_TZ, &layout[i + 3..]);
                }
            }
            b'Z' => {
                // Z070000, Z07:00:00, Z0700, Z07:00,
                if at(i, i + 7) == b"Z070000" {
                    return (prefix, STD_ISO8601_SECONDS_TZ, &layout[i + 7..]);
                }
                if at(i, i + 9) == b"Z07:00:00" {
                    return (prefix, STD_ISO8601_COLON_SECONDS_TZ, &layout[i + 9..]);
                }
                if at(i, i + 5) == b"Z0700" {
                    return (prefix, STD_ISO8601_TZ, &layout[i + 5..]);
                }
                if at(i, i + 6) == b"Z07:00" {
                    return (prefix, STD_ISO8601_COLON_TZ, &layout[i + 6..]);
                }
                if at(i, i + 3) == b"Z07" {
                    return (prefix, STD_ISO8601_SHORT_TZ, &layout[i + 3..]);
                }
            }
            b'.' | b',' => {
                // ,000, or .000, or ,999, or .999 - repeated digits for fractional seconds.
                if let Some(&ch) = layout.get(i + 1)
                    && (ch == b'0' || ch == b'9')
                {
                    let mut j = i + 1;
                    while j < layout.len() && layout[j] == ch {
                        j += 1;
                    }
                    // String of digits must end here - only fractional second is all digits.
                    if !is_digit(layout, j) {
                        let code = if ch == b'9' { STD_FRAC_SECOND9 } else { STD_FRAC_SECOND0 };
                        let std = std_frac_second(code, (j - (i + 1)) as i64, c);
                        return (prefix, std, &layout[j..]);
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    (layout, 0, &[])
}

/// append_int appends the decimal form of x, padded with leading zeros to width.
fn append_int(b: &mut Vec<u8>, x: i64, width: usize) {
    if x < 0 {
        b.push(b'-');
    }
    let digits = x.unsigned_abs().to_string();
    for _ in digits.len()..width {
        b.push(b'0');
    }
    b.extend_from_slice(digits.as_bytes());
}

/// append_nano appends a fractional second (nanoseconds in [0, 999999999]) as std asks.
fn append_nano(b: &mut Vec<u8>, nanosec: i64, std: i64) {
    let trim = std & STD_MASK == STD_FRAC_SECOND9;
    let n = digits_len(std);
    if trim && (n == 0 || nanosec == 0) {
        return;
    }
    let dot = separator(std);
    b.push(dot);
    append_int(b, nanosec, 9);
    if n < 9 {
        let keep = b.len().saturating_sub((9 - n) as usize);
        b.truncate(keep);
    }
    if trim {
        while b.last() == Some(&b'0') {
            b.pop();
        }
        if b.last() == Some(&dot) {
            b.pop();
        }
    }
}

/// format is t.Format(layout).
pub fn format(t: &GoTime, layout: &str) -> String {
    let offset = i64::from(t.offset().local_minus_utc());
    let name = if offset == 0 { "UTC" } else { "" };
    let year = i64::from(t.year());
    let month = i64::from(t.month());
    let day = i64::from(t.day());
    let yday = i64::from(t.ordinal());
    let weekday = t.weekday().num_days_from_sunday() as usize;
    let hour = i64::from(t.hour());
    let min = i64::from(t.minute());
    let sec = i64::from(t.second());
    let nanos = i64::from(t.nanosecond() % 1_000_000_000);

    let mut b: Vec<u8> = Vec::with_capacity(layout.len() + 10);
    let mut layout = layout.as_bytes();
    // Each iteration generates one std value.
    while !layout.is_empty() {
        let (prefix, std, suffix) = next_std_chunk(layout);
        b.extend_from_slice(prefix);
        if std == 0 {
            break;
        }
        layout = suffix;

        match std & STD_MASK {
            STD_YEAR => append_int(&mut b, year.abs() % 100, 2),
            STD_LONG_YEAR => append_int(&mut b, year, 4),
            STD_MONTH => b.extend_from_slice(month_name(month).get(..3).unwrap_or("").as_bytes()),
            STD_LONG_MONTH => b.extend_from_slice(month_name(month).as_bytes()),
            STD_NUM_MONTH => append_int(&mut b, month, 0),
            STD_ZERO_MONTH => append_int(&mut b, month, 2),
            STD_WEEK_DAY => b.extend_from_slice(SHORT_DAY_NAMES.get(weekday).unwrap_or(&"").as_bytes()),
            STD_LONG_WEEK_DAY => b.extend_from_slice(LONG_DAY_NAMES.get(weekday).unwrap_or(&"").as_bytes()),
            STD_DAY => append_int(&mut b, day, 0),
            STD_UNDER_DAY => {
                if day < 10 {
                    b.push(b' ');
                }
                append_int(&mut b, day, 0);
            }
            STD_ZERO_DAY => append_int(&mut b, day, 2),
            STD_UNDER_YEAR_DAY => {
                if yday < 100 {
                    b.push(b' ');
                    if yday < 10 {
                        b.push(b' ');
                    }
                }
                append_int(&mut b, yday, 0);
            }
            STD_ZERO_YEAR_DAY => append_int(&mut b, yday, 3),
            STD_HOUR => append_int(&mut b, hour, 2),
            STD_HOUR12 | STD_ZERO_HOUR12 => {
                // Noon is 12PM, midnight is 12AM.
                let hr = match hour % 12 {
                    0 => 12,
                    hr => hr,
                };
                append_int(&mut b, hr, if std & STD_MASK == STD_ZERO_HOUR12 { 2 } else { 0 });
            }
            STD_MINUTE => append_int(&mut b, min, 0),
            STD_ZERO_MINUTE => append_int(&mut b, min, 2),
            STD_SECOND => append_int(&mut b, sec, 0),
            STD_ZERO_SECOND => append_int(&mut b, sec, 2),
            STD_PM => b.extend_from_slice(if hour >= 12 { b"PM" } else { b"AM" }),
            STD_PM_LOWER => b.extend_from_slice(if hour >= 12 { b"pm" } else { b"am" }),
            STD_ISO8601_TZ
            | STD_ISO8601_COLON_TZ
            | STD_ISO8601_SECONDS_TZ
            | STD_ISO8601_SHORT_TZ
            | STD_ISO8601_COLON_SECONDS_TZ
            | STD_NUM_TZ
            | STD_NUM_COLON_TZ
            | STD_NUM_SECONDS_TZ
            | STD_NUM_SHORT_TZ
            | STD_NUM_COLON_SECONDS_TZ => {
                // Ugly special case. We cheat and take the "Z" variants
                // to mean "the time zone as formatted for ISO 8601".
                let iso = matches!(
                    std,
                    STD_ISO8601_TZ
                        | STD_ISO8601_COLON_TZ
                        | STD_ISO8601_SECONDS_TZ
                        | STD_ISO8601_SHORT_TZ
                        | STD_ISO8601_COLON_SECONDS_TZ
                );
                if offset == 0 && iso {
                    b.push(b'Z');
                    continue;
                }
                let mut zone = offset / 60; // convert to minutes
                let mut absoffset = offset;
                if zone < 0 {
                    b.push(b'-');
                    zone = -zone;
                    absoffset = -absoffset;
                } else {
                    b.push(b'+');
                }
                append_int(&mut b, zone / 60, 2);
                if matches!(
                    std,
                    STD_ISO8601_COLON_TZ
                        | STD_NUM_COLON_TZ
                        | STD_ISO8601_COLON_SECONDS_TZ
                        | STD_NUM_COLON_SECONDS_TZ
                ) {
                    b.push(b':');
                }
                if std != STD_NUM_SHORT_TZ && std != STD_ISO8601_SHORT_TZ {
                    append_int(&mut b, zone % 60, 2);
                }
                // append seconds if appropriate
                if matches!(
                    std,
                    STD_ISO8601_SECONDS_TZ
                        | STD_NUM_SECONDS_TZ
                        | STD_NUM_COLON_SECONDS_TZ
                        | STD_ISO8601_COLON_SECONDS_TZ
                ) {
                    if std == STD_NUM_COLON_SECONDS_TZ || std == STD_ISO8601_COLON_SECONDS_TZ {
                        b.push(b':');
                    }
                    append_int(&mut b, absoffset % 60, 2);
                }
            }
            STD_TZ => {
                if !name.is_empty() {
                    b.extend_from_slice(name.as_bytes());
                    continue;
                }
                // No time zone known for this time, but we must print one.
                // Use the -0700 format.
                let mut zone = offset / 60; // convert to minutes
                if zone < 0 {
                    b.push(b'-');
                    zone = -zone;
                } else {
                    b.push(b'+');
                }
                append_int(&mut b, zone / 60, 2);
                append_int(&mut b, zone % 60, 2);
            }
            STD_FRAC_SECOND0 | STD_FRAC_SECOND9 => append_nano(&mut b, nanos, std),
            _ => {}
        }
    }
    String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn month_name(month: i64) -> &'static str {
    usize::try_from(month - 1).ok().and_then(|i| LONG_MONTH_NAMES.get(i)).copied().unwrap_or("")
}

/// ParseError describes a problem parsing a time string (Go's time.ParseError).
#[derive(Debug, Clone, PartialEq)]
pub struct ParseError {
    pub layout: String,
    pub value: String,
    pub layout_elem: String,
    pub value_elem: String,
    pub message: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() {
            return write!(
                f,
                "parsing time {} as {}: cannot parse {} as {}",
                time_quote(self.value.as_bytes()),
                time_quote(self.layout.as_bytes()),
                time_quote(self.value_elem.as_bytes()),
                time_quote(self.layout_elem.as_bytes())
            );
        }
        write!(f, "parsing time {}{}", time_quote(self.value.as_bytes()), self.message)
    }
}

impl std::error::Error for ParseError {}

fn parse_error(
    layout: &[u8],
    value: &[u8],
    layout_elem: &[u8],
    value_elem: &[u8],
    message: &str,
) -> AnyError {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    Box::new(ParseError {
        layout: text(layout),
        value: text(value),
        layout_elem: text(layout_elem),
        value_elem: text(value_elem),
        message: message.to_string(),
    })
}

/// time_quote is the time package's own quote: bytes outside printable ASCII as \x escapes.
fn time_quote(s: &[u8]) -> String {
    const LOWER_HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for &c in s {
        if !(b' '..0x80).contains(&c) {
            out.push_str("\\x");
            out.push(char::from(LOWER_HEX[usize::from(c >> 4)]));
            out.push(char::from(LOWER_HEX[usize::from(c & 0xF)]));
        } else {
            if c == b'"' || c == b'\\' {
                out.push('\\');
            }
            out.push(char::from(c));
        }
    }
    out.push('"');
    out
}

/// The error a failed element gives; never shown (Go's errBad).
struct Bad;

/// match_fold reports whether s1 and s2 match ignoring case (same length).
fn match_fold(s1: &[u8], s2: &[u8]) -> bool {
    s1.len() == s2.len()
        && s1.iter().zip(s2).all(|(&c1, &c2)| {
            if c1 == c2 {
                return true;
            }
            // Switch to lower-case; 'a'-'A' is known to be a single bit.
            let (c1, c2) = (c1 | 0x20, c2 | 0x20);
            c1 == c2 && c1.is_ascii_lowercase()
        })
}

fn lookup<'a>(tab: &[&str], val: &'a [u8]) -> Result<(i64, &'a [u8]), Bad> {
    for (i, v) in tab.iter().enumerate() {
        if val.len() >= v.len() && match_fold(&val[..v.len()], v.as_bytes()) {
            return Ok((i as i64, &val[v.len()..]));
        }
    }
    Err(Bad)
}

/// leading_int consumes the leading [0-9]* from s.
fn leading_int(s: &[u8]) -> Result<(u64, &[u8]), Bad> {
    let mut x: u64 = 0;
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if !c.is_ascii_digit() {
            break;
        }
        if x > (1 << 63) / 10 {
            return Err(Bad); // overflow
        }
        x = x * 10 + u64::from(c - b'0');
        if x > 1 << 63 {
            return Err(Bad); // overflow
        }
        i += 1;
    }
    Ok((x, &s[i..]))
}

fn atoi(s: &[u8]) -> Result<i64, Bad> {
    let (neg, s) = match s.first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let (q, rem) = leading_int(s)?;
    if !rem.is_empty() {
        return Err(Bad);
    }
    let x = q as i64;
    Ok(if neg { x.wrapping_neg() } else { x })
}

/// getnum parses s[0:1] or s[0:2] (fixed forces s[0:2]) as a decimal integer.
fn getnum(s: &[u8], fixed: bool) -> Result<(i64, &[u8]), Bad> {
    if !is_digit(s, 0) {
        return Err(Bad);
    }
    if !is_digit(s, 1) {
        if fixed {
            return Err(Bad);
        }
        return Ok((i64::from(s[0] - b'0'), &s[1..]));
    }
    Ok((i64::from(s[0] - b'0') * 10 + i64::from(s[1] - b'0'), &s[2..]))
}

/// getnum3 parses s[0:1], s[0:2], or s[0:3] (fixed forces s[0:3]) as a decimal integer.
fn getnum3(s: &[u8], fixed: bool) -> Result<(i64, &[u8]), Bad> {
    let mut n = 0;
    let mut i = 0;
    while i < 3 && is_digit(s, i) {
        n = n * 10 + i64::from(s[i] - b'0');
        i += 1;
    }
    if i == 0 || fixed && i != 3 {
        return Err(Bad);
    }
    Ok((n, &s[i..]))
}

fn cutspace(mut s: &[u8]) -> &[u8] {
    while s.first() == Some(&b' ') {
        s = &s[1..];
    }
    s
}

/// skip removes the given prefix from value, treating runs of space characters as equivalent.
fn skip<'a>(mut value: &'a [u8], mut prefix: &[u8]) -> Result<&'a [u8], &'a [u8]> {
    while let Some(&p) = prefix.first() {
        if p == b' ' {
            if value.first().is_some_and(|&c| c != b' ') {
                return Err(value);
            }
            prefix = cutspace(prefix);
            value = cutspace(value);
            continue;
        }
        if value.first() != Some(&p) {
            return Err(value);
        }
        prefix = &prefix[1..];
        value = &value[1..];
    }
    Ok(value)
}

fn comma_or_period(b: u8) -> bool {
    b == b'.' || b == b','
}

/// parse_nanoseconds reads value[0:nbytes], a separator and digits, as nanoseconds. Err(Some)
/// is a range error, Err(None) a bad value.
fn parse_nanoseconds(value: &[u8], nbytes: usize) -> Result<i64, Option<&'static str>> {
    if !value.first().is_some_and(|&c| comma_or_period(c)) {
        return Err(None);
    }
    let nbytes = nbytes.min(10);
    let digits = value.get(1..nbytes).ok_or(None)?;
    let mut ns = atoi(digits).map_err(|_| None)?;
    if ns < 0 {
        return Err(Some("fractional second"));
    }
    // We need nanoseconds, which means scaling by the number
    // of missing digits in the format, maximum length 10.
    for _ in nbytes..10 {
        ns *= 10;
    }
    Ok(ns)
}

/// parse_time_zone reports the length of the time zone name at the start of value.
fn parse_time_zone(value: &[u8]) -> Option<usize> {
    if value.len() < 3 {
        return None;
    }
    // Special case 1: ChST and MeST are the only zones with a lower-case letter.
    if value.len() >= 4 && (&value[..4] == b"ChST" || &value[..4] == b"MeST") {
        return Some(4);
    }
    // Special case 2: GMT may have an hour offset; treat it specially.
    if &value[..3] == b"GMT" {
        return Some(parse_gmt(value));
    }
    // Special Case 3: Some time zones are not named, but have +/-00 format
    if value[0] == b'+' || value[0] == b'-' {
        let length = parse_signed_offset(value);
        return (length > 0).then_some(length);
    }
    // How many upper-case letters are there? Need at least three, at most five.
    let mut n_upper = 0;
    while n_upper < 6 {
        match value.get(n_upper) {
            Some(c) if c.is_ascii_uppercase() => n_upper += 1,
            _ => break,
        }
    }
    match n_upper {
        5 if value[4] == b'T' => Some(5), // Must end in T to match.
        // Must end in T, except one special case.
        4 if value[3] == b'T' || &value[..4] == b"WITA" => Some(4),
        3 => Some(3),
        _ => None,
    }
}

/// parse_gmt parses a GMT time zone. The input string is known to start "GMT".
fn parse_gmt(value: &[u8]) -> usize {
    let value = &value[3..];
    if value.is_empty() {
        return 3;
    }
    3 + parse_signed_offset(value)
}

/// parse_signed_offset parses a signed timezone offset (e.g. "+03" or "-04"), 0 when there is none.
fn parse_signed_offset(value: &[u8]) -> usize {
    let Some(&sign) = value.first() else { return 0 };
    if sign != b'-' && sign != b'+' {
        return 0;
    }
    let Ok((x, rem)) = leading_int(&value[1..]) else { return 0 };
    // fail if nothing consumed by leadingInt
    if rem.len() == value.len() - 1 || x > 23 {
        return 0;
    }
    value.len() - rem.len()
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// DAYS_BEFORE[m] counts the days in a non-leap year before month m begins.
const DAYS_BEFORE: [i64; 13] = [
    0,
    31,
    31 + 28,
    31 + 28 + 31,
    31 + 28 + 31 + 30,
    31 + 28 + 31 + 30 + 31,
    31 + 28 + 31 + 30 + 31 + 30,
    31 + 28 + 31 + 30 + 31 + 30 + 31,
    31 + 28 + 31 + 30 + 31 + 30 + 31 + 31,
    31 + 28 + 31 + 30 + 31 + 30 + 31 + 31 + 30,
    31 + 28 + 31 + 30 + 31 + 30 + 31 + 31 + 30 + 31,
    31 + 28 + 31 + 30 + 31 + 30 + 31 + 31 + 30 + 31 + 30,
    365,
];

fn days_before(month: i64) -> i64 {
    usize::try_from(month - 1).ok().and_then(|i| DAYS_BEFORE.get(i)).copied().unwrap_or(0)
}

fn days_in(month: i64, year: i64) -> i64 {
    if month == 2 && is_leap(year) {
        return 29;
    }
    days_before(month + 1) - days_before(month)
}

/// Loc is where time.Date reads the wall clock it is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loc {
    Utc,
    Local,
    /// A fixed zone, in seconds east of UTC (time.FixedZone).
    Fixed(i32),
}

/// norm is Go's norm: lo brought into [0, base), the overflow carried into hi.
fn norm(mut hi: i64, mut lo: i64, base: i64) -> (i64, i64) {
    if lo < 0 {
        let n = (-lo - 1) / base + 1;
        hi -= n;
        lo += n * base;
    }
    if lo >= base {
        let n = lo / base;
        hi += n;
        lo -= n * base;
    }
    (hi, lo)
}

/// days_from_civil is the number of days from 1970-01-01 to year-month-day (proleptic
/// Gregorian, month in 1..=12).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// local_offset_at is the local zone's offset, in seconds east of UTC, at the Unix time `unix`.
pub fn local_offset_at(unix: i64) -> i32 {
    if go_local_is_utc() {
        return 0;
    }
    match chrono::DateTime::from_timestamp(unix, 0) {
        Some(utc) => chrono::Local.offset_from_utc_datetime(&utc.naive_utc()).local_minus_utc(),
        None => 0,
    }
}

/// local is t.Local(): the same instant in the local zone.
pub fn local(t: &GoTime) -> GoTime {
    at_unix(t.timestamp(), i64::from(t.timestamp_subsec_nanos()), local_offset_at(t.timestamp()))
}

/// GO_ZONE_SOURCES are the directories Go's initLocal looks a $TZ name up in
/// (platformZoneSources in time/zoneinfo_unix.go).
const GO_ZONE_SOURCES: [&str; 4] =
    ["/usr/share/zoneinfo/", "/usr/share/lib/zoneinfo/", "/usr/lib/locale/TZ/", "/etc/zoneinfo"];

/// go_local_is_utc reports whether Go's time.Local is UTC because of $TZ: set but empty, "UTC",
/// or a name or path that loads no zone file. chrono's Local reads /etc/localtime for a bad name
/// and applies a POSIX rule string such as "<+0330>-3:30"; Go does neither and uses UTC. The
/// answer is kept for the $TZ it was worked out for.
pub fn go_local_is_utc() -> bool {
    static SEEN: std::sync::Mutex<Option<(Option<std::ffi::OsString>, bool)>> = std::sync::Mutex::new(None);
    let tz = std::env::var_os("TZ");
    let mut seen = lock(&SEEN);
    if let Some((for_tz, utc)) = seen.as_ref()
        && *for_tz == tz
    {
        return *utc;
    }
    let utc = tz_is_go_utc(tz.as_deref());
    *seen = Some((tz, utc));
    utc
}

/// tz_is_go_utc is Go's initLocal for a $TZ value: true where it falls back to UTC.
fn tz_is_go_utc(tz: Option<&std::ffi::OsStr>) -> bool {
    use std::os::unix::ffi::OsStrExt;
    // Unset: /etc/localtime, which chrono reads too.
    let Some(tz) = tz else { return false };
    let tz = tz.as_bytes();
    let tz = tz.strip_prefix(b":").unwrap_or(tz);
    if tz.is_empty() || tz == b"UTC" {
        return true;
    }
    let name = std::ffi::OsStr::from_bytes(tz);
    if tz.starts_with(b"/") {
        return !is_tzif(std::path::Path::new(name));
    }
    !GO_ZONE_SOURCES.iter().any(|dir| is_tzif(&std::path::Path::new(dir).join(name)))
}

/// is_tzif reports whether path is a readable zone file (it starts with the TZif magic).
fn is_tzif(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 4];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && &magic == b"TZif"
}

/// at_unix is the instant unix seconds + nsec nanoseconds after 1970 UTC, shown at `offset`. An
/// offset of a day or more (Go allows "+24:00") can't be kept, so that instant is shown in UTC;
/// an instant out of chrono's range is the zero time.
fn at_unix(unix: i64, nsec: i64, offset: i32) -> GoTime {
    let nsec = u32::try_from(nsec.clamp(0, 999_999_999)).unwrap_or(0);
    let Some(t) = chrono::DateTime::from_timestamp(unix, nsec) else { return go_zero_time() };
    match FixedOffset::east_opt(offset) {
        Some(off) => t.with_timezone(&off),
        None => t.fixed_offset(),
    }
}

/// date is time.Date: the time at the given wall clock in loc. Values outside their usual
/// ranges carry over, as in Go (month 13 is January of the next year).
#[allow(clippy::too_many_arguments)]
pub fn date(year: i64, month: i64, day: i64, hour: i64, min: i64, sec: i64, nsec: i64, loc: Loc) -> GoTime {
    // Normalize month, overflowing into year.
    let (year, m) = norm(year, month - 1, 12);
    let month = m + 1;
    // Normalize nsec, sec, min, hour, overflowing into day.
    let (sec, nsec) = norm(sec, nsec, 1_000_000_000);
    let (min, sec) = norm(min, sec, 60);
    let (hour, min) = norm(hour, min, 60);
    let (day, hour) = norm(day, hour, 24);
    let days = days_from_civil(year, month, 1) + (day - 1);
    let mut unix = days * 86400 + hour * 3600 + min * 60 + sec;
    let offset = match loc {
        Loc::Utc => 0,
        Loc::Fixed(off) => {
            unix -= i64::from(off);
            off
        }
        Loc::Local => {
            // Look for zone offset for expected time, so we can adjust to UTC. The offset of the
            // instant the wall clock names is the one in effect at unix-offset, looked up again
            // when the first guess was in another period.
            let guess = local_offset_at(unix);
            if guess != 0 {
                let off = local_offset_at(unix - i64::from(guess));
                unix -= i64::from(off);
            }
            local_offset_at(unix)
        }
    };
    at_unix(unix, nsec, offset)
}

/// unix is time.Unix: the local time sec seconds and nsec nanoseconds after January 1, 1970 UTC.
/// nsec outside [0, 999999999] carries into the seconds.
pub fn unix(mut sec: i64, mut nsec: i64) -> GoTime {
    if !(0..1_000_000_000).contains(&nsec) {
        let n = nsec / 1_000_000_000;
        sec = sec.saturating_add(n);
        nsec -= n * 1_000_000_000;
        if nsec < 0 {
            nsec += 1_000_000_000;
            sec = sec.saturating_sub(1);
        }
    }
    at_unix(sec, nsec, local_offset_at(sec))
}

/// parse is time.Parse: a time without a zone is UTC.
pub fn parse(layout: &str, value: &str) -> Res<GoTime> {
    // Optimize for RFC3339 as it accounts for over half of all representations.
    if (layout == RFC3339 || layout == RFC3339_NANO)
        && let Some(t) = parse_rfc3339_fast(value.as_bytes())
    {
        return Ok(t);
    }
    parse_with(layout.as_bytes(), value.as_bytes(), Loc::Utc)
}

/// parse_in_local is time.ParseInLocation(layout, value, time.Local): a time without a zone is
/// local.
pub fn parse_in_local(layout: &str, value: &str) -> Res<GoTime> {
    if (layout == RFC3339 || layout == RFC3339_NANO)
        && let Some(t) = parse_rfc3339_fast(value.as_bytes())
    {
        return Ok(t);
    }
    parse_with(layout.as_bytes(), value.as_bytes(), Loc::Local)
}

/// parse_rfc3339 is time.Parse(time.RFC3339Nano, text): ISO-8601 with or without fractional
/// seconds.
pub fn parse_rfc3339(text: &str) -> Res<GoTime> {
    parse(RFC3339_NANO, text)
}

/// parse_rfc3339_fast is Go's parseRFC3339, the strict fast path; None sends the text to the
/// general parser.
fn parse_rfc3339_fast(s: &[u8]) -> Option<GoTime> {
    // parse_uint parses s as an unsigned decimal integer within [min, max]. Go goes on parsing
    // after a bad field only to fail at the end, so the first bad one can fail at once.
    fn parse_uint(s: &[u8], min: i64, max: i64) -> Option<i64> {
        let mut x: i64 = 0;
        for &c in s {
            if !c.is_ascii_digit() {
                return None;
            }
            x = x * 10 + i64::from(c - b'0');
        }
        (min <= x && x <= max).then_some(x)
    }
    // Parse the date and time.
    if s.len() < "2006-01-02T15:04:05".len() {
        return None;
    }
    let year = parse_uint(&s[0..4], 0, 9999)?; // e.g., 2006
    let month = parse_uint(&s[5..7], 1, 12)?; // e.g., 01
    let day = parse_uint(&s[8..10], 1, days_in(month, year))?; // e.g., 02
    let hour = parse_uint(&s[11..13], 0, 23)?; // e.g., 15
    let min = parse_uint(&s[14..16], 0, 59)?; // e.g., 04
    let sec = parse_uint(&s[17..19], 0, 59)?; // e.g., 05
    if !(s[4] == b'-' && s[7] == b'-' && s[10] == b'T' && s[13] == b':' && s[16] == b':') {
        return None;
    }
    let mut s = &s[19..];

    // Parse the fractional second.
    let mut nsec = 0;
    if s.len() >= 2 && s[0] == b'.' && is_digit(s, 1) {
        let mut n = 2;
        while n < s.len() && is_digit(s, n) {
            n += 1;
        }
        nsec = parse_nanoseconds(s, n).unwrap_or(0);
        s = &s[n..];
    }

    // Parse the time zone.
    if s == b"Z" {
        return Some(date(year, month, day, hour, min, sec, nsec, Loc::Utc));
    }
    if s.len() != "-07:00".len() {
        return None;
    }
    let hr = parse_uint(&s[1..3], 0, 23)?; // e.g., 07
    let mm = parse_uint(&s[4..6], 0, 59)?; // e.g., 00
    if !((s[0] == b'-' || s[0] == b'+') && s[3] == b':') {
        return None;
    }
    let mut zone_offset = (hr * 60 + mm) * 60;
    if s[0] == b'-' {
        zone_offset = -zone_offset;
    }
    let off = i32::try_from(zone_offset).ok()?;
    Some(date(year, month, day, hour, min, sec, nsec, Loc::Fixed(off)))
}

/// parse_with is Go's parse(layout, value, defaultLocation, Local).
fn parse_with(layout_all: &[u8], value_all: &[u8], default_loc: Loc) -> Res<GoTime> {
    let mut layout = layout_all;
    let mut value = value_all;
    let mut range_err: &str = ""; // set if a value is out of range
    let mut am_set = false; // do we need to subtract 12 from the hour for midnight?
    let mut pm_set = false; // do we need to add 12 to the hour?

    // Time being constructed.
    let mut year: i64 = 0;
    let mut month: i64 = -1;
    let mut day: i64 = -1;
    let mut yday: i64 = -1;
    let mut hour: i64 = 0;
    let mut min: i64 = 0;
    let mut sec: i64 = 0;
    let mut nsec: i64 = 0;
    let mut utc = false;
    let mut zone_offset: i64 = -1;
    let mut zone_name: &[u8] = &[];

    // Each iteration processes one std value.
    loop {
        let (prefix, std, suffix) = next_std_chunk(layout);
        let stdstr = &layout[prefix.len()..layout.len() - suffix.len()];
        value = match skip(value, prefix) {
            Ok(v) => v,
            Err(v) => return Err(parse_error(layout_all, value_all, prefix, v, "")),
        };
        if std == 0 {
            if !value.is_empty() {
                let msg = format!(": extra text: {}", time_quote(value));
                return Err(parse_error(layout_all, value_all, b"", value, &msg));
            }
            break;
        }
        layout = suffix;
        let hold = value;
        let mut bad = false;
        match std & STD_MASK {
            STD_YEAR => match value.get(..2) {
                Some(p) => {
                    value = &value[2..];
                    match atoi(p) {
                        Ok(y) => year = if y >= 69 { y + 1900 } else { y + 2000 },
                        Err(Bad) => bad = true,
                    }
                }
                None => bad = true,
            },
            STD_LONG_YEAR => {
                if value.len() < 4 || !is_digit(value, 0) {
                    bad = true;
                } else {
                    let p = &value[..4];
                    value = &value[4..];
                    match atoi(p) {
                        Ok(y) => year = y,
                        Err(Bad) => bad = true,
                    }
                }
            }
            STD_MONTH | STD_LONG_MONTH => {
                let tab: &[&str] = if std == STD_MONTH { &SHORT_MONTH_NAMES } else { &LONG_MONTH_NAMES };
                match lookup(tab, value) {
                    Ok((m, rest)) => {
                        month = m + 1;
                        value = rest;
                    }
                    Err(Bad) => {
                        month = 0;
                        bad = true;
                    }
                }
            }
            STD_NUM_MONTH | STD_ZERO_MONTH => match getnum(value, std == STD_ZERO_MONTH) {
                Ok((m, rest)) => {
                    month = m;
                    value = rest;
                    if month <= 0 || 12 < month {
                        range_err = "month";
                    }
                }
                Err(Bad) => {
                    month = 0;
                    bad = true;
                }
            },
            STD_WEEK_DAY | STD_LONG_WEEK_DAY => {
                // Ignore weekday except for error checking.
                let tab: &[&str] = if std == STD_WEEK_DAY { &SHORT_DAY_NAMES } else { &LONG_DAY_NAMES };
                match lookup(tab, value) {
                    Ok((_, rest)) => value = rest,
                    Err(Bad) => bad = true,
                }
            }
            STD_DAY | STD_UNDER_DAY | STD_ZERO_DAY => {
                if std == STD_UNDER_DAY && value.first() == Some(&b' ') {
                    value = &value[1..];
                }
                match getnum(value, std == STD_ZERO_DAY) {
                    Ok((d, rest)) => {
                        day = d;
                        value = rest;
                    }
                    Err(Bad) => {
                        day = 0;
                        bad = true;
                    }
                }
                // Note that we allow any one- or two-digit day here.
                // The month, day, year combination is validated after we've completed parsing.
            }
            STD_UNDER_YEAR_DAY | STD_ZERO_YEAR_DAY => {
                for _ in 0..2 {
                    if std == STD_UNDER_YEAR_DAY && value.first() == Some(&b' ') {
                        value = &value[1..];
                    }
                }
                match getnum3(value, std == STD_ZERO_YEAR_DAY) {
                    Ok((d, rest)) => {
                        yday = d;
                        value = rest;
                    }
                    Err(Bad) => {
                        yday = 0;
                        bad = true;
                    }
                }
            }
            STD_HOUR => match getnum(value, false) {
                Ok((h, rest)) => {
                    hour = h;
                    value = rest;
                    if !(0..24).contains(&hour) {
                        range_err = "hour";
                    }
                }
                Err(Bad) => {
                    hour = 0;
                    bad = true;
                }
            },
            STD_HOUR12 | STD_ZERO_HOUR12 => match getnum(value, std == STD_ZERO_HOUR12) {
                Ok((h, rest)) => {
                    hour = h;
                    value = rest;
                    if !(0..=12).contains(&hour) {
                        range_err = "hour";
                    }
                }
                Err(Bad) => {
                    hour = 0;
                    bad = true;
                }
            },
            STD_MINUTE | STD_ZERO_MINUTE => match getnum(value, std == STD_ZERO_MINUTE) {
                Ok((m, rest)) => {
                    min = m;
                    value = rest;
                    if !(0..60).contains(&min) {
                        range_err = "minute";
                    }
                }
                Err(Bad) => {
                    min = 0;
                    bad = true;
                }
            },
            STD_SECOND | STD_ZERO_SECOND => match getnum(value, std == STD_ZERO_SECOND) {
                Ok((s, rest)) => {
                    sec = s;
                    value = rest;
                    if !(0..60).contains(&sec) {
                        range_err = "second";
                    } else if value.len() >= 2 && comma_or_period(value[0]) && is_digit(value, 1) {
                        // Special case: do we have a fractional second but no
                        // fractional second in the format?
                        let (_, next, _) = next_std_chunk(layout);
                        let next = next & STD_MASK;
                        if next != STD_FRAC_SECOND0 && next != STD_FRAC_SECOND9 {
                            // No fractional second in the layout but we have one in the input.
                            let mut n = 2;
                            while n < value.len() && is_digit(value, n) {
                                n += 1;
                            }
                            match parse_nanoseconds(value, n) {
                                Ok(ns) => nsec = ns,
                                Err(Some(r)) => range_err = r,
                                Err(None) => bad = true,
                            }
                            value = &value[n..];
                        }
                    }
                }
                Err(Bad) => {
                    sec = 0;
                    bad = true;
                }
            },
            STD_PM | STD_PM_LOWER => match value.get(..2) {
                Some(p) => {
                    value = &value[2..];
                    let (pm, am): (&[u8], &[u8]) =
                        if std == STD_PM { (b"PM", b"AM") } else { (b"pm", b"am") };
                    if p == pm {
                        pm_set = true;
                    } else if p == am {
                        am_set = true;
                    } else {
                        bad = true;
                    }
                }
                None => bad = true,
            },
            STD_ISO8601_TZ
            | STD_ISO8601_SHORT_TZ
            | STD_ISO8601_COLON_TZ
            | STD_ISO8601_SECONDS_TZ
            | STD_ISO8601_COLON_SECONDS_TZ
            | STD_NUM_TZ
            | STD_NUM_SHORT_TZ
            | STD_NUM_COLON_TZ
            | STD_NUM_SECONDS_TZ
            | STD_NUM_COLON_SECONDS_TZ => {
                let iso = matches!(
                    std,
                    STD_ISO8601_TZ
                        | STD_ISO8601_SHORT_TZ
                        | STD_ISO8601_COLON_TZ
                        | STD_ISO8601_SECONDS_TZ
                        | STD_ISO8601_COLON_SECONDS_TZ
                );
                if iso && value.first() == Some(&b'Z') {
                    value = &value[1..];
                    utc = true;
                } else {
                    match parse_zone_offset(std, value) {
                        Ok((offset, rest, range)) => {
                            zone_offset = offset;
                            value = rest;
                            if !range.is_empty() {
                                range_err = range;
                            }
                        }
                        Err(Bad) => bad = true,
                    }
                }
            }
            STD_TZ => {
                // Does it look like a time zone?
                if value.starts_with(b"UTC") {
                    utc = true;
                    value = &value[3..];
                } else {
                    match parse_time_zone(value) {
                        Some(n) => {
                            zone_name = &value[..n];
                            value = &value[n..];
                        }
                        None => bad = true,
                    }
                }
            }
            STD_FRAC_SECOND0 => {
                // stdFracSecond0 requires the exact number of digits as specified in
                // the layout.
                let ndigit = 1 + digits_len(std) as usize;
                if value.len() < ndigit {
                    bad = true;
                } else {
                    match parse_nanoseconds(value, ndigit) {
                        Ok(ns) => nsec = ns,
                        Err(Some(r)) => range_err = r,
                        Err(None) => bad = true,
                    }
                    value = &value[ndigit..];
                }
            }
            STD_FRAC_SECOND9
                if value.len() >= 2 && comma_or_period(value[0]) && value[1].is_ascii_digit() =>
            {
                // Take any number of digits, even more than asked for,
                // because it is what the stdSecond case would do.
                let mut i = 0;
                while i + 1 < value.len() && value[i + 1].is_ascii_digit() {
                    i += 1;
                }
                match parse_nanoseconds(value, 1 + i) {
                    Ok(ns) => nsec = ns,
                    Err(Some(r)) => range_err = r,
                    Err(None) => bad = true,
                }
                value = &value[1 + i..];
            }
            // Else the fractional second is omitted.
            _ => {}
        }
        if !range_err.is_empty() {
            let msg = format!(": {range_err} out of range");
            return Err(parse_error(layout_all, value_all, stdstr, value, &msg));
        }
        if bad {
            return Err(parse_error(layout_all, value_all, stdstr, hold, ""));
        }
    }
    if pm_set && hour < 12 {
        hour += 12;
    } else if am_set && hour == 12 {
        hour = 0;
    }

    // Convert yday to day, month.
    if yday >= 0 {
        let mut d = 0;
        let mut m = 0;
        if is_leap(year) {
            if yday == 31 + 29 {
                m = 2;
                d = 29;
            } else if yday > 31 + 29 {
                yday -= 1;
            }
        }
        if !(1..=365).contains(&yday) {
            return Err(parse_error(layout_all, value_all, b"", value, ": day-of-year out of range"));
        }
        if m == 0 {
            m = (yday - 1) / 31 + 1;
            if days_before(m + 1) < yday {
                m += 1;
            }
            d = yday - days_before(m);
        }
        // If month, day already seen, yday's m, d must match.
        // Otherwise, set them from m, d.
        if month >= 0 && month != m {
            return Err(parse_error(layout_all, value_all, b"", value, ": day-of-year does not match month"));
        }
        month = m;
        if day >= 0 && day != d {
            return Err(parse_error(layout_all, value_all, b"", value, ": day-of-year does not match day"));
        }
        day = d;
    } else {
        if month < 0 {
            month = 1;
        }
        if day < 0 {
            day = 1;
        }
    }

    // Validate the day of the month.
    if day < 1 || day > days_in(month, year) {
        return Err(parse_error(layout_all, value_all, b"", value, ": day out of range"));
    }

    if utc {
        return Ok(date(year, month, day, hour, min, sec, nsec, Loc::Utc));
    }

    if zone_offset != -1 {
        let off = i32::try_from(zone_offset).unwrap_or(0);
        return Ok(date(year, month, day, hour, min, sec, nsec, Loc::Fixed(off)));
    }

    if !zone_name.is_empty() {
        // Go looks the abbreviation up in the local zone first; an unknown one gets a zero
        // offset, or GMT's hours. As in Go, the instant is the wall clock read as UTC: the
        // fabricated zone's offset only changes how it is shown.
        let t = date(year, month, day, hour, min, sec, nsec, Loc::Utc);
        let mut offset = 0;
        if zone_name.len() > 3 && zone_name.starts_with(b"GMT") {
            offset = atoi(&zone_name[3..]).unwrap_or(0) * 3600; // Guaranteed OK by parseGMT.
        }
        let off = i32::try_from(offset).unwrap_or(0);
        return Ok(at_unix(t.timestamp(), i64::from(t.timestamp_subsec_nanos()), off));
    }

    // Otherwise, fall back to default.
    Ok(date(year, month, day, hour, min, sec, nsec, default_loc))
}

/// parse_zone_offset reads a numeric zone offset as the layout element std writes it: the
/// offset in seconds, the rest of the value and a range error ("" for none).
fn parse_zone_offset(std: i64, value: &[u8]) -> Result<(i64, &[u8], &'static str), Bad> {
    let (sign, hour, min, seconds, rest): (u8, &[u8], &[u8], &[u8], &[u8]);
    if std == STD_ISO8601_COLON_TZ || std == STD_NUM_COLON_TZ {
        if value.len() < 6 || value[3] != b':' {
            return Err(Bad);
        }
        (sign, hour, min, seconds, rest) = (value[0], &value[1..3], &value[4..6], b"00", &value[6..]);
    } else if std == STD_NUM_SHORT_TZ || std == STD_ISO8601_SHORT_TZ {
        if value.len() < 3 {
            return Err(Bad);
        }
        (sign, hour, min, seconds, rest) = (value[0], &value[1..3], b"00", b"00", &value[3..]);
    } else if std == STD_ISO8601_COLON_SECONDS_TZ || std == STD_NUM_COLON_SECONDS_TZ {
        if value.len() < 9 || value[3] != b':' || value[6] != b':' {
            return Err(Bad);
        }
        (sign, hour, min, seconds, rest) = (value[0], &value[1..3], &value[4..6], &value[7..9], &value[9..]);
    } else if std == STD_ISO8601_SECONDS_TZ || std == STD_NUM_SECONDS_TZ {
        if value.len() < 7 {
            return Err(Bad);
        }
        (sign, hour, min, seconds, rest) = (value[0], &value[1..3], &value[3..5], &value[5..7], &value[7..]);
    } else {
        if value.len() < 5 {
            return Err(Bad);
        }
        (sign, hour, min, seconds, rest) = (value[0], &value[1..3], &value[3..5], b"00", &value[5..]);
    }
    let (hr, _) = getnum(hour, true)?;
    let (mm, _) = getnum(min, true)?;
    let (ss, _) = getnum(seconds, true)?;

    // The range test use > rather than >=,
    // as some people do write offsets of 24 hours
    // or 60 minutes or 60 seconds.
    let mut range = "";
    if hr > 24 {
        range = "time zone offset hour";
    }
    if mm > 60 {
        range = "time zone offset minute";
    }
    if ss > 60 {
        range = "time zone offset second";
    }

    let offset = (hr * 60 + mm) * 60 + ss; // offset is in seconds
    match sign {
        b'+' => Ok((offset, rest, range)),
        b'-' => Ok((-offset, rest, range)),
        _ => Err(Bad),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The tables are Go's output (Go 1.27, TZ=America/New_York) for the same calls: time.Format
    // on time.Unix(sec, nsec) in UTC or a fixed zone, time.Parse and time.ParseInLocation with
    // time.Local, time.Unix and time.Date.

    /// (sec, nsec, offset east of UTC, layout, Go's text)
    const FORMAT_CASES: &[(i64, u32, i32, &str, &str)] = &[
        (0, 0, 0, "15:04:05.000", "00:00:00.000"),
        (0, 0, 0, "2006-01-02 15:04", "1970-01-01 00:00"),
        (0, 0, 0, "Jan 2, 2006 at 3:04:05 PM", "Jan 1, 1970 at 12:00:00 AM"),
        (0, 0, 0, "3:04:05 PM", "12:00:00 AM"),
        (0, 0, 0, "2006-01-02T15:04:05.000Z", "1970-01-01T00:00:00.000Z"),
        (0, 0, 0, "15:04:05", "00:00:00"),
        (0, 0, 0, "01/02 03:04:05PM '06 -0700", "01/01 12:00:00AM '70 +0000"),
        (0, 0, 0, "Mon Jan _2 15:04:05 2006", "Thu Jan  1 00:00:00 1970"),
        (0, 0, 0, "Mon Jan _2 15:04:05 MST 2006", "Thu Jan  1 00:00:00 UTC 1970"),
        (0, 0, 0, "Mon Jan 02 15:04:05 -0700 2006", "Thu Jan 01 00:00:00 +0000 1970"),
        (0, 0, 0, "02 Jan 06 15:04 MST", "01 Jan 70 00:00 UTC"),
        (0, 0, 0, "02 Jan 06 15:04 -0700", "01 Jan 70 00:00 +0000"),
        (0, 0, 0, "Monday, 02-Jan-06 15:04:05 MST", "Thursday, 01-Jan-70 00:00:00 UTC"),
        (0, 0, 0, "Mon, 02 Jan 2006 15:04:05 MST", "Thu, 01 Jan 1970 00:00:00 UTC"),
        (0, 0, 0, "Mon, 02 Jan 2006 15:04:05 -0700", "Thu, 01 Jan 1970 00:00:00 +0000"),
        (0, 0, 0, "2006-01-02T15:04:05Z07:00", "1970-01-01T00:00:00Z"),
        (0, 0, 0, "2006-01-02T15:04:05.999999999Z07:00", "1970-01-01T00:00:00Z"),
        (0, 0, 0, "3:04PM", "12:00AM"),
        (0, 0, 0, "Jan _2 15:04:05", "Jan  1 00:00:00"),
        (0, 0, 0, "Jan _2 15:04:05.000", "Jan  1 00:00:00.000"),
        (0, 0, 0, "Jan _2 15:04:05.000000", "Jan  1 00:00:00.000000"),
        (0, 0, 0, "Jan _2 15:04:05.000000000", "Jan  1 00:00:00.000000000"),
        (0, 0, 0, "2006-01-02 15:04:05", "1970-01-01 00:00:00"),
        (0, 0, 0, "2006-01-02", "1970-01-01"),
        (0, 0, 0, "15:04:05", "00:00:00"),
        (
            0,
            0,
            0,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Thursday January  1   1 001 70 1 01 1 01 12 12 0 00 0 00 AM am UTC",
        ),
        (
            0,
            0,
            0,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+0000|+00:00|+00|Z|Z|Z|+000000|+00:00:00|Z|Z",
        ),
        (
            0,
            0,
            0,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".000||,000|||.0|.000000000||00.00|00",
        ),
        (
            0,
            0,
            0,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Thu Monthly Janx Jan_ January1 _1970 1970-001 00h00m Z 1.000.000 .00a",
        ),
        (0, 0, 0, "", ""),
        (0, 0, 0, "plain text", "plain text"),
        (0, 0, 0, "0", "0"),
        (0, 0, 0, "00", "00"),
        (0, 0, 0, "002006", "001070"),
        (0, 0, 0, "__2", "  1"),
        (1791374400, 123456789, 0, "15:04:05.000", "12:00:00.123"),
        (1791374400, 123456789, 0, "2006-01-02 15:04", "2026-10-07 12:00"),
        (1791374400, 123456789, 0, "Jan 2, 2006 at 3:04:05 PM", "Oct 7, 2026 at 12:00:00 PM"),
        (1791374400, 123456789, 0, "3:04:05 PM", "12:00:00 PM"),
        (1791374400, 123456789, 0, "2006-01-02T15:04:05.000Z", "2026-10-07T12:00:00.123Z"),
        (1791374400, 123456789, 0, "15:04:05", "12:00:00"),
        (1791374400, 123456789, 0, "01/02 03:04:05PM '06 -0700", "10/07 12:00:00PM '26 +0000"),
        (1791374400, 123456789, 0, "Mon Jan _2 15:04:05 2006", "Wed Oct  7 12:00:00 2026"),
        (1791374400, 123456789, 0, "Mon Jan _2 15:04:05 MST 2006", "Wed Oct  7 12:00:00 UTC 2026"),
        (1791374400, 123456789, 0, "Mon Jan 02 15:04:05 -0700 2006", "Wed Oct 07 12:00:00 +0000 2026"),
        (1791374400, 123456789, 0, "02 Jan 06 15:04 MST", "07 Oct 26 12:00 UTC"),
        (1791374400, 123456789, 0, "02 Jan 06 15:04 -0700", "07 Oct 26 12:00 +0000"),
        (1791374400, 123456789, 0, "Monday, 02-Jan-06 15:04:05 MST", "Wednesday, 07-Oct-26 12:00:00 UTC"),
        (1791374400, 123456789, 0, "Mon, 02 Jan 2006 15:04:05 MST", "Wed, 07 Oct 2026 12:00:00 UTC"),
        (1791374400, 123456789, 0, "Mon, 02 Jan 2006 15:04:05 -0700", "Wed, 07 Oct 2026 12:00:00 +0000"),
        (1791374400, 123456789, 0, "2006-01-02T15:04:05Z07:00", "2026-10-07T12:00:00Z"),
        (1791374400, 123456789, 0, "2006-01-02T15:04:05.999999999Z07:00", "2026-10-07T12:00:00.123456789Z"),
        (1791374400, 123456789, 0, "3:04PM", "12:00PM"),
        (1791374400, 123456789, 0, "Jan _2 15:04:05", "Oct  7 12:00:00"),
        (1791374400, 123456789, 0, "Jan _2 15:04:05.000", "Oct  7 12:00:00.123"),
        (1791374400, 123456789, 0, "Jan _2 15:04:05.000000", "Oct  7 12:00:00.123456"),
        (1791374400, 123456789, 0, "Jan _2 15:04:05.000000000", "Oct  7 12:00:00.123456789"),
        (1791374400, 123456789, 0, "2006-01-02 15:04:05", "2026-10-07 12:00:00"),
        (1791374400, 123456789, 0, "2006-01-02", "2026-10-07"),
        (1791374400, 123456789, 0, "15:04:05", "12:00:00"),
        (
            1791374400,
            123456789,
            0,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Wednesday October  7 280 280 26 10 10 7 07 12 12 0 00 0 00 PM pm UTC",
        ),
        (
            1791374400,
            123456789,
            0,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+0000|+00:00|+00|Z|Z|Z|+000000|+00:00:00|Z|Z",
        ),
        (
            1791374400,
            123456789,
            0,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".123|.123|,123|,123|.1|.1|.123456789|.123456789|00.12|00,12",
        ),
        (
            1791374400,
            123456789,
            0,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Wed Monthly Janx Oct_ October7 _2026 2026-280 12h00m Z 10.123.123 .12a",
        ),
        (1791374400, 123456789, 0, "", ""),
        (1791374400, 123456789, 0, "plain text", "plain text"),
        (1791374400, 123456789, 0, "0", "0"),
        (1791374400, 123456789, 0, "00", "00"),
        (1791374400, 123456789, 0, "002006", "280026"),
        (1791374400, 123456789, 0, "__2", "280"),
        (1791374400, 123456789, -10800, "15:04:05.000", "09:00:00.123"),
        (1791374400, 123456789, -10800, "2006-01-02 15:04", "2026-10-07 09:00"),
        (1791374400, 123456789, -10800, "Jan 2, 2006 at 3:04:05 PM", "Oct 7, 2026 at 9:00:00 AM"),
        (1791374400, 123456789, -10800, "3:04:05 PM", "9:00:00 AM"),
        (1791374400, 123456789, -10800, "2006-01-02T15:04:05.000Z", "2026-10-07T09:00:00.123Z"),
        (1791374400, 123456789, -10800, "15:04:05", "09:00:00"),
        (1791374400, 123456789, -10800, "01/02 03:04:05PM '06 -0700", "10/07 09:00:00AM '26 -0300"),
        (1791374400, 123456789, -10800, "Mon Jan _2 15:04:05 2006", "Wed Oct  7 09:00:00 2026"),
        (1791374400, 123456789, -10800, "Mon Jan _2 15:04:05 MST 2006", "Wed Oct  7 09:00:00 -0300 2026"),
        (1791374400, 123456789, -10800, "Mon Jan 02 15:04:05 -0700 2006", "Wed Oct 07 09:00:00 -0300 2026"),
        (1791374400, 123456789, -10800, "02 Jan 06 15:04 MST", "07 Oct 26 09:00 -0300"),
        (1791374400, 123456789, -10800, "02 Jan 06 15:04 -0700", "07 Oct 26 09:00 -0300"),
        (
            1791374400,
            123456789,
            -10800,
            "Monday, 02-Jan-06 15:04:05 MST",
            "Wednesday, 07-Oct-26 09:00:00 -0300",
        ),
        (1791374400, 123456789, -10800, "Mon, 02 Jan 2006 15:04:05 MST", "Wed, 07 Oct 2026 09:00:00 -0300"),
        (1791374400, 123456789, -10800, "Mon, 02 Jan 2006 15:04:05 -0700", "Wed, 07 Oct 2026 09:00:00 -0300"),
        (1791374400, 123456789, -10800, "2006-01-02T15:04:05Z07:00", "2026-10-07T09:00:00-03:00"),
        (
            1791374400,
            123456789,
            -10800,
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00.123456789-03:00",
        ),
        (1791374400, 123456789, -10800, "3:04PM", "9:00AM"),
        (1791374400, 123456789, -10800, "Jan _2 15:04:05", "Oct  7 09:00:00"),
        (1791374400, 123456789, -10800, "Jan _2 15:04:05.000", "Oct  7 09:00:00.123"),
        (1791374400, 123456789, -10800, "Jan _2 15:04:05.000000", "Oct  7 09:00:00.123456"),
        (1791374400, 123456789, -10800, "Jan _2 15:04:05.000000000", "Oct  7 09:00:00.123456789"),
        (1791374400, 123456789, -10800, "2006-01-02 15:04:05", "2026-10-07 09:00:00"),
        (1791374400, 123456789, -10800, "2006-01-02", "2026-10-07"),
        (1791374400, 123456789, -10800, "15:04:05", "09:00:00"),
        (
            1791374400,
            123456789,
            -10800,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Wednesday October  7 280 280 26 10 10 7 07 9 09 0 00 0 00 AM am -0300",
        ),
        (
            1791374400,
            123456789,
            -10800,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "-0300|-03:00|-03|-03:00|-0300|-03|-030000|-03:00:00|-030000|-03:00:00",
        ),
        (
            1791374400,
            123456789,
            -10800,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".123|.123|,123|,123|.1|.1|.123456789|.123456789|00.12|00,12",
        ),
        (
            1791374400,
            123456789,
            -10800,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Wed Monthly Janx Oct_ October7 _2026 2026-280 09h00m Z 10.123.123 .12a",
        ),
        (1791374400, 123456789, -10800, "", ""),
        (1791374400, 123456789, -10800, "plain text", "plain text"),
        (1791374400, 123456789, -10800, "0", "0"),
        (1791374400, 123456789, -10800, "00", "00"),
        (1791374400, 123456789, -10800, "002006", "280026"),
        (1791374400, 123456789, -10800, "__2", "280"),
        (1791374400, 500000000, 19800, "15:04:05.000", "17:30:00.500"),
        (1791374400, 500000000, 19800, "2006-01-02 15:04", "2026-10-07 17:30"),
        (1791374400, 500000000, 19800, "Jan 2, 2006 at 3:04:05 PM", "Oct 7, 2026 at 5:30:00 PM"),
        (1791374400, 500000000, 19800, "3:04:05 PM", "5:30:00 PM"),
        (1791374400, 500000000, 19800, "2006-01-02T15:04:05.000Z", "2026-10-07T17:30:00.500Z"),
        (1791374400, 500000000, 19800, "15:04:05", "17:30:00"),
        (1791374400, 500000000, 19800, "01/02 03:04:05PM '06 -0700", "10/07 05:30:00PM '26 +0530"),
        (1791374400, 500000000, 19800, "Mon Jan _2 15:04:05 2006", "Wed Oct  7 17:30:00 2026"),
        (1791374400, 500000000, 19800, "Mon Jan _2 15:04:05 MST 2006", "Wed Oct  7 17:30:00 +0530 2026"),
        (1791374400, 500000000, 19800, "Mon Jan 02 15:04:05 -0700 2006", "Wed Oct 07 17:30:00 +0530 2026"),
        (1791374400, 500000000, 19800, "02 Jan 06 15:04 MST", "07 Oct 26 17:30 +0530"),
        (1791374400, 500000000, 19800, "02 Jan 06 15:04 -0700", "07 Oct 26 17:30 +0530"),
        (
            1791374400,
            500000000,
            19800,
            "Monday, 02-Jan-06 15:04:05 MST",
            "Wednesday, 07-Oct-26 17:30:00 +0530",
        ),
        (1791374400, 500000000, 19800, "Mon, 02 Jan 2006 15:04:05 MST", "Wed, 07 Oct 2026 17:30:00 +0530"),
        (1791374400, 500000000, 19800, "Mon, 02 Jan 2006 15:04:05 -0700", "Wed, 07 Oct 2026 17:30:00 +0530"),
        (1791374400, 500000000, 19800, "2006-01-02T15:04:05Z07:00", "2026-10-07T17:30:00+05:30"),
        (1791374400, 500000000, 19800, "2006-01-02T15:04:05.999999999Z07:00", "2026-10-07T17:30:00.5+05:30"),
        (1791374400, 500000000, 19800, "3:04PM", "5:30PM"),
        (1791374400, 500000000, 19800, "Jan _2 15:04:05", "Oct  7 17:30:00"),
        (1791374400, 500000000, 19800, "Jan _2 15:04:05.000", "Oct  7 17:30:00.500"),
        (1791374400, 500000000, 19800, "Jan _2 15:04:05.000000", "Oct  7 17:30:00.500000"),
        (1791374400, 500000000, 19800, "Jan _2 15:04:05.000000000", "Oct  7 17:30:00.500000000"),
        (1791374400, 500000000, 19800, "2006-01-02 15:04:05", "2026-10-07 17:30:00"),
        (1791374400, 500000000, 19800, "2006-01-02", "2026-10-07"),
        (1791374400, 500000000, 19800, "15:04:05", "17:30:00"),
        (
            1791374400,
            500000000,
            19800,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Wednesday October  7 280 280 26 10 10 7 07 5 05 30 30 0 00 PM pm +0530",
        ),
        (
            1791374400,
            500000000,
            19800,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+0530|+05:30|+05|+05:30|+0530|+05|+053000|+05:30:00|+053000|+05:30:00",
        ),
        (
            1791374400,
            500000000,
            19800,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".500|.5|,500|,5|.5|.5|.500000000|.5|00.50|00,5",
        ),
        (
            1791374400,
            500000000,
            19800,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Wed Monthly Janx Oct_ October7 _2026 2026-280 17h30m Z 10.500.500 .50a",
        ),
        (1791374400, 500000000, 19800, "", ""),
        (1791374400, 500000000, 19800, "plain text", "plain text"),
        (1791374400, 500000000, 19800, "0", "0"),
        (1791374400, 500000000, 19800, "00", "00"),
        (1791374400, 500000000, 19800, "002006", "280026"),
        (1791374400, 500000000, 19800, "__2", "280"),
        (1791374400, 0, 50400, "15:04:05.000", "02:00:00.000"),
        (1791374400, 0, 50400, "2006-01-02 15:04", "2026-10-08 02:00"),
        (1791374400, 0, 50400, "Jan 2, 2006 at 3:04:05 PM", "Oct 8, 2026 at 2:00:00 AM"),
        (1791374400, 0, 50400, "3:04:05 PM", "2:00:00 AM"),
        (1791374400, 0, 50400, "2006-01-02T15:04:05.000Z", "2026-10-08T02:00:00.000Z"),
        (1791374400, 0, 50400, "15:04:05", "02:00:00"),
        (1791374400, 0, 50400, "01/02 03:04:05PM '06 -0700", "10/08 02:00:00AM '26 +1400"),
        (1791374400, 0, 50400, "Mon Jan _2 15:04:05 2006", "Thu Oct  8 02:00:00 2026"),
        (1791374400, 0, 50400, "Mon Jan _2 15:04:05 MST 2006", "Thu Oct  8 02:00:00 +1400 2026"),
        (1791374400, 0, 50400, "Mon Jan 02 15:04:05 -0700 2006", "Thu Oct 08 02:00:00 +1400 2026"),
        (1791374400, 0, 50400, "02 Jan 06 15:04 MST", "08 Oct 26 02:00 +1400"),
        (1791374400, 0, 50400, "02 Jan 06 15:04 -0700", "08 Oct 26 02:00 +1400"),
        (1791374400, 0, 50400, "Monday, 02-Jan-06 15:04:05 MST", "Thursday, 08-Oct-26 02:00:00 +1400"),
        (1791374400, 0, 50400, "Mon, 02 Jan 2006 15:04:05 MST", "Thu, 08 Oct 2026 02:00:00 +1400"),
        (1791374400, 0, 50400, "Mon, 02 Jan 2006 15:04:05 -0700", "Thu, 08 Oct 2026 02:00:00 +1400"),
        (1791374400, 0, 50400, "2006-01-02T15:04:05Z07:00", "2026-10-08T02:00:00+14:00"),
        (1791374400, 0, 50400, "2006-01-02T15:04:05.999999999Z07:00", "2026-10-08T02:00:00+14:00"),
        (1791374400, 0, 50400, "3:04PM", "2:00AM"),
        (1791374400, 0, 50400, "Jan _2 15:04:05", "Oct  8 02:00:00"),
        (1791374400, 0, 50400, "Jan _2 15:04:05.000", "Oct  8 02:00:00.000"),
        (1791374400, 0, 50400, "Jan _2 15:04:05.000000", "Oct  8 02:00:00.000000"),
        (1791374400, 0, 50400, "Jan _2 15:04:05.000000000", "Oct  8 02:00:00.000000000"),
        (1791374400, 0, 50400, "2006-01-02 15:04:05", "2026-10-08 02:00:00"),
        (1791374400, 0, 50400, "2006-01-02", "2026-10-08"),
        (1791374400, 0, 50400, "15:04:05", "02:00:00"),
        (
            1791374400,
            0,
            50400,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Thursday October  8 281 281 26 10 10 8 08 2 02 0 00 0 00 AM am +1400",
        ),
        (
            1791374400,
            0,
            50400,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+1400|+14:00|+14|+14:00|+1400|+14|+140000|+14:00:00|+140000|+14:00:00",
        ),
        (
            1791374400,
            0,
            50400,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".000||,000|||.0|.000000000||00.00|00",
        ),
        (
            1791374400,
            0,
            50400,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Thu Monthly Janx Oct_ October8 _2026 2026-281 02h00m Z 10.000.000 .00a",
        ),
        (1791374400, 0, 50400, "", ""),
        (1791374400, 0, 50400, "plain text", "plain text"),
        (1791374400, 0, 50400, "0", "0"),
        (1791374400, 0, 50400, "00", "00"),
        (1791374400, 0, 50400, "002006", "281026"),
        (1791374400, 0, 50400, "__2", "281"),
        (-1, 999999999, 0, "15:04:05.000", "23:59:59.999"),
        (-1, 999999999, 0, "2006-01-02 15:04", "1969-12-31 23:59"),
        (-1, 999999999, 0, "Jan 2, 2006 at 3:04:05 PM", "Dec 31, 1969 at 11:59:59 PM"),
        (-1, 999999999, 0, "3:04:05 PM", "11:59:59 PM"),
        (-1, 999999999, 0, "2006-01-02T15:04:05.000Z", "1969-12-31T23:59:59.999Z"),
        (-1, 999999999, 0, "15:04:05", "23:59:59"),
        (-1, 999999999, 0, "01/02 03:04:05PM '06 -0700", "12/31 11:59:59PM '69 +0000"),
        (-1, 999999999, 0, "Mon Jan _2 15:04:05 2006", "Wed Dec 31 23:59:59 1969"),
        (-1, 999999999, 0, "Mon Jan _2 15:04:05 MST 2006", "Wed Dec 31 23:59:59 UTC 1969"),
        (-1, 999999999, 0, "Mon Jan 02 15:04:05 -0700 2006", "Wed Dec 31 23:59:59 +0000 1969"),
        (-1, 999999999, 0, "02 Jan 06 15:04 MST", "31 Dec 69 23:59 UTC"),
        (-1, 999999999, 0, "02 Jan 06 15:04 -0700", "31 Dec 69 23:59 +0000"),
        (-1, 999999999, 0, "Monday, 02-Jan-06 15:04:05 MST", "Wednesday, 31-Dec-69 23:59:59 UTC"),
        (-1, 999999999, 0, "Mon, 02 Jan 2006 15:04:05 MST", "Wed, 31 Dec 1969 23:59:59 UTC"),
        (-1, 999999999, 0, "Mon, 02 Jan 2006 15:04:05 -0700", "Wed, 31 Dec 1969 23:59:59 +0000"),
        (-1, 999999999, 0, "2006-01-02T15:04:05Z07:00", "1969-12-31T23:59:59Z"),
        (-1, 999999999, 0, "2006-01-02T15:04:05.999999999Z07:00", "1969-12-31T23:59:59.999999999Z"),
        (-1, 999999999, 0, "3:04PM", "11:59PM"),
        (-1, 999999999, 0, "Jan _2 15:04:05", "Dec 31 23:59:59"),
        (-1, 999999999, 0, "Jan _2 15:04:05.000", "Dec 31 23:59:59.999"),
        (-1, 999999999, 0, "Jan _2 15:04:05.000000", "Dec 31 23:59:59.999999"),
        (-1, 999999999, 0, "Jan _2 15:04:05.000000000", "Dec 31 23:59:59.999999999"),
        (-1, 999999999, 0, "2006-01-02 15:04:05", "1969-12-31 23:59:59"),
        (-1, 999999999, 0, "2006-01-02", "1969-12-31"),
        (-1, 999999999, 0, "15:04:05", "23:59:59"),
        (
            -1,
            999999999,
            0,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Wednesday December 31 365 365 69 12 12 31 31 11 11 59 59 59 59 PM pm UTC",
        ),
        (
            -1,
            999999999,
            0,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+0000|+00:00|+00|Z|Z|Z|+000000|+00:00:00|Z|Z",
        ),
        (
            -1,
            999999999,
            0,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".999|.999|,999|,999|.9|.9|.999999999|.999999999|59.99|59,99",
        ),
        (
            -1,
            999999999,
            0,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Wed Monthly Janx Dec_ December31 _1969 1969-365 23h59m Z 12.999.999 .99a",
        ),
        (-1, 999999999, 0, "", ""),
        (-1, 999999999, 0, "plain text", "plain text"),
        (-1, 999999999, 0, "0", "0"),
        (-1, 999999999, 0, "00", "00"),
        (-1, 999999999, 0, "002006", "365069"),
        (-1, 999999999, 0, "__2", "365"),
        (-62135596800, 0, 0, "15:04:05.000", "00:00:00.000"),
        (-62135596800, 0, 0, "2006-01-02 15:04", "0001-01-01 00:00"),
        (-62135596800, 0, 0, "Jan 2, 2006 at 3:04:05 PM", "Jan 1, 0001 at 12:00:00 AM"),
        (-62135596800, 0, 0, "3:04:05 PM", "12:00:00 AM"),
        (-62135596800, 0, 0, "2006-01-02T15:04:05.000Z", "0001-01-01T00:00:00.000Z"),
        (-62135596800, 0, 0, "15:04:05", "00:00:00"),
        (-62135596800, 0, 0, "01/02 03:04:05PM '06 -0700", "01/01 12:00:00AM '01 +0000"),
        (-62135596800, 0, 0, "Mon Jan _2 15:04:05 2006", "Mon Jan  1 00:00:00 0001"),
        (-62135596800, 0, 0, "Mon Jan _2 15:04:05 MST 2006", "Mon Jan  1 00:00:00 UTC 0001"),
        (-62135596800, 0, 0, "Mon Jan 02 15:04:05 -0700 2006", "Mon Jan 01 00:00:00 +0000 0001"),
        (-62135596800, 0, 0, "02 Jan 06 15:04 MST", "01 Jan 01 00:00 UTC"),
        (-62135596800, 0, 0, "02 Jan 06 15:04 -0700", "01 Jan 01 00:00 +0000"),
        (-62135596800, 0, 0, "Monday, 02-Jan-06 15:04:05 MST", "Monday, 01-Jan-01 00:00:00 UTC"),
        (-62135596800, 0, 0, "Mon, 02 Jan 2006 15:04:05 MST", "Mon, 01 Jan 0001 00:00:00 UTC"),
        (-62135596800, 0, 0, "Mon, 02 Jan 2006 15:04:05 -0700", "Mon, 01 Jan 0001 00:00:00 +0000"),
        (-62135596800, 0, 0, "2006-01-02T15:04:05Z07:00", "0001-01-01T00:00:00Z"),
        (-62135596800, 0, 0, "2006-01-02T15:04:05.999999999Z07:00", "0001-01-01T00:00:00Z"),
        (-62135596800, 0, 0, "3:04PM", "12:00AM"),
        (-62135596800, 0, 0, "Jan _2 15:04:05", "Jan  1 00:00:00"),
        (-62135596800, 0, 0, "Jan _2 15:04:05.000", "Jan  1 00:00:00.000"),
        (-62135596800, 0, 0, "Jan _2 15:04:05.000000", "Jan  1 00:00:00.000000"),
        (-62135596800, 0, 0, "Jan _2 15:04:05.000000000", "Jan  1 00:00:00.000000000"),
        (-62135596800, 0, 0, "2006-01-02 15:04:05", "0001-01-01 00:00:00"),
        (-62135596800, 0, 0, "2006-01-02", "0001-01-01"),
        (-62135596800, 0, 0, "15:04:05", "00:00:00"),
        (
            -62135596800,
            0,
            0,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Monday January  1   1 001 01 1 01 1 01 12 12 0 00 0 00 AM am UTC",
        ),
        (
            -62135596800,
            0,
            0,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+0000|+00:00|+00|Z|Z|Z|+000000|+00:00:00|Z|Z",
        ),
        (
            -62135596800,
            0,
            0,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".000||,000|||.0|.000000000||00.00|00",
        ),
        (
            -62135596800,
            0,
            0,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Mon Monthly Janx Jan_ January1 _0001 0001-001 00h00m Z 1.000.000 .00a",
        ),
        (-62135596800, 0, 0, "", ""),
        (-62135596800, 0, 0, "plain text", "plain text"),
        (-62135596800, 0, 0, "0", "0"),
        (-62135596800, 0, 0, "00", "00"),
        (-62135596800, 0, 0, "002006", "001001"),
        (-62135596800, 0, 0, "__2", "  1"),
        (253402300800, 5, 0, "15:04:05.000", "00:00:00.000"),
        (253402300800, 5, 0, "2006-01-02 15:04", "10000-01-01 00:00"),
        (253402300800, 5, 0, "Jan 2, 2006 at 3:04:05 PM", "Jan 1, 10000 at 12:00:00 AM"),
        (253402300800, 5, 0, "3:04:05 PM", "12:00:00 AM"),
        (253402300800, 5, 0, "2006-01-02T15:04:05.000Z", "10000-01-01T00:00:00.000Z"),
        (253402300800, 5, 0, "15:04:05", "00:00:00"),
        (253402300800, 5, 0, "01/02 03:04:05PM '06 -0700", "01/01 12:00:00AM '00 +0000"),
        (253402300800, 5, 0, "Mon Jan _2 15:04:05 2006", "Sat Jan  1 00:00:00 10000"),
        (253402300800, 5, 0, "Mon Jan _2 15:04:05 MST 2006", "Sat Jan  1 00:00:00 UTC 10000"),
        (253402300800, 5, 0, "Mon Jan 02 15:04:05 -0700 2006", "Sat Jan 01 00:00:00 +0000 10000"),
        (253402300800, 5, 0, "02 Jan 06 15:04 MST", "01 Jan 00 00:00 UTC"),
        (253402300800, 5, 0, "02 Jan 06 15:04 -0700", "01 Jan 00 00:00 +0000"),
        (253402300800, 5, 0, "Monday, 02-Jan-06 15:04:05 MST", "Saturday, 01-Jan-00 00:00:00 UTC"),
        (253402300800, 5, 0, "Mon, 02 Jan 2006 15:04:05 MST", "Sat, 01 Jan 10000 00:00:00 UTC"),
        (253402300800, 5, 0, "Mon, 02 Jan 2006 15:04:05 -0700", "Sat, 01 Jan 10000 00:00:00 +0000"),
        (253402300800, 5, 0, "2006-01-02T15:04:05Z07:00", "10000-01-01T00:00:00Z"),
        (253402300800, 5, 0, "2006-01-02T15:04:05.999999999Z07:00", "10000-01-01T00:00:00.000000005Z"),
        (253402300800, 5, 0, "3:04PM", "12:00AM"),
        (253402300800, 5, 0, "Jan _2 15:04:05", "Jan  1 00:00:00"),
        (253402300800, 5, 0, "Jan _2 15:04:05.000", "Jan  1 00:00:00.000"),
        (253402300800, 5, 0, "Jan _2 15:04:05.000000", "Jan  1 00:00:00.000000"),
        (253402300800, 5, 0, "Jan _2 15:04:05.000000000", "Jan  1 00:00:00.000000005"),
        (253402300800, 5, 0, "2006-01-02 15:04:05", "10000-01-01 00:00:00"),
        (253402300800, 5, 0, "2006-01-02", "10000-01-01"),
        (253402300800, 5, 0, "15:04:05", "00:00:00"),
        (
            253402300800,
            5,
            0,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Saturday January  1   1 001 00 1 01 1 01 12 12 0 00 0 00 AM am UTC",
        ),
        (
            253402300800,
            5,
            0,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+0000|+00:00|+00|Z|Z|Z|+000000|+00:00:00|Z|Z",
        ),
        (
            253402300800,
            5,
            0,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".000||,000|||.0|.000000005|.000000005|00.00|00",
        ),
        (
            253402300800,
            5,
            0,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Sat Monthly Janx Jan_ January1 _10000 10000-001 00h00m Z 1.000.000 .00a",
        ),
        (253402300800, 5, 0, "", ""),
        (253402300800, 5, 0, "plain text", "plain text"),
        (253402300800, 5, 0, "0", "0"),
        (253402300800, 5, 0, "00", "00"),
        (253402300800, 5, 0, "002006", "001000"),
        (253402300800, 5, 0, "__2", "  1"),
        (1791331200, 0, 0, "15:04:05.000", "00:00:00.000"),
        (1791331200, 0, 0, "2006-01-02 15:04", "2026-10-07 00:00"),
        (1791331200, 0, 0, "Jan 2, 2006 at 3:04:05 PM", "Oct 7, 2026 at 12:00:00 AM"),
        (1791331200, 0, 0, "3:04:05 PM", "12:00:00 AM"),
        (1791331200, 0, 0, "2006-01-02T15:04:05.000Z", "2026-10-07T00:00:00.000Z"),
        (1791331200, 0, 0, "15:04:05", "00:00:00"),
        (1791331200, 0, 0, "01/02 03:04:05PM '06 -0700", "10/07 12:00:00AM '26 +0000"),
        (1791331200, 0, 0, "Mon Jan _2 15:04:05 2006", "Wed Oct  7 00:00:00 2026"),
        (1791331200, 0, 0, "Mon Jan _2 15:04:05 MST 2006", "Wed Oct  7 00:00:00 UTC 2026"),
        (1791331200, 0, 0, "Mon Jan 02 15:04:05 -0700 2006", "Wed Oct 07 00:00:00 +0000 2026"),
        (1791331200, 0, 0, "02 Jan 06 15:04 MST", "07 Oct 26 00:00 UTC"),
        (1791331200, 0, 0, "02 Jan 06 15:04 -0700", "07 Oct 26 00:00 +0000"),
        (1791331200, 0, 0, "Monday, 02-Jan-06 15:04:05 MST", "Wednesday, 07-Oct-26 00:00:00 UTC"),
        (1791331200, 0, 0, "Mon, 02 Jan 2006 15:04:05 MST", "Wed, 07 Oct 2026 00:00:00 UTC"),
        (1791331200, 0, 0, "Mon, 02 Jan 2006 15:04:05 -0700", "Wed, 07 Oct 2026 00:00:00 +0000"),
        (1791331200, 0, 0, "2006-01-02T15:04:05Z07:00", "2026-10-07T00:00:00Z"),
        (1791331200, 0, 0, "2006-01-02T15:04:05.999999999Z07:00", "2026-10-07T00:00:00Z"),
        (1791331200, 0, 0, "3:04PM", "12:00AM"),
        (1791331200, 0, 0, "Jan _2 15:04:05", "Oct  7 00:00:00"),
        (1791331200, 0, 0, "Jan _2 15:04:05.000", "Oct  7 00:00:00.000"),
        (1791331200, 0, 0, "Jan _2 15:04:05.000000", "Oct  7 00:00:00.000000"),
        (1791331200, 0, 0, "Jan _2 15:04:05.000000000", "Oct  7 00:00:00.000000000"),
        (1791331200, 0, 0, "2006-01-02 15:04:05", "2026-10-07 00:00:00"),
        (1791331200, 0, 0, "2006-01-02", "2026-10-07"),
        (1791331200, 0, 0, "15:04:05", "00:00:00"),
        (
            1791331200,
            0,
            0,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Wednesday October  7 280 280 26 10 10 7 07 12 12 0 00 0 00 AM am UTC",
        ),
        (
            1791331200,
            0,
            0,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+0000|+00:00|+00|Z|Z|Z|+000000|+00:00:00|Z|Z",
        ),
        (
            1791331200,
            0,
            0,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".000||,000|||.0|.000000000||00.00|00",
        ),
        (
            1791331200,
            0,
            0,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Wed Monthly Janx Oct_ October7 _2026 2026-280 00h00m Z 10.000.000 .00a",
        ),
        (1791331200, 0, 0, "", ""),
        (1791331200, 0, 0, "plain text", "plain text"),
        (1791331200, 0, 0, "0", "0"),
        (1791331200, 0, 0, "00", "00"),
        (1791331200, 0, 0, "002006", "280026"),
        (1791331200, 0, 0, "__2", "280"),
        (1791374399, 1000, -1815, "15:04:05.000", "11:29:44.000"),
        (1791374399, 1000, -1815, "2006-01-02 15:04", "2026-10-07 11:29"),
        (1791374399, 1000, -1815, "Jan 2, 2006 at 3:04:05 PM", "Oct 7, 2026 at 11:29:44 AM"),
        (1791374399, 1000, -1815, "3:04:05 PM", "11:29:44 AM"),
        (1791374399, 1000, -1815, "2006-01-02T15:04:05.000Z", "2026-10-07T11:29:44.000Z"),
        (1791374399, 1000, -1815, "15:04:05", "11:29:44"),
        (1791374399, 1000, -1815, "01/02 03:04:05PM '06 -0700", "10/07 11:29:44AM '26 -0030"),
        (1791374399, 1000, -1815, "Mon Jan _2 15:04:05 2006", "Wed Oct  7 11:29:44 2026"),
        (1791374399, 1000, -1815, "Mon Jan _2 15:04:05 MST 2006", "Wed Oct  7 11:29:44 -0030 2026"),
        (1791374399, 1000, -1815, "Mon Jan 02 15:04:05 -0700 2006", "Wed Oct 07 11:29:44 -0030 2026"),
        (1791374399, 1000, -1815, "02 Jan 06 15:04 MST", "07 Oct 26 11:29 -0030"),
        (1791374399, 1000, -1815, "02 Jan 06 15:04 -0700", "07 Oct 26 11:29 -0030"),
        (1791374399, 1000, -1815, "Monday, 02-Jan-06 15:04:05 MST", "Wednesday, 07-Oct-26 11:29:44 -0030"),
        (1791374399, 1000, -1815, "Mon, 02 Jan 2006 15:04:05 MST", "Wed, 07 Oct 2026 11:29:44 -0030"),
        (1791374399, 1000, -1815, "Mon, 02 Jan 2006 15:04:05 -0700", "Wed, 07 Oct 2026 11:29:44 -0030"),
        (1791374399, 1000, -1815, "2006-01-02T15:04:05Z07:00", "2026-10-07T11:29:44-00:30"),
        (1791374399, 1000, -1815, "2006-01-02T15:04:05.999999999Z07:00", "2026-10-07T11:29:44.000001-00:30"),
        (1791374399, 1000, -1815, "3:04PM", "11:29AM"),
        (1791374399, 1000, -1815, "Jan _2 15:04:05", "Oct  7 11:29:44"),
        (1791374399, 1000, -1815, "Jan _2 15:04:05.000", "Oct  7 11:29:44.000"),
        (1791374399, 1000, -1815, "Jan _2 15:04:05.000000", "Oct  7 11:29:44.000001"),
        (1791374399, 1000, -1815, "Jan _2 15:04:05.000000000", "Oct  7 11:29:44.000001000"),
        (1791374399, 1000, -1815, "2006-01-02 15:04:05", "2026-10-07 11:29:44"),
        (1791374399, 1000, -1815, "2006-01-02", "2026-10-07"),
        (1791374399, 1000, -1815, "15:04:05", "11:29:44"),
        (
            1791374399,
            1000,
            -1815,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Wednesday October  7 280 280 26 10 10 7 07 11 11 29 29 44 44 AM am -0030",
        ),
        (
            1791374399,
            1000,
            -1815,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "-0030|-00:30|-00|-00:30|-0030|-00|-003015|-00:30:15|-003015|-00:30:15",
        ),
        (
            1791374399,
            1000,
            -1815,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".000||,000|||.0|.000001000|.000001|44.00|44",
        ),
        (
            1791374399,
            1000,
            -1815,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Wed Monthly Janx Oct_ October7 _2026 2026-280 11h29m Z 10.000.000 .00a",
        ),
        (1791374399, 1000, -1815, "", ""),
        (1791374399, 1000, -1815, "plain text", "plain text"),
        (1791374399, 1000, -1815, "0", "0"),
        (1791374399, 1000, -1815, "00", "00"),
        (1791374399, 1000, -1815, "002006", "280026"),
        (1791374399, 1000, -1815, "__2", "280"),
        (-62198755200, 0, 0, "15:04:05.000", "00:00:00.000"),
        (-62198755200, 0, 0, "2006-01-02 15:04", "-0001-01-01 00:00"),
        (-62198755200, 0, 0, "Jan 2, 2006 at 3:04:05 PM", "Jan 1, -0001 at 12:00:00 AM"),
        (-62198755200, 0, 0, "3:04:05 PM", "12:00:00 AM"),
        (-62198755200, 0, 0, "2006-01-02T15:04:05.000Z", "-0001-01-01T00:00:00.000Z"),
        (-62198755200, 0, 0, "15:04:05", "00:00:00"),
        (-62198755200, 0, 0, "01/02 03:04:05PM '06 -0700", "01/01 12:00:00AM '01 +0000"),
        (-62198755200, 0, 0, "Mon Jan _2 15:04:05 2006", "Fri Jan  1 00:00:00 -0001"),
        (-62198755200, 0, 0, "Mon Jan _2 15:04:05 MST 2006", "Fri Jan  1 00:00:00 UTC -0001"),
        (-62198755200, 0, 0, "Mon Jan 02 15:04:05 -0700 2006", "Fri Jan 01 00:00:00 +0000 -0001"),
        (-62198755200, 0, 0, "02 Jan 06 15:04 MST", "01 Jan 01 00:00 UTC"),
        (-62198755200, 0, 0, "02 Jan 06 15:04 -0700", "01 Jan 01 00:00 +0000"),
        (-62198755200, 0, 0, "Monday, 02-Jan-06 15:04:05 MST", "Friday, 01-Jan-01 00:00:00 UTC"),
        (-62198755200, 0, 0, "Mon, 02 Jan 2006 15:04:05 MST", "Fri, 01 Jan -0001 00:00:00 UTC"),
        (-62198755200, 0, 0, "Mon, 02 Jan 2006 15:04:05 -0700", "Fri, 01 Jan -0001 00:00:00 +0000"),
        (-62198755200, 0, 0, "2006-01-02T15:04:05Z07:00", "-0001-01-01T00:00:00Z"),
        (-62198755200, 0, 0, "2006-01-02T15:04:05.999999999Z07:00", "-0001-01-01T00:00:00Z"),
        (-62198755200, 0, 0, "3:04PM", "12:00AM"),
        (-62198755200, 0, 0, "Jan _2 15:04:05", "Jan  1 00:00:00"),
        (-62198755200, 0, 0, "Jan _2 15:04:05.000", "Jan  1 00:00:00.000"),
        (-62198755200, 0, 0, "Jan _2 15:04:05.000000", "Jan  1 00:00:00.000000"),
        (-62198755200, 0, 0, "Jan _2 15:04:05.000000000", "Jan  1 00:00:00.000000000"),
        (-62198755200, 0, 0, "2006-01-02 15:04:05", "-0001-01-01 00:00:00"),
        (-62198755200, 0, 0, "2006-01-02", "-0001-01-01"),
        (-62198755200, 0, 0, "15:04:05", "00:00:00"),
        (
            -62198755200,
            0,
            0,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Friday January  1   1 001 01 1 01 1 01 12 12 0 00 0 00 AM am UTC",
        ),
        (
            -62198755200,
            0,
            0,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+0000|+00:00|+00|Z|Z|Z|+000000|+00:00:00|Z|Z",
        ),
        (
            -62198755200,
            0,
            0,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".000||,000|||.0|.000000000||00.00|00",
        ),
        (
            -62198755200,
            0,
            0,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Fri Monthly Janx Jan_ January1 _-0001 -0001-001 00h00m Z 1.000.000 .00a",
        ),
        (-62198755200, 0, 0, "", ""),
        (-62198755200, 0, 0, "plain text", "plain text"),
        (-62198755200, 0, 0, "0", "0"),
        (-62198755200, 0, 0, "00", "00"),
        (-62198755200, 0, 0, "002006", "001001"),
        (-62198755200, 0, 0, "__2", "  1"),
        (1710000000, 10000000, -25200, "15:04:05.000", "09:00:00.010"),
        (1710000000, 10000000, -25200, "2006-01-02 15:04", "2024-03-09 09:00"),
        (1710000000, 10000000, -25200, "Jan 2, 2006 at 3:04:05 PM", "Mar 9, 2024 at 9:00:00 AM"),
        (1710000000, 10000000, -25200, "3:04:05 PM", "9:00:00 AM"),
        (1710000000, 10000000, -25200, "2006-01-02T15:04:05.000Z", "2024-03-09T09:00:00.010Z"),
        (1710000000, 10000000, -25200, "15:04:05", "09:00:00"),
        (1710000000, 10000000, -25200, "01/02 03:04:05PM '06 -0700", "03/09 09:00:00AM '24 -0700"),
        (1710000000, 10000000, -25200, "Mon Jan _2 15:04:05 2006", "Sat Mar  9 09:00:00 2024"),
        (1710000000, 10000000, -25200, "Mon Jan _2 15:04:05 MST 2006", "Sat Mar  9 09:00:00 -0700 2024"),
        (1710000000, 10000000, -25200, "Mon Jan 02 15:04:05 -0700 2006", "Sat Mar 09 09:00:00 -0700 2024"),
        (1710000000, 10000000, -25200, "02 Jan 06 15:04 MST", "09 Mar 24 09:00 -0700"),
        (1710000000, 10000000, -25200, "02 Jan 06 15:04 -0700", "09 Mar 24 09:00 -0700"),
        (
            1710000000,
            10000000,
            -25200,
            "Monday, 02-Jan-06 15:04:05 MST",
            "Saturday, 09-Mar-24 09:00:00 -0700",
        ),
        (1710000000, 10000000, -25200, "Mon, 02 Jan 2006 15:04:05 MST", "Sat, 09 Mar 2024 09:00:00 -0700"),
        (1710000000, 10000000, -25200, "Mon, 02 Jan 2006 15:04:05 -0700", "Sat, 09 Mar 2024 09:00:00 -0700"),
        (1710000000, 10000000, -25200, "2006-01-02T15:04:05Z07:00", "2024-03-09T09:00:00-07:00"),
        (1710000000, 10000000, -25200, "2006-01-02T15:04:05.999999999Z07:00", "2024-03-09T09:00:00.01-07:00"),
        (1710000000, 10000000, -25200, "3:04PM", "9:00AM"),
        (1710000000, 10000000, -25200, "Jan _2 15:04:05", "Mar  9 09:00:00"),
        (1710000000, 10000000, -25200, "Jan _2 15:04:05.000", "Mar  9 09:00:00.010"),
        (1710000000, 10000000, -25200, "Jan _2 15:04:05.000000", "Mar  9 09:00:00.010000"),
        (1710000000, 10000000, -25200, "Jan _2 15:04:05.000000000", "Mar  9 09:00:00.010000000"),
        (1710000000, 10000000, -25200, "2006-01-02 15:04:05", "2024-03-09 09:00:00"),
        (1710000000, 10000000, -25200, "2006-01-02", "2024-03-09"),
        (1710000000, 10000000, -25200, "15:04:05", "09:00:00"),
        (
            1710000000,
            10000000,
            -25200,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Saturday March  9  69 069 24 3 03 9 09 9 09 0 00 0 00 AM am -0700",
        ),
        (
            1710000000,
            10000000,
            -25200,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "-0700|-07:00|-07|-07:00|-0700|-07|-070000|-07:00:00|-070000|-07:00:00",
        ),
        (
            1710000000,
            10000000,
            -25200,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".010|.01|,010|,01||.0|.010000000|.01|00.01|00,01",
        ),
        (
            1710000000,
            10000000,
            -25200,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Sat Monthly Janx Mar_ March9 _2024 2024-069 09h00m Z 3.010.010 .01a",
        ),
        (1710000000, 10000000, -25200, "", ""),
        (1710000000, 10000000, -25200, "plain text", "plain text"),
        (1710000000, 10000000, -25200, "0", "0"),
        (1710000000, 10000000, -25200, "00", "00"),
        (1710000000, 10000000, -25200, "002006", "069024"),
        (1710000000, 10000000, -25200, "__2", " 69"),
        (1709294400, 0, 3600, "15:04:05.000", "13:00:00.000"),
        (1709294400, 0, 3600, "2006-01-02 15:04", "2024-03-01 13:00"),
        (1709294400, 0, 3600, "Jan 2, 2006 at 3:04:05 PM", "Mar 1, 2024 at 1:00:00 PM"),
        (1709294400, 0, 3600, "3:04:05 PM", "1:00:00 PM"),
        (1709294400, 0, 3600, "2006-01-02T15:04:05.000Z", "2024-03-01T13:00:00.000Z"),
        (1709294400, 0, 3600, "15:04:05", "13:00:00"),
        (1709294400, 0, 3600, "01/02 03:04:05PM '06 -0700", "03/01 01:00:00PM '24 +0100"),
        (1709294400, 0, 3600, "Mon Jan _2 15:04:05 2006", "Fri Mar  1 13:00:00 2024"),
        (1709294400, 0, 3600, "Mon Jan _2 15:04:05 MST 2006", "Fri Mar  1 13:00:00 +0100 2024"),
        (1709294400, 0, 3600, "Mon Jan 02 15:04:05 -0700 2006", "Fri Mar 01 13:00:00 +0100 2024"),
        (1709294400, 0, 3600, "02 Jan 06 15:04 MST", "01 Mar 24 13:00 +0100"),
        (1709294400, 0, 3600, "02 Jan 06 15:04 -0700", "01 Mar 24 13:00 +0100"),
        (1709294400, 0, 3600, "Monday, 02-Jan-06 15:04:05 MST", "Friday, 01-Mar-24 13:00:00 +0100"),
        (1709294400, 0, 3600, "Mon, 02 Jan 2006 15:04:05 MST", "Fri, 01 Mar 2024 13:00:00 +0100"),
        (1709294400, 0, 3600, "Mon, 02 Jan 2006 15:04:05 -0700", "Fri, 01 Mar 2024 13:00:00 +0100"),
        (1709294400, 0, 3600, "2006-01-02T15:04:05Z07:00", "2024-03-01T13:00:00+01:00"),
        (1709294400, 0, 3600, "2006-01-02T15:04:05.999999999Z07:00", "2024-03-01T13:00:00+01:00"),
        (1709294400, 0, 3600, "3:04PM", "1:00PM"),
        (1709294400, 0, 3600, "Jan _2 15:04:05", "Mar  1 13:00:00"),
        (1709294400, 0, 3600, "Jan _2 15:04:05.000", "Mar  1 13:00:00.000"),
        (1709294400, 0, 3600, "Jan _2 15:04:05.000000", "Mar  1 13:00:00.000000"),
        (1709294400, 0, 3600, "Jan _2 15:04:05.000000000", "Mar  1 13:00:00.000000000"),
        (1709294400, 0, 3600, "2006-01-02 15:04:05", "2024-03-01 13:00:00"),
        (1709294400, 0, 3600, "2006-01-02", "2024-03-01"),
        (1709294400, 0, 3600, "15:04:05", "13:00:00"),
        (
            1709294400,
            0,
            3600,
            "Monday January _2 __2 002 06 1 01 2 02 3 03 4 04 5 05 PM pm MST",
            "Friday March  1  61 061 24 3 03 1 01 1 01 0 00 0 00 PM pm +0100",
        ),
        (
            1709294400,
            0,
            3600,
            "-0700|-07:00|-07|Z07:00|Z0700|Z07|-070000|-07:00:00|Z070000|Z07:00:00",
            "+0100|+01:00|+01|+01:00|+0100|+01|+010000|+01:00:00|+010000|+01:00:00",
        ),
        (
            1709294400,
            0,
            3600,
            ".000|.999|,000|,999|.9|.0|.000000000|.999999999|05.00|05,99",
            ".000||,000|||.0|.000000000||00.00|00",
        ),
        (
            1709294400,
            0,
            3600,
            "Month Mon Monthly Janx Jan_ January2 _2006 2006-002 15h04m Z 1.000.000 .00a",
            "Month Fri Monthly Janx Mar_ March1 _2024 2024-061 13h00m Z 3.000.000 .00a",
        ),
        (1709294400, 0, 3600, "", ""),
        (1709294400, 0, 3600, "plain text", "plain text"),
        (1709294400, 0, 3600, "0", "0"),
        (1709294400, 0, 3600, "00", "00"),
        (1709294400, 0, 3600, "002006", "061024"),
        (1709294400, 0, 3600, "__2", " 61"),
    ];

    /// (function, layout, value, Ok((unix seconds, nanoseconds, offset)) or Err(Go's message))
    type ParseCase = (&'static str, &'static str, &'static str, Result<(i64, u32, i32), &'static str>);
    const PARSE_CASES: &[ParseCase] = &[
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T12:00:00.123Z",
            Ok((1791374400, 123000000, 0)),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T12:00:00.123Z",
            Ok((1791374400, 123000000, 0)),
        ),
        ("parse", "2006-01-02T15:04:05.999999999Z07:00", "2026-10-07T12:00:00Z", Ok((1791374400, 0, 0))),
        ("local", "2006-01-02T15:04:05.999999999Z07:00", "2026-10-07T12:00:00Z", Ok((1791374400, 0, 0))),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00.5-03:00",
            Ok((1791374400, 500000000, -10800)),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00.5-03:00",
            Ok((1791374400, 500000000, -10800)),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00,5-03:00",
            Ok((1791374400, 500000000, -10800)),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00,5-03:00",
            Ok((1791374400, 500000000, -10800)),
        ),
        ("parse", "2006-01-02T15:04:05.999999999Z07:00", "2026-10-07T9:00:00Z", Ok((1791363600, 0, 0))),
        ("local", "2006-01-02T15:04:05.999999999Z07:00", "2026-10-07T9:00:00Z", Ok((1791363600, 0, 0))),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00.123456789123Z",
            Ok((1791363600, 123456789, 0)),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00.123456789123Z",
            Ok((1791363600, 123456789, 0)),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00+24:00",
            Ok((1791277200, 0, 86400)),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00+24:00",
            Ok((1791277200, 0, 86400)),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00+25:00",
            Err("parsing time \"2026-10-07T09:00:00+25:00\": time zone offset hour out of range"),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00+25:00",
            Err("parsing time \"2026-10-07T09:00:00+25:00\": time zone offset hour out of range"),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00+05:61",
            Err("parsing time \"2026-10-07T09:00:00+05:61\": time zone offset minute out of range"),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T09:00:00+05:61",
            Err("parsing time \"2026-10-07T09:00:00+05:61\": time zone offset minute out of range"),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07",
            Err(
                "parsing time \"2026-10-07\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \"\" as \"T\"",
            ),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07",
            Err(
                "parsing time \"2026-10-07\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \"\" as \"T\"",
            ),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-02-30T00:00:00Z",
            Err("parsing time \"2026-02-30T00:00:00Z\": day out of range"),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-02-30T00:00:00Z",
            Err("parsing time \"2026-02-30T00:00:00Z\": day out of range"),
        ),
        ("parse", "2006-01-02T15:04:05.999999999Z07:00", "2024-02-29T00:00:00Z", Ok((1709164800, 0, 0))),
        ("local", "2006-01-02T15:04:05.999999999Z07:00", "2024-02-29T00:00:00Z", Ok((1709164800, 0, 0))),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-13-01T00:00:00Z",
            Err("parsing time \"2026-13-01T00:00:00Z\": month out of range"),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-13-01T00:00:00Z",
            Err("parsing time \"2026-13-01T00:00:00Z\": month out of range"),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T24:00:00Z",
            Err("parsing time \"2026-10-07T24:00:00Z\": hour out of range"),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T24:00:00Z",
            Err("parsing time \"2026-10-07T24:00:00Z\": hour out of range"),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T23:60:00Z",
            Err("parsing time \"2026-10-07T23:60:00Z\": minute out of range"),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T23:60:00Z",
            Err("parsing time \"2026-10-07T23:60:00Z\": minute out of range"),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T23:59:60Z",
            Err("parsing time \"2026-10-07T23:59:60Z\": second out of range"),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T23:59:60Z",
            Err("parsing time \"2026-10-07T23:59:60Z\": second out of range"),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T12:00:00Zjunk",
            Err("parsing time \"2026-10-07T12:00:00Zjunk\": extra text: \"junk\""),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T12:00:00Zjunk",
            Err("parsing time \"2026-10-07T12:00:00Zjunk\": extra text: \"junk\""),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07t12:00:00z",
            Err(
                "parsing time \"2026-10-07t12:00:00z\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \"t12:00:00z\" as \"T\"",
            ),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07t12:00:00z",
            Err(
                "parsing time \"2026-10-07t12:00:00z\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \"t12:00:00z\" as \"T\"",
            ),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "",
            Err(
                "parsing time \"\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \"\" as \"2006\"",
            ),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "",
            Err(
                "parsing time \"\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \"\" as \"2006\"",
            ),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "garbage",
            Err(
                "parsing time \"garbage\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \"garbage\" as \"2006\"",
            ),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "garbage",
            Err(
                "parsing time \"garbage\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \"garbage\" as \"2006\"",
            ),
        ),
        ("parse", "2006-01-02T15:04:05.999999999Z07:00", "0000-01-01T00:00:00Z", Ok((-62167219200, 0, 0))),
        ("local", "2006-01-02T15:04:05.999999999Z07:00", "0000-01-01T00:00:00Z", Ok((-62167219200, 0, 0))),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "9999-12-31T23:59:59.999999999Z",
            Ok((253402300799, 999999999, 0)),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "9999-12-31T23:59:59.999999999Z",
            Ok((253402300799, 999999999, 0)),
        ),
        (
            "parse",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T12:00:00.Z",
            Err(
                "parsing time \"2026-10-07T12:00:00.Z\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \".Z\" as \"Z07:00\"",
            ),
        ),
        (
            "local",
            "2006-01-02T15:04:05.999999999Z07:00",
            "2026-10-07T12:00:00.Z",
            Err(
                "parsing time \"2026-10-07T12:00:00.Z\" as \"2006-01-02T15:04:05.999999999Z07:00\": cannot parse \".Z\" as \"Z07:00\"",
            ),
        ),
        ("parse", "2006-01-02T15:04:05Z07:00", "2026-10-07T12:00:00.987Z", Ok((1791374400, 987000000, 0))),
        ("local", "2006-01-02T15:04:05Z07:00", "2026-10-07T12:00:00.987Z", Ok((1791374400, 987000000, 0))),
        ("parse", "2006-01-02 15:04", "2026-10-07 09:30", Ok((1791365400, 0, 0))),
        ("local", "2006-01-02 15:04", "2026-10-07 09:30", Ok((1791379800, 0, -14400))),
        ("parse", "2006-01-02 15:04", "2026-10-07  09:30", Ok((1791365400, 0, 0))),
        ("local", "2006-01-02 15:04", "2026-10-07  09:30", Ok((1791379800, 0, -14400))),
        ("parse", "2006-01-02 15:04", "2026-10-07 9:30", Ok((1791365400, 0, 0))),
        ("local", "2006-01-02 15:04", "2026-10-07 9:30", Ok((1791379800, 0, -14400))),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-10-07 09:3",
            Err("parsing time \"2026-10-07 09:3\" as \"2006-01-02 15:04\": cannot parse \"3\" as \"04\""),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-10-07 09:3",
            Err("parsing time \"2026-10-07 09:3\" as \"2006-01-02 15:04\": cannot parse \"3\" as \"04\""),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-10-07 09:30:00",
            Err("parsing time \"2026-10-07 09:30:00\": extra text: \":00\""),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-10-07 09:30:00",
            Err("parsing time \"2026-10-07 09:30:00\": extra text: \":00\""),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-10-07 09:30:15.25",
            Err("parsing time \"2026-10-07 09:30:15.25\": extra text: \":15.25\""),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-10-07 09:30:15.25",
            Err("parsing time \"2026-10-07 09:30:15.25\": extra text: \":15.25\""),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "26-10-07 09:30",
            Err(
                "parsing time \"26-10-07 09:30\" as \"2006-01-02 15:04\": cannot parse \"26-10-07 09:30\" as \"2006\"",
            ),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "26-10-07 09:30",
            Err(
                "parsing time \"26-10-07 09:30\" as \"2006-01-02 15:04\": cannot parse \"26-10-07 09:30\" as \"2006\"",
            ),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-10-07",
            Err("parsing time \"2026-10-07\" as \"2006-01-02 15:04\": cannot parse \"\" as \"15\""),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-10-07",
            Err("parsing time \"2026-10-07\" as \"2006-01-02 15:04\": cannot parse \"\" as \"15\""),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-10-32 09:30",
            Err("parsing time \"2026-10-32 09:30\": day out of range"),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-10-32 09:30",
            Err("parsing time \"2026-10-32 09:30\": day out of range"),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-00-07 09:30",
            Err("parsing time \"2026-00-07 09:30\": month out of range"),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-00-07 09:30",
            Err("parsing time \"2026-00-07 09:30\": month out of range"),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-10-07 25:30",
            Err("parsing time \"2026-10-07 25:30\": hour out of range"),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-10-07 25:30",
            Err("parsing time \"2026-10-07 25:30\": hour out of range"),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-10-07 09:61",
            Err("parsing time \"2026-10-07 09:61\": minute out of range"),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-10-07 09:61",
            Err("parsing time \"2026-10-07 09:61\": minute out of range"),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-3-07 09:30",
            Err(
                "parsing time \"2026-3-07 09:30\" as \"2006-01-02 15:04\": cannot parse \"3-07 09:30\" as \"01\"",
            ),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-3-07 09:30",
            Err(
                "parsing time \"2026-3-07 09:30\" as \"2006-01-02 15:04\": cannot parse \"3-07 09:30\" as \"01\"",
            ),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "abcd-10-07 09:30",
            Err(
                "parsing time \"abcd-10-07 09:30\" as \"2006-01-02 15:04\": cannot parse \"abcd-10-07 09:30\" as \"2006\"",
            ),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "abcd-10-07 09:30",
            Err(
                "parsing time \"abcd-10-07 09:30\" as \"2006-01-02 15:04\": cannot parse \"abcd-10-07 09:30\" as \"2006\"",
            ),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "2026-10-07 09:30 x",
            Err("parsing time \"2026-10-07 09:30 x\": extra text: \" x\""),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "2026-10-07 09:30 x",
            Err("parsing time \"2026-10-07 09:30 x\": extra text: \" x\""),
        ),
        (
            "parse",
            "2006-01-02 15:04",
            "é026-10-07 09:30",
            Err(
                "parsing time \"\\xc3\\xa9026-10-07 09:30\" as \"2006-01-02 15:04\": cannot parse \"\\xc3\\xa9026-10-07 09:30\" as \"2006\"",
            ),
        ),
        (
            "local",
            "2006-01-02 15:04",
            "é026-10-07 09:30",
            Err(
                "parsing time \"\\xc3\\xa9026-10-07 09:30\" as \"2006-01-02 15:04\": cannot parse \"\\xc3\\xa9026-10-07 09:30\" as \"2006\"",
            ),
        ),
        ("parse", "2006-01-02 15:04", "2026-03-08 02:30", Ok((1772937000, 0, 0))),
        ("local", "2006-01-02 15:04", "2026-03-08 02:30", Ok((1772951400, 0, -18000))),
        ("parse", "2006-01-02 15:04", "2026-11-01 01:30", Ok((1793496600, 0, 0))),
        ("local", "2006-01-02 15:04", "2026-11-01 01:30", Ok((1793511000, 0, -14400))),
        ("parse", "2006-01-02 15:04", "2026-06-15 12:00", Ok((1781524800, 0, 0))),
        ("local", "2006-01-02 15:04", "2026-06-15 12:00", Ok((1781539200, 0, -14400))),
        ("parse", "2006-01-02 15:04", "2026-01-15 12:00", Ok((1768478400, 0, 0))),
        ("local", "2006-01-02 15:04", "2026-01-15 12:00", Ok((1768496400, 0, -18000))),
        ("parse", "Jan 2, 2006 at 3:04:05 PM", "Oct 7, 2026 at 9:04:05 PM", Ok((1791407045, 0, 0))),
        ("local", "Jan 2, 2006 at 3:04:05 PM", "Oct 7, 2026 at 9:04:05 PM", Ok((1791421445, 0, -14400))),
        (
            "parse",
            "Jan 2, 2006 at 3:04:05 PM",
            "oct 7, 2026 at 12:04:05 am",
            Err(
                "parsing time \"oct 7, 2026 at 12:04:05 am\" as \"Jan 2, 2006 at 3:04:05 PM\": cannot parse \"am\" as \"PM\"",
            ),
        ),
        (
            "local",
            "Jan 2, 2006 at 3:04:05 PM",
            "oct 7, 2026 at 12:04:05 am",
            Err(
                "parsing time \"oct 7, 2026 at 12:04:05 am\" as \"Jan 2, 2006 at 3:04:05 PM\": cannot parse \"am\" as \"PM\"",
            ),
        ),
        ("parse", "Jan 2, 2006 at 3:04:05 PM", "Oct 7, 2026 at 12:04:05 AM", Ok((1791331445, 0, 0))),
        ("local", "Jan 2, 2006 at 3:04:05 PM", "Oct 7, 2026 at 12:04:05 AM", Ok((1791345845, 0, -14400))),
        (
            "parse",
            "Jan 2, 2006 at 3:04:05 PM",
            "Oct 7, 2026 at 13:04:05 PM",
            Err("parsing time \"Oct 7, 2026 at 13:04:05 PM\": hour out of range"),
        ),
        (
            "local",
            "Jan 2, 2006 at 3:04:05 PM",
            "Oct 7, 2026 at 13:04:05 PM",
            Err("parsing time \"Oct 7, 2026 at 13:04:05 PM\": hour out of range"),
        ),
        ("parse", "Monday, January _2 2006", "Wednesday, October  7 2026", Ok((1791331200, 0, 0))),
        ("local", "Monday, January _2 2006", "Wednesday, October  7 2026", Ok((1791345600, 0, -14400))),
        (
            "parse",
            "Monday, January _2 2006",
            "Wed, October 7 2026",
            Err(
                "parsing time \"Wed, October 7 2026\" as \"Monday, January _2 2006\": cannot parse \"Wed, October 7 2026\" as \"Monday\"",
            ),
        ),
        (
            "local",
            "Monday, January _2 2006",
            "Wed, October 7 2026",
            Err(
                "parsing time \"Wed, October 7 2026\" as \"Monday, January _2 2006\": cannot parse \"Wed, October 7 2026\" as \"Monday\"",
            ),
        ),
        ("parse", "2006-002", "2024-060", Ok((1709164800, 0, 0))),
        ("local", "2006-002", "2024-060", Ok((1709182800, 0, -18000))),
        ("parse", "2006-002", "2026-366", Err("parsing time \"2026-366\": day-of-year out of range")),
        ("local", "2006-002", "2026-366", Err("parsing time \"2026-366\": day-of-year out of range")),
        ("parse", "2006-__2", "2024-  9", Ok((1704758400, 0, 0))),
        ("local", "2006-__2", "2024-  9", Ok((1704776400, 0, -18000))),
        ("parse", "02 Jan 06 15:04 MST", "07 Oct 26 09:30 UTC", Ok((1791365400, 0, 0))),
        ("local", "02 Jan 06 15:04 MST", "07 Oct 26 09:30 UTC", Ok((1791365400, 0, 0))),
        ("parse", "02 Jan 06 15:04 MST", "07 Oct 26 09:30 GMT+3", Ok((1791365400, 0, 10800))),
        ("local", "02 Jan 06 15:04 MST", "07 Oct 26 09:30 GMT+3", Ok((1791365400, 0, 10800))),
        ("parse", "02 Jan 06 15:04 MST", "07 Oct 26 09:30 XYZT", Ok((1791365400, 0, 0))),
        ("local", "02 Jan 06 15:04 MST", "07 Oct 26 09:30 XYZT", Ok((1791365400, 0, 0))),
        (
            "parse",
            "02 Jan 06 15:04 MST",
            "07 Oct 26 09:30 xy",
            Err(
                "parsing time \"07 Oct 26 09:30 xy\" as \"02 Jan 06 15:04 MST\": cannot parse \"xy\" as \"MST\"",
            ),
        ),
        (
            "local",
            "02 Jan 06 15:04 MST",
            "07 Oct 26 09:30 xy",
            Err(
                "parsing time \"07 Oct 26 09:30 xy\" as \"02 Jan 06 15:04 MST\": cannot parse \"xy\" as \"MST\"",
            ),
        ),
        ("parse", "02 Jan 06 15:04 MST", "07 Oct 70 09:30 +05", Ok((24139800, 0, 0))),
        ("local", "02 Jan 06 15:04 MST", "07 Oct 70 09:30 +05", Ok((24139800, 0, 0))),
        (
            "parse",
            "15:04:05.000",
            "09:30:15.5",
            Err("parsing time \"09:30:15.5\" as \"15:04:05.000\": cannot parse \".5\" as \".000\""),
        ),
        (
            "local",
            "15:04:05.000",
            "09:30:15.5",
            Err("parsing time \"09:30:15.5\" as \"15:04:05.000\": cannot parse \".5\" as \".000\""),
        ),
        ("parse", "15:04:05.000", "09:30:15.500", Ok((-62167184985, 500000000, 0))),
        ("local", "15:04:05.000", "09:30:15.500", Ok((-62167167223, 500000000, -17762))),
        ("parse", "15:04:05,999", "09:30:15,12345", Ok((-62167184985, 123450000, 0))),
        ("local", "15:04:05,999", "09:30:15,12345", Ok((-62167167223, 123450000, -17762))),
        (
            "parse",
            "3:04PM",
            "9:30pm",
            Err("parsing time \"9:30pm\" as \"3:04PM\": cannot parse \"pm\" as \"PM\""),
        ),
        (
            "local",
            "3:04PM",
            "9:30pm",
            Err("parsing time \"9:30pm\" as \"3:04PM\": cannot parse \"pm\" as \"PM\""),
        ),
        (
            "parse",
            "3:04pm",
            "9:30PM",
            Err("parsing time \"9:30PM\" as \"3:04pm\": cannot parse \"PM\" as \"pm\""),
        ),
        (
            "local",
            "3:04pm",
            "9:30PM",
            Err("parsing time \"9:30PM\" as \"3:04pm\": cannot parse \"PM\" as \"pm\""),
        ),
        ("parse", "-0700", "+0530", Ok((-62167239000, 0, 19800))),
        ("local", "-0700", "+0530", Ok((-62167239000, 0, 19800))),
        ("parse", "-07", "-03", Ok((-62167208400, 0, -10800))),
        ("local", "-07", "-03", Ok((-62167208400, 0, -10800))),
        ("parse", "Z070000", "+053015", Ok((-62167239015, 0, 19815))),
        ("local", "Z070000", "+053015", Ok((-62167239015, 0, 19815))),
        ("parse", "Z07:00:00", "-05:30:15", Ok((-62167199385, 0, -19815))),
        ("local", "Z07:00:00", "-05:30:15", Ok((-62167199385, 0, -19815))),
        (
            "parse",
            "-07:00",
            "+0530",
            Err("parsing time \"+0530\" as \"-07:00\": cannot parse \"+0530\" as \"-07:00\""),
        ),
        (
            "local",
            "-07:00",
            "+0530",
            Err("parsing time \"+0530\" as \"-07:00\": cannot parse \"+0530\" as \"-07:00\""),
        ),
        (
            "parse",
            "2006 -0700",
            "2026 +2500",
            Err("parsing time \"2026 +2500\": time zone offset hour out of range"),
        ),
        (
            "local",
            "2006 -0700",
            "2026 +2500",
            Err("parsing time \"2026 +2500\": time zone offset hour out of range"),
        ),
    ];

    /// (sec, nsec, Go's RFC3339Nano text in local time, Go's offset)
    const UNIX_CASES: &[(i64, i64, &str, i32)] = &[
        (0, 0, "1969-12-31T19:00:00-05:00", -18000),
        (1791374400, 123456789, "2026-10-07T08:00:00.123456789-04:00", -14400),
        (1773000000, 0, "2026-03-08T16:00:00-04:00", -14400),
        (-1, 0, "1969-12-31T18:59:59-05:00", -18000),
        (0, 1791374400123456789, "2026-10-07T08:00:00.123456789-04:00", -14400),
        (10, -1, "1969-12-31T19:00:09.999999999-05:00", -18000),
        (10, -1000000001, "1969-12-31T19:00:08.999999999-05:00", -18000),
        (1793512800, 0, "2026-11-01T01:00:00-05:00", -18000),
        (1793516400, 0, "2026-11-01T02:00:00-05:00", -18000),
    ];

    /// (time.Date arguments, Go's RFC3339Nano text for time.Local, for time.UTC)
    const DATE_CASES: &[([i64; 7], &str, &str)] = &[
        ([2026, 10, 7, 12, 0, 1, 250000000], "2026-10-07T12:00:01.25-04:00", "2026-10-07T12:00:01.25Z"),
        ([2024, 3, 15, 14, 23, 45, 678000000], "2024-03-15T14:23:45.678-04:00", "2024-03-15T14:23:45.678Z"),
        ([2026, 3, 8, 2, 30, 0, 0], "2026-03-08T01:30:00-05:00", "2026-03-08T02:30:00Z"),
        ([2026, 11, 1, 1, 30, 0, 0], "2026-11-01T01:30:00-04:00", "2026-11-01T01:30:00Z"),
        (
            [2026, 13, 32, 25, 61, 61, 1000000001],
            "2027-02-02T02:02:02.000000001-05:00",
            "2027-02-02T02:02:02.000000001Z",
        ),
        (
            [2026, 0, 0, -1, -1, -1, -1],
            "2025-11-29T22:58:58.999999999-05:00",
            "2025-11-29T22:58:58.999999999Z",
        ),
    ];

    fn at(sec: i64, nsec: u32, offset: i32) -> GoTime {
        let off = FixedOffset::east_opt(offset).unwrap();
        chrono::DateTime::from_timestamp(sec, nsec).unwrap().with_timezone(&off)
    }

    #[test]
    fn format_matches_go() {
        for &(sec, nsec, offset, layout, want) in FORMAT_CASES {
            assert_eq!(
                format(&at(sec, nsec, offset), layout),
                want,
                "{sec}.{nsec} at {offset} as {layout:?}"
            );
        }
    }

    #[test]
    fn plugin_layouts_match_go() {
        // Every layout the plugin formats with.
        let t = at(1791374400, 123456789, -3 * 3600);
        assert_eq!(format(&t, "15:04:05.000"), "09:00:00.123");
        assert_eq!(format(&t, "2006-01-02 15:04"), "2026-10-07 09:00");
        assert_eq!(format(&t, "Jan 2, 2006 at 3:04:05 PM"), "Oct 7, 2026 at 9:00:00 AM");
        assert_eq!(format(&t, "3:04:05 PM"), "9:00:00 AM");
        assert_eq!(
            format(&t.with_timezone(&FixedOffset::east_opt(0).unwrap()), "2006-01-02T15:04:05.000Z"),
            "2026-10-07T12:00:00.123Z"
        );
        assert_eq!(format(&t, "15:04:05"), "09:00:00");
        assert_eq!(format(&go_zero_time(), RFC3339_NANO), "0001-01-01T00:00:00Z");
    }

    #[test]
    fn parse_matches_go() {
        let _tz = EnvGuard::set("TZ", "America/New_York");
        for &(kind, layout, value, want) in PARSE_CASES {
            let got = match kind {
                "parse" => parse(layout, value),
                _ => parse_in_local(layout, value),
            };
            match (got, want) {
                (Ok(t), Ok((sec, nsec, offset))) => {
                    // A GoTime can't keep Go's offset of a whole day; the instant is still right.
                    let offset = if offset.abs() >= 86400 { 0 } else { offset };
                    let got = (t.timestamp(), t.timestamp_subsec_nanos(), t.offset().local_minus_utc());
                    assert_eq!(got, (sec, nsec, offset), "{kind} {layout:?} {value:?}");
                }
                (Err(e), Err(msg)) => assert_eq!(e.to_string(), msg, "{kind} {layout:?} {value:?}"),
                (got, want) => panic!("{kind} {layout:?} {value:?}: got {got:?}, want {want:?}"),
            }
        }
    }

    #[test]
    fn parse_rfc3339_is_parse_with_rfc3339_nano() {
        let t = parse_rfc3339("2026-10-07T09:00:00.5-03:00").unwrap();
        assert_eq!((t.timestamp(), t.timestamp_subsec_nanos()), (1791374400, 500_000_000));
        assert_eq!(t.offset().local_minus_utc(), -10800);
        assert!(parse_rfc3339("2026-10-07").is_err());
    }

    // Go's initLocal falls back to UTC for a $TZ that loads no zone file: a bad name or a POSIX
    // rule string (Go 1.27, time.Unix(1791288000, 0).Format("15:04:05 -07:00")).
    #[test]
    fn local_zone_reads_tz_as_go() {
        for (tz, want) in [
            ("Invalid/Zone", "12:00:00 +00:00"),
            ("<+0330>-3:30", "12:00:00 +00:00"),
            ("", "12:00:00 +00:00"),
            ("UTC", "12:00:00 +00:00"),
            ("Europe/Paris", "14:00:00 +02:00"),
            (":Europe/Paris", "14:00:00 +02:00"),
            ("/usr/share/zoneinfo/Europe/Paris", "14:00:00 +02:00"),
            ("/nonexistent/Europe/Paris", "12:00:00 +00:00"),
        ] {
            let _tz = EnvGuard::set("TZ", tz);
            assert_eq!(format(&unix(1791288000, 0), "15:04:05 -07:00"), want, "TZ={tz:?}");
            let paris = format(&local(&parse_rfc3339("2026-10-07T12:00:00Z").unwrap()), "-07:00");
            assert_eq!(paris, &want[9..], "TZ={tz:?}");
        }
        let _tz = EnvGuard::set("TZ", "Invalid/Zone");
        assert_eq!(go_now().offset().local_minus_utc(), 0);
    }

    #[test]
    fn unix_matches_go() {
        let _tz = EnvGuard::set("TZ", "America/New_York");
        for &(sec, nsec, want, offset) in UNIX_CASES {
            let t = unix(sec, nsec);
            assert_eq!(format(&t, RFC3339_NANO), want, "unix({sec}, {nsec})");
            assert_eq!(t.offset().local_minus_utc(), offset, "unix({sec}, {nsec})");
        }
    }

    #[test]
    fn date_matches_go() {
        let _tz = EnvGuard::set("TZ", "America/New_York");
        for &([y, mo, d, h, mi, s, ns], local, utc) in DATE_CASES {
            assert_eq!(
                format(&date(y, mo, d, h, mi, s, ns, Loc::Local), RFC3339_NANO),
                local,
                "{y}-{mo}-{d} {h}:{mi}:{s}.{ns}"
            );
            assert_eq!(
                format(&date(y, mo, d, h, mi, s, ns, Loc::Utc), RFC3339_NANO),
                utc,
                "{y}-{mo}-{d} {h}:{mi}:{s}.{ns}"
            );
        }
    }
}
