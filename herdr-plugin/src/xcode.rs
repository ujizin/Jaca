//! Port of xcode.go: the Xcode pane, the app's Xcode area (DerivedData folders and their sizes).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::*;

/// DerivedEntry mirrors DerivedDataEntry's wire format
/// (Sources/Core/Xcode/DerivedDataEntry.swift).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DerivedEntry {
    #[serde(rename = "name")]
    pub name: String,
    #[serde(rename = "path")]
    pub path: String,
    #[serde(rename = "workspacePath")]
    pub workspace_path: Option<String>,
    #[serde(rename = "sizeMB")]
    pub size_mb: i64,
    #[serde(rename = "kind")]
    pub kind: String,
}

impl DerivedEntry {
    /// kind is live, stale or shared. An unknown kind from a newer daemon reads as shared, as in
    /// the app, so "clean stale" never takes it.
    pub fn kind(&self) -> String {
        if self.kind == "live" || self.kind == "stale" {
            return self.kind.clone();
        }
        "shared".to_string()
    }

    /// subtitle and tag match DerivedDataRow in Sources/Features/Xcode/XcodeAreaView.swift.
    pub fn subtitle(&self) -> String {
        if let Some(path) = &self.workspace_path {
            return path.clone();
        }
        "Shared cache".to_string()
    }

    pub fn tag(&self) -> Cell {
        match self.kind().as_str() {
            "live" => Cell { text: "LIVE".to_string(), style: SGR_GREEN.to_string() },
            "stale" => Cell { text: "STALE".to_string(), style: SGR_YELLOW.to_string() },
            _ => Cell { text: "SHARED".to_string(), style: String::new() },
        }
    }
}

/// STALE_KEY names the header's clean button among the armed buttons. Rows are named by their
/// path, which is absolute, so the two can't collide.
pub const STALE_KEY: &str = "stale";

/// XcodeViewer is the app's Xcode area (XcodeAreaView, DerivedDataModel): the DerivedData
/// folders with their sizes, each with a Delete, under a header that cleans the stale ones.
#[derive(Default)]
pub struct XcodeViewer {
    /// tool is Go's embedded toolPane.
    pub tool: ToolPane<XcodeViewer>,

    /// in jacad's order: stale, shared, live, largest first in each
    pub entries: Vec<DerivedEntry>,
    /// a scan is running
    pub loading: bool,
    /// the paths being deleted, drawn dimmed
    pub removing: HashMap<String, bool>,
    /// "clean stale" is running
    pub cleaning: bool,
}

/// run_xcode_pane lists DerivedData from jacad's xcode.list. There is no topic for it: the pane
/// removes the rows it deletes and rescans when asked.
///
/// Keys: j/k or arrows move, Enter, x or Backspace deletes (press twice to confirm, as in the
/// app), S cleans the stale entries (twice too), r rescans, ? shows the keys, q quits.
pub fn run_xcode_pane() -> i32 {
    let c = match dial() {
        Ok(c) => c,
        Err(err) => {
            eprintln!("jaca: {err}");
            return 1;
        }
    };
    let code = run_pane(Arc::clone(&c), |p| -> ScreenRef { new_xcode_viewer(p, None) });
    c.close();
    code
}

pub fn new_xcode_viewer(p: &Pane, back: Option<Back>) -> Rc<RefCell<XcodeViewer>> {
    let v = new_screen(|me| XcodeViewer {
        tool: new_tool_pane(p, back, me),
        entries: Vec::new(),
        loading: false,
        removing: HashMap::new(),
        cleaning: false,
    });
    v.borrow_mut().refresh();
    v
}

impl XcodeViewer {
    pub fn scanned(&mut self, list: Vec<DerivedEntry>, err: Option<AnyError>) {
        self.loading = false;
        if let Some(err) = err {
            self.tool.failed(Some(&err));
            return;
        }
        self.tool.err = String::new();
        self.entries = list;
        self.tool.armed.remove(STALE_KEY); // Confirm? showed the stale entries of the last scan
        self.tool.selected = clamp_index(self.tool.selected, self.entries.len() as i64);
    }

    // The header's numbers, computed from the rows held (DerivedDataModel).
    pub fn total_mb(&self) -> i64 {
        self.entries.iter().map(|e| e.size_mb).sum()
    }

    pub fn stale(&self) -> (i64, i64) {
        let (mut count, mut mb) = (0, 0);
        for e in &self.entries {
            if e.kind() == "stale" {
                (count, mb) = (count + 1, mb + e.size_mb);
            }
        }
        (count, mb)
    }

    pub fn summary(&self) -> String {
        format!("{} total · {} entries", format_size(self.total_mb()), self.entries.len())
    }

    /// press_clean is one press of the header's clean button, which shows while there are stale
    /// entries.
    pub fn press_clean(&mut self) {
        let (count, _) = self.stale();
        if count > 0 && !self.cleaning && self.tool.confirm(STALE_KEY) {
            self.clean_stale();
        }
    }

    /// delete_call is Go's deleteCall: it runs off the loop, so it takes the pane's call (Go's
    /// v.call) rather than the viewer.
    pub fn delete_call(call: &CallFn, path: &str) -> bool {
        call_with::<bool>(call, "xcode.delete", json!({"path": path}), SLOW_TIMEOUT).unwrap_or(false)
    }

    /// delete dims the row at once and asks jacad to delete the folder (DerivedDataModel.delete).
    pub fn delete(&mut self, e: DerivedEntry) {
        self.removing.insert(e.path.clone(), true);
        let calls = self.tool.calls.clone();
        let call = Arc::clone(&calls.call);
        calls.spawn_on(self, move || {
            let ok = XcodeViewer::delete_call(&call, &e.path);
            Box::new(move |v: &mut XcodeViewer| v.deleted(e, ok))
        });
    }

    /// deleted takes a delete's result: the row goes after its fade, or comes back when it
    /// failed.
    pub fn deleted(&mut self, e: DerivedEntry, ok: bool) {
        if !ok {
            self.removing.remove(&e.path);
            self.tool.flash(&format!("Couldn't delete {}", e.name));
            return;
        }
        self.tool.calls.after_on(FADE_TIME, move |v: &mut XcodeViewer| {
            v.remove(&HashMap::from([(e.path.clone(), true)]));
            v.tool.flash(&format!("Deleted {}", e.name));
        });
    }

    /// clean_stale deletes every stale entry, one after the other
    /// (DerivedDataModel.cleanAllStale).
    pub fn clean_stale(&mut self) {
        let mut paths = Vec::new();
        for e in &self.entries {
            if e.kind() == "stale" {
                paths.push(e.path.clone());
                self.removing.insert(e.path.clone(), true);
            }
        }
        if paths.is_empty() {
            return;
        }
        self.cleaning = true;
        let calls = self.tool.calls.clone();
        let call = Arc::clone(&calls.call);
        calls.spawn_on(self, move || {
            let mut deleted = 0;
            for path in &paths {
                if XcodeViewer::delete_call(&call, path) {
                    deleted += 1;
                }
            }
            Box::new(move |v: &mut XcodeViewer| v.cleaned(paths, deleted))
        });
    }

    /// cleaned takes the result of "clean stale". Every stale row goes, the ones that failed too,
    /// as in the app; the toast counts the folders that were deleted and the next rescan lists
    /// the rest.
    pub fn cleaned(&mut self, paths: Vec<String>, deleted: i64) {
        self.tool.calls.after_on(FADE_TIME, move |v: &mut XcodeViewer| {
            let mut gone = HashMap::new();
            for path in paths {
                gone.insert(path, true);
            }
            v.remove(&gone);
            v.cleaning = false;
            v.tool.flash(&format!("Deleted {deleted} stale"));
        });
    }

    /// remove drops the rows at these paths. The cursor stays on the row it was on when that row
    /// is kept.
    pub fn remove(&mut self, paths: &HashMap<String, bool>) {
        let mut at = String::new();
        if self.tool.selected >= 0
            && let Some(e) = self.entries.get(self.tool.selected as usize)
        {
            at = e.path.clone();
        }
        for path in paths.keys() {
            self.removing.remove(path); // also one a rescan already dropped
        }
        let mut kept = Vec::new();
        for e in std::mem::take(&mut self.entries) {
            if paths.get(&e.path).copied().unwrap_or(false) {
                continue;
            }
            if e.path == at {
                self.tool.selected = kept.len() as i64;
            }
            kept.push(e);
        }
        self.entries = kept;
        self.tool.selected = clamp_index(self.tool.selected, self.entries.len() as i64);
    }
}

/// ENTRY_TABLE is a row laid out like DerivedDataRow: name and workspace path, the kind, the size
/// and the button. The path is cut in its middle to fit, and is the first column to go, once
/// less than a short path's worth of it would show.
pub static ENTRY_TABLE: LazyLock<RowTable> = LazyLock::new(|| RowTable {
    left: 2,
    flex: 1,
    middle: true,
    min: 16,
    right: vec![3],
    drop: vec![1, 2, 3, 4],
    button: 4,
});

impl ToolOwner for XcodeViewer {
    fn tool(&mut self) -> &mut ToolPane<Self> {
        &mut self.tool
    }

    fn lines(&self, cols: i64) -> (Vec<ToolLine<Self>>, Vec<ToolLine<Self>>) {
        // The header: the overline with the clean button at its right, and the summary under it.
        let mut title: ToolLine<Self> = ToolLine {
            text: format!("{SGR_DIM}{}{SGR_RESET}", clip("DERIVED DATA", cols)),
            item: -1,
            ..Default::default()
        };
        let (count, mb) = self.stale();
        if count > 0 {
            let button = row_button(
                &format!("Clean {count} stale"),
                &format!("Confirm? ({})", format_size(mb)),
                self.tool.is_armed(STALE_KEY),
            );
            let w = cell_width(&button.text);
            if cols - w >= "DERIVED DATA".len() as i64 + 2 {
                title.text = format!(
                    "{SGR_DIM}{}{SGR_RESET}{}{}{SGR_RESET}",
                    fit("DERIVED DATA", cols - w),
                    button.style,
                    button.text
                );
                (title.x0, title.x1) = (cols - w + 1, cols);
                title.press = Some(Rc::new(|v: &mut XcodeViewer| v.press_clean()));
            }
        }
        let head = vec![title, heading(&clip(&self.summary(), cols)), heading("")];

        let body = if !self.entries.is_empty() {
            let rows: Vec<Vec<Cell>> = self
                .entries
                .iter()
                .map(|e| {
                    vec![
                        Cell { text: sanitize(&e.name), style: SGR_BOLD.to_string() },
                        Cell { text: sanitize(&e.subtitle()), style: SGR_DIM.to_string() },
                        e.tag(),
                        Cell { text: format_size(e.size_mb), style: String::new() },
                        row_button("Delete", "Confirm?", self.tool.is_armed(&e.path)),
                    ]
                })
                .collect();
            let removing = |i: i64| {
                self.entries
                    .get(i as usize)
                    .is_some_and(|e| self.removing.get(&e.path).copied().unwrap_or(false))
            };
            table_lines(
                &ENTRY_TABLE.layout(&rows, cols - 2),
                0,
                self.tool.selected,
                removing,
                Rc::new(|v: &mut XcodeViewer, i| v.press(i)),
            )
        } else if self.loading {
            vec![heading(&clip("Scanning DerivedData…", cols))]
        } else {
            vec![heading(&clip("No DerivedData found", cols))]
        };
        (head, body)
    }

    fn row_count(&self) -> i64 {
        self.entries.len() as i64
    }

    /// press is one press of row i's Delete.
    fn press(&mut self, i: i64) {
        if i < 0 || i >= self.entries.len() as i64 {
            return;
        }
        let Some(e) = self.entries.get(i as usize).cloned() else { return };
        if !self.removing.get(&e.path).copied().unwrap_or(false) && self.tool.confirm(&e.path) {
            self.delete(e);
        }
    }

    fn row_id(&self, i: i64) -> String {
        if i < 0 {
            return String::new();
        }
        self.entries.get(i as usize).map(|e| e.path.clone()).unwrap_or_default()
    }

    /// refresh is the app's "Rescan DerivedData". jacad sizes each folder with du, so it is slow.
    fn refresh(&mut self) {
        if self.loading {
            return;
        }
        self.loading = true;
        let calls = self.tool.calls.clone();
        let call = Arc::clone(&calls.call);
        calls.spawn_on(self, move || {
            let r = call_with::<Vec<DerivedEntry>>(&call, "xcode.list", (), SLOW_TIMEOUT);
            Box::new(move |v: &mut XcodeViewer| match r {
                Ok(list) => v.scanned(list, None),
                Err(err) => v.scanned(Vec::new(), Some(err)),
            })
        });
    }

    fn key(&mut self, k: u8) {
        if k == b'S' {
            self.press_clean();
        }
    }

    /// help_keys are the pane's keys for the ? popup. The clean button's key shows while the
    /// button does.
    fn help_keys(&self) -> Vec<[String; 2]> {
        let mut keys = key_pairs(&[["j  k", "Select row"], ["Enter  x  Backspace", "Delete"]]);
        let (count, _) = self.stale();
        if count > 0 {
            keys.push(["S".to_string(), format!("Clean {count} stale")]);
        }
        keys.extend(key_pairs(&[
            ["r", "Rescan DerivedData"],
            ["PgUp  PgDn", "Scroll"],
            ["?", "Help"],
            ["q", "Quit"],
        ]));
        keys
    }
}

impl Screen for XcodeViewer {
    fn handle_event(&mut self, _ev: Event) {}

    fn handle_key(&mut self, k: &[u8]) -> bool {
        self.tool_handle_key(k)
    }

    fn draw(&mut self) {
        self.tool_draw()
    }

    fn leave(&mut self, _wait: bool) {}
}
