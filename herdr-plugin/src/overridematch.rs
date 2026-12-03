//! Port of overridematch.go.
//!
//! The pure logic behind response overrides, ported from OverrideMatching.swift,
//! OverrideCompiler.swift, OverrideRowGate.swift and RoutedHostsSync.swift. The daemon decides
//! what really happens to a request; this is the same logic run in the pane, for the editor's
//! match preview and for the reasons a row or a rule can't be used.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use crate::*;

/// UrlFacts is the parsed shape of a URL (URLFacts). scheme and host are lowercased, port is ""
/// unless the URL names one, path is percent-decoded and starts with "/". normalized is
/// scheme://host[:port]path, what a regex is matched against.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct UrlFacts {
    pub scheme: String,
    pub host: String,
    pub port: String,
    pub path: String,
    pub normalized: String,
    pub query: HashMap<String, Vec<String>>,
}

/// url_facts_of parses a URL, None when it isn't HTTP(S). That includes the companion's
/// "host:port" flow-metadata rows, which have no request to override.
///
/// The app parses with URLComponents and this with net/url, which is stricter: a URL with a
/// malformed percent escape ("/100%") parses there and is refused here.
pub fn url_facts_of(raw_url: &str) -> Option<UrlFacts> {
    if raw_url.is_empty() {
        return None;
    }
    let u = GoUrl::parse(raw_url).ok()?;
    if u.hostname().is_empty() {
        return None;
    }
    let scheme = cw_go_lower(&u.scheme);
    if !scheme.is_empty() && scheme != "http" && scheme != "https" {
        return None;
    }
    let mut f = UrlFacts {
        scheme: scheme.clone(),
        host: cw_go_lower(&url_host(&u)),
        port: u.port().to_string(),
        path: u.path.clone(),
        normalized: String::new(),
        query: HashMap::new(),
    };
    if f.path.is_empty() {
        f.path = "/".to_string();
    }
    if !u.raw_query.is_empty() {
        for item in u.raw_query.split('&') {
            let (name, value) = item.split_once('=').unwrap_or((item, ""));
            let (name, value) = (percent_decoded(name), percent_decoded(value));
            f.query.entry(name).or_default().push(value);
        }
    }
    if !scheme.is_empty() {
        f.normalized = scheme + "://";
    }
    f.normalized += &f.host;
    if !f.port.is_empty() {
        f.normalized += ":";
        f.normalized += &f.port;
    }
    f.normalized += &f.path;
    Some(f)
}

/// url_host is the host as URLComponents.host gives it: without the port, and with the brackets
/// of an IPv6 literal kept.
pub fn url_host(u: &GoUrl) -> String {
    let host = u.hostname();
    if host.contains(':') {
        return format!("[{host}]");
    }
    host.to_string()
}

/// percent_decoded is String.removingPercentEncoding with the original kept when it can't be
/// decoded. A "+" stays a "+", as in URLComponents' query items.
pub fn percent_decoded(s: &str) -> String {
    match path_unescape_bytes(s).map(String::from_utf8) {
        Ok(Ok(decoded)) => decoded,
        _ => s.to_string(),
    }
}

/// Glob tokens: a literal run, "*" (any characters except "/") and "**" (any characters).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GlobKind {
    #[default]
    GlobLiteral,
    GlobStar,
    GlobGlobstar,
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct GlobToken {
    pub kind: GlobKind,
    pub literal: Vec<char>,
}

/// GlobProgram is a compiled glob (GlobProgram).
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct GlobProgram {
    pub tokens: Vec<GlobToken>,
    /// names_port is decided from the host portion, so a colon in the path isn't read as a port.
    pub names_port: bool,
    /// required_query is what the pattern's own query string asks for.
    pub required_query: HashMap<String, String>,
}

/// compile_glob is OverrideMatching.compileGlob. It fails only on a pattern that is empty once
/// trimmed.
///
/// The semantics, which the Swift tests freeze:
///   - "*" matches any run of characters except "/", "**" any run including "/"
///   - the pattern must match the whole URL
///   - an omitted scheme matches either; a port is compared only if the pattern names one
///   - scheme and host ignore case; path and query don't
///   - the query is ignored unless the pattern has a "?", and then every k=v in the pattern must
///     be in the request (a value may use "*"); extra parameters and their order don't matter
pub fn compile_glob(pattern: &str) -> Option<GlobProgram> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (head, query, has_query) = match trimmed.split_once('?') {
        Some((head, query)) => (head, query, true),
        None => (trimmed, "", false),
    };
    let mut required = HashMap::new();
    if has_query {
        for pair in query.split('&') {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            if !key.is_empty() {
                required.insert(key.to_string(), value.to_string());
            }
        }
    }
    // A fragment is never sent, so it can't be matched.
    let head = head.split_once('#').map_or(head, |(before, _)| before);

    // An omitted scheme behaves as "*://".
    let (mut body, mut scheme_prefix) = (head, String::new());
    if let Some((before, after)) = head.split_once("://") {
        scheme_prefix = cw_go_lower(before);
        body = after;
    }
    let mut tokens = Vec::new();
    if scheme_prefix.is_empty() || scheme_prefix == "*" {
        tokens.push(GlobToken { kind: GlobKind::GlobGlobstar, literal: Vec::new() });
        tokens.push(GlobToken { kind: GlobKind::GlobLiteral, literal: "://".chars().collect() });
    } else {
        tokens.push(GlobToken {
            kind: GlobKind::GlobLiteral,
            literal: (scheme_prefix + "://").chars().collect(),
        });
    }
    // The host is lowercased and the path percent-decoded, as url_facts_of does to the URL, so a
    // pattern pasted from an encoded URL compares like for like.
    let (host, path, has_path) = match body.split_once('/') {
        Some((host, path)) => (host, path, true),
        None => (body, "", false),
    };
    let mut subject = cw_go_lower(host);
    if has_path {
        subject += &percent_decoded(&format!("/{path}"));
    }
    tokens.extend(tokenize_glob(&subject));

    Some(GlobProgram {
        tokens: coalesce_glob(tokens),
        names_port: host.contains(':'),
        required_query: required,
    })
}

pub fn tokenize_glob(s: &str) -> Vec<GlobToken> {
    let mut tokens = Vec::new();
    let mut literal: Vec<char> = Vec::new();
    let flush = |tokens: &mut Vec<GlobToken>, literal: &mut Vec<char>| {
        if !literal.is_empty() {
            tokens.push(GlobToken { kind: GlobKind::GlobLiteral, literal: std::mem::take(literal) });
        }
    };
    let runes: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < runes.len() {
        if runes[i] != '*' {
            literal.push(runes[i]);
            i += 1;
            continue;
        }
        flush(&mut tokens, &mut literal);
        if runes.get(i + 1) == Some(&'*') {
            tokens.push(GlobToken { kind: GlobKind::GlobGlobstar, literal: Vec::new() });
            i += 1;
        } else {
            tokens.push(GlobToken { kind: GlobKind::GlobStar, literal: Vec::new() });
        }
        i += 1;
    }
    flush(&mut tokens, &mut literal);
    tokens
}

/// coalesce_glob merges adjacent "**" so "***" and "****" don't multiply the matcher's work.
pub fn coalesce_glob(tokens: Vec<GlobToken>) -> Vec<GlobToken> {
    let mut out: Vec<GlobToken> = Vec::new();
    for t in tokens {
        if t.kind == GlobKind::GlobGlobstar
            && out.last().is_some_and(|last| last.kind == GlobKind::GlobGlobstar)
        {
            continue;
        }
        out.push(t);
    }
    out
}

/// GlobBacktrack is where one wildcard resumes, so an exhausted wildcard can hand back to the
/// one before it.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct GlobBacktrack {
    pub token_index: i64,
    pub subject_index: i64,
    pub is_globstar: bool,
}

/// match_glob_tokens is the anchored token match, a port of OverrideMatching.matchTokens: a
/// stack of wildcards to backtrack into, and a set of (token, position) pairs known to fail so an
/// adversarial pattern can't make it backtrack exponentially. The app compares characters
/// (grapheme clusters, canonically equivalent ones equal); this compares code points.
pub fn match_glob_tokens(tokens: &[GlobToken], subject: &str) -> bool {
    let s: Vec<char> = subject.chars().collect();
    let len = s.len() as i64;
    let (mut ti, mut si): (i64, i64) = (0, 0);
    let mut stack: Vec<GlobBacktrack> = Vec::new();
    let mut failed: HashMap<i64, bool> = HashMap::new();
    let width = len + 1;

    while si < len {
        let state = ti * width + si;
        if !failed.get(&state).copied().unwrap_or(false)
            && let Some(token) = tokens.get(ti as usize)
        {
            if token.kind != GlobKind::GlobLiteral {
                stack.push(GlobBacktrack {
                    token_index: ti,
                    subject_index: si,
                    is_globstar: token.kind == GlobKind::GlobGlobstar,
                });
                ti += 1;
                continue;
            }
            if runes_at(&s, si, &token.literal) {
                si += token.literal.len() as i64;
                ti += 1;
                continue;
            }
        }
        // A mismatch: the most recent wildcard takes one more character, and when it can't,
        // the one before it does.
        failed.insert(state, true);
        let mut resumed = false;
        while !resumed {
            let Some(mut top) = stack.pop() else { break };
            let next = top.subject_index + 1;
            // "*" must not cross a path separator; "**" may.
            if next > len || (!top.is_globstar && s.get((next - 1) as usize) == Some(&'/')) {
                continue;
            }
            top.subject_index = next;
            stack.push(top);
            ti = top.token_index + 1;
            si = next;
            resumed = true;
        }
        if !resumed {
            return false;
        }
    }
    // Trailing wildcards may match nothing.
    while let Some(token) = tokens.get(ti as usize) {
        if token.kind == GlobKind::GlobLiteral {
            return false;
        }
        ti += 1;
    }
    true
}

pub fn runes_at(s: &[char], at: i64, want: &[char]) -> bool {
    if at < 0 || at + want.len() as i64 > s.len() as i64 {
        return false;
    }
    for (i, r) in want.iter().enumerate() {
        if s.get(at as usize + i) != Some(r) {
            return false;
        }
    }
    true
}

impl GlobProgram {
    pub fn matches(&self, f: &UrlFacts) -> bool {
        for (key, wanted) in &self.required_query {
            let Some(values) = f.query.get(key) else {
                return false;
            };
            if wanted == "*" || wanted.is_empty() {
                continue;
            }
            let mut found = false;
            for value in values {
                if wanted.contains('*') {
                    found = match_glob_tokens(&tokenize_glob(wanted), value);
                } else {
                    found = value == wanted;
                }
                if found {
                    break;
                }
            }
            if !found {
                return false;
            }
        }
        // A pattern that names no port is compared against the URL without its port, so
        // "api.x.com/**" matches "https://api.x.com:443/v1" too.
        let mut subject = f.host.clone();
        if !f.scheme.is_empty() {
            subject = format!("{}://{}", f.scheme, subject);
        }
        if self.names_port && !f.port.is_empty() {
            subject += ":";
            subject += &f.port;
        }
        match_glob_tokens(&self.tokens, &(subject + &f.path))
    }
}

/// anchor_regex is OverrideCompiler.anchor: a regex must match the whole URL.
pub fn anchor_regex(pattern: &str) -> String {
    let mut pattern = pattern.to_string();
    if !pattern.starts_with('^') {
        pattern = format!("^{pattern}");
    }
    if !pattern.ends_with('$') {
        pattern += "$";
    }
    pattern
}

/// CompiledRule is a rule with its pattern compiled (CompiledRule). A glob has a program, a
/// regex has a regex.
#[derive(Default, Clone, Debug)]
pub struct CompiledRule {
    pub rule: OverrideRule,
    pub program: Option<GlobProgram>,
    pub regex: Option<regex::Regex>,
}

/// compile_rule compiles one rule's matcher, with the diagnostic for a pattern that doesn't
/// compile ("" when it compiled).
///
/// Regexes run on Go's regexp (RE2), the app's on NSRegularExpression (ICU). RE2 has no
/// lookaround, backreferences or possessive quantifiers, so a pattern using them works in the
/// app and the daemon and fails to compile here: the pane then reports the rule as invalid and
/// its match preview says nothing matches, while the daemon applies the rule. regex_may_need_icu
/// tells such a pattern from one that is wrong everywhere. Patterns both engines compile can
/// still differ at the edges (\d, \w and \b are ASCII-only in RE2).
pub fn compile_rule(r: &OverrideRule) -> (CompiledRule, String) {
    if r.matcher.kind == "regex" {
        return match go_regex::compile(&format!("(?i){}", anchor_regex(&r.matcher.pattern))) {
            Err(_) => (CompiledRule::default(), "This regular expression isn't valid.".to_string()),
            Ok(re) => (CompiledRule { rule: r.clone(), program: None, regex: Some(re) }, String::new()),
        };
    }
    let Some(program) = compile_glob(&r.matcher.pattern) else {
        return (CompiledRule::default(), "This override has no URL pattern.".to_string());
    };
    (CompiledRule { rule: r.clone(), program: Some(program), regex: None }, String::new())
}

impl CompiledRule {
    /// matches is OverrideMatching.matches. The method set is compared as stored against the
    /// request's method in uppercase.
    pub fn matches(&self, f: &UrlFacts, method: &str) -> bool {
        let methods = &self.rule.matcher.methods;
        if !methods.is_empty() && !contains_string(methods, &cw_go_upper(method)) {
            return false;
        }
        if let Some(re) = &self.regex {
            return re.is_match(&f.normalized);
        }
        self.program.as_ref().is_some_and(|p| p.matches(f))
    }
}

/// RuleSet is the compiled rule library, in precedence order (OverrideCompiler.compile): the
/// enabled rules whose pattern compiled, and a diagnostic for each enabled rule that can't fire.
#[derive(Default, Clone, Debug)]
pub struct RuleSet {
    pub rules: Vec<CompiledRule>,
    pub master_enabled: bool,
    /// by rule id
    pub diagnostics: HashMap<String, String>,
}

pub fn compile_rules(rules: &[OverrideRule], master_enabled: bool) -> RuleSet {
    let mut set = RuleSet { rules: Vec::new(), master_enabled, diagnostics: HashMap::new() };
    for r in rules {
        if !r.enabled {
            continue;
        }
        let (compiled, diagnostic) = compile_rule(r);
        if diagnostic.is_empty() {
            set.rules.push(compiled);
        } else {
            set.diagnostics.insert(cw_go_upper(&r.id), diagnostic);
        }
        // A rule whose body is gone still compiles and matches; the diagnostic says it has
        // nothing to serve.
        let reason = body_diagnostic(r);
        if !reason.is_empty() {
            set.diagnostics.insert(cw_go_upper(&r.id), reason);
        }
    }
    set
}

/// body_diagnostic is OverrideBodyLoader.unavailableReason for the rule's body: why it can't be
/// served, "" when it can. It looks at this machine's disk, which the daemon shares.
pub fn body_diagnostic(r: &OverrideRule) -> String {
    let Some(body) = r.action.body() else {
        return String::new();
    };
    match body.kind.as_str() {
        "blob" => {
            // filepath.Join: the name is joined even when it starts with "/", and the path is
            // cleaned by its text before the system looks at it.
            let path = join_path(&override_bodies_dir(), &body.filename);
            if !file_exists(path) {
                return "This override's saved body is missing.".to_string();
            }
        }
        "file" if !file_exists(&body.path) => {
            return format!("Override file is missing: {}", body.path);
        }
        _ => {}
    }
    String::new()
}

pub fn file_exists(path: impl AsRef<Path>) -> bool {
    std::fs::metadata(path).is_ok()
}

impl RuleSet {
    /// first_match is the first enabled rule that matches the request and whose scope takes the
    /// device and app; an empty device_id or app_id is an unknown one. First match wins, in list
    /// order. The master switch is not applied here: callers decide.
    pub fn first_match(
        &self,
        url: &str,
        method: &str,
        device_id: &str,
        app_id: &str,
    ) -> Option<OverrideRule> {
        self.matching(url, method, device_id, app_id, false, true).into_iter().next()
    }

    /// all_matches is every enabled rule matching the request, in precedence order: the first is
    /// the one that runs and the rest are shadowed by it.
    pub fn all_matches(&self, url: &str, method: &str, device_id: &str, app_id: &str) -> Vec<OverrideRule> {
        self.matching(url, method, device_id, app_id, false, false)
    }

    /// matching is the enabled rules that match, in order. host_filter limits each rule with
    /// routed hosts to those hosts (OverrideHostFilter).
    pub fn matching(
        &self,
        url: &str,
        method: &str,
        device_id: &str,
        app_id: &str,
        host_filter: bool,
        first_only: bool,
    ) -> Vec<OverrideRule> {
        let Some(facts) = url_facts_of(url) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for c in &self.rules {
            if host_filter && !host_filter_allows(&c.rule.routed_hosts, &facts.host) {
                continue;
            }
            if c.rule.scope.matches(device_id, app_id) && c.matches(&facts, method) {
                out.push(c.rule.clone());
                if first_only {
                    break;
                }
            }
        }
        out
    }

    /// matching_rule is OverridesModel.matchingRule: the first enabled rule matching the request,
    /// whatever the transport and the master switch. It asks with no device and no app, as the
    /// app does, so a rule scoped to particular devices or apps is not reported.
    pub fn matching_rule(&self, url: &str, method: &str) -> Option<OverrideRule> {
        self.first_match(url, method, "", "")
    }

    /// matching_rule_on is matching_rule with the routed-host filter the runtime applies at
    /// transport tr for device_id, so a row never claims a rule the MITM proxy would skip.
    pub fn matching_rule_on(
        &self,
        url: &str,
        method: &str,
        tr: Transport,
        device_id: &str,
    ) -> Option<OverrideRule> {
        self.matching(url, method, "", "", host_filter_applies(tr, device_id), true).into_iter().next()
    }

    /// routed_hosts is the hosts a device transport routes through the Mac for this device and
    /// app: the routed hosts of the enabled rules in scope, sorted, and none while the master
    /// switch is off.
    pub fn routed_hosts(&self, device_id: &str, app_id: &str) -> Vec<String> {
        if !self.master_enabled {
            return Vec::new();
        }
        let mut seen: HashMap<String, bool> = HashMap::new();
        let mut hosts = Vec::new();
        for c in &self.rules {
            if !c.rule.scope.matches(device_id, app_id) {
                continue;
            }
            for host in &c.rule.routed_hosts {
                if !seen.contains_key(host) {
                    seen.insert(host.clone(), true);
                    hosts.push(host.clone());
                }
            }
        }
        hosts.sort();
        hosts
    }

    /// diagnostic is why an enabled rule can't fire (a pattern that doesn't compile, a missing
    /// body), "" when nothing is wrong with it.
    pub fn diagnostic(&self, rule_id: &str) -> String {
        self.diagnostics.get(&cw_go_upper(rule_id)).cloned().unwrap_or_default()
    }
}

/// host_filter_applies is OverrideHostFilter.applies: the MITM proxy of a device filters by
/// routed host; This Mac's Chrome capture, also mitmProxy, does not.
pub fn host_filter_applies(tr: Transport, device_id: &str) -> bool {
    tr == TRANSPORT_MITM_PROXY && device_id != "mac"
}

/// host_filter_allows is OverrideHostFilter.allows once the filter applies: a rule with no
/// routed hosts fires on every host.
pub fn host_filter_allows(routed: &[String], host: &str) -> bool {
    if routed.is_empty() {
        return true;
    }
    let want = normalize_filter_host(host);
    for h in routed {
        if normalize_filter_host(h) == want {
            return true;
        }
    }
    false
}

/// normalize_filter_host is OverrideHostFilter.normalize: lowercase, without a ":port". An IPv6
/// literal keeps its colons; only the bracketed form loses its port and brackets.
pub fn normalize_filter_host(host: &str) -> String {
    let mut h = cw_go_lower(host.trim());
    if h.starts_with('[')
        && let Some(end) = h.find(']')
        && end > 0
    {
        return h[1..end].to_string();
    }
    if h.matches(':').count() == 1
        && let Some(colon) = h.find(':')
    {
        h.truncate(colon);
    }
    h
}

/// rule_matches compiles r as if it were enabled and matches it against the request, false when
/// the pattern doesn't compile or the URL isn't HTTP(S). For the editor's match preview.
pub fn rule_matches(r: &OverrideRule, url: &str, method: &str) -> bool {
    let (compiled, diagnostic) = compile_rule(r);
    let facts = url_facts_of(url);
    match facts {
        Some(facts) if diagnostic.is_empty() => compiled.matches(&facts, method),
        _ => false,
    }
}

/// pattern_error is OverrideEditorSheet.patternError: why the pattern can't be saved, "" when it
/// compiles. An empty pattern is not an error here. For a regex the text is Go's regexp error,
/// where the app shows NSRegularExpression's; see compile_rule for patterns only Go refuses.
pub fn pattern_error(m: &RuleMatcher) -> String {
    if m.pattern.is_empty() {
        return String::new();
    }
    if m.kind == "regex" {
        // compile fails with Go's error text for a pattern Go refuses.
        if let Err(err) = go_regex::compile(&anchor_regex(&m.pattern)) {
            return err.to_string();
        }
        return String::new();
    }
    if compile_glob(&m.pattern).is_none() {
        return "This pattern isn't valid.".to_string();
    }
    String::new()
}

/// regex_may_need_icu reports whether a regex fails to compile here for using syntax RE2 lacks
/// and ICU has (lookaround, backreferences, possessive quantifiers, repeat counts over 1000), so
/// the app and the daemon may well accept it. False for a pattern that compiles.
pub fn regex_may_need_icu(pattern: &str) -> bool {
    use go_regex::GoRegexErrorCode;
    let Some(code) = go_regex::error_code(&anchor_regex(pattern)) else {
        return false;
    };
    matches!(
        code,
        GoRegexErrorCode::ErrInvalidPerlOp
            | GoRegexErrorCode::ErrInvalidEscape
            | GoRegexErrorCode::ErrInvalidRepeatOp
            | GoRegexErrorCode::ErrInvalidRepeatSize
            | GoRegexErrorCode::ErrInvalidNamedCapture
    )
}

/// literal_host is OverrideMatching.literalHost(ofPattern:): the hostname a pattern names, in
/// lowercase, None when the host is empty or wildcarded.
pub fn literal_host(pattern: &str) -> Option<String> {
    let mut body = pattern.trim();
    if let Some((_, after)) = body.split_once("://") {
        body = after;
    }
    let host_part = body.split_once('/').map_or(body, |(before, _)| before);
    let mut host = host_part;
    for part in host_part.split(':') {
        if !part.is_empty() {
            host = part;
            break;
        }
    }
    if host.is_empty() || host.contains('*') {
        return None;
    }
    Some(cw_go_lower(host))
}

/// derived_routed_hosts is the routed hosts a matcher implies: the glob's literal host, or none
/// for a wildcarded host or any regex. None makes the editor ask, so nothing is ever routed
/// wholesale.
pub fn derived_routed_hosts(m: &RuleMatcher) -> Vec<String> {
    if m.kind == "regex" {
        return Vec::new();
    }
    if let Some(host) = literal_host(&m.pattern) {
        return vec![host];
    }
    Vec::new()
}

/// generalize_pattern is OverrideMatching.generalize: path segments that look like an id (all
/// digits, a UUID, a long token of letters and digits) become "*".
pub fn generalize_pattern(pattern: &str) -> String {
    let Some((origin, rest)) = pattern.split_once("://") else {
        return pattern.to_string();
    };
    let Some(slash) = rest.find('/') else {
        return pattern.to_string();
    };
    let segments: Vec<String> = rest[slash..]
        .split('/')
        .map(|segment| if looks_like_id(segment) { "*".to_string() } else { segment.to_string() })
        .collect();
    format!("{origin}://{}{}", &rest[..slash], segments.join("/"))
}

pub fn looks_like_id(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let runes: Vec<char> = s.chars().collect();
    let (mut all_numbers, mut all_hex, mut all_token) = (true, true, true);
    let (mut has_number, mut has_letter) = (false, false);
    for &r in &runes {
        let (number, letter) = (ovr_is_number(r), ovr_is_letter(r));
        has_number = has_number || number;
        has_letter = has_letter || letter;
        all_numbers = all_numbers && number;
        all_hex = all_hex && r.is_ascii() && is_hex_byte(r as u8);
        all_token = all_token && (number || letter || r == '-' || r == '_');
    }
    if all_numbers || is_uuid(s) || (runes.len() == 32 && all_hex) {
        return true;
    }
    // A long opaque token (an id, a hash) with both letters and digits.
    runes.len() >= 16 && has_number && has_letter && all_token
}

/// InterceptSkip is why no rule was applied (InterceptSkipReason). The zero value is no reason:
/// the rule runs.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct InterceptSkip {
    /// "", "masterOff", "transportUnsupported", "transportNotArmed", "noRuleMatched"
    pub kind: String,
    pub transport: Transport,
    /// the capabilities the transport lacks, for transportUnsupported
    pub missing: i64,
    /// the transport's own words, for transportNotArmed
    pub detail: String,
}

impl InterceptSkip {
    /// message is InterceptSkipReason.message.
    pub fn message(&self) -> String {
        match self.kind.as_str() {
            "masterOff" => "Overrides are paused.".to_string(),
            "transportUnsupported" => {
                if self.missing & CAP_BODIES != 0 {
                    return format!(
                        "This rule needs response bodies, which {} capture doesn't provide.",
                        self.transport.label()
                    );
                }
                if self.missing & CAP_MAP_REMOTE != 0 {
                    return format!(
                        "Redirecting to another origin isn't supported by {} capture.",
                        self.transport.label()
                    );
                }
                format!("This rule can't run in {} capture.", self.transport.label())
            }
            "transportNotArmed" => self.detail.clone(),
            "noRuleMatched" => "No override matched this request.".to_string(),
            _ => String::new(),
        }
    }
}

/// RuleDecision is what the clamp decided for a matching rule (InterceptDecision without the
/// response itself): action is "proceed", "respond" or "edit".
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct RuleDecision {
    pub action: String,
    pub delay: Duration,
    pub rule_id: String,
}

/// decide_rule is OverrideMatching.decide, the one place a rule is clamped to what a capture can
/// do. r is the rule that matched, None when none did.
pub fn decide_rule(
    r: Option<&OverrideRule>,
    t: Transport,
    capabilities: i64,
    master_enabled: bool,
) -> (RuleDecision, InterceptSkip) {
    let proceed = RuleDecision { action: "proceed".to_string(), ..Default::default() };
    if !master_enabled {
        return (proceed, InterceptSkip { kind: "masterOff".to_string(), ..Default::default() });
    }
    let Some(r) = r.filter(|r| r.enabled) else {
        return (proceed, InterceptSkip { kind: "noRuleMatched".to_string(), ..Default::default() });
    };
    let missing = r.action.required_capabilities() & !capabilities;
    if missing != 0 {
        return (
            proceed,
            InterceptSkip {
                kind: "transportUnsupported".to_string(),
                transport: t,
                missing,
                ..Default::default()
            },
        );
    }
    let mut delay = Duration::ZERO;
    if capabilities & CAP_DELAY != 0 && r.delay_millis > 0 {
        delay = Duration::from_millis(r.delay_millis as u64);
    }
    match r.action.kind.as_str() {
        "editResponse" => {
            return (
                RuleDecision { action: "edit".to_string(), delay, rule_id: r.id.clone() },
                InterceptSkip::default(),
            );
        }
        "mapRemote" => {
            // Modelled but not executable yet, even on a transport that declares the capability.
            return (
                proceed,
                InterceptSkip {
                    kind: "transportUnsupported".to_string(),
                    transport: t,
                    missing: CAP_MAP_REMOTE,
                    ..Default::default()
                },
            );
        }
        _ => {}
    }
    (RuleDecision { action: "respond".to_string(), delay, rule_id: r.id.clone() }, InterceptSkip::default())
}

/// skip_reason is why a matching rule can't run on a capture, "" when it can
/// (OverrideMatching.decide + InterceptSkipReason.message).
pub fn skip_reason(r: &OverrideRule, t: Transport, capabilities: i64, master_enabled: bool) -> String {
    let (_, skip) = decide_rule(Some(r), t, capabilities, master_enabled);
    skip.message()
}

/// row_gate_reason is OverrideRowGate.unavailableReason, "" when a row can be overridden.
/// running is whether a capture source is running, and arming what its transport last reported.
pub fn row_gate_reason(t: Transport, txn: &NetTransaction, running: bool, arming: &ArmingState) -> String {
    row_gate(t, arming, running, true, &txn.url, &txn.http_stack)
}

/// row_gate answers whether a captured row can seed a rule, not whether the rule would fire now:
/// only reasons that make the row itself unusable belong here. http_stack is consulted for the
/// Android agent alone, and "" is an unknown stack, which never blocks.
pub fn row_gate(
    t: Transport,
    arming: &ArmingState,
    running: bool,
    overrides_available: bool,
    url: &str,
    http_stack: &str,
) -> String {
    if !overrides_available {
        return "Response overrides aren't available.".to_string();
    }
    // Companion flow-metadata rows are "host:port": no method, path or body to override.
    if url_facts_of(url).is_none() {
        return "This row is flow metadata, not an HTTP request.".to_string();
    }
    if t == TRANSPORT_COMPANION_METADATA {
        return "Overrides apply to in-process agent capture. Companion capture will follow.".to_string();
    }
    if t == TRANSPORT_ANDROID_AGENT && !http_stack.is_empty() && http_stack != "okhttp3" {
        return format!(
            "This request came from {}, not okhttp3 — Jaca can't divert it.",
            stack_label(http_stack)
        );
    }
    // Arming states only mean something while a source runs: with capture stopped, idle is no
    // reason to refuse a rule.
    if running && arming.state == "detached" {
        return arming.blocked_message();
    }
    String::new()
}

/// RoutedHostsSync keeps a rule's routed hosts in step with its pattern while it is edited
/// (RoutedHostsSync.State). hosts is the set in the hosts field; is_derived says it came from
/// the pattern and not from the user. A derived set is replaced or dropped when the pattern
/// changes; a typed one is only replaced by a pattern that names a host.
///
/// The three operations: initial_routed_hosts when a rule opens, after_matcher_change when the
/// pattern or the glob/regex choice changes, routed_hosts_after_user_edit when the user types
/// hosts.
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct RoutedHostsSync {
    pub hosts: Vec<String>,
    pub is_derived: bool,
}

/// initial_routed_hosts is how a rule opens: derived only if its saved hosts are exactly what
/// its pattern implies.
pub fn initial_routed_hosts(hosts: &[String], derived: &[String]) -> RoutedHostsSync {
    RoutedHostsSync {
        hosts: hosts.to_vec(),
        is_derived: !derived.is_empty() && same_string_set(hosts, derived),
    }
}

impl RoutedHostsSync {
    /// after_matcher_change takes what the new matcher implies (derived_routed_hosts). A pattern
    /// that names a host sets the hosts. One that doesn't drops hosts derived from an earlier
    /// pattern, which are stale, and keeps hosts the user typed.
    pub fn after_matcher_change(&self, derived: &[String]) -> RoutedHostsSync {
        if !derived.is_empty() {
            return RoutedHostsSync { hosts: derived.to_vec(), is_derived: true };
        }
        if !self.is_derived {
            return self.clone();
        }
        RoutedHostsSync::default()
    }
}

/// routed_hosts_after_user_edit is the state once the user typed into the hosts field: the set is
/// theirs from then on.
pub fn routed_hosts_after_user_edit(hosts: &[String]) -> RoutedHostsSync {
    RoutedHostsSync { hosts: hosts.to_vec(), is_derived: false }
}

pub fn same_string_set(a: &[String], b: &[String]) -> bool {
    let mut set: HashMap<&str, bool> = HashMap::new();
    for s in a {
        set.insert(s, true);
    }
    let mut other: HashMap<&str, bool> = HashMap::new();
    for s in b {
        if !set.contains_key(s.as_str()) {
            return false;
        }
        other.insert(s, true);
    }
    set.len() == other.len()
}

/// ovr_is_number is unicode.IsNumber: the Unicode category N.
pub(crate) fn ovr_is_number(c: char) -> bool {
    in_ovr_ranges(OVR_NUMBER_RANGES, c)
}

/// ovr_is_letter is unicode.IsLetter: the Unicode category L.
pub(crate) fn ovr_is_letter(c: char) -> bool {
    in_ovr_ranges(OVR_LETTER_RANGES, c)
}

// The tables come from Go's unicode package, so a letter new in the Unicode version Go ships
// counts as one here too. regex-syntax carries an older Unicode version.
include!("overridematch_unicode.rs");

fn in_ovr_ranges(ranges: &[(u32, u32)], c: char) -> bool {
    let r = c as u32;
    ranges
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
