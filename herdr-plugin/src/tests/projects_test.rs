//! Port of projects_test.go.

use std::any::Any;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use chrono::TimeZone;

use super::*;
use crate::*;

/// PROJECTS_STATE_JSON is a projects.state as jacad sends it, with fields left out the way an
/// older daemon would: a container folder with two repos under it, a folder the user added,
/// and a repo outside the home directory with no source.
pub const PROJECTS_STATE_JSON: &str = r#"{"projects":[
	{"path":"/Users/dev/workspace","exists":true,"isGitRepo":false,"source":"claude","sessionCount":3,
	 "lastActive":"2026-10-07T11:00:00.123Z","checkouts":[]},
	{"path":"/Users/dev/workspace/jaca","exists":true,"isGitRepo":true,"source":"claude","sessionCount":0,
	 "lastActive":"2026-10-07T10:00:00.000Z","checkouts":[
		{"path":"/Users/dev/workspace/jaca","isMain":true,"branch":"main","age":"2 hours ago","exists":true,
		 "sizeMB":2048,"cacheMB":512,"sizeComputed":true,"lastCommit":"2026-10-07T09:00:00.000Z",
		 "orphan":false,"isClaudeManaged":false,"hasClaudeSessions":false,"claudeSessionCount":0,
		 "cleaning":false,"dropped":false,"removing":false},
		{"path":"/Users/dev/workspace/jaca/.claude/worktrees/fix-login","isMain":false,"branch":"fix-login",
		 "base":"main","age":"3 days ago","isClaudeManaged":true,"hasClaudeSessions":true,
		 "sizeMB":300,"cacheMB":100,"sizeComputed":true},
		{"path":"/Users/dev/workspace/jaca/.claude/worktrees/old","orphan":true,"orphanKind":{"detached":{}},
		 "isClaudeManaged":true,"claudeLastActive":"2026-10-07T11:57:00.000Z"},
		{"path":"/Users/dev/workspace/jaca/.claude/worktrees/gone","branch":"gone-branch","orphan":true,
		 "orphanKind":{"deleted":{}}}]},
	{"path":"/Users/dev/workspace/site","isGitRepo":true,"source":"claude","checkouts":[
		{"path":"/Users/dev/workspace/site","isMain":true,"sizeMB":1500,"sizeComputed":true}]},
	{"path":"/Users/dev/notes","source":"user","checkouts":[]},
	{"path":"/opt/tools","isGitRepo":true,"checkouts":[{"path":"/opt/tools","isMain":true,"branch":"trunk"}]}],
	"isRefreshing":false,"isComputingSizes":false,"hasCompletedScan":true,
	"lastRefresh":"2026-10-07T11:59:50.500Z","scanGeneration":4}"#;

pub const JACA_PATH: &str = "/Users/dev/workspace/jaca";
pub const FIX_LOGIN_PATH: &str = "/Users/dev/workspace/jaca/.claude/worktrees/fix-login";

/// HerdrFake stands in for the herdr CLI: it records each command and answers with reply.
///
/// HERDR_RUN needs a function any thread can call, so a test shares the fake as
/// `Arc<Mutex<HerdrFake>>` and sets the seam to `move |args| lock(&fake).run(args)`.
#[derive(Default)]
pub struct HerdrFake {
    pub calls: Vec<Vec<String>>,
    pub reply: Option<Arc<HerdrRunFn>>,
}

impl HerdrFake {
    pub fn run(&mut self, args: &[&str]) -> Res<HerdrResult> {
        self.calls.push(args.iter().map(|a| a.to_string()).collect());
        match &self.reply {
            None => Err("no herdr in this test".into()),
            Some(reply) => reply(args),
        }
    }
}

pub fn herdr_replies(workspaces: &str) -> Arc<HerdrRunFn> {
    let workspaces = workspaces.to_string();
    Arc::new(move |args: &[&str]| {
        let key = format!("{} {}", args.first().copied().unwrap_or(""), args.get(1).copied().unwrap_or(""));
        let stdout = match key.as_str() {
            "workspace list" => format!(r#"{{"result":{{"workspaces":[{workspaces}]}}}}"#),
            "workspace create" => r#"{"result":{"workspace":{"workspace_id":"ws_new"}}}"#.to_string(),
            "tab create" => r#"{"result":{"tab":{"tab_id":"tab_7"}}}"#.to_string(),
            "pane list" => {
                r#"{"result":{"panes":[{"pane_id":"pane_1","tab_id":"tab_1"},{"pane_id":"pane_9","tab_id":"tab_7"}]}}"#
                    .to_string()
            }
            _ => return Ok(HerdrResult::default()),
        };
        Ok(HerdrResult { stdout, ..Default::default() })
    })
}

/// ProjectsRecord is what the fixture's replaced functions saw and hold (Go keeps these on the
/// fixture; Rust shares them with the seams, which any thread may call).
#[derive(Default)]
pub struct ProjectsRecord {
    /// what the app's settings hold
    pub defaults: HashMap<String, String>,
    /// each write, as key=value
    pub written: Vec<String>,
    /// the paths that are not on disk
    pub missing: HashMap<String, bool>,
    /// the folders opened in Finder
    pub opened: Vec<String>,
    /// the folders opened in Zed
    pub zed: Vec<String>,
    pub copied: Vec<String>,
    /// what the folder chooser returns
    pub chosen: String,
    pub chooses: i64,
}

/// ProjectsRestore puts back what the fixture replaced when it is dropped (Go's t.Cleanup).
pub struct ProjectsRestore {
    home: String,
    wait: Duration,
    _guards: Vec<Box<dyn Any>>,
}

impl Drop for ProjectsRestore {
    fn drop(&mut self) {
        put_home_dir(&self.home);
        put_herdr_pane_wait(self.wait);
    }
}

pub struct ProjectsFixture {
    pub v: ProjectsViewer,
    pub clock: Rc<ToolClock<ProjectsViewer>>,
    pub fake: Arc<Mutex<CloudFake>>,
    pub herdr: Arc<Mutex<HerdrFake>>,
    pub record: Arc<Mutex<ProjectsRecord>>,
    _restore: ProjectsRestore,
}

/// new_projects_fixture is a viewer that has no state yet, on a pane that has quit, with
/// everything that leaves the pane (settings, Herdr, Finder, Zed, the chooser, the clipboard)
/// replaced. A test that makes a second fixture shadows the first (`let mut f = …`), so the
/// seams are put back in the order they were replaced.
pub fn new_projects_fixture() -> ProjectsFixture {
    let record = Arc::new(Mutex::new(ProjectsRecord::default()));
    let herdr = Arc::new(Mutex::new(HerdrFake::default()));
    let home = put_home_dir("/Users/dev");
    let wait = put_herdr_pane_wait(Duration::ZERO);
    let mut guards: Vec<Box<dyn Any>> = Vec::new();
    let r = Arc::clone(&record);
    guards.push(Box::new(READ_DEFAULT.set(Arc::new(move |key: &str| match lock(&r).defaults.get(key) {
        Some(value) => (value.clone(), true, true),
        None => (String::new(), false, true),
    }))));
    let r = Arc::clone(&record);
    guards.push(Box::new(WRITE_DEFAULT.set(Arc::new(move |key: &str, value: &str| {
        let mut r = lock(&r);
        r.defaults.insert(key.to_string(), value.to_string());
        r.written.push(format!("{key}={value}"));
        Ok(())
    }))));
    let h = Arc::clone(&herdr);
    guards.push(Box::new(HERDR_RUN.set(Arc::new(move |args: &[&str]| lock(&h).run(args)))));
    let r = Arc::clone(&record);
    guards.push(Box::new(
        PATH_EXISTS.set(Arc::new(move |path: &str| !lock(&r).missing.get(path).copied().unwrap_or(false))),
    ));
    let r = Arc::clone(&record);
    guards.push(Box::new(OPEN_FOLDER.set(Arc::new(move |path: &str| {
        lock(&r).opened.push(path.to_string());
        Ok(())
    }))));
    guards.push(Box::new(DETECT_ZED.set(Arc::new(|| "/Applications/Zed.app".to_string()))));
    let r = Arc::clone(&record);
    guards.push(Box::new(LAUNCH_ZED.set(Arc::new(move |app: &str, folder: &str| {
        lock(&r).zed.push(format!("{app} {folder}"));
        Ok(())
    }))));
    let r = Arc::clone(&record);
    guards.push(Box::new(CHOOSE_PROJECT_FOLDER.set(Arc::new(move || {
        let mut r = lock(&r);
        r.chooses += 1;
        Ok(r.chosen.clone())
    }))));
    let r = Arc::clone(&record);
    guards.push(Box::new(COPY_TO_CLIPBOARD.set(Arc::new(move |text: &str| {
        lock(&r).copied.push(text.to_string());
        Ok(())
    }))));

    let quit = Pane::quit_pane();
    let (calls, clock, fake) = test_cloud_calls::<ProjectsViewer>();
    let mut v = build_projects_viewer(&quit, calls, Weak::new());
    // Go runs a posted function in place. A Rust post runs on the viewer, which the work that
    // posts it has no hold of: the progress toasts are dropped, and the last toast is the same.
    v.post = Arc::new(|_| {});
    v.herdr = true;
    v.load_settings();
    v.open();
    ProjectsFixture {
        v,
        clock,
        fake,
        herdr,
        record,
        _restore: ProjectsRestore { home, wait, _guards: guards },
    }
}

/// test_projects is a viewer holding PROJECTS_STATE_JSON, as after its first draw.
pub fn test_projects() -> ProjectsFixture {
    let mut f = new_projects_fixture();
    f.state(PROJECTS_STATE_JSON);
    f.v.moved = false;
    f
}

/// state_with returns PROJECTS_STATE_JSON with one piece of text replaced.
pub fn state_with(old: &str, new: &str) -> String {
    assert!(PROJECTS_STATE_JSON.contains(old), "the state has no {}", go_quote(old));
    PROJECTS_STATE_JSON.replacen(old, new, 1)
}

/// flat_text is a sheet's text with the borders gone and the spaces folded, to read wrapped
/// text whole.
pub fn flat_text(text: &str) -> String {
    text.replace('│', " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn want_contains(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "no {} in:\n{text}", go_quote(part));
    }
}

pub fn want_lacks(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(!text.contains(part), "{} is in:\n{text}", go_quote(part));
    }
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

impl ProjectsFixture {
    pub fn state(&mut self, raw: &str) {
        let st = decode_projects_state(raw.as_bytes()).unwrap();
        self.v.apply(st);
    }

    /// open expands the projects at these paths.
    pub fn open(&mut self, paths: &[&str]) {
        for path in paths {
            self.v.expanded.insert(path.to_string(), true);
        }
        self.v.relayout();
    }

    /// select_row puts the cursor on a project (checkout "") or a checkout.
    pub fn select_row(&mut self, project: &str, checkout: &str) {
        let mut key = project_key(project);
        if !checkout.is_empty() {
            key = checkout_key(project, checkout);
        }
        if let Some(i) = self.v.rows.iter().position(|row| row.key == key) {
            self.v.selected = i as i64;
            return;
        }
        panic!("no row {} among {:?}", go_quote(&key), self.v.row_keys());
    }

    pub fn names(&self) -> Vec<String> {
        self.v
            .rows
            .iter()
            .map(
                |row| if row.is_checkout { format!("  {}", row.checkout.name()) } else { row.project.name() },
            )
            .collect()
    }

    pub fn text(&mut self, rows: i64, cols: i64) -> String {
        plain_frame(&self.v.frame(rows, cols))
    }

    /// find is the cell (1-based) of the nth row of the frame holding text.
    pub fn find(&mut self, rows: i64, cols: i64, text: &str, nth: i64) -> (i64, i64) {
        let mut nth = nth;
        let frame = self.v.frame(rows, cols);
        for (i, row) in frame.iter().enumerate() {
            let plain = SGR.replace_all(row, "");
            if let Some(at) = plain.find(text) {
                if nth > 0 {
                    nth -= 1;
                    continue;
                }
                return (cell_width(&plain[..at]) + 2, i as i64 + 1);
            }
        }
        panic!("no {} in the pane:\n{}", go_quote(text), plain_frame(&frame));
    }

    pub fn click_on(&mut self, rows: i64, cols: i64, text: &str, nth: i64) {
        let (x, y) = self.find(rows, cols, text, nth);
        self.v.handle_key(format!("\x1b[<0;{};{}M", itoa(x), itoa(y)).as_bytes());
    }

    /// sheet_box is the open sheet drawn in a pane rows by cols.
    pub fn sheet_box(&mut self, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        self.v.run_sheet(|s, v| s.box_(v, rows, cols)).expect("no sheet is open")
    }

    /// click_sheet clicks the nth row holding text in the open sheet, drawn in a pane rows by
    /// cols.
    pub fn click_sheet(&mut self, rows: i64, cols: i64, text: &str, nth: i64) {
        let mut nth = nth;
        let (box_, top, left) = self.sheet_box(rows, cols);
        for (i, row) in box_.iter().enumerate() {
            let plain = SGR.replace_all(row, "");
            if let Some(at) = plain.find(text) {
                if nth > 0 {
                    nth -= 1;
                    continue;
                }
                let x = left + cell_width(&plain[..at]) + 2;
                let y = top + i as i64 + 1;
                self.v.handle_key(format!("\x1b[<0;{};{}M", itoa(x), itoa(y)).as_bytes());
                return;
            }
        }
        panic!("no {} in the sheet:\n{}", go_quote(text), plain_frame(&box_));
    }

    pub fn sheet_text(&mut self) -> String {
        assert!(self.v.sheet.is_some(), "no sheet is open");
        plain_frame(&self.sheet_box(40, 120).0)
    }

    /// check_sheet is check_sheet on the open sheet, taken out of its slot while it runs.
    pub fn check_sheet(&mut self, name: &str, want_from: [i64; 2]) {
        let mut s = self.v.sheet.take().expect("no sheet is open");
        check_sheet(name, &mut *s, &mut self.v, want_from);
        self.v.sheet = Some(s);
    }

    pub fn keys(&mut self, keys: &[&str]) {
        for k in keys {
            self.v.handle_key(k.as_bytes());
        }
    }

    /// type_text sends text a character at a time, as typed.
    pub fn type_text(&mut self, text: &str) {
        for r in text.chars() {
            self.v.handle_key(r.to_string().as_bytes());
        }
    }

    pub fn advance(&mut self, d: Duration) {
        let clock = Rc::clone(&self.clock);
        clock.advance(&mut self.v, d);
    }

    pub fn calls(&self, method: &str) -> Vec<String> {
        lock(&self.fake).calls(method)
    }

    pub fn made(&self) -> Vec<String> {
        lock(&self.fake).made.clone()
    }

    pub fn result(&self, method: &str, raw: &str) {
        lock(&self.fake).results.insert(method.to_string(), raw.to_string());
    }

    pub fn fail_with(&self, method: &str, err: &str) {
        lock(&self.fake).errs.insert(method.to_string(), err.to_string());
    }

    pub fn rec(&self) -> MutexGuard<'_, ProjectsRecord> {
        lock(&self.record)
    }

    pub fn herdr_calls(&self) -> Vec<Vec<String>> {
        lock(&self.herdr).calls.clone()
    }

    pub fn set_reply(&self, reply: Arc<HerdrRunFn>) {
        lock(&self.herdr).reply = Some(reply);
    }

    /// click sends a mouse press of button at x, y.
    pub fn click(&mut self, button: i64, x: i64, y: i64) -> bool {
        self.v.handle_key(format!("\x1b[<{};{};{}M", itoa(button), itoa(x), itoa(y)).as_bytes())
    }

    pub fn selected_row(&self) -> ProjRow {
        self.v.rows[self.v.selected as usize].clone()
    }
}

fn utc(h: u32, m: u32, s: u32, nanos: i64) -> GoTime {
    (chrono::Utc.with_ymd_and_hms(2026, 10, 7, h, m, s).unwrap() + chrono::TimeDelta::nanoseconds(nanos))
        .fixed_offset()
}

#[test]
fn projects_decode() {
    let st = decode_projects_state(PROJECTS_STATE_JSON.as_bytes()).unwrap();
    assert!(
        st.projects.len() == 5 && st.has_completed_scan && !st.is_refreshing && st.scan_generation == 4,
        "decoded {st:?}"
    );
    assert_eq!(st.last_refresh, utc(11, 59, 50, 500_000_000), "lastRefresh");
    let jaca = &st.projects[1];
    assert!(
        jaca.path == JACA_PATH && jaca.is_git_repo && jaca.source == "claude" && jaca.checkouts.len() == 4,
        "jaca is {jaca:?}"
    );
    let (main, fix, old, gone) =
        (&jaca.checkouts[0], &jaca.checkouts[1], &jaca.checkouts[2], &jaca.checkouts[3]);
    assert!(
        main.is_main
            && main.branch == "main"
            && main.size_mb == 2048
            && main.cache_mb == 512
            && main.size_computed
            && !is_zero_time(&main.last_commit.time),
        "the main checkout is {main:?}"
    );
    assert!(
        !fix.is_main
            && fix.base == "main"
            && fix.age == "3 days ago"
            && fix.has_claude_sessions
            && fix.is_claude_managed,
        "the worktree is {fix:?}"
    );
    // Fields jacad left out read as their defaults.
    assert!(
        old.branch.is_empty()
            && !old.size_computed
            && !old.cleaning
            && !is_zero_time(&old.claude_last_active.time)
            && is_zero_time(&old.last_commit.time),
        "the orphan is {old:?}"
    );
    assert!(
        old.orphan && old.detached() && gone.orphan && !gone.detached(),
        "orphan kinds: old detached {}, gone detached {}",
        old.detached(),
        gone.detached()
    );
    let tools = &st.projects[4];
    assert!(
        tools.source.is_empty() && tools.is_user() && is_zero_time(&tools.last_active.time),
        "tools is {tools:?}"
    );

    // The enum's other possible encoding, and no kind at all.
    let st = decode_projects_state(
        br#"{"projects":[{"path":"/r","checkouts":[
		{"path":"/r/a","orphan":true,"orphanKind":"detached"},
		{"path":"/r/b","orphan":true,"orphanKind":"deleted"},
		{"path":"/r/c","orphan":true},
		{"path":"/r/d","orphan":true,"orphanKind":null}]}]}"#,
    )
    .unwrap();
    assert!(st.projects.len() == 1 && st.projects[0].checkouts.len() == 4, "decoded {st:?}");
    let detached: Vec<bool> = st.projects[0].checkouts.iter().map(|c| c.detached()).collect();
    assert_eq!(detached, vec![true, false, false, false], "detached");

    // An escaped orphanKind keeps jacad's bytes: Go's bytes.Contains finds no "detached" in them.
    let st = decode_projects_state(
        br#"{"projects":[{"path":"/r","checkouts":[
		{"path":"/a/b","orphan":true,"orphanKind":"\u0064etached"},
		{"path":"/a/c","orphan":true,"orphanKind":{"\u0064etached":{}}}]}]}"#,
    )
    .unwrap();
    let detached: Vec<bool> = st.projects[0].checkouts.iter().map(|c| c.detached()).collect();
    assert_eq!(detached, vec![false, false], "escaped orphanKind detached");
    assert!(
        is_zero_time(&st.last_refresh) && !st.has_completed_scan,
        "a state with only projects decoded as {st:?}"
    );

    // A record without a path is left out; a field of another type is skipped, not fatal.
    let st = decode_projects_state(
        br#"{"projects":[{"isGitRepo":true},"text",
		{"path":"/ok","sessionCount":"many","lastActive":12,"checkouts":[{"isMain":true},{"path":"/ok","sizeMB":"big","isMain":true}]}],
		"scanGeneration":"x","lastRefresh":"yesterday"}"#,
    )
    .unwrap();
    assert!(st.projects.len() == 1 && st.projects[0].path == "/ok", "decoded {st:?}");
    let cs = &st.projects[0].checkouts;
    assert!(cs.len() == 1 && cs[0].is_main && cs[0].size_mb == 0, "checkouts are {cs:?}");
    assert!(decode_projects_state(b"not json").is_err(), "text that is not JSON decoded");
    let st = decode_projects_state(b"{}").unwrap();
    assert!(st.projects.is_empty(), "an empty state decoded as {st:?}");

    // A number that overflows f64 is valid JSON to Go: an int field of it is skipped, and an
    // unknown field of it is ignored.
    let st =
        decode_projects_state(br#"{"projects":[{"path":"/a","checkouts":[{"path":"/a","sizeMB":1e400}]}]}"#)
            .unwrap();
    assert!(st.projects.len() == 1 && st.projects[0].path == "/a", "decoded {st:?}");
    let cs = &st.projects[0].checkouts;
    assert!(cs.len() == 1 && cs[0].path == "/a" && cs[0].size_mb == 0, "checkouts are {cs:?}");
    let st = decode_projects_state(br#"{"projects":[{"path":"/a","x":1e400}]}"#).unwrap();
    assert!(st.projects.len() == 1 && st.projects[0].checkouts.is_empty(), "decoded {st:?}");
    let st =
        decode_projects_state(br#"{"scanGeneration":1e400,"lastRefresh":1e400,"projects":[{"path":"/a"}]}"#)
            .unwrap();
    assert!(st.projects.len() == 1 && st.scan_generation == 0, "decoded {st:?}");
}

#[test]
fn project_tree_test() {
    let at = |hour: u32| WireTime { time: utc(hour, 0, 0, 0) };
    let row = |path: &str| ProjectRow { path: path.to_string(), ..Default::default() };
    let projects = vec![
        row("/w/zeta"),
        ProjectRow { last_active: at(1), ..row("/w") },
        ProjectRow { last_active: at(9), ..row("/w/repo/sub") },
        ProjectRow { last_active: at(2), ..row("/w/repo") },
        row("/w/alpha"),
        ProjectRow { last_active: at(5), ..row("/w2") }, // shares a prefix with /w, but is not under it
        ProjectRow {
            checkouts: vec![CheckoutRow {
                path: "/solo".to_string(),
                last_commit: at(8),
                ..Default::default()
            }],
            ..row("/solo")
        },
        ProjectRow { last_active: at(2), ..row("/w/same") },
    ];
    fn walk(nodes: &[ProjectNode], depth: usize) -> Vec<String> {
        let mut out = Vec::new();
        for n in nodes {
            out.push(format!("{}{}", ">".repeat(depth), n.project.path));
            out.extend(walk(&n.children, depth + 1));
        }
        out
    }
    // Each level: the latest first, equal dates by name, then the undated by name. /w/repo/sub
    // goes under its longest ancestor, /w/repo.
    let want =
        strings(&["/solo", "/w2", "/w", ">/w/repo", ">>/w/repo/sub", ">/w/same", ">/w/alpha", ">/w/zeta"]);
    assert_eq!(walk(&project_tree(&projects), 0), want, "tree");
    // The List view keeps jacad's order and nests nothing.
    let flat = project_flat(&projects);
    for (i, n) in flat.iter().enumerate() {
        assert!(n.project.path == projects[i].path && n.children.is_empty(), "flat node {i} is {n:?}");
    }
    assert!(project_tree(&[]).is_empty(), "no projects gave nodes");
}

#[test]
fn projects_derived_values() {
    let f = test_projects();
    let st = &f.v.state;
    assert!(
        st.total_worktrees() == 3 && st.sizable_checkouts() == 6,
        "{} worktrees, {} sizable checkouts",
        st.total_worktrees(),
        st.sizable_checkouts()
    );
    let mut by_name: HashMap<String, ProjectRow> = HashMap::new();
    for p in &st.projects {
        by_name.insert(p.name(), p.clone());
    }
    let mut claude: HashMap<String, bool> = HashMap::new();
    let mut sized: HashMap<String, bool> = HashMap::new();
    for (name, p) in &by_name {
        claude.insert(name.clone(), p.is_claude_project());
        sized.insert(name.clone(), p.sizes_computed());
    }
    let map = |pairs: &[(&str, bool)]| -> HashMap<String, bool> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    };
    assert_eq!(
        claude,
        map(&[("workspace", true), ("jaca", true), ("site", true), ("notes", false), ("tools", false)]),
        "isClaudeProject"
    );
    // Every checkout has a size, and there is at least one.
    assert_eq!(
        sized,
        map(&[("workspace", false), ("jaca", false), ("site", true), ("notes", false), ("tools", false)]),
        "sizesComputed"
    );
    // A user folder is a Claude project through its sessions or a checkout's.
    let a = |source: &str| ProjectRow {
        path: "/a".to_string(),
        source: source.to_string(),
        ..Default::default()
    };
    for p in [
        ProjectRow { session_count: 1, ..a("user") },
        ProjectRow {
            checkouts: vec![CheckoutRow {
                path: "/a/w".to_string(),
                is_claude_managed: true,
                ..Default::default()
            }],
            ..a("user")
        },
        ProjectRow {
            checkouts: vec![CheckoutRow {
                path: "/a/w".to_string(),
                has_claude_sessions: true,
                ..Default::default()
            }],
            ..a("")
        },
    ] {
        assert!(p.is_claude_project(), "{p:?} is not a Claude project");
    }
    let jaca = &by_name["jaca"];
    assert!(
        jaca.worktree_count() == 3
            && jaca.total_size_mb() == 2348
            && jaca.display_path() == "~/workspace/jaca",
        "jaca: {} worktrees, {} MB, {}",
        jaca.worktree_count(),
        jaca.total_size_mb(),
        go_quote(&jaca.display_path())
    );
    assert_eq!(by_name["tools"].display_path(), "/opt/tools", "a path outside the home directory");
    assert!(
        tilde_path("/Users/dev") == "~" && tilde_path("/Users/developer/x") == "/Users/developer/x",
        "tildePath: {}, {}",
        tilde_path("/Users/dev"),
        tilde_path("/Users/developer/x")
    );
    let names = vec![
        jaca.checkouts[0].name(),
        jaca.checkouts[2].name(),
        CheckoutRow { path: "/r".to_string(), is_main: true, ..Default::default() }.name(),
        ProjectRow { path: "/".to_string(), ..Default::default() }.name(),
    ];
    assert_eq!(names, strings(&["main", "old", "main checkout", "/"]), "names");
    assert!(
        worktrees_tag(1) == "1 worktree"
            && worktrees_tag(4) == "4 worktrees"
            && projects_tag(1) == "1 project"
            && projects_tag(2) == "2 projects",
        "the count tags"
    );
}

#[test]
fn relative_age_test() {
    let now = utc(12, 0, 0, 0);
    let day = 24 * 3600;
    for (ago, want) in [
        (5, "5 sec ago"),
        (3 * 60, "3 min ago"),
        (2 * 3600, "2 hr ago"),
        (26 * 3600, "1 day ago"),
        (4 * day, "4 days ago"),
        (15 * day, "2 wk ago"),
        (95 * day, "3 mo ago"),
        (400 * day, "1 yr ago"),
        (-3 * 60, "in 3 min"),
    ] {
        let got = relative_age(now - chrono::TimeDelta::seconds(ago), now);
        assert_eq!(got, want, "{ago}s ago");
    }
}

/// The three states of ProjectsAreaView.content, with the app's text.
#[test]
fn projects_states() {
    let mut f = new_projects_fixture();
    let got = f.text(24, 80).replace("Help", "");
    assert!(got.trim().is_empty(), "before a state arrives the pane shows {}", go_quote(&got));

    // The first state has no scan behind it: the pane asks for one and shows the loader.
    f.state(r#"{"projects":[],"isRefreshing":false,"hasCompletedScan":false,"scanGeneration":0}"#);
    assert_eq!(f.calls("projects.refresh").len(), 1, "the first state made {:?}", f.made());
    let text = f.text(24, 80);
    want_contains(&text, &["Scanning ~/.claude/projects…"]);
    want_lacks(&text, &["PROJECTS", "No projects found"]);

    f.state(
        r#"{"projects":[],"isRefreshing":false,"hasCompletedScan":true,"scanGeneration":1,"lastRefresh":"2026-10-07T12:00:00.000Z"}"#,
    );
    let text = f.text(24, 100);
    want_contains(
        &text,
        &[
            "No projects found",
            "Projects Claude Code has run in appear here automatically. You can also add any folder.",
            " Add folder… ",
        ],
    );
    want_lacks(&text, &["PROJECTS", "Scanning"]);
    // Enter presses the empty state's button, and so does a click.
    f.rec().chosen = String::new();
    f.keys(&["\r"]);
    f.click_on(24, 100, " Add folder… ", 0);
    assert_eq!(f.rec().chooses, 2, "the chooser opened");

    f.state(PROJECTS_STATE_JSON);
    let text = f.text(40, 160);
    let lines: Vec<&str> = text.split('\n').collect();
    want_contains(
        lines[0],
        &["PROJECTS", " Add a project folder ", " Rescan projects ", " Herdr settings ", " Tree ", " List "],
    );
    assert_eq!(lines[1].trim_end_matches(' '), "5 projects · 3 worktrees", "the counts line");
    want_contains(
        &text,
        &[
            "Calculate disk usage?",
            " Not now ",
            " Calculate ",
            "Reads every file in 6 checkouts. Cached sizes stay on screen either way.",
        ],
    );
    want_lacks(&text, &["Refreshing…"]);

    // Without Herdr there is no settings button; while refreshing the header says so.
    f.v.herdr = false;
    f.state(&state_with(r#""isRefreshing":false"#, r#""isRefreshing":true"#));
    let text = f.text(40, 160);
    let lines: Vec<&str> = text.split('\n').collect();
    want_lacks(lines[0], &["Herdr settings"]);
    let got = lines[1].trim_end_matches(' ');
    assert!(
        got.starts_with("5 projects · 3 worktrees") && got.ends_with("Refreshing…"),
        "the counts line is {}",
        go_quote(got)
    );
}

/// Projects start closed. Tree nests the repos under their folder; List keeps jacad's order.
#[test]
fn projects_expand_collapse() {
    let mut f = test_projects();
    assert_eq!(f.names(), strings(&["workspace", "notes", "tools"]), "rows");
    let text = f.text(40, 160);
    want_contains(&text, &["▸ workspace  Claude  2 projects", "▸ tools", "~/workspace", "/opt/tools"]);
    want_lacks(&text, &["▸ notes", "▾"]); // nothing under notes, so no chevron

    f.keys(&["\r"]); // workspace is selected
    assert_eq!(f.names(), strings(&["workspace", "jaca", "site", "notes", "tools"]), "rows");
    let text = f.text(40, 160);
    want_contains(&text, &["▾ workspace", "▸ jaca  Claude  3 worktrees", "▸ site  Claude", "1.46 GB"]);

    // Right opens the row under the cursor, Left closes it, and Left again goes to its parent.
    f.keys(&["j", "\x1b[C"]);
    let want = strings(&[
        "workspace",
        "jaca",
        "  main",
        "  fix-login",
        "  old",
        "  gone-branch",
        "site",
        "notes",
        "tools",
    ]);
    assert_eq!(f.names(), want, "rows");
    f.keys(&["j", "j", "\x1b[D"]);
    assert_eq!(f.v.key_at(f.v.selected), project_key(JACA_PATH), "Left on a checkout");
    f.keys(&["\x1b[D"]);
    assert!(
        !f.v.expanded.get(JACA_PATH).copied().unwrap_or(false)
            && f.v.key_at(f.v.selected) == project_key(JACA_PATH),
        "Left on an open project: expanded {:?}, on {}",
        f.v.expanded,
        f.v.key_at(f.v.selected)
    );
    f.keys(&["\x1b[D"]);
    assert_eq!(f.v.key_at(f.v.selected), project_key("/Users/dev/workspace"), "Left on a closed project");

    // A click on a project's name line opens and closes it; one on its path line only selects.
    f.click_on(40, 160, "jaca", 0);
    assert!(
        f.v.expanded.get(JACA_PATH).copied().unwrap_or(false),
        "a click on the name line didn't open the project"
    );
    let (x, y) = f.find(40, 160, "jaca", 0);
    f.click(0, x, y + 1);
    assert!(
        f.v.expanded.get(JACA_PATH).copied().unwrap_or(false)
            && f.v.key_at(f.v.selected) == project_key(JACA_PATH),
        "a click on the path line closed the project or selected another row"
    );
    // Space closes it again, after a moment: the same key twice could be a held key.
    f.keys(&[" "]);
    f.advance(secs(1));
    f.keys(&[" "]);
    f.advance(secs(1));
    assert!(
        f.v.expanded.get(JACA_PATH).copied().unwrap_or(false),
        "two presses of Space didn't close and reopen the project"
    );

    // List: every project at the top level, in the order jacad sent them.
    f.keys(&["t"]);
    assert!(
        f.v.mode == MODE_LIST && f.rec().written == strings(&["jaca.projectsViewMode=list"]),
        "mode {}, written {:?}",
        f.v.mode,
        f.rec().written
    );
    assert_eq!(f.names(), want, "list rows");
    let text = f.text(40, 160);
    want_lacks(&text, &["2 projects"]);
    f.click_on(40, 160, " Tree ", 0);
    assert!(
        f.v.mode == MODE_TREE
            && f.rec().written.last().map(String::as_str) == Some("jaca.projectsViewMode=tree"),
        "mode {}, written {:?}",
        f.v.mode,
        f.rec().written
    );
}

/// The view mode and the Claude command come from the app's settings.
#[test]
fn projects_settings() {
    let mut f = new_projects_fixture();
    assert!(
        f.v.mode == MODE_TREE
            && !f.v.herdr_configured
            && f.v.claude_command() == "claude --permission-mode bypassPermissions",
        "with nothing stored: mode {}, command {}",
        f.v.mode,
        f.v.claude_command()
    );
    {
        let mut r = f.rec();
        r.defaults.insert(VIEW_MODE_KEY.to_string(), "list".to_string());
        r.defaults.insert(HERDR_COMMAND_KEY.to_string(), "claude --model opus".to_string());
    }
    f.v.load_settings();
    assert!(
        f.v.mode == MODE_LIST && f.v.herdr_configured && f.v.claude_command() == "claude --model opus",
        "stored: mode {}, command {}",
        f.v.mode,
        f.v.claude_command()
    );
    f.rec().defaults.insert(VIEW_MODE_KEY.to_string(), "grid".to_string());
    f.v.mode = MODE_TREE.to_string();
    f.v.load_settings();
    assert_eq!(f.v.mode, MODE_TREE, "an unknown mode");
}

// A date from jacad has no monotonic reading, so Go's now.Sub(t) reads the wall clock: a wall
// clock set an hour forward shows in the age, and in the auto-refresh decision, at once.
#[test]
fn projects_ages_follow_the_wall_clock() {
    let mut f = test_projects();
    let wall = add_duration(f.clock.now.get(), Duration::from_secs(3600));
    f.v.calls.wall = Rc::new(move || wall);
    f.open(&["/Users/dev/workspace", JACA_PATH]);
    let text = f.text(40, 170);
    want_contains(&text, &["~/workspace/jaca/.claude/worktrees/old · detached HEAD · 1 hr ago"]);
    assert!(f.v.should_auto_refresh(), "a scan an hour old by the wall clock is not stale");
}

#[test]
fn projects_tags_and_subtitles() {
    let mut f = test_projects();
    f.open(&["/Users/dev/workspace", JACA_PATH]);
    let text = f.text(40, 170);
    want_contains(
        &text,
        &[
            "main  folder",
            "~/workspace/jaca · 2 hours ago",
            "2.00 GB",
            "fix-login  worktree  Claude",
            "~/workspace/jaca/.claude/worktrees/fix-login · from main · 3 days ago",
            "300 MB",
            // No age from jacad: the last Claude session, three minutes before the test clock.
            "old  worktree  No project  Orphan",
            "~/workspace/jaca/.claude/worktrees/old · detached HEAD · 3 min ago",
            "—",
            "gone-branch  worktree  Orphan",
            "~/workspace/jaca/.claude/worktrees/gone · branch gone",
        ],
    );

    // Tags in the app's colors: Claude green, Orphan yellow, the rest neutral.
    let frame = f.v.frame(40, 170).join("\n");
    want_contains(
        &frame,
        &[
            &format!("{}Claude{SGR_RESET}", *SGR_GREEN),
            &format!("{}Orphan{SGR_RESET}", *SGR_YELLOW),
            &format!("{SGR_DIM}worktree{SGR_RESET}"),
            &format!("{SGR_DIM}No project{SGR_RESET}"),
        ],
    );

    // Cleaning, a size just freed (green) and a worktree being removed (dimmed).
    let raw = state_with(
        r#""sizeMB":300,"cacheMB":100,"sizeComputed":true"#,
        r#""sizeMB":300,"cacheMB":100,"sizeComputed":true,"cleaning":true"#,
    );
    let raw = raw.replacen(r#""dropped":false"#, r#""dropped":true"#, 1);
    let raw = raw.replacen(r#""branch":"gone-branch""#, r#""branch":"gone-branch","removing":true"#, 1);
    f.state(&raw);
    let frame = f.v.frame(40, 170).join("\n");
    want_contains(&frame, &["cleaning…", &format!("{}2.00 GB{SGR_RESET}", *SGR_GREEN)]);
    want_contains(&frame, &[&format!("{SGR_DIM}        gone-branch  worktree  Orphan")]);
}

/// The disk usage bar (ProjectsModel's approve, decline and cancel).
#[test]
fn projects_size_scan() {
    let mut f = test_projects();
    let sizes = |f: &ProjectsFixture| f.calls("projects.computeSizes").len();
    let cancels = |f: &ProjectsFixture| f.calls("projects.cancelSizes").len();

    // Nothing is asked for before the user answers, on any generation.
    f.state(&state_with(r#""scanGeneration":4"#, r#""scanGeneration":5"#));
    assert_eq!(sizes(&f), 0, "a new generation asked for sizes unapproved: {:?}", f.made());
    f.keys(&["S"]); // Stop has nothing to stop
    assert_eq!(cancels(&f), 0, "S before a scan made {:?}", f.made());

    f.keys(&["C"]);
    assert!(
        sizes(&f) == 1 && f.v.size_approved && !f.v.needs_size_approval(),
        "Calculate made {:?}",
        f.made()
    );
    let text = f.text(40, 160);
    want_lacks(&text, &["Calculate disk usage?"]);

    let computing = state_with(r#""scanGeneration":4"#, r#""scanGeneration":5"#).replacen(
        r#""isComputingSizes":false"#,
        r#""isComputingSizes":true"#,
        1,
    );
    f.state(&computing);
    let text = f.text(40, 160);
    want_contains(
        &text,
        &[
            "Calculating disk usage…",
            " Stop ",
            "Reads every file in 6 checkouts. Cached sizes stay on screen either way.",
        ],
    );
    want_lacks(&text, &["Not now", " Calculate "]);
    assert_eq!(sizes(&f), 1, "the same generation asked again: {:?}", f.made());

    // Each completed scan after the approval is sized again.
    f.state(&computing.replacen(r#""scanGeneration":5"#, r#""scanGeneration":6"#, 1));
    assert_eq!(sizes(&f), 2, "a new generation made {:?}", f.made());

    f.click_on(40, 160, " Stop ", 0);
    assert!(cancels(&f) == 1 && !f.v.state.is_computing_sizes, "Stop made {:?}", f.made());
    let text = f.text(40, 160);
    want_lacks(&text, &["Calculating disk usage…", "Calculate disk usage?"]);
    f.state(&state_with(r#""scanGeneration":4"#, r#""scanGeneration":7"#));
    assert_eq!(sizes(&f), 3, "after Stop a new generation made {:?}", f.made());

    // Not now: the scan is cancelled, the bar goes, and no generation asks again.
    let mut f = test_projects();
    f.click_on(40, 160, " Not now ", 0);
    assert!(
        f.calls("projects.cancelSizes").len() == 1 && f.v.size_declined && !f.v.needs_size_approval(),
        "Not now made {:?}",
        f.made()
    );
    let text = f.text(40, 160);
    want_lacks(&text, &["Calculate disk usage?"]);
    f.state(&state_with(r#""scanGeneration":4"#, r#""scanGeneration":9"#));
    f.keys(&["C"]);
    assert!(f.calls("projects.computeSizes").is_empty(), "after Not now: {:?}", f.made());

    // No git checkout to size: no question.
    let mut f = new_projects_fixture();
    f.state(
        r#"{"projects":[{"path":"/Users/dev/notes","source":"user"}],"hasCompletedScan":true,"lastRefresh":"2026-10-07T12:00:00Z"}"#,
    );
    let text = f.text(40, 160);
    want_lacks(&text, &["Calculate disk usage?"]);
}

/// The app's refresh rules: on open when the last scan is missing or older than 30 seconds,
/// and on r unless one is already running.
#[test]
fn projects_refresh_rules() {
    let refreshes = |f: &ProjectsFixture| f.calls("projects.refresh").len();

    let f = test_projects(); // scanned 9.5 seconds before the test clock
    assert_eq!(refreshes(&f), 0, "a fresh state refreshed: {:?}", f.made());
    let mut f = new_projects_fixture();
    f.state(&state_with(
        r#""lastRefresh":"2026-10-07T11:59:50.500Z""#,
        r#""lastRefresh":"2026-10-07T11:59:29.000Z""#,
    ));
    assert!(refreshes(&f) == 1 && f.v.state.is_refreshing, "a scan 31 seconds old made {:?}", f.made());
    let text = f.text(40, 160);
    want_contains(&text, &["Refreshing…"]);
    // Only the first state decides: a later one, however old, does not refresh by itself.
    f.state(&state_with(
        r#""lastRefresh":"2026-10-07T11:59:50.500Z""#,
        r#""lastRefresh":"2026-10-07T11:00:00.000Z""#,
    ));
    assert_eq!(refreshes(&f), 1, "a later state refreshed: {:?}", f.made());
    let mut f = new_projects_fixture();
    f.state(&state_with(r#""lastRefresh":"2026-10-07T11:59:50.500Z","#, ""));
    assert_eq!(refreshes(&f), 1, "a state with no lastRefresh made {:?}", f.made());

    let mut f = test_projects();
    f.keys(&["r"]);
    assert!(refreshes(&f) == 1 && f.v.state.is_refreshing, "r made {:?}", f.made());
    f.keys(&["r"]);
    f.advance(secs(1));
    f.click_on(40, 160, " Rescan projects ", 0);
    assert_eq!(refreshes(&f), 1, "r while refreshing made {:?}", f.made());

    // jacad refused: nothing is refreshing, and the pane says why.
    let mut f = test_projects();
    f.fail_with("projects.refresh", "boom");
    f.keys(&["r"]);
    assert!(!f.v.state.is_refreshing, "still refreshing after the call failed");
    let text = f.text(40, 160);
    want_contains(&text, &["jaca: boom"]);
    f.keys(&["j"]); // any key dismisses it
    let text = f.text(40, 160);
    want_lacks(&text, &["jaca: boom"]);
}

#[test]
fn projects_add_folder() {
    let mut f = test_projects();
    f.rec().chosen = "/Users/dev/code/app".to_string();
    f.result("projects.addFolder", "true");
    f.keys(&["a"]);
    assert_eq!(
        f.calls("projects.addFolder"),
        strings(&[r#"projects.addFolder {"path":"/Users/dev/code/app"}"#]),
        "made {:?}",
        f.made()
    );
    assert_eq!(f.v.toast, "Added app", "toast");
    let text = f.text(40, 160);
    want_contains(&text, &["Added app"]);
    f.advance(TOAST_LIFE);
    assert_eq!(f.v.toast, "", "the toast is still there after {TOAST_LIFE:?}");

    f.result("projects.addFolder", "false");
    f.click_on(40, 160, " Add a project folder ", 0);
    assert_eq!(f.v.toast, "Already added", "toast");

    // Cancelled: nothing is sent and nothing is said.
    f.v.toast = String::new();
    f.rec().chosen = String::new();
    f.v.add_folder();
    assert!(
        f.calls("projects.addFolder").len() == 2 && f.v.toast.is_empty() && f.v.err.is_empty(),
        "a cancelled chooser: {:?}, toast {}, err {}",
        f.made(),
        f.v.toast,
        f.v.err
    );

    f.rec().chosen = "/Users/dev/file.txt".to_string();
    f.fail_with("projects.addFolder", "Not a folder: /Users/dev/file.txt");
    f.v.add_folder();
    assert!(
        f.v.err == "jaca: Not a folder: /Users/dev/file.txt" && f.v.toast.is_empty() && !f.v.choosing,
        "err {}, toast {}",
        f.v.err,
        f.v.toast
    );
}

/// Remove takes two presses, and only a folder the user added has it.
#[test]
fn projects_remove_folder() {
    let mut f = test_projects();
    let removes = |f: &ProjectsFixture| f.calls("projects.removeFolder");
    f.result("projects.removeFolder", r#""tools""#);

    f.keys(&["x"]); // workspace came from Claude: no Remove
    assert!(f.v.armed.is_empty() && removes(&f).is_empty(), "x on a Claude project armed {:?}", f.v.armed);
    let text = f.text(40, 160);
    want_lacks(&text, &[" Remove "]);

    f.select_row("/opt/tools", "");
    let text = f.text(40, 160);
    want_contains(&text, &[" Remove "]);
    f.advance(secs(5));
    f.keys(&["x"]);
    assert!(removes(&f).is_empty(), "one press removed: {:?}", f.made());
    let text = f.text(40, 160);
    want_contains(&text, &[" Confirm? "]);
    want_lacks(&text, &[" Remove "]);
    f.advance(ms(500));
    f.keys(&["x"]);
    f.advance(secs(1));
    assert_eq!(removes(&f), strings(&[r#"projects.removeFolder {"id":"/opt/tools"}"#]), "two presses made");
    assert_eq!(f.v.toast, "Removed tools", "toast");

    // The second press came too late: it arms again.
    f.advance(secs(10));
    f.keys(&["\x7f"]);
    f.advance(ARM_WINDOW + secs(1));
    let text = f.text(40, 160);
    want_lacks(&text, &[" Confirm? "]);
    f.keys(&["\x7f"]);
    f.advance(secs(1));
    assert_eq!(removes(&f).len(), 1, "a press after the arm window removed: {:?}", f.made());

    // In a pane too narrow for every button, Remove is the one that stays.
    f.select_row("/opt/tools", "");
    f.advance(secs(10));
    f.keys(&["x"]);
    let narrow = f.text(30, 40);
    want_contains(&narrow, &[" Confirm? "]);
    want_lacks(&narrow, &["Open in Finder"]);

    // Two clicks on the button confirm too. A null result (not a user folder any more) says
    // nothing; a failed call says why.
    let mut f = test_projects();
    f.select_row("/Users/dev/notes", "");
    f.result("projects.removeFolder", "null");
    f.click_on(40, 160, " Remove ", 0);
    f.click_on(40, 160, " Confirm? ", 0);
    assert!(
        f.calls("projects.removeFolder").len() == 1 && f.v.toast.is_empty() && f.v.err.is_empty(),
        "made {:?}, toast {}, err {}",
        f.made(),
        f.v.toast,
        f.v.err
    );
    f.fail_with("projects.removeFolder", "no reply");
    f.click_on(40, 160, " Remove ", 0);
    f.click_on(40, 160, " Confirm? ", 0);
    assert!(f.v.err == "jaca: no reply" && f.v.toast.is_empty(), "toast {}, err {}", f.v.toast, f.v.err);
}

#[test]
fn projects_open_and_copy() {
    let mut f = test_projects();
    f.open(&["/Users/dev/workspace", JACA_PATH]);

    // Finder: the project's folder or the checkout's; a missing one does nothing.
    f.select_row(JACA_PATH, "");
    f.keys(&["o"]);
    f.select_row(JACA_PATH, FIX_LOGIN_PATH);
    f.click_on(40, 170, " Open in Finder ", 0);
    f.rec().missing.insert(FIX_LOGIN_PATH.to_string(), true);
    let row = f.selected_row();
    f.v.act(row, RowAct::ActFinder);
    assert!(
        f.rec().opened == strings(&[JACA_PATH, FIX_LOGIN_PATH]) && f.v.toast.is_empty(),
        "opened {:?}, toast {}",
        f.rec().opened,
        f.v.toast
    );

    // Zed: the app's two toasts.
    f.keys(&["z"]);
    assert!(
        f.rec().zed.is_empty() && f.v.toast == "Folder no longer exists",
        "a missing folder: zed {:?}, toast {}",
        f.rec().zed,
        f.v.toast
    );
    f.rec().missing.remove(FIX_LOGIN_PATH);
    f.click_on(40, 170, " Open in Zed ", 0);
    assert!(
        f.rec().zed == vec![format!("/Applications/Zed.app {FIX_LOGIN_PATH}")]
            && f.v.toast == "Opening fix-login in Zed",
        "zed {:?}, toast {}",
        f.rec().zed,
        f.v.toast
    );
    // Without Zed there is no action, key or button.
    f.v.zed = String::new();
    f.v.toast = String::new();
    f.advance(secs(5));
    f.keys(&["z"]);
    assert!(
        f.rec().zed.len() == 1 && f.v.toast.is_empty(),
        "without Zed: {:?}, toast {}",
        f.rec().zed,
        f.v.toast
    );
    let text = f.text(40, 170);
    want_lacks(&text, &["Open in Zed"]);

    // Copy name: a checkout's name, with the copy notice. A project row has none.
    f.keys(&["y"]);
    assert!(
        f.rec().copied == strings(&["fix-login"]) && f.v.snack.text == "Copied",
        "copied {:?}, notice {}",
        f.rec().copied,
        f.v.snack.text
    );
    f.select_row(JACA_PATH, "");
    f.advance(secs(5));
    f.keys(&["y"]);
    assert_eq!(f.rec().copied.len(), 1, "y on a project copied {:?}", f.rec().copied);
    let text = f.text(40, 170);
    want_lacks(&text, &["Copy name"]);
    {
        let _clipboard = COPY_TO_CLIPBOARD.set(Arc::new(|_: &str| Err("pbcopy: not found".into())));
        f.select_row(JACA_PATH, FIX_LOGIN_PATH);
        let row = f.selected_row();
        f.v.act(row, RowAct::ActCopy);
    }
    assert_eq!(f.v.err, "jaca: pbcopy: not found", "err");
}

#[test]
fn projects_clear_cache() {
    let mut f = test_projects();
    f.open(&["/Users/dev/workspace", JACA_PATH]);
    let cleaning =
        |f: &ProjectsFixture| f.v.checkout_of(JACA_PATH, FIX_LOGIN_PATH).is_some_and(|c| c.cleaning);

    f.result("projects.clearCache", r#"{"name":"fix-login","freedMB":1024}"#);
    f.v.clear_cache(JACA_PATH, FIX_LOGIN_PATH);
    let want = format!(r#"projects.clearCache {{"checkout":"{FIX_LOGIN_PATH}","project":"{JACA_PATH}"}}"#);
    assert_eq!(f.calls("projects.clearCache"), vec![want], "made {:?}", f.made());
    assert!(
        f.v.toast == "Freed 1.00 GB · fix-login" && cleaning(&f),
        "toast {}, cleaning {}",
        f.v.toast,
        cleaning(&f)
    );
    // Already cleaning: nothing more is sent until jacad's state says it is done.
    f.v.clear_cache(JACA_PATH, FIX_LOGIN_PATH);
    assert_eq!(f.calls("projects.clearCache").len(), 1, "a second clean went out: {:?}", f.made());
    let text = f.text(40, 170);
    want_contains(&text, &["cleaning…"]);
    f.state(PROJECTS_STATE_JSON);

    f.result(
        "projects.clearCache",
        r#"{"name":"fix-login","freedMB":0,"error":"0123456789012345678901234567890123456789012345678901234567890"}"#,
    );
    f.v.clear_cache(JACA_PATH, FIX_LOGIN_PATH);
    assert_eq!(f.v.toast, "Clean failed · 01234567890123456789012345678901234567890123456789", "toast");
    f.state(PROJECTS_STATE_JSON);

    // Null (already cleaning in jacad, or gone): the row is back, and nothing is said.
    f.v.toast = String::new();
    f.result("projects.clearCache", "null");
    f.v.clear_cache(JACA_PATH, FIX_LOGIN_PATH);
    assert!(
        f.v.toast.is_empty() && f.v.err.is_empty() && !cleaning(&f),
        "null: toast {}, err {}, cleaning {}",
        f.v.toast,
        f.v.err,
        cleaning(&f)
    );
    f.fail_with("projects.clearCache", "no reply from jacad after 10m0s");
    f.v.clear_cache(JACA_PATH, FIX_LOGIN_PATH);
    assert!(
        f.v.err == "jaca: no reply from jacad after 10m0s" && !cleaning(&f),
        "err {}, cleaning {}",
        f.v.err,
        cleaning(&f)
    );
    // A checkout that is not there.
    f.v.clear_cache(JACA_PATH, "/nowhere");
    assert_eq!(f.calls("projects.clearCache").len(), 4, "made {:?}", f.made());
}

#[test]
fn projects_delete_worktree() {
    let mut f = test_projects();
    f.open(&["/Users/dev/workspace", JACA_PATH]);
    let deletes = |f: &ProjectsFixture| f.calls("projects.deleteWorktree");

    f.result("projects.deleteWorktree", r#"{"name":"fix-login","ok":true,"stderr":""}"#);
    f.v.delete_worktree(JACA_PATH, FIX_LOGIN_PATH);
    let want =
        format!(r#"projects.deleteWorktree {{"checkout":"{FIX_LOGIN_PATH}","project":"{JACA_PATH}"}}"#);
    assert!(
        deletes(&f) == vec![want] && f.v.toast == "Deleted fix-login",
        "made {:?}, toast {}",
        f.made(),
        f.v.toast
    );
    f.result(
        "projects.deleteWorktree",
        r#"{"name":"fix-login","ok":false,"stderr":"\n fatal: 'fix-login' contains modified files \n"}"#,
    );
    f.v.delete_worktree(JACA_PATH, FIX_LOGIN_PATH);
    assert_eq!(f.v.toast, "fatal: 'fix-login' contains modified files", "toast");
    f.result("projects.deleteWorktree", r#"{"name":"fix-login","ok":false,"stderr":"  "}"#);
    f.v.delete_worktree(JACA_PATH, FIX_LOGIN_PATH);
    assert_eq!(f.v.toast, "Couldn't remove worktree", "toast");
    f.v.toast = String::new();
    f.result("projects.deleteWorktree", "null");
    f.v.delete_worktree(JACA_PATH, FIX_LOGIN_PATH);
    assert!(f.v.toast.is_empty() && f.v.err.is_empty(), "null: toast {}, err {}", f.v.toast, f.v.err);
    f.fail_with("projects.deleteWorktree", "git is busy");
    f.v.delete_worktree(JACA_PATH, FIX_LOGIN_PATH);
    assert_eq!(f.v.err, "jaca: git is busy", "err");
    // The main checkout can't be removed: nothing is sent.
    f.v.delete_worktree(JACA_PATH, JACA_PATH);
    assert_eq!(deletes(&f).len(), 5, "made {:?}", f.made());
}

/// The actions sheet (CheckoutActionsSheet): its text, its keys and its buttons.
#[test]
fn projects_actions_sheet() {
    let mut f = test_projects();
    f.open(&["/Users/dev/workspace", JACA_PATH]);
    f.result("projects.clearCache", r#"{"name":"fix-login","freedMB":100}"#);
    f.result("projects.deleteWorktree", r#"{"name":"fix-login","ok":true,"stderr":""}"#);

    f.select_row(JACA_PATH, FIX_LOGIN_PATH);
    f.keys(&["c"]);
    let text = f.sheet_text();
    want_contains(
        &text,
        &[
            "fix-login",
            "worktree",
            "~/workspace/jaca/.claude/worktrees/fix-login",
            "Clean build cache",
            "Runs `./gradlew clean` (if present) and deletes the",
            "Frees build-cache space — safe to do, but",
            "Cache here: 100 MB of 300 MB",
            " Clean cache ",
            "Delete worktree",
            "300 MB on disk",
            " Delete worktree ",
            " Close ",
            ESC_CLOSE,
        ],
    );
    want_lacks(&text, &["main checkout, so it can't be removed", "Confirm delete?"]);
    f.check_sheet("actions", [12, 40]);

    // The description, whole, as the app has it.
    let flat = flat_text(&text);
    want_contains(
        &flat,
        &[
            "Runs `./gradlew clean` (if present) and deletes the matching Xcode DerivedData. Frees build-cache space — safe to do, but the next build will be slower while it regenerates.",
        ],
    );

    // Close has the focus: Enter closes and does nothing else.
    f.keys(&["\r"]);
    assert!(f.v.sheet.is_none() && f.made().len() == 1, "Enter on a new sheet: made {:?}", f.made()); // the subscription

    // Delete: the first press arms, the second deletes and closes.
    f.advance(secs(5));
    // c and x do nothing in the sheet: only the focused button is pressed.
    f.keys(&["c"]);
    f.advance(ms(600));
    f.keys(&["c", "x"]);
    f.advance(secs(1));
    assert!(
        f.v.sheet.is_some()
            && f.calls("projects.clearCache").len() + f.calls("projects.deleteWorktree").len() == 0,
        "a letter pressed a sheet button: made {:?}",
        f.made()
    );
    f.keys(&["\x1b[Z", "\r"]); // Shift-Tab from Close to Delete worktree
    want_contains(&f.sheet_text(), &[" Confirm delete? "]);
    want_lacks(&f.sheet_text(), &["│  Delete worktree"]);
    // Closing the sheet lets go of the armed button.
    f.keys(&["\x1b"]);
    f.keys(&["c"]);
    want_lacks(&f.sheet_text(), &[" Confirm delete? "]);
    f.keys(&["\x1b[Z", "\r"]);
    f.advance(ms(500));
    f.keys(&["\r"]);
    f.advance(secs(1));
    assert!(
        f.calls("projects.deleteWorktree").len() == 1
            && f.v.sheet.is_none()
            && f.v.toast == "Deleted fix-login",
        "made {:?}, toast {}",
        f.made(),
        f.v.toast
    );
    // The arm lapses after three seconds.
    f.advance(secs(5));
    f.keys(&["c", "x"]);
    f.advance(ARM_WINDOW + secs(1));
    want_lacks(&f.sheet_text(), &["Confirm delete?"]);
    // With the mouse: two clicks.
    f.click_sheet(40, 120, " Delete worktree ", 1);
    f.click_sheet(40, 120, " Confirm delete? ", 0);
    assert!(
        f.calls("projects.deleteWorktree").len() == 2 && f.v.sheet.is_none(),
        "two clicks made {:?}",
        f.made()
    );

    // Clean has no confirm and closes the sheet: by Tab and Enter, by its key, by a click.
    f.advance(secs(5));
    f.keys(&["c", "\t", "\r"]);
    assert!(
        f.calls("projects.clearCache").len() == 1
            && f.v.sheet.is_none()
            && f.v.toast == "Freed 100 MB · fix-login",
        "made {:?}, toast {}",
        f.made(),
        f.v.toast
    );
    // The checkout is cleaning: the gear is unavailable.
    f.advance(secs(5));
    f.keys(&["c"]);
    f.click_on(40, 170, " Cache & worktree actions ", 0); // drawn, but disabled
    assert!(f.v.sheet.is_none(), "the sheet opened on a checkout being cleaned");
    f.state(PROJECTS_STATE_JSON);
    f.click_on(40, 170, " Cache & worktree actions ", 0);
    f.click_sheet(40, 120, " Clean cache ", 0);
    assert!(
        f.calls("projects.clearCache").len() == 2 && f.v.sheet.is_none(),
        "a click on Clean cache made {:?}",
        f.made()
    );

    // The main checkout: the app's note stands where Delete would, and x does nothing.
    f.state(PROJECTS_STATE_JSON);
    f.select_row(JACA_PATH, JACA_PATH);
    f.advance(secs(5));
    f.keys(&["c"]);
    let text = f.sheet_text();
    let flat = flat_text(&text);
    want_contains(
        &flat,
        &[
            "─ main ─",
            "folder ~/workspace/jaca",
            "Cache here: 512 MB of 2.00 GB",
            "This is the project's main checkout, so it can't be removed — only its build cache can be cleaned.",
        ],
    );
    want_lacks(&text, &["Delete worktree", "on disk"]);
    f.keys(&["x"]);
    f.advance(secs(1));
    f.keys(&["x"]);
    f.advance(secs(1));
    assert!(
        f.calls("projects.deleteWorktree").len() == 2 && f.v.armed.is_empty(),
        "x on the main checkout: {:?}, armed {:?}",
        f.made(),
        f.v.armed
    );

    // While it shows, the sheet follows the checkout: Cleaning…, and it closes when the
    // checkout is gone, after which the keys still being typed do nothing for a moment.
    f.state(&state_with(r#""cleaning":false"#, r#""cleaning":true"#));
    want_contains(&f.sheet_text(), &[" Cleaning… "]);
    want_lacks(&f.sheet_text(), &[" Clean cache "]);
    f.keys(&["\x1b"]);
    f.select_row(JACA_PATH, FIX_LOGIN_PATH);
    f.advance(secs(5));
    f.keys(&["c"]);
    f.state(&state_with(r#""branch":"fix-login""#, r#""branch":"fix-login","path":"/elsewhere""#));
    assert!(f.v.sheet.is_none(), "the sheet stayed open on a checkout that is gone");
    f.keys(&["q"]);
    f.advance(HUSH_TIME);
    assert!(f.v.handle_key(b"q"), "q after the hush didn't quit");
}

/// KeyRepeatGuard puts back the key repeat timing when it is dropped (Go's t.Cleanup).
struct KeyRepeatGuard(RepeatTiming);

impl Drop for KeyRepeatGuard {
    fn drop(&mut self) {
        set_key_repeat(self.0);
    }
}

type ProjectsSetup = fn(&mut ProjectsFixture);

/// A held key never confirms a two-press action, however the system repeats; two presses do.
#[test]
fn projects_held_key_never_confirms() {
    let _restore = KeyRepeatGuard(key_repeat());
    let cases: [(&str, &str, &str, ProjectsSetup); 2] = [
        ("Remove", "projects.removeFolder", "x", |f| {
            f.result("projects.removeFolder", r#""tools""#);
            f.select_row("/opt/tools", "");
        }),
        ("Delete worktree with Enter", "projects.deleteWorktree", "\r", |f| {
            f.result("projects.deleteWorktree", r#"{"name":"fix-login","ok":true,"stderr":""}"#);
            f.open(&["/Users/dev/workspace", JACA_PATH]);
            f.select_row(JACA_PATH, FIX_LOGIN_PATH);
            f.keys(&["c", "\x1b[Z"]); // Shift-Tab from Close to Delete worktree
        }),
    ];
    for (name, method, key, setup) in cases {
        for delay in [225_i64, 375, 700, 1800] {
            for interval in [30_i64, 90, 180, 450, 900, 1800, 2700] {
                for off in [0_i64, -60, 80] {
                    // the first repeat on time, early, late
                    set_key_repeat(RepeatTiming { delay: ms(delay as u64), interval: ms(interval as u64) });
                    for repeats in 1..=12 {
                        if repeats < 2 && off != 0 {
                            continue; // released before a second repeat: off time, it can't be told from a press
                        }
                        let mut f = test_projects();
                        setup(&mut f);
                        f.advance(secs(5));
                        f.keys(&[key]);
                        f.advance(ms((delay + off) as u64));
                        for i in 0..repeats {
                            f.keys(&[key]);
                            if i < repeats - 1 {
                                f.advance(ms(interval as u64));
                            }
                        }
                        f.advance(secs(5));
                        let got = f.calls(method);
                        assert!(
                            got.is_empty(),
                            "{name}, delay {delay}ms{off:+}ms, interval {interval}ms: a hold of {repeats} repeats made {got:?}"
                        );
                    }
                }
                set_key_repeat(RepeatTiming { delay: ms(delay as u64), interval: ms(interval as u64) });
                if key_repeat().due(ms(delay as u64 + 200)) {
                    continue;
                }
                let mut f = test_projects();
                setup(&mut f);
                f.advance(secs(5));
                f.keys(&[key]);
                f.advance(ms(delay as u64 + 200)); // not when a repeat is due
                f.keys(&[key]);
                f.advance(key_repeat().wait());
                assert_eq!(
                    f.calls(method).len(),
                    1,
                    "{name}, delay {delay}ms, interval {interval}ms: two presses made {:?}",
                    f.made()
                );
            }
        }
    }
}

/// A held key opens one Finder window, one sheet, one chooser: the repeats do nothing.
#[test]
fn projects_held_key_acts_once() {
    let mut f = test_projects();
    f.open(&["/Users/dev/workspace", JACA_PATH]);
    f.select_row(JACA_PATH, FIX_LOGIN_PATH);
    f.result("projects.clearCache", r#"{"name":"fix-login","freedMB":100}"#);
    let hold = |f: &mut ProjectsFixture, key: &str| {
        let timing = key_repeat();
        f.keys(&[key]);
        f.advance(timing.delay);
        for _ in 0..20 {
            f.keys(&[key]);
            f.advance(timing.interval);
        }
        f.advance(secs(5));
    };
    hold(&mut f, "o");
    assert_eq!(f.rec().opened.len(), 1, "holding o opened {:?}", f.rec().opened);
    hold(&mut f, "a");
    assert_eq!(f.rec().chooses, 1, "holding a opened the chooser");
    // c opens the sheet, where c is Clean cache: the hold doesn't reach it.
    hold(&mut f, "c");
    assert!(
        f.v.sheet.is_some() && f.calls("projects.clearCache").is_empty(),
        "holding c: made {:?}",
        f.made()
    );
}

/// A press or a click made on rows that an update moved before they were drawn is dropped.
#[test]
fn projects_moved_rows_drop_presses() {
    let mut f = test_projects();
    f.result("projects.removeFolder", r#""tools""#);
    let (x, y) = f.find(40, 160, "tools", 0);
    f.select_row("/opt/tools", "");
    f.keys(&["x"]); // armed, on rows as drawn
    f.v.frame(40, 160);

    // notes is gone: tools moves up a row, and the screen still shows the old rows.
    f.state(&state_with(r#"{"path":"/Users/dev/notes","source":"user","checkouts":[]},"#, ""));
    assert!(f.v.moved, "an update that moved rows didn't mark them moved");
    f.advance(ms(500));
    f.keys(&["x"]);
    f.advance(secs(1));
    f.click(0, x, y);
    f.click(2, x, y);
    assert!(
        f.calls("projects.removeFolder").is_empty() && f.v.menu.is_none() && f.rec().opened.is_empty(),
        "on moved rows: {:?}",
        f.made()
    );
    // Once drawn, the rows take presses again.
    f.v.frame(40, 160);
    f.advance(secs(5));
    f.keys(&["x"]);
    f.advance(ms(500));
    f.keys(&["x"]);
    f.advance(secs(1));
    assert_eq!(f.calls("projects.removeFolder").len(), 1, "after the draw: {:?}", f.made());

    // A state that changes no row's place (a size) moves nothing, and the cursor stays on its row.
    let mut f = test_projects();
    f.select_row("/opt/tools", "");
    f.state(&state_with(r#""sizeMB":1500"#, r#""sizeMB":1600"#));
    assert!(
        !f.v.moved && f.v.key_at(f.v.selected) == project_key("/opt/tools"),
        "moved {}, on {}",
        f.v.moved,
        f.v.key_at(f.v.selected)
    );
    // A press that waits acts only on the row it was made on.
    f.result("projects.removeFolder", r#""tools""#);
    f.keys(&["x"]);
    f.advance(ms(500));
    f.keys(&["x", "k"]);
    f.advance(secs(1));
    assert_eq!(
        f.calls("projects.removeFolder").len(),
        1,
        "a second press followed by another key: {:?}",
        f.made()
    );
}

/// The row menu lists a row's actions with the app's labels.
#[test]
fn projects_row_menu() {
    let mut f = test_projects();
    f.open(&["/Users/dev/workspace", JACA_PATH]);
    fn labels(f: &ProjectsFixture) -> Vec<String> {
        f.v.menu.as_ref().map(|m| m.items.iter().map(|item| item.label.clone()).collect()).unwrap_or_default()
    }
    fn menu_for(f: &mut ProjectsFixture, project: &str, checkout: &str) -> Vec<String> {
        f.v.menu = None;
        f.select_row(project, checkout);
        f.v.frame(40, 170);
        f.advance(secs(5));
        f.keys(&["m"]);
        labels(f)
    }

    assert_eq!(
        menu_for(&mut f, JACA_PATH, FIX_LOGIN_PATH),
        strings(&["Open in Herdr", "Open in Zed", "Copy name", "Open in Finder", "Cache & worktree actions"]),
        "a worktree's menu"
    );
    assert_eq!(
        menu_for(&mut f, JACA_PATH, JACA_PATH),
        strings(&[
            "Open in Herdr (new worktree)",
            "Open in Zed",
            "Copy name",
            "Open in Finder",
            "Cache & worktree actions"
        ]),
        "the main checkout's menu"
    );
    assert_eq!(
        menu_for(&mut f, JACA_PATH, ""),
        strings(&["Open in Herdr (new worktree)", "Open in Zed", "Open in Finder"]),
        "a Claude project's menu"
    );
    assert_eq!(
        menu_for(&mut f, "/opt/tools", ""),
        strings(&["Open in Zed", "Open in Finder", "Remove"]),
        "a user folder's menu"
    );
    // The menu sits inside the pane, under the row it is for.
    let menu = f.v.menu.as_mut().unwrap();
    let box_ = menu.box_(40, 170);
    assert!(
        box_.len() == 5 && menu.top >= 1 && menu.top + box_.len() as i64 - 1 <= 40,
        "the menu is {} rows at row {}",
        box_.len(),
        menu.top
    );

    // Remove from the menu is one press of the button: it arms, and the menu then reads Confirm?.
    f.result("projects.removeFolder", r#""tools""#);
    f.keys(&["j", "j", "\r"]);
    assert!(
        f.v.menu.is_none()
            && f.v.is_armed(&remove_project_key("/opt/tools"))
            && f.calls("projects.removeFolder").is_empty(),
        "Remove from the menu: armed {:?}, made {:?}",
        f.v.armed,
        f.made()
    );
    f.keys(&["m"]);
    let got = labels(&f);
    assert_eq!(got.last().map(String::as_str), Some("Confirm?"), "the menu of an armed row is {got:?}");
    f.v.compose(40, 170);
    let (x, y) = {
        let menu = f.v.menu.as_ref().unwrap();
        (menu.left + 2, menu.top + 3)
    };
    f.click(0, x, y);
    assert!(
        f.calls("projects.removeFolder").len() == 1 && f.v.menu.is_none(),
        "a click on Confirm? made {:?}",
        f.made()
    );

    // Without Herdr and Zed, and on a checkout being cleaned, those items are gone.
    f.v.herdr = false;
    f.v.zed = String::new();
    f.state(&state_with(
        r#""sizeMB":300,"cacheMB":100,"sizeComputed":true"#,
        r#""sizeMB":300,"cacheMB":100,"sizeComputed":true,"cleaning":true"#,
    ));
    assert_eq!(
        menu_for(&mut f, JACA_PATH, FIX_LOGIN_PATH),
        strings(&["Copy name", "Open in Finder"]),
        "the menu"
    );

    // Esc closes it; Enter on a checkout opens it; a right click opens it at the pointer.
    f.keys(&["\x1b"]);
    assert!(f.v.menu.is_none(), "Esc left the menu open");
    f.advance(secs(5));
    f.keys(&["\r"]);
    assert!(f.v.menu.is_some(), "Enter on a checkout didn't open its menu");
    f.keys(&["j", "\r"]); // Open in Finder
    assert!(
        f.rec().opened == strings(&[FIX_LOGIN_PATH]) && f.v.menu.is_none(),
        "Enter in the menu opened {:?}",
        f.rec().opened
    );
    let (x, y) = f.find(40, 170, "gone-branch", 0);
    f.click(2, x, y);
    assert!(
        f.v.menu.as_ref().is_some_and(|m| m.x == x && m.y == y)
            && f.selected_row().checkout.name() == "gone-branch",
        "a right click: menu {:?}, selected {}",
        f.v.menu.as_ref().map(|m| (m.x, m.y)),
        f.v.selected
    );
    // A click outside it closes it and does nothing else.
    f.click(0, 1, 1);
    assert!(
        f.v.menu.is_none() && f.rec().opened.len() == 1,
        "a click outside the menu: opened {:?}",
        f.rec().opened
    );
}

fn calls_of(calls: &[&[&str]]) -> Vec<Vec<String>> {
    calls.iter().map(|call| strings(call)).collect()
}

/// Open in Herdr: the launch sheet, the command stored on the first launch, and the toasts.
#[test]
fn projects_open_in_herdr() {
    let mut f = test_projects();
    f.open(&["/Users/dev/workspace", JACA_PATH]);
    f.set_reply(herdr_replies(""));

    // notes and tools are not Claude projects: no Herdr action.
    f.select_row("/opt/tools", "");
    f.keys(&["h"]);
    assert!(f.v.sheet.is_none(), "h on a folder that is not a Claude project opened the sheet");
    let text = f.text(40, 170);
    want_lacks(&text, &["Open in Herdr"]);

    f.select_row(JACA_PATH, "");
    let text = f.text(40, 170);
    want_contains(&text, &[" Open in Herdr (new worktree) "]);
    f.advance(secs(5));
    f.keys(&["h"]);
    let text = f.sheet_text();
    let flat = flat_text(&text);
    want_contains(
        &flat,
        &[
            "Open in Herdr",
            "Name this session",
            "What are you working on?",
            "e.g. fix login flicker",
            "Names the Herdr tab, and the new git worktree when starting one.",
            // The first launch asks for the command too.
            "Claude command",
            "Herdr runs this to start Claude Code. Saved for all projects — change it later from the gear in the Projects header.",
            "claude --permission-mode bypassPermissions",
            " Cancel ",
            " Open in Herdr ",
        ],
    );
    f.check_sheet("launch", [12, 40]);

    // Nothing to open without a name.
    f.keys(&["\r"]);
    f.advance(secs(1));
    assert!(
        f.v.sheet.is_some() && f.herdr_calls().is_empty(),
        "Enter with no name: herdr {:?}",
        f.herdr_calls()
    );
    f.type_text("  fix login flicker ");
    f.keys(&["\r"]);
    assert!(f.v.sheet.is_none(), "the sheet stayed open");
    assert_eq!(
        f.rec().written,
        strings(&["jaca.herdr.claudeCommand=claude --permission-mode bypassPermissions"]),
        "written"
    );
    let run_line = format!(
        "cd '{JACA_PATH}' && git fetch --all --prune && git pull --ff-only ; claude --permission-mode bypassPermissions --worktree 'fix-login-flicker'"
    );
    let want_calls = calls_of(&[
        &["workspace", "list"],
        &["workspace", "create", "--cwd", JACA_PATH, "--label", "jaca", "--focus"],
        &[
            "tab",
            "create",
            "--workspace",
            "ws_new",
            "--cwd",
            JACA_PATH,
            "--label",
            "fix login flicker",
            "--focus",
        ],
        &["pane", "list", "--workspace", "ws_new"],
        &["pane", "run", "pane_9", &run_line],
    ]);
    assert_eq!(f.herdr_calls(), want_calls, "herdr ran");
    assert_eq!(f.v.toast, "Launched in Herdr · jaca/fix login flicker", "toast");

    // Configured now: the sheet asks for the name only, and a worktree opens as it is.
    lock(&f.herdr).calls.clear();
    f.set_reply(herdr_replies(&format!(
        r#"{{"workspace_id":"ws_1","label":"Jaca app","worktree":{{"repo_root":"{JACA_PATH}"}}}}"#
    )));
    f.select_row(JACA_PATH, FIX_LOGIN_PATH);
    let text = f.text(40, 170);
    want_contains(&text, &[" Open in Herdr "]);
    f.click_on(40, 170, " Open in Herdr ", 0);
    want_lacks(&f.sheet_text(), &["Claude command"]);
    f.type_text("review");
    f.click_sheet(40, 120, " Open in Herdr ", 1);
    let line = format!("cd '{FIX_LOGIN_PATH}' && claude --permission-mode bypassPermissions");
    assert_eq!(
        f.herdr_calls().last().cloned().unwrap_or_default(),
        strings(&["pane", "run", "pane_9", &line]),
        "herdr ran {:?}",
        f.herdr_calls()
    );
    assert!(
        f.v.toast == "Launched in Herdr · Jaca app/review" && f.rec().written.len() == 1,
        "toast {}, written {:?}",
        f.v.toast,
        f.rec().written
    );

    // Cancel and Esc launch nothing; a failure shows the app's toast.
    lock(&f.herdr).calls.clear();
    let row = f.selected_row();
    f.v.act(row.clone(), RowAct::ActHerdr);
    f.type_text("x");
    f.click_sheet(40, 120, " Cancel ", 0);
    f.v.act(row.clone(), RowAct::ActHerdr);
    f.type_text("x");
    f.keys(&["\x1b"]);
    assert!(f.v.sheet.is_none() && f.herdr_calls().is_empty(), "Cancel and Esc: herdr {:?}", f.herdr_calls());
    f.set_reply(Arc::new(|_: &[&str]| {
        Ok(HerdrResult {
            stderr: "error: server is not running\n".to_string(),
            exit_code: 1,
            ..Default::default()
        })
    }));
    f.v.act(row, RowAct::ActHerdr);
    f.type_text("x");
    f.keys(&["\r"]);
    assert_eq!(f.v.toast, "Herdr: error: server is not running", "toast");

    // Without Herdr the action is not there.
    f.v.herdr = false;
    f.advance(secs(5));
    f.keys(&["h", "s"]);
    assert!(f.v.sheet.is_none(), "a Herdr sheet opened without Herdr");
    let text = f.text(40, 170);
    want_lacks(&text, &["Open in Herdr", "Herdr settings"]);
}

/// The Herdr settings sheet (HerdrConfigSheet).
#[test]
fn projects_herdr_settings() {
    let mut f = test_projects();
    f.keys(&["s"]);
    let text = f.sheet_text();
    let flat = flat_text(&text);
    want_contains(
        &flat,
        &[
            "Open in Herdr",
            "Applies to all projects",
            "Claude command",
            "Herdr opens a new tab in the project's Space and runs this to start Claude Code. On a project root that's a git repo, Jaca refreshes to latest and appends `--worktree`; in a worktree it just runs the command there.",
            "claude --permission-mode bypassPermissions",
            " Cancel ",
            " Save ",
        ],
    );
    want_lacks(&text, &["Reset to default"]); // the command is the default
    f.check_sheet("settings", [12, 40]);

    // Reset to default shows while the command differs, and puts the default back.
    f.type_text(" --verbose");
    want_contains(
        &f.sheet_text(),
        &[" Reset to default ", "claude --permission-mode bypassPermissions --verbose"],
    );
    f.keys(&["\t", "\r"]);
    {
        let sheet = f.v.sheet.as_mut().unwrap().as_any_mut().downcast_mut::<HerdrConfigSheet>().unwrap();
        assert!(
            sheet.command.string() == DEFAULT_HERDR_COMMAND
                && sheet.focused() == ConfigStop::ConfigStopCommand,
            "after Reset: {}, focus {:?}",
            sheet.command.string(),
            sheet.focused()
        );
    }
    want_lacks(&f.sheet_text(), &["Reset to default"]);

    // Save stores it, trimmed, where the app reads it.
    f.keys(&["\x15"]);
    f.type_text("  claude --model opus  ");
    f.keys(&["\t", "\t", "\t", "\r"]); // Reset, Cancel, Save
    assert!(
        f.v.sheet.is_none() && f.rec().written == strings(&["jaca.herdr.claudeCommand=claude --model opus"]),
        "Save: written {:?}",
        f.rec().written
    );
    assert!(
        f.v.claude_command() == "claude --model opus" && f.v.herdr_configured,
        "the command is {}",
        f.v.claude_command()
    );

    // Enter in the field saves; an empty command is the default; Cancel stores nothing.
    f.advance(secs(5));
    f.click_on(40, 160, " Herdr settings ", 0);
    want_contains(&f.sheet_text(), &["claude --model opus", " Reset to default "]);
    f.keys(&["\x15", "\r"]);
    assert!(
        f.v.sheet.is_none()
            && f.rec().written.last().map(String::as_str)
                == Some("jaca.herdr.claudeCommand=claude --permission-mode bypassPermissions"),
        "an empty command: written {:?}",
        f.rec().written
    );
    f.advance(secs(5));
    f.keys(&["s"]);
    f.type_text("x");
    f.click_sheet(40, 120, " Cancel ", 0);
    assert!(f.v.sheet.is_none() && f.rec().written.len() == 2, "Cancel: written {:?}", f.rec().written);
}

/// The ? popup lists the keys, and closes on any of its keys or a click.
#[test]
fn projects_help() {
    let mut f = test_projects();
    f.keys(&["?"]);
    assert!(f.v.help, "? didn't open the help");
    let box_ = plain_frame(&keys_box(&f.v.help_keys(), 40, 120));
    want_contains(
        &box_,
        &[
            "Open in Finder",
            "Open in Zed",
            "Copy name",
            "Cache & worktree actions",
            "Open in Herdr",
            "Remove",
            "Add a project folder",
            "Rescan projects",
            "Herdr settings",
            "Calculate",
            "Not now",
            "Help",
            "Quit",
        ],
    );
    f.keys(&["o"]); // the popup holds the keys
    assert!(f.rec().opened.is_empty() && f.v.help, "a key under the help acted: {:?}", f.rec().opened);
    f.keys(&["\x1b"]);
    assert!(!f.v.help, "Esc left the help open");
    f.click_on(40, 120, "Help", 0);
    assert!(f.v.help, "a click on Help didn't open it");
    f.click(0, 5, 5);
    assert!(!f.v.help, "a click left the help open");
    assert!(f.v.handle_key(b"q") && f.v.handle_key(&[0x03]), "q and Ctrl-C don't quit");
    // A pane too small for the popup closes it rather than holding the keys unseen.
    f.keys(&["?"]);
    f.v.compose(2, 3);
    assert!(!f.v.help, "the help stayed open in a pane with no room for it");
}

/// check_at draws the fixture's pane at each size and checks what it shows.
fn check_at(name: &str, f: &mut ProjectsFixture, sizes: &[[i64; 2]]) {
    for size in sizes {
        let (rows, cols) = (size[0], size[1]);
        let frame = f.v.frame(rows, cols);
        check_frame(name, &frame, rows, cols);
        for row in &frame {
            let plain = SGR.replace_all(row, "");
            assert!(
                !plain.contains(['\x1b', '\x07', '\t', '\u{202e}']),
                "{name} at {rows}x{cols}: a control character reached the pane: {}",
                go_quote(row)
            );
        }
        if f.v.sheet.is_some() {
            let (box_, top, left) = f.sheet_box(rows, cols);
            for (i, row) in box_.iter().enumerate() {
                let w = plain_width(row);
                assert!(
                    left + w <= cols && top + (i as i64) < rows,
                    "{name} at {rows}x{cols}: sheet row {i} is {w} cells from column {left}: {}",
                    go_quote(row)
                );
            }
        }
        if let Some(mut menu) = f.v.menu.clone() {
            for row in menu.box_(rows, cols) {
                let w = plain_width(&row);
                assert!(
                    menu.left - 1 + w <= cols,
                    "{name} at {rows}x{cols}: a menu row is {w} cells from column {}",
                    menu.left
                );
            }
        }
        // The whole pane, with what is open over it, draws without a panic. The pane's
        // state is put back, since a pane too small closes the help and the menu.
        let (help, menu) = (f.v.help, f.v.menu.clone());
        f.v.compose(rows, cols);
        (f.v.help, f.v.menu) = (help, menu);
    }
}

/// Every drawn row fits the pane, at every size, whatever the text jacad sends.
#[test]
fn projects_frames_fit_the_pane() {
    let long = "a-very-long-directory-name/".repeat(12);
    let x300 = "x".repeat(300);
    let rlo = '\u{202e}'; // a right-to-left override, written as it is in the Go source
    let hostile = format!(
        r#"{{"projects":[
		{{"path":"/Users/dev/{long}repo","isGitRepo":true,"source":"claude","checkouts":[
			{{"path":"/Users/dev/{long}repo","isMain":true,"branch":"feature/{x300}","sizeMB":123456,"cacheMB":99999,"sizeComputed":true,"age":"2 hours ago"}},
			{{"path":"/Users/dev/{long}repo/.claude/worktrees/日本語のブランチ名前","branch":"日本語のブランチ名前\u001b[31m\u0007\tred","base":"main\u001b]0;title\u0007","age":"1 day ago","orphan":true,"isClaudeManaged":true,"hasClaudeSessions":true,"sizeMB":5,"sizeComputed":true,"dropped":true}},
			{{"path":"/Users/dev/{long}repo/.claude/worktrees/w3","branch":"w3","removing":true,"cleaning":true}}]}},
		{{"path":"/Users/dev/{long}repo/nested/プロジェクト","source":"user","isGitRepo":true,"checkouts":[{{"path":"/Users/dev/x","isMain":true}}]}},
		{{"path":"/\u001b[2J{rlo}evil","source":"user"}}],
		"isRefreshing":true,"isComputingSizes":true,"hasCompletedScan":true,"scanGeneration":2,"lastRefresh":"2026-10-07T12:00:00Z"}}"#
    );

    let mut sizes: Vec<[i64; 2]> = Vec::new();
    for rows in [1, 2, 3, 4, 6, 11, 12, 13, 24, 40, 60] {
        for cols in 1..=200 {
            if cols > 24 && cols % 11 != 0 && cols != 200 {
                continue;
            }
            sizes.push([rows, cols]);
        }
    }
    // A few sizes for the states that are checked once for each row.
    let some: Vec<[i64; 2]> = vec![
        [1, 1],
        [2, 3],
        [3, 7],
        [5, 9],
        [6, 20],
        [12, 30],
        [12, 40],
        [13, 41],
        [20, 50],
        [24, 80],
        [30, 100],
        [40, 160],
        [60, 200],
    ];
    // Every size in the Tree view; the List view draws the same rows, and gets the few.
    let mut all = sizes.clone();

    let mut f = new_projects_fixture();
    check_at("no state", &mut f, &all);
    f.state(r#"{"projects":[],"isRefreshing":true}"#);
    check_at("first load", &mut f, &all);
    f.state(r#"{"projects":[],"hasCompletedScan":true,"lastRefresh":"2026-10-07T12:00:00Z"}"#);
    check_at("empty", &mut f, &all);
    drop(f);

    for mode in [MODE_TREE, MODE_LIST] {
        let mut f = new_projects_fixture();
        f.v.mode = mode.to_string();
        if mode == MODE_LIST {
            all = some.clone();
        }
        f.state(&hostile);
        check_at(&format!("{mode} closed"), &mut f, &all);
        let paths: Vec<String> = f.v.state.projects.iter().map(|p| p.path.clone()).collect();
        for path in paths {
            f.v.expanded.insert(path, true);
        }
        f.v.relayout();
        for i in 0..f.v.rows.len() {
            (f.v.selected, f.v.follow) = (i as i64, true);
            check_at(&format!("{mode} open"), &mut f, &some);
        }
        f.v.flash(&format!("fatal: '日本語'\x1b[31m {}", "contains modified or untracked files ".repeat(20)));
        let key = remove_project_key(&f.v.state.projects[1].path);
        f.v.armed.insert(key, add_duration(f.clock.now.get(), secs(3600)));
        f.v.selected = 0;
        check_at(&format!("{mode} open, with a toast"), &mut f, &all);
        f.v.help = true;
        check_at(&format!("{mode} help"), &mut f, &all);
        f.v.help = false;

        let root = f.v.state.projects[0].clone();
        for c in &root.checkouts {
            let s = new_actions_sheet(&mut f.v, &root.path, &c.path);
            f.v.sheet = Some(Box::new(s));
            f.v.armed.insert(delete_worktree_key(&c.path), add_duration(f.clock.now.get(), secs(3600)));
            check_at(&format!("{mode} actions sheet"), &mut f, &all);
        }
        let mut launch = new_herdr_launch_sheet(
            &f.v,
            HerdrTarget {
                project_root: root.path.clone(),
                project_name: root.name(),
                folder: root.path.clone(),
                has_git: true,
                ..Default::default()
            },
        );
        launch.name.set(&"名前 ".repeat(60));
        f.v.sheet = Some(Box::new(launch));
        check_at(&format!("{mode} launch sheet"), &mut f, &all);
        let mut config = new_herdr_config_sheet(&f.v);
        config.command.set(&"claude --flag ".repeat(40));
        f.v.sheet = Some(Box::new(config));
        check_at(&format!("{mode} settings sheet"), &mut f, &all);
        f.v.sheet = None;

        for i in 0..f.v.rows.len() {
            f.v.selected = i as i64;
            f.v.frame(40, 120);
            let row = f.v.rows[i].clone();
            f.v.open_menu(&row, 0, 0);
            if f.v.menu.is_some() {
                check_at(&format!("{mode} menu"), &mut f, &some);
            }
            f.v.open_menu(&row, 500, 500); // a pointer outside the pane
            if f.v.menu.is_some() {
                check_at(&format!("{mode} menu at the edge"), &mut f, &some);
            }
            f.v.menu = None;
        }
    }
}

/// Keys and clicks in a pane of any size, on any state, do not panic.
#[test]
fn projects_input_at_any_size() {
    let keys = [
        "j", "k", "\r", " ", "\x1b[C", "\x1b[D", "\x1b[5~", "\x1b[6~", "o", "z", "y", "c", "h", "m", "x",
        "\x7f", "a", "r", "t", "s", "C", "N", "S", "?", "\x1b", "\t", "\x1b[Z", "é", "日",
    ];
    for raw in [r#"{}"#, r#"{"projects":[],"isRefreshing":true}"#, PROJECTS_STATE_JSON] {
        for size in [[1_i64, 1], [2, 5], [6, 20], [24, 80], [60, 200]] {
            let mut f = new_projects_fixture();
            f.set_reply(herdr_replies(""));
            f.result("projects.addFolder", "true");
            f.state(raw);
            for _round in 0..3 {
                for k in keys {
                    f.v.handle_key(k.as_bytes());
                    f.v.compose(size[0], size[1]);
                    f.advance(ms(700));
                    for button in [0, 2, 64, 65, 32] {
                        for at in [[1, 1], [size[1], size[0]], [size[1] / 2, size[0] / 2], [300, 300], [0, 0]]
                        {
                            f.click(button, at[0], at[1]);
                            f.v.handle_key(
                                format!("\x1b[<{};{};{}m", itoa(button), itoa(at[0]), itoa(at[1])).as_bytes(),
                            );
                        }
                    }
                    f.v.compose(size[0], size[1]);
                }
            }
        }
    }
}

/// The events the pane takes from jacad: a state, and a note that one was skipped.
#[test]
fn projects_events() {
    let mut f = new_projects_fixture();
    assert_eq!(
        f.calls("events.subscribe"),
        strings(&[r#"events.subscribe {"topics":["projects.state"]}"#]),
        "on open: {:?}",
        f.made()
    );
    assert_eq!(f.v.zed, "/Applications/Zed.app", "Zed");
    f.v.handle_event(Event::new(PROJECTS_TOPIC, PROJECTS_STATE_JSON));
    assert!(f.v.loaded && f.v.state.projects.len() == 5, "a state event gave {:?}", f.v.state);
    // Go sends the text `broken` as the event's data. A Rust Event holds JSON only (text that is
    // not JSON becomes null), so the unreadable state is checked at the decode it would reach.
    assert!(decode_projects_state(b"broken").is_err(), "an unreadable state decoded");
    assert_eq!(f.v.state.projects.len(), 5, "an unreadable event replaced the state");
    f.result("projects.state", r#"{"projects":[{"path":"/only"}],"hasCompletedScan":true}"#);
    f.v.handle_event(Event::new("events.dropped", r#"{"topic":"gradle.daemons","count":2}"#));
    assert!(f.calls("projects.state").is_empty(), "another topic's dropped events fetched: {:?}", f.made());
    f.v.handle_event(Event::new("events.dropped", r#"{"topic":"projects.state","count":2}"#));
    assert!(
        f.v.state.projects.len() == 1 && f.v.state.projects[0].path == "/only",
        "after dropped events the state is {:?}",
        f.v.state
    );
    f.fail_with("events.subscribe", "jacad closed the connection");
    f.v.open();
    assert_eq!(f.v.err, "jaca: jacad closed the connection", "err");
}

/// A key that repeats with a later value of another type keeps the earlier value: Go's decoder
/// skips the value it can't read, and wireTime.UnmarshalJSON leaves the time for a bad date.
#[test]
fn decode_projects_state_repeated_key_keeps_the_readable_value() {
    let st = decode_projects_state(
        br#"{"projects":[{"path":"/a","path":5,"checkouts":[{"path":"/c","branch":"x","branch":7}]}]}"#,
    )
    .unwrap();
    assert!(st.projects.len() == 1 && st.projects[0].path == "/a", "decoded {st:?}");
    let cs = &st.projects[0].checkouts;
    assert!(cs.len() == 1 && cs[0].path == "/c" && cs[0].branch == "x", "checkouts are {cs:?}");

    let st =
        decode_projects_state(br#"{"projects":[{"path":"/a","checkouts":[{"path":"/c"}],"checkouts":"x"}]}"#)
            .unwrap();
    let cs = &st.projects[0].checkouts;
    assert!(cs.len() == 1 && cs[0].path == "/c", "checkouts are {cs:?}");

    let st = decode_projects_state(
        br#"{"projects":[{"path":"/a"}],"projects":"x","scanGeneration":3,"scanGeneration":"y"}"#,
    )
    .unwrap();
    assert!(st.projects.len() == 1 && st.scan_generation == 3, "decoded {st:?}");

    let st = decode_projects_state(
        br#"{"projects":[{"path":"/a","lastActive":"2024-01-01T00:00:00Z","lastActive":"bad"}]}"#,
    )
    .unwrap();
    let want = chrono::Utc.with_ymd_and_hms(2024, 1, 1, 0, 0, 0).unwrap().fixed_offset();
    assert_eq!(st.projects[0].last_active.time, want, "lastActive");

    // A later readable value still wins, and a null empties a list (Go sets the slice to nil).
    let st = decode_projects_state(
        br#"{"projects":[{"path":"/a","path":"/b","checkouts":[{"path":"/c"}],"checkouts":null}],"scanGeneration":3,"scanGeneration":null}"#,
    )
    .unwrap();
    assert!(st.projects[0].path == "/b" && st.projects[0].checkouts.is_empty(), "decoded {st:?}");
    assert_eq!(st.scan_generation, 3, "a null leaves scanGeneration");
}
