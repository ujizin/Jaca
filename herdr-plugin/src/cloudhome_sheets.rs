//! Port of cloudhome_sheets.go.
//!
//! The home's sheets: Add project (AddProjectSheet), New session from URL
//! (NewSessionFromURLSheet) and Rename (CloudProjectCard's alert). The log-name sheet is in
//! cloudhome_lognames.rs. Each is a bordered popup with focus stops: Tab and Shift-Tab move
//! between them, Enter submits, Esc closes.
//!
//! Go's sheets hold the home (`h *cloudHome`); here the home is the `owner` the CloudSheet
//! methods get, and a sheet knows itself by the id the home gave it (Go compared the sheet
//! itself: `h.sheet == s`).

use std::rc::Rc;

use crate::*;

/// SheetAct is what a click on a sheet's span does: it gets the sheet, its owner and the column
/// inside the span (Go's `func(col int)`, whose closures reach the sheet and, through it, the
/// owner). A Go `func()` becomes a SheetAct that ignores the column.
pub type SheetAct<S, O> = Rc<dyn Fn(&mut S, &mut O, i64)>;

/// SheetFrame is what the sheets share: where the popup sits and what a click on each of its
/// spans does, as last drawn, and the focus stop. A sheet holds it as `sheet_frame` (Go's
/// embedded sheetFrame). `A` is the sheet's action, SheetAct<Sheet, Owner>.
#[derive(Clone)]
pub struct SheetFrame<A> {
    /// 0-based
    pub top: i64,
    pub left: i64,
    pub hits: Vec<BoxHit<A>>,
    /// the pane is too small to draw the sheet: only Esc acts on it
    pub hidden: bool,
    pub stop: i64,
}

/// Go's zero sheetFrame, for any action type.
impl<A> Default for SheetFrame<A> {
    fn default() -> Self {
        SheetFrame { top: 0, left: 0, hits: Vec::new(), hidden: false, stop: 0 }
    }
}

impl<A> SheetFrame<A> {
    /// place closes a built popup and centers it in a pane rows by cols. A None popup, or one the
    /// pane can't hold, hides the sheet. One too tall loses rows above its last row, which holds
    /// the buttons, and the spans under the cut move up with it.
    pub fn place(&mut self, b: Option<PopupBox<A>>, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        self.hits = Vec::new();
        let Some(b) = b.filter(|b| rows >= 4 && b.w <= cols) else {
            self.hidden = true;
            return (Vec::new(), 0, 0);
        };
        self.hidden = false;
        let closed = b.close();
        let (box_, hits, _) = cut_popup(closed, b.hits, rows);
        self.hits = hits;
        (self.top, self.left) = (((rows - box_.len() as i64) / 2).max(0), ((cols - b.w) / 2).max(0));
        (box_, self.top, self.left)
    }

    /// tab moves the focus over n stops on Tab and Shift-Tab, and reports whether k was one.
    pub fn tab(&mut self, k: &[u8], n: i64) -> bool {
        let by = match k {
            b"\t" => 1,
            b"\x1b[Z" => -1,
            _ => return false,
        };
        if n > 0 {
            self.stop = ((self.stop + by) % n + n) % n;
        }
        true
    }
}

impl<A: Clone> SheetFrame<A> {
    /// click finds the span under a left press: what to press and the column inside the span.
    /// The sheet runs it (Go's click pressed it): `act(self, owner, col)`.
    pub fn click(&self, m: MouseEvent) -> Option<(A, i64)> {
        if self.hidden || !m.press || m.button != 0 {
            return None;
        }
        let (row, col) = (m.y - 1 - self.top, m.x - 1 - self.left);
        for h in self.hits.iter().rev() {
            if h.row == row && col >= h.x0 && col <= h.x1 {
                return Some((h.act.clone(), col - h.x0));
            }
        }
        None
    }
}

/// sheet_field adds a one-line text field across the popup. A click focuses it.
pub fn sheet_field<A>(b: &mut PopupBox<A>, t: &TextInput, placeholder: &str, focused: bool, focus: A) {
    b.hit(0, b.inner - 1, focus);
    let field = render_field(t, placeholder, focused, b.inner, SGR_UNDER);
    b.add(&field);
}

/// sheet_button appends a button to a popup row being built.
pub fn sheet_button<A>(b: &mut PopupBox<A>, row: &mut String, button: HomeButton<A>) {
    let x = cell_width(&strip_sgr(row));
    let (w, drawn) = (button.width(), button.draw());
    if let Some(act) = button.act {
        b.hit(x, x + w - 1, act);
    }
    row.push_str(&drawn);
}

/// sheet_buttons adds a row with buttons flush right.
pub fn sheet_buttons<A>(b: &mut PopupBox<A>, buttons: Vec<HomeButton<A>>) {
    let buttons = fit_buttons(buttons, b.inner);
    let mut row = " ".repeat((b.inner - buttons_width(&buttons)).max(0) as usize);
    for (i, button) in buttons.into_iter().enumerate() {
        if i > 0 {
            row.push(' ');
        }
        sheet_button(b, &mut row, button);
    }
    b.add(&row);
}

/// sheet_text adds text wrapped to the popup, at most n lines; what doesn't fit is cut.
pub fn sheet_text<A>(b: &mut PopupBox<A>, text: &str, style: &str, n: i64) {
    for part in wrap_capped(&sanitize(text), b.inner, n) {
        b.add(&format!("{style}{part}{SGR_RESET}"));
    }
}

/// wrap_capped is wrap_words held to n lines: the last one takes the rest of the text, cut.
pub fn wrap_capped(text: &str, w: i64, n: i64) -> Vec<String> {
    let mut lines = wrap_words(text, w);
    if n <= 0 || lines.len() as i64 <= n {
        return lines;
    }
    let n = n as usize;
    let rest = lines[n - 1..].join(" ");
    lines[n - 1] = clip(&rest, w);
    lines.truncate(n);
    lines
}

/// AddProjectSheet is the app's AddProjectSheet: a project id and an optional display name,
/// validated with gcloud before the project is stored.
pub struct AddProjectSheet {
    pub sheet_frame: SheetFrame<SheetAct<AddProjectSheet, CloudHome>>,
    /// the home's id for this sheet (Go's h: the home is the owner the methods get)
    sheet_id: i64,
    pub id: TextInput,
    pub name: TextInput,
    pub validating: bool,
    pub err: String,
}

// The add sheet's stops.
pub const ADD_STOP_ID: i64 = 0;
pub const ADD_STOP_NAME: i64 = 1;
pub const ADD_STOP_SUBMIT: i64 = 2;
pub const ADD_STOPS: i64 = 3;

pub fn new_add_project_sheet(h: &mut CloudHome) -> AddProjectSheet {
    AddProjectSheet {
        sheet_frame: SheetFrame::default(),
        sheet_id: h.new_sheet_id(),
        id: TextInput::default(),
        name: TextInput::default(),
        validating: false,
        err: String::new(),
    }
}

impl AddProjectSheet {
    pub fn close(&self, h: &mut CloudHome) {
        h.close_sheet(self.sheet_id);
    }

    pub fn blank(&self) -> bool {
        self.id.string().trim().is_empty()
    }

    /// add submits the sheet (AddProjectSheet.add).
    pub fn add(&mut self, h: &mut CloudHome) {
        let id = self.id.string().trim().to_string();
        if id.is_empty() || self.validating {
            return;
        }
        (self.validating, self.err) = (true, String::new());
        let sheet = self.sheet_id;
        h.add_project(
            &id,
            &self.name.string(),
            Box::new(move |h: &mut CloudHome, res: CloudAddResult| {
                h.to_sheet::<AddProjectSheet>(sheet, move |s, h| s.added(h, res));
            }),
        );
    }

    /// added takes the result: a project that was added or was already there closes the sheet, a
    /// failure shows its message in it.
    pub fn added(&mut self, h: &mut CloudHome, res: CloudAddResult) {
        self.validating = false;
        if res.result == CLOUD_ADD_FAILURE {
            self.err = res.message;
            return;
        }
        if h.sheet_is(self.sheet_id) {
            h.hush();
        }
        self.close(h);
    }

    pub fn build(&mut self, rows: i64, cols: i64) -> Option<PopupBox<SheetAct<AddProjectSheet, CloudHome>>> {
        let w = cols.min(64);
        if w < 40 || rows < 12 {
            return None;
        }
        let mut b = new_popup_box("Add a GCP project", w);
        b.close_row(sheet_act(|s: &mut AddProjectSheet, h: &mut CloudHome, _| s.close(h)));
        b.add(&format!("{SGR_DIM}PROJECT ID{SGR_RESET}"));
        sheet_field(
            &mut b,
            &self.id,
            "my-gcp-project-123",
            self.sheet_frame.stop == ADD_STOP_ID,
            sheet_act(|s: &mut AddProjectSheet, _: &mut CloudHome, _| s.sheet_frame.stop = ADD_STOP_ID),
        );
        b.add("");
        b.add(&format!("{SGR_DIM}DISPLAY NAME (OPTIONAL){SGR_RESET}"));
        sheet_field(
            &mut b,
            &self.name,
            "Production",
            self.sheet_frame.stop == ADD_STOP_NAME,
            sheet_act(|s: &mut AddProjectSheet, _: &mut CloudHome, _| s.sheet_frame.stop = ADD_STOP_NAME),
        );
        b.add("");
        if !self.err.is_empty() {
            sheet_text(&mut b, &self.err, &SGR_RED, 3);
            b.add("");
        }
        let mut submit: HomeButton<SheetAct<AddProjectSheet, CloudHome>> = HomeButton {
            label: "Add project".into(),
            kind: BUTTON_PRIMARY,
            focused: self.sheet_frame.stop == ADD_STOP_SUBMIT,
            ..Default::default()
        };
        if self.validating {
            submit.label = "Validating…".into();
        }
        if !self.blank() && !self.validating {
            submit.act = Some(sheet_act(|s: &mut AddProjectSheet, h: &mut CloudHome, _| s.add(h)));
        }
        sheet_buttons(&mut b, vec![submit]);
        Some(b)
    }
}

impl CloudSheet<CloudHome> for AddProjectSheet {
    fn key(&mut self, h: &mut CloudHome, k: &[u8]) {
        if is_esc(k) {
            self.close(h);
        } else if self.sheet_frame.hidden || self.sheet_frame.tab(k, ADD_STOPS) {
        } else if is_enter(k) {
            self.add(h);
        } else if self.sheet_frame.stop == ADD_STOP_ID {
            self.id.handle(k);
        } else if self.sheet_frame.stop == ADD_STOP_NAME {
            self.name.handle(k);
        }
    }

    fn mouse(&mut self, h: &mut CloudHome, m: MouseEvent) {
        if let Some((act, col)) = self.sheet_frame.click(m) {
            act(self, h, col);
        }
    }

    fn box_(&mut self, _h: &mut CloudHome, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        let b = self.build(rows, cols);
        self.sheet_frame.place(b, rows, cols)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// UrlSheet is the app's NewSessionFromURLSheet: a pasted Logs Explorer URL gives a project and
/// a filter; the project is added if it is new, then a session opens on that filter.
pub struct UrlSheet {
    pub sheet_frame: SheetFrame<SheetAct<UrlSheet, CloudHome>>,
    /// the home's id for this sheet (Go's h: the home is the owner the methods get)
    sheet_id: i64,
    pub url: TextInput,
    pub working: bool,
    pub err: String,
}

// The URL sheet's stops.
pub const URL_STOP_FIELD: i64 = 0;
pub const URL_STOP_SUBMIT: i64 = 1;
pub const URL_STOPS: i64 = 2;

pub fn new_url_sheet(h: &mut CloudHome) -> UrlSheet {
    UrlSheet {
        sheet_frame: SheetFrame::default(),
        sheet_id: h.new_sheet_id(),
        url: TextInput::default(),
        working: false,
        err: String::new(),
    }
}

impl UrlSheet {
    pub fn close(&self, h: &mut CloudHome) {
        h.close_sheet(self.sheet_id);
    }

    /// parsed is the project and the filter of the URL typed so far.
    pub fn parsed(&self) -> (String, String) {
        parse_console_url(&self.url.string())
    }

    /// start submits the sheet (NewSessionFromURLSheet.start).
    pub fn start(&mut self, h: &mut CloudHome) {
        if self.working {
            return;
        }
        let (project, query) = self.parsed();
        if project.is_empty() {
            return; // Start session is disabled until a project is parsed, as in the app
        }
        (self.working, self.err) = (true, String::new());
        if h.state.project(&project).is_some() {
            self.launch(h, &project, &query);
            return;
        }
        let sheet = self.sheet_id;
        h.add_project(
            &project.clone(),
            "",
            Box::new(move |h: &mut CloudHome, res: CloudAddResult| {
                if !h.sheet_is(sheet) {
                    return; // closed while the project was validated: nothing opens
                }
                h.to_sheet::<UrlSheet>(sheet, move |s, h| {
                    if res.result == CLOUD_ADD_FAILURE {
                        (s.working, s.err) = (false, res.message);
                        return;
                    }
                    h.hush();
                    s.launch(h, &project, &query);
                });
            }),
        );
    }

    pub fn launch(&mut self, h: &mut CloudHome, project: &str, query: &str) {
        self.working = false;
        self.close(h);
        h.start_session(project, query);
    }

    pub fn build(&mut self, rows: i64, cols: i64) -> Option<PopupBox<SheetAct<UrlSheet, CloudHome>>> {
        let w = cols.min(84);
        if w < 40 || rows < 12 {
            return None;
        }
        let mut b = new_popup_box("New session from URL", w);
        b.close_row(sheet_act(|s: &mut UrlSheet, h: &mut CloudHome, _| s.close(h)));
        sheet_text(&mut b, "Paste a Logs Explorer URL (console.cloud.google.com/logs/query…).", SGR_DIM, 2);
        sheet_field(
            &mut b,
            &self.url,
            "https://console.cloud.google.com/logs/query;query=…?project=…",
            self.sheet_frame.stop == URL_STOP_FIELD,
            sheet_act(|s: &mut UrlSheet, _: &mut CloudHome, _| s.sheet_frame.stop = URL_STOP_FIELD),
        );
        b.add("");
        let (project, query) = self.parsed();
        if !project.is_empty() {
            b.add(&format!("{SGR_DIM}PROJECT{SGR_RESET}"));
            sheet_text(&mut b, &project, "", 1);
        }
        if !query.is_empty() {
            b.add(&format!("{SGR_DIM}FILTER{SGR_RESET}"));
            sheet_text(&mut b, &query, "", 3);
        }
        if !project.is_empty() || !query.is_empty() {
            b.add("");
        }
        if !self.err.is_empty() {
            sheet_text(&mut b, &self.err, &SGR_RED, 3);
            b.add("");
        }
        let mut submit: HomeButton<SheetAct<UrlSheet, CloudHome>> = HomeButton {
            label: "Start session".into(),
            kind: BUTTON_PRIMARY,
            focused: self.sheet_frame.stop == URL_STOP_SUBMIT,
            ..Default::default()
        };
        if self.working {
            submit.label = "Starting…".into();
        }
        if !project.is_empty() && !self.working {
            submit.act = Some(sheet_act(|s: &mut UrlSheet, h: &mut CloudHome, _| s.start(h)));
        }
        sheet_buttons(&mut b, vec![submit]);
        Some(b)
    }
}

impl CloudSheet<CloudHome> for UrlSheet {
    fn key(&mut self, h: &mut CloudHome, k: &[u8]) {
        if is_esc(k) {
            self.close(h);
        } else if self.sheet_frame.hidden || self.sheet_frame.tab(k, URL_STOPS) {
        } else if is_enter(k) {
            self.start(h);
        } else if self.sheet_frame.stop == URL_STOP_FIELD && self.url.handle(k) {
            self.err.clear();
        }
    }

    fn mouse(&mut self, h: &mut CloudHome, m: MouseEvent) {
        if let Some((act, col)) = self.sheet_frame.click(m) {
            act(self, h, col);
        }
    }

    fn box_(&mut self, _h: &mut CloudHome, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        let b = self.build(rows, cols);
        self.sheet_frame.place(b, rows, cols)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// RenameSheet is the app's "Rename project" alert: the display name, Save and Cancel.
pub struct RenameSheet {
    pub sheet_frame: SheetFrame<SheetAct<RenameSheet, CloudHome>>,
    /// the home's id for this sheet (Go's h: the home is the owner the methods get)
    sheet_id: i64,
    pub project_id: String,
    pub name: TextInput,
}

// The rename sheet's stops.
pub const RENAME_STOP_FIELD: i64 = 0;
pub const RENAME_STOP_SAVE: i64 = 1;
pub const RENAME_STOP_CANCEL: i64 = 2;
pub const RENAME_STOPS: i64 = 3;

pub fn new_rename_sheet(h: &mut CloudHome, p: &CloudProject) -> RenameSheet {
    let mut s = RenameSheet {
        sheet_frame: SheetFrame::default(),
        sheet_id: h.new_sheet_id(),
        project_id: p.project_id.clone(),
        name: TextInput::default(),
    };
    s.name.set(&p.display_name);
    s
}

impl RenameSheet {
    pub fn close(&self, h: &mut CloudHome) {
        h.close_sheet(self.sheet_id);
    }

    pub fn save(&mut self, h: &mut CloudHome) {
        self.close(h);
        h.rename(&self.project_id, &self.name.string());
    }

    pub fn build(&mut self, rows: i64, cols: i64) -> Option<PopupBox<SheetAct<RenameSheet, CloudHome>>> {
        let w = cols.min(56);
        if w < 40 || rows < 8 {
            return None;
        }
        let mut b = new_popup_box("Rename project", w);
        b.close_row(sheet_act(|s: &mut RenameSheet, h: &mut CloudHome, _| s.close(h)));
        sheet_field(
            &mut b,
            &self.name,
            "Display name",
            self.sheet_frame.stop == RENAME_STOP_FIELD,
            sheet_act(|s: &mut RenameSheet, _: &mut CloudHome, _| s.sheet_frame.stop = RENAME_STOP_FIELD),
        );
        b.add("");
        sheet_buttons(
            &mut b,
            vec![
                HomeButton {
                    label: "Save".into(),
                    kind: BUTTON_PRIMARY,
                    act: Some(sheet_act(|s: &mut RenameSheet, h: &mut CloudHome, _| s.save(h))),
                    focused: self.sheet_frame.stop == RENAME_STOP_SAVE,
                    reserve: 0,
                },
                HomeButton {
                    label: "Cancel".into(),
                    act: Some(sheet_act(|s: &mut RenameSheet, h: &mut CloudHome, _| s.close(h))),
                    focused: self.sheet_frame.stop == RENAME_STOP_CANCEL,
                    ..Default::default()
                },
            ],
        );
        Some(b)
    }
}

impl CloudSheet<CloudHome> for RenameSheet {
    fn key(&mut self, h: &mut CloudHome, k: &[u8]) {
        if is_esc(k) {
            self.close(h);
        } else if self.sheet_frame.hidden || self.sheet_frame.tab(k, RENAME_STOPS) {
        } else if is_enter(k) {
            if self.sheet_frame.stop == RENAME_STOP_CANCEL {
                self.close(h);
            } else {
                self.save(h);
            }
        } else if self.sheet_frame.stop == RENAME_STOP_FIELD {
            self.name.handle(k);
        }
    }

    fn mouse(&mut self, h: &mut CloudHome, m: MouseEvent) {
        if let Some((act, col)) = self.sheet_frame.click(m) {
            act(self, h, col);
        }
    }

    fn box_(&mut self, _h: &mut CloudHome, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        let b = self.build(rows, cols);
        self.sheet_frame.place(b, rows, cols)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// sheet_act makes a closure a SheetAct (Rust only: Rc::new alone doesn't coerce it).
fn sheet_act<S, O>(f: impl Fn(&mut S, &mut O, i64) + 'static) -> SheetAct<S, O> {
    Rc::new(f)
}
