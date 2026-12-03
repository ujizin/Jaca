//! Port of projectswire.go.
//!
//! The Projects area's wire types (ProjectsState, Project and ProjectCheckout in
//! Sources/Core/Projects) and the values the app derives from them. Nothing here draws.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

use serde::Deserialize;
use serde::de::{DeserializeOwned, Deserializer};
use serde_json::value::RawValue;

use crate::*;

pub const PROJECTS_TOPIC: &str = "projects.state";

/// WireTime is a date from jacad: ISO-8601, with or without fractional seconds. A value that
/// is missing or can't be read stays zero, which stands for no date.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WireTime {
    pub time: GoTime,
}

impl Default for WireTime {
    fn default() -> Self {
        WireTime { time: go_zero_time() }
    }
}

/// Go's `wireTime.UnmarshalJSON`: a string in RFC3339Nano form is read; anything else (another
/// type, null, a string that is not a date) leaves the zero time and is not an error.
impl<'de> Deserialize<'de> for WireTime {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Read as raw text: serde_json::Value refuses a number that overflows f64 (1e400),
        // which Go's decoder accepts as JSON.
        let raw = Box::<RawValue>::deserialize(d)?;
        if let Ok(text) = serde_json::from_str::<String>(raw.get())
            && let Ok(parsed) = go_time::parse_rfc3339(&text)
        {
            return Ok(WireTime { time: parsed });
        }
        Ok(WireTime::default())
    }
}

/// CheckoutRow mirrors ProjectCheckout: the main working tree or a linked worktree.
///
/// Every field but orphan_kind reads through lenient_field: a field of another type than
/// expected is skipped, as decode_projects_state's lenient does in Go.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CheckoutRow {
    #[serde(rename = "path", deserialize_with = "lenient_field")]
    pub path: String,
    #[serde(rename = "isMain", deserialize_with = "lenient_field")]
    pub is_main: bool,
    #[serde(rename = "branch", deserialize_with = "lenient_field")]
    pub branch: String,
    #[serde(rename = "base", deserialize_with = "lenient_field")]
    pub base: String,
    #[serde(rename = "age", deserialize_with = "lenient_field")]
    pub age: String,
    #[serde(rename = "orphan", deserialize_with = "lenient_field")]
    pub orphan: bool,
    /// The raw JSON of the Swift enum (Go's json.RawMessage); None for null or missing.
    #[serde(rename = "orphanKind")]
    pub orphan_kind: Option<Box<RawValue>>,
    #[serde(rename = "isClaudeManaged", deserialize_with = "lenient_field")]
    pub is_claude_managed: bool,
    #[serde(rename = "hasClaudeSessions", deserialize_with = "lenient_field")]
    pub has_claude_sessions: bool,
    #[serde(rename = "claudeLastActive", deserialize_with = "lenient_time")]
    pub claude_last_active: WireTime,
    #[serde(rename = "lastCommit", deserialize_with = "lenient_time")]
    pub last_commit: WireTime,
    #[serde(rename = "sizeMB", deserialize_with = "lenient_field")]
    pub size_mb: i64,
    #[serde(rename = "cacheMB", deserialize_with = "lenient_field")]
    pub cache_mb: i64,
    #[serde(rename = "sizeComputed", deserialize_with = "lenient_field")]
    pub size_computed: bool,
    #[serde(rename = "cleaning", deserialize_with = "lenient_field")]
    pub cleaning: bool,
    #[serde(rename = "dropped", deserialize_with = "lenient_field")]
    pub dropped: bool,
    #[serde(rename = "removing", deserialize_with = "lenient_field")]
    pub removing: bool,
}

impl CheckoutRow {
    /// name matches ProjectCheckout.name.
    pub fn name(&self) -> String {
        if !self.branch.is_empty() {
            return self.branch.clone();
        }
        if self.is_main {
            return "main checkout".to_string();
        }
        prj_path_base(&self.path)
    }

    pub fn display_path(&self) -> String {
        tilde_path(&self.path)
    }

    /// last_modified is the date a checkout is ordered by: its last commit, else its last Claude
    /// session (ProjectCheckout.lastModified).
    pub fn last_modified(&self) -> GoTime {
        if !is_zero_time(&self.last_commit.time) {
            return self.last_commit.time;
        }
        self.claude_last_active.time
    }

    /// detached reports the orphan kind. OrphanKind is a Swift enum with a synthesized encoding
    /// whose shape is not pinned down ({"detached":{}} or "detached"), so the raw JSON is searched
    /// for the case's name; anything else is the other kind, a branch that is gone.
    pub fn detached(&self) -> bool {
        self.orphan_kind.as_ref().is_some_and(|raw| raw.get().contains("\"detached\""))
    }

    /// type_tag is the row's first tag (ProjectCheckoutRow.typeTag).
    pub fn type_tag(&self) -> String {
        if self.is_main {
            return "folder".to_string();
        }
        "worktree".to_string()
    }

    /// subtitle is the row's second line (ProjectCheckoutRow.subtitle).
    pub fn subtitle(&self, now: GoTime) -> String {
        let mut parts = vec![self.display_path()];
        if self.orphan && self.detached() {
            parts.push("detached HEAD".to_string());
        } else if self.orphan {
            parts.push("branch gone".to_string());
        } else if !self.base.is_empty() {
            parts.push(format!("from {}", self.base));
        }
        if !self.age.is_empty() {
            parts.push(self.age.clone());
        } else if !is_zero_time(&self.claude_last_active.time) {
            parts.push(relative_age(self.claude_last_active.time, now));
        }
        parts.join(" · ")
    }

    /// size_text is the row's size column (ProjectCheckoutRow.sizeText).
    pub fn size_text(&self) -> String {
        if self.cleaning {
            return "cleaning…".to_string();
        }
        if self.size_computed {
            return format_size(self.size_mb);
        }
        "—".to_string()
    }
}

/// ProjectRow mirrors Project: a folder and its checkouts, the main one first.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ProjectRow {
    #[serde(rename = "path", deserialize_with = "lenient_field")]
    pub path: String,
    #[serde(rename = "isGitRepo", deserialize_with = "lenient_field")]
    pub is_git_repo: bool,
    #[serde(rename = "source", deserialize_with = "lenient_field")]
    pub source: String,
    #[serde(rename = "sessionCount", deserialize_with = "lenient_field")]
    pub session_count: i64,
    #[serde(rename = "lastActive", deserialize_with = "lenient_time")]
    pub last_active: WireTime,
    #[serde(skip)]
    pub checkouts: Vec<CheckoutRow>,
}

impl ProjectRow {
    /// name matches Project.name.
    pub fn name(&self) -> String {
        let n = prj_path_base(&self.path);
        if !n.is_empty() && n != "/" && n != "." {
            return n;
        }
        self.path.clone()
    }

    pub fn display_path(&self) -> String {
        tilde_path(&self.path)
    }

    /// is_user reports a folder the user added. A source jacad didn't send reads as one, as in the
    /// app's decoder.
    pub fn is_user(&self) -> bool {
        self.source != "claude"
    }

    pub fn worktree_count(&self) -> i64 {
        self.checkouts.iter().filter(|c| !c.is_main).count() as i64
    }

    /// is_claude_project matches Project.isClaudeProject, which shows the Claude tag.
    pub fn is_claude_project(&self) -> bool {
        if self.source == "claude" || self.session_count > 0 {
            return true;
        }
        self.checkouts.iter().any(|c| c.has_claude_sessions || c.is_claude_managed)
    }

    pub fn total_size_mb(&self) -> i64 {
        self.checkouts.iter().fold(0_i64, |total, c| total.wrapping_add(c.size_mb))
    }

    /// sizes_computed matches Project.sizesComputed: there are checkouts and each has a size.
    pub fn sizes_computed(&self) -> bool {
        if self.checkouts.iter().any(|c| !c.size_computed) {
            return false;
        }
        !self.checkouts.is_empty()
    }

    /// effective_last_active is the latest activity of the root and its checkouts, zero for none.
    pub fn effective_last_active(&self) -> GoTime {
        let mut latest = self.last_active.time;
        for c in &self.checkouts {
            let t = c.last_modified();
            if t > latest {
                latest = t;
            }
        }
        latest
    }

    pub fn checkout(&self, path: &str) -> Option<&CheckoutRow> {
        self.checkouts.iter().find(|c| c.path == path)
    }
}

/// worktrees_tag and projects_tag are ProjectNodeView's count tags.
pub fn worktrees_tag(n: i64) -> String {
    if n == 1 {
        return "1 worktree".to_string();
    }
    format!("{n} worktrees")
}

pub fn projects_tag(n: i64) -> String {
    if n == 1 {
        return "1 project".to_string();
    }
    format!("{n} projects")
}

/// ProjectsState mirrors ProjectsState.
#[derive(Debug, Clone)]
pub struct ProjectsState {
    pub projects: Vec<ProjectRow>,
    pub is_refreshing: bool,
    pub is_computing_sizes: bool,
    pub has_completed_scan: bool,
    /// zero when jacad has not scanned yet
    pub last_refresh: GoTime,
    pub scan_generation: i64,
}

impl Default for ProjectsState {
    fn default() -> Self {
        ProjectsState {
            projects: Vec::new(),
            is_refreshing: false,
            is_computing_sizes: false,
            has_completed_scan: false,
            last_refresh: go_zero_time(),
            scan_generation: 0,
        }
    }
}

impl ProjectsState {
    pub fn project(&self, path: &str) -> Option<&ProjectRow> {
        self.projects.iter().find(|p| p.path == path)
    }

    /// total_worktrees and sizable_checkouts are ProjectsModel's: the header's count, and the
    /// checkouts a size scan walks.
    pub fn total_worktrees(&self) -> i64 {
        self.projects.iter().map(|p| p.worktree_count()).sum()
    }

    pub fn sizable_checkouts(&self) -> i64 {
        self.projects.iter().filter(|p| p.is_git_repo).map(|p| p.checkouts.len() as i64).sum()
    }
}

/// lenient drops the error of a field that had another type than expected: the decoder skips
/// that field and reads the rest, which is what a record from another version of jacad needs.
///
/// In Rust a field of another type is skipped by lenient_field already. What is left for
/// lenient is a record of another type altogether (a string where an object was expected): its
/// error (a serde_json data error) is dropped and the record reads as T's zero value, as Go
/// leaves it. Any other error (text that is not JSON) is kept.
pub fn lenient<T: Default>(r: Res<T>) -> Res<T> {
    match r {
        Err(err) if err.downcast_ref::<serde_json::Error>().is_some_and(|e| e.is_data()) => Ok(T::default()),
        r => r,
    }
}

/// KeyOccurrences is every value one key of a wire object got, in order, each as the text it was
/// sent. Go's decoder decodes each occurrence into the same field in turn, and one it can't read
/// leaves the field as the earlier ones set it.
pub(crate) struct KeyOccurrences(pub(crate) Vec<Box<RawValue>>);

impl<'de> Deserialize<'de> for KeyOccurrences {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = KeyOccurrences;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON value")
            }

            fn visit_newtype_struct<D: Deserializer<'de>>(self, d: D) -> Result<KeyOccurrences, D::Error> {
                Ok(KeyOccurrences(vec![Box::<RawValue>::deserialize(d)?]))
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<KeyOccurrences, A::Error> {
                let mut raws = Vec::new();
                while let Some(raw) = seq.next_element::<Box<RawValue>>()? {
                    raws.push(raw);
                }
                Ok(KeyOccurrences(raws))
            }
        }
        d.deserialize_newtype_struct(go_json::OCCURRENCES_TOKEN, V)
    }
}

/// lenient_field reads one field of a wire record: a value of another type than the field's
/// is skipped instead of failing the record (Go's decoder with lenient). A null is skipped too.
/// A skipped value leaves what an earlier occurrence of the key set, else the zero value.
fn lenient_field<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    let mut value = T::default();
    for raw in KeyOccurrences::deserialize(d)?.0 {
        if raw.get() == "null" {
            continue;
        }
        // Normalized through serde_json::Value as before. Value refuses a number that
        // overflows f64 (1e400), which Go accepts as JSON: such a value keeps its raw text.
        let text = serde_json::from_str::<serde_json::Value>(raw.get())
            .map_or_else(|_| raw.get().to_string(), |v| v.to_string());
        if let Ok(read) = unmarshal::<T>(&text) {
            value = read;
        }
    }
    Ok(value)
}

/// lenient_time reads a WireTime field the way Go calls wireTime.UnmarshalJSON for each
/// occurrence of the key: a value that is not a date leaves the time an earlier one set.
fn lenient_time<'de, D: Deserializer<'de>>(d: D) -> Result<WireTime, D::Error> {
    let mut value = WireTime::default();
    for raw in KeyOccurrences::deserialize(d)?.0 {
        if let Ok(text) = serde_json::from_str::<String>(raw.get())
            && let Ok(parsed) = go_time::parse_rfc3339(&text)
        {
            value = WireTime { time: parsed };
        }
    }
    Ok(value)
}

/// lenient_raw_list reads a list of records as raw text, each element kept byte for byte as
/// jacad sent it (Go's []json.RawMessage). No serde_json::Value round trip runs here: that would
/// decode escapes in orphanKind, which CheckoutRow::detached searches as raw text. A null empties
/// the list; a value that is not a list leaves what an earlier occurrence set, else empty.
fn lenient_raw_list<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Box<RawValue>>, D::Error> {
    let mut value = Vec::new();
    for raw in KeyOccurrences::deserialize(d)?.0 {
        if raw.get() == "null" {
            value = Vec::new();
        } else if let Ok(list) = serde_json::from_str::<Vec<Box<RawValue>>>(raw.get()) {
            value = list;
        }
    }
    Ok(value)
}

/// The top level of a projects.state, as decode_projects_state reads it (Go's local `wire`).
#[derive(Default, Deserialize)]
#[serde(default)]
struct ProjectsWire {
    #[serde(rename = "projects", deserialize_with = "lenient_raw_list")]
    projects: Vec<Box<RawValue>>,
    #[serde(rename = "isRefreshing", deserialize_with = "lenient_field")]
    is_refreshing: bool,
    #[serde(rename = "isComputingSizes", deserialize_with = "lenient_field")]
    is_computing_sizes: bool,
    #[serde(rename = "hasCompletedScan", deserialize_with = "lenient_field")]
    has_completed_scan: bool,
    #[serde(rename = "lastRefresh", deserialize_with = "lenient_time")]
    last_refresh: WireTime,
    #[serde(rename = "scanGeneration", deserialize_with = "lenient_field")]
    scan_generation: i64,
}

/// A project's checkouts, each read on its own (Go's local `nested`).
#[derive(Default, Deserialize)]
#[serde(default)]
struct NestedCheckouts {
    #[serde(rename = "checkouts", deserialize_with = "lenient_raw_list")]
    checkouts: Vec<Box<RawValue>>,
}

/// decode_projects_state reads a projects.state. Every field but a path is optional, and a
/// project or checkout that can't be read is left out rather than failing the others.
pub fn decode_projects_state(data: &[u8]) -> Res<ProjectsState> {
    let wire = lenient(unmarshal_bytes::<ProjectsWire>(data))?;
    let mut st = ProjectsState {
        projects: Vec::new(),
        is_refreshing: wire.is_refreshing,
        is_computing_sizes: wire.is_computing_sizes,
        has_completed_scan: wire.has_completed_scan,
        last_refresh: wire.last_refresh.time,
        scan_generation: wire.scan_generation,
    };
    for raw in &wire.projects {
        let Ok(mut p) = lenient(unmarshal::<ProjectRow>(raw.get())) else { continue };
        if p.path.is_empty() {
            continue;
        }
        let nested = unmarshal::<NestedCheckouts>(raw.get()).unwrap_or_default();
        for raw_checkout in &nested.checkouts {
            if let Ok(c) = lenient(unmarshal::<CheckoutRow>(raw_checkout.get()))
                && !c.path.is_empty()
            {
                p.checkouts.push(c);
            }
        }
        st.projects.push(p);
    }
    Ok(st)
}

/// ProjectNode is a project and the projects nested under it in the Tree view.
#[derive(Debug, Clone, Default)]
pub struct ProjectNode {
    pub project: ProjectRow,
    pub children: Vec<ProjectNode>,
}

/// recency_before orders by date, the latest first; an entry with no date comes after the dated
/// ones, and equal dates fall back to the name (ProjectsGrouping.recency).
pub fn recency_before(ad: GoTime, an: &str, bd: GoTime, bn: &str) -> bool {
    match (!is_zero_time(&ad), !is_zero_time(&bd)) {
        (true, true) => {
            if ad == bd {
                return an < bn;
            }
            ad > bd
        }
        (true, false) => true,
        (false, true) => false,
        (false, false) => an < bn,
    }
}

pub fn sort_nodes(nodes: Vec<ProjectNode>) -> Vec<ProjectNode> {
    let mut nodes = nodes;
    let before = |a: &ProjectNode, b: &ProjectNode| {
        recency_before(
            a.project.effective_last_active(),
            &a.project.name(),
            b.project.effective_last_active(),
            &b.project.name(),
        )
    };
    // A stable sort, as sort.SliceStable.
    nodes.sort_by(|a, b| {
        if before(a, b) {
            std::cmp::Ordering::Less
        } else if before(b, a) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    nodes
}

/// project_tree nests projects by path for the Tree view (ProjectsGrouping.tree): a project
/// goes under the project whose path is its longest ancestor directory, and each level is
/// ordered by recency.
pub fn project_tree(projects: &[ProjectRow]) -> Vec<ProjectNode> {
    let paths: HashSet<&str> = projects.iter().map(|p| p.path.as_str()).collect();
    let nearest_parent = |path: &str| -> String {
        let mut best = "";
        for q in &paths {
            if *q != path && path.starts_with(&format!("{q}/")) && q.len() > best.len() {
                best = q;
            }
        }
        best.to_string()
    };
    let mut children_of: HashMap<String, Vec<ProjectRow>> = HashMap::new();
    let mut roots: Vec<ProjectRow> = Vec::new();
    for p in projects {
        let parent = nearest_parent(&p.path);
        if !parent.is_empty() {
            children_of.entry(parent).or_default().push(p.clone());
        } else {
            roots.push(p.clone());
        }
    }
    // A child's path is longer than its parent's, so the walk ends.
    fn build(p: ProjectRow, children_of: &HashMap<String, Vec<ProjectRow>>) -> ProjectNode {
        let mut children = Vec::new();
        for child in children_of.get(&p.path).into_iter().flatten() {
            children.push(build(child.clone(), children_of));
        }
        ProjectNode { project: p, children: sort_nodes(children) }
    }
    let nodes: Vec<ProjectNode> = roots.into_iter().map(|p| build(p, &children_of)).collect();
    sort_nodes(nodes)
}

/// project_flat is the List view: every project on its own, in jacad's order.
pub fn project_flat(projects: &[ProjectRow]) -> Vec<ProjectNode> {
    projects.iter().map(|p| ProjectNode { project: p.clone(), children: Vec::new() }).collect()
}

/// HOME_DIR is the user's home directory, for the paths drawn with a tilde ("" when it can't be
/// read). Go's `homeDir`, a variable the tests replace: read it with get_home_dir, replace it
/// with put_home_dir.
pub static HOME_DIR: LazyLock<Mutex<String>> =
    LazyLock::new(|| Mutex::new(home_dir().to_string_lossy().into_owned()));

/// get_home_dir is HOME_DIR's value.
pub fn get_home_dir() -> String {
    lock(&HOME_DIR).clone()
}

/// put_home_dir replaces HOME_DIR and returns the value it had, for a test to put back.
pub fn put_home_dir(home: &str) -> String {
    std::mem::replace(&mut *lock(&HOME_DIR), home.to_string())
}

/// tilde_path is NSString.abbreviatingWithTildeInPath: the home directory reads as ~.
pub fn tilde_path(path: &str) -> String {
    let home = get_home_dir();
    if home.is_empty() || home == "/" {
        return path.to_string();
    }
    if path == home {
        return "~".to_string();
    }
    if let Some(rest) = path.strip_prefix(&format!("{home}/")) {
        return format!("~/{rest}");
    }
    path.to_string()
}

/// relative_age is a date as the app's RelativeDateTimeFormatter writes it with abbreviated
/// units in English ("3 min. ago", "2 hr. ago", "4 days ago"). The app's formatter counts in
/// calendar units; this counts in fixed lengths (30 days to a month, 365 to a year), so a date
/// near a boundary can read one unit apart from the app's.
pub fn relative_age(t: GoTime, now: GoTime) -> String {
    // Go's Sub saturates at the range of a Duration, and negating its minimum leaves it as it is.
    let delta = sub_time(&now, &t);
    let mut d = delta.num_nanoseconds().unwrap_or(if delta > chrono::TimeDelta::zero() {
        i64::MAX
    } else {
        i64::MIN
    });
    let future = d < 0;
    if future {
        d = d.wrapping_neg();
    }
    let secs = d / 1_000_000_000;
    const MINUTE: i64 = 60;
    const HOUR: i64 = 3600;
    const DAY: i64 = 86400;
    let (n, unit) = if secs < MINUTE {
        (secs, "sec")
    } else if secs < HOUR {
        (secs / MINUTE, "min")
    } else if secs < DAY {
        (secs / HOUR, "hr")
    } else if secs < 7 * DAY {
        let n = secs / DAY;
        (n, if n == 1 { "day" } else { "days" })
    } else if secs < 30 * DAY {
        (secs / (7 * DAY), "wk")
    } else if secs < 365 * DAY {
        (secs / (30 * DAY), "mo")
    } else {
        (secs / (365 * DAY), "yr")
    };
    if future {
        return format!("in {n} {unit}");
    }
    format!("{n} {unit} ago")
}

/// prj_path_base is Go's filepath.Base: the last element of path, after trailing slashes are
/// dropped; "." for an empty path and "/" for one of slashes only (Rust only).
pub fn prj_path_base(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }
    match trimmed.rfind('/') {
        Some(i) => trimmed[i + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

/// prj_path_clean is Go's filepath.Clean: the shortest path with the same meaning, by lexical
/// processing alone (Rust only).
pub fn prj_path_clean(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if rooted {
        return format!("/{joined}");
    }
    if joined.is_empty() {
        return ".".to_string();
    }
    joined
}

/// prj_path_join is Go's filepath.Join: the non-empty elements joined by slashes, cleaned
/// (Rust only).
pub fn prj_path_join(elems: &[&str]) -> String {
    let parts: Vec<&str> = elems.iter().copied().filter(|e| !e.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }
    prj_path_clean(&parts.join("/"))
}
