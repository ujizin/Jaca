//! Port of databasejson.go.
//!
//! The pure parts of the database pane: the row's JSON as the app's row detail builds it
//! (DBRowDetail.json in DatabaseSessionView.swift), the statement a table opens with, and the
//! text of a grid cell.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::*;

/// DB_PAGE_SIZE is DatabaseSession.pageSize.
pub const DB_PAGE_SIZE: i64 = 100;

/// db_table_query is the statement DatabaseSession.selectTable puts in the SQL box. The app writes
/// the name between double quotes as it is; a double quote inside the name is doubled here so
/// the statement still names that table.
pub fn db_table_query(table: &str) -> String {
    format!("SELECT * FROM \"{}\"", table.replace('"', "\"\""))
}

/// db_row_json is a row as JSON with its columns in order: numbers unquoted when their text
/// round-trips, a value that is itself a JSON object or array embedded as nested JSON, NULL as
/// null, anything else a quoted string. A row shorter than the columns ends where it ends.
pub fn db_row_json(columns: &[String], row: &[Option<String>]) -> String {
    let n = columns.len().min(row.len());
    let mut lines: Vec<String> = Vec::with_capacity(n + 2);
    lines.push("{".to_string());
    for (i, (column, value)) in columns.iter().zip(row.iter()).enumerate() {
        let comma = if i + 1 == n { "" } else { "," };
        lines.push(format!("  {}: {}{}", db_quote(column), db_json_value(value.as_deref(), "  "), comma));
    }
    lines.push("}".to_string());
    lines.join("\n")
}

/// db_json_value is one cell's JSON (DBRowDetail.value).
pub fn db_json_value(v: Option<&str>, indent: &str) -> String {
    let Some(v) = v else {
        return "null".to_string();
    };
    if let Some(pretty) = db_nested_json(v) {
        return pretty.replace('\n', &format!("\n{indent}"));
    }
    // No number's text is this long, and a huge value is not worth reading twice to find out.
    if v.len() <= 400 && (db_is_swift_int(v) || db_is_swift_double(v)) {
        return v.to_string();
    }
    db_quote(v)
}

/// db_quote is DBRowDetail.quote: the backslash, the double quote, the line break and the tab
/// are escaped, and nothing else.
pub fn db_quote(s: &str) -> String {
    let mut b = String::with_capacity(s.len() + 2);
    b.push('"');
    for c in s.chars() {
        match c {
            '\\' => b.push_str("\\\\"),
            '"' => b.push_str("\\\""),
            '\n' => b.push_str("\\n"),
            '\t' => b.push_str("\\t"),
            _ => b.push(c),
        }
    }
    b.push('"');
    b
}

/// db_is_swift_int reports whether Int(v) parses and String of it is v again: a 64-bit integer in
/// its plain decimal form.
pub fn db_is_swift_int(v: &str) -> bool {
    match v.parse::<i64>() {
        Ok(n) => n.to_string() == v,
        Err(_) => false,
    }
}

/// db_is_swift_double reports whether Double(v) parses and String of it is v again. Swift prints
/// the shortest digits that read back as the same number, in plain form with at least one
/// decimal ("1.0", "0.25") or with an exponent ("1e-05", "1e+16"). Which of the two it picks
/// near 1e15 and 1e16 is not reproduced here, so a number in that range is reported as not
/// round-tripping and gets quoted.
pub fn db_is_swift_double(v: &str) -> bool {
    match v {
        "nan" | "inf" | "-inf" => return true,
        _ => {}
    }
    let Some(f) = db_parse_float(v) else {
        return false;
    };
    if f.is_nan() || f.is_infinite() {
        return false;
    }
    let abs = f.abs();
    if abs == 0.0 || (1e-4..1e15).contains(&abs) {
        // Go's FormatFloat(f, 'f', -1, 64).
        let mut plain = db_format_f_shortest(f);
        if !plain.contains('.') {
            plain.push_str(".0");
        }
        return plain == v;
    }
    if abs < 1e-4 || abs >= (1u64 << 54) as f64 {
        return db_format_e_shortest(f) == v;
    }
    false
}

/// db_nested_json is a value that is itself a JSON object or array, printed the way the app
/// embeds it: JSONSerialization's pretty printing with sorted keys. None for any other
/// value, which the caller then writes as a number or a string.
pub fn db_nested_json(v: &str) -> Option<String> {
    // The app looks at the first character after spaces and tabs.
    let lead = v.trim_start_matches([' ', '\t']);
    if !lead.starts_with(['{', '[']) {
        return None;
    }
    let mut p = JsonReader { s: v, at: 0 };
    p.space();
    let node = p.value(0)?;
    p.space();
    if p.at != len64(p.s) {
        return None;
    }
    let mut b = String::new();
    node.write(&mut b, "");
    Some(b)
}

/// JsonNode is a parsed JSON value: an object (b'o', keys and items), an array (b'a', items), a
/// string (b's', text) or a number or literal (b'n', text as it is printed).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JsonNode {
    pub kind: u8,
    pub text: String,
    pub keys: Vec<String>,
    pub items: Vec<JsonNode>,
}

/// JSON_MAX_DEPTH is how deep JSONSerialization reads before it gives up.
pub const JSON_MAX_DEPTH: i64 = 512;

/// JsonReader reads JSON the way Foundation's JSONSerialization does, which is what decides
/// whether the app embeds a value: one comma may follow the last element, the first of two
/// equal keys is kept, and a number keeps the form Foundation prints it in.
///
/// `s` borrows the value read (Go's `s string` shares the value's bytes, so a huge cell is not
/// copied to be read); `at` is a byte offset into it.
#[derive(Debug, Clone, Default)]
pub struct JsonReader<'a> {
    pub s: &'a str,
    pub at: i64,
}

impl<'a> JsonReader<'a> {
    pub fn space(&mut self) {
        while let Some(&c) = self.s.as_bytes().get(idx(self.at)) {
            match c {
                b' ' | b'\t' | b'\n' | b'\r' => self.at += 1,
                _ => return,
            }
        }
    }

    /// peek is the byte at `at`, 0 at the end.
    pub fn peek(&self) -> u8 {
        self.s.as_bytes().get(idx(self.at)).copied().unwrap_or(0)
    }

    pub fn word(&mut self, w: &str) -> bool {
        let rest = self.s.as_bytes().get(idx(self.at)..).unwrap_or_default();
        if rest.starts_with(w.as_bytes()) {
            self.at += len64(w);
            return true;
        }
        false
    }

    /// value reads one value; None when it is not JSON as Foundation reads it.
    pub fn value(&mut self, depth: i64) -> Option<JsonNode> {
        if depth > JSON_MAX_DEPTH {
            return None;
        }
        let c = self.peek();
        if c == b'{' {
            return self.object(depth);
        }
        if c == b'[' {
            return self.array(depth);
        }
        if c == b'"' {
            let text = self.str()?;
            return Some(JsonNode { kind: b's', text, ..Default::default() });
        }
        if c == b'-' || c.is_ascii_digit() {
            let text = self.number()?;
            return Some(JsonNode { kind: b'n', text, ..Default::default() });
        }
        for literal in ["true", "false", "null"] {
            if self.word(literal) {
                return Some(JsonNode { kind: b'n', text: literal.to_string(), ..Default::default() });
            }
        }
        None
    }

    pub fn array(&mut self, depth: i64) -> Option<JsonNode> {
        let mut node = JsonNode { kind: b'a', ..Default::default() };
        self.at += 1; // the bracket
        loop {
            self.space();
            if self.peek() == b']' {
                // an empty array, or the one comma allowed after the last element
                self.at += 1;
                return Some(node);
            }
            let item = self.value(depth + 1)?;
            node.items.push(item);
            self.space();
            match self.peek() {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    return Some(node);
                }
                _ => return None,
            }
        }
    }

    pub fn object(&mut self, depth: i64) -> Option<JsonNode> {
        let mut node = JsonNode { kind: b'o', ..Default::default() };
        let mut seen: HashSet<String> = HashSet::new();
        self.at += 1; // the brace
        loop {
            self.space();
            if self.peek() == b'}' {
                self.at += 1;
                return Some(node);
            }
            if self.peek() != b'"' {
                return None;
            }
            let key = self.str()?;
            self.space();
            if self.peek() != b':' {
                return None;
            }
            self.at += 1;
            self.space();
            let item = self.value(depth + 1)?;
            if !seen.contains(&key) {
                seen.insert(key.clone());
                node.keys.push(key);
                node.items.push(item);
            }
            self.space();
            match self.peek() {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    return Some(node);
                }
                _ => return None,
            }
        }
    }

    /// str reads a string. A control character written as it is, an escape JSON doesn't have and
    /// half of a surrogate pair all fail, as they do in Foundation.
    pub fn str(&mut self) -> Option<String> {
        self.at += 1; // the quote
        let mut b = String::new();
        let bytes = self.s.as_bytes();
        while let Some(&c) = bytes.get(idx(self.at)) {
            if c == b'"' {
                self.at += 1;
                return Some(b);
            }
            if c < 0x20 {
                return None;
            }
            if c != b'\\' {
                // The reader only stops between two characters, so this is one.
                let r = self.s.get(idx(self.at)..).and_then(|rest| rest.chars().next())?;
                b.push(r);
                self.at += r.len_utf8() as i64;
                continue;
            }
            let esc = *bytes.get(idx(self.at + 1))?;
            self.at += 2;
            match esc {
                b'"' | b'\\' | b'/' => b.push(char::from(esc)),
                b'b' => b.push('\u{8}'),
                b'f' => b.push('\u{c}'),
                b'n' => b.push('\n'),
                b'r' => b.push('\r'),
                b't' => b.push('\t'),
                b'u' => {
                    let mut r = self.hex4()?;
                    if (0xd800..0xdc00).contains(&r) {
                        if !self.word("\\u") {
                            return None;
                        }
                        let low = self.hex4()?;
                        if !(0xdc00..=0xdfff).contains(&low) {
                            return None;
                        }
                        r = 0x10000 + ((r - 0xd800) << 10) + (low - 0xdc00);
                    } else if (0xdc00..=0xdfff).contains(&r) {
                        return None;
                    }
                    b.push(char::from_u32(r).unwrap_or('\u{fffd}'));
                }
                _ => return None,
            }
        }
        None
    }

    /// hex4 reads four hex digits. The value is a u32 (Go's rune), not a char: it can be half of
    /// a surrogate pair, which no char holds.
    pub fn hex4(&mut self) -> Option<u32> {
        let digits = self.s.as_bytes().get(idx(self.at)..idx(self.at + 4))?;
        let mut n: u32 = 0;
        for &d in digits {
            n = n * 16 + char::from(d).to_digit(16)?;
        }
        self.at += 4;
        Some(n)
    }

    /// number reads a number and returns it as Foundation prints it back.
    pub fn number(&mut self) -> Option<String> {
        let start = self.at;
        let neg = self.peek() == b'-';
        if neg {
            self.at += 1;
        }
        let whole = self.digits();
        if whole.is_empty() || (whole.len() > 1 && whole.starts_with('0')) {
            return None;
        }
        let (mut frac, mut exp, mut has_frac, mut has_exp) = ("", "", false, false);
        if self.peek() == b'.' {
            self.at += 1;
            frac = self.digits();
            has_frac = true;
            if frac.is_empty() {
                return None;
            }
        }
        let c = self.peek();
        if c == b'e' || c == b'E' {
            self.at += 1;
            let exp_start = self.at;
            let c = self.peek();
            if c == b'+' || c == b'-' {
                self.at += 1;
            }
            if self.digits().is_empty() {
                return None;
            }
            let s: &'a str = self.s;
            exp = s.get(idx(exp_start)..idx(self.at)).unwrap_or_default();
            has_exp = true;
        }
        let literal = self.s.get(idx(start)..idx(self.at)).unwrap_or_default();
        foundation_number(literal, neg, whole, frac, exp, has_frac || has_exp)
    }
}

/// MAX_DECIMAL_MANTISSA is the largest mantissa an NSDecimalNumber holds: 2^128 - 1.
pub const MAX_DECIMAL_MANTISSA: u128 = u128::MAX;

/// foundation_number is a JSON number as JSONSerialization writes it after reading it. An
/// integer is written as it was read. A number with a fraction or an exponent is read as a
/// double and written with 17 significant digits ("0.1" comes back as "0.10000000000000001"),
/// unless it has 18 digits or more: then it is read as a decimal number and written in plain
/// form, without an exponent. None for a number Foundation fails to read.
pub fn foundation_number(
    literal: &str,
    neg: bool,
    whole: &str,
    frac: &str,
    exp: &str,
    fractional: bool,
) -> Option<String> {
    let sign = if neg { "-" } else { "" };
    let mut count = len64(whole) + len64(frac);
    if whole == "0" {
        count -= 1;
    }
    if !fractional && whole == "0" {
        return Some("0".to_string());
    }
    if !fractional && count < 18 {
        return Some(format!("{sign}{whole}"));
    }
    if fractional && count < 18 {
        if exp.len() > 18 {
            return None;
        }
        let f = db_parse_float(literal)?;
        if f.is_infinite() || f.is_nan() {
            return None;
        }
        return Some(db_format_g17(f));
    }

    // The decimal form: a mantissa of up to 128 bits (further digits are dropped) and a power
    // of ten from -128 to 127.
    let mut power: i64 = 0;
    if !exp.is_empty() {
        if exp.len() > 18 {
            return None;
        }
        let n: i64 = exp.parse().ok()?;
        if !(-(1 << 20)..=1 << 20).contains(&n) {
            return None;
        }
        power = n;
    }
    power -= len64(frac);
    if power < -128 {
        return None;
    }
    // Go divides a big integer by ten until it fits in 128 bits: the same as dropping the
    // digits past what fits.
    let all = format!("{whole}{frac}");
    let mut digits = all.trim_start_matches('0');
    if digits.len() > 39 {
        power += len64(digits) - 39;
        digits = &digits[..39];
    }
    let mantissa: u128 = match digits.parse::<u128>() {
        Ok(m) => m,
        Err(_) if digits.is_empty() => 0,
        Err(_) => {
            power += 1;
            digits[..digits.len() - 1].parse::<u128>().ok()?
        }
    };
    if power > 127 {
        return None;
    }
    if mantissa == 0 {
        return Some("0".to_string());
    }
    let mut text = mantissa.to_string();
    while power < 0 && text.ends_with('0') {
        text.pop();
        power += 1;
    }
    let n = len64(&text);
    if power >= 0 {
        return Some(format!("{sign}{text}{}", "0".repeat(idx(power))));
    }
    if -power < n {
        let cut = idx(n + power);
        return Some(format!("{sign}{}.{}", &text[..cut], &text[cut..]));
    }
    Some(format!("{sign}0.{}{text}", "0".repeat(idx(-power - n))))
}

impl JsonNode {
    /// write prints the node as JSONSerialization does with .prettyPrinted and .sortedKeys: two
    /// spaces a level, " : " after a key, and a blank line inside an empty object or array.
    pub fn write(&self, b: &mut String, indent: &str) {
        match self.kind {
            b's' => {
                b.push_str(&foundation_quote(&self.text));
                return;
            }
            b'n' => {
                b.push_str(&self.text);
                return;
            }
            _ => {}
        }
        let (open, shut) = if self.kind == b'o' { ("{", "}") } else { ("[", "]") };
        b.push_str(open);
        if self.items.is_empty() {
            b.push_str("\n\n");
            b.push_str(indent);
            b.push_str(shut);
            return;
        }
        let mut order: Vec<usize> = (0..self.items.len()).collect();
        if self.kind == b'o' && self.keys.len() == self.items.len() {
            order.sort_by(|&i, &j| {
                let (a, c) = (&self.keys[i], &self.keys[j]);
                if foundation_key_less(a, c) {
                    std::cmp::Ordering::Less
                } else if foundation_key_less(c, a) {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            });
        }
        let inner = format!("{indent}  ");
        for (at, &i) in order.iter().enumerate() {
            if at > 0 {
                b.push(',');
            }
            b.push('\n');
            b.push_str(&inner);
            if self.kind == b'o'
                && let Some(key) = self.keys.get(i)
            {
                b.push_str(&foundation_quote(key));
                b.push_str(" : ");
            }
            if let Some(item) = self.items.get(i) {
                item.write(b, &inner);
            }
        }
        b.push('\n');
        b.push_str(indent);
        b.push_str(shut);
    }
}

/// foundation_quote is a string as JSONSerialization writes it: the slash is escaped too, and a
/// control character has its short escape or \u00xx.
pub fn foundation_quote(s: &str) -> String {
    let mut b = String::with_capacity(s.len() + 2);
    b.push('"');
    for r in s.chars() {
        match r {
            '"' => b.push_str("\\\""),
            '\\' => b.push_str("\\\\"),
            '/' => b.push_str("\\/"),
            '\n' => b.push_str("\\n"),
            '\r' => b.push_str("\\r"),
            '\t' => b.push_str("\\t"),
            '\u{8}' => b.push_str("\\b"),
            '\u{c}' => b.push_str("\\f"),
            _ if (r as u32) < 0x20 => {
                const HEX: &[u8] = b"0123456789abcdef";
                let c = r as usize;
                b.push_str("\\u00");
                b.push(char::from(HEX[c >> 4]));
                b.push(char::from(HEX[c & 0xf]));
            }
            _ => b.push(r),
        }
    }
    b.push('"');
    b
}

/// FOUNDATION_PUNCTUATION is the order .sortedKeys puts ASCII punctuation in, all of it before
/// the digits and the letters.
pub const FOUNDATION_PUNCTUATION: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

// The ranks of a key's parts when keys are compared: punctuation, other symbols, a run of
// digits (compared as a number), then the letters.
pub const RANK_SYMBOL: i64 = 1 << 8;
pub const RANK_DIGITS: i64 = 1 << 24;
pub const RANK_LETTER: i64 = RANK_DIGITS + 1;
pub const RANK_OTHER: i64 = RANK_LETTER + (1 << 8);

/// KeyPart is one part of a key for sorting: its rank, the number when it is a run of digits,
/// whether a letter had an accent and whether it was a capital.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyPart {
    pub rank: i64,
    pub number: String,
    pub accent: bool,
    pub capital: bool,
}

/// LATIN_BASE is the unaccented letters a Latin-1 letter sorts as.
pub static LATIN_BASE: LazyLock<HashMap<char, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        ('à', "a"),
        ('á', "a"),
        ('â', "a"),
        ('ã', "a"),
        ('ä', "a"),
        ('å', "a"),
        ('æ', "ae"),
        ('ç', "c"),
        ('è', "e"),
        ('é', "e"),
        ('ê', "e"),
        ('ë', "e"),
        ('ì', "i"),
        ('í', "i"),
        ('î', "i"),
        ('ï', "i"),
        ('ñ', "n"),
        ('ò', "o"),
        ('ó', "o"),
        ('ô', "o"),
        ('õ', "o"),
        ('ö', "o"),
        ('ø', "o"),
        ('ù', "u"),
        ('ú', "u"),
        ('û', "u"),
        ('ü', "u"),
        ('ý', "y"),
        ('ÿ', "y"),
        ('ß', "ss"),
    ])
});

pub fn key_parts(s: &str) -> Vec<KeyPart> {
    let mut parts = Vec::new();
    let rs: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < rs.len() {
        let r = rs[i];
        if r.is_ascii_digit() {
            let mut j = i;
            while j < rs.len() && rs[j].is_ascii_digit() {
                j += 1;
            }
            let run: String = rs[i..j].iter().collect();
            let number = run.trim_start_matches('0').to_string();
            parts.push(KeyPart { rank: RANK_DIGITS, number, ..Default::default() });
            i = j;
            continue;
        }
        if r.is_ascii_alphabetic() {
            let lower = r.to_ascii_lowercase();
            parts.push(KeyPart {
                rank: RANK_LETTER + (lower as i64 - 'a' as i64),
                capital: r.is_ascii_uppercase(),
                ..Default::default()
            });
        } else if r.is_ascii() {
            let at = FOUNDATION_PUNCTUATION.find(r).map_or(-1, |at| at as i64);
            parts.push(KeyPart { rank: at + 1, ..Default::default() });
        } else {
            let lower = db_to_lower(r);
            if let Some(base) = LATIN_BASE.get(&lower) {
                for c in base.chars() {
                    parts.push(KeyPart {
                        rank: RANK_LETTER + (c as i64 - 'a' as i64),
                        accent: true,
                        capital: lower != r,
                        ..Default::default()
                    });
                }
            } else if db_is_letter(r) {
                parts.push(KeyPart {
                    rank: RANK_OTHER + lower as i64,
                    capital: lower != r,
                    ..Default::default()
                });
            } else {
                parts.push(KeyPart { rank: RANK_SYMBOL + r as i64, ..Default::default() });
            }
        }
        i += 1;
    }
    parts
}

/// foundation_key_less is the order .sortedKeys writes an object's keys in: punctuation, digits
/// and letters in that order, a run of digits by its value ("a9" before "a10"), and capitals
/// and accents only to settle keys that are otherwise the same ("a" before "A" before "ä").
/// It matches Foundation for ASCII keys and Latin-1 letters; other scripts are put in code
/// point order after them.
pub fn foundation_key_less(a: &str, b: &str) -> bool {
    let (pa, pb) = (key_parts(a), key_parts(b));
    for (x, y) in pa.iter().zip(pb.iter()) {
        if x.rank != y.rank {
            return x.rank < y.rank;
        }
        if x.number != y.number {
            if x.number.len() != y.number.len() {
                return x.number.len() < y.number.len();
            }
            return x.number < y.number;
        }
    }
    if pa.len() != pb.len() {
        return pa.len() < pb.len();
    }
    for (x, y) in pa.iter().zip(pb.iter()) {
        if x.accent != y.accent {
            return y.accent;
        }
    }
    for (x, y) in pa.iter().zip(pb.iter()) {
        if x.capital != y.capital {
            return y.capital;
        }
    }
    if a.len() != b.len() {
        return a.len() < b.len(); // fewer leading zeros first
    }
    a < b
}

/// db_is_read_only is DatabaseService.isReadOnly: after the leading whitespace and comments, the
/// statement starts with select, with, pragma or explain, in any case. jacad opens the snapshot
/// read-only whatever this says; it is the check the app makes before it runs a statement.
pub fn db_is_read_only(sql: &str) -> bool {
    let rest = db_strip_leading_comments(sql);
    for word in ["select", "with", "pragma", "explain"] {
        let Some(head) = rest.as_bytes().get(..word.len()) else {
            continue;
        };
        if !head.eq_ignore_ascii_case(word.as_bytes()) {
            continue;
        }
        // Swift compares whole characters: a letter with a combining mark after it is another one.
        let next = rest.get(word.len()..).and_then(|after| after.chars().next());
        match next {
            Some(c) if db_is_mark(c) || c == '\u{200d}' => {}
            _ => return true,
        }
    }
    false
}

/// db_strip_leading_comments is DatabaseService.stripLeadingComments: it drops the whitespace and
/// the SQL comments ("-- line" and "/* block */") a statement opens with. As in Swift, where a
/// carriage return and the line feed after it are one character, that pair is neither
/// whitespace nor the end of a line comment. The result is the rest of sql.
pub fn db_strip_leading_comments(sql: &str) -> &str {
    let crlf = |s: &[u8], i: usize| s.get(i) == Some(&b'\r') && s.get(i + 1) == Some(&b'\n');
    let mut s = sql;
    loop {
        let before = s;
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') && !crlf(bytes, i) {
            i += 1;
        }
        s = s.get(i..).unwrap_or_default();
        if s.starts_with("--") {
            let bytes = s.as_bytes();
            let mut end = bytes.len();
            for (i, &c) in bytes.iter().enumerate() {
                if c == b'\n' && (i == 0 || bytes[i - 1] != b'\r') {
                    end = i + 1;
                    break;
                }
            }
            s = s.get(end..).unwrap_or_default();
        } else if s.starts_with("/*") {
            s = match s.find("*/") {
                Some(end) => s.get(end + 2..).unwrap_or_default(),
                None => "",
            };
        }
        if s == before {
            return s;
        }
    }
}

/// db_head is the start of a value that lines of cells can show: at most that many characters,
/// cut between two of them. The result is a prefix of s.
pub fn db_head(s: &str, cells: i64) -> &str {
    let mut limit = idx(cells.max(0)) * 4;
    if s.len() <= limit {
        return s;
    }
    while limit > 0 && !s.is_char_boundary(limit) {
        limit -= 1;
    }
    s.get(..limit).unwrap_or_default()
}

/// db_cell_text is a value cut for a grid cell w cells wide: made safe to draw, on one line, and
/// ending in "…" when there is more. Only the start of a long value is read, so a huge cell
/// costs no more to draw than a short one.
pub fn db_cell_text(s: &str, w: i64) -> String {
    if w <= 0 {
        return String::new();
    }
    let mut s = s;
    let mut cut = false;
    let mut limit = idx(8 * w + 64);
    if s.len() > limit {
        while limit > 0 && !s.is_char_boundary(limit) {
            limit -= 1;
        }
        s = s.get(..limit).unwrap_or_default();
        cut = true;
    }
    let mut text = sanitize(s);
    if cut && cell_width(&text) <= w {
        text.push('…');
    }
    fit(&text, w)
}

/// db_drop_unsafe removes from a drawn row the characters that could restyle or reorder the pane
/// and that the text editor's view lets through: C1 controls and direction marks.
pub fn db_drop_unsafe(row: &str) -> String {
    row.chars().filter(|&r| !((('\u{80}'..='\u{9f}').contains(&r)) || is_bidi_control(r))).collect()
}

// Rust-only helpers.

/// len64 is a length as Go's int.
fn len64<T: AsRef<[u8]> + ?Sized>(s: &T) -> i64 {
    s.as_ref().len() as i64
}

/// idx is an i64 index or length as usize; a negative one is 0.
fn idx(i: i64) -> usize {
    usize::try_from(i).unwrap_or(0)
}

impl<'a> JsonReader<'a> {
    /// digits reads a run of digits (the closure inside Go's number).
    fn digits(&mut self) -> &'a str {
        let from = self.at;
        while self.peek().is_ascii_digit() {
            self.at += 1;
        }
        let s: &'a str = self.s;
        s.get(idx(from)..idx(self.at)).unwrap_or_default()
    }
}

/// db_parse_float is strconv.ParseFloat(v, 64) for the texts that can round-trip: None where
/// Go fails. Go reads "inf", "infinity" and "nan" in any case as Rust does; a value out of range
/// is an error in Go with ±Inf, which the callers reject either way.
fn db_parse_float(v: &str) -> Option<f64> {
    v.parse::<f64>().ok()
}

/// db_format_e_shortest is strconv.FormatFloat(f, 'e', -1, 64): the shortest digits, an
/// exponent of at least two digits with its sign ("1e-05", "1.5e+20").
fn db_format_e_shortest(f: f64) -> String {
    let text = db_shortest_e(f);
    let (mantissa, exp) = text.split_once('e').unwrap_or((text.as_str(), "0"));
    let exp: i64 = exp.parse().unwrap_or(0);
    db_with_exponent(mantissa, exp)
}

/// db_format_f_shortest is strconv.FormatFloat(f, 'f', -1, 64): the shortest digits in plain
/// form, with no point when there is no fraction ("12", "0.25").
fn db_format_f_shortest(f: f64) -> String {
    let text = db_shortest_e(f);
    let (mantissa, exp) = text.split_once('e').unwrap_or((text.as_str(), "0"));
    let exp: i64 = exp.parse().unwrap_or(0);
    let sign = if mantissa.starts_with('-') { "-" } else { "" };
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let n = digits.len() as i64;
    let dp = exp + 1;
    let zeros = |k: i64| "0".repeat(usize::try_from(k).unwrap_or(0));
    if dp <= 0 {
        return format!("{sign}0.{}{digits}", zeros(-dp));
    }
    if dp >= n {
        return format!("{sign}{digits}{}", zeros(dp - n));
    }
    let cut = usize::try_from(dp).unwrap_or(0);
    format!("{sign}{}.{}", &digits[..cut], &digits[cut..])
}

/// db_shortest_e is Rust's `{:e}` text of f ("7.990173831535862e13") with Go's shortest digits.
/// Rust's shortest formatting rounds a tie between two equally short candidates up, and Go
/// rounds it to even. So it takes only the digit count from `{:e}`, and reformats with the
/// exact formatter at that precision, which rounds ties to even. If that text does not read
/// back as f, it keeps the `{:e}` text.
fn db_shortest_e(f: f64) -> String {
    let short = format!("{f:e}");
    let mantissa = short.split_once('e').map_or(short.as_str(), |(m, _)| m);
    let n = mantissa.chars().filter(char::is_ascii_digit).count();
    let exact = format!("{:.*e}", n.saturating_sub(1), f);
    if exact.parse::<f64>().ok() == Some(f) { exact } else { short }
}

fn db_with_exponent(mantissa: &str, exp: i64) -> String {
    let sign = if exp < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exp.unsigned_abs())
}

/// db_format_g17 is strconv.FormatFloat(f, 'g', 17, 64): 17 significant digits without the
/// trailing zeros, with an exponent below 1e-4 and from 1e17 on.
fn db_format_g17(f: f64) -> String {
    let sign = if f.is_sign_negative() { "-" } else { "" };
    // The digits rounded to 17 places, trailing zeros dropped, and where the point goes.
    let (digits, dp): (Vec<u8>, i64) = if f == 0.0 {
        (Vec::new(), 0)
    } else {
        let text = format!("{:.16e}", f.abs());
        let (mantissa, exp) = text.split_once('e').unwrap_or((text.as_str(), "0"));
        let mut digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
        while digits.last() == Some(&b'0') {
            digits.pop();
        }
        (digits, exp.parse::<i64>().unwrap_or(0) + 1)
    };
    let nd = digits.len() as i64;
    let digit = |i: i64| -> char {
        usize::try_from(i).ok().and_then(|i| digits.get(i)).map_or('0', |&d| char::from(d))
    };
    let mut prec: i64 = 17;
    let mut eprec = prec;
    if eprec > nd && nd >= dp {
        eprec = nd;
    }
    let exp = dp - 1;
    if exp < -4 || exp >= eprec {
        prec = prec.min(nd);
        let mut m = String::from(sign);
        m.push(digit(0));
        if prec > 1 {
            m.push('.');
            for i in 1..prec {
                m.push(digit(i));
            }
        }
        // Go prints zero's exponent as e+00.
        return db_with_exponent(&m, if nd == 0 { 0 } else { exp });
    }
    if prec > dp {
        prec = nd;
    }
    let frac = (prec - dp).max(0);
    let mut out = String::from(sign);
    if dp > 0 {
        for i in 0..dp {
            out.push(digit(i));
        }
    } else {
        out.push('0');
    }
    if frac > 0 {
        out.push('.');
        for i in 1..=frac {
            out.push(digit(dp + i - 1));
        }
    }
    out
}

/// db_to_lower is unicode.ToLower: one rune for one (Rust's lowercase can be several; the
/// first is Go's simple mapping).
fn db_to_lower(r: char) -> char {
    r.to_lowercase().next().unwrap_or(r)
}

/// db_is_letter is unicode.IsLetter: the general category L.
fn db_is_letter(r: char) -> bool {
    db_in_ranges(&DB_LETTER_RANGES, r)
}

/// db_is_mark is unicode.Is(unicode.M, r).
fn db_is_mark(r: char) -> bool {
    db_in_ranges(&DB_MARK_RANGES, r)
}

/// db_in_ranges reports whether r is in one of the sorted, disjoint inclusive ranges.
fn db_in_ranges(ranges: &[(u32, u32)], r: char) -> bool {
    let c = r as u32;
    let i = ranges.partition_point(|&(_, hi)| hi < c);
    ranges.get(i).is_some_and(|&(lo, _)| lo <= c)
}

// The tables below are Go's unicode.L and unicode.M at Unicode 17.0.0 (Go 1.27), generated
// with unicode.Is over every code point. The regex crate's \p{L} and \p{M} use older tables.
static DB_LETTER_RANGES: [(u32, u32); 684] = [
    (0x41, 0x5A),
    (0x61, 0x7A),
    (0xAA, 0xAA),
    (0xB5, 0xB5),
    (0xBA, 0xBA),
    (0xC0, 0xD6),
    (0xD8, 0xF6),
    (0xF8, 0x2C1),
    (0x2C6, 0x2D1),
    (0x2E0, 0x2E4),
    (0x2EC, 0x2EC),
    (0x2EE, 0x2EE),
    (0x370, 0x374),
    (0x376, 0x377),
    (0x37A, 0x37D),
    (0x37F, 0x37F),
    (0x386, 0x386),
    (0x388, 0x38A),
    (0x38C, 0x38C),
    (0x38E, 0x3A1),
    (0x3A3, 0x3F5),
    (0x3F7, 0x481),
    (0x48A, 0x52F),
    (0x531, 0x556),
    (0x559, 0x559),
    (0x560, 0x588),
    (0x5D0, 0x5EA),
    (0x5EF, 0x5F2),
    (0x620, 0x64A),
    (0x66E, 0x66F),
    (0x671, 0x6D3),
    (0x6D5, 0x6D5),
    (0x6E5, 0x6E6),
    (0x6EE, 0x6EF),
    (0x6FA, 0x6FC),
    (0x6FF, 0x6FF),
    (0x710, 0x710),
    (0x712, 0x72F),
    (0x74D, 0x7A5),
    (0x7B1, 0x7B1),
    (0x7CA, 0x7EA),
    (0x7F4, 0x7F5),
    (0x7FA, 0x7FA),
    (0x800, 0x815),
    (0x81A, 0x81A),
    (0x824, 0x824),
    (0x828, 0x828),
    (0x840, 0x858),
    (0x860, 0x86A),
    (0x870, 0x887),
    (0x889, 0x88F),
    (0x8A0, 0x8C9),
    (0x904, 0x939),
    (0x93D, 0x93D),
    (0x950, 0x950),
    (0x958, 0x961),
    (0x971, 0x980),
    (0x985, 0x98C),
    (0x98F, 0x990),
    (0x993, 0x9A8),
    (0x9AA, 0x9B0),
    (0x9B2, 0x9B2),
    (0x9B6, 0x9B9),
    (0x9BD, 0x9BD),
    (0x9CE, 0x9CE),
    (0x9DC, 0x9DD),
    (0x9DF, 0x9E1),
    (0x9F0, 0x9F1),
    (0x9FC, 0x9FC),
    (0xA05, 0xA0A),
    (0xA0F, 0xA10),
    (0xA13, 0xA28),
    (0xA2A, 0xA30),
    (0xA32, 0xA33),
    (0xA35, 0xA36),
    (0xA38, 0xA39),
    (0xA59, 0xA5C),
    (0xA5E, 0xA5E),
    (0xA72, 0xA74),
    (0xA85, 0xA8D),
    (0xA8F, 0xA91),
    (0xA93, 0xAA8),
    (0xAAA, 0xAB0),
    (0xAB2, 0xAB3),
    (0xAB5, 0xAB9),
    (0xABD, 0xABD),
    (0xAD0, 0xAD0),
    (0xAE0, 0xAE1),
    (0xAF9, 0xAF9),
    (0xB05, 0xB0C),
    (0xB0F, 0xB10),
    (0xB13, 0xB28),
    (0xB2A, 0xB30),
    (0xB32, 0xB33),
    (0xB35, 0xB39),
    (0xB3D, 0xB3D),
    (0xB5C, 0xB5D),
    (0xB5F, 0xB61),
    (0xB71, 0xB71),
    (0xB83, 0xB83),
    (0xB85, 0xB8A),
    (0xB8E, 0xB90),
    (0xB92, 0xB95),
    (0xB99, 0xB9A),
    (0xB9C, 0xB9C),
    (0xB9E, 0xB9F),
    (0xBA3, 0xBA4),
    (0xBA8, 0xBAA),
    (0xBAE, 0xBB9),
    (0xBD0, 0xBD0),
    (0xC05, 0xC0C),
    (0xC0E, 0xC10),
    (0xC12, 0xC28),
    (0xC2A, 0xC39),
    (0xC3D, 0xC3D),
    (0xC58, 0xC5A),
    (0xC5C, 0xC5D),
    (0xC60, 0xC61),
    (0xC80, 0xC80),
    (0xC85, 0xC8C),
    (0xC8E, 0xC90),
    (0xC92, 0xCA8),
    (0xCAA, 0xCB3),
    (0xCB5, 0xCB9),
    (0xCBD, 0xCBD),
    (0xCDC, 0xCDE),
    (0xCE0, 0xCE1),
    (0xCF1, 0xCF2),
    (0xD04, 0xD0C),
    (0xD0E, 0xD10),
    (0xD12, 0xD3A),
    (0xD3D, 0xD3D),
    (0xD4E, 0xD4E),
    (0xD54, 0xD56),
    (0xD5F, 0xD61),
    (0xD7A, 0xD7F),
    (0xD85, 0xD96),
    (0xD9A, 0xDB1),
    (0xDB3, 0xDBB),
    (0xDBD, 0xDBD),
    (0xDC0, 0xDC6),
    (0xE01, 0xE30),
    (0xE32, 0xE33),
    (0xE40, 0xE46),
    (0xE81, 0xE82),
    (0xE84, 0xE84),
    (0xE86, 0xE8A),
    (0xE8C, 0xEA3),
    (0xEA5, 0xEA5),
    (0xEA7, 0xEB0),
    (0xEB2, 0xEB3),
    (0xEBD, 0xEBD),
    (0xEC0, 0xEC4),
    (0xEC6, 0xEC6),
    (0xEDC, 0xEDF),
    (0xF00, 0xF00),
    (0xF40, 0xF47),
    (0xF49, 0xF6C),
    (0xF88, 0xF8C),
    (0x1000, 0x102A),
    (0x103F, 0x103F),
    (0x1050, 0x1055),
    (0x105A, 0x105D),
    (0x1061, 0x1061),
    (0x1065, 0x1066),
    (0x106E, 0x1070),
    (0x1075, 0x1081),
    (0x108E, 0x108E),
    (0x10A0, 0x10C5),
    (0x10C7, 0x10C7),
    (0x10CD, 0x10CD),
    (0x10D0, 0x10FA),
    (0x10FC, 0x1248),
    (0x124A, 0x124D),
    (0x1250, 0x1256),
    (0x1258, 0x1258),
    (0x125A, 0x125D),
    (0x1260, 0x1288),
    (0x128A, 0x128D),
    (0x1290, 0x12B0),
    (0x12B2, 0x12B5),
    (0x12B8, 0x12BE),
    (0x12C0, 0x12C0),
    (0x12C2, 0x12C5),
    (0x12C8, 0x12D6),
    (0x12D8, 0x1310),
    (0x1312, 0x1315),
    (0x1318, 0x135A),
    (0x1380, 0x138F),
    (0x13A0, 0x13F5),
    (0x13F8, 0x13FD),
    (0x1401, 0x166C),
    (0x166F, 0x167F),
    (0x1681, 0x169A),
    (0x16A0, 0x16EA),
    (0x16F1, 0x16F8),
    (0x1700, 0x1711),
    (0x171F, 0x1731),
    (0x1740, 0x1751),
    (0x1760, 0x176C),
    (0x176E, 0x1770),
    (0x1780, 0x17B3),
    (0x17D7, 0x17D7),
    (0x17DC, 0x17DC),
    (0x1820, 0x1878),
    (0x1880, 0x1884),
    (0x1887, 0x18A8),
    (0x18AA, 0x18AA),
    (0x18B0, 0x18F5),
    (0x1900, 0x191E),
    (0x1950, 0x196D),
    (0x1970, 0x1974),
    (0x1980, 0x19AB),
    (0x19B0, 0x19C9),
    (0x1A00, 0x1A16),
    (0x1A20, 0x1A54),
    (0x1AA7, 0x1AA7),
    (0x1B05, 0x1B33),
    (0x1B45, 0x1B4C),
    (0x1B83, 0x1BA0),
    (0x1BAE, 0x1BAF),
    (0x1BBA, 0x1BE5),
    (0x1C00, 0x1C23),
    (0x1C4D, 0x1C4F),
    (0x1C5A, 0x1C7D),
    (0x1C80, 0x1C8A),
    (0x1C90, 0x1CBA),
    (0x1CBD, 0x1CBF),
    (0x1CE9, 0x1CEC),
    (0x1CEE, 0x1CF3),
    (0x1CF5, 0x1CF6),
    (0x1CFA, 0x1CFA),
    (0x1D00, 0x1DBF),
    (0x1E00, 0x1F15),
    (0x1F18, 0x1F1D),
    (0x1F20, 0x1F45),
    (0x1F48, 0x1F4D),
    (0x1F50, 0x1F57),
    (0x1F59, 0x1F59),
    (0x1F5B, 0x1F5B),
    (0x1F5D, 0x1F5D),
    (0x1F5F, 0x1F7D),
    (0x1F80, 0x1FB4),
    (0x1FB6, 0x1FBC),
    (0x1FBE, 0x1FBE),
    (0x1FC2, 0x1FC4),
    (0x1FC6, 0x1FCC),
    (0x1FD0, 0x1FD3),
    (0x1FD6, 0x1FDB),
    (0x1FE0, 0x1FEC),
    (0x1FF2, 0x1FF4),
    (0x1FF6, 0x1FFC),
    (0x2071, 0x2071),
    (0x207F, 0x207F),
    (0x2090, 0x209C),
    (0x2102, 0x2102),
    (0x2107, 0x2107),
    (0x210A, 0x2113),
    (0x2115, 0x2115),
    (0x2119, 0x211D),
    (0x2124, 0x2124),
    (0x2126, 0x2126),
    (0x2128, 0x2128),
    (0x212A, 0x212D),
    (0x212F, 0x2139),
    (0x213C, 0x213F),
    (0x2145, 0x2149),
    (0x214E, 0x214E),
    (0x2183, 0x2184),
    (0x2C00, 0x2CE4),
    (0x2CEB, 0x2CEE),
    (0x2CF2, 0x2CF3),
    (0x2D00, 0x2D25),
    (0x2D27, 0x2D27),
    (0x2D2D, 0x2D2D),
    (0x2D30, 0x2D67),
    (0x2D6F, 0x2D6F),
    (0x2D80, 0x2D96),
    (0x2DA0, 0x2DA6),
    (0x2DA8, 0x2DAE),
    (0x2DB0, 0x2DB6),
    (0x2DB8, 0x2DBE),
    (0x2DC0, 0x2DC6),
    (0x2DC8, 0x2DCE),
    (0x2DD0, 0x2DD6),
    (0x2DD8, 0x2DDE),
    (0x2E2F, 0x2E2F),
    (0x3005, 0x3006),
    (0x3031, 0x3035),
    (0x303B, 0x303C),
    (0x3041, 0x3096),
    (0x309D, 0x309F),
    (0x30A1, 0x30FA),
    (0x30FC, 0x30FF),
    (0x3105, 0x312F),
    (0x3131, 0x318E),
    (0x31A0, 0x31BF),
    (0x31F0, 0x31FF),
    (0x3400, 0x4DBF),
    (0x4E00, 0xA48C),
    (0xA4D0, 0xA4FD),
    (0xA500, 0xA60C),
    (0xA610, 0xA61F),
    (0xA62A, 0xA62B),
    (0xA640, 0xA66E),
    (0xA67F, 0xA69D),
    (0xA6A0, 0xA6E5),
    (0xA717, 0xA71F),
    (0xA722, 0xA788),
    (0xA78B, 0xA7DC),
    (0xA7F1, 0xA801),
    (0xA803, 0xA805),
    (0xA807, 0xA80A),
    (0xA80C, 0xA822),
    (0xA840, 0xA873),
    (0xA882, 0xA8B3),
    (0xA8F2, 0xA8F7),
    (0xA8FB, 0xA8FB),
    (0xA8FD, 0xA8FE),
    (0xA90A, 0xA925),
    (0xA930, 0xA946),
    (0xA960, 0xA97C),
    (0xA984, 0xA9B2),
    (0xA9CF, 0xA9CF),
    (0xA9E0, 0xA9E4),
    (0xA9E6, 0xA9EF),
    (0xA9FA, 0xA9FE),
    (0xAA00, 0xAA28),
    (0xAA40, 0xAA42),
    (0xAA44, 0xAA4B),
    (0xAA60, 0xAA76),
    (0xAA7A, 0xAA7A),
    (0xAA7E, 0xAAAF),
    (0xAAB1, 0xAAB1),
    (0xAAB5, 0xAAB6),
    (0xAAB9, 0xAABD),
    (0xAAC0, 0xAAC0),
    (0xAAC2, 0xAAC2),
    (0xAADB, 0xAADD),
    (0xAAE0, 0xAAEA),
    (0xAAF2, 0xAAF4),
    (0xAB01, 0xAB06),
    (0xAB09, 0xAB0E),
    (0xAB11, 0xAB16),
    (0xAB20, 0xAB26),
    (0xAB28, 0xAB2E),
    (0xAB30, 0xAB5A),
    (0xAB5C, 0xAB69),
    (0xAB70, 0xABE2),
    (0xAC00, 0xD7A3),
    (0xD7B0, 0xD7C6),
    (0xD7CB, 0xD7FB),
    (0xF900, 0xFA6D),
    (0xFA70, 0xFAD9),
    (0xFB00, 0xFB06),
    (0xFB13, 0xFB17),
    (0xFB1D, 0xFB1D),
    (0xFB1F, 0xFB28),
    (0xFB2A, 0xFB36),
    (0xFB38, 0xFB3C),
    (0xFB3E, 0xFB3E),
    (0xFB40, 0xFB41),
    (0xFB43, 0xFB44),
    (0xFB46, 0xFBB1),
    (0xFBD3, 0xFD3D),
    (0xFD50, 0xFD8F),
    (0xFD92, 0xFDC7),
    (0xFDF0, 0xFDFB),
    (0xFE70, 0xFE74),
    (0xFE76, 0xFEFC),
    (0xFF21, 0xFF3A),
    (0xFF41, 0xFF5A),
    (0xFF66, 0xFFBE),
    (0xFFC2, 0xFFC7),
    (0xFFCA, 0xFFCF),
    (0xFFD2, 0xFFD7),
    (0xFFDA, 0xFFDC),
    (0x10000, 0x1000B),
    (0x1000D, 0x10026),
    (0x10028, 0x1003A),
    (0x1003C, 0x1003D),
    (0x1003F, 0x1004D),
    (0x10050, 0x1005D),
    (0x10080, 0x100FA),
    (0x10280, 0x1029C),
    (0x102A0, 0x102D0),
    (0x10300, 0x1031F),
    (0x1032D, 0x10340),
    (0x10342, 0x10349),
    (0x10350, 0x10375),
    (0x10380, 0x1039D),
    (0x103A0, 0x103C3),
    (0x103C8, 0x103CF),
    (0x10400, 0x1049D),
    (0x104B0, 0x104D3),
    (0x104D8, 0x104FB),
    (0x10500, 0x10527),
    (0x10530, 0x10563),
    (0x10570, 0x1057A),
    (0x1057C, 0x1058A),
    (0x1058C, 0x10592),
    (0x10594, 0x10595),
    (0x10597, 0x105A1),
    (0x105A3, 0x105B1),
    (0x105B3, 0x105B9),
    (0x105BB, 0x105BC),
    (0x105C0, 0x105F3),
    (0x10600, 0x10736),
    (0x10740, 0x10755),
    (0x10760, 0x10767),
    (0x10780, 0x10785),
    (0x10787, 0x107B0),
    (0x107B2, 0x107BA),
    (0x10800, 0x10805),
    (0x10808, 0x10808),
    (0x1080A, 0x10835),
    (0x10837, 0x10838),
    (0x1083C, 0x1083C),
    (0x1083F, 0x10855),
    (0x10860, 0x10876),
    (0x10880, 0x1089E),
    (0x108E0, 0x108F2),
    (0x108F4, 0x108F5),
    (0x10900, 0x10915),
    (0x10920, 0x10939),
    (0x10940, 0x10959),
    (0x10980, 0x109B7),
    (0x109BE, 0x109BF),
    (0x10A00, 0x10A00),
    (0x10A10, 0x10A13),
    (0x10A15, 0x10A17),
    (0x10A19, 0x10A35),
    (0x10A60, 0x10A7C),
    (0x10A80, 0x10A9C),
    (0x10AC0, 0x10AC7),
    (0x10AC9, 0x10AE4),
    (0x10B00, 0x10B35),
    (0x10B40, 0x10B55),
    (0x10B60, 0x10B72),
    (0x10B80, 0x10B91),
    (0x10C00, 0x10C48),
    (0x10C80, 0x10CB2),
    (0x10CC0, 0x10CF2),
    (0x10D00, 0x10D23),
    (0x10D4A, 0x10D65),
    (0x10D6F, 0x10D85),
    (0x10E80, 0x10EA9),
    (0x10EB0, 0x10EB1),
    (0x10EC2, 0x10EC7),
    (0x10F00, 0x10F1C),
    (0x10F27, 0x10F27),
    (0x10F30, 0x10F45),
    (0x10F70, 0x10F81),
    (0x10FB0, 0x10FC4),
    (0x10FE0, 0x10FF6),
    (0x11003, 0x11037),
    (0x11071, 0x11072),
    (0x11075, 0x11075),
    (0x11083, 0x110AF),
    (0x110D0, 0x110E8),
    (0x11103, 0x11126),
    (0x11144, 0x11144),
    (0x11147, 0x11147),
    (0x11150, 0x11172),
    (0x11176, 0x11176),
    (0x11183, 0x111B2),
    (0x111C1, 0x111C4),
    (0x111DA, 0x111DA),
    (0x111DC, 0x111DC),
    (0x11200, 0x11211),
    (0x11213, 0x1122B),
    (0x1123F, 0x11240),
    (0x11280, 0x11286),
    (0x11288, 0x11288),
    (0x1128A, 0x1128D),
    (0x1128F, 0x1129D),
    (0x1129F, 0x112A8),
    (0x112B0, 0x112DE),
    (0x11305, 0x1130C),
    (0x1130F, 0x11310),
    (0x11313, 0x11328),
    (0x1132A, 0x11330),
    (0x11332, 0x11333),
    (0x11335, 0x11339),
    (0x1133D, 0x1133D),
    (0x11350, 0x11350),
    (0x1135D, 0x11361),
    (0x11380, 0x11389),
    (0x1138B, 0x1138B),
    (0x1138E, 0x1138E),
    (0x11390, 0x113B5),
    (0x113B7, 0x113B7),
    (0x113D1, 0x113D1),
    (0x113D3, 0x113D3),
    (0x11400, 0x11434),
    (0x11447, 0x1144A),
    (0x1145F, 0x11461),
    (0x11480, 0x114AF),
    (0x114C4, 0x114C5),
    (0x114C7, 0x114C7),
    (0x11580, 0x115AE),
    (0x115D8, 0x115DB),
    (0x11600, 0x1162F),
    (0x11644, 0x11644),
    (0x11680, 0x116AA),
    (0x116B8, 0x116B8),
    (0x11700, 0x1171A),
    (0x11740, 0x11746),
    (0x11800, 0x1182B),
    (0x118A0, 0x118DF),
    (0x118FF, 0x11906),
    (0x11909, 0x11909),
    (0x1190C, 0x11913),
    (0x11915, 0x11916),
    (0x11918, 0x1192F),
    (0x1193F, 0x1193F),
    (0x11941, 0x11941),
    (0x119A0, 0x119A7),
    (0x119AA, 0x119D0),
    (0x119E1, 0x119E1),
    (0x119E3, 0x119E3),
    (0x11A00, 0x11A00),
    (0x11A0B, 0x11A32),
    (0x11A3A, 0x11A3A),
    (0x11A50, 0x11A50),
    (0x11A5C, 0x11A89),
    (0x11A9D, 0x11A9D),
    (0x11AB0, 0x11AF8),
    (0x11BC0, 0x11BE0),
    (0x11C00, 0x11C08),
    (0x11C0A, 0x11C2E),
    (0x11C40, 0x11C40),
    (0x11C72, 0x11C8F),
    (0x11D00, 0x11D06),
    (0x11D08, 0x11D09),
    (0x11D0B, 0x11D30),
    (0x11D46, 0x11D46),
    (0x11D60, 0x11D65),
    (0x11D67, 0x11D68),
    (0x11D6A, 0x11D89),
    (0x11D98, 0x11D98),
    (0x11DB0, 0x11DDB),
    (0x11EE0, 0x11EF2),
    (0x11F02, 0x11F02),
    (0x11F04, 0x11F10),
    (0x11F12, 0x11F33),
    (0x11FB0, 0x11FB0),
    (0x12000, 0x12399),
    (0x12480, 0x12543),
    (0x12F90, 0x12FF0),
    (0x13000, 0x1342F),
    (0x13441, 0x13446),
    (0x13460, 0x143FA),
    (0x14400, 0x14646),
    (0x16100, 0x1611D),
    (0x16800, 0x16A38),
    (0x16A40, 0x16A5E),
    (0x16A70, 0x16ABE),
    (0x16AD0, 0x16AED),
    (0x16B00, 0x16B2F),
    (0x16B40, 0x16B43),
    (0x16B63, 0x16B77),
    (0x16B7D, 0x16B8F),
    (0x16D40, 0x16D6C),
    (0x16E40, 0x16E7F),
    (0x16EA0, 0x16EB8),
    (0x16EBB, 0x16ED3),
    (0x16F00, 0x16F4A),
    (0x16F50, 0x16F50),
    (0x16F93, 0x16F9F),
    (0x16FE0, 0x16FE1),
    (0x16FE3, 0x16FE3),
    (0x16FF2, 0x16FF3),
    (0x17000, 0x18CD5),
    (0x18CFF, 0x18D1E),
    (0x18D80, 0x18DF2),
    (0x1AFF0, 0x1AFF3),
    (0x1AFF5, 0x1AFFB),
    (0x1AFFD, 0x1AFFE),
    (0x1B000, 0x1B122),
    (0x1B132, 0x1B132),
    (0x1B150, 0x1B152),
    (0x1B155, 0x1B155),
    (0x1B164, 0x1B167),
    (0x1B170, 0x1B2FB),
    (0x1BC00, 0x1BC6A),
    (0x1BC70, 0x1BC7C),
    (0x1BC80, 0x1BC88),
    (0x1BC90, 0x1BC99),
    (0x1D400, 0x1D454),
    (0x1D456, 0x1D49C),
    (0x1D49E, 0x1D49F),
    (0x1D4A2, 0x1D4A2),
    (0x1D4A5, 0x1D4A6),
    (0x1D4A9, 0x1D4AC),
    (0x1D4AE, 0x1D4B9),
    (0x1D4BB, 0x1D4BB),
    (0x1D4BD, 0x1D4C3),
    (0x1D4C5, 0x1D505),
    (0x1D507, 0x1D50A),
    (0x1D50D, 0x1D514),
    (0x1D516, 0x1D51C),
    (0x1D51E, 0x1D539),
    (0x1D53B, 0x1D53E),
    (0x1D540, 0x1D544),
    (0x1D546, 0x1D546),
    (0x1D54A, 0x1D550),
    (0x1D552, 0x1D6A5),
    (0x1D6A8, 0x1D6C0),
    (0x1D6C2, 0x1D6DA),
    (0x1D6DC, 0x1D6FA),
    (0x1D6FC, 0x1D714),
    (0x1D716, 0x1D734),
    (0x1D736, 0x1D74E),
    (0x1D750, 0x1D76E),
    (0x1D770, 0x1D788),
    (0x1D78A, 0x1D7A8),
    (0x1D7AA, 0x1D7C2),
    (0x1D7C4, 0x1D7CB),
    (0x1DF00, 0x1DF1E),
    (0x1DF25, 0x1DF2A),
    (0x1E030, 0x1E06D),
    (0x1E100, 0x1E12C),
    (0x1E137, 0x1E13D),
    (0x1E14E, 0x1E14E),
    (0x1E290, 0x1E2AD),
    (0x1E2C0, 0x1E2EB),
    (0x1E4D0, 0x1E4EB),
    (0x1E5D0, 0x1E5ED),
    (0x1E5F0, 0x1E5F0),
    (0x1E6C0, 0x1E6DE),
    (0x1E6E0, 0x1E6E2),
    (0x1E6E4, 0x1E6E5),
    (0x1E6E7, 0x1E6ED),
    (0x1E6F0, 0x1E6F4),
    (0x1E6FE, 0x1E6FF),
    (0x1E7E0, 0x1E7E6),
    (0x1E7E8, 0x1E7EB),
    (0x1E7ED, 0x1E7EE),
    (0x1E7F0, 0x1E7FE),
    (0x1E800, 0x1E8C4),
    (0x1E900, 0x1E943),
    (0x1E94B, 0x1E94B),
    (0x1EE00, 0x1EE03),
    (0x1EE05, 0x1EE1F),
    (0x1EE21, 0x1EE22),
    (0x1EE24, 0x1EE24),
    (0x1EE27, 0x1EE27),
    (0x1EE29, 0x1EE32),
    (0x1EE34, 0x1EE37),
    (0x1EE39, 0x1EE39),
    (0x1EE3B, 0x1EE3B),
    (0x1EE42, 0x1EE42),
    (0x1EE47, 0x1EE47),
    (0x1EE49, 0x1EE49),
    (0x1EE4B, 0x1EE4B),
    (0x1EE4D, 0x1EE4F),
    (0x1EE51, 0x1EE52),
    (0x1EE54, 0x1EE54),
    (0x1EE57, 0x1EE57),
    (0x1EE59, 0x1EE59),
    (0x1EE5B, 0x1EE5B),
    (0x1EE5D, 0x1EE5D),
    (0x1EE5F, 0x1EE5F),
    (0x1EE61, 0x1EE62),
    (0x1EE64, 0x1EE64),
    (0x1EE67, 0x1EE6A),
    (0x1EE6C, 0x1EE72),
    (0x1EE74, 0x1EE77),
    (0x1EE79, 0x1EE7C),
    (0x1EE7E, 0x1EE7E),
    (0x1EE80, 0x1EE89),
    (0x1EE8B, 0x1EE9B),
    (0x1EEA1, 0x1EEA3),
    (0x1EEA5, 0x1EEA9),
    (0x1EEAB, 0x1EEBB),
    (0x20000, 0x2A6DF),
    (0x2A700, 0x2B81D),
    (0x2B820, 0x2CEAD),
    (0x2CEB0, 0x2EBE0),
    (0x2EBF0, 0x2EE5D),
    (0x2F800, 0x2FA1D),
    (0x30000, 0x3134A),
    (0x31350, 0x33479),
];
static DB_MARK_RANGES: [(u32, u32); 327] = [
    (0x300, 0x36F),
    (0x483, 0x489),
    (0x591, 0x5BD),
    (0x5BF, 0x5BF),
    (0x5C1, 0x5C2),
    (0x5C4, 0x5C5),
    (0x5C7, 0x5C7),
    (0x610, 0x61A),
    (0x64B, 0x65F),
    (0x670, 0x670),
    (0x6D6, 0x6DC),
    (0x6DF, 0x6E4),
    (0x6E7, 0x6E8),
    (0x6EA, 0x6ED),
    (0x711, 0x711),
    (0x730, 0x74A),
    (0x7A6, 0x7B0),
    (0x7EB, 0x7F3),
    (0x7FD, 0x7FD),
    (0x816, 0x819),
    (0x81B, 0x823),
    (0x825, 0x827),
    (0x829, 0x82D),
    (0x859, 0x85B),
    (0x897, 0x89F),
    (0x8CA, 0x8E1),
    (0x8E3, 0x903),
    (0x93A, 0x93C),
    (0x93E, 0x94F),
    (0x951, 0x957),
    (0x962, 0x963),
    (0x981, 0x983),
    (0x9BC, 0x9BC),
    (0x9BE, 0x9C4),
    (0x9C7, 0x9C8),
    (0x9CB, 0x9CD),
    (0x9D7, 0x9D7),
    (0x9E2, 0x9E3),
    (0x9FE, 0x9FE),
    (0xA01, 0xA03),
    (0xA3C, 0xA3C),
    (0xA3E, 0xA42),
    (0xA47, 0xA48),
    (0xA4B, 0xA4D),
    (0xA51, 0xA51),
    (0xA70, 0xA71),
    (0xA75, 0xA75),
    (0xA81, 0xA83),
    (0xABC, 0xABC),
    (0xABE, 0xAC5),
    (0xAC7, 0xAC9),
    (0xACB, 0xACD),
    (0xAE2, 0xAE3),
    (0xAFA, 0xAFF),
    (0xB01, 0xB03),
    (0xB3C, 0xB3C),
    (0xB3E, 0xB44),
    (0xB47, 0xB48),
    (0xB4B, 0xB4D),
    (0xB55, 0xB57),
    (0xB62, 0xB63),
    (0xB82, 0xB82),
    (0xBBE, 0xBC2),
    (0xBC6, 0xBC8),
    (0xBCA, 0xBCD),
    (0xBD7, 0xBD7),
    (0xC00, 0xC04),
    (0xC3C, 0xC3C),
    (0xC3E, 0xC44),
    (0xC46, 0xC48),
    (0xC4A, 0xC4D),
    (0xC55, 0xC56),
    (0xC62, 0xC63),
    (0xC81, 0xC83),
    (0xCBC, 0xCBC),
    (0xCBE, 0xCC4),
    (0xCC6, 0xCC8),
    (0xCCA, 0xCCD),
    (0xCD5, 0xCD6),
    (0xCE2, 0xCE3),
    (0xCF3, 0xCF3),
    (0xD00, 0xD03),
    (0xD3B, 0xD3C),
    (0xD3E, 0xD44),
    (0xD46, 0xD48),
    (0xD4A, 0xD4D),
    (0xD57, 0xD57),
    (0xD62, 0xD63),
    (0xD81, 0xD83),
    (0xDCA, 0xDCA),
    (0xDCF, 0xDD4),
    (0xDD6, 0xDD6),
    (0xDD8, 0xDDF),
    (0xDF2, 0xDF3),
    (0xE31, 0xE31),
    (0xE34, 0xE3A),
    (0xE47, 0xE4E),
    (0xEB1, 0xEB1),
    (0xEB4, 0xEBC),
    (0xEC8, 0xECE),
    (0xF18, 0xF19),
    (0xF35, 0xF35),
    (0xF37, 0xF37),
    (0xF39, 0xF39),
    (0xF3E, 0xF3F),
    (0xF71, 0xF84),
    (0xF86, 0xF87),
    (0xF8D, 0xF97),
    (0xF99, 0xFBC),
    (0xFC6, 0xFC6),
    (0x102B, 0x103E),
    (0x1056, 0x1059),
    (0x105E, 0x1060),
    (0x1062, 0x1064),
    (0x1067, 0x106D),
    (0x1071, 0x1074),
    (0x1082, 0x108D),
    (0x108F, 0x108F),
    (0x109A, 0x109D),
    (0x135D, 0x135F),
    (0x1712, 0x1715),
    (0x1732, 0x1734),
    (0x1752, 0x1753),
    (0x1772, 0x1773),
    (0x17B4, 0x17D3),
    (0x17DD, 0x17DD),
    (0x180B, 0x180D),
    (0x180F, 0x180F),
    (0x1885, 0x1886),
    (0x18A9, 0x18A9),
    (0x1920, 0x192B),
    (0x1930, 0x193B),
    (0x1A17, 0x1A1B),
    (0x1A55, 0x1A5E),
    (0x1A60, 0x1A7C),
    (0x1A7F, 0x1A7F),
    (0x1AB0, 0x1ADD),
    (0x1AE0, 0x1AEB),
    (0x1B00, 0x1B04),
    (0x1B34, 0x1B44),
    (0x1B6B, 0x1B73),
    (0x1B80, 0x1B82),
    (0x1BA1, 0x1BAD),
    (0x1BE6, 0x1BF3),
    (0x1C24, 0x1C37),
    (0x1CD0, 0x1CD2),
    (0x1CD4, 0x1CE8),
    (0x1CED, 0x1CED),
    (0x1CF4, 0x1CF4),
    (0x1CF7, 0x1CF9),
    (0x1DC0, 0x1DFF),
    (0x20D0, 0x20F0),
    (0x2CEF, 0x2CF1),
    (0x2D7F, 0x2D7F),
    (0x2DE0, 0x2DFF),
    (0x302A, 0x302F),
    (0x3099, 0x309A),
    (0xA66F, 0xA672),
    (0xA674, 0xA67D),
    (0xA69E, 0xA69F),
    (0xA6F0, 0xA6F1),
    (0xA802, 0xA802),
    (0xA806, 0xA806),
    (0xA80B, 0xA80B),
    (0xA823, 0xA827),
    (0xA82C, 0xA82C),
    (0xA880, 0xA881),
    (0xA8B4, 0xA8C5),
    (0xA8E0, 0xA8F1),
    (0xA8FF, 0xA8FF),
    (0xA926, 0xA92D),
    (0xA947, 0xA953),
    (0xA980, 0xA983),
    (0xA9B3, 0xA9C0),
    (0xA9E5, 0xA9E5),
    (0xAA29, 0xAA36),
    (0xAA43, 0xAA43),
    (0xAA4C, 0xAA4D),
    (0xAA7B, 0xAA7D),
    (0xAAB0, 0xAAB0),
    (0xAAB2, 0xAAB4),
    (0xAAB7, 0xAAB8),
    (0xAABE, 0xAABF),
    (0xAAC1, 0xAAC1),
    (0xAAEB, 0xAAEF),
    (0xAAF5, 0xAAF6),
    (0xABE3, 0xABEA),
    (0xABEC, 0xABED),
    (0xFB1E, 0xFB1E),
    (0xFE00, 0xFE0F),
    (0xFE20, 0xFE2F),
    (0x101FD, 0x101FD),
    (0x102E0, 0x102E0),
    (0x10376, 0x1037A),
    (0x10A01, 0x10A03),
    (0x10A05, 0x10A06),
    (0x10A0C, 0x10A0F),
    (0x10A38, 0x10A3A),
    (0x10A3F, 0x10A3F),
    (0x10AE5, 0x10AE6),
    (0x10D24, 0x10D27),
    (0x10D69, 0x10D6D),
    (0x10EAB, 0x10EAC),
    (0x10EFA, 0x10EFF),
    (0x10F46, 0x10F50),
    (0x10F82, 0x10F85),
    (0x11000, 0x11002),
    (0x11038, 0x11046),
    (0x11070, 0x11070),
    (0x11073, 0x11074),
    (0x1107F, 0x11082),
    (0x110B0, 0x110BA),
    (0x110C2, 0x110C2),
    (0x11100, 0x11102),
    (0x11127, 0x11134),
    (0x11145, 0x11146),
    (0x11173, 0x11173),
    (0x11180, 0x11182),
    (0x111B3, 0x111C0),
    (0x111C9, 0x111CC),
    (0x111CE, 0x111CF),
    (0x1122C, 0x11237),
    (0x1123E, 0x1123E),
    (0x11241, 0x11241),
    (0x112DF, 0x112EA),
    (0x11300, 0x11303),
    (0x1133B, 0x1133C),
    (0x1133E, 0x11344),
    (0x11347, 0x11348),
    (0x1134B, 0x1134D),
    (0x11357, 0x11357),
    (0x11362, 0x11363),
    (0x11366, 0x1136C),
    (0x11370, 0x11374),
    (0x113B8, 0x113C0),
    (0x113C2, 0x113C2),
    (0x113C5, 0x113C5),
    (0x113C7, 0x113CA),
    (0x113CC, 0x113D0),
    (0x113D2, 0x113D2),
    (0x113E1, 0x113E2),
    (0x11435, 0x11446),
    (0x1145E, 0x1145E),
    (0x114B0, 0x114C3),
    (0x115AF, 0x115B5),
    (0x115B8, 0x115C0),
    (0x115DC, 0x115DD),
    (0x11630, 0x11640),
    (0x116AB, 0x116B7),
    (0x1171D, 0x1172B),
    (0x1182C, 0x1183A),
    (0x11930, 0x11935),
    (0x11937, 0x11938),
    (0x1193B, 0x1193E),
    (0x11940, 0x11940),
    (0x11942, 0x11943),
    (0x119D1, 0x119D7),
    (0x119DA, 0x119E0),
    (0x119E4, 0x119E4),
    (0x11A01, 0x11A0A),
    (0x11A33, 0x11A39),
    (0x11A3B, 0x11A3E),
    (0x11A47, 0x11A47),
    (0x11A51, 0x11A5B),
    (0x11A8A, 0x11A99),
    (0x11B60, 0x11B67),
    (0x11C2F, 0x11C36),
    (0x11C38, 0x11C3F),
    (0x11C92, 0x11CA7),
    (0x11CA9, 0x11CB6),
    (0x11D31, 0x11D36),
    (0x11D3A, 0x11D3A),
    (0x11D3C, 0x11D3D),
    (0x11D3F, 0x11D45),
    (0x11D47, 0x11D47),
    (0x11D8A, 0x11D8E),
    (0x11D90, 0x11D91),
    (0x11D93, 0x11D97),
    (0x11EF3, 0x11EF6),
    (0x11F00, 0x11F01),
    (0x11F03, 0x11F03),
    (0x11F34, 0x11F3A),
    (0x11F3E, 0x11F42),
    (0x11F5A, 0x11F5A),
    (0x13440, 0x13440),
    (0x13447, 0x13455),
    (0x1611E, 0x1612F),
    (0x16AF0, 0x16AF4),
    (0x16B30, 0x16B36),
    (0x16F4F, 0x16F4F),
    (0x16F51, 0x16F87),
    (0x16F8F, 0x16F92),
    (0x16FE4, 0x16FE4),
    (0x16FF0, 0x16FF1),
    (0x1BC9D, 0x1BC9E),
    (0x1CF00, 0x1CF2D),
    (0x1CF30, 0x1CF46),
    (0x1D165, 0x1D169),
    (0x1D16D, 0x1D172),
    (0x1D17B, 0x1D182),
    (0x1D185, 0x1D18B),
    (0x1D1AA, 0x1D1AD),
    (0x1D242, 0x1D244),
    (0x1DA00, 0x1DA36),
    (0x1DA3B, 0x1DA6C),
    (0x1DA75, 0x1DA75),
    (0x1DA84, 0x1DA84),
    (0x1DA9B, 0x1DA9F),
    (0x1DAA1, 0x1DAAF),
    (0x1E000, 0x1E006),
    (0x1E008, 0x1E018),
    (0x1E01B, 0x1E021),
    (0x1E023, 0x1E024),
    (0x1E026, 0x1E02A),
    (0x1E08F, 0x1E08F),
    (0x1E130, 0x1E136),
    (0x1E2AE, 0x1E2AE),
    (0x1E2EC, 0x1E2EF),
    (0x1E4EC, 0x1E4EF),
    (0x1E5EE, 0x1E5EF),
    (0x1E6E3, 0x1E6E3),
    (0x1E6E6, 0x1E6E6),
    (0x1E6EE, 0x1E6EF),
    (0x1E6F5, 0x1E6F5),
    (0x1E8D0, 0x1E8D6),
    (0x1E944, 0x1E94A),
    (0xE0100, 0xE01EF),
];
