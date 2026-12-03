//! Port of cloudquery.go.
//!
//! The pure Cloud Logging query logic, ported from Sources/Core/CloudLogging: severities, the
//! filter builder, log names, time ranges, label ordering, Logs Explorer URLs and the SQL mode's
//! templates. Every user-facing string is the app's.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::*;

/// CLOUD_SEVERITIES is CloudSeverity.allCases: the API's LogSeverity scale, least severe first.
pub const CLOUD_SEVERITIES: &[i64] = &[0, 100, 200, 300, 400, 500, 600, 700, 800];

/// CLOUD_COMMON_SEVERITIES is CloudSeverity.commonLadder: the levels offered as quick picks.
pub const CLOUD_COMMON_SEVERITIES: &[i64] = &[100, 200, 400, 500, 600];

pub static CLOUD_SEVERITY_NAMES: LazyLock<HashMap<i64, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        (0, "DEFAULT"),
        (100, "DEBUG"),
        (200, "INFO"),
        (300, "NOTICE"),
        (400, "WARNING"),
        (500, "ERROR"),
        (600, "CRITICAL"),
        (700, "ALERT"),
        (800, "EMERGENCY"),
    ])
});

pub static CLOUD_SEVERITY_SHORTS: LazyLock<HashMap<i64, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        (0, "·"),
        (100, "D"),
        (200, "I"),
        (300, "N"),
        (400, "W"),
        (500, "E"),
        (600, "C"),
        (700, "A"),
        (800, "!"),
    ])
});

pub fn is_cloud_severity(sev: i64) -> bool {
    CLOUD_SEVERITY_NAMES.contains_key(&sev)
}

/// known_cloud_severity is the level, or DEFAULT for a number that isn't one. The app can't hold
/// such a number: its decoder reads an entry's unknown severity as DEFAULT.
pub fn known_cloud_severity(sev: i64) -> i64 {
    if is_cloud_severity(sev) {
        return sev;
    }
    0
}

/// severity_name is CloudSeverity.apiName: the API's name, as filters and the SQL severity_name
/// column spell it.
pub fn severity_name(sev: i64) -> String {
    CLOUD_SEVERITY_NAMES.get(&known_cloud_severity(sev)).copied().unwrap_or_default().to_string()
}

/// severity_short is CloudSeverity.short: the single-glyph badge of the dense log list.
pub fn severity_short(sev: i64) -> String {
    CLOUD_SEVERITY_SHORTS.get(&known_cloud_severity(sev)).copied().unwrap_or_default().to_string()
}

/// severity_title is CloudSeverity.name: the API name with only its first letter capital
/// ("Error"), which the app uses to name a tab forked on a severity.
pub fn severity_title(sev: i64) -> String {
    let name = severity_name(sev);
    // The names are ASCII, so the first byte is the first letter.
    let (first, rest) = name.split_at(name.len().min(1));
    format!("{first}{}", cw_go_lower(rest))
}

/// severity_from_name is CloudSeverity(apiValue:): the level an API name spells, in any case.
/// A missing or unknown name is DEFAULT.
pub fn severity_from_name(name: &str) -> i64 {
    let upper = cw_go_upper(name);
    for &sev in CLOUD_SEVERITIES {
        if sev != 0 && CLOUD_SEVERITY_NAMES.get(&sev).copied() == Some(upper.as_str()) {
            return sev;
        }
    }
    0
}

/// match_mode_label is CloudMatchMode.label: how the app names a match mode.
pub fn match_mode_label(mode: &str) -> String {
    match mode {
        CLOUD_MATCH_EXACT => "is exactly",
        CLOUD_MATCH_REGEX => "matches regex",
        CLOUD_MATCH_NOT_CONTAINS => "doesn't contain",
        _ => "contains",
    }
    .to_string()
}

/// match_term is CloudMatchMode.term: one filter term for a field (a valid filter left-hand side
/// such as textPayload or labels.foo) and the user's raw value.
pub fn match_term(mode: &str, field: &str, value: &str) -> String {
    match mode {
        CLOUD_MATCH_EXACT => format!("{field}={}", quote_filter_value(value)),
        CLOUD_MATCH_REGEX => format!("{field}=~{}", quote_filter_regex(value)),
        CLOUD_MATCH_NOT_CONTAINS => format!("NOT {field}:{}", quote_filter_value(value)),
        _ => format!("{field}:{}", quote_filter_value(value)),
    }
}

/// quote_filter_value is CloudFilter.quote: the value in double quotes, with \ and " escaped.
pub fn quote_filter_value(value: &str) -> String {
    let escaped = value.replace('\\', "\\\\");
    let escaped = escaped.replace('"', "\\\"");
    format!("\"{escaped}\"")
}

/// quote_filter_regex is CloudFilter.quoteRegex: an RE2 pattern in double quotes. Backslashes
/// are not doubled, since Cloud Logging hands them to RE2 as they are and a doubled \d would
/// match a literal backslash. Only the quote is escaped.
pub fn quote_filter_regex(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\\\""))
}

/// quote_label_key is CloudFilter.quoteKeyIfNeeded: a key is quoted unless it is a bare
/// identifier of letters, digits and underscores.
pub fn quote_label_key(key: &str) -> String {
    if key.is_empty() {
        return quote_filter_value(key);
    }
    if !is_bare_label_key(key) {
        return quote_filter_value(key);
    }
    key.to_string()
}

/// label_field is LabelScope.field: the filter field of a label key in a scope.
pub fn label_field(scope: &str, key: &str) -> String {
    if scope == LABEL_SCOPE_RESOURCE {
        return format!("resource.labels.{}", quote_label_key(key));
    }
    format!("labels.{}", quote_label_key(key))
}

/// group_terms is CloudFilter.group: terms joined with OR or AND, in parentheses only when there
/// is more than one. "" when there are none.
pub fn group_terms(terms: &[String], or: bool) -> String {
    match terms {
        [] => return String::new(),
        [only] => return only.clone(),
        _ => {}
    }
    let sep = if or { " OR " } else { " AND " };
    format!("({})", terms.join(sep))
}

impl CloudQuery {
    /// clauses is CloudLogQuery.clauses: the top-level filter clauses the query contributes, each
    /// already grouped. Conditions without a value (or, for a label, without a key) are skipped.
    pub fn clauses(&self) -> Vec<String> {
        let mut out = Vec::new();

        let mut text_terms = Vec::new();
        for c in &self.text_conditions {
            if !c.value.is_empty() {
                text_terms.push(match_term(
                    &or_default(&c.mode, CLOUD_MATCH_CONTAINS),
                    "textPayload",
                    &c.value,
                ));
            }
        }
        let group = group_terms(&text_terms, self.text_combine_or);
        if !group.is_empty() {
            out.push(group);
        }

        if !self.severity_set.is_empty() {
            let names: Vec<String> = self.severity_set.iter().map(|&sev| severity_name(sev)).collect();
            if let [only] = names.as_slice() {
                out.push(format!("severity={only}"));
            } else {
                out.push(format!("severity=({})", names.join(" OR ")));
            }
        } else if let Some(sev) = self.min_severity
            && known_cloud_severity(sev) != 0
        {
            out.push(format!("severity>={}", severity_name(sev)));
        }

        let mut label_terms = Vec::new();
        for c in &self.label_conditions {
            if !c.key.is_empty() && !c.value.is_empty() {
                label_terms.push(match_term(
                    &or_default(&c.mode, CLOUD_MATCH_EXACT),
                    &label_field(&c.scope, &c.key),
                    &c.value,
                ));
            }
        }
        let group = group_terms(&label_terms, self.label_combine_or);
        if !group.is_empty() {
            out.push(group);
        }
        out
    }

    /// with_label_filter is CloudLogSession.filterByLabel: the query with any condition on this
    /// label replaced by one exact match.
    pub fn with_label_filter(&self, scope: &str, key: &str, value: &str) -> CloudQuery {
        let mut q = self.clone();
        let mut kept: Vec<LabelCondition> = Vec::new();
        for c in &q.label_conditions {
            if c.scope != scope || c.key != key {
                kept.push(c.clone());
            }
        }
        let mut c = new_label_condition();
        (c.scope, c.key, c.value) = (scope.to_string(), key.to_string(), value.to_string());
        kept.push(c);
        q.label_conditions = kept;
        q
    }

    /// or_label_filter is CloudLogSession.orLabel: the query with one more exact match on this
    /// label, and its label conditions OR-ed.
    pub fn or_label_filter(&self, scope: &str, key: &str, value: &str) -> CloudQuery {
        let mut q = self.clone();
        let mut c = new_label_condition();
        (c.scope, c.key, c.value) = (scope.to_string(), key.to_string(), value.to_string());
        q.label_conditions.push(c);
        q.label_combine_or = true;
        q
    }

    /// with_severity_filter is CloudLogSession.filterBySeverity: the query matching only this
    /// level.
    pub fn with_severity_filter(&self, sev: i64) -> CloudQuery {
        let mut q = self.clone();
        q.severity_set = vec![sev];
        q
    }
}

pub fn or_default(s: &str, fallback: &str) -> String {
    if s.is_empty() {
        return fallback.to_string();
    }
    s.to_string()
}

/// build_filter is CloudFilter.build: the AND of the logName clause, the time clause and the
/// query's clauses, any of which may be empty. A non-blank raw_filter is the whole user portion,
/// used as it is in parentheses, with only the time clause AND-ed on.
pub fn build_filter(log_name: &str, time_clause: &str, query: &CloudQuery, raw_filter: &str) -> String {
    let mut clauses = Vec::new();
    if !raw_filter.trim().is_empty() {
        clauses.push(format!("({raw_filter})"));
        if !time_clause.is_empty() {
            clauses.push(time_clause.to_string());
        }
        return clauses.join(" AND ");
    }
    if !log_name.is_empty() {
        clauses.push(format!("logName={}", quote_filter_value(log_name)));
    }
    if !time_clause.is_empty() {
        clauses.push(time_clause.to_string());
    }
    clauses.extend(query.clauses());
    clauses.join(" AND ")
}

/// build_cloud_filter is the filter the daemon's first query runs for cfg when started at now
/// (CloudLogPoller's backfill filter). A live range then polls forward with a moving timestamp
/// clause in place of this one.
pub fn build_cloud_filter(cfg: &CloudStreamConfig, now: GoTime) -> String {
    build_filter(&cfg.log_name, &cfg.time_range.clause(now), &cfg.query, &cfg.raw_filter)
}

/// cloud_filter_without_time is the session's filter with no time clause: what the app shares
/// as a Logs Explorer URL and documents in the generated SQL.
pub fn cloud_filter_without_time(cfg: &CloudStreamConfig) -> String {
    build_filter(&cfg.log_name, "", &cfg.query, &cfg.raw_filter)
}

/// cloud_timestamp is CloudTimestamp.format: RFC 3339 in UTC with milliseconds.
pub fn cloud_timestamp(t: GoTime) -> String {
    wire_date(t)
}

impl CloudTimeRange {
    /// start is CloudTimeRange.start: the first instant of the window.
    pub fn start(&self, now: GoTime) -> GoTime {
        let r = self.normalized();
        if r.minutes > 0 {
            // Go computes -time.Duration(m) * time.Minute in int64 nanoseconds, which wraps.
            let ns = r.minutes.wrapping_neg().wrapping_mul(60_000_000_000);
            return now.checked_add_signed(chrono::TimeDelta::nanoseconds(ns)).unwrap_or_else(go_zero_time);
        }
        r.start
    }

    /// clause is CloudTimeRange.clause: the timestamp filter of the first query.
    pub fn clause(&self, now: GoTime) -> String {
        let r = self.normalized();
        if r.minutes > 0 {
            return format!("timestamp>=\"{}\"", cloud_timestamp(r.start(now)));
        }
        format!("timestamp>=\"{}\" AND timestamp<=\"{}\"", cloud_timestamp(r.start), cloud_timestamp(r.end))
    }

    /// label is CloudTimeRange.label: the preset's label, else whole days, hours or minutes.
    pub fn label(&self) -> String {
        let r = self.normalized();
        if r.minutes <= 0 {
            return "Custom range".to_string();
        }
        for preset in CLOUD_TIME_PRESETS.iter() {
            if preset.minutes == r.minutes {
                return preset.label.clone();
            }
        }
        if r.minutes % 1440 == 0 {
            return format!("Last {}d", r.minutes / 1440);
        }
        if r.minutes % 60 == 0 {
            return format!("Last {}h", r.minutes / 60);
        }
        format!("Last {}m", r.minutes)
    }
}

/// CloudTimePreset is one of the relative ranges the app's toolbar offers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudTimePreset {
    pub label: String,
    pub minutes: i64,
}

/// CLOUD_TIME_PRESETS is CloudTimeRange.presets.
pub static CLOUD_TIME_PRESETS: LazyLock<Vec<CloudTimePreset>> = LazyLock::new(|| {
    [
        ("Last 5m", 5),
        ("Last 15m", 15),
        ("Last 1h", 60),
        ("Last 6h", 360),
        ("Last 24h", 1440),
        ("Last 7d", 10080),
    ]
    .into_iter()
    .map(|(label, minutes)| CloudTimePreset { label: label.to_string(), minutes })
    .collect()
});

/// percent_encode_unreserved is addingPercentEncoding with only the RFC 3986 unreserved
/// characters (ASCII letters and digits and "-._~") left as they are. Every other byte of the
/// UTF-8 text becomes %XX.
pub fn percent_encode_unreserved(s: &str) -> String {
    let mut b = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        match c {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => b.push(char::from(c)),
            _ => b.push_str(&format!("%{c:02X}")),
        }
    }
    b
}

/// cloud_log_name_full is CloudLogName.full: projects/<id>/logs/<encoded> from a project id and
/// a log id. A name that is already full is returned unchanged.
pub fn cloud_log_name_full(project_id: &str, short: &str) -> String {
    if short.starts_with("projects/") {
        return short.to_string();
    }
    format!("projects/{project_id}/logs/{}", percent_encode_unreserved(short))
}

/// cloud_log_id is CloudLogName.shortId: the percent-decoded log id after "/logs/" of a full
/// name. A name without "/logs/" is returned unchanged.
pub fn cloud_log_id(full_name: &str) -> String {
    let Some((_, id)) = full_name.split_once("/logs/") else {
        return full_name.to_string();
    };
    percent_decoded(id)
}

/// ordered_label_keys is CloudLabelOrdering.ordered: the detected keys with the favorites first,
/// both groups sorted. A favorite that is no longer detected is left out.
pub fn ordered_label_keys(detected: &[String], favorites: &[String]) -> Vec<String> {
    let favorite: HashSet<&str> = favorites.iter().map(String::as_str).collect();
    let mut pinned = Vec::new();
    let mut rest = Vec::new();
    for key in detected {
        if favorite.contains(key.as_str()) {
            pinned.push(key.clone());
        } else {
            rest.push(key.clone());
        }
    }
    pinned.sort();
    rest.sort();
    pinned.extend(rest);
    pinned
}

/// detect_label_keys is LabelDetector.keys: the distinct entry-label keys of a batch, sorted.
pub fn detect_label_keys(entries: &[CloudEntry]) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut keys = Vec::new();
    for e in entries {
        for key in e.labels.keys() {
            if seen.insert(key.as_str()) {
                keys.push(key.clone());
            }
        }
    }
    keys.sort();
    keys
}

/// merge_label_keys is LabelDetector.merge: newly seen keys merged into a known list. When
/// nothing is new the list comes back as it was, otherwise sorted and without duplicates.
/// Returns (merged, changed).
pub fn merge_label_keys(known: &[String], seen: &[String]) -> (Vec<String>, bool) {
    let mut have: HashSet<&str> = known.iter().map(String::as_str).collect();
    let mut changed = false;
    for key in seen {
        if !have.contains(key.as_str()) {
            changed = true;
        }
    }
    if !changed {
        return (known.to_vec(), false);
    }
    for key in seen {
        have.insert(key.as_str());
    }
    let mut merged: Vec<String> = have.into_iter().map(str::to_string).collect();
    merged.sort();
    (merged, true)
}

pub const CONSOLE_URL_BASE: &str = "https://console.cloud.google.com/logs/query";

/// build_console_url is CloudConsoleURL.build: a shareable Logs Explorer URL for a filter in a
/// project, https://console.cloud.google.com/logs/query;query=<encoded>?project=<id>. A blank
/// filter gives a project link with no query.
pub fn build_console_url(project: &str, filter: &str) -> String {
    let trimmed = filter.trim();
    if trimmed.is_empty() {
        return format!("{CONSOLE_URL_BASE}?project={}", percent_encode_unreserved(project));
    }
    format!(
        "{CONSOLE_URL_BASE};query={}?project={}",
        percent_encode_unreserved(trimmed),
        percent_encode_unreserved(project)
    )
}

/// parse_console_url is CloudConsoleURL.parse: the project and the percent-decoded filter of a
/// pasted Logs Explorer URL, each "" when the URL has none. The filter is read from the matrix
/// parameter (…/logs/query;query=ENC;other=…), else from an ordinary query parameter.
/// Returns (project, query).
pub fn parse_console_url(text: &str) -> (String, String) {
    let mut project = String::new();
    let mut query = String::new();
    let (path_part, query_part) = text.split_once('?').unwrap_or((text, ""));
    for kv in query_part.split('&') {
        let kv = kv.trim_start_matches('=');
        let Some((name, value)) = kv.split_once('=') else { continue };
        if value.is_empty() {
            continue;
        }
        match name {
            "project" => project = percent_decoded_or_empty(value),
            "query" if query.is_empty() => query = percent_decoded_or_empty(value),
            _ => {}
        }
    }
    if let Some((_, after)) = path_part.split_once("query=") {
        let raw = after.split_once(';').map_or(after, |(raw, _)| raw);
        let decoded = percent_decoded_or_empty(raw);
        if !decoded.is_empty() {
            query = decoded;
        }
    }
    (project, query)
}

/// percent_decoded_or_empty is String.removingPercentEncoding with "" for text that can't be
/// decoded, where Swift gives nil.
pub fn percent_decoded_or_empty(s: &str) -> String {
    match go_url::path_unescape_bytes(s).map(String::from_utf8) {
        Ok(Ok(decoded)) => decoded,
        _ => String::new(),
    }
}

/// looks_like_console_url is CloudConsoleURL.looksLikeConsoleURL.
pub fn looks_like_console_url(s: &str) -> bool {
    s.contains("console.cloud.google.com/logs")
}

/// cloud_console_url is CloudLogSession.consoleURL: the Logs Explorer URL of a session's filter.
pub fn cloud_console_url(cfg: &CloudStreamConfig) -> String {
    build_console_url(&cfg.project_id, &cloud_filter_without_time(cfg))
}

/// cloud_subtitle is CloudLogSession.subtitle: the project's title, the log id (or "URL filter"
/// for a raw filter), the time range, and "SQL" while a SQL result drives the list or
/// "filtered" when the structured query narrows the stream.
pub fn cloud_subtitle(project_title: &str, cfg: &CloudStreamConfig, sql_active: bool) -> String {
    let mut parts = vec![project_title.to_string()];
    if !cfg.raw_filter.is_empty() {
        parts.push("URL filter".to_string());
    } else if !cfg.log_name.is_empty() {
        parts.push(cloud_log_id(&cfg.log_name));
    }
    parts.push(cfg.time_range.label());
    if sql_active {
        parts.push("SQL".to_string());
    } else if cfg.raw_filter.is_empty() && !cfg.query.is_empty() {
        parts.push("filtered".to_string());
    }
    parts.join(" · ")
}

/// CloudFork mirrors CloudSessionFork: the starting query (or raw filter) and the suggested tab
/// name of a session forked from another.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudFork {
    pub query: CloudQuery,
    pub raw_filter: String,
    pub name: String,
}

/// fork_adding_label is CloudLogSession.forkAddingLabel: a new session that keeps cfg's filter
/// and adds an exact label match. A raw filter gets the term AND-ed on; a structured query gets
/// the condition, replacing any on the same label.
pub fn fork_adding_label(cfg: &CloudStreamConfig, scope: &str, key: &str, value: &str) -> CloudFork {
    let name = short_fork_name(&format!("{key}={value}"));
    if !cfg.raw_filter.trim_matches([' ', '\t']).is_empty() {
        let term = format!("{}={}", label_field(scope, key), quote_filter_value(value));
        return CloudFork {
            query: new_cloud_query(),
            raw_filter: format!("({}) AND {term}", cfg.raw_filter),
            name,
        };
    }
    CloudFork { query: cfg.query.with_label_filter(scope, key, value), raw_filter: String::new(), name }
}

/// fork_adding_severity is CloudLogSession.forkAddingSeverity.
pub fn fork_adding_severity(cfg: &CloudStreamConfig, sev: i64) -> CloudFork {
    let name = severity_title(sev);
    if !cfg.raw_filter.trim_matches([' ', '\t']).is_empty() {
        return CloudFork {
            query: new_cloud_query(),
            raw_filter: format!("({}) AND severity={}", cfg.raw_filter, severity_name(sev)),
            name,
        };
    }
    CloudFork { query: cfg.query.with_severity_filter(sev), raw_filter: String::new(), name }
}

/// short_fork_name is CloudLogSession.shortName: a tab name cut to 28 characters and an
/// ellipsis.
pub fn short_fork_name(s: &str) -> String {
    let rs: Vec<char> = s.chars().collect();
    if rs.len() > 28 {
        return rs.iter().take(28).collect::<String>() + "…";
    }
    s.to_string()
}

// The SQL mode's built-in snippets (CloudSqlTemplates).
pub const CLOUD_SQL_RECENT: &str = concat!(
    "SELECT insert_id, seq, datetime(ts, 'unixepoch', 'localtime') AS time, severity_name, log_id, text_payload\n",
    "FROM log_entry\n",
    "ORDER BY seq DESC\n",
    "LIMIT 1000;",
);

pub const CLOUD_SQL_ERRORS_ONLY: &str = concat!(
    "SELECT insert_id, seq, datetime(ts, 'unixepoch', 'localtime') AS time, severity_name, text_payload\n",
    "FROM log_entry\n",
    "WHERE severity >= 500          -- ERROR and above\n",
    "ORDER BY seq DESC\n",
    "LIMIT 500;",
);

pub const CLOUD_SQL_UNIQUE_PER_LABEL: &str = concat!(
    "-- One log per unique label: a single (latest) row for each distinct value of a label —\n",
    "-- e.g. one line per user_id. Replace `user_id` with your label key (see the Labels menu).\n",
    "-- MAX(seq) makes the shown row the most recent one for that value.\n",
    "SELECT insert_id, MAX(seq) AS seq, datetime(ts, 'unixepoch', 'localtime') AS time,\n",
    "       severity_name, log_id, text_payload,\n",
    "       json_extract(labels_json, '$.user_id') AS label_value\n",
    "FROM log_entry\n",
    "GROUP BY label_value\n",
    "HAVING label_value IS NOT NULL          -- drop rows that don't carry this label\n",
    "ORDER BY label_value;",
);

pub const CLOUD_SQL_FLOW_WINDOW: &str = concat!(
    "-- Flow window (req 14): keep only rows inside a START…END bracket, with a divider per window.\n",
    "-- Edit the two LIKE patterns to your flow's start/end markers, then Run.\n",
    "WITH marked AS (\n",
    "  SELECT *,\n",
    "    MAX(CASE WHEN text_payload LIKE '%START%' THEN seq END) OVER (ORDER BY seq) AS last_start,\n",
    "    MAX(CASE WHEN text_payload LIKE '%END%'   THEN seq END) OVER (ORDER BY seq) AS last_end\n",
    "  FROM log_entry\n",
    "),\n",
    "flow AS (\n",
    "  SELECT * FROM marked\n",
    "  WHERE last_start IS NOT NULL\n",
    "    AND (last_end IS NULL OR last_end < last_start)   -- inside an open START…END bracket\n",
    ")\n",
    "SELECT insert_id, seq, datetime(ts, 'unixepoch', 'localtime') AS time, severity_name, text_payload, 0 AS is_marker\n",
    "FROM flow\n",
    "UNION ALL\n",
    "-- one synthetic divider per window (is_marker = 1 → drawn as a divider, not a log line)\n",
    "SELECT '', last_start, NULL, 'NOTICE', '──────────  window  ──────────', 1\n",
    "FROM flow\n",
    "GROUP BY last_start\n",
    "ORDER BY seq, is_marker DESC;",
);

/// BUILTIN_SQL_TEMPLATES is CloudSqlTemplates.all, in the app's order. They have no id: they are
/// not saved templates and can't be deleted.
pub static BUILTIN_SQL_TEMPLATES: LazyLock<Vec<CloudSqlTemplate>> = LazyLock::new(|| {
    [
        ("Recent 1000", CLOUD_SQL_RECENT),
        ("Errors only", CLOUD_SQL_ERRORS_ONLY),
        ("One log per unique label", CLOUD_SQL_UNIQUE_PER_LABEL),
        ("Flow window (START…END)", CLOUD_SQL_FLOW_WINDOW),
    ]
    .into_iter()
    .map(|(name, sql)| CloudSqlTemplate { id: String::new(), name: name.to_string(), sql: sql.to_string() })
    .collect()
});

/// generated_cloud_sql is CloudLogSession.generatedSQL: the SQL the app starts the SQL mode with,
/// which selects the captured rows and documents the session's filter in its first comment.
pub fn generated_cloud_sql(cfg: &CloudStreamConfig) -> String {
    let mut server_filter = cloud_filter_without_time(cfg);
    if server_filter.is_empty() {
        server_filter = "(all logs)".to_string();
    }
    [
        format!("-- Level 1 (Cloud Logging filter, fetched live): {server_filter}"),
        "-- Level 2 (SQL filter): keep `insert_id`; the matching rows show in the list, in this order.".to_string(),
        "SELECT insert_id, seq, datetime(ts, 'unixepoch', 'localtime') AS time, severity_name, log_id, text_payload".to_string(),
        "FROM log_entry".to_string(),
        "ORDER BY seq DESC".to_string(),
        "LIMIT 1000;".to_string(),
    ]
    .join("\n")
}

/// sql_is_read_only is DatabaseService.isReadOnly: whether the statement, after its leading
/// comments, starts with SELECT, WITH, PRAGMA or EXPLAIN. The daemon checks again.
pub fn sql_is_read_only(sql: &str) -> bool {
    let t = cw_go_lower(&strip_leading_sql_comments(sql));
    for keyword in ["select", "with", "pragma", "explain"] {
        if t.starts_with(keyword) {
            return true;
        }
    }
    false
}

/// strip_leading_sql_comments is DatabaseService.stripLeadingComments: the statement without its
/// leading whitespace, "-- line" comments and "/* block */" comments.
pub fn strip_leading_sql_comments(sql: &str) -> String {
    let mut s = sql;
    loop {
        let before = s;
        s = s.trim_start_matches([' ', '\t', '\n', '\r']);
        if s.starts_with("--") {
            s = s.split_once('\n').map_or("", |(_, after)| after);
        } else if s.starts_with("/*") {
            s = s.split_once("*/").map_or("", |(_, after)| after);
        }
        if s == before {
            return s.to_string();
        }
    }
}

/// sql_run_problem is the check CloudLogSession.runSQL makes before it sends a query: the app's
/// message when the session has captured nothing yet or the statement isn't read-only, ""
/// when the query can run. has_data is the stream state's has_data.
pub fn sql_run_problem(sql: &str, has_data: bool) -> String {
    if !has_data {
        return "No data captured yet — start the session first.".to_string();
    }
    if !sql_is_read_only(sql) {
        return "Only read-only queries are allowed (SELECT / WITH / PRAGMA / EXPLAIN).".to_string();
    }
    String::new()
}

/// is_bare_label_key reports whether every rune of key is a letter, a number or '_', as Go's
/// unicode.IsLetter and unicode.IsNumber decide it. The helpers use Go's Unicode tables, which
/// are newer than the tables in regex-syntax.
fn is_bare_label_key(key: &str) -> bool {
    key.chars()
        .all(|r| crate::overridematch::ovr_is_letter(r) || crate::overridematch::ovr_is_number(r) || r == '_')
}

/// cw_go_lower is strings.ToLower: each rune mapped on its own, as Go's unicode.ToLower does
/// (Rust's str::to_lowercase also applies the final-sigma rule and maps U+0130 to two runes).
pub fn cw_go_lower(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(l), None) => l,
                // U+0130 (İ) is the one rune with a longer lowercase; Go maps it to 'i'.
                (Some(l), Some(_)) if c == '\u{130}' => l,
                _ => c,
            }
        })
        .collect()
}

/// cw_go_upper is strings.ToUpper: each rune mapped on its own (Rust's to_uppercase maps "ß" to
/// "SS", Go keeps it).
pub fn cw_go_upper(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut upper = c.to_uppercase();
            match (upper.next(), upper.next()) {
                (Some(u), None) => u,
                // Go's simple mapping gives one rune for the Greek runes with ypogegrammeni,
                // where the full mapping gives two chars.
                _ => match c as u32 {
                    0x1F80..=0x1F87 | 0x1F90..=0x1F97 | 0x1FA0..=0x1FA7 => {
                        char::from_u32(c as u32 + 8).unwrap_or(c)
                    }
                    0x1FB3 | 0x1FC3 | 0x1FF3 => char::from_u32(c as u32 + 9).unwrap_or(c),
                    _ => c,
                },
            }
        })
        .collect()
}
