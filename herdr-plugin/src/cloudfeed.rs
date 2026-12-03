//! Port of cloudfeed.go.
//!
//! The client side of one Cloud Logging session, with no I/O: the caller subscribes, makes the
//! calls and hands the results in. It ports the gap handling of RemoteCloudFeed
//! (Sources/Model/Daemon/RemoteCloudFeed.swift) and the scrollback, instant search and SQL
//! mapping of CloudLogSession (Sources/Model/CloudLogSession.swift).

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::Rc;

use crate::*;

/// CLOUD_FEED_DEFAULT_LIMIT is CloudLogSession's ringCap, used when a feed is made without a
/// limit.
pub const CLOUD_FEED_DEFAULT_LIMIT: i64 = 500_000;

/// CloudFeed holds a session's loaded entries in display order (oldest first, seqs ascending)
/// and keeps them free of gaps and duplicates.
///
/// How the caller drives it:
///   - cloud.entries.<id> event: apply.
///   - cloud.older.<id> event: prepend.
///   - cloud.sessions.open returned: opened(info.existed), then a backfill with the pair below.
///   - events.dropped for the entries topic, and the backfill after an open: begin_resync, call
///     cloud.sessions.range with the afterSeq it returns (leaving afterSeq out when has_seq is
///     false), then finish_resync with the result, or with an empty list when the call failed.
///     Every begin_resync needs its finish_resync, since live batches are held until the last
///     one.
///   - the user cleared the view or restarted the query: reset.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CloudFeed {
    /// Shared with the viewer's visible list, so an entry's payload is held once.
    pub list: Vec<Rc<CloudEntry>>,
    pub limit: i64,
    /// last_seq is the newest live seq delivered; live batches and ranges at or below it are
    /// duplicates. has_seq is false until something was delivered.
    pub last_seq: u64,
    pub has_seq: bool,
    /// history is whether anything arrived from the daemon's current session, even if the view
    /// was cleared since.
    pub history: bool,
    /// resyncs counts the range calls in flight. While it is above zero live batches wait in
    /// held, so last_seq can't move past a gap before the entries that fill it arrive.
    pub resyncs: i64,
    pub held: Vec<Vec<CloudEntry>>,
    pub trimmed: i64,
}

/// new_cloud_feed makes an empty feed that keeps at most limit entries. A limit below 1 is the
/// app's 500,000.
pub fn new_cloud_feed(limit: i64) -> CloudFeed {
    let mut limit = limit;
    if limit < 1 {
        limit = CLOUD_FEED_DEFAULT_LIMIT;
    }
    CloudFeed { limit, ..Default::default() }
}

impl CloudFeed {
    /// entries is the loaded entries, oldest first. The slice is the feed's own: read it, and
    /// don't keep it across a call that adds entries.
    pub fn entries(&self) -> &[Rc<CloudEntry>] {
        &self.list
    }

    /// apply takes a live batch. Entries at or below the newest seq delivered are skipped. During
    /// a resync the batch is held and 0 is returned; finish_resync delivers it. Returns the
    /// entries added.
    pub fn apply(&mut self, batch: Vec<CloudEntry>) -> i64 {
        if self.resyncs > 0 {
            self.held.push(batch);
            return 0;
        }
        self.deliver(batch)
    }

    /// deliver is RemoteCloudFeed.deliver followed by CloudLogSession.append: the entries newer
    /// than last_seq go on the end, and what is over the limit comes off the front. Returns the
    /// entries added.
    pub fn deliver(&mut self, batch: Vec<CloudEntry>) -> i64 {
        let mut added = 0;
        for e in batch {
            if self.has_seq && e.seq <= self.last_seq {
                continue;
            }
            (self.last_seq, self.has_seq) = (e.seq, true);
            self.list.push(Rc::new(e));
            added += 1;
        }
        if added > 0 {
            self.history = true;
        }
        let over = self.list.len() as i64 - self.limit;
        if over > 0 {
            self.list.drain(..(over as usize).min(self.list.len()));
            self.trimmed += over;
        }
        added
    }

    /// prepend takes a page of older entries, oldest first, and puts it before everything
    /// loaded. Entries whose seq is already loaded, or repeated in the page, are skipped.
    /// Returns the entries added.
    ///
    /// The limit is not applied here, as in the app: trimming comes off the front, so it would
    /// drop the page that was just asked for. The next live batch trims.
    pub fn prepend(&mut self, page: Vec<CloudEntry>) -> i64 {
        if page.is_empty() {
            return 0;
        }
        let mut loaded: HashSet<u64> = HashSet::with_capacity(self.list.len() + page.len());
        for e in &self.list {
            loaded.insert(e.seq);
        }
        let mut fresh: Vec<Rc<CloudEntry>> = Vec::with_capacity(page.len() + self.list.len());
        for e in page {
            if loaded.insert(e.seq) {
                fresh.push(Rc::new(e));
            }
        }
        let added = fresh.len() as i64;
        if added > 0 {
            fresh.append(&mut self.list);
            self.list = fresh;
        }
        added
    }

    /// begin_resync starts filling a gap: live batches are held from now on. It returns the seq
    /// to pass as cloud.sessions.range's afterSeq; has_seq is false when nothing was delivered
    /// yet, and the call then takes the whole replay. Returns (after_seq, has_seq).
    ///
    /// A second drop during a resync begins another one. The held batches are released only
    /// when each has finished.
    pub fn begin_resync(&mut self) -> (u64, bool) {
        self.resyncs += 1;
        (self.last_seq, self.has_seq)
    }

    /// finish_resync delivers the range a resync fetched (empty when the call failed) and, once
    /// no other resync is in flight, the batches held meanwhile. Both are de-duplicated by seq,
    /// so their overlap is harmless. It returns the entries added in all.
    pub fn finish_resync(&mut self, got: Vec<CloudEntry>) -> i64 {
        let mut added = self.deliver(got);
        if self.resyncs > 0 {
            self.resyncs -= 1;
        }
        if self.resyncs > 0 {
            return added;
        }
        let held = std::mem::take(&mut self.held);
        for batch in held {
            added += self.deliver(batch);
        }
        added
    }

    /// reset empties the view: the user cleared it, or the query changed and the stream
    /// restarts. last_seq stays, since live seqs keep rising across a reset and a range racing
    /// it must not hand back the entries just cleared. The caller also sends
    /// cloud.sessions.resetScrollback.
    pub fn reset(&mut self) {
        self.list = Vec::new();
        self.trimmed = 0;
    }

    /// restart empties the view and forgets last_seq: the daemon recreated the session, so its
    /// seqs start over and would collide with the old ones. Batches held from the old session
    /// are dropped for the same reason.
    pub fn restart(&mut self) {
        self.reset();
        (self.last_seq, self.has_seq) = (0, false);
        self.history = false;
        self.held = Vec::new();
    }

    /// opened takes the existed flag of a cloud.sessions.open result. When the open created the
    /// session and this feed had entries from an earlier one, the daemon restarted: the feed
    /// restarts and true is returned, so the caller can drop what it derived from the old
    /// entries.
    pub fn opened(&mut self, existed: bool) -> bool {
        if existed || !self.history {
            return false;
        }
        self.restart();
        true
    }

    /// dropped is how many entries the limit trimmed off the front since the last reset.
    pub fn dropped(&self) -> i64 {
        self.trimmed
    }
}

/// cloud_entry_matches is CloudLogSession.matches: the instant search over one loaded entry. The
/// text is looked for, ignoring case, in the message, the log id, the severity's API name and
/// the label keys and values. An empty search matches everything.
pub fn cloud_entry_matches(e: &CloudEntry, search: &str) -> bool {
    if search.is_empty() {
        return true;
    }
    entry_contains_fold(e, &cw_go_lower(search))
}

pub fn entry_contains_fold(e: &CloudEntry, lowered: &str) -> bool {
    if contains_fold(&e.message, lowered)
        || contains_fold(&e.log_id, lowered)
        || contains_fold(&severity_name(e.severity), lowered)
    {
        return true;
    }
    for (key, value) in &e.labels {
        if contains_fold(key, lowered) || contains_fold(value, lowered) {
            return true;
        }
    }
    false
}

pub fn contains_fold(s: &str, lowered: &str) -> bool {
    cw_go_lower(s).contains(lowered)
}

/// search_cloud_entries is the instant search over the loaded entries: the indexes of the ones
/// that match, in order. An empty query matches all of them.
pub fn search_cloud_entries(entries: &[CloudEntry], query: &str) -> Vec<i64> {
    let mut out = Vec::with_capacity(entries.len());
    let lowered = cw_go_lower(query);
    for (i, e) in entries.iter().enumerate() {
        if query.is_empty() || entry_contains_fold(e, &lowered) {
            out.push(i as i64);
        }
    }
    out
}

/// cloud_export_text is CloudLogSession.exportText: the raw JSON of each entry, one after
/// another.
pub fn cloud_export_text<E: Borrow<CloudEntry>>(entries: &[E]) -> String {
    let raws: Vec<&str> = entries.iter().map(|e| e.borrow().raw.as_str()).collect();
    raws.join("\n")
}

/// SqlRow is one row of the SQL mode's list, which shows a query's result in result order.
///
/// A row that resolved to a loaded entry has entry set (the feed's own Rc, shared and not
/// copied, as Go keeps a pointer), text is "" (read the message from entry) and severity is that
/// entry's severity. Any other row is a marker (the app's synthetic entry, drawn
/// as a dim centred divider and not selectable): entry is None, text is the row's text_payload
/// or message column ("" without one) and severity is the level its severity_name column spells,
/// DEFAULT without one. cells is the row as the query returned it, in column order, with "" for
/// NULL.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SqlRow {
    pub entry: Option<Rc<CloudEntry>>,
    pub marker: bool,
    pub text: String,
    pub severity: i64,
    pub cells: Vec<String>,
}

/// SQL_MISSING_ID_COLUMN is the app's message for a result that can't be mapped to the list.
pub const SQL_MISSING_ID_COLUMN: &str = "Your SQL must SELECT an `insert_id` (or `seq`) column so the matching logs can be shown — e.g. SELECT insert_id, … FROM log_entry …";

/// SqlColumns is SqlResultColumns: the columns the list needs, found by name ignoring case.
/// An index is -1 when the result has no such column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SqlColumns {
    pub id: i64,
    pub seq: i64,
    pub message: i64,
    pub severity: i64,
    pub marker: i64,
}

pub fn find_sql_columns(columns: &[String]) -> SqlColumns {
    let find = |names: &[&str]| -> i64 {
        for (i, column) in columns.iter().enumerate() {
            if contains_string(names, &cw_go_lower(column)) {
                return i as i64;
            }
        }
        -1
    };
    SqlColumns {
        id: find(&["insert_id"]),
        seq: find(&["seq"]),
        message: find(&["text_payload", "message"]),
        severity: find(&["severity_name"]),
        marker: find(&["is_marker", "is_synthetic", "marker"]),
    }
}

/// sql_cell reads a column of a row. A missing column, a short row and NULL all read as absent
/// (None).
pub fn sql_cell(row: &[Option<String>], col: i64) -> Option<String> {
    if col < 0 {
        return None;
    }
    row.get(col as usize).cloned().flatten()
}

impl SqlColumns {
    /// is_marker is SqlResultColumns.isMarker: the is_marker-style column is 1, true or yes.
    pub fn is_marker(&self, row: &[Option<String>]) -> bool {
        let v = sql_cell(row, self.marker).unwrap_or_default();
        matches!(cw_go_lower(&v).as_str(), "1" | "true" | "yes")
    }
}

/// SqlEntry is a loaded entry the SQL list can point at: the feed's Rc<CloudEntry> shares itself,
/// and a plain CloudEntry (tests) is wrapped in a new Rc.
pub trait SqlEntry: Borrow<CloudEntry> {
    fn share(&self) -> Rc<CloudEntry>;
}

impl SqlEntry for Rc<CloudEntry> {
    fn share(&self) -> Rc<CloudEntry> {
        Rc::clone(self)
    }
}

impl SqlEntry for CloudEntry {
    fn share(&self) -> Rc<CloudEntry> {
        Rc::new(self.clone())
    }
}

/// map_sql_rows is the SQL mode's list for a query result: map_sql_rows_matching with no search.
/// Returns (rows, problem).
pub fn map_sql_rows(result: &DbResultSet, entries: &[CloudEntry]) -> (Vec<SqlRow>, String) {
    map_sql_rows_matching(result, entries, "")
}

/// map_sql_rows_matching is CloudLogSession.mapSqlRows with the check applySqlResult makes
/// first. Each result row, in order, resolves to a loaded entry by insert_id and then by seq
/// (insert_id first because it survives a restarted stream, where seqs are stamped again). A row
/// flagged by an is_marker column, and a row that resolves to nothing, becomes a marker built
/// from its own columns, so a query can inject dividers. An entry shows once, at its first row.
/// Rows that don't match the instant search are left out.
///
/// problem is the app's message when the result has neither an insert_id nor a seq column, and
/// rows is then empty. Returns (rows, problem).
pub fn map_sql_rows_matching<E: SqlEntry>(
    result: &DbResultSet,
    entries: &[E],
    search: &str,
) -> (Vec<SqlRow>, String) {
    let cols = find_sql_columns(&result.columns);
    if cols.id < 0 && cols.seq < 0 {
        return (Vec::new(), SQL_MISSING_ID_COLUMN.to_string());
    }
    let mut by_id: HashMap<String, i64> = HashMap::with_capacity(entries.len());
    let mut by_seq: HashMap<u64, i64> = HashMap::with_capacity(entries.len());
    for (i, e) in entries.iter().map(Borrow::borrow).enumerate() {
        if !e.insert_id.is_empty() {
            by_id.insert(e.insert_id.clone(), i as i64);
        }
        by_seq.insert(e.seq, i as i64);
    }
    let mut rows = Vec::with_capacity(result.rows.len());
    let mut seen: HashSet<u64> = HashSet::with_capacity(result.rows.len());
    for row in &result.rows {
        let mut index: Option<i64> = None;
        if !cols.is_marker(row) {
            if let Some(id) = sql_cell(row, cols.id)
                && !id.is_empty()
            {
                index = lookup(&by_id, &id);
            }
            if index.is_none()
                && let Some(text) = sql_cell(row, cols.seq)
                && let Some(seq) = parse_uint(&text)
            {
                index = lookup(&by_seq, &seq);
            }
        }
        let cells: Vec<String> = row.iter().map(|cell| cell.clone().unwrap_or_default()).collect();
        if let Some(shared) = index.and_then(|i| usize::try_from(i).ok()).and_then(|i| entries.get(i)) {
            let e: &CloudEntry = shared.borrow();
            if seen.contains(&e.seq) || !cloud_entry_matches(e, search) {
                continue;
            }
            seen.insert(e.seq);
            rows.push(SqlRow {
                entry: Some(shared.share()),
                marker: false,
                text: String::new(),
                severity: e.severity,
                cells,
            });
            continue;
        }
        let text = sql_cell(row, cols.message).unwrap_or_default();
        let name = sql_cell(row, cols.severity).unwrap_or_default();
        let marker = SqlRow { entry: None, marker: true, text, severity: severity_from_name(&name), cells };
        // The search sees a marker as the app's synthetic entry: its message and severity only.
        let synthetic =
            CloudEntry { message: marker.text.clone(), severity: marker.severity, ..Default::default() };
        if !cloud_entry_matches(&synthetic, search) {
            continue;
        }
        rows.push(marker);
    }
    (rows, String::new())
}

/// lookup is a map lookup as Go's comma-ok index: the value, or None when the key is absent.
pub fn lookup<K: Eq + Hash>(m: &HashMap<K, i64>, key: &K) -> Option<i64> {
    m.get(key).copied()
}

/// parse_uint is strconv.ParseUint(text, 10, 64): decimal digits only (no sign), within u64.
fn parse_uint(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}
