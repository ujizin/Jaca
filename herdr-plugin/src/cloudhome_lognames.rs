//! Port of cloudhome_lognames.go.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::*;

/// LogNameFlash shows a message on the sheet's owner (Go's `flash func(string)`). It is Send
/// because the calls in flight carry it back to the loop.
pub type LogNameFlash<O> = Arc<dyn Fn(&mut O, &str) + Send + Sync>;

/// LogNameSheet is the app's LogNameSheet: a project's log names (from `gcloud logging logs
/// list`, cached in jacad and refreshable), one of which is selected for every session of the
/// project, and a field to add one by hand. The home and the session viewer both open it.
///
/// The owner draws box_ over its frame, passes it keys and mouse presses while it is open, calls
/// set_project when cloud.state changes, and closes it when done is called. It makes its own
/// calls to jacad. flash, when the owner sets it, shows a message (a failed refresh).
///
/// `O` is the owner (CloudHome, CloudViewer). The calls' answers reach the sheet through
/// `refreshing` and `flash`, which it shares with them: an answer may arrive while the owner has
/// the sheet out to run it, or after the sheet closed, as Go's closures over the sheet did.
pub struct LogNameSheet<O: 'static> {
    pub sheet_frame: SheetFrame<SheetAct<LogNameSheet<O>, O>>,
    pub calls: CloudCalls<O>,
    pub project: CloudProject,
    pub done: Rc<dyn Fn(&mut O)>,
    /// read when a call answers, so an owner that sets it after the sheet opened still gets the
    /// first refresh's failure
    pub flash: Arc<Mutex<Option<LogNameFlash<O>>>>,

    pub manual: TextInput,
    pub filter: TextInput,
    /// one of the LN_ stop values
    pub focus: &'static str,
    /// the row of the filtered list under the cursor
    pub cursor: i64,
    /// the first list row drawn
    pub list_top: i64,
    pub refreshing: Arc<AtomicBool>,
}

// The sheet's focus stops.
pub const LN_MANUAL: &str = "manual";
pub const LN_ADD: &str = "add";
pub const LN_FILTER: &str = "filter";
pub const LN_LIST: &str = "list";
pub const LN_REFRESH: &str = "refresh";
pub const LN_DONE: &str = "done";

/// LOG_NAME_FILTER_ABOVE is the number of names above which the sheet shows its filter field.
pub const LOG_NAME_FILTER_ABOVE: i64 = 8;

/// new_log_name_sheet opens the sheet for a project. done is called when it should close: Esc,
/// Done, the close button, or a name was chosen or added. The names are listed from gcloud at
/// once when none are cached.
///
/// The calls are live ones on p whose answers go to the owner behind me; owner is that owner,
/// borrowed by the caller now (the first refresh is spawned through it).
pub fn new_log_name_sheet<O: 'static>(
    p: &Pane,
    owner: &mut O,
    me: Weak<RefCell<O>>,
    project: CloudProject,
    done: Rc<dyn Fn(&mut O)>,
) -> LogNameSheet<O> {
    let mut s = new_log_name_sheet_with(new_cloud_calls(p, me), project, done);
    s.opened(owner);
    s
}

/// new_log_name_sheet_with is the sheet before it asks jacad for anything.
pub fn new_log_name_sheet_with<O: 'static>(
    calls: CloudCalls<O>,
    project: CloudProject,
    done: Rc<dyn Fn(&mut O)>,
) -> LogNameSheet<O> {
    let mut s = LogNameSheet {
        sheet_frame: SheetFrame::default(),
        calls,
        project,
        done,
        flash: Arc::new(Mutex::new(None)),
        manual: TextInput::default(),
        filter: TextInput::default(),
        focus: LN_MANUAL,
        cursor: 0,
        list_top: 0,
        refreshing: Arc::new(AtomicBool::new(false)),
    };
    if !s.project.log_names.is_empty() {
        s.focus = LN_LIST;
        for (i, name) in s.project.log_names.iter().enumerate() {
            if *name == s.project.selected_log_name {
                s.cursor = i as i64;
            }
        }
    }
    s
}

impl<O: 'static> LogNameSheet<O> {
    /// opened is LogNameSheet's onAppear: an empty cache is refreshed.
    pub fn opened(&mut self, owner: &mut O) {
        if self.project.log_names.is_empty() {
            self.refresh(owner);
        }
    }

    /// set_project takes the project's new state. The cursor stays on the name it was on.
    pub fn set_project(&mut self, p: CloudProject) {
        let mut at = String::new();
        if let Some(name) = usize::try_from(self.cursor).ok().and_then(|i| self.filtered().get(i).cloned()) {
            at = name;
        }
        self.project = p;
        let names = self.filtered();
        self.cursor = clamp_index(self.cursor, names.len() as i64);
        for (i, name) in names.iter().enumerate() {
            if *name == at {
                self.cursor = i as i64;
                break;
            }
        }
        self.keep_focus();
    }

    /// shows_filter: the filter field shows only for a long list.
    pub fn shows_filter(&self) -> bool {
        self.project.log_names.len() as i64 > LOG_NAME_FILTER_ABOVE
    }

    /// filtered is LogNameSheet.filteredNames: the names whose short id contains the filter text,
    /// whatever its case.
    pub fn filtered(&self) -> Vec<String> {
        let names = &self.project.log_names;
        let q = cw_go_lower(&self.filter.string());
        if q.is_empty() || !self.shows_filter() {
            return names.clone();
        }
        names.iter().filter(|name| cw_go_lower(&cloud_log_id(name)).contains(&q)).cloned().collect()
    }

    /// stops are the focus stops in Tab order. The filter and the list are stops only while shown.
    pub fn stops(&self) -> Vec<&'static str> {
        let mut stops = vec![LN_MANUAL, LN_ADD];
        if self.shows_filter() {
            stops.push(LN_FILTER);
        }
        if !self.filtered().is_empty() {
            stops.push(LN_LIST);
        }
        stops.push(LN_REFRESH);
        stops.push(LN_DONE);
        stops
    }

    /// keep_focus moves the focus off a stop that is no longer shown.
    pub fn keep_focus(&mut self) {
        if self.stops().contains(&self.focus) {
            return;
        }
        self.focus = LN_MANUAL;
    }

    pub fn move_stop(&mut self, by: i64) {
        let stops = self.stops();
        let mut at = 0;
        for (i, stop) in stops.iter().enumerate() {
            if *stop == self.focus {
                at = i as i64;
            }
        }
        let n = stops.len() as i64;
        if let Some(stop) = stops.get((((at + by) % n + n) % n) as usize) {
            self.focus = stop;
        }
    }

    /// move_cursor moves over the list and puts the focus on it.
    pub fn move_cursor(&mut self, by: i64) {
        let names = self.filtered();
        if names.is_empty() {
            return;
        }
        self.cursor = clamp_index(self.cursor + by, names.len() as i64);
        self.focus = LN_LIST;
    }

    /// report shows why a call failed, where the owner gave the sheet somewhere to show it.
    pub fn report(&self, owner: &mut O, err: Option<&AnyError>) {
        self.reply().report(owner, err);
    }

    /// refresh lists the project's log names with gcloud (LogNameSheet.refresh). The names arrive
    /// on cloud.state; the call returns an error message when gcloud failed.
    pub fn refresh(&mut self, owner: &mut O) {
        if self.refreshing.load(Ordering::SeqCst) {
            return;
        }
        self.refreshing.store(true, Ordering::SeqCst);
        let id = self.project.project_id.clone();
        let call = Arc::clone(&self.calls.call);
        let reply = self.reply();
        self.calls.spawn_on(owner, move || {
            let r = call_with::<Option<String>>(
                &call,
                "cloud.refreshLogNames",
                serde_json::json!({ "id": id }),
                LOG_NAMES_TIMEOUT,
            );
            Box::new(move |o: &mut O| match r {
                Ok(message) => reply.refreshed(o, message, None),
                Err(err) => reply.refreshed(o, None, Some(&err)),
            })
        });
    }

    pub fn refreshed(&self, owner: &mut O, message: Option<String>, err: Option<&AnyError>) {
        self.reply().refreshed(owner, message, err);
    }

    /// choose selects a log name for every session of the project and closes the sheet.
    pub fn choose(&mut self, owner: &mut O, name: &str) {
        let id = self.project.project_id.clone();
        let call = Arc::clone(&self.calls.call);
        let reply = self.reply();
        let name = name.to_string();
        self.calls.spawn_on(owner, move || {
            let err = call_with::<Ignore>(
                &call,
                "cloud.setSelectedLogName",
                serde_json::json!({ "id": id, "logName": name }),
                CALL_TIMEOUT,
            )
            .err();
            Box::new(move |o: &mut O| reply.report(o, err.as_ref()))
        });
        let done = Rc::clone(&self.done);
        done(owner);
    }

    pub fn choose_at_cursor(&mut self, owner: &mut O) {
        if let Some(name) = usize::try_from(self.cursor).ok().and_then(|i| self.filtered().get(i).cloned()) {
            self.choose(owner, &name);
        }
    }

    /// add_manual is LogNameSheet.addManual: the typed log id becomes a full log name, joins the
    /// cached names in order when it is new, is selected, and the sheet closes.
    pub fn add_manual(&mut self, owner: &mut O) {
        let raw = self.manual.string().trim().to_string();
        if raw.is_empty() {
            return;
        }
        let id = self.project.project_id.clone();
        let full = cloud_log_name_full(&id, &raw);
        let mut names = self.project.log_names.clone();
        let is_new = !names.contains(&full);
        if is_new {
            names.push(full.clone());
            names.sort();
        }
        let call = Arc::clone(&self.calls.call);
        let reply = self.reply();
        self.calls.spawn_on(owner, move || {
            let mut first: Option<AnyError> = None;
            if is_new {
                first = call_with::<Ignore>(
                    &call,
                    "cloud.setLogNames",
                    serde_json::json!({ "id": id, "names": names }),
                    CALL_TIMEOUT,
                )
                .err();
            }
            let mut err = call_with::<Ignore>(
                &call,
                "cloud.setSelectedLogName",
                serde_json::json!({ "id": id, "logName": full }),
                CALL_TIMEOUT,
            )
            .err();
            if first.is_some() {
                err = first;
            }
            Box::new(move |o: &mut O| reply.report(o, err.as_ref()))
        });
        self.manual.set("");
        let done = Rc::clone(&self.done);
        done(owner);
    }

    pub fn build(&mut self, rows: i64, cols: i64) -> Option<PopupBox<SheetAct<LogNameSheet<O>, O>>> {
        let w = cols.min(76);
        if w < 40 || rows < 14 {
            return None;
        }
        self.keep_focus();
        let mut b: PopupBox<SheetAct<LogNameSheet<O>, O>> = new_popup_box("Log names", w);
        b.close_row(sheet_act(|s: &mut LogNameSheet<O>, o: &mut O, _| {
            let done = Rc::clone(&s.done);
            done(o);
        }));
        sheet_text(
            &mut b,
            &format!("Selecting a log name applies it to every session for {}.", self.project.title()),
            SGR_DIM,
            2,
        );
        b.add("");

        let mut add: HomeButton<SheetAct<LogNameSheet<O>, O>> = HomeButton {
            label: "Add".into(),
            kind: BUTTON_PRIMARY,
            focused: self.focus == LN_ADD,
            ..Default::default()
        };
        if !self.manual.string().trim().is_empty() {
            add.act = Some(sheet_act(|s: &mut LogNameSheet<O>, o: &mut O, _| s.add_manual(o)));
        }
        let field_w = b.inner - add.width() - 1;
        b.hit(0, field_w - 1, sheet_act(|s: &mut LogNameSheet<O>, _: &mut O, _| s.focus = LN_MANUAL));
        let mut row = render_field(
            &self.manual,
            "Add a log name manually (e.g. stdout)…",
            self.focus == LN_MANUAL,
            field_w,
            SGR_UNDER,
        ) + " ";
        sheet_button(&mut b, &mut row, add);
        b.add(&row);
        b.add("");

        if self.shows_filter() {
            sheet_field(
                &mut b,
                &self.filter,
                "Filter…",
                self.focus == LN_FILTER,
                sheet_act(|s: &mut LogNameSheet<O>, _: &mut O, _| s.focus = LN_FILTER),
            );
        }
        // The list takes the rows left above the blank row, the buttons and the border.
        let mut room = (rows - b.rows.len() as i64 - 3).max(1);
        let names = self.filtered();
        if names.is_empty() {
            let mut text = "No log names found yet — Refresh, or add one manually above.";
            if self.refreshing.load(Ordering::SeqCst) {
                text = "Loading log names…";
            }
            sheet_text(&mut b, text, SGR_DIM, room);
        } else {
            let n_names = names.len() as i64;
            room = room.min(n_names).min(16);
            self.cursor = clamp_index(self.cursor, n_names);
            if self.cursor < self.list_top {
                self.list_top = self.cursor;
            } else if self.cursor >= self.list_top + room {
                self.list_top = self.cursor - room + 1;
            }
            self.list_top = self.list_top.min(n_names - room).max(0);
            for i in self.list_top..self.list_top + room {
                let Some(name) = names.get(i as usize).cloned() else { break };
                let (mut mark, mut mark_style) = ("○", SGR_DIM.to_string());
                if name == self.project.selected_log_name {
                    (mark, mark_style) = ("●", SGR_GREEN.to_string());
                }
                let id = clip(&sanitize(&cloud_log_id(&name)), b.inner - 2);
                let n = i;
                let chosen = name.clone();
                b.hit(
                    0,
                    b.inner - 1,
                    sheet_act(move |s: &mut LogNameSheet<O>, o: &mut O, _| {
                        s.cursor = n;
                        s.choose(o, &chosen);
                    }),
                );
                if i == self.cursor && self.focus == LN_LIST {
                    b.add(&format!(
                        "{SGR_REV}{SGR_BOLD}{}{SGR_RESET}",
                        fit(&format!("{mark} {id}"), b.inner)
                    ));
                } else if i == self.cursor {
                    b.add(&format!("{mark_style}{mark}{SGR_RESET} {SGR_BOLD}{id}{SGR_RESET}"));
                } else {
                    b.add(&format!("{mark_style}{mark}{SGR_RESET} {id}"));
                }
            }
        }
        b.add("");
        let mut refresh: HomeButton<SheetAct<LogNameSheet<O>, O>> =
            HomeButton { label: "Refresh".into(), focused: self.focus == LN_REFRESH, ..Default::default() };
        if !self.refreshing.load(Ordering::SeqCst) {
            refresh.act = Some(sheet_act(|s: &mut LogNameSheet<O>, o: &mut O, _| s.refresh(o)));
        }
        sheet_buttons(
            &mut b,
            vec![
                refresh,
                HomeButton {
                    label: "Done".into(),
                    act: Some(sheet_act(|s: &mut LogNameSheet<O>, o: &mut O, _| {
                        let done = Rc::clone(&s.done);
                        done(o);
                    })),
                    focused: self.focus == LN_DONE,
                    ..Default::default()
                },
            ],
        );
        Some(b)
    }

    /// reply is the part of the sheet a call's answer reaches, off the sheet (Rust only).
    fn reply(&self) -> LogNameReply<O> {
        LogNameReply { refreshing: Arc::clone(&self.refreshing), flash: Arc::clone(&self.flash) }
    }
}

impl<O: 'static> CloudSheet<O> for LogNameSheet<O> {
    fn key(&mut self, owner: &mut O, k: &[u8]) {
        if is_esc(k) {
            let done = Rc::clone(&self.done);
            done(owner);
        } else if self.sheet_frame.hidden {
        } else if k == b"\t" {
            self.move_stop(1);
        } else if k == b"\x1b[Z" {
            self.move_stop(-1);
        } else if is_arrow_up(k) {
            self.move_cursor(-1);
        } else if is_arrow_down(k) {
            self.move_cursor(1);
        } else if is_page_up(k) {
            self.move_cursor(-10);
        } else if is_page_down(k) {
            self.move_cursor(10);
        } else if is_enter(k) {
            match self.focus {
                LN_MANUAL | LN_ADD => self.add_manual(owner),
                LN_FILTER | LN_LIST => self.choose_at_cursor(owner),
                LN_REFRESH => self.refresh(owner),
                LN_DONE => {
                    let done = Rc::clone(&self.done);
                    done(owner);
                }
                _ => {}
            }
        } else if self.focus == LN_MANUAL {
            self.manual.handle(k);
        } else if self.focus == LN_FILTER {
            if self.filter.handle(k) {
                (self.cursor, self.list_top) = (0, 0);
            }
        } else if self.focus == LN_LIST && k == b"j" {
            self.move_cursor(1);
        } else if self.focus == LN_LIST && k == b"k" {
            self.move_cursor(-1);
        }
    }

    fn mouse(&mut self, owner: &mut O, m: MouseEvent) {
        if self.sheet_frame.hidden || !m.press {
            return;
        }
        match m.button {
            64 => self.move_cursor(-1),
            65 => self.move_cursor(1),
            _ => {
                if let Some((act, col)) = self.sheet_frame.click(m) {
                    act(self, owner, col);
                }
            }
        }
    }

    /// box_ draws the sheet for a pane rows by cols and says where to put it (0-based top and
    /// left). It is empty when the pane is too small to hold the sheet.
    fn box_(&mut self, _owner: &mut O, rows: i64, cols: i64) -> (Vec<String>, i64, i64) {
        let b = self.build(rows, cols);
        self.sheet_frame.place(b, rows, cols)
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// LogNameReply is what a call's answer needs of the sheet: the refreshing flag and the flash.
/// It is Send, so it rides in the work and back to the loop (Rust only).
struct LogNameReply<O: 'static> {
    refreshing: Arc<AtomicBool>,
    flash: Arc<Mutex<Option<LogNameFlash<O>>>>,
}

impl<O: 'static> LogNameReply<O> {
    /// report is LogNameSheet::report, for an answer.
    fn report(&self, owner: &mut O, err: Option<&AnyError>) {
        let flash = lock(&self.flash).clone();
        if let (Some(err), Some(flash)) = (err, flash) {
            flash(owner, &err.to_string());
        }
    }

    /// refreshed is LogNameSheet::refreshed, for an answer.
    fn refreshed(&self, owner: &mut O, message: Option<String>, err: Option<&AnyError>) {
        self.refreshing.store(false, Ordering::SeqCst);
        let flash = lock(&self.flash).clone();
        if err.is_some() {
            self.report(owner, err);
        } else if let (Some(message), Some(flash)) = (message, flash)
            && !message.is_empty()
        {
            flash(owner, &message);
        }
    }
}

/// sheet_act makes a closure a SheetAct (Rust only: Rc::new alone doesn't coerce it).
fn sheet_act<S, O>(f: impl Fn(&mut S, &mut O, i64) + 'static) -> SheetAct<S, O> {
    Rc::new(f)
}
