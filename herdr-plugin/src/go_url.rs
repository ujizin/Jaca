//! Go's net/url: url.Parse and the URL's methods, the escaping functions and query decoding,
//! ported from Go's net/url/url.go with the defaults of a `go 1.24` module (a host with several
//! colons takes the last one as the port's, and a query decodes at most 10000 parameters).
//!
//! Go strings are bytes; the fields here are UTF-8, so bytes that a "%" escape decodes to and
//! that are not UTF-8 read as U+FFFD. A path or fragment like that keeps its escaped form in
//! raw_path or raw_fragment, so String still writes the bytes Go writes.

use std::collections::BTreeMap;
use std::fmt;

use crate::*;

/// GoUrlError is url.Error: it reports an error and the operation and URL that caused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoUrlError {
    pub op: String,
    pub url: String,
    pub err: String,
}

impl fmt::Display for GoUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.op, go_quote(&self.url), self.err)
    }
}

impl std::error::Error for GoUrlError {}

const UPPERHEX: &[u8; 16] = b"0123456789ABCDEF";

fn ishex(c: u8) -> bool {
    TABLE[usize::from(c)] & HEX_CHAR != 0
}

// Precondition: ishex(c) is true.
fn unhex(c: u8) -> u8 {
    9 * (c >> 6) + (c & 15)
}

/// GoUrlEscapeError is url.EscapeError: a "%" escape that is not valid where it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoUrlEscapeError(pub Vec<u8>);

impl fmt::Display for GoUrlEscapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid URL escape {}", go_quote_bytes(&self.0))
    }
}

impl std::error::Error for GoUrlEscapeError {}

/// GoUrlInvalidHostError is url.InvalidHostError: a character a host name can't have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoUrlInvalidHostError(pub Vec<u8>);

impl fmt::Display for GoUrlInvalidHostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid character {} in host name", go_quote_bytes(&self.0))
    }
}

impl std::error::Error for GoUrlInvalidHostError {}

// The encoding modes (Go's encoding type).
const ENCODE_PATH: u8 = 1;
const ENCODE_PATH_SEGMENT: u8 = 1 << 1;
const ENCODE_HOST: u8 = 1 << 2;
const ENCODE_ZONE: u8 = 1 << 3;
const ENCODE_USER_PASSWORD: u8 = 1 << 4;
const ENCODE_QUERY_COMPONENT: u8 = 1 << 5;
const ENCODE_FRAGMENT: u8 = 1 << 6;
// hexChar is actually NOT an encoding mode, but there are only seven
// encoding modes. We might as well abuse the otherwise unused most
// significant bit in uint8 to indicate whether a character is
// hexadecimal.
const HEX_CHAR: u8 = 1 << 7;

/// TABLE is Go's generated encoding table: for each byte, the modes that leave it unescaped,
/// and HEX_CHAR for a hexadecimal digit.
const TABLE: [u8; 256] = build_table();

const fn build_table() -> [u8; 256] {
    const MODES: [u8; 7] = [
        ENCODE_PATH,
        ENCODE_PATH_SEGMENT,
        ENCODE_HOST,
        ENCODE_ZONE,
        ENCODE_USER_PASSWORD,
        ENCODE_QUERY_COMPONENT,
        ENCODE_FRAGMENT,
    ];
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let c = i as u8;
        if c.is_ascii_hexdigit() {
            // Set the hexChar bit if this char is hexadecimal.
            table[i] |= HEX_CHAR;
        }
        let mut m = 0;
        while m < MODES.len() {
            if !reference_should_escape(c, MODES[m]) {
                // Set this encoding mode's bit if this char should NOT be
                // escaped.
                table[i] |= MODES[m];
            }
            m += 1;
        }
        i += 1;
    }
    table
}

/// reference_should_escape is gen_encoding_table.go's shouldEscape, which the table is built
/// from. It returns true if the specified character should be escaped when appearing in a URL
/// string, according to RFC 3986.
///
/// Please be informed that for now shouldEscape does not check all
/// reserved characters correctly. See golang.org/issue/5684.
const fn reference_should_escape(c: u8, mode: u8) -> bool {
    // §2.3 Unreserved characters (alphanum)
    if c.is_ascii_alphanumeric() {
        return false;
    }

    if mode == ENCODE_HOST || mode == ENCODE_ZONE {
        // §3.2.2 Host allows
        //	sub-delims = "!" / "$" / "&" / "'" / "(" / ")" / "*" / "+" / "," / ";" / "="
        // as part of reg-name.
        // We add : because we include :port as part of host.
        // We add [ ] because we include [ipv6]:port as part of host.
        // We add < > because they're the only characters left that
        // we could possibly allow, and Parse will reject them if we
        // escape them (because hosts can't use %-encoding for
        // ASCII bytes).
        if matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        ) {
            return false;
        }
    }

    match c {
        b'-' | b'_' | b'.' | b'~' => return false, // §2.3 Unreserved characters (mark)
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => {
            // §2.2 Reserved characters (reserved)
            // Different sections of the URL allow a few of
            // the reserved characters to appear unescaped.
            match mode {
                ENCODE_PATH => {
                    // §3.3
                    // The RFC allows : @ & = + $ but saves / ; , for assigning
                    // meaning to individual path segments. This package
                    // only manipulates the path as a whole, so we allow those
                    // last three as well. That leaves only ? to escape.
                    return c == b'?';
                }
                ENCODE_PATH_SEGMENT => {
                    // §3.3
                    // The RFC allows : @ & = + $ but saves / ; , for assigning
                    // meaning to individual path segments.
                    return c == b'/' || c == b';' || c == b',' || c == b'?';
                }
                ENCODE_USER_PASSWORD => {
                    // §3.2.1
                    // The RFC allows ';', ':', '&', '=', '+', '$', and ',' in
                    // userinfo, so we must escape only '@', '/', and '?'.
                    // The parsing of userinfo treats ':' as special so we must escape
                    // that too.
                    return c == b'@' || c == b'/' || c == b'?' || c == b':';
                }
                ENCODE_QUERY_COMPONENT => {
                    // §3.4
                    // The RFC reserves (so we must escape) everything.
                    return true;
                }
                ENCODE_FRAGMENT => {
                    // §4.1
                    // The RFC text is silent but the grammar allows
                    // everything, so escape nothing.
                    return false;
                }
                _ => {}
            }
        }
        _ => {}
    }

    if mode == ENCODE_FRAGMENT {
        // RFC 3986 §2.2 allows not escaping sub-delims. A subset of sub-delims are
        // included in reserved from RFC 2396 §2.2. The remaining sub-delims do not
        // need to be escaped. To minimize potential breakage, we apply two restrictions:
        // (1) we always escape sub-delims outside of the fragment, and (2) we always
        // escape single quote to avoid breaking callers that had previously assumed that
        // single quotes would be escaped. See issue #19917.
        if matches!(c, b'!' | b'(' | b')' | b'*') {
            return false;
        }
    }

    // Everything else must be escaped.
    true
}

// See the reference implementation in gen_encoding_table.go.
fn should_escape(c: u8, mode: u8) -> bool {
    TABLE[usize::from(c)] & mode == 0
}

/// text is a Go string as UTF-8, each byte that is not UTF-8 as one U+FFFD.
fn text(b: Vec<u8>) -> String {
    // One U+FFFD per bad byte, as a later rune walk or json.Marshal of the Go bytes gives.
    String::from_utf8(b).unwrap_or_else(|e| crate::go_utf8_lossy(e.as_bytes()).into_owned())
}

/// query_unescape is url.QueryUnescape: it does the inverse transformation of query_escape,
/// converting each 3-byte encoded substring of the form "%AB" into the hex-decoded byte 0xAB.
/// It returns an error if any % is not followed by two hexadecimal digits, and also (unlike Go,
/// whose strings are bytes) when the decoded bytes are not UTF-8.
pub fn query_unescape(s: &str) -> Res<String> {
    Ok(String::from_utf8(unescape(s.as_bytes(), ENCODE_QUERY_COMPONENT)?)?)
}

/// query_unescape_bytes is url.QueryUnescape with the decoded bytes as they are.
pub fn query_unescape_bytes(s: &str) -> Res<Vec<u8>> {
    unescape(s.as_bytes(), ENCODE_QUERY_COMPONENT)
}

/// path_unescape is url.PathUnescape: it does the inverse transformation of path_escape,
/// converting each 3-byte encoded substring of the form "%AB" into the hex-decoded byte 0xAB.
/// It returns an error if any % is not followed by two hexadecimal digits, and also (unlike Go,
/// whose strings are bytes) when the decoded bytes are not UTF-8.
///
/// path_unescape is identical to query_unescape except that it does not unescape '+' to ' '
/// (space).
pub fn path_unescape(s: &str) -> Res<String> {
    Ok(String::from_utf8(unescape(s.as_bytes(), ENCODE_PATH_SEGMENT)?)?)
}

/// path_unescape_bytes is url.PathUnescape with the decoded bytes as they are.
pub fn path_unescape_bytes(s: &str) -> Res<Vec<u8>> {
    unescape(s.as_bytes(), ENCODE_PATH_SEGMENT)
}

/// unescape unescapes a string; the mode specifies
/// which section of the URL string is being unescaped.
fn unescape(s: &[u8], mode: u8) -> Res<Vec<u8>> {
    // Count %, check that they're well-formed.
    let mut n = 0;
    let mut has_plus = false;
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'%' => {
                n += 1;
                let (Some(&h1), Some(&h2)) = (s.get(i + 1), s.get(i + 2)) else {
                    return Err(Box::new(GoUrlEscapeError(s[i..].to_vec())));
                };
                if !ishex(h1) || !ishex(h2) {
                    return Err(Box::new(GoUrlEscapeError(s[i..i + 3].to_vec())));
                }
                // Per https://tools.ietf.org/html/rfc3986#page-21
                // in the host component %-encoding can only be used
                // for non-ASCII bytes.
                // But https://tools.ietf.org/html/rfc6874#section-2
                // introduces %25 being allowed to escape a percent sign
                // in IPv6 scoped-address literals. Yay.
                if mode == ENCODE_HOST && unhex(h1) < 8 && &s[i..i + 3] != b"%25" {
                    return Err(Box::new(GoUrlEscapeError(s[i..i + 3].to_vec())));
                }
                if mode == ENCODE_ZONE {
                    // RFC 6874 says basically "anything goes" for zone identifiers
                    // and that even non-ASCII can be redundantly escaped,
                    // but it seems prudent to restrict %-escaped bytes here to those
                    // that are valid host name bytes in their unescaped form.
                    // That is, you can use escaping in the zone identifier but not
                    // to introduce bytes you couldn't just write directly.
                    // But Windows puts spaces here! Yay.
                    let v = (unhex(h1) << 4) | unhex(h2);
                    if &s[i..i + 3] != b"%25" && v != b' ' && should_escape(v, ENCODE_HOST) {
                        return Err(Box::new(GoUrlEscapeError(s[i..i + 3].to_vec())));
                    }
                }
                i += 3;
            }
            b'+' => {
                has_plus = mode == ENCODE_QUERY_COMPONENT;
                i += 1;
            }
            c => {
                if (mode == ENCODE_HOST || mode == ENCODE_ZONE) && c < 0x80 && should_escape(c, mode) {
                    return Err(Box::new(GoUrlInvalidHostError(vec![c])));
                }
                i += 1;
            }
        }
    }

    if n == 0 && !has_plus {
        return Ok(s.to_vec());
    }

    let unescaped_plus_sign = if mode == ENCODE_QUERY_COMPONENT { b' ' } else { b'+' };
    let mut t = Vec::with_capacity(s.len().saturating_sub(2 * n));
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'%' => {
                // In the loop above, we established that unhex's precondition is
                // fulfilled for both s[i+1] and s[i+2].
                if let (Some(&h1), Some(&h2)) = (s.get(i + 1), s.get(i + 2)) {
                    t.push((unhex(h1) << 4) | unhex(h2));
                }
                i += 2;
            }
            b'+' => t.push(unescaped_plus_sign),
            c => t.push(c),
        }
        i += 1;
    }
    Ok(t)
}

/// query_escape is url.QueryEscape: it escapes the string so it can be safely placed inside a
/// URL query.
pub fn query_escape(s: &str) -> String {
    escape(s.as_bytes(), ENCODE_QUERY_COMPONENT)
}

/// path_escape is url.PathEscape: it escapes the string so it can be safely placed inside a URL
/// path segment, replacing special characters (including /) with %XX sequences as needed.
pub fn path_escape(s: &str) -> String {
    escape(s.as_bytes(), ENCODE_PATH_SEGMENT)
}

/// escape writes every byte mode doesn't allow as %XX (a space as "+" in a query component).
/// Every byte from 0x80 up is escaped, so the result is ASCII.
fn escape(s: &[u8], mode: u8) -> String {
    let mut t = String::with_capacity(s.len());
    for &c in s {
        if c == b' ' && mode == ENCODE_QUERY_COMPONENT {
            t.push('+');
        } else if should_escape(c, mode) {
            t.push('%');
            t.push(char::from(UPPERHEX[usize::from(c >> 4)]));
            t.push(char::from(UPPERHEX[usize::from(c & 15)]));
        } else {
            t.push(char::from(c));
        }
    }
    t
}

/// GoUrl is url.URL: a parsed URL (technically, a URI reference).
///
/// The general form represented is:
///
/// ```text
/// [scheme:][//[userinfo@]host][/]path[?query][#fragment]
/// ```
///
/// URLs that do not start with a slash after the scheme are interpreted as:
///
/// ```text
/// scheme:opaque[?query][#fragment]
/// ```
///
/// The host field contains the host and port subcomponents of the URL.
/// When the port is present, it is separated from the host with a colon.
/// When the host is an IPv6 address, it must be enclosed in square brackets:
/// "[fe80::1]:80".
///
/// Note that the path field is stored in decoded form: /%47%6f%2f becomes /Go/.
/// A consequence is that it is impossible to tell which slashes in the path were
/// slashes in the raw URL and which were %2f. This distinction is rarely important,
/// but when it is, the code should use the escaped_path method, which preserves
/// the original encoding of path. The fragment field is also stored in decoded form,
/// use escaped_fragment to retrieve the original encoding.
///
/// Display (Go's String) uses the escaped_path method to obtain the path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoUrl {
    pub scheme: String,
    /// encoded opaque data
    pub opaque: String,
    /// username and password information
    pub user: Option<GoUserinfo>,
    /// "host" or "host:port" (see hostname and port methods)
    pub host: String,
    /// path (relative paths may omit leading slash)
    pub path: String,
    /// fragment for references (without '#')
    pub fragment: String,
    /// raw_query contains the encoded query values, without the initial '?'.
    /// Use query to decode the query.
    pub raw_query: String,
    /// raw_path is an optional field containing an encoded path hint.
    /// See the escaped_path method for more details.
    ///
    /// In general, code should call escaped_path instead of reading raw_path.
    pub raw_path: String,
    /// raw_fragment is an optional field containing an encoded fragment hint.
    /// See the escaped_fragment method for more details.
    ///
    /// In general, code should call escaped_fragment instead of reading raw_fragment.
    pub raw_fragment: String,
    /// force_query indicates whether the original URL contained a query ('?') character.
    /// When set, Display will include a trailing '?', even when raw_query is empty.
    pub force_query: bool,
    /// omit_host indicates the URL has an empty host (authority).
    /// When set, Display will not include the host when it is empty.
    pub omit_host: bool,
}

/// GoUserinfo is url.Userinfo, an immutable encapsulation of username and password details for
/// a URL. An existing GoUserinfo value is guaranteed to have a username set (potentially empty,
/// as allowed by RFC 2396), and optionally a password.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GoUserinfo {
    username: String,
    password: String,
    password_set: bool,
}

impl GoUserinfo {
    /// user is url.User: a GoUserinfo containing the provided username and no password set.
    pub fn user(username: &str) -> GoUserinfo {
        GoUserinfo { username: username.to_string(), password: String::new(), password_set: false }
    }

    /// user_password is url.UserPassword: a GoUserinfo containing the provided username and
    /// password.
    ///
    /// This functionality should only be used with legacy web sites.
    /// RFC 2396 warns that interpreting Userinfo this way
    /// “is NOT RECOMMENDED, because the passing of authentication
    /// information in clear text (such as URI) has proven to be a
    /// security risk in almost every case where it has been used.”
    pub fn user_password(username: &str, password: &str) -> GoUserinfo {
        GoUserinfo { username: username.to_string(), password: password.to_string(), password_set: true }
    }

    /// username returns the username.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// password returns the password in case it is set, and whether it is set.
    pub fn password(&self) -> (&str, bool) {
        (&self.password, self.password_set)
    }
}

/// Display returns the encoded userinfo information in the standard form of
/// "username[:password]".
impl fmt::Display for GoUserinfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&escape(self.username.as_bytes(), ENCODE_USER_PASSWORD))?;
        if self.password_set {
            f.write_str(":")?;
            f.write_str(&escape(self.password.as_bytes(), ENCODE_USER_PASSWORD))?;
        }
        Ok(())
    }
}

/// get_scheme splits a raw URL of the form scheme:path.
/// (Scheme must be [a-zA-Z][a-zA-Z0-9+.-]*)
/// If so, return scheme, path; else return "", raw_url.
fn get_scheme(raw_url: &str) -> Result<(&str, &str), String> {
    for (i, c) in raw_url.bytes().enumerate() {
        match c {
            b'a'..=b'z' | b'A'..=b'Z' => {} // do nothing
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                if i == 0 {
                    return Ok(("", raw_url));
                }
            }
            b':' => {
                if i == 0 {
                    return Err("missing protocol scheme".to_string());
                }
                return Ok((&raw_url[..i], &raw_url[i + 1..]));
            }
            _ => {
                // we have encountered an invalid character,
                // so there is no valid scheme
                return Ok(("", raw_url));
            }
        }
    }
    Ok(("", raw_url))
}

impl GoUrl {
    /// parse is url.Parse: it parses a raw url into a GoUrl.
    ///
    /// The url may be relative (a path, without a host) or absolute
    /// (starting with a scheme). Trying to parse a hostname and path
    /// without a scheme is invalid but may not necessarily return an
    /// error, due to parsing ambiguities.
    pub fn parse(raw_url: &str) -> Result<GoUrl, GoUrlError> {
        // Cut off #frag
        let (u, frag) = raw_url.split_once('#').unwrap_or((raw_url, ""));
        let mut url = match parse(u, false) {
            Ok(url) => url,
            Err(err) => return Err(GoUrlError { op: "parse".to_string(), url: u.to_string(), err }),
        };
        if frag.is_empty() {
            return Ok(url);
        }
        if let Err(err) = url.set_fragment(frag) {
            return Err(GoUrlError { op: "parse".to_string(), url: raw_url.to_string(), err });
        }
        Ok(url)
    }

    /// parse_request_uri is url.ParseRequestURI: it parses a raw url into a GoUrl. It assumes
    /// that url was received in an HTTP request, so the url is interpreted only as an absolute
    /// URI or an absolute path. The string url is assumed not to have a #fragment suffix. (Web
    /// browsers strip #fragment before sending the URL to a web server.)
    pub fn parse_request_uri(raw_url: &str) -> Result<GoUrl, GoUrlError> {
        parse(raw_url, true).map_err(|err| GoUrlError {
            op: "parse".to_string(),
            url: raw_url.to_string(),
            err,
        })
    }

    /// set_path sets the path and raw_path fields of the URL based on the provided escaped path
    /// p. It maintains the invariant that raw_path is only specified when it differs from the
    /// default encoding of the path. For example:
    /// - set_path("/foo/bar")   will set path="/foo/bar" and raw_path=""
    /// - set_path("/foo%2fbar") will set path="/foo/bar" and raw_path="/foo%2fbar"
    ///
    /// set_path will return an error only if the provided path contains an invalid escaping.
    pub fn set_path(&mut self, p: &str) -> Result<(), String> {
        let path = unescape(p.as_bytes(), ENCODE_PATH).map_err(|e| e.to_string())?;
        let default = escape(&path, ENCODE_PATH);
        let utf8 = std::str::from_utf8(&path).is_ok();
        self.path = text(path);
        if p == default && utf8 {
            // Default encoding is fine.
            self.raw_path = String::new();
        } else {
            self.raw_path = p.to_string();
        }
        Ok(())
    }

    /// escaped_path returns the escaped form of path.
    /// In general there are multiple possible escaped forms of any path.
    /// escaped_path returns raw_path when it is a valid escaping of path.
    /// Otherwise escaped_path ignores raw_path and computes an escaped
    /// form on its own.
    /// Display and request_uri use escaped_path to construct their results.
    /// In general, code should call escaped_path instead of
    /// reading raw_path directly.
    pub fn escaped_path(&self) -> String {
        if !self.raw_path.is_empty()
            && valid_encoded(self.raw_path.as_bytes(), ENCODE_PATH)
            && let Ok(p) = unescape(self.raw_path.as_bytes(), ENCODE_PATH)
            && text(p) == self.path
        {
            return self.raw_path.clone();
        }
        if self.path == "*" {
            return "*".to_string(); // don't escape (Issue 11202)
        }
        escape(self.path.as_bytes(), ENCODE_PATH)
    }

    /// set_fragment is like set_path but for fragment/raw_fragment.
    pub fn set_fragment(&mut self, f: &str) -> Result<(), String> {
        let frag = unescape(f.as_bytes(), ENCODE_FRAGMENT).map_err(|e| e.to_string())?;
        let default = escape(&frag, ENCODE_FRAGMENT);
        let utf8 = std::str::from_utf8(&frag).is_ok();
        self.fragment = text(frag);
        if f == default && utf8 {
            // Default encoding is fine.
            self.raw_fragment = String::new();
        } else {
            self.raw_fragment = f.to_string();
        }
        Ok(())
    }

    /// escaped_fragment returns the escaped form of fragment.
    /// In general there are multiple possible escaped forms of any fragment.
    /// escaped_fragment returns raw_fragment when it is a valid escaping of fragment.
    /// Otherwise escaped_fragment ignores raw_fragment and computes an escaped
    /// form on its own.
    /// Display uses escaped_fragment to construct its result.
    /// In general, code should call escaped_fragment instead of
    /// reading raw_fragment directly.
    pub fn escaped_fragment(&self) -> String {
        if !self.raw_fragment.is_empty()
            && valid_encoded(self.raw_fragment.as_bytes(), ENCODE_FRAGMENT)
            && let Ok(f) = unescape(self.raw_fragment.as_bytes(), ENCODE_FRAGMENT)
            && text(f) == self.fragment
        {
            return self.raw_fragment.clone();
        }
        escape(self.fragment.as_bytes(), ENCODE_FRAGMENT)
    }

    /// redacted is like Display but replaces any password with "xxxxx".
    /// Only the password in user is redacted.
    pub fn redacted(&self) -> String {
        let mut ru = self.clone();
        if let Some(user) = &self.user
            && user.password_set
        {
            ru.user = Some(GoUserinfo::user_password(&user.username, "xxxxx"));
        }
        ru.to_string()
    }

    /// is_abs reports whether the URL is absolute.
    /// Absolute means that it has a non-empty scheme.
    pub fn is_abs(&self) -> bool {
        !self.scheme.is_empty()
    }

    /// query parses raw_query and returns the corresponding values.
    /// It silently discards malformed value pairs.
    /// To check errors use url_parse_query.
    pub fn query(&self) -> GoUrlValues {
        url_parse_query(&self.raw_query).0
    }

    /// request_uri returns the encoded path?query or opaque?query
    /// string that would be used in an HTTP request for u.
    pub fn request_uri(&self) -> String {
        let mut result = self.opaque.clone();
        if result.is_empty() {
            result = self.escaped_path();
            if result.is_empty() {
                result = "/".to_string();
            }
        } else if result.starts_with("//") {
            result = format!("{}:{}", self.scheme, result);
        }
        if self.force_query || !self.raw_query.is_empty() {
            result.push('?');
            result.push_str(&self.raw_query);
        }
        result
    }

    /// hostname returns host, stripping any valid port number if present.
    ///
    /// If the result is enclosed in square brackets, as literal IPv6 addresses are,
    /// the square brackets are removed from the result.
    pub fn hostname(&self) -> &str {
        split_host_port(&self.host).0
    }

    /// port returns the port part of host, without the leading colon.
    ///
    /// If host doesn't contain a valid numeric port, port returns an empty string.
    pub fn port(&self) -> &str {
        split_host_port(&self.host).1
    }
}

/// parse parses a URL from a string in one of two contexts. If
/// via_request is true, the URL is assumed to have arrived via an HTTP request,
/// in which case only absolute URLs or path-absolute relative URLs are allowed.
/// If via_request is false, all forms of relative URLs are allowed.
fn parse(raw_url: &str, via_request: bool) -> Result<GoUrl, String> {
    if string_contains_ctl_byte(raw_url) {
        return Err("net/url: invalid control character in URL".to_string());
    }

    if raw_url.is_empty() && via_request {
        return Err("empty url".to_string());
    }
    let mut url = GoUrl::default();

    if raw_url == "*" {
        url.path = "*".to_string();
        return Ok(url);
    }

    // Split off possible leading "http:", "mailto:", etc.
    // Cannot contain escaped characters.
    let (scheme, mut rest) = get_scheme(raw_url)?;
    url.scheme = scheme.to_ascii_lowercase();

    if rest.ends_with('?') && rest.matches('?').count() == 1 {
        url.force_query = true;
        rest = &rest[..rest.len() - 1];
    } else if let Some((r, q)) = rest.split_once('?') {
        rest = r;
        url.raw_query = q.to_string();
    }

    if !rest.starts_with('/') {
        if !url.scheme.is_empty() {
            // We consider rootless paths per RFC 3986 as opaque.
            url.opaque = rest.to_string();
            return Ok(url);
        }
        if via_request {
            return Err("invalid URI for request".to_string());
        }

        // Avoid confusion with malformed schemes, like cache_object:foo/bar.
        // See golang.org/issue/16822.
        //
        // RFC 3986, §3.3:
        // In addition, a URI reference (Section 4.1) may be a relative-path reference,
        // in which case the first path segment cannot contain a colon (":") character.
        let segment = rest.split_once('/').map_or(rest, |(segment, _)| segment);
        if segment.contains(':') {
            // First path segment has colon. Not allowed in relative URL.
            return Err("first path segment in URL cannot contain colon".to_string());
        }
    }

    if (!url.scheme.is_empty() || !via_request && !rest.starts_with("///")) && rest.starts_with("//") {
        let mut authority = &rest[2..];
        rest = "";
        if let Some(i) = authority.find('/') {
            (authority, rest) = (&authority[..i], &authority[i..]);
        }
        let (user, host) = parse_authority(&url.scheme, authority)?;
        url.user = user;
        url.host = host;
    } else if !url.scheme.is_empty() && rest.starts_with('/') {
        // omit_host is set to true when raw_url has an empty host (authority).
        // See golang.org/issue/46059.
        url.omit_host = true;
    }

    // Set path and, optionally, raw_path.
    // raw_path is a hint of the encoding of path. We don't want to set it if
    // the default escaping of path is equivalent, to help make sure that people
    // don't rely on it in general.
    url.set_path(rest)?;
    Ok(url)
}

fn parse_authority(scheme: &str, authority: &str) -> Result<(Option<GoUserinfo>, String), String> {
    let at = authority.rfind('@');
    let host = match at {
        None => parse_host(scheme, authority)?,
        Some(i) => parse_host(scheme, &authority[i + 1..])?,
    };
    let Some(i) = at else { return Ok((None, host)) };
    let userinfo = &authority[..i];
    if !valid_userinfo(userinfo) {
        return Err("net/url: invalid userinfo".to_string());
    }
    let unescape_user =
        |s: &str| unescape(s.as_bytes(), ENCODE_USER_PASSWORD).map(text).map_err(|e| e.to_string());
    let user = match userinfo.split_once(':') {
        None => GoUserinfo::user(&unescape_user(userinfo)?),
        Some((username, password)) => {
            let username = unescape_user(username)?;
            let password = unescape_user(password)?;
            GoUserinfo::user_password(&username, &password)
        }
    };
    Ok((Some(user), host))
}

/// parse_host parses host as an authority without user
/// information. That is, as host[:port].
fn parse_host(_scheme: &str, host: &str) -> Result<String, String> {
    let open_bracket_idx = host.rfind('[');
    if open_bracket_idx.is_some_and(|i| i > 0) {
        return Err("invalid IP-literal".to_string());
    } else if open_bracket_idx == Some(0) {
        // Parse an IP-Literal in RFC 3986 and RFC 6874.
        // E.g., "[fe80::1]", "[fe80::1%25en0]", "[fe80::1]:80".
        let Some(close_bracket_idx) = host.rfind(']') else {
            return Err("missing ']' in host".to_string());
        };

        let colon_port = &host[close_bracket_idx + 1..];
        if !valid_optional_port(colon_port) {
            return Err(format!("invalid port {} after host", go_quote(colon_port)));
        }
        let unescaped_colon_port = unescape(colon_port.as_bytes(), ENCODE_HOST).map_err(|e| e.to_string())?;

        let hostname = host.get(1..close_bracket_idx).unwrap_or("");
        // RFC 6874 defines that %25 (%-encoded percent) introduces
        // the zone identifier, and the zone identifier can use basically
        // any %-encoding it likes. That's different from the host, which
        // can only %-encode non-ASCII bytes.
        // We do impose some restrictions on the zone, to avoid stupidity
        // like newlines.
        let unescaped_hostname = match hostname.find("%25") {
            Some(zone_idx) => {
                let mut host_part =
                    unescape(&hostname.as_bytes()[..zone_idx], ENCODE_HOST).map_err(|e| e.to_string())?;
                let zone_part =
                    unescape(&hostname.as_bytes()[zone_idx..], ENCODE_ZONE).map_err(|e| e.to_string())?;
                host_part.extend_from_slice(&zone_part);
                host_part
            }
            None => unescape(hostname.as_bytes(), ENCODE_HOST).map_err(|e| e.to_string())?,
        };

        // Per RFC 3986, only a host identified by a valid
        // IPv6 address can be enclosed by square brackets.
        // This excludes any IPv4, but notably not IPv4-mapped addresses.
        let is4 = parse_addr(&unescaped_hostname).map_err(|e| format!("invalid host: {e}"))?;
        if is4 {
            return Err("invalid IP-literal".to_string());
        }
        let mut out = b"[".to_vec();
        out.extend_from_slice(&unescaped_hostname);
        out.push(b']');
        out.extend_from_slice(&unescaped_colon_port);
        return Ok(text(out));
    } else if host.contains(':') {
        // RFC 3986 does not allow colons to appear in the host subcomponent.
        //
        // However, a number of databases including PostgreSQL and MongoDB
        // permit a comma-separated list of hosts (with optional ports) in the
        // host subcomponent.
        //
        // Since we historically permitted colons to appear in the host,
        // enforce strict colons only for http and https URLs.
        //
        // See https://go.dev/issue/75223 and https://go.dev/issue/78077.
        //
        // A go 1.24 module runs with urlstrictcolons=0, so every scheme takes the last colon.
        let i = host.rfind(':').unwrap_or(0);
        let colon_port = &host[i..];
        if !valid_optional_port(colon_port) {
            return Err(format!("invalid port {} after host", go_quote(colon_port)));
        }
    }

    unescape(host.as_bytes(), ENCODE_HOST).map(text).map_err(|e| e.to_string())
}

/// valid_encoded reports whether s is a valid encoded path or fragment,
/// according to mode.
/// It must not contain any bytes that require escaping during encoding.
fn valid_encoded(s: &[u8], mode: u8) -> bool {
    s.iter().all(|&c| {
        // RFC 3986, Appendix A.
        // pchar = unreserved / pct-encoded / sub-delims / ":" / "@".
        // shouldEscape is not quite compliant with the RFC,
        // so we check the sub-delims ourselves and let
        // shouldEscape handle the others.
        match c {
            b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'=' | b':' | b'@' => true, // ok
            b'[' | b']' => true, // ok - not specified in RFC 3986 but left alone by modern browsers
            b'%' => true,        // ok - percent encoded, will decode
            _ => !should_escape(c, mode),
        }
    })
}

/// valid_optional_port reports whether port is either an empty string
/// or matches /^:\d*$/
fn valid_optional_port(port: &str) -> bool {
    if port.is_empty() {
        return true;
    }
    match port.strip_prefix(':') {
        None => false,
        Some(digits) => digits.bytes().all(|b| b.is_ascii_digit()),
    }
}

/// Display is url.URL.String: it reassembles the URL into a valid URL string.
/// The general form of the result is one of:
///
/// ```text
/// scheme:opaque?query#fragment
/// scheme://userinfo@host/path?query#fragment
/// ```
///
/// If opaque is non-empty, Display uses the first form;
/// otherwise it uses the second form.
/// Any non-ASCII characters in host are escaped.
/// To obtain the path, Display uses escaped_path().
///
/// In the second form, the following rules apply:
///   - if scheme is empty, scheme: is omitted.
///   - if user is None, userinfo@ is omitted.
///   - if host is empty, host/ is omitted.
///   - if scheme and host are empty and user is None,
///     the entire scheme://userinfo@host/ is omitted.
///   - if host is non-empty and path begins with a /,
///     the form host/path does not add its own /.
///   - if raw_query is empty, ?query is omitted.
///   - if fragment is empty, #fragment is omitted.
impl fmt::Display for GoUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut buf = String::with_capacity(
            self.scheme.len()
                + self.opaque.len()
                + self.host.len()
                + self.path.len()
                + self.raw_query.len()
                + self.raw_fragment.len()
                + 16,
        );
        if !self.scheme.is_empty() {
            buf.push_str(&self.scheme);
            buf.push(':');
        }
        if !self.opaque.is_empty() {
            buf.push_str(&self.opaque);
        } else {
            if !self.scheme.is_empty() || !self.host.is_empty() || self.user.is_some() {
                if self.omit_host && self.host.is_empty() && self.user.is_none() {
                    // omit empty host
                } else {
                    if !self.host.is_empty() || !self.path.is_empty() || self.user.is_some() {
                        buf.push_str("//");
                    }
                    if let Some(ui) = &self.user {
                        buf.push_str(&ui.to_string());
                        buf.push('@');
                    }
                    if !self.host.is_empty() {
                        buf.push_str(&escape(self.host.as_bytes(), ENCODE_HOST));
                    }
                }
            }
            let mut path = self.escaped_path();
            if self.omit_host && self.host.is_empty() && self.user.is_none() && path.starts_with("//") {
                // Escape the first / in a path starting with "//" and no authority
                // so that re-parsing the URL doesn't turn the path into an authority
                // (e.g., path="//host/p" producing "http://host/p").
                buf.push_str("%2F");
                path.remove(0);
            }
            if !path.is_empty() && !path.starts_with('/') && !self.host.is_empty() {
                buf.push('/');
            }
            if buf.is_empty() {
                // RFC 3986 §4.2
                // A path segment that contains a colon character (e.g., "this:that")
                // cannot be used as the first segment of a relative-path reference, as
                // it would be mistaken for a scheme name. Such a segment must be
                // preceded by a dot-segment (e.g., "./this:that") to make a relative-
                // path reference.
                let segment = path.split_once('/').map_or(path.as_str(), |(segment, _)| segment);
                if segment.contains(':') {
                    buf.push_str("./");
                }
            }
            buf.push_str(&path);
        }
        if self.force_query || !self.raw_query.is_empty() {
            buf.push('?');
            buf.push_str(&self.raw_query);
        }
        if !self.fragment.is_empty() {
            buf.push('#');
            buf.push_str(&self.escaped_fragment());
        }
        f.write_str(&buf)
    }
}

/// GoUrlValues is url.Values: it maps a string key to a list of values.
/// It is typically used for query parameters and form values.
/// The keys in a GoUrlValues map are case-sensitive.
pub type GoUrlValues = BTreeMap<String, Vec<String>>;

/// DEFAULT_MAX_PARAMS is net/url's defaultMaxParams, the most query parameters url_parse_query
/// decodes (the urlmaxqueryparams default).
const DEFAULT_MAX_PARAMS: usize = 10000;

/// url_parse_query is url.ParseQuery: it parses the URL-encoded query string and returns
/// a map listing the values specified for each key.
/// It always returns a map containing all the
/// valid query parameters found; the error describes the first decoding error
/// encountered, if any.
///
/// Query is expected to be a list of key=value settings separated by ampersands.
/// A setting without an equals sign is interpreted as a key set to an empty
/// value.
/// Settings containing a non-URL-encoded semicolon are considered invalid.
///
/// Keys and values decode as Go strings: bytes that are not UTF-8 read as U+FFFD.
pub fn url_parse_query(query: &str) -> (GoUrlValues, Option<String>) {
    let mut m = GoUrlValues::new();
    let err = parse_query(&mut m, query);
    (m, err)
}

fn parse_query(m: &mut GoUrlValues, mut query: &str) -> Option<String> {
    if query.matches('&').count() + 1 > DEFAULT_MAX_PARAMS {
        return Some("number of URL query parameters exceeded limit".to_string());
    }
    let mut err: Option<String> = None;
    while !query.is_empty() {
        let key;
        (key, query) = query.split_once('&').unwrap_or((query, ""));
        if key.contains(';') {
            err = Some("invalid semicolon separator in query".to_string());
            continue;
        }
        if key.is_empty() {
            continue;
        }
        let (key, value) = key.split_once('=').unwrap_or((key, ""));
        let key = match unescape(key.as_bytes(), ENCODE_QUERY_COMPONENT) {
            Ok(key) => text(key),
            Err(err1) => {
                err.get_or_insert(err1.to_string());
                continue;
            }
        };
        let value = match unescape(value.as_bytes(), ENCODE_QUERY_COMPONENT) {
            Ok(value) => text(value),
            Err(err1) => {
                err.get_or_insert(err1.to_string());
                continue;
            }
        };
        m.entry(key).or_default().push(value);
    }
    err
}

/// url_values_encode is url.Values.Encode: it encodes the values into “URL encoded” form
/// ("bar=baz&foo=quux") sorted by key.
pub fn url_values_encode(v: &GoUrlValues) -> String {
    let mut buf = String::new();
    for (k, vs) in v {
        let key_escaped = query_escape(k);
        for v in vs {
            if !buf.is_empty() {
                buf.push('&');
            }
            buf.push_str(&key_escaped);
            buf.push('=');
            buf.push_str(&query_escape(v));
        }
    }
    buf
}

/// split_host_port separates host and port. If the port is not valid, it returns
/// the entire input as host, and it doesn't check the validity of the host.
/// Unlike net.SplitHostPort, but per RFC 3986, it requires ports to be numeric.
fn split_host_port(host_port: &str) -> (&str, &str) {
    let mut host = host_port;
    let mut port = "";

    if let Some(colon) = host.rfind(':')
        && valid_optional_port(&host[colon..])
    {
        (host, port) = (&host[..colon], &host[colon + 1..]);
    }

    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        host = inner;
    }

    (host, port)
}

/// valid_userinfo reports whether s is a valid userinfo string per RFC 3986
/// Section 3.2.1:
///
/// ```text
///     userinfo    = *( unreserved / pct-encoded / sub-delims / ":" )
///     unreserved  = ALPHA / DIGIT / "-" / "." / "_" / "~"
///     sub-delims  = "!" / "$" / "&" / "'" / "(" / ")"
///                   / "*" / "+" / "," / ";" / "="
/// ```
///
/// It doesn't validate pct-encoded. The caller does that via func unescape.
fn valid_userinfo(s: &str) -> bool {
    s.chars().all(|r| {
        r.is_ascii_alphanumeric()
            || matches!(
                r,
                '-' | '.' | '_' | ':' | '~' | '!' | '$' | '&' | '\'' | '(' | ')' | '*' | '+' | ',' | ';' | '=' | '%'
            )
            // `RFC 3986 section 3.2.1` does not allow '@' in userinfo.
            // It is a delimiter between userinfo and host.
            // However, URLs are diverse, and in some cases,
            // the userinfo may contain an '@' character,
            // for example, in "http://username:p@ssword@google.com",
            // the string "username:p@ssword" should be treated as valid userinfo.
            // Ref:
            //   https://go.dev/issue/3439
            //   https://go.dev/issue/22655
            || r == '@'
    })
}

/// string_contains_ctl_byte reports whether s contains any ASCII control character.
fn string_contains_ctl_byte(s: &str) -> bool {
    s.bytes().any(|b| b < b' ' || b == 0x7f)
}

/// parse_addr_error is netip's parseAddrError text: in is the string given to ParseAddr, msg an
/// explanation of the parse failure, at (optionally) the unparsed portion of in at which the
/// error occurred.
fn parse_addr_error(input: &[u8], msg: &str, at: &[u8]) -> String {
    if !at.is_empty() {
        return format!("ParseAddr({}): {msg} (at {})", go_quote_bytes(input), go_quote_bytes(at));
    }
    format!("ParseAddr({}): {msg}", go_quote_bytes(input))
}

/// parse_addr is netip.ParseAddr, for whether s is an IP address: Ok(true) for IPv4, Ok(false)
/// for IPv6, else Go's error text. The string s can be in dotted decimal ("192.0.2.1"), IPv6
/// ("2001:db8::68"), or IPv6 with a scoped addressing zone ("fe80::1cc0:3e8c:119f:c2e1%ens18").
fn parse_addr(s: &[u8]) -> Result<bool, String> {
    for &c in s {
        match c {
            b'.' => return parse_ipv4_fields(s, 0, s.len()).map(|()| true),
            b':' => return parse_ipv6(s).map(|()| false),
            b'%' => {
                // Assume that this was trying to be an IPv6 address with
                // a zone specifier, but the address is missing.
                return Err(parse_addr_error(s, "missing IPv6 address", b""));
            }
            _ => {}
        }
    }
    Err(parse_addr_error(s, "unable to parse IP", b""))
}

fn parse_ipv4_fields(input: &[u8], off: usize, end: usize) -> Result<(), String> {
    let mut val = 0;
    let mut pos = 0;
    let mut dig_len = 0; // number of digits in current octet
    let s = input.get(off..end).unwrap_or(&[]);
    for (i, &c) in s.iter().enumerate() {
        if c.is_ascii_digit() {
            if dig_len == 1 && val == 0 {
                return Err(parse_addr_error(input, "IPv4 field has octet with leading zero", b""));
            }
            val = val * 10 + i32::from(c - b'0');
            dig_len += 1;
            if val > 255 {
                return Err(parse_addr_error(input, "IPv4 field has value >255", b""));
            }
        } else if c == b'.' {
            // .1.2.3
            // 1.2.3.
            // 1..2.3
            if i == 0 || i == s.len() - 1 || s[i - 1] == b'.' {
                return Err(parse_addr_error(input, "IPv4 field must have at least one digit", &s[i..]));
            }
            // 1.2.3.4.5
            if pos == 3 {
                return Err(parse_addr_error(input, "IPv4 address too long", b""));
            }
            pos += 1;
            val = 0;
            dig_len = 0;
        } else {
            return Err(parse_addr_error(input, "unexpected character", &s[i..]));
        }
    }
    if pos < 3 {
        return Err(parse_addr_error(input, "IPv4 address too short", b""));
    }
    Ok(())
}

/// parse_ipv6 parses in as an IPv6 address (in form "2001:db8::68").
fn parse_ipv6(input: &[u8]) -> Result<(), String> {
    let mut s = input;

    // Split off the zone right from the start. Yes it's a second scan
    // of the string, but trying to handle it inline makes a bunch of
    // other inner loop conditionals more expensive, and it ends up
    // being slower.
    let mut zone: &[u8] = b"";
    if let Some(i) = s.iter().position(|&c| c == b'%') {
        (s, zone) = (&s[..i], &s[i + 1..]);
        if zone.is_empty() {
            // Not allowed to have an empty zone if explicitly specified.
            return Err(parse_addr_error(input, "zone must be a non-empty string", b""));
        }
    }

    let mut ellipsis: i32 = -1; // position of ellipsis in ip

    // Might have leading ellipsis
    if s.len() >= 2 && s[0] == b':' && s[1] == b':' {
        ellipsis = 0;
        s = &s[2..];
        // Might be only ellipsis
        if s.is_empty() {
            return Ok(());
        }
    }

    // Loop, parsing hex numbers followed by colon.
    let mut i: i32 = 0;
    while i < 16 {
        // Hex number. Similar to parseIPv4, inlining the hex number
        // parsing yields a significant performance increase.
        let mut off = 0;
        let mut acc: u32 = 0;
        while off < s.len() {
            let c = s[off];
            match c {
                b'0'..=b'9' => acc = (acc << 4) + u32::from(c - b'0'),
                b'a'..=b'f' => acc = (acc << 4) + u32::from(c - b'a' + 10),
                b'A'..=b'F' => acc = (acc << 4) + u32::from(c - b'A' + 10),
                _ => break,
            }
            if off > 3 {
                //more than 4 digits in group, fail.
                return Err(parse_addr_error(input, "each group must have 4 or less digits", s));
            }
            if acc > u32::from(u16::MAX) {
                // Overflow, fail.
                return Err(parse_addr_error(input, "IPv6 field has value >=2^16", s));
            }
            off += 1;
        }
        if off == 0 {
            // No digits found, fail.
            return Err(parse_addr_error(
                input,
                "each colon-separated field must have at least one digit",
                s,
            ));
        }

        // If followed by dot, might be in trailing IPv4.
        if s.get(off) == Some(&b'.') {
            if ellipsis < 0 && i != 12 {
                // Not the right place.
                return Err(parse_addr_error(
                    input,
                    "embedded IPv4 address must replace the final 2 fields of the address",
                    s,
                ));
            }
            if i + 4 > 16 {
                // Not enough room.
                return Err(parse_addr_error(
                    input,
                    "too many hex fields to fit an embedded IPv4 at the end of the address",
                    s,
                ));
            }

            let mut end = input.len();
            if !zone.is_empty() {
                end -= zone.len() + 1;
            }
            parse_ipv4_fields(input, end - s.len(), end)?;
            s = b"";
            i += 4;
            break;
        }

        // Save this 16-bit chunk.
        i += 2;

        // Stop at end of string.
        s = &s[off..];
        if s.is_empty() {
            break;
        }

        // Otherwise must be followed by colon and more.
        if s[0] != b':' {
            return Err(parse_addr_error(input, "unexpected character, want colon", s));
        } else if s.len() == 1 {
            return Err(parse_addr_error(input, "colon must be followed by more characters", s));
        }
        s = &s[1..];

        // Look for ellipsis.
        if s[0] == b':' {
            if ellipsis >= 0 {
                // already have one
                return Err(parse_addr_error(input, "multiple :: in address", s));
            }
            ellipsis = i;
            s = &s[1..];
            if s.is_empty() {
                // can be at end
                break;
            }
        }
    }

    // Must have used entire string.
    if !s.is_empty() {
        return Err(parse_addr_error(input, "trailing garbage after address", s));
    }

    // If didn't parse enough, expand ellipsis.
    if i < 16 {
        if ellipsis < 0 {
            return Err(parse_addr_error(input, "address string too short", b""));
        }
    } else if ellipsis >= 0 {
        // Ellipsis must represent at least one 0 group.
        return Err(parse_addr_error(input, "the :: must expand to at least one field of zeros", b""));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Go's output (Go 1.27, a go 1.24 module) for url.Parse and the URL's methods, and for the
    /// escaping functions and url.ParseQuery. Go's JSON writes bytes that are not UTF-8 as U+FFFD.
    const GO_CASES: &str = r##"{"urls": [
{"in": "http://example.com/path?q=1#frag", "scheme": "http", "opaque": "", "user": null, "host": "example.com", "path": "/path", "raw_path": "", "force_query": false, "raw_query": "q=1", "fragment": "frag", "raw_fragment": "", "omit_host": false, "hostname": "example.com", "port": "", "escaped_path": "/path", "escaped_fragment": "frag", "string": "http://example.com/path?q=1#frag", "request_uri": "/path?q=1", "query": "q=1", "redacted": "http://example.com/path?q=1#frag"},
{"in": "https://user:pa%20ss@Example.COM:8443/a%2Fb/c?x=1&y=2&x=3#f%20g", "scheme": "https", "opaque": "", "user": {"username": "user", "password": "pa ss", "set": true}, "host": "Example.COM:8443", "path": "/a/b/c", "raw_path": "/a%2Fb/c", "force_query": false, "raw_query": "x=1&y=2&x=3", "fragment": "f g", "raw_fragment": "", "omit_host": false, "hostname": "Example.COM", "port": "8443", "escaped_path": "/a%2Fb/c", "escaped_fragment": "f%20g", "string": "https://user:pa%20ss@Example.COM:8443/a%2Fb/c?x=1&y=2&x=3#f%20g", "request_uri": "/a%2Fb/c?x=1&y=2&x=3", "query": "x=1&x=3&y=2", "redacted": "https://user:xxxxx@Example.COM:8443/a%2Fb/c?x=1&y=2&x=3#f%20g"},
{"in": "HTTPS://example.com", "scheme": "https", "opaque": "", "user": null, "host": "example.com", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "example.com", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "https://example.com", "request_uri": "/", "query": "", "redacted": "https://example.com"},
{"in": "http://[fe80::1%25en0]:8080/x", "scheme": "http", "opaque": "", "user": null, "host": "[fe80::1%en0]:8080", "path": "/x", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "fe80::1%en0", "port": "8080", "escaped_path": "/x", "escaped_fragment": "", "string": "http://[fe80::1%25en0]:8080/x", "request_uri": "/x", "query": "", "redacted": "http://[fe80::1%25en0]:8080/x"},
{"in": "http://[fe80::1]/", "scheme": "http", "opaque": "", "user": null, "host": "[fe80::1]", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "fe80::1", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://[fe80::1]/", "request_uri": "/", "query": "", "redacted": "http://[fe80::1]/"},
{"in": "http://[::1]:443", "scheme": "http", "opaque": "", "user": null, "host": "[::1]:443", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "::1", "port": "443", "escaped_path": "", "escaped_fragment": "", "string": "http://[::1]:443", "request_uri": "/", "query": "", "redacted": "http://[::1]:443"},
{"in": "http://[::ffff:1.2.3.4]/", "scheme": "http", "opaque": "", "user": null, "host": "[::ffff:1.2.3.4]", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "::ffff:1.2.3.4", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://[::ffff:1.2.3.4]/", "request_uri": "/", "query": "", "redacted": "http://[::ffff:1.2.3.4]/"},
{"in": "http://[1.2.3.4]/", "err": "parse \"http://[1.2.3.4]/\": invalid IP-literal", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[fe80::1", "err": "parse \"http://[fe80::1\": missing ']' in host", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://a[b]/", "err": "parse \"http://a[b]/\": invalid IP-literal", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1]x/", "err": "parse \"http://[::1]x/\": invalid port \"x\" after host", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1]:8x/", "err": "parse \"http://[::1]:8x/\": invalid port \":8x\" after host", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[1::2::3]/", "err": "parse \"http://[1::2::3]/\": invalid host: ParseAddr(\"1::2::3\"): multiple :: in address (at \":3\")", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[1:2:3:4:5:6:7:8:9]/", "err": "parse \"http://[1:2:3:4:5:6:7:8:9]/\": invalid host: ParseAddr(\"1:2:3:4:5:6:7:8:9\"): trailing garbage after address (at \"9\")", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[12345::1]/", "err": "parse \"http://[12345::1]/\": invalid host: ParseAddr(\"12345::1\"): each group must have 4 or less digits (at \"12345::1\")", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1%25]/", "err": "parse \"http://[::1%25]/\": invalid host: ParseAddr(\"::1%\"): zone must be a non-empty string", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[%25en0]/", "err": "parse \"http://[%25en0]/\": invalid host: ParseAddr(\"%en0\"): missing IPv6 address", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[]/", "err": "parse \"http://[]/\": invalid host: ParseAddr(\"\"): unable to parse IP", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[g::1]/", "err": "parse \"http://[g::1]/\": invalid host: ParseAddr(\"g::1\"): each colon-separated field must have at least one digit (at \"g::1\")", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[1:2:3:4:5:6:1.2.3.4]/", "scheme": "http", "opaque": "", "user": null, "host": "[1:2:3:4:5:6:1.2.3.4]", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "1:2:3:4:5:6:1.2.3.4", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://[1:2:3:4:5:6:1.2.3.4]/", "request_uri": "/", "query": "", "redacted": "http://[1:2:3:4:5:6:1.2.3.4]/"},
{"in": "http://[1:2:3:4:5:6:7:1.2.3.4]/", "err": "parse \"http://[1:2:3:4:5:6:7:1.2.3.4]/\": invalid host: ParseAddr(\"1:2:3:4:5:6:7:1.2.3.4\"): embedded IPv4 address must replace the final 2 fields of the address (at \"1.2.3.4\")", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1.2.3.04]/", "err": "parse \"http://[::1.2.3.04]/\": invalid host: ParseAddr(\"::1.2.3.04\"): IPv4 field has octet with leading zero", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1.2.3]/", "err": "parse \"http://[::1.2.3]/\": invalid host: ParseAddr(\"::1.2.3\"): IPv4 address too short", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1.2.3.4.5]/", "err": "parse \"http://[::1.2.3.4.5]/\": invalid host: ParseAddr(\"::1.2.3.4.5\"): IPv4 address too long", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1.2..4]/", "err": "parse \"http://[::1.2..4]/\": invalid host: ParseAddr(\"::1.2..4\"): IPv4 field must have at least one digit (at \".4\")", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::256.2.3.4]/", "err": "parse \"http://[::256.2.3.4]/\": invalid host: ParseAddr(\"::256.2.3.4\"): IPv4 field has value >255", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[1:2:3:4:5:6:7:8::]/", "err": "parse \"http://[1:2:3:4:5:6:7:8::]/\": invalid host: ParseAddr(\"1:2:3:4:5:6:7:8::\"): the :: must expand to at least one field of zeros", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[1:]/", "err": "parse \"http://[1:]/\": invalid host: ParseAddr(\"1:\"): colon must be followed by more characters (at \":\")", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[:1]/", "err": "parse \"http://[:1]/\": invalid host: ParseAddr(\":1\"): each colon-separated field must have at least one digit (at \":1\")", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[1:2:3:4:5:6:7]/", "err": "parse \"http://[1:2:3:4:5:6:7]/\": invalid host: ParseAddr(\"1:2:3:4:5:6:7\"): address string too short", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1x]/", "err": "parse \"http://[::1x]/\": invalid host: ParseAddr(\"::1x\"): unexpected character, want colon (at \"x\")", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1%25e%41]/", "scheme": "http", "opaque": "", "user": null, "host": "[::1%eA]", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "::1%eA", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://[::1%25eA]/", "request_uri": "/", "query": "", "redacted": "http://[::1%25eA]/"},
{"in": "http://[::1%25e%0a]/", "err": "parse \"http://[::1%25e%0a]/\": invalid URL escape \"%0a\"", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://[::1%25e%20n]/", "scheme": "http", "opaque": "", "user": null, "host": "[::1%e n]", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "::1%e n", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://[::1%25e%20n]/", "request_uri": "/", "query": "", "redacted": "http://[::1%25e%20n]/"},
{"in": "http://host:port/", "err": "parse \"http://host:port/\": invalid port \":port\" after host", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://host:8080:9090/", "scheme": "http", "opaque": "", "user": null, "host": "host:8080:9090", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host:8080", "port": "9090", "escaped_path": "/", "escaped_fragment": "", "string": "http://host:8080:9090/", "request_uri": "/", "query": "", "redacted": "http://host:8080:9090/"},
{"in": "postgres://h1:5432,h2:5433/db", "scheme": "postgres", "opaque": "", "user": null, "host": "h1:5432,h2:5433", "path": "/db", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "h1:5432,h2", "port": "5433", "escaped_path": "/db", "escaped_fragment": "", "string": "postgres://h1:5432,h2:5433/db", "request_uri": "/db", "query": "", "redacted": "postgres://h1:5432,h2:5433/db"},
{"in": "mongodb://a:1,b:2/", "scheme": "mongodb", "opaque": "", "user": null, "host": "a:1,b:2", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "a:1,b", "port": "2", "escaped_path": "/", "escaped_fragment": "", "string": "mongodb://a:1,b:2/", "request_uri": "/", "query": "", "redacted": "mongodb://a:1,b:2/"},
{"in": "http://host:/", "scheme": "http", "opaque": "", "user": null, "host": "host:", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://host:/", "request_uri": "/", "query": "", "redacted": "http://host:/"},
{"in": "http://ho st/", "err": "parse \"http://ho st/\": invalid character \" \" in host name", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://ho%20st/", "err": "parse \"http://ho%20st/\": invalid URL escape \"%20\"", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://ho%c3%a9st/", "scheme": "http", "opaque": "", "user": null, "host": "hoést", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "hoést", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://ho%C3%A9st/", "request_uri": "/", "query": "", "redacted": "http://ho%C3%A9st/"},
{"in": "http://ho%zzst/", "err": "parse \"http://ho%zzst/\": invalid URL escape \"%zz\"", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://host/%zz", "err": "parse \"http://host/%zz\": invalid URL escape \"%zz\"", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://host/%", "err": "parse \"http://host/%\": invalid URL escape \"%\"", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://host/a%2", "err": "parse \"http://host/a%2\": invalid URL escape \"%2\"", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://host/#%zz", "err": "parse \"http://host/#%zz\": invalid URL escape \"%zz\"", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://h\u0001ost/", "err": "parse \"http://h\\x01ost/\": net/url: invalid control character in URL", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://host/", "err": "parse \"http://host/\\x7f\": net/url: invalid control character in URL", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "/", "query": "", "redacted": ""},
{"in": "*", "scheme": "", "opaque": "", "user": null, "host": "", "path": "*", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "*", "escaped_fragment": "", "string": "*", "request_uri": "*", "query": "", "redacted": "*"},
{"in": ":foo", "err": "parse \":foo\": missing protocol scheme", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "1http://x", "err": "parse \"1http://x\": first path segment in URL cannot contain colon", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "foo:bar", "scheme": "foo", "opaque": "bar", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "foo:bar", "request_uri": "bar", "query": "", "redacted": "foo:bar"},
{"in": "mailto:someone@example.com?subject=hi", "scheme": "mailto", "opaque": "someone@example.com", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "subject=hi", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "mailto:someone@example.com?subject=hi", "request_uri": "someone@example.com?subject=hi", "query": "subject=hi", "redacted": "mailto:someone@example.com?subject=hi"},
{"in": "localhost:8080", "scheme": "localhost", "opaque": "8080", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "localhost:8080", "request_uri": "8080", "query": "", "redacted": "localhost:8080"},
{"in": "localhost:8080/path", "scheme": "localhost", "opaque": "8080/path", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "localhost:8080/path", "request_uri": "8080/path", "query": "", "redacted": "localhost:8080/path"},
{"in": "/relative/path?x#y", "scheme": "", "opaque": "", "user": null, "host": "", "path": "/relative/path", "raw_path": "", "force_query": false, "raw_query": "x", "fragment": "y", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "/relative/path", "escaped_fragment": "y", "string": "/relative/path?x#y", "request_uri": "/relative/path?x", "query": "x=", "redacted": "/relative/path?x#y"},
{"in": "relative/path", "scheme": "", "opaque": "", "user": null, "host": "", "path": "relative/path", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "relative/path", "escaped_fragment": "", "string": "relative/path", "request_uri": "relative/path", "query": "", "redacted": "relative/path"},
{"in": "a:b/c", "scheme": "a", "opaque": "b/c", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "a:b/c", "request_uri": "b/c", "query": "", "redacted": "a:b/c"},
{"in": "./a:b", "scheme": "", "opaque": "", "user": null, "host": "", "path": "./a:b", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "./a:b", "escaped_fragment": "", "string": "./a:b", "request_uri": "./a:b", "query": "", "redacted": "./a:b"},
{"in": "//host/path", "scheme": "", "opaque": "", "user": null, "host": "host", "path": "/path", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/path", "escaped_fragment": "", "string": "//host/path", "request_uri": "/path", "query": "", "redacted": "//host/path"},
{"in": "///triple", "scheme": "", "opaque": "", "user": null, "host": "", "path": "///triple", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "///triple", "escaped_fragment": "", "string": "///triple", "request_uri": "///triple", "query": "", "redacted": "///triple"},
{"in": "http:///path", "scheme": "http", "opaque": "", "user": null, "host": "", "path": "/path", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "/path", "escaped_fragment": "", "string": "http:///path", "request_uri": "/path", "query": "", "redacted": "http:///path"},
{"in": "http:/path", "scheme": "http", "opaque": "", "user": null, "host": "", "path": "/path", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": true, "hostname": "", "port": "", "escaped_path": "/path", "escaped_fragment": "", "string": "http:/path", "request_uri": "/path", "query": "", "redacted": "http:/path"},
{"in": "http:", "scheme": "http", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "http:", "request_uri": "/", "query": "", "redacted": "http:"},
{"in": "http://", "scheme": "http", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "http:", "request_uri": "/", "query": "", "redacted": "http:"},
{"in": "http://@host/", "scheme": "http", "opaque": "", "user": {"username": "", "password": "", "set": false}, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://@host/", "request_uri": "/", "query": "", "redacted": "http://@host/"},
{"in": "http://user@/", "scheme": "http", "opaque": "", "user": {"username": "user", "password": "", "set": false}, "host": "", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://user@/", "request_uri": "/", "query": "", "redacted": "http://user@/"},
{"in": "http://us%zzer@host/", "err": "parse \"http://us%zzer@host/\": invalid URL escape \"%zz\"", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://us er@host/", "err": "parse \"http://us er@host/\": net/url: invalid userinfo", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://user:p@ss@host/", "scheme": "http", "opaque": "", "user": {"username": "user", "password": "p@ss", "set": true}, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://user:p%40ss@host/", "request_uri": "/", "query": "", "redacted": "http://user:xxxxx@host/"},
{"in": "http://user:@host/", "scheme": "http", "opaque": "", "user": {"username": "user", "password": "", "set": true}, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://user:@host/", "request_uri": "/", "query": "", "redacted": "http://user:xxxxx@host/"},
{"in": "http://:pw@host/", "scheme": "http", "opaque": "", "user": {"username": "", "password": "pw", "set": true}, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://:pw@host/", "request_uri": "/", "query": "", "redacted": "http://:xxxxx@host/"},
{"in": "http://us%40er:p%3Aw@host/", "scheme": "http", "opaque": "", "user": {"username": "us@er", "password": "p:w", "set": true}, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://us%40er:p%3Aw@host/", "request_uri": "/", "query": "", "redacted": "http://us%40er:xxxxx@host/"},
{"in": "http://host?", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "", "raw_path": "", "force_query": true, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "http://host?", "request_uri": "/?", "query": "", "redacted": "http://host?"},
{"in": "http://host/?", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": true, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://host/?", "request_uri": "/?", "query": "", "redacted": "http://host/?"},
{"in": "http://host/?a?b", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "a?b", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://host/?a?b", "request_uri": "/?a?b", "query": "a%3Fb=", "redacted": "http://host/?a?b"},
{"in": "http://host/a?b?", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/a", "raw_path": "", "force_query": false, "raw_query": "b?", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/a", "escaped_fragment": "", "string": "http://host/a?b?", "request_uri": "/a?b?", "query": "b%3F=", "redacted": "http://host/a?b?"},
{"in": "http://host/?a=1;b=2", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "a=1;b=2", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://host/?a=1;b=2", "request_uri": "/?a=1;b=2", "query": "", "redacted": "http://host/?a=1;b=2"},
{"in": "http://host/?a=%zz&b=2&c", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "a=%zz&b=2&c", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://host/?a=%zz&b=2&c", "request_uri": "/?a=%zz&b=2&c", "query": "b=2&c=", "redacted": "http://host/?a=%zz&b=2&c"},
{"in": "http://host/?=v&k=&&k2", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "=v&k=&&k2", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://host/?=v&k=&&k2", "request_uri": "/?=v&k=&&k2", "query": "=v&k=&k2=", "redacted": "http://host/?=v&k=&&k2"},
{"in": "http://host/?a+b=c+d&%41=%42", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "a+b=c+d&%41=%42", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://host/?a+b=c+d&%41=%42", "request_uri": "/?a+b=c+d&%41=%42", "query": "A=B&a+b=c+d", "redacted": "http://host/?a+b=c+d&%41=%42"},
{"in": "http://host/path with space", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/path with space", "raw_path": "/path with space", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/path%20with%20space", "escaped_fragment": "", "string": "http://host/path%20with%20space", "request_uri": "/path%20with%20space", "query": "", "redacted": "http://host/path%20with%20space"},
{"in": "http://host/café", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/café", "raw_path": "/café", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/caf%C3%A9", "escaped_fragment": "", "string": "http://host/caf%C3%A9", "request_uri": "/caf%C3%A9", "query": "", "redacted": "http://host/caf%C3%A9"},
{"in": "http://host/caf%C3%A9", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/café", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/caf%C3%A9", "escaped_fragment": "", "string": "http://host/caf%C3%A9", "request_uri": "/caf%C3%A9", "query": "", "redacted": "http://host/caf%C3%A9"},
{"in": "http://host/caf%c3%a9", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/café", "raw_path": "/caf%c3%a9", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/caf%c3%a9", "escaped_fragment": "", "string": "http://host/caf%c3%a9", "request_uri": "/caf%c3%a9", "query": "", "redacted": "http://host/caf%c3%a9"},
{"in": "http://host/%ff", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/�", "raw_path": "/%ff", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/%ff", "escaped_fragment": "", "string": "http://host/%ff", "request_uri": "/%ff", "query": "", "redacted": "http://host/%ff"},
{"in": "http://host/%FF", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/�", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/%FF", "escaped_fragment": "", "string": "http://host/%FF", "request_uri": "/%FF", "query": "", "redacted": "http://host/%FF"},
{"in": "http://host/a%2fb", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/a/b", "raw_path": "/a%2fb", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/a%2fb", "escaped_fragment": "", "string": "http://host/a%2fb", "request_uri": "/a%2fb", "query": "", "redacted": "http://host/a%2fb"},
{"in": "http://host/a;b,c", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/a;b,c", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/a;b,c", "escaped_fragment": "", "string": "http://host/a;b,c", "request_uri": "/a;b,c", "query": "", "redacted": "http://host/a;b,c"},
{"in": "http://host/[x]", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/[x]", "raw_path": "/[x]", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/[x]", "escaped_fragment": "", "string": "http://host/[x]", "request_uri": "/[x]", "query": "", "redacted": "http://host/[x]"},
{"in": "http://host/a'b", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/a'b", "raw_path": "/a'b", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/a'b", "escaped_fragment": "", "string": "http://host/a'b", "request_uri": "/a'b", "query": "", "redacted": "http://host/a'b"},
{"in": "http://host/#a b", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "a b", "raw_fragment": "a b", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "a%20b", "string": "http://host/#a%20b", "request_uri": "/", "query": "", "redacted": "http://host/#a%20b"},
{"in": "http://host/#a'b!()*", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "a'b!()*", "raw_fragment": "a'b!()*", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "a'b!()*", "string": "http://host/#a'b!()*", "request_uri": "/", "query": "", "redacted": "http://host/#a'b!()*"},
{"in": "http://host/#%41", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "A", "raw_fragment": "%41", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "%41", "string": "http://host/#%41", "request_uri": "/", "query": "", "redacted": "http://host/#%41"},
{"in": "http://host/#%ff", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "�", "raw_fragment": "%ff", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "%ff", "string": "http://host/#%ff", "request_uri": "/", "query": "", "redacted": "http://host/#%ff"},
{"in": "http://host/#", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://host/", "request_uri": "/", "query": "", "redacted": "http://host/"},
{"in": "http://host//double", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "//double", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "//double", "escaped_fragment": "", "string": "http://host//double", "request_uri": "//double", "query": "", "redacted": "http://host//double"},
{"in": "file:///etc/hosts", "scheme": "file", "opaque": "", "user": null, "host": "", "path": "/etc/hosts", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "/etc/hosts", "escaped_fragment": "", "string": "file:///etc/hosts", "request_uri": "/etc/hosts", "query": "", "redacted": "file:///etc/hosts"},
{"in": "file://localhost/etc", "scheme": "file", "opaque": "", "user": null, "host": "localhost", "path": "/etc", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "localhost", "port": "", "escaped_path": "/etc", "escaped_fragment": "", "string": "file://localhost/etc", "request_uri": "/etc", "query": "", "redacted": "file://localhost/etc"},
{"in": "http:%2F%2Fhost", "scheme": "http", "opaque": "%2F%2Fhost", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "http:%2F%2Fhost", "request_uri": "%2F%2Fhost", "query": "", "redacted": "http:%2F%2Fhost"},
{"in": "HtTp://X.y", "scheme": "http", "opaque": "", "user": null, "host": "X.y", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "X.y", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "http://X.y", "request_uri": "/", "query": "", "redacted": "http://X.y"},
{"in": "http://éxample.com/", "scheme": "http", "opaque": "", "user": null, "host": "éxample.com", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "éxample.com", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://%C3%A9xample.com/", "request_uri": "/", "query": "", "redacted": "http://%C3%A9xample.com/"},
{"in": "http://host:8080", "scheme": "http", "opaque": "", "user": null, "host": "host:8080", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "8080", "escaped_path": "", "escaped_fragment": "", "string": "http://host:8080", "request_uri": "/", "query": "", "redacted": "http://host:8080"},
{"in": "http://host:65536/", "scheme": "http", "opaque": "", "user": null, "host": "host:65536", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "65536", "escaped_path": "/", "escaped_fragment": "", "string": "http://host:65536/", "request_uri": "/", "query": "", "redacted": "http://host:65536/"},
{"in": "http://[::1]:/", "scheme": "http", "opaque": "", "user": null, "host": "[::1]:", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "::1", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://[::1]:/", "request_uri": "/", "query": "", "redacted": "http://[::1]:/"},
{"in": "git+ssh://git@github.com:org/repo.git", "err": "parse \"git+ssh://git@github.com:org/repo.git\": invalid port \":org\" after host", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://a<b>/", "scheme": "http", "opaque": "", "user": null, "host": "a<b>", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "a<b>", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://a<b>/", "request_uri": "/", "query": "", "redacted": "http://a<b>/"},
{"in": "http://a\"b/", "scheme": "http", "opaque": "", "user": null, "host": "a\"b", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "a\"b", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://a\"b/", "request_uri": "/", "query": "", "redacted": "http://a\"b/"},
{"in": "http://%41/", "err": "parse \"http://%41/\": invalid URL escape \"%41\"", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "", "request_uri": "", "query": "", "redacted": ""},
{"in": "http://%c3/", "scheme": "http", "opaque": "", "user": null, "host": "�", "path": "/", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "�", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://%C3/", "request_uri": "/", "query": "", "redacted": "http://%C3/"},
{"in": "scheme://host/p#f#g", "scheme": "scheme", "opaque": "", "user": null, "host": "host", "path": "/p", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "f#g", "raw_fragment": "f#g", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/p", "escaped_fragment": "f%23g", "string": "scheme://host/p#f%23g", "request_uri": "/p", "query": "", "redacted": "scheme://host/p#f%23g"},
{"in": "#only", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "only", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "only", "string": "#only", "request_uri": "/", "query": "", "redacted": "#only"},
{"in": "?only", "scheme": "", "opaque": "", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "only", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "?only", "request_uri": "/?only", "query": "only=", "redacted": "?only"},
{"in": "http://host/%2e%2e/", "scheme": "http", "opaque": "", "user": null, "host": "host", "path": "/../", "raw_path": "/%2e%2e/", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "/%2e%2e/", "escaped_fragment": "", "string": "http://host/%2e%2e/", "request_uri": "/%2e%2e/", "query": "", "redacted": "http://host/%2e%2e/"},
{"in": "http://x:y@host?", "scheme": "http", "opaque": "", "user": {"username": "x", "password": "y", "set": true}, "host": "host", "path": "", "raw_path": "", "force_query": true, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "host", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "http://x:y@host?", "request_uri": "/?", "query": "", "redacted": "http://x:xxxxx@host?"},
{"in": "opaque:%zz", "scheme": "opaque", "opaque": "%zz", "user": null, "host": "", "path": "", "raw_path": "", "force_query": false, "raw_query": "", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "", "port": "", "escaped_path": "", "escaped_fragment": "", "string": "opaque:%zz", "request_uri": "%zz", "query": "", "redacted": "opaque:%zz"},
{"in": "http://h/?q=caf%E9", "scheme": "http", "opaque": "", "user": null, "host": "h", "path": "/", "raw_path": "", "force_query": false, "raw_query": "q=caf%E9", "fragment": "", "raw_fragment": "", "omit_host": false, "hostname": "h", "port": "", "escaped_path": "/", "escaped_fragment": "", "string": "http://h/?q=caf%E9", "request_uri": "/?q=caf%E9", "query": "q=caf%E9", "redacted": "http://h/?q=caf%E9"}
], "escapes": [
{"in": "", "query_escape": "", "path_escape": "", "query_unescape": "", "query_unescape_err": "", "path_unescape": "", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "", "parse_query_err": ""},
{"in": "abc", "query_escape": "abc", "path_escape": "abc", "query_unescape": "abc", "query_unescape_err": "", "path_unescape": "abc", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "abc=", "parse_query_err": ""},
{"in": "a b+c", "query_escape": "a+b%2Bc", "path_escape": "a%20b+c", "query_unescape": "a b c", "query_unescape_err": "", "path_unescape": "a b+c", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "a+b+c=", "parse_query_err": ""},
{"in": "a/b?c#d&e=f;g,h:i@j$k", "query_escape": "a%2Fb%3Fc%23d%26e%3Df%3Bg%2Ch%3Ai%40j%24k", "path_escape": "a%2Fb%3Fc%23d&e=f%3Bg%2Ch:i@j$k", "query_unescape": "a/b?c#d&e=f;g,h:i@j$k", "query_unescape_err": "", "path_unescape": "a/b?c#d&e=f;g,h:i@j$k", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "a%2Fb%3Fc%23d=", "parse_query_err": "invalid semicolon separator in query"},
{"in": "café 世", "query_escape": "caf%C3%A9+%E4%B8%96", "path_escape": "caf%C3%A9%20%E4%B8%96", "query_unescape": "café 世", "query_unescape_err": "", "path_unescape": "café 世", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "caf%C3%A9+%E4%B8%96=", "parse_query_err": ""},
{"in": "%41%42", "query_escape": "%2541%2542", "path_escape": "%2541%2542", "query_unescape": "AB", "query_unescape_err": "", "path_unescape": "AB", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "AB=", "parse_query_err": ""},
{"in": "%zz", "query_escape": "%25zz", "path_escape": "%25zz", "query_unescape": "", "query_unescape_err": "invalid URL escape \"%zz\"", "path_unescape": "", "path_unescape_err": "invalid URL escape \"%zz\"", "path_unescape_utf8": false, "parse_query": "", "parse_query_err": "invalid URL escape \"%zz\""},
{"in": "%4", "query_escape": "%254", "path_escape": "%254", "query_unescape": "", "query_unescape_err": "invalid URL escape \"%4\"", "path_unescape": "", "path_unescape_err": "invalid URL escape \"%4\"", "path_unescape_utf8": false, "parse_query": "", "parse_query_err": "invalid URL escape \"%4\""},
{"in": "%", "query_escape": "%25", "path_escape": "%25", "query_unescape": "", "query_unescape_err": "invalid URL escape \"%\"", "path_unescape": "", "path_unescape_err": "invalid URL escape \"%\"", "path_unescape_utf8": false, "parse_query": "", "parse_query_err": "invalid URL escape \"%\""},
{"in": "a%2Fb", "query_escape": "a%252Fb", "path_escape": "a%252Fb", "query_unescape": "a/b", "query_unescape_err": "", "path_unescape": "a/b", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "a%2Fb=", "parse_query_err": ""},
{"in": "100%", "query_escape": "100%25", "path_escape": "100%25", "query_unescape": "", "query_unescape_err": "invalid URL escape \"%\"", "path_unescape": "", "path_unescape_err": "invalid URL escape \"%\"", "path_unescape_utf8": false, "parse_query": "", "parse_query_err": "invalid URL escape \"%\""},
{"in": "+", "query_escape": "%2B", "path_escape": "+", "query_unescape": " ", "query_unescape_err": "", "path_unescape": "+", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "+=", "parse_query_err": ""},
{"in": "%2B+", "query_escape": "%252B%2B", "path_escape": "%252B+", "query_unescape": "+ ", "query_unescape_err": "", "path_unescape": "++", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%2B+=", "parse_query_err": ""},
{"in": "~-._!*'()", "query_escape": "~-._%21%2A%27%28%29", "path_escape": "~-._%21%2A%27%28%29", "query_unescape": "~-._!*'()", "query_unescape_err": "", "path_unescape": "~-._!*'()", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "~-._%21%2A%27%28%29=", "parse_query_err": ""},
{"in": "%ff", "query_escape": "%25ff", "path_escape": "%25ff", "query_unescape": "�", "query_unescape_err": "", "path_unescape": "�", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%FF=", "parse_query_err": ""},
{"in": "%C3%A9", "query_escape": "%25C3%25A9", "path_escape": "%25C3%25A9", "query_unescape": "é", "query_unescape_err": "", "path_unescape": "é", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%C3%A9=", "parse_query_err": ""},
{"in": "%c3", "query_escape": "%25c3", "path_escape": "%25c3", "query_unescape": "�", "query_unescape_err": "", "path_unescape": "�", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%C3=", "parse_query_err": ""},
{"in": "a=1&b=2;c", "query_escape": "a%3D1%26b%3D2%3Bc", "path_escape": "a=1&b=2%3Bc", "query_unescape": "a=1&b=2;c", "query_unescape_err": "", "path_unescape": "a=1&b=2;c", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "a=1", "parse_query_err": "invalid semicolon separator in query"},
{"in": "k=%zz&j=1&k=v", "query_escape": "k%3D%25zz%26j%3D1%26k%3Dv", "path_escape": "k=%25zz&j=1&k=v", "query_unescape": "", "query_unescape_err": "invalid URL escape \"%zz\"", "path_unescape": "", "path_unescape_err": "invalid URL escape \"%zz\"", "path_unescape_utf8": false, "parse_query": "j=1&k=v", "parse_query_err": "invalid URL escape \"%zz\""},
{"in": "\u0000", "query_escape": "%00", "path_escape": "%00", "query_unescape": "\u0000", "query_unescape_err": "", "path_unescape": "\u0000", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%00=", "parse_query_err": ""},
{"in": "\u0001", "query_escape": "%01", "path_escape": "%01", "query_unescape": "\u0001", "query_unescape_err": "", "path_unescape": "\u0001", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%01=", "parse_query_err": ""},
{"in": "\u0002", "query_escape": "%02", "path_escape": "%02", "query_unescape": "\u0002", "query_unescape_err": "", "path_unescape": "\u0002", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%02=", "parse_query_err": ""},
{"in": "\u0003", "query_escape": "%03", "path_escape": "%03", "query_unescape": "\u0003", "query_unescape_err": "", "path_unescape": "\u0003", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%03=", "parse_query_err": ""},
{"in": "\u0004", "query_escape": "%04", "path_escape": "%04", "query_unescape": "\u0004", "query_unescape_err": "", "path_unescape": "\u0004", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%04=", "parse_query_err": ""},
{"in": "\u0005", "query_escape": "%05", "path_escape": "%05", "query_unescape": "\u0005", "query_unescape_err": "", "path_unescape": "\u0005", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%05=", "parse_query_err": ""},
{"in": "\u0006", "query_escape": "%06", "path_escape": "%06", "query_unescape": "\u0006", "query_unescape_err": "", "path_unescape": "\u0006", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%06=", "parse_query_err": ""},
{"in": "\u0007", "query_escape": "%07", "path_escape": "%07", "query_unescape": "\u0007", "query_unescape_err": "", "path_unescape": "\u0007", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%07=", "parse_query_err": ""},
{"in": "\b", "query_escape": "%08", "path_escape": "%08", "query_unescape": "\b", "query_unescape_err": "", "path_unescape": "\b", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%08=", "parse_query_err": ""},
{"in": "\t", "query_escape": "%09", "path_escape": "%09", "query_unescape": "\t", "query_unescape_err": "", "path_unescape": "\t", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%09=", "parse_query_err": ""},
{"in": "\n", "query_escape": "%0A", "path_escape": "%0A", "query_unescape": "\n", "query_unescape_err": "", "path_unescape": "\n", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%0A=", "parse_query_err": ""},
{"in": "\u000b", "query_escape": "%0B", "path_escape": "%0B", "query_unescape": "\u000b", "query_unescape_err": "", "path_unescape": "\u000b", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%0B=", "parse_query_err": ""},
{"in": "\f", "query_escape": "%0C", "path_escape": "%0C", "query_unescape": "\f", "query_unescape_err": "", "path_unescape": "\f", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%0C=", "parse_query_err": ""},
{"in": "\r", "query_escape": "%0D", "path_escape": "%0D", "query_unescape": "\r", "query_unescape_err": "", "path_unescape": "\r", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%0D=", "parse_query_err": ""},
{"in": "\u000e", "query_escape": "%0E", "path_escape": "%0E", "query_unescape": "\u000e", "query_unescape_err": "", "path_unescape": "\u000e", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%0E=", "parse_query_err": ""},
{"in": "\u000f", "query_escape": "%0F", "path_escape": "%0F", "query_unescape": "\u000f", "query_unescape_err": "", "path_unescape": "\u000f", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%0F=", "parse_query_err": ""},
{"in": "\u0010", "query_escape": "%10", "path_escape": "%10", "query_unescape": "\u0010", "query_unescape_err": "", "path_unescape": "\u0010", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%10=", "parse_query_err": ""},
{"in": "\u0011", "query_escape": "%11", "path_escape": "%11", "query_unescape": "\u0011", "query_unescape_err": "", "path_unescape": "\u0011", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%11=", "parse_query_err": ""},
{"in": "\u0012", "query_escape": "%12", "path_escape": "%12", "query_unescape": "\u0012", "query_unescape_err": "", "path_unescape": "\u0012", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%12=", "parse_query_err": ""},
{"in": "\u0013", "query_escape": "%13", "path_escape": "%13", "query_unescape": "\u0013", "query_unescape_err": "", "path_unescape": "\u0013", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%13=", "parse_query_err": ""},
{"in": "\u0014", "query_escape": "%14", "path_escape": "%14", "query_unescape": "\u0014", "query_unescape_err": "", "path_unescape": "\u0014", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%14=", "parse_query_err": ""},
{"in": "\u0015", "query_escape": "%15", "path_escape": "%15", "query_unescape": "\u0015", "query_unescape_err": "", "path_unescape": "\u0015", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%15=", "parse_query_err": ""},
{"in": "\u0016", "query_escape": "%16", "path_escape": "%16", "query_unescape": "\u0016", "query_unescape_err": "", "path_unescape": "\u0016", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%16=", "parse_query_err": ""},
{"in": "\u0017", "query_escape": "%17", "path_escape": "%17", "query_unescape": "\u0017", "query_unescape_err": "", "path_unescape": "\u0017", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%17=", "parse_query_err": ""},
{"in": "\u0018", "query_escape": "%18", "path_escape": "%18", "query_unescape": "\u0018", "query_unescape_err": "", "path_unescape": "\u0018", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%18=", "parse_query_err": ""},
{"in": "\u0019", "query_escape": "%19", "path_escape": "%19", "query_unescape": "\u0019", "query_unescape_err": "", "path_unescape": "\u0019", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%19=", "parse_query_err": ""},
{"in": "\u001a", "query_escape": "%1A", "path_escape": "%1A", "query_unescape": "\u001a", "query_unescape_err": "", "path_unescape": "\u001a", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%1A=", "parse_query_err": ""},
{"in": "\u001b", "query_escape": "%1B", "path_escape": "%1B", "query_unescape": "\u001b", "query_unescape_err": "", "path_unescape": "\u001b", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%1B=", "parse_query_err": ""},
{"in": "\u001c", "query_escape": "%1C", "path_escape": "%1C", "query_unescape": "\u001c", "query_unescape_err": "", "path_unescape": "\u001c", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%1C=", "parse_query_err": ""},
{"in": "\u001d", "query_escape": "%1D", "path_escape": "%1D", "query_unescape": "\u001d", "query_unescape_err": "", "path_unescape": "\u001d", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%1D=", "parse_query_err": ""},
{"in": "\u001e", "query_escape": "%1E", "path_escape": "%1E", "query_unescape": "\u001e", "query_unescape_err": "", "path_unescape": "\u001e", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%1E=", "parse_query_err": ""},
{"in": "\u001f", "query_escape": "%1F", "path_escape": "%1F", "query_unescape": "\u001f", "query_unescape_err": "", "path_unescape": "\u001f", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%1F=", "parse_query_err": ""},
{"in": " ", "query_escape": "+", "path_escape": "%20", "query_unescape": " ", "query_unescape_err": "", "path_unescape": " ", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "+=", "parse_query_err": ""},
{"in": "!", "query_escape": "%21", "path_escape": "%21", "query_unescape": "!", "query_unescape_err": "", "path_unescape": "!", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%21=", "parse_query_err": ""},
{"in": "\"", "query_escape": "%22", "path_escape": "%22", "query_unescape": "\"", "query_unescape_err": "", "path_unescape": "\"", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%22=", "parse_query_err": ""},
{"in": "#", "query_escape": "%23", "path_escape": "%23", "query_unescape": "#", "query_unescape_err": "", "path_unescape": "#", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%23=", "parse_query_err": ""},
{"in": "$", "query_escape": "%24", "path_escape": "$", "query_unescape": "$", "query_unescape_err": "", "path_unescape": "$", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%24=", "parse_query_err": ""},
{"in": "%", "query_escape": "%25", "path_escape": "%25", "query_unescape": "", "query_unescape_err": "invalid URL escape \"%\"", "path_unescape": "", "path_unescape_err": "invalid URL escape \"%\"", "path_unescape_utf8": false, "parse_query": "", "parse_query_err": "invalid URL escape \"%\""},
{"in": "&", "query_escape": "%26", "path_escape": "&", "query_unescape": "&", "query_unescape_err": "", "path_unescape": "&", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "", "parse_query_err": ""},
{"in": "'", "query_escape": "%27", "path_escape": "%27", "query_unescape": "'", "query_unescape_err": "", "path_unescape": "'", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%27=", "parse_query_err": ""},
{"in": "(", "query_escape": "%28", "path_escape": "%28", "query_unescape": "(", "query_unescape_err": "", "path_unescape": "(", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%28=", "parse_query_err": ""},
{"in": ")", "query_escape": "%29", "path_escape": "%29", "query_unescape": ")", "query_unescape_err": "", "path_unescape": ")", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%29=", "parse_query_err": ""},
{"in": "*", "query_escape": "%2A", "path_escape": "%2A", "query_unescape": "*", "query_unescape_err": "", "path_unescape": "*", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%2A=", "parse_query_err": ""},
{"in": "+", "query_escape": "%2B", "path_escape": "+", "query_unescape": " ", "query_unescape_err": "", "path_unescape": "+", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "+=", "parse_query_err": ""},
{"in": ",", "query_escape": "%2C", "path_escape": "%2C", "query_unescape": ",", "query_unescape_err": "", "path_unescape": ",", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%2C=", "parse_query_err": ""},
{"in": "-", "query_escape": "-", "path_escape": "-", "query_unescape": "-", "query_unescape_err": "", "path_unescape": "-", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "-=", "parse_query_err": ""},
{"in": ".", "query_escape": ".", "path_escape": ".", "query_unescape": ".", "query_unescape_err": "", "path_unescape": ".", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": ".=", "parse_query_err": ""},
{"in": "/", "query_escape": "%2F", "path_escape": "%2F", "query_unescape": "/", "query_unescape_err": "", "path_unescape": "/", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%2F=", "parse_query_err": ""},
{"in": "0", "query_escape": "0", "path_escape": "0", "query_unescape": "0", "query_unescape_err": "", "path_unescape": "0", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "0=", "parse_query_err": ""},
{"in": "1", "query_escape": "1", "path_escape": "1", "query_unescape": "1", "query_unescape_err": "", "path_unescape": "1", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "1=", "parse_query_err": ""},
{"in": "2", "query_escape": "2", "path_escape": "2", "query_unescape": "2", "query_unescape_err": "", "path_unescape": "2", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "2=", "parse_query_err": ""},
{"in": "3", "query_escape": "3", "path_escape": "3", "query_unescape": "3", "query_unescape_err": "", "path_unescape": "3", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "3=", "parse_query_err": ""},
{"in": "4", "query_escape": "4", "path_escape": "4", "query_unescape": "4", "query_unescape_err": "", "path_unescape": "4", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "4=", "parse_query_err": ""},
{"in": "5", "query_escape": "5", "path_escape": "5", "query_unescape": "5", "query_unescape_err": "", "path_unescape": "5", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "5=", "parse_query_err": ""},
{"in": "6", "query_escape": "6", "path_escape": "6", "query_unescape": "6", "query_unescape_err": "", "path_unescape": "6", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "6=", "parse_query_err": ""},
{"in": "7", "query_escape": "7", "path_escape": "7", "query_unescape": "7", "query_unescape_err": "", "path_unescape": "7", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "7=", "parse_query_err": ""},
{"in": "8", "query_escape": "8", "path_escape": "8", "query_unescape": "8", "query_unescape_err": "", "path_unescape": "8", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "8=", "parse_query_err": ""},
{"in": "9", "query_escape": "9", "path_escape": "9", "query_unescape": "9", "query_unescape_err": "", "path_unescape": "9", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "9=", "parse_query_err": ""},
{"in": ":", "query_escape": "%3A", "path_escape": ":", "query_unescape": ":", "query_unescape_err": "", "path_unescape": ":", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%3A=", "parse_query_err": ""},
{"in": ";", "query_escape": "%3B", "path_escape": "%3B", "query_unescape": ";", "query_unescape_err": "", "path_unescape": ";", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "", "parse_query_err": "invalid semicolon separator in query"},
{"in": "<", "query_escape": "%3C", "path_escape": "%3C", "query_unescape": "<", "query_unescape_err": "", "path_unescape": "<", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%3C=", "parse_query_err": ""},
{"in": "=", "query_escape": "%3D", "path_escape": "=", "query_unescape": "=", "query_unescape_err": "", "path_unescape": "=", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "=", "parse_query_err": ""},
{"in": ">", "query_escape": "%3E", "path_escape": "%3E", "query_unescape": ">", "query_unescape_err": "", "path_unescape": ">", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%3E=", "parse_query_err": ""},
{"in": "?", "query_escape": "%3F", "path_escape": "%3F", "query_unescape": "?", "query_unescape_err": "", "path_unescape": "?", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%3F=", "parse_query_err": ""},
{"in": "@", "query_escape": "%40", "path_escape": "@", "query_unescape": "@", "query_unescape_err": "", "path_unescape": "@", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%40=", "parse_query_err": ""},
{"in": "A", "query_escape": "A", "path_escape": "A", "query_unescape": "A", "query_unescape_err": "", "path_unescape": "A", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "A=", "parse_query_err": ""},
{"in": "B", "query_escape": "B", "path_escape": "B", "query_unescape": "B", "query_unescape_err": "", "path_unescape": "B", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "B=", "parse_query_err": ""},
{"in": "C", "query_escape": "C", "path_escape": "C", "query_unescape": "C", "query_unescape_err": "", "path_unescape": "C", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "C=", "parse_query_err": ""},
{"in": "D", "query_escape": "D", "path_escape": "D", "query_unescape": "D", "query_unescape_err": "", "path_unescape": "D", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "D=", "parse_query_err": ""},
{"in": "E", "query_escape": "E", "path_escape": "E", "query_unescape": "E", "query_unescape_err": "", "path_unescape": "E", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "E=", "parse_query_err": ""},
{"in": "F", "query_escape": "F", "path_escape": "F", "query_unescape": "F", "query_unescape_err": "", "path_unescape": "F", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "F=", "parse_query_err": ""},
{"in": "G", "query_escape": "G", "path_escape": "G", "query_unescape": "G", "query_unescape_err": "", "path_unescape": "G", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "G=", "parse_query_err": ""},
{"in": "H", "query_escape": "H", "path_escape": "H", "query_unescape": "H", "query_unescape_err": "", "path_unescape": "H", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "H=", "parse_query_err": ""},
{"in": "I", "query_escape": "I", "path_escape": "I", "query_unescape": "I", "query_unescape_err": "", "path_unescape": "I", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "I=", "parse_query_err": ""},
{"in": "J", "query_escape": "J", "path_escape": "J", "query_unescape": "J", "query_unescape_err": "", "path_unescape": "J", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "J=", "parse_query_err": ""},
{"in": "K", "query_escape": "K", "path_escape": "K", "query_unescape": "K", "query_unescape_err": "", "path_unescape": "K", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "K=", "parse_query_err": ""},
{"in": "L", "query_escape": "L", "path_escape": "L", "query_unescape": "L", "query_unescape_err": "", "path_unescape": "L", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "L=", "parse_query_err": ""},
{"in": "M", "query_escape": "M", "path_escape": "M", "query_unescape": "M", "query_unescape_err": "", "path_unescape": "M", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "M=", "parse_query_err": ""},
{"in": "N", "query_escape": "N", "path_escape": "N", "query_unescape": "N", "query_unescape_err": "", "path_unescape": "N", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "N=", "parse_query_err": ""},
{"in": "O", "query_escape": "O", "path_escape": "O", "query_unescape": "O", "query_unescape_err": "", "path_unescape": "O", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "O=", "parse_query_err": ""},
{"in": "P", "query_escape": "P", "path_escape": "P", "query_unescape": "P", "query_unescape_err": "", "path_unescape": "P", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "P=", "parse_query_err": ""},
{"in": "Q", "query_escape": "Q", "path_escape": "Q", "query_unescape": "Q", "query_unescape_err": "", "path_unescape": "Q", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "Q=", "parse_query_err": ""},
{"in": "R", "query_escape": "R", "path_escape": "R", "query_unescape": "R", "query_unescape_err": "", "path_unescape": "R", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "R=", "parse_query_err": ""},
{"in": "S", "query_escape": "S", "path_escape": "S", "query_unescape": "S", "query_unescape_err": "", "path_unescape": "S", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "S=", "parse_query_err": ""},
{"in": "T", "query_escape": "T", "path_escape": "T", "query_unescape": "T", "query_unescape_err": "", "path_unescape": "T", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "T=", "parse_query_err": ""},
{"in": "U", "query_escape": "U", "path_escape": "U", "query_unescape": "U", "query_unescape_err": "", "path_unescape": "U", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "U=", "parse_query_err": ""},
{"in": "V", "query_escape": "V", "path_escape": "V", "query_unescape": "V", "query_unescape_err": "", "path_unescape": "V", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "V=", "parse_query_err": ""},
{"in": "W", "query_escape": "W", "path_escape": "W", "query_unescape": "W", "query_unescape_err": "", "path_unescape": "W", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "W=", "parse_query_err": ""},
{"in": "X", "query_escape": "X", "path_escape": "X", "query_unescape": "X", "query_unescape_err": "", "path_unescape": "X", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "X=", "parse_query_err": ""},
{"in": "Y", "query_escape": "Y", "path_escape": "Y", "query_unescape": "Y", "query_unescape_err": "", "path_unescape": "Y", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "Y=", "parse_query_err": ""},
{"in": "Z", "query_escape": "Z", "path_escape": "Z", "query_unescape": "Z", "query_unescape_err": "", "path_unescape": "Z", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "Z=", "parse_query_err": ""},
{"in": "[", "query_escape": "%5B", "path_escape": "%5B", "query_unescape": "[", "query_unescape_err": "", "path_unescape": "[", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%5B=", "parse_query_err": ""},
{"in": "\\", "query_escape": "%5C", "path_escape": "%5C", "query_unescape": "\\", "query_unescape_err": "", "path_unescape": "\\", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%5C=", "parse_query_err": ""},
{"in": "]", "query_escape": "%5D", "path_escape": "%5D", "query_unescape": "]", "query_unescape_err": "", "path_unescape": "]", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%5D=", "parse_query_err": ""},
{"in": "^", "query_escape": "%5E", "path_escape": "%5E", "query_unescape": "^", "query_unescape_err": "", "path_unescape": "^", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%5E=", "parse_query_err": ""},
{"in": "_", "query_escape": "_", "path_escape": "_", "query_unescape": "_", "query_unescape_err": "", "path_unescape": "_", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "_=", "parse_query_err": ""},
{"in": "`", "query_escape": "%60", "path_escape": "%60", "query_unescape": "`", "query_unescape_err": "", "path_unescape": "`", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%60=", "parse_query_err": ""},
{"in": "a", "query_escape": "a", "path_escape": "a", "query_unescape": "a", "query_unescape_err": "", "path_unescape": "a", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "a=", "parse_query_err": ""},
{"in": "b", "query_escape": "b", "path_escape": "b", "query_unescape": "b", "query_unescape_err": "", "path_unescape": "b", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "b=", "parse_query_err": ""},
{"in": "c", "query_escape": "c", "path_escape": "c", "query_unescape": "c", "query_unescape_err": "", "path_unescape": "c", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "c=", "parse_query_err": ""},
{"in": "d", "query_escape": "d", "path_escape": "d", "query_unescape": "d", "query_unescape_err": "", "path_unescape": "d", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "d=", "parse_query_err": ""},
{"in": "e", "query_escape": "e", "path_escape": "e", "query_unescape": "e", "query_unescape_err": "", "path_unescape": "e", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "e=", "parse_query_err": ""},
{"in": "f", "query_escape": "f", "path_escape": "f", "query_unescape": "f", "query_unescape_err": "", "path_unescape": "f", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "f=", "parse_query_err": ""},
{"in": "g", "query_escape": "g", "path_escape": "g", "query_unescape": "g", "query_unescape_err": "", "path_unescape": "g", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "g=", "parse_query_err": ""},
{"in": "h", "query_escape": "h", "path_escape": "h", "query_unescape": "h", "query_unescape_err": "", "path_unescape": "h", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "h=", "parse_query_err": ""},
{"in": "i", "query_escape": "i", "path_escape": "i", "query_unescape": "i", "query_unescape_err": "", "path_unescape": "i", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "i=", "parse_query_err": ""},
{"in": "j", "query_escape": "j", "path_escape": "j", "query_unescape": "j", "query_unescape_err": "", "path_unescape": "j", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "j=", "parse_query_err": ""},
{"in": "k", "query_escape": "k", "path_escape": "k", "query_unescape": "k", "query_unescape_err": "", "path_unescape": "k", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "k=", "parse_query_err": ""},
{"in": "l", "query_escape": "l", "path_escape": "l", "query_unescape": "l", "query_unescape_err": "", "path_unescape": "l", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "l=", "parse_query_err": ""},
{"in": "m", "query_escape": "m", "path_escape": "m", "query_unescape": "m", "query_unescape_err": "", "path_unescape": "m", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "m=", "parse_query_err": ""},
{"in": "n", "query_escape": "n", "path_escape": "n", "query_unescape": "n", "query_unescape_err": "", "path_unescape": "n", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "n=", "parse_query_err": ""},
{"in": "o", "query_escape": "o", "path_escape": "o", "query_unescape": "o", "query_unescape_err": "", "path_unescape": "o", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "o=", "parse_query_err": ""},
{"in": "p", "query_escape": "p", "path_escape": "p", "query_unescape": "p", "query_unescape_err": "", "path_unescape": "p", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "p=", "parse_query_err": ""},
{"in": "q", "query_escape": "q", "path_escape": "q", "query_unescape": "q", "query_unescape_err": "", "path_unescape": "q", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "q=", "parse_query_err": ""},
{"in": "r", "query_escape": "r", "path_escape": "r", "query_unescape": "r", "query_unescape_err": "", "path_unescape": "r", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "r=", "parse_query_err": ""},
{"in": "s", "query_escape": "s", "path_escape": "s", "query_unescape": "s", "query_unescape_err": "", "path_unescape": "s", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "s=", "parse_query_err": ""},
{"in": "t", "query_escape": "t", "path_escape": "t", "query_unescape": "t", "query_unescape_err": "", "path_unescape": "t", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "t=", "parse_query_err": ""},
{"in": "u", "query_escape": "u", "path_escape": "u", "query_unescape": "u", "query_unescape_err": "", "path_unescape": "u", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "u=", "parse_query_err": ""},
{"in": "v", "query_escape": "v", "path_escape": "v", "query_unescape": "v", "query_unescape_err": "", "path_unescape": "v", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "v=", "parse_query_err": ""},
{"in": "w", "query_escape": "w", "path_escape": "w", "query_unescape": "w", "query_unescape_err": "", "path_unescape": "w", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "w=", "parse_query_err": ""},
{"in": "x", "query_escape": "x", "path_escape": "x", "query_unescape": "x", "query_unescape_err": "", "path_unescape": "x", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "x=", "parse_query_err": ""},
{"in": "y", "query_escape": "y", "path_escape": "y", "query_unescape": "y", "query_unescape_err": "", "path_unescape": "y", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "y=", "parse_query_err": ""},
{"in": "z", "query_escape": "z", "path_escape": "z", "query_unescape": "z", "query_unescape_err": "", "path_unescape": "z", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "z=", "parse_query_err": ""},
{"in": "{", "query_escape": "%7B", "path_escape": "%7B", "query_unescape": "{", "query_unescape_err": "", "path_unescape": "{", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%7B=", "parse_query_err": ""},
{"in": "|", "query_escape": "%7C", "path_escape": "%7C", "query_unescape": "|", "query_unescape_err": "", "path_unescape": "|", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%7C=", "parse_query_err": ""},
{"in": "}", "query_escape": "%7D", "path_escape": "%7D", "query_unescape": "}", "query_unescape_err": "", "path_unescape": "}", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "%7D=", "parse_query_err": ""},
{"in": "~", "query_escape": "~", "path_escape": "~", "query_unescape": "~", "query_unescape_err": "", "path_unescape": "~", "path_unescape_err": "", "path_unescape_utf8": true, "parse_query": "~=", "parse_query_err": ""},
{"in": "", "query_escape": "%7F", "path_escape": "%7F", "query_unescape": "", "query_unescape_err": "", "path_unescape": "", "path_unescape_err": "", "path_unescape_utf8": false, "parse_query": "%7F=", "parse_query_err": ""}
]}"##;

    /// Fields where the UTF-8 fields can't hold what Go keeps: (input, field).
    const KNOWN_DIVERGENCES: &[(&str, &str)] = &[
        // The host is the byte 0xC3, which Go writes back as "%C3"; here it is U+FFFD.
        ("http://%c3/", "string"),
        ("http://%c3/", "redacted"),
        // The path is the byte 0xFF: Go's default escaping matches "/%FF", so Go leaves raw_path
        // empty; here raw_path keeps "/%FF" so String still writes it.
        ("http://host/%FF", "raw_path"),
        // The query value decodes to the bytes "caf\xe9": a Values string here holds U+FFFD.
        ("http://h/?q=caf%E9", "query"),
    ];

    /// url.ParseQuery inputs whose keys decode to bytes that are not UTF-8 (U+FFFD here).
    const QUERY_DIVERGENCES: &[&str] = &["%ff", "%c3"];

    fn cases() -> Value {
        serde_json::from_str(GO_CASES).unwrap()
    }

    fn s(v: &Value) -> &str {
        v.as_str().unwrap()
    }

    #[test]
    fn parse_matches_go() {
        let cases = cases();
        for case in cases["urls"].as_array().unwrap() {
            let input = s(&case["in"]);
            let got = GoUrl::parse(input);
            if let Some(err) = case.get("err") {
                assert_eq!(got.unwrap_err().to_string(), s(err), "{input:?}");
                continue;
            }
            let u = got.unwrap_or_else(|e| panic!("{input:?}: {e}"));
            let user = u.user.as_ref().map(|ui| {
                let (password, set) = ui.password();
                serde_json::json!({"username": ui.username(), "password": password, "set": set})
            });
            let fields = [
                ("scheme", Value::from(u.scheme.as_str())),
                ("opaque", Value::from(u.opaque.as_str())),
                ("user", user.unwrap_or(Value::Null)),
                ("host", Value::from(u.host.as_str())),
                ("path", Value::from(u.path.as_str())),
                ("raw_path", Value::from(u.raw_path.as_str())),
                ("force_query", Value::from(u.force_query)),
                ("raw_query", Value::from(u.raw_query.as_str())),
                ("fragment", Value::from(u.fragment.as_str())),
                ("raw_fragment", Value::from(u.raw_fragment.as_str())),
                ("omit_host", Value::from(u.omit_host)),
                ("hostname", Value::from(u.hostname())),
                ("port", Value::from(u.port())),
                ("escaped_path", Value::from(u.escaped_path())),
                ("escaped_fragment", Value::from(u.escaped_fragment())),
                ("string", Value::from(u.to_string())),
                ("request_uri", Value::from(u.request_uri())),
                ("query", Value::from(url_values_encode(&u.query()))),
                ("redacted", Value::from(u.redacted())),
            ];
            for (name, got) in fields {
                if KNOWN_DIVERGENCES.contains(&(input, name)) {
                    assert_ne!(got, case[name], "{input:?} {name} now matches Go");
                    continue;
                }
                assert_eq!(got, case[name], "{input:?} {name}");
            }
        }
    }

    #[test]
    fn escapes_match_go() {
        let cases = cases();
        for case in cases["escapes"].as_array().unwrap() {
            let input = s(&case["in"]);
            assert_eq!(query_escape(input), s(&case["query_escape"]), "query_escape({input:?})");
            assert_eq!(path_escape(input), s(&case["path_escape"]), "path_escape({input:?})");

            match (query_unescape_bytes(input), s(&case["query_unescape_err"])) {
                (Err(e), want) => assert_eq!(e.to_string(), want, "query_unescape({input:?})"),
                (Ok(b), "") => {
                    assert_eq!(
                        String::from_utf8_lossy(&b),
                        s(&case["query_unescape"]),
                        "query_unescape({input:?})"
                    );
                    assert_eq!(query_unescape(input).is_ok(), std::str::from_utf8(&b).is_ok());
                }
                (Ok(_), want) => panic!("query_unescape({input:?}): want error {want:?}"),
            }

            match (path_unescape(input), s(&case["path_unescape_err"])) {
                (Ok(got), "") => assert_eq!(got, s(&case["path_unescape"]), "path_unescape({input:?})"),
                // Go decodes to bytes that are not UTF-8; path_unescape refuses them.
                (Err(_), "") => assert_eq!(case["path_unescape_utf8"], false, "path_unescape({input:?})"),
                (Err(e), want) => assert_eq!(e.to_string(), want, "path_unescape({input:?})"),
                (Ok(_), want) => panic!("path_unescape({input:?}): want error {want:?}"),
            }

            let (values, err) = url_parse_query(input);
            if QUERY_DIVERGENCES.contains(&input) {
                assert_ne!(
                    url_values_encode(&values),
                    s(&case["parse_query"]),
                    "parse_query({input:?}) now matches Go"
                );
            } else {
                assert_eq!(url_values_encode(&values), s(&case["parse_query"]), "parse_query({input:?})");
            }
            assert_eq!(err.unwrap_or_default(), s(&case["parse_query_err"]), "parse_query({input:?})");
        }
    }

    #[test]
    fn query_keeps_order_and_repeats() {
        let u = GoUrl::parse("http://h/?b=2&a=1&b=3&c").unwrap();
        let q = u.query();
        assert_eq!(q.get("b").unwrap(), &vec!["2".to_string(), "3".to_string()]);
        assert_eq!(q.get("c").unwrap(), &vec![String::new()]);
        assert_eq!(url_values_encode(&q), "a=1&b=2&b=3&c=");
    }

    #[test]
    fn too_many_query_parameters_decode_none() {
        let query = "a=1&".repeat(10000);
        let (values, err) = url_parse_query(&query);
        assert!(values.is_empty());
        assert_eq!(err.unwrap(), "number of URL query parameters exceeded limit");
        let (values, err) = url_parse_query(&query[..query.len() - 1]);
        assert_eq!(values["a"].len(), 10000);
        assert!(err.is_none());
    }

    #[test]
    fn userinfo_and_request_uri() {
        assert_eq!(GoUserinfo::user_password("a@b", "c:d").to_string(), "a%40b:c%3Ad");
        assert_eq!(GoUserinfo::user("a b").to_string(), "a%20b");
        let u = GoUrl {
            scheme: "http".into(),
            opaque: "//x/y".into(),
            raw_query: "q".into(),
            ..Default::default()
        };
        assert_eq!(u.request_uri(), "http://x/y?q");
        assert!(u.is_abs());
        assert!(!GoUrl::default().is_abs());
    }

    // Go keeps the decoded bytes E2 82 and later writes one U+FFFD per bad byte;
    // from_utf8_lossy wrote one U+FFFD for the whole truncated sequence.
    #[test]
    fn a_truncated_utf8_path_gives_one_replacement_per_byte() {
        let txn = crate::NetTransaction {
            method: "POST".into(),
            url: "https://h.com/%e2%82".into(),
            host: "h.com".into(),
            ..Default::default()
        };
        assert_eq!(crate::seed_pattern(&txn), "https://h.com/\u{FFFD}\u{FFFD}");
        assert_eq!(crate::seed_name(&txn), "POST \u{FFFD}\u{FFFD}");
        assert_eq!(GoUrl::parse("https://h.com/%ff%fe").unwrap().path, "/\u{FFFD}\u{FFFD}");
    }
}
